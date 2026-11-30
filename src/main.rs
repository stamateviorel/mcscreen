//! mcscreen - a Midnight Commander-style TUI for managing GNU screen sessions.

mod embed;
mod setup;
mod web;

use std::{
    env, fs,
    io::{self, Stdout},
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    process::{Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    thread,
    time::{Duration, Instant},
};

use crossterm::{
    cursor,
    event::{
        self, DisableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
    },
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    backend::CrosstermBackend,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, Borders, Cell, Clear, Paragraph, Row, Table, TableState},
    Frame, Terminal,
};

use setup::config;

type Term = Terminal<CrosstermBackend<Stdout>>;

const PREVIEW_LINES: usize = 15;
const AUTO_REFRESH: Duration = Duration::from_secs(2);
const MAX_NAME_LEN: usize = 64;

fn bg() -> Color {
    config().background
}

fn accent() -> Color {
    config().accent
}

/// Make text safe to embed in a screen status string.
fn bar_safe(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || " -_.+@:/~".contains(c) {
                c
            } else {
                '?'
            }
        })
        .collect()
}

/// Tabs (windows) of a session, as the names of the programs started in
/// them. Read from the process table rather than asked from screen, because
/// `screen -Q windows` flashes a message on every terminal attached to it.
fn session_tabs(pid: &str) -> Vec<String> {
    output_within(Command::new("ps").args(["-o", "comm=", "--ppid", pid]), COMMAND_LIMIT)
        .ok()
        .filter(|o| o.status.success())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| bar_safe(l.trim()))
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Which sessions of the top bar fit into `width` columns, given the width
/// of each entry: (first, one past the last). When not all fit, the range is
/// chosen around the current session and 4 columns are kept for the "<" and
/// ">" markers that tell there is more.
fn bar_window(widths: &[usize], current: Option<usize>, width: usize) -> (usize, usize) {
    const LABEL: usize = 10; // " Sessions:"
    let avail = width.saturating_sub(LABEL);
    if widths.is_empty() || widths.iter().sum::<usize>() <= avail {
        return (0, widths.len());
    }
    let avail = avail.saturating_sub(4);
    let c = current.unwrap_or(0).min(widths.len() - 1);
    let (mut start, mut end, mut used) = (c, c + 1, widths[c]);
    while start > 0 && used + widths[start - 1] <= avail {
        start -= 1;
        used += widths[start];
    }
    while end < widths.len() && used + widths[end] <= avail {
        used += widths[end];
        end += 1;
    }
    (start, end)
}

/// Top bar inside a session: every session, the current one highlighted, tabs
/// in parentheses for sessions that have more than one. When the list is
/// wider than the terminal (`width` columns), only the part around the
/// current session is shown, with "<" and ">" where more sessions follow.
/// (Should the estimate be off, screen still cuts the line with "...".)
fn sessions_bar(list: &[Session], current_id: &str, width: usize) -> String {
    let st = setup::bar_style(config());
    let (normal, label, hi, bright) = (&st.normal, &st.label, &st.hi, &st.bright);
    // Each entry: its text for screen, and how many columns it will take.
    let mut entries: Vec<(String, usize)> = Vec::new();
    let mut current = None;
    for s in list.iter().filter(|s| !s.status.contains("Dead")) {
        let tabs = session_tabs(&s.pid);
        let name = bar_safe(&s.name);
        let mut cols = name.chars().count() + 3;
        let mut text;
        if s.id == current_id {
            current = Some(entries.len());
            text = format!(" %40L>{hi} {name} {normal}");
            if tabs.len() > 1 {
                // Live tab list of the current session, active tab in brackets.
                text.push_str(&format!("(%-w{bright}[%n %t]{normal}%+w)"));
                // "(0 bash  1* vim)": number, flag, name and two spaces each.
                cols += 2 + tabs.iter().map(|t| t.chars().count() + 6).sum::<usize>();
            }
        } else {
            text = format!("  {name}");
            cols = name.chars().count() + 2;
            if tabs.len() > 1 {
                let shown = format!(" ({})", tabs.join(", "));
                cols += shown.chars().count();
                text.push_str(&shown);
            }
        }
        entries.push((text, cols));
    }
    let widths: Vec<usize> = entries.iter().map(|(_, w)| *w).collect();
    let (start, end) = bar_window(&widths, current, width);
    let mut bar = format!("{label} Sessions:{normal}");
    if start > 0 {
        bar.push_str(&format!("{label} <{normal}"));
    }
    for (text, _) in &entries[start..end] {
        bar.push_str(text);
    }
    if end < entries.len() {
        bar.push_str(&format!("{label} >{normal}"));
    }
    bar.push_str(" %<");
    bar
}

/// Keeps the bars of the session being viewed up to date; stops when dropped.
struct BarUpdater(Arc<AtomicBool>);

impl Drop for BarUpdater {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Once the session `target` (id or name) has a display, give it the keys and
/// the two bars, then refresh the session list in the top bar every few
/// seconds. (Bars are only sent once the session is "Attached": sending
/// `hardstatus alwaysfirstline` to a session with no display makes screen
/// drop the window's visible text.)
fn spawn_bars(target: String) -> BarUpdater {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    thread::spawn(move || {
        let mut id: Option<String> = None;
        let mut last = String::new();
        let mut tick = 0u32;
        while !flag.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(100));
            tick += 1;
            // Poll quickly until attached, then refresh every 3 seconds.
            if id.is_some() && tick % 30 != 0 {
                continue;
            }
            let Ok(list) = list_sessions() else { continue };
            if id.is_none() {
                let Some(s) = list.iter().find(|s| {
                    (s.id == target || s.name == target) && s.status.contains("Attached")
                }) else {
                    continue;
                };
                let keys = setup::session_keys(config(), true);
                let mut cmds = vec!["eval", "hardstatus alwaysfirstline", "caption always"];
                cmds.extend(keys.iter().map(String::as_str));
                let _ = screen_x(&s.id, &cmds);
                let _ = screen_x(&s.id, &["caption", "string", &setup::menu_bar(config())]);
                id = Some(s.id.clone());
            }
            let Some(cur) = id.as_deref() else { continue };
            if !list.iter().any(|s| s.id == cur) {
                // Renamed or gone; the bar keeps its last state.
                continue;
            }
            let width = crossterm::terminal::size().map_or(usize::MAX, |(cols, _)| usize::from(cols));
            let bar = sessions_bar(&list, cur, width);
            if bar != last && !flag.load(Ordering::Relaxed) {
                let _ = screen_x(cur, &["hardstatus", "string", &bar]);
                last = bar;
            }
        }
    });
    BarUpdater(stop)
}

/// Longest a helper command (`screen -ls`, `screen -X ...`, `ps`) may take.
/// screen's clients can block on each other (several mcscreen menus listing
/// sessions at once), and the menu must never freeze because of it.
const COMMAND_LIMIT: Duration = Duration::from_secs(3);

/// Run a helper command to the end, but kill it when it takes too long.
fn output_within(cmd: &mut Command, limit: Duration) -> io::Result<std::process::Output> {
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let pid = child.id();
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(limit) {
        Ok(result) => result,
        Err(_) => {
            // SAFETY: the child has not been reaped yet (the thread above is
            // still waiting for it), so the pid is still ours.
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
            let _ = rx.recv();
            Err(io::Error::new(io::ErrorKind::TimedOut, "command took too long"))
        }
    }
}

