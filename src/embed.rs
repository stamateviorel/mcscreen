//! "Clickable bars" mode (`clickable_bars = on`).
//!
//! Instead of handing the terminal over to screen, mcscreen stays in between:
//! screen runs in a hidden terminal two lines shorter than the real one, its
//! picture is copied into the middle of the display, and mcscreen draws the
//! top (sessions) and bottom (buttons) bars itself so they can be clicked or
//! tapped. Keys are passed through untouched; mouse events outside the bars
//! are passed on to programs that ask for the mouse.

use std::{
    io::{self, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    os::unix::process::CommandExt,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

use crossterm::event;
use ratatui::{
    style::{Color, Modifier, Style},
    Frame,
};
use vt100::{MouseProtocolEncoding, MouseProtocolMode};

use crate::{accent, bar_safe, bg, config, list_sessions, screen_x, session_tabs, setup, Term};

/// How an embedded session ended.
pub struct Outcome {
    pub status: io::Result<ExitStatus>,
    /// What was clicked in the bars to leave the session, if anything.
    pub hop: Option<Hop>,
}

/// Where a click in the bars leads.
pub enum Hop {
    /// Back to the menu.
    Menu,
    /// The previous (-1) or next (1) session.
    Step(isize),
    /// The session with this id.
    Open(String),
}

// ───────────────────────────── hidden terminal ─────────────────────────────

pub(crate) fn winsize(rows: u16, cols: u16) -> libc::winsize {
    libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 }
}

fn open_pty(rows: u16, cols: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    let mut ws = winsize(rows, cols);
    let (mut master, mut slave) = (0, 0);
    // SAFETY: plain libc call with valid out-pointers.
    let r = unsafe {
        libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), &mut ws)
    };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openpty returned two fresh descriptors that we now own.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    // The child must not inherit the master side.
    unsafe { libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) };
    Ok((master, slave))
}

pub(crate) fn spawn_in_pty(cmd: &mut Command, rows: u16, cols: u16) -> io::Result<(Child, OwnedFd)> {
    let (master, slave) = open_pty(rows, cols)?;
    cmd.stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave));
    // TERM is left as it is: screen reads the keys of the real terminal.
    // SAFETY: only async-signal-safe calls between fork and exec. Runs after
    // stdio is set up, so fd 0 is the hidden terminal.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = cmd.spawn();
    // The command object would keep the hidden terminal's far side open, and
    // its end would then go unnoticed here.
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    Ok((child?, master))
}

pub(crate) fn read_fd(fd: RawFd, buf: &mut [u8]) -> isize {
    // SAFETY: buf is valid for buf.len() bytes.
    unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) }
}

pub(crate) fn write_all_fd(fd: RawFd, mut data: &[u8]) {
    while !data.is_empty() {
        // SAFETY: data is valid for data.len() bytes.
        let n = unsafe { libc::write(fd, data.as_ptr().cast(), data.len()) };
        if n <= 0 {
            if n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return;
        }
        data = &data[n as usize..];
    }
}

/// Pass typed or pasted input on to screen. GNU screen loses a byte at each
/// 4096-byte boundary when a large paste reaches it in one piece, so anything
/// big goes in small pieces with a short breath in between (a 100 KB paste
/// takes about a third of a second).
pub(crate) fn write_paced(fd: RawFd, data: &[u8]) {
    const PIECE: usize = 1024;
    let mut pieces = data.chunks(PIECE).peekable();
    while let Some(piece) = pieces.next() {
        write_all_fd(fd, piece);
        if pieces.peek().is_some() {
            thread::sleep(Duration::from_millis(3));
        }
    }
}

// ───────────────────────────── input ─────────────────────────────

/// A mouse report from the terminal (1-based position, xterm button code).
#[derive(Debug, PartialEq, Clone, Copy)]
struct Mouse {
    code: u16,
    col: u16,
    row: u16,
    release: bool,
}

impl Mouse {
    fn motion(&self) -> bool {
        self.code & 32 != 0
    }
    fn wheel(&self) -> bool {
        self.code & 64 != 0
    }
    /// A plain left click or a tap.
    fn left_press(&self) -> bool {
        !self.release && !self.motion() && !self.wheel() && self.code & 3 == 0
    }
}

#[derive(Debug, PartialEq)]
enum Input {
    Bytes(Vec<u8>),
    Mouse(Mouse),
}