/// Directory screen keeps its sockets in, as printed by `screen -ls`.
static SOCKET_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// A query that was killed leaves its reply socket behind; remove it so it
/// does not show up as a dead session.
fn remove_query_sockets(id: &str) {
    let Some(dir) = SOCKET_DIR.lock().ok().and_then(|d| d.clone()) else { return };
    let prefix = format!("{id}-query");
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with(&prefix) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Ask a session to echo a string (`screen -S <id> -Q echo <what>`).
/// None when the session is gone or does not answer.
///
/// The answer can get lost when another program lists the sessions at the
/// same moment (it then comes back empty, or not at all), so an empty answer
/// is asked for again a few times.
fn screen_query(id: &str, what: &str) -> Option<String> {
    for _ in 0..6 {
        match output_within(
            Command::new("screen").args(["-S", id, "-Q", "echo", what]),
            Duration::from_millis(1200),
        ) {
            Ok(out) if !out.status.success() => return None,
            Ok(out) => {
                let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => remove_query_sockets(id),
            Err(_) => return None,
        }
        thread::sleep(Duration::from_millis(40));
    }
    None
}

const HELP: &str = "\
mcscreen - Midnight Commander-style manager for GNU screen sessions

USAGE:
    mcscreen                     open the menu
    mcscreen --update            install the newest version (if there is one)
    mcscreen --autostart on|off  open the menu automatically on SSH login
    mcscreen --web on|off|status web interface for browsers and phones (off by default)
    mcscreen --setup             (re)write the ~/.screenrc block and settings
    mcscreen --uninstall         remove mcscreen and everything it added
    mcscreen --help | --version

KEYS IN THE MENU:
    Up/Down, j/k   Select session          Home/End   First / last
    Enter, F3      Open the selected session
    F7             New session (asks for a name)
    F4             Rename the selected session
    F8             Kill the selected session (asks y/n)
    F2, r          Refresh the list and preview now
    /              Filter the list by name (Esc clears the filter)
    w              Remove dead sessions from the list
    u              Install an update when one is offered
    F1, ?          Help
    F10, q         Quit (sessions keep running)
    Mouse/touch    Tap a session to select it, tap it again to open it;
                   tap the buttons in the bottom bar and in dialogs

INSIDE A SESSION:
    (with clickable_bars = on in the settings, the two bars can be clicked)
    F3 / F4   previous / next session      (or Ctrl-a ,  and  Ctrl-a .)
    F12       back to the mcscreen menu    (or Ctrl-a m)
    F2        new tab                      (or Ctrl-a c)
    F5 / F6   previous / next tab          (or Ctrl-a p  and  Ctrl-a n)

    A tab is an extra terminal inside the same session (for example one tab
    for logs and one for a shell). The top bar lists all sessions, with the tabs
    of a session in parentheses; the bottom bar shows the keys.

SETTINGS:
    ~/.config/mcscreen/config - colours, F-keys inside sessions on/off (turn
    them off if htop, mc etc. need the F-keys), update check on/off.
    After changing it run:  mcscreen --setup
";

/// Lines of the F1 help window in the menu.
const MENU_HELP: [&str; 19] = [
    "In this menu",
    "  Up/Down  select        Enter  open         F7  new session",
    "  F4  rename             F8  kill            F2  refresh",
    "  /   filter by name     w  remove dead      F10  quit",
    "  Tap/click works too: tap a session twice to open it.",
    "",
    "Inside a session",
    "  F3 / F4   previous / next session   or  Ctrl-a ,  Ctrl-a .",
    "  F12       back to this menu         or  Ctrl-a m",
    "  F2        new tab                   or  Ctrl-a c",
    "  F5 / F6   previous / next tab       or  Ctrl-a p  Ctrl-a n",
    "",
    "A session is a workspace that keeps running in the background.",
    "A tab is an extra terminal inside one session.",
    "\"Ctrl-a m\" means: press Ctrl+A, let go, then press m.",
    "",
    "Do programs in your sessions need the F-keys (htop, mc)?",
    "Set  fkeys = off  in ~/.config/mcscreen/config, then",
    "run  mcscreen --setup  - the Ctrl-a keys keep working.",
];

/// Newest released version, filled in by a background check at startup.
static LATEST: OnceLock<String> = OnceLock::new();

fn version_tuple(v: &str) -> Option<(u32, u32, u32)> {
    let mut parts = v.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

fn is_newer(candidate: &str, current: &str) -> bool {
    matches!((version_tuple(candidate), version_tuple(current)), (Some(a), Some(b)) if a > b)
}

/// Ask GitHub (in the background, at most a few seconds) what the newest
/// release is. Follows the "latest release" redirect; needs curl.
fn spawn_update_check() {
    if !config().update_check {
        return;
    }
    thread::spawn(|| {
        let out = Command::new("curl")
            .args(["-fsSLI", "-o", "/dev/null", "-w", "%{url_effective}", "--max-time", "6"])
            .arg("https://github.com/stamateviorel/mcscreen/releases/latest")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        if let Ok(out) = out {
            let url = String::from_utf8_lossy(&out.stdout);
            if let Some((_, tag)) = url.trim().rsplit_once("/tag/v") {
                if version_tuple(tag).is_some() {
                    let _ = LATEST.set(tag.to_string());
                }
            }
        }
    });
}

/// The newer version on offer, if any.
fn update_available() -> Option<&'static str> {
    LATEST
        .get()
        .map(String::as_str)
        .filter(|v| is_newer(v, env!("CARGO_PKG_VERSION")))
}

// ───────────────────────────── screen plumbing ─────────────────────────────

#[derive(Clone, Debug, PartialEq)]
struct Session {
    /// Full identifier as screen prints it: "<pid>.<name>".
    id: String,
    pid: String,
    name: String,
    created: String,
    status: String,
}

fn strip_parens(s: &str) -> &str {
    s.trim().trim_start_matches('(').trim_end_matches(')')
}

/// Parse the output of `screen -ls`. Session lines start with a tab:
/// "\t10208.work\t(11/16/2026 07:57:43 PM)\t(Detached)"
fn parse_sessions(out: &str) -> Vec<Session> {
    let mut sessions = Vec::new();
    for line in out.lines() {
        if !line.starts_with('\t') {
            continue;
        }
        let fields: Vec<&str> = line
            .split('\t')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let Some(id) = fields.first() else { continue };
        let Some((pid, name)) = id.split_once('.') else {
            continue;
        };
        if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let status = if fields.len() > 1 {
            strip_parens(fields[fields.len() - 1]).to_string()
        } else {
            "Unknown".to_string()
        };
        let created = if fields.len() > 2 {
            strip_parens(fields[1]).to_string()
        } else {
            String::new()
        };
        sessions.push(Session {
            id: id.to_string(),
            pid: pid.to_string(),
            name: name.to_string(),
            created,
            status,
        });
    }
    sessions
}

/// The socket directory from the last line of `screen -ls`
/// ("3 Sockets in /run/screen/S-user.").
fn socket_dir(out: &str) -> Option<PathBuf> {
    out.lines().rev().find_map(|l| {
        let (_, dir) = l.split_once(" in /")?;
        l.contains("Socket").then(|| PathBuf::from(format!("/{}", dir.trim().trim_end_matches('.'))))
    })
}

fn list_sessions() -> Result<Vec<Session>, String> {
    // `screen -ls` exits non-zero in several normal situations, so only the
    // output matters.
    let out = output_within(Command::new("screen").arg("-ls"), COMMAND_LIMIT)
        .map_err(|e| format!("cannot run screen: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    if let Some(dir) = socket_dir(&text) {
        if let Ok(mut slot) = SOCKET_DIR.lock() {
            *slot = Some(dir);
        }
    }
    let mut list = parse_sessions(&text);
    // screen lists sockets in directory order, which shuffles; keep it stable.
    list.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.pid.cmp(&b.pid)));
    Ok(list)
}

/// Send a command to a running session (`screen -S <id> -X <args...>`).
fn screen_x(id: &str, args: &[&str]) -> Result<(), String> {
    let out = output_within(Command::new("screen").args(["-S", id, "-X"]).args(args), COMMAND_LIMIT)
        .map_err(|e| format!("cannot run screen: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let msg = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let text = if !msg.is_empty() { msg } else { err };
        Err(if text.is_empty() {
            format!("screen exited with {}", out.status)
        } else {
            text
        })
    }
}

fn valid_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() {
        return Err("Name must not be empty");
    }
    if name.starts_with('-') {
        return Err("Name must not start with '-'");
    }
    if name.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("Name must not contain whitespace");
    }
    Ok(())
}

// ───────────────────────────── terminal handling ─────────────────────────────

/// Ask the terminal for clicks, wheel and drags only. (crossterm's own
/// `EnableMouseCapture` also asks for every mouse movement; if the connection
/// then drops without a goodbye, the local terminal keeps reporting, and each
/// movement of the mouse shows up as typed rubbish like `;53;16M`.)
struct MouseOn;

impl crossterm::Command for MouseOn {
    fn write_ansi(&self, f: &mut impl std::fmt::Write) -> std::fmt::Result {
        f.write_str("\x1b[?1000h\x1b[?1002h\x1b[?1006h")
    }
}

/// Terminal settings from before the menu started, for [`on_fatal_signal`].
static mut SAVED_TTY: Option<libc::termios> = None;

/// Killed or hung up: give the terminal back before going (mouse reports off,
/// normal screen, cursor shown, line mode), so nothing is left switched on.
extern "C" fn on_fatal_signal(sig: libc::c_int) {
    const BYE: &[u8] =
        b"\x1b[?1006l\x1b[?1015l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?2004l\x1b[?1049l\x1b[?25h";
    // SAFETY: only async-signal-safe calls (write, tcsetattr, _exit); the
    // saved settings are written once, before the handler is installed.
    unsafe {
        libc::write(1, BYE.as_ptr().cast(), BYE.len());
        if let Some(tty) = &*std::ptr::addr_of!(SAVED_TTY) {
            libc::tcsetattr(0, libc::TCSANOW, tty);
        }
        libc::_exit(128 + sig);
    }
}

fn install_signal_handlers() {
    // SAFETY: plain libc calls; runs once, before any other thread uses the tty.
    unsafe {
        let mut tty: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(0, &mut tty) == 0 {
            *std::ptr::addr_of_mut!(SAVED_TTY) = Some(tty);
        }
        let handler = on_fatal_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGHUP, handler);
    }
}

fn init_terminal() -> io::Result<Term> {
    install_signal_handlers();
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, MouseOn, cursor::Hide)?;
    Terminal::new(CrosstermBackend::new(stdout))
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        DisableMouseCapture,
        LeaveAlternateScreen,
        cursor::Show
    );
}

/// Leave the TUI, run `cmd` with the real terminal, then come back.
fn run_foreground(term: &mut Term, cmd: &mut Command) -> io::Result<io::Result<ExitStatus>> {
    disable_raw_mode()?;
    execute!(
        term.backend_mut(),
        DisableMouseCapture,
        LeaveAlternateScreen,
        cursor::Show
    )?;
    let status = cmd.status();
    enable_raw_mode()?;
    execute!(
        term.backend_mut(),
        EnterAlternateScreen,
        MouseOn,
        cursor::Hide
    )?;
    term.clear()?;
    // Drop anything typed while the child was shutting down.
    while event::poll(Duration::from_millis(0))? {
        let _ = event::read()?;
    }
    Ok(status)
}

/// Show a session: run `cmd` (a `screen` command that attaches to the session
/// `target`, an id or a name) until the user leaves it. Also returns the id of
/// the session to open next when one was clicked in the top bar.
fn open_session(
    term: &mut Term,
    cmd: &mut Command,
    target: &str,
) -> io::Result<(io::Result<ExitStatus>, Option<embed::Hop>)> {
    if config().clickable_bars {
        let out = embed::run(term, cmd, target.to_string())?;
        Ok((out.status, out.hop))
    } else {
        let bars = spawn_bars(target.to_string());
        let result = run_foreground(term, cmd);
        drop(bars);
        Ok((result?, None))
    }
}

// ───────────────────────────── application state ─────────────────────────────

enum InputKind {
    New,
    Rename(Session),
}

enum Mode {
    Normal,
    Help,
    /// Typing a name filter for the list.
    Filter,
    Input { kind: InputKind, buf: String },
    ConfirmKill(Session),
}

struct App {
    /// Every session; `sessions` is the part matching `filter`.
    all: Vec<Session>,
    filter: String,
    sessions: Vec<Session>,
    table: TableState,
    preview: Vec<String>,
    preview_note: Option<String>,
    preview_dirty: bool,
    mode: Mode,
    /// (text, is_error)
    message: Option<(String, bool)>,
    last_refresh: Instant,
    /// Path this program was started from, to restart after an update.
    exe: Option<PathBuf>,
    /// Layout of the last frame, for mapping mouse/touch positions.
    screen: Rect,
    rows_area: Rect,
    fkeys_area: Rect,
    own_sty: Option<String>,
}