/// Split terminal input into mouse reports and everything else. An unfinished
/// escape sequence at the end is left in `buf` for the next call.
fn split_input(buf: &mut Vec<u8>) -> Vec<Input> {
    let mut out = Vec::new();
    let mut plain = Vec::new();
    let mut i = 0;
    while i < buf.len() {
        if buf[i] != 0x1b {
            plain.push(buf[i]);
            i += 1;
            continue;
        }
        let rest = &buf[i..];
        let (mouse, used) = match rest {
            [_] | [_, b'['] => break, // could still become a mouse report
            [_, b'[', b'<', tail @ ..] => {
                match tail.iter().position(|b| !b.is_ascii_digit() && *b != b';') {
                    None if tail.len() < 24 => break,
                    Some(end) if matches!(tail[end], b'M' | b'm') => {
                        let nums: Vec<u16> = String::from_utf8_lossy(&tail[..end])
                            .split(';')
                            .filter_map(|n| n.parse().ok())
                            .collect();
                        match nums[..] {
                            [code, col, row] => (
                                Some(Mouse { code, col, row, release: tail[end] == b'm' }),
                                end + 4,
                            ),
                            _ => (None, 1),
                        }
                    }
                    _ => (None, 1),
                }
            }
            [_, b'[', b'M', tail @ ..] => {
                if tail.len() < 3 {
                    break;
                }
                let v = |b: u8| u16::from(b.saturating_sub(32));
                let code = v(tail[0]);
                (
                    Some(Mouse { code, col: v(tail[1]), row: v(tail[2]), release: code & 3 == 3 }),
                    6,
                )
            }
            _ => (None, 1),
        };
        match mouse {
            Some(m) => {
                if !plain.is_empty() {
                    out.push(Input::Bytes(std::mem::take(&mut plain)));
                }
                out.push(Input::Mouse(m));
            }
            None => plain.push(0x1b),
        }
        i += used;
    }
    if !plain.is_empty() {
        out.push(Input::Bytes(plain));
    }
    buf.drain(..i);
    out
}

/// Encode a mouse report for the program inside, if it asked for this kind.
/// `m.row` is already relative to the hidden terminal.
fn encode_mouse(m: Mouse, mode: MouseProtocolMode, enc: MouseProtocolEncoding) -> Option<Vec<u8>> {
    let wanted = match mode {
        MouseProtocolMode::None => false,
        MouseProtocolMode::Press => !m.release && !m.motion(),
        MouseProtocolMode::PressRelease => !m.motion(),
        MouseProtocolMode::ButtonMotion => !m.motion() || m.code & 3 != 3,
        MouseProtocolMode::AnyMotion => true,
    };
    if !wanted {
        return None;
    }
    Some(match enc {
        MouseProtocolEncoding::Sgr => format!(
            "\x1b[<{};{};{}{}",
            m.code,
            m.col,
            m.row,
            if m.release { 'm' } else { 'M' }
        )
        .into_bytes(),
        _ => {
            let code = if m.release { m.code | 3 } else { m.code };
            let b = |v: u16| u8::try_from(v + 32).ok();
            vec![0x1b, b'[', b'M', b(code)?, b(m.col)?, b(m.row)?]
        }
    })
}

// ───────────────────────────── bars ─────────────────────────────

#[derive(Clone, PartialEq, Debug)]
enum Action {
    Menu,
    PrevSession,
    NextSession,
    NewTab,
    PrevTab,
    NextTab,
    Open(String),
    Scroll(usize),
}

/// A clickable stretch of a bar: columns `from..to` on row `row`.
struct Hit {
    row: u16,
    from: u16,
    to: u16,
    action: Action,
}

#[derive(Clone, PartialEq)]
struct Item {
    id: String,
    name: String,
    tabs: Vec<String>,
}

#[derive(Default)]
struct Shared {
    /// Id of the session being shown, once it is attached.
    current: Option<String>,
    items: Vec<Item>,
}