/// Private (0700) scratch directory for one hardcopy; removed right after use
/// so nothing is left behind even if mcscreen is killed later.
fn make_tmp_dir() -> Option<PathBuf> {
    let base = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(env::temp_dir);
    let dir = base.join(format!("mcscreen-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // `create` fails if the path already exists, so we never adopt a
    // directory somebody else prepared.
    fs::DirBuilder::new().mode(0o700).create(&dir).ok()?;
    Some(dir)
}

impl App {
    fn new() -> Self {
        let mut app = App {
            all: Vec::new(),
            filter: String::new(),
            sessions: Vec::new(),
            table: TableState::default(),
            preview: Vec::new(),
            preview_note: None,
            preview_dirty: true,
            mode: Mode::Normal,
            message: None,
            last_refresh: Instant::now(),
            exe: env::current_exe().ok(),
            screen: Rect::default(),
            rows_area: Rect::default(),
            fkeys_area: Rect::default(),
            own_sty: env::var("STY").ok().filter(|s| !s.is_empty()),
        };
        app.refresh_list();
        if let Some(w) = config().warnings.first() {
            app.error(format!("{w} ({})", setup::config_path().display()));
        }
        app
    }

    fn selected(&self) -> Option<&Session> {
        self.table.selected().and_then(|i| self.sessions.get(i))
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), false));
    }

    fn error(&mut self, msg: impl Into<String>) {
        self.message = Some((msg.into(), true));
    }

    /// Reload the session list, keeping the selection on the same PID.
    fn refresh_list(&mut self) {
        let prev_pid = self.selected().map(|s| s.pid.clone());
        let prev_idx = self.table.selected().unwrap_or(0);
        match list_sessions() {
            Ok(list) => self.all = list,
            Err(e) => {
                self.all.clear();
                self.error(e);
            }
        }
        let needle = self.filter.to_lowercase();
        self.sessions = self
            .all
            .iter()
            .filter(|s| needle.is_empty() || s.name.to_lowercase().contains(&needle))
            .cloned()
            .collect();
        let idx = if self.sessions.is_empty() {
            None
        } else {
            Some(
                prev_pid
                    .and_then(|pid| self.sessions.iter().position(|s| s.pid == pid))
                    .unwrap_or_else(|| prev_idx.min(self.sessions.len() - 1)),
            )
        };
        self.table.select(idx);
        self.last_refresh = Instant::now();
    }

    fn refresh_all(&mut self) {
        self.refresh_list();
        self.update_preview();
    }

    /// Periodic refresh. An attached session flashes a "Screen image written"
    /// notice on its display for each hardcopy, so those are only previewed on
    /// selection or manual refresh, never on the timer.
    fn tick(&mut self) {
        restart_if_updated(&self.exe);
        self.refresh_list();
        let detached = self
            .selected()
            .map(|s| !s.status.contains("Attached"))
            .unwrap_or(true);
        if detached {
            self.update_preview();
        }
    }

    fn select_index(&mut self, idx: usize) {
        if self.sessions.is_empty() {
            return;
        }
        let idx = idx.min(self.sessions.len() - 1);
        if self.table.selected() != Some(idx) {
            self.table.select(Some(idx));
            self.preview.clear();
            self.preview_note = Some("loading...".into());
            self.preview_dirty = true;
        }
    }

    fn move_selection(&mut self, delta: isize) {
        let cur = self.table.selected().unwrap_or(0) as isize;
        self.select_index((cur + delta).max(0) as usize);
    }

    /// Ask the selected session for a hardcopy of its current window and keep
    /// the last non-empty lines. Nothing is typed into the session.
    fn update_preview(&mut self) {
        self.preview_dirty = false;
        self.preview.clear();
        self.preview_note = None;
        let Some(sess) = self.selected().cloned() else {
            return;
        };
        if sess.status.contains("Dead") {
            self.preview_note = Some("session is dead (run `screen -wipe`)".into());
            return;
        }
        if self.own_sty.as_deref() == Some(sess.id.as_str()) {
            self.preview_note = Some("(this is the session mcscreen is running in)".into());
            return;
        }
        let Some(dir) = make_tmp_dir() else {
            self.preview_note = Some("preview unavailable (no private temp dir)".into());
            return;
        };
        let bytes = Self::hardcopy(&sess, &dir);
        let _ = fs::remove_dir_all(&dir);
        let bytes = match bytes {
            Ok(b) => b,
            Err(note) => {
                self.preview_note = Some(note);
                return;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<String> = text
            .lines()
            .map(|l| {
                l.trim_end()
                    .chars()
                    .map(|c| if c.is_control() { ' ' } else { c })
                    .collect::<String>()
            })
            .filter(|l| !l.trim().is_empty())
            .collect();
        let start = lines.len().saturating_sub(PREVIEW_LINES);
        self.preview = lines[start..].to_vec();
        if self.preview.is_empty() {
            self.preview_note = Some("(window is empty)".into());
        }
    }

    fn hardcopy(sess: &Session, dir: &std::path::Path) -> Result<Vec<u8>, String> {
        let file = dir.join(format!("preview-{}.txt", sess.pid));
        let path = file.to_string_lossy().into_owned();
        screen_x(&sess.id, &["hardcopy", &path]).map_err(|e| format!("preview unavailable: {e}"))?;
        // The session writes the file asynchronously; give it a moment.
        let deadline = Instant::now() + Duration::from_millis(400);
        while !file.exists() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(15));
        }
        if !file.exists() {
            return Err("no preview (session did not answer)".into());
        }
        thread::sleep(Duration::from_millis(15));
        Ok(fs::read(&file).unwrap_or_default())
    }

    // ───────────── actions ─────────────

    fn attach(&mut self, term: &mut Term) -> io::Result<()> {
        let Some(sess) = self.selected().cloned() else {
            self.error("No session selected");
            return Ok(());
        };
        self.attach_chain(term, sess)
    }

    fn is_own(&self, sess: &Session) -> bool {
        self.own_sty.as_deref() == Some(sess.id.as_str())
    }

    /// Attach to `sess`; while the user leaves with F3/F4, hop straight to
    /// the previous/next session without showing the manager in between.
    fn attach_chain(&mut self, term: &mut Term, mut sess: Session) -> io::Result<()> {
        loop {
            if self.is_own(&sess) {
                self.error("mcscreen is running inside that session - cannot attach to itself");
                break;
            }
            let _ = screen_x(&sess.id, &["setenv", "MCS_NAV", "none"]);
            // -d -r detaches the session from any other terminal first, so its
            // windows take the size of this terminal (not of a phone left attached).
            let (result, hop) =
                open_session(term, Command::new("screen").args(["-d", "-r", &sess.id]), &sess.id)?;
            match result {
                Ok(st) if st.success() => self.info(format!("Returned from {}", sess.id)),
                Ok(st) => {
                    self.error(format!("screen -d -r {} exited with {}", sess.id, st));
                    break;
                }
                Err(e) => {
                    self.error(format!("cannot run screen: {e}"));
                    break;
                }
            }
            // A session name clicked in the top bar, or F3/F4.
            let next = self.next_session(&sess, hop);
            match next {
                Some(next) => sess = next,
                None => break,
            }
        }
        self.refresh_list();
        if let Some(i) = self.sessions.iter().position(|s| s.pid == sess.pid) {
            self.table.select(Some(i));
        }
        self.update_preview();
        Ok(())
    }

    /// Which session to show after leaving `cur`, if any. `hop` is what was
    /// clicked in the bars (clickable mode); without it the session is asked
    /// whether F3/F4 was pressed.
    fn next_session(&mut self, cur: &Session, hop: Option<embed::Hop>) -> Option<Session> {
        match hop {
            Some(embed::Hop::Menu) => None,
            Some(embed::Hop::Step(step)) => self.neighbour(cur, step),
            Some(embed::Hop::Open(id)) => {
                self.refresh_list();
                self.all.iter().find(|s| s.id == id).cloned()
            }
            None => self.neighbour_requested(cur),
        }
    }

    /// After leaving `cur`: did the user press F3/F4 (previous/next session)?
    /// Returns the session to hop to.
    fn neighbour_requested(&mut self, cur: &Session) -> Option<Session> {
        let nav = screen_query(&cur.id, "$MCS_NAV")?;
        let step: isize = match nav.as_str() {
            "next" => 1,
            "prev" => -1,
            _ => return None,
        };
        let _ = screen_x(&cur.id, &["setenv", "MCS_NAV", "none"]);
        self.neighbour(cur, step)
    }

    /// The session `step` places after `cur` in the list (wrapping around).
    fn neighbour(&mut self, cur: &Session, step: isize) -> Option<Session> {
        self.refresh_list();
        // The whole list, not just the filtered part shown in the menu.
        let ring: Vec<&Session> = self
            .all
            .iter()
            .filter(|s| !self.is_own(s) && !s.status.contains("Dead"))
            .collect();
        let i = ring.iter().position(|s| s.pid == cur.pid)?;
        let n = ring.len() as isize;
        Some(ring[(i as isize + step).rem_euclid(n) as usize].clone())
    }

    fn create(&mut self, name: &str, term: &mut Term) -> io::Result<()> {
        // Without STY removed, `screen -S` inside a session would only open a
        // new window in that session instead of a new session.
        let (result, hop) = open_session(
            term,
            Command::new("screen").args(["-S", name]).env_remove("STY"),
            name,
        )?;
        let ok = match result {
            Ok(st) if st.success() => {
                self.info(format!("Returned from new session '{name}'"));
                true
            }
            Ok(st) => {
                self.error(format!("screen -S {name} exited with {st}"));
                false
            }
            Err(e) => {
                self.error(format!("cannot run screen: {e}"));
                false
            }
        };
        self.refresh_list();
        let created = self.sessions.iter().rposition(|s| s.name == name);
        if let Some(i) = created {
            self.table.select(Some(i));
            let sess = self.sessions[i].clone();
            if ok {
                if let Some(next) = self.next_session(&sess, hop) {
                    return self.attach_chain(term, next);
                }
            }
        }
        self.update_preview();
        Ok(())
    }

    fn rename(&mut self, sess: &Session, new_name: &str) {
        match screen_x(&sess.id, &["sessionname", new_name]) {
            Ok(()) => self.info(format!("Renamed {} -> {}.{}", sess.id, sess.pid, new_name)),
            Err(e) => self.error(format!("Rename failed: {e}")),
        }
        // The socket is renamed asynchronously.
        thread::sleep(Duration::from_millis(150));
        self.refresh_all();
    }

    /// Remove dead sessions (leftover sockets of crashed sessions).
    fn wipe_dead(&mut self) {
        let dead = self.all.iter().filter(|s| s.status.contains("Dead")).count();
        if dead == 0 {
            self.info("No dead sessions to remove");
            return;
        }
        let _ = output_within(Command::new("screen").arg("-wipe"), COMMAND_LIMIT);
        self.refresh_all();
        self.info(format!("Removed {dead} dead session{}", if dead == 1 { "" } else { "s" }));
    }

    /// Install the offered update; the menu then restarts into the new version.
    fn update(&mut self, term: &mut Term) -> io::Result<()> {
        let Some(version) = update_available() else {
            self.info(format!("mcscreen {} is up to date", env!("CARGO_PKG_VERSION")));
            return Ok(());
        };
        let Some(exe) = self.exe.clone() else {
            self.error("Cannot find the mcscreen program file; run: mcscreen --update");
            return Ok(());
        };
        match run_foreground(term, Command::new(&exe).arg("--update"))? {
            Ok(st) if st.success() => {
                self.info(format!("Updated to {version}"));
                restart_if_updated(&self.exe);
            }
            _ => self.error("Update failed - try again later or run: mcscreen --update"),
        }
        Ok(())
    }

    fn set_filter(&mut self, filter: String) {
        self.filter = filter;
        self.refresh_list();
        self.preview_dirty = true;
    }

    fn kill(&mut self, sess: &Session) {
        match screen_x(&sess.id, &["quit"]) {
            Ok(()) => self.info(format!("Killed {}", sess.id)),
            Err(e) => self.error(format!("Kill failed: {e}")),
        }
        thread::sleep(Duration::from_millis(150));
        self.refresh_all();
    }

    // ───────────── input ─────────────

    /// Returns Ok(true) when the application should quit.
    fn on_key(&mut self, key: KeyEvent, term: &mut Term) -> io::Result<bool> {
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => self.on_key_normal(key, term),
            // Any key closes the help window.
            Mode::Help => Ok(false),
            Mode::Filter => {
                let mut filter = self.filter.clone();
                match key.code {
                    KeyCode::Esc => filter.clear(),
                    KeyCode::Enter => {}
                    KeyCode::Backspace => {
                        filter.pop();
                        self.mode = Mode::Filter;
                    }
                    KeyCode::Char(c)
                        if !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                    {
                        if !c.is_whitespace() && filter.chars().count() < MAX_NAME_LEN {
                            filter.push(c);
                        }
                        self.mode = Mode::Filter;
                    }
                    _ => self.mode = Mode::Filter,
                }
                if filter != self.filter {
                    self.set_filter(filter);
                }
                Ok(false)
            }
            Mode::Input { kind, mut buf } => {
                match key.code {
                    KeyCode::Esc => {}
                    KeyCode::Enter => {
                        let name = buf.trim().to_string();
                        if let Err(e) = valid_name(&name) {
                            self.error(e);
                            self.mode = Mode::Input { kind, buf };
                        } else {
                            self.message = None;
                            match kind {
                                InputKind::New => self.create(&name, term)?,
                                InputKind::Rename(sess) => self.rename(&sess, &name),
                            }
                        }
                    }
                    KeyCode::Backspace => {
                        buf.pop();
                        self.mode = Mode::Input { kind, buf };
                    }
                    KeyCode::Char(c)
                        if !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                    {
                        if !c.is_whitespace() && buf.chars().count() < MAX_NAME_LEN {
                            buf.push(c);
                        }
                        self.mode = Mode::Input { kind, buf };
                    }
                    _ => self.mode = Mode::Input { kind, buf },
                }
                Ok(false)
            }
            Mode::ConfirmKill(sess) => {
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') => self.kill(&sess),
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                        self.info("Kill cancelled")
                    }
                    _ => self.mode = Mode::ConfirmKill(sess),
                }
                Ok(false)
            }
        }
    }

    /// Mouse and touch (a tap arrives as a left click). Returns Ok(true) to quit.
    fn on_mouse(&mut self, ev: MouseEvent, term: &mut Term) -> io::Result<bool> {
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let (col, row) = (ev.column, ev.row);
        let click = matches!(ev.kind, MouseEventKind::Down(MouseButton::Left));
        match self.mode {
            Mode::Normal => match ev.kind {
                MouseEventKind::ScrollUp => self.move_selection(-1),
                MouseEventKind::ScrollDown => self.move_selection(1),
                _ if !click => {}
                _ if hit(self.fkeys_area, col, row) => {
                    let i = (col - self.fkeys_area.x) as usize / fkey_cell_width(self.fkeys_area);
                    if let Some(n) = KEYS.get(i).and_then(|(n, _)| n.parse::<u8>().ok()) {
                        return self.on_key(key(KeyCode::F(n)), term);
                    }
                }
                _ if hit(self.rows_area, col, row) => {
                    let idx = self.table.offset() + (row - self.rows_area.y) as usize;
                    if idx < self.sessions.len() {
                        if self.table.selected() == Some(idx) {
                            // Second tap on the selected session opens it.
                            return self.on_key(key(KeyCode::Enter), term);
                        }
                        self.message = None;
                        self.select_index(idx);
                    }
                }
                _ => {}
            },
            Mode::Help if click => self.mode = Mode::Normal,
            // Dialogs: the bottom line holds two buttons (left = confirm,
            // right = cancel); a tap outside the dialog cancels.
            Mode::Input { .. } | Mode::ConfirmKill(_) if click => {
                let dialog = centered(self.screen, 56, 7);
                let confirm = matches!(self.mode, Mode::ConfirmKill(_));
                let code = if !hit(dialog, col, row) {
                    Some(KeyCode::Esc)
                } else if row == dialog.y + 5 {
                    let left = col < dialog.x + dialog.width / 2;
                    Some(match (confirm, left) {
                        (true, true) => KeyCode::Char('y'),
                        (true, false) => KeyCode::Char('n'),
                        (false, true) => KeyCode::Enter,
                        (false, false) => KeyCode::Esc,
                    })
                } else {
                    None
                };
                if let Some(code) = code {
                    return self.on_key(key(code), term);
                }
            }
            _ => {}
        }
        Ok(false)
    }

    fn on_key_normal(&mut self, key: KeyEvent, term: &mut Term) -> io::Result<bool> {
        self.message = None;
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::F(10) | KeyCode::Char('q') => return Ok(true),
            KeyCode::Char('c') if ctrl => return Ok(true),
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::PageUp => self.move_selection(-10),
            KeyCode::PageDown => self.move_selection(10),
            KeyCode::Home => self.select_index(0),
            KeyCode::End => self.select_index(usize::MAX),
            KeyCode::F(2) | KeyCode::Char('r') => {
                self.refresh_all();
                self.info("Refreshed");
            }
            KeyCode::Enter | KeyCode::F(3) => self.attach(term)?,
            KeyCode::F(7) => {
                self.mode = Mode::Input {
                    kind: InputKind::New,
                    buf: String::new(),
                }
            }
            KeyCode::F(4) => match self.selected().cloned() {
                Some(sess) => {
                    self.mode = Mode::Input {
                        buf: sess.name.clone(),
                        kind: InputKind::Rename(sess),
                    }
                }
                None => self.error("No session selected"),
            },
            KeyCode::F(8) => match self.selected().cloned() {
                Some(sess) => self.mode = Mode::ConfirmKill(sess),
                None => self.error("No session selected"),
            },
            KeyCode::F(1) | KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('/') => self.mode = Mode::Filter,
            KeyCode::Esc if !self.filter.is_empty() => self.set_filter(String::new()),
            KeyCode::Char('w') => self.wipe_dead(),
            KeyCode::Char('u') => self.update(term)?,
            _ => {}
        }
        Ok(false)
    }

    // ───────────── drawing ─────────────

    fn draw(&mut self, f: &mut Frame) {
        let area = f.area();
        self.screen = area;
        f.render_widget(Block::new().style(panel_style()), area);

        let [main, status, fkeys] = Layout::vertical([
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let [left, right] =
            Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)])
                .areas(main);

        self.draw_sessions(f, left);
        self.draw_details(f, right);
        self.draw_status(f, status);
        self.fkeys_area = fkeys;
        draw_fkeys(f, fkeys);

        match &self.mode {
            Mode::Normal | Mode::Filter => {}
            Mode::Help => draw_help(f, area),
            Mode::Input { kind, buf } => draw_input(f, area, kind, buf),
            Mode::ConfirmKill(sess) => draw_confirm(f, area, sess),
        }
    }

    fn draw_sessions(&mut self, f: &mut Frame, area: Rect) {
        let title = if self.filter.is_empty() && !matches!(self.mode, Mode::Filter) {
            " Sessions ".to_string()
        } else {
            format!(" Sessions matching \"{}\" ", self.filter)
        };
        let rows: Vec<Row> = self
            .sessions
            .iter()
            .map(|s| {
                Row::new(vec![
                    Cell::from(s.pid.clone()),
                    Cell::from(s.name.clone()),
                    Cell::from(s.status.clone()).style(status_style(&s.status)),
                ])
            })
            .collect();
        let table = Table::new(
            rows,
            [
                Constraint::Length(8),
                Constraint::Min(8),
                Constraint::Length(10),
            ],
        )
        .header(
            Row::new(vec!["ID/PID", "Name", "Status"]).style(
                Style::new()
                    .fg(Color::Yellow)
                    .bg(bg())
                    .add_modifier(Modifier::BOLD),
            ),
        )
        .block(panel_block(&title))
        .style(panel_style())
        .row_highlight_style(Style::new().fg(Color::Black).bg(accent()));
        f.render_stateful_widget(table, area, &mut self.table);
        // Rows start below the top border and the header line.
        self.rows_area = Rect::new(
            area.x + 1,
            area.y + 2,
            area.width.saturating_sub(2),
            area.height.saturating_sub(3),
        );

        if self.sessions.is_empty() {
            let inner = area.inner(ratatui::layout::Margin::new(2, 2));
            f.render_widget(
                Paragraph::new(if self.all.is_empty() {
                    "No screen sessions. Press F7 to create one."
                } else {
                    "No session matches. Esc shows all."
                })
                    .style(panel_style()),
                inner,
            );
        }
    }

    fn draw_details(&self, f: &mut Frame, area: Rect) {
        let block = panel_block(" Session Details & Live Preview ");
        let inner = block.inner(area);
        f.render_widget(block, area);

        let [meta, preview, hints] = Layout::vertical([
            Constraint::Length(5),
            Constraint::Min(2),
            Constraint::Length(3),
        ])
        .areas(inner);

        let label = Style::new().fg(Color::Yellow).bg(bg());
        let field = |name: &'static str, value: String| {
            Line::from(vec![
                Span::styled(format!(" {name:<9}"), label),
                Span::raw(value),
            ])
        };
        let meta_lines = match self.selected() {
            Some(s) => vec![
                field("Session", s.id.clone()),
                field("Name", s.name.clone()),
                field("PID", s.pid.clone()),
                Line::from(vec![
                    Span::styled(format!(" {:<9}", "Status"), label),
                    Span::styled(s.status.clone(), status_style(&s.status)),
                ]),
                field("Created", s.created.clone()),
            ],
            None => vec![Line::from(" No session selected")],
        };
        f.render_widget(Paragraph::new(meta_lines).style(panel_style()), meta);

        let pblock = Block::new()
            .borders(Borders::TOP)
            .border_style(border_style())
            .title(Span::styled(
                format!(" Live Preview (last {PREVIEW_LINES} lines) "),
                border_style(),
            ))
            .style(panel_style());
        let parea = pblock.inner(preview);
        f.render_widget(pblock, preview);
        let lines: Vec<Line> = if let Some(note) = &self.preview_note {
            vec![Line::styled(
                format!(" {note}"),
                Style::new().fg(Color::Gray).bg(bg()),
            )]
        } else {
            let skip = self.preview.len().saturating_sub(parea.height as usize);
            self.preview[skip..]
                .iter()
                .map(|l| Line::from(format!(" {l}")))
                .collect()
        };
        f.render_widget(
            Paragraph::new(lines).style(Style::new().fg(Color::White).bg(bg())),
            parea,
        );

        let hint = Style::new().fg(accent()).bg(bg());
        f.render_widget(
            Paragraph::new(vec![
                Line::styled(" Enter/F3 open  F7 new  F4 rename  F8 kill  r refresh", hint),
                Line::styled(
                    if config().fkeys {
                        " In session: F3/F4 session  F12 this menu"
                    } else {
                        " In session: C-a , . session  C-a m menu"
                    },
                    hint,
                ),
                Line::styled(" F1 help   / filter   Tab = extra terminal", hint),
            ])
            .style(panel_style()),
            hints,
        );
    }

    fn draw_status(&self, f: &mut Frame, area: Rect) {
        if matches!(self.mode, Mode::Filter) {
            let text = format!(
                " Filter: {}_    type a name   Enter = keep   Esc = show all",
                self.filter
            );
            let style = Style::new().fg(Color::Black).bg(accent());
            f.render_widget(Paragraph::new(text).style(style), area);
            return;
        }
        let (text, style) = match &self.message {
            Some((msg, true)) => (
                format!(" {msg}"),
                Style::new()
                    .fg(Color::White)
                    .bg(Color::Red)
                    .add_modifier(Modifier::BOLD),
            ),
            Some((msg, false)) => (
                format!(" {msg}"),
                Style::new().fg(Color::Black).bg(Color::Gray),
            ),
            None => {
                let n = self.sessions.len();
                let attached = self
                    .sessions
                    .iter()
                    .filter(|s| s.status.contains("Attached"))
                    .count();
                let sel = self
                    .selected()
                    .map(|s| format!("{} ({})", s.id, s.status))
                    .unwrap_or_else(|| "none".into());
                if let Some(v) = update_available() {
                    (
                        format!(
                            " New version {v} available (you have {}) - press u to update | \
                             {n} session{}",
                            env!("CARGO_PKG_VERSION"),
                            if n == 1 { "" } else { "s" }
                        ),
                        Style::new().fg(Color::Black).bg(Color::Yellow),
                    )
                } else {
                    (
                        format!(
                            " {n} session{} ({attached} attached) | Selected: {sel} | \
                             Enter open  F1 help",
                            if n == 1 { "" } else { "s" }
                        ),
                        Style::new().fg(Color::Black).bg(Color::Gray),
                    )
                }
            }
        };
        f.render_widget(Paragraph::new(text).style(style), area);
    }
}

// ───────────────────────────── drawing helpers ─────────────────────────────

fn panel_style() -> Style {
    Style::new().fg(Color::Gray).bg(bg())
}

fn border_style() -> Style {
    Style::new().fg(accent()).bg(bg())
}

fn panel_block(title: &str) -> Block<'_> {
    Block::bordered()
        .border_type(BorderType::Double)
        .border_style(border_style())
        .title(Span::styled(
            title,
            Style::new()
                .fg(Color::White)
                .bg(bg())
                .add_modifier(Modifier::BOLD),
        ))
        .style(panel_style())
}

fn status_style(status: &str) -> Style {
    let fg = if status.contains("Attached") {
        Color::LightGreen
    } else if status.contains("Dead") {
        Color::LightRed
    } else {
        Color::Gray
    };
    Style::new().fg(fg)
}

const KEYS: [(&str, &str); 7] = [
    ("1", "Help"),
    ("2", "Refresh"),
    ("3", "Open"),
    ("4", "Rename"),
    ("7", "New"),
    ("8", "Kill"),
    ("10", "Quit"),
];

fn fkey_cell_width(area: Rect) -> usize {
    (area.width as usize / KEYS.len()).max(4)
}

fn hit(r: Rect, col: u16, row: u16) -> bool {
    col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height
}