struct Watcher {
    shared: Arc<Mutex<Shared>>,
    dirty: Arc<AtomicBool>,
    refresh: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Background thread: once the session `target` (id or name) is attached,
/// switch off screen's own bars (mcscreen draws them here), make sure the keys
/// are bound, then keep the list of sessions and their tabs fresh.
fn spawn_watcher(target: String) -> Watcher {
    let w = Watcher {
        shared: Arc::new(Mutex::new(Shared::default())),
        dirty: Arc::new(AtomicBool::new(false)),
        refresh: Arc::new(AtomicBool::new(false)),
        stop: Arc::new(AtomicBool::new(false)),
    };
    let (shared, dirty, refresh, stop) =
        (w.shared.clone(), w.dirty.clone(), w.refresh.clone(), w.stop.clone());
    thread::spawn(move || {
        let mut current: Option<String> = None;
        let mut tick = 0u32;
        while !stop.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(100));
            tick += 1;
            let asked = refresh.swap(false, Ordering::Relaxed);
            if current.is_some() && tick % 20 != 0 && !asked {
                continue;
            }
            let Ok(list) = list_sessions() else { continue };
            if current.is_none() {
                let Some(s) = list.iter().find(|s| {
                    (s.id == target || s.name == target) && s.status.contains("Attached")
                }) else {
                    continue;
                };
                let keys = setup::session_keys(config(), true);
                let mut cmds = vec!["eval", "hardstatus ignore", "caption splitonly"];
                cmds.extend(keys.iter().map(String::as_str));
                let _ = screen_x(&s.id, &cmds);
                current = Some(s.id.clone());
            }
            let items: Vec<Item> = list
                .iter()
                .filter(|s| !s.status.contains("Dead"))
                .map(|s| Item {
                    id: s.id.clone(),
                    name: bar_safe(&s.name),
                    tabs: session_tabs(&s.pid),
                })
                .collect();
            let mut sh = shared.lock().unwrap_or_else(|e| e.into_inner());
            if sh.items != items || sh.current != current {
                sh.items = items;
                sh.current = current.clone();
                dirty.store(true, Ordering::Relaxed);
            }
        }
    });
    w
}

const BUTTONS: [(&str, &str, fn() -> Action); 6] = [
    ("Menu", "Menu", || Action::Menu),
    ("<Session", "<S", || Action::PrevSession),
    ("Session>", "S>", || Action::NextSession),
    ("+Tab", "+T", || Action::NewTab),
    ("<Tab", "<T", || Action::PrevTab),
    ("Tab>", "T>", || Action::NextTab),
];

fn put(f: &mut Frame, x: u16, y: u16, text: &str, style: Style) -> u16 {
    let width = f.area().width;
    if x >= width {
        return x;
    }
    let (end, _) = f.buffer_mut().set_stringn(x, y, text, usize::from(width - x), style);
    end
}

/// Top bar: every session (tabs in parentheses), the current one highlighted.
/// When the list does not fit it starts further right so the current session
/// stays visible; "<" and ">" at the ends scroll it.
fn draw_top(f: &mut Frame, sh: &Shared, scroll: Option<usize>, hits: &mut Vec<Hit>) {
    let width = f.area().width;
    let normal = Style::default().fg(Color::Gray).bg(bg());
    let label = Style::default().fg(accent()).bg(bg());
    let hi = Style::default().fg(Color::Black).bg(accent());
    put(f, 0, 0, &" ".repeat(usize::from(width)), normal);
    let mut x = 0;
    if width >= 50 {
        x = put(f, 0, 0, " Sessions:", label);
    }
    let texts: Vec<String> = sh
        .items
        .iter()
        .map(|it| {
            if it.tabs.len() > 1 {
                format!(" {} ({}) ", it.name, it.tabs.join(", "))
            } else {
                format!(" {} ", it.name)
            }
        })
        .collect();
    let widths: Vec<usize> = texts.iter().map(|t| t.chars().count()).collect();
    let cur = sh.items.iter().position(|it| Some(&it.id) == sh.current.as_ref());
    let avail = usize::from(width.saturating_sub(x));
    let total: usize = widths.iter().sum();
    // First session shown.
    let mut start = 0;
    if total > avail {
        start = match (scroll, cur) {
            (Some(s), _) => s.min(texts.len().saturating_sub(1)),
            (None, Some(c)) => {
                // Furthest left start that still shows the current session whole
                // (2 columns are kept for the "<" and ">" markers).
                let mut s = c;
                let mut used = widths[c] + 2;
                while s > 0 && used + widths[s - 1] <= avail {
                    s -= 1;
                    used += widths[s];
                }
                s
            }
            (None, None) => 0,
        };
    }
    if start > 0 {
        hits.push(Hit { row: 0, from: x, to: x + 1, action: Action::Scroll(start - 1) });
        x = put(f, x, 0, "<", label);
    }
    for (i, text) in texts.iter().enumerate().skip(start) {
        let more = i + 1 < texts.len();
        let room = usize::from(width.saturating_sub(x));
        if widths[i] + usize::from(more) > room && i > start {
            hits.push(Hit { row: 0, from: width - 1, to: width, action: Action::Scroll(start + 1) });
            put(f, width - 1, 0, ">", label);
            break;
        }
        let end = put(f, x, 0, text, if Some(i) == cur { hi } else { normal });
        if Some(i) != cur {
            hits.push(Hit { row: 0, from: x, to: end, action: Action::Open(sh.items[i].id.clone()) });
        }
        x = end;
    }
}