fn draw_fkeys(f: &mut Frame, area: Rect) {
    let cell = fkey_cell_width(area);
    let num = Style::new().fg(Color::White).bg(Color::Black);
    let lab = Style::new().fg(Color::Black).bg(accent());
    let mut spans = Vec::new();
    for (n, l) in KEYS {
        let n = format!("{n:>2}");
        let width = cell.saturating_sub(n.len());
        spans.push(Span::styled(n, num));
        spans.push(Span::styled(format!("{l:<width$.width$}"), lab));
    }
    f.render_widget(Paragraph::new(Line::from(spans)).style(lab), area);
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

fn draw_input(f: &mut Frame, area: Rect, kind: &InputKind, buf: &str) {
    let (title, prompt) = match kind {
        InputKind::New => (" New session ".to_string(), "Session name:".to_string()),
        InputKind::Rename(s) => (" Rename session ".to_string(), format!("New name for {}:", s.id)),
    };
    let dialog = Style::new().fg(Color::Black).bg(Color::Gray);
    let rect = centered(area, 56, 7);
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Double)
        .title(title)
        .title_alignment(Alignment::Center)
        .style(dialog);
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    if inner.height < 5 || inner.width < 6 {
        return;
    }
    let field_w = inner.width.saturating_sub(2) as usize;
    // Show the tail of the buffer when it is longer than the field.
    let count = buf.chars().count();
    let visible: String = buf
        .chars()
        .skip(count.saturating_sub(field_w.saturating_sub(1)))
        .collect();
    let shown = visible.chars().count();
    let lines = vec![
        Line::from(format!(" {prompt}")),
        Line::from(""),
        Line::from(vec![
            Span::raw(" "),
            Span::styled(
                format!("{visible:<field_w$}"),
                Style::new().fg(Color::Black).bg(accent()),
            ),
        ]),
        Line::from(""),
        Line::from(format!(" {:<26}{}", "[ Enter = OK ]", "[ Esc = Cancel ]")),
    ];
    f.render_widget(Paragraph::new(lines).style(dialog), inner);
    f.set_cursor_position((inner.x + 1 + shown as u16, inner.y + 2));
}

fn draw_help(f: &mut Frame, area: Rect) {
    let dialog = Style::new().fg(Color::Black).bg(Color::Gray);
    let rect = centered(area, 68, MENU_HELP.len() as u16 + 4);
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Double)
        .title(" Help ")
        .title_alignment(Alignment::Center)
        .title_bottom(" press any key to close ")
        .style(dialog);
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let mut lines = vec![Line::from("")];
    lines.extend(MENU_HELP.iter().map(|l| Line::from(format!(" {l}"))));
    f.render_widget(Paragraph::new(lines).style(dialog), inner);
}

fn draw_confirm(f: &mut Frame, area: Rect, sess: &Session) {
    let style = Style::new()
        .fg(Color::White)
        .bg(Color::Red)
        .add_modifier(Modifier::BOLD);
    let rect = centered(area, 56, 7);
    f.render_widget(Clear, rect);
    let block = Block::bordered()
        .border_type(BorderType::Double)
        .title(" Kill session ")
        .title_alignment(Alignment::Center)
        .style(style);
    let inner = block.inner(rect);
    f.render_widget(block, rect);
    let lines = vec![
        Line::from(""),
        Line::from(format!("Kill session {} ({})?", sess.id, sess.status)),
        Line::from("All of its windows and programs will be terminated."),
        Line::from(""),
        Line::from("[ y = Yes ]    [ n = No ]"),
    ];
    f.render_widget(
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .style(style),
        inner,
    );
}