/// Bottom bar: one button per action.
fn draw_bottom(f: &mut Frame, hits: &mut Vec<Hit>) {
    let area = f.area();
    let (width, y) = (area.width, area.height - 1);
    let gap = Style::default().fg(accent()).bg(bg());
    let button = Style::default().fg(Color::Black).bg(accent());
    put(f, 0, y, &" ".repeat(usize::from(width)), gap);
    let long: usize = BUTTONS.iter().map(|(l, _, _)| l.len() + 3).sum();
    let short = usize::from(width) < long;
    let mut x = 0;
    for (long_label, short_label, action) in BUTTONS {
        let text = format!(" {} ", if short { short_label } else { long_label });
        let end = put(f, x, y, &text, button);
        hits.push(Hit { row: y, from: x, to: end, action: action() });
        x = end + 1;
    }
    if usize::from(width) >= usize::from(x) + 10 {
        put(f, width - 9, y, "mcscreen", gap);
    }
}

fn map_color(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

/// Copy the hidden terminal's picture into rows 1.. of the display.
fn draw_screen(f: &mut Frame, screen: &vt100::Screen) {
    let area = f.area();
    let (rows, cols) = screen.size();
    let rows = rows.min(area.height.saturating_sub(2));
    let cols = cols.min(area.width);
    let buf = f.buffer_mut();
    for row in 0..rows {
        for col in 0..cols {
            let (Some(cell), Some(out)) = (screen.cell(row, col), buf.cell_mut((col, row + 1)))
            else {
                continue;
            };
            let mut style = Style::default().fg(map_color(cell.fgcolor())).bg(map_color(cell.bgcolor()));
            for (on, m) in [
                (cell.bold(), Modifier::BOLD),
                (cell.italic(), Modifier::ITALIC),
                (cell.underline(), Modifier::UNDERLINED),
                (cell.inverse(), Modifier::REVERSED),
            ] {
                if on {
                    style = style.add_modifier(m);
                }
            }
            out.set_style(style);
            if cell.has_contents() && !cell.is_wide_continuation() {
                out.set_symbol(&cell.contents());
            } else {
                out.set_symbol(" ");
            }
        }
    }
    if !screen.hide_cursor() {
        let (row, col) = screen.cursor_position();
        if row < rows && col < cols {
            f.set_cursor_position((col, row + 1));
        }
    }
}

// ───────────────────────────── terminal modes ─────────────────────────────

/// Input modes the program inside asked for, mirrored onto the real terminal
/// so keys arrive in the form the program expects.
#[derive(Default, PartialEq, Clone, Copy)]
struct Modes {
    app_cursor: bool,
    app_keypad: bool,
    paste: bool,
}

impl Modes {
    fn of(screen: &vt100::Screen) -> Self {
        Modes {
            app_cursor: screen.application_cursor(),
            app_keypad: screen.application_keypad(),
            paste: screen.bracketed_paste(),
        }
    }

    fn apply(self, old: Modes) {
        let mut s = String::new();
        if self.app_cursor != old.app_cursor {
            s.push_str(if self.app_cursor { "\x1b[?1h" } else { "\x1b[?1l" });
        }
        if self.app_keypad != old.app_keypad {
            s.push_str(if self.app_keypad { "\x1b=" } else { "\x1b>" });
        }
        if self.paste != old.paste {
            s.push_str(if self.paste { "\x1b[?2004h" } else { "\x1b[?2004l" });
        }
        if !s.is_empty() {
            let mut out = io::stdout();
            let _ = out.write_all(s.as_bytes());
            let _ = out.flush();
        }
    }
}

// ───────────────────────────── main loop ─────────────────────────────

fn inner_size() -> (u16, u16) {
    let (cols, rows) = crossterm::terminal::size().unwrap_or((80, 24));
    (rows.saturating_sub(2).max(1), cols.max(1))
}

/// Run `cmd` (a `screen` command that attaches to the session `target`) in the
/// middle of the display, with clickable bars above and below.
pub fn run(term: &mut Term, cmd: &mut Command, target: String) -> io::Result<Outcome> {
    let (mut rows, mut cols) = inner_size();
    let (mut child, master) = match spawn_in_pty(cmd, rows, cols) {
        Ok(v) => v,
        Err(e) => return Ok(Outcome { status: Err(e), hop: None }),
    };
    let fd = master.as_raw_fd();
    let watcher = spawn_watcher(target);
    let mut parser = vt100::Parser::new(rows, cols, 0);
    let mut modes = Modes::default();
    let mut bells = 0;
    let mut pending: Vec<u8> = Vec::new();
    let mut hits: Vec<Hit> = Vec::new();
    let mut scroll: Option<usize> = None;
    let mut hop: Option<Hop> = None;
    let mut leaving: Option<Instant> = None;
    let mut dirty = true;
    let mut buf = vec![0u8; 65536];
    term.clear()?;

    let status = loop {
        let mut fds = [
            libc::pollfd { fd: 0, events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd, events: libc::POLLIN, revents: 0 },
        ];
        let timeout = if pending.is_empty() { 100 } else { 25 };
        // SAFETY: fds is a valid array of two pollfd.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };

        // Output of the session.
        if ready > 0 && fds[1].revents != 0 {
            let n = read_fd(fd, &mut buf);
            if n > 0 {
                parser.process(&buf[..n as usize]);
                dirty = true;
            } else if n == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                break child.wait();
            }
        }

        // Keys and mouse.
        let got_input = ready > 0 && fds[0].revents != 0;
        if got_input {
            let n = read_fd(0, &mut buf);
            if n == 0 {
                // The terminal is gone.
                unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGHUP) };
                break child.wait();
            }
            if n > 0 {
                pending.extend_from_slice(&buf[..n as usize]);
            }
        }
        let inputs = if got_input {
            split_input(&mut pending)
        } else if ready == 0 && !pending.is_empty() {
            // A lone Esc (or other unfinished sequence): not a mouse report.
            vec![Input::Bytes(std::mem::take(&mut pending))]
        } else {
            Vec::new()
        };
        for input in inputs {
            match input {
                Input::Bytes(b) => write_paced(fd, &b),
                Input::Mouse(m) => {
                    let (col, row) = (m.col.saturating_sub(1), m.row.saturating_sub(1));
                    if row == 0 || row > rows {
                        if !m.left_press() {
                            continue;
                        }
                        let Some(action) = hits
                            .iter()
                            .find(|h| h.row == row && (h.from..h.to).contains(&col))
                            .map(|h| h.action.clone())
                        else {
                            continue;
                        };
                        if let Action::Scroll(to) = action {
                            scroll = Some(to);
                            dirty = true;
                            continue;
                        }
                        let current = watcher
                            .shared
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .current
                            .clone();
                        // Nothing to act on until the session is attached.
                        let Some(id) = current else { continue };
                        // mcscreen itself knows where the click leads, so the
                        // session only has to let go.
                        let mut leave = |to: Hop| {
                            hop = Some(to);
                            let _ = screen_x(&id, &["detach"]);
                        };
                        let stays =
                            matches!(action, Action::NewTab | Action::PrevTab | Action::NextTab);
                        match action {
                            Action::Menu => leave(Hop::Menu),
                            Action::PrevSession => leave(Hop::Step(-1)),
                            Action::NextSession => leave(Hop::Step(1)),
                            Action::Open(other) => leave(Hop::Open(other)),
                            Action::NewTab => drop(screen_x(&id, &["screen"])),
                            Action::PrevTab => drop(screen_x(&id, &["prev"])),
                            Action::NextTab => drop(screen_x(&id, &["next"])),
                            Action::Scroll(_) => {}
                        }
                        if stays {
                            watcher.refresh.store(true, Ordering::Relaxed);
                        } else {
                            leaving = Some(Instant::now());
                        }
                    } else {
                        let screen = parser.screen();
                        let inner = Mouse { row: m.row - 1, ..m };
                        if let Some(bytes) = encode_mouse(
                            inner,
                            screen.mouse_protocol_mode(),
                            screen.mouse_protocol_encoding(),
                        ) {
                            write_all_fd(fd, &bytes);
                        }
                    }
                }
            }
        }

        // The session did not let go by itself: hang up on it.
        if leaving.is_some_and(|t| t.elapsed() > Duration::from_millis(1500)) {
            unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGHUP) };
            leaving = None;
        }
        if ready == 0 {
            if let Some(st) = child.try_wait()? {
                break Ok(st);
            }
        }

        // Terminal resized?
        let size = inner_size();
        if size != (rows, cols) {
            (rows, cols) = size;
            parser.set_size(rows, cols);
            let ws = winsize(rows, cols);
            // SAFETY: fd is the open master side; ws is a valid winsize.
            unsafe { libc::ioctl(fd, libc::TIOCSWINSZ as _, &ws) };
            dirty = true;
        }
        if watcher.dirty.swap(false, Ordering::Relaxed) {
            dirty = true;
        }

        if dirty {
            dirty = false;
            let sh = watcher.shared.lock().unwrap_or_else(|e| e.into_inner());
            hits.clear();
            term.draw(|f| {
                if f.area().height >= 3 {
                    draw_screen(f, parser.screen());
                    draw_top(f, &sh, scroll, &mut hits);
                    draw_bottom(f, &mut hits);
                }
            })?;
            drop(sh);
            let now = Modes::of(parser.screen());
            now.apply(modes);
            modes = now;
            let count = parser.screen().audible_bell_count();
            if count != bells {
                bells = count;
                let mut out = io::stdout();
                let _ = out.write_all(b"\x07");
                let _ = out.flush();
            }
        }
    };

    drop(watcher);
    Modes::default().apply(modes);
    term.clear()?;
    // Drop anything typed while the session was closing.
    while event::poll(Duration::from_millis(0))? {
        let _ = event::read()?;
    }
    Ok(Outcome { status, hop })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_mouse_from_keys() {
        let mut buf = b"ab\x1b[<0;12;3Mc\x1b[A\x1b[<0;12;3m".to_vec();
        let got = split_input(&mut buf);
        assert_eq!(
            got,
            vec![
                Input::Bytes(b"ab".to_vec()),
                Input::Mouse(Mouse { code: 0, col: 12, row: 3, release: false }),
                Input::Bytes(b"c\x1b[A".to_vec()),
                Input::Mouse(Mouse { code: 0, col: 12, row: 3, release: true }),
            ]
        );
        assert!(buf.is_empty());
    }

    #[test]
    fn keeps_unfinished_sequences() {
        let mut buf = b"x\x1b[<0;1".to_vec();
        assert_eq!(split_input(&mut buf), vec![Input::Bytes(b"x".to_vec())]);
        assert_eq!(buf, b"\x1b[<0;1");
        buf.extend_from_slice(b"2;3M");
        assert_eq!(
            split_input(&mut buf),
            vec![Input::Mouse(Mouse { code: 0, col: 12, row: 3, release: false })]
        );
        let mut esc = b"\x1b".to_vec();
        assert!(split_input(&mut esc).is_empty());
        assert_eq!(esc, b"\x1b");
    }

    #[test]
    fn reads_old_style_mouse_reports() {
        let mut buf = vec![0x1b, b'[', b'M', 32, 32 + 5, 32 + 7];
        assert_eq!(
            split_input(&mut buf),
            vec![Input::Mouse(Mouse { code: 0, col: 5, row: 7, release: false })]
        );
    }

    #[test]
    fn forwards_mouse_only_when_asked() {
        let press = Mouse { code: 0, col: 4, row: 2, release: false };
        assert_eq!(encode_mouse(press, MouseProtocolMode::None, MouseProtocolEncoding::Sgr), None);
        assert_eq!(
            encode_mouse(press, MouseProtocolMode::PressRelease, MouseProtocolEncoding::Sgr),
            Some(b"\x1b[<0;4;2M".to_vec())
        );
        let motion = Mouse { code: 35, ..press };
        assert_eq!(
            encode_mouse(motion, MouseProtocolMode::ButtonMotion, MouseProtocolEncoding::Sgr),
            None
        );
        assert_eq!(
            encode_mouse(press, MouseProtocolMode::Press, MouseProtocolEncoding::Default),
            Some(vec![0x1b, b'[', b'M', 32, 36, 34])
        );
    }
}