// ───────────────────────────── main ─────────────────────────────

fn run(term: &mut Term, app: &mut App) -> io::Result<()> {
    loop {
        term.draw(|f| app.draw(f))?;
        // A short timeout while a preview is pending keeps arrow-key
        // navigation snappy and loads the preview as soon as the keys rest.
        let timeout = if app.preview_dirty {
            Duration::from_millis(40)
        } else {
            Duration::from_millis(250)
        };
        if event::poll(timeout)? {
            let quit = match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => app.on_key(key, term)?,
                Event::Mouse(ev) => app.on_mouse(ev, term)?,
                _ => false,
            };
            if quit {
                return Ok(());
            }
        } else if app.preview_dirty {
            app.update_preview();
        } else if matches!(app.mode, Mode::Normal) && app.last_refresh.elapsed() >= AUTO_REFRESH {
            app.tick();
        }
    }
}

/// If this program's file was replaced by a newer version (`mcscreen
/// --update` run anywhere), restart into the new one. Otherwise an mcscreen
/// left open on another device would keep running the old code.
fn restart_if_updated(exe: &Option<PathBuf>) {
    use std::os::unix::process::CommandExt;
    let Some(path) = exe else { return };
    let replaced = fs::read_link("/proc/self/exe")
        .map(|p| p.to_string_lossy().ends_with(" (deleted)"))
        .unwrap_or(false);
    if replaced && path.is_file() {
        restore_terminal();
        // Only returns if the restart failed; then carry on with the old code.
        let _ = Command::new(path).exec();
        let _ = enable_raw_mode();
        let _ = execute!(
            io::stdout(),
            EnterAlternateScreen,
            MouseOn,
            cursor::Hide
        );
    }
}

const INSTALLER_URL: &str =
    "https://raw.githubusercontent.com/stamateviorel/mcscreen/main/install.sh";

/// Run the official installer, which replaces this binary with the newest
/// release (in the directory this binary lives in).
fn self_update() -> i32 {
    println!("Current version: mcscreen {}", env!("CARGO_PKG_VERSION"));
    let script = format!(
        "set -e; if command -v curl >/dev/null 2>&1; then curl -fsSL {u}; \
         else wget -qO- {u}; fi | bash",
        u = INSTALLER_URL
    );
    let mut cmd = Command::new("bash");
    cmd.args(["-o", "pipefail", "-c", &script]);
    if let Some(dir) = env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
    {
        cmd.env("MCSCREEN_BIN_DIR", dir);
    }
    match cmd.status() {
        Ok(st) if st.success() => 0,
        Ok(_) => {
            eprintln!("mcscreen: update failed");
            1
        }
        Err(e) => {
            eprintln!("mcscreen: cannot run bash: {e}");
            1
        }
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None => {}
        Some("-h") | Some("--help") => {
            print!("{HELP}");
            return;
        }
        Some("-V") | Some("--version") => {
            println!("mcscreen {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Some("--update") | Some("update") => std::process::exit(self_update()),
        Some("--setup") => std::process::exit(setup::setup()),
        Some("--autostart") => {
            std::process::exit(setup::autostart(args.get(1).map(String::as_str)))
        }
        Some("--uninstall") => std::process::exit(setup::uninstall()),
        Some("--web") => std::process::exit(web::main(&args[1..])),
        Some(other) => {
            eprintln!("mcscreen: unknown argument '{other}'\n\n{HELP}");
            std::process::exit(2);
        }
    }

    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        hook(info);
    }));

    let result = (|| -> io::Result<()> {
        let mut term = init_terminal()?;
        let mut app = App::new();
        spawn_update_check();
        run(&mut term, &mut app)
    })();
    restore_terminal();
    if let Err(e) = result {
        eprintln!("mcscreen: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn top_bar_shows_the_part_around_the_current_session() {
        let w = [10, 10, 10, 10, 10, 10];
        // Everything fits: no markers needed.
        assert_eq!(bar_window(&w, Some(3), 70), (0, 6));
        assert_eq!(bar_window(&[], None, 80), (0, 0));
        // 44 columns: 10 for the label, 4 for the markers, room for three.
        assert_eq!(bar_window(&w, Some(0), 44), (0, 3));
        assert_eq!(bar_window(&w, Some(3), 44), (1, 4));
        assert_eq!(bar_window(&w, Some(5), 44), (3, 6));
        // The current session is shown even when it alone is too wide.
        assert_eq!(bar_window(&w, Some(2), 12), (2, 3));
        assert_eq!(bar_window(&w, None, 44), (0, 3));
    }

    #[test]
    fn parses_screen_ls() {
        let out = "There are screens on:\n\
                   \t2047391.screen\t(11/27/2026 09:02:08 PM)\t(Attached)\n\
                   \t10208.work\t(11/16/2026 07:57:43 PM)\t(Detached)\n\
                   \t777.my.dotted\t(Detached)\n\
                   4 Sockets in /run/screen/S-user.\n";
        let s = parse_sessions(out);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0].id, "2047391.screen");
        assert_eq!(s[0].pid, "2047391");
        assert_eq!(s[0].name, "screen");
        assert_eq!(s[0].status, "Attached");
        assert_eq!(s[0].created, "11/27/2026 09:02:08 PM");
        assert_eq!(s[1].status, "Detached");
        assert_eq!(s[2].name, "my.dotted");
        assert_eq!(s[2].created, "");
    }

    #[test]
    fn finds_socket_dir() {
        let out = "There is a screen on:\n\t1.a\t(Detached)\n1 Socket in /run/screen/S-me.\n";
        assert_eq!(socket_dir(out), Some(PathBuf::from("/run/screen/S-me")));
        assert_eq!(socket_dir("No Sockets found in /tmp/x y/s.\n"), Some(PathBuf::from("/tmp/x y/s")));
        assert_eq!(socket_dir("nothing"), None);
    }

    #[test]
    fn kills_commands_that_take_too_long() {
        let t = Instant::now();
        let r = output_within(Command::new("sleep").arg("5"), Duration::from_millis(200));
        assert!(r.is_err() && t.elapsed() < Duration::from_secs(2));
        let ok = output_within(Command::new("echo").arg("hi"), Duration::from_secs(2)).unwrap();
        assert_eq!(ok.stdout, b"hi\n");
    }

    #[test]
    fn parses_empty() {
        assert!(parse_sessions("No Sockets found in /run/screen/S-x.\n").is_empty());
    }

    #[test]
    fn compares_versions() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(!is_newer("0.5.0", "0.5.0"));
        assert!(!is_newer("0.4.9", "0.5.0"));
        assert!(!is_newer("garbage", "0.5.0"));
    }

    #[test]
    fn validates_names() {
        assert!(valid_name("work").is_ok());
        assert!(valid_name("").is_err());
        assert!(valid_name("-x").is_err());
        assert!(valid_name("a b").is_err());
    }
}
