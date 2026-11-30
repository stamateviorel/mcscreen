//! Settings, and the files mcscreen manages outside itself: the settings file,
//! its block in ~/.screenrc and the optional autostart block in ~/.bashrc.

use std::{
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::OnceLock,
};

use ratatui::style::Color;

// ───────────────────────────── settings ─────────────────────────────

pub struct Config {
    /// Bind F2-F6 and F12 inside sessions. The Ctrl-a shortcuts always work.
    pub fkeys: bool,
    /// Look for a newer release on GitHub when the menu starts.
    pub update_check: bool,
    /// mcscreen draws the bars inside sessions itself, so they can be clicked.
    pub clickable_bars: bool,
    pub background: Color,
    pub accent: Color,
    /// The same colours as GNU screen colour letters, for the bars.
    bg_letter: char,
    accent_letter: char,
    /// Problems found in the settings file.
    pub warnings: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            fkeys: true,
            update_check: true,
            clickable_bars: false,
            background: Color::Black,
            accent: Color::Cyan,
            bg_letter: 'k',
            accent_letter: 'c',
            warnings: Vec::new(),
        }
    }
}

const SAMPLE_CONFIG: &str = "\
# mcscreen settings. Remove the '#' in front of a line to change it, then run
#   mcscreen --setup
# and reopen your sessions from the mcscreen menu.

# F-keys inside sessions (F3/F4 previous/next session, F12 menu, F2 new tab,
# F5/F6 previous/next tab). Turn off if programs you run inside sessions need
# those keys themselves (htop, mc, ...). The Ctrl-a shortcuts always work:
#   Ctrl-a ,  previous session     Ctrl-a .  next session     Ctrl-a m  menu
#fkeys = off

# When the menu starts it asks GitHub whether a newer mcscreen exists and
# offers to update (press u). Turn off to never contact GitHub on its own.
#update_check = off

# Clickable bars. mcscreen draws the two bars inside a session itself, so you
# can click or tap them: a session name in the top bar opens that session, the
# buttons in the bottom bar open the menu, switch session or tab, or add a tab.
# Everything the session shows then passes through mcscreen. To select text
# with the mouse in this mode, hold Shift while dragging. If a program looks
# wrong, turn this off again.
#clickable_bars = on

# Colours. background: black, blue or default (the terminal's own).
# accent: cyan, green, yellow, magenta, red, blue or white.
#background = black
#accent = cyan
";

fn background_color(name: &str) -> Option<(Color, char)> {
    Some(match name {
        "black" => (Color::Black, 'k'),
        "blue" => (Color::Blue, 'b'),
        "default" => (Color::Reset, 'd'),
        _ => return None,
    })
}

fn accent_color(name: &str) -> Option<(Color, char)> {
    Some(match name {
        "cyan" => (Color::Cyan, 'c'),
        "green" => (Color::Green, 'g'),
        "yellow" => (Color::Yellow, 'y'),
        "magenta" => (Color::Magenta, 'm'),
        "red" => (Color::Red, 'r'),
        "blue" => (Color::Blue, 'b'),
        "white" => (Color::Gray, 'w'),
        _ => return None,
    })
}

pub fn parse_config(text: &str) -> Config {
    let mut c = Config::default();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            c.warnings.push(format!("settings line {}: expected 'name = value'", n + 1));
            continue;
        };
        let (key, value) = (key.trim().to_lowercase(), value.trim().to_lowercase());
        let switch = match value.as_str() {
            "on" | "yes" | "true" => Some(true),
            "off" | "no" | "false" => Some(false),
            _ => None,
        };
        let ok = match key.as_str() {
            "fkeys" => switch.map(|v| c.fkeys = v).is_some(),
            "update_check" => switch.map(|v| c.update_check = v).is_some(),
            "clickable_bars" => switch.map(|v| c.clickable_bars = v).is_some(),
            "background" => background_color(&value)
                .map(|(col, letter)| {
                    c.background = col;
                    c.bg_letter = letter;
                })
                .is_some(),
            "accent" => accent_color(&value)
                .map(|(col, letter)| {
                    c.accent = col;
                    c.accent_letter = letter;
                })
                .is_some(),
            _ => {
                c.warnings.push(format!("settings line {}: unknown setting '{key}'", n + 1));
                continue;
            }
        };
        if !ok {
            c.warnings.push(format!("settings line {}: bad value '{value}' for {key}", n + 1));
        }
    }
    c
}

fn home() -> PathBuf {
    env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

pub fn config_path() -> PathBuf {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".config"))
        .join("mcscreen")
        .join("config")
}

/// The settings, read once from the settings file (defaults if there is none).
pub fn config() -> &'static Config {
    static CONFIG: OnceLock<Config> = OnceLock::new();
    CONFIG.get_or_init(|| match fs::read_to_string(config_path()) {
        Ok(text) => parse_config(&text),
        Err(_) => Config::default(),
    })
}

// ───────────────────────────── bars and keys ─────────────────────────────

/// Colour switches for screen status strings.
pub struct BarStyle {
    /// Plain text.
    pub normal: String,
    /// Accent-coloured text.
    pub label: String,
    /// Highlighted (black on the accent colour).
    pub hi: String,
    /// Bright text.
    pub bright: String,
}

pub fn bar_style(c: &Config) -> BarStyle {
    let (b, a) = (c.bg_letter, c.accent_letter);
    BarStyle {
        normal: format!("%{{= {b}w}}"),
        label: format!("%{{= {b}{a}}}"),
        hi: format!("%{{= {a}k}}"),
        bright: format!("%{{= {b}W}}"),
    }
}

/// Bottom bar inside a session: the menu / shortcuts.
pub fn menu_bar(c: &Config) -> String {
    let s = bar_style(c);
    if c.fkeys {
        format!(
            "{} F12 Menu {} F3/F4 Prev/Next session   F2 New tab   F5/F6 Prev/Next tab %=mcscreen ",
            s.hi, s.label
        )
    } else {
        format!(
            "{} C-a m Menu {} C-a , / C-a . Prev/Next session   C-a c New tab   \
             C-a p / C-a n Prev/Next tab %=mcscreen ",
            s.hi, s.label
        )
    }
}

/// Top bar for sessions not (yet) opened from mcscreen: name and tabs.
fn static_top_bar(c: &Config) -> String {
    let s = bar_style(c);
    format!(
        "{} Session:{} %S {}(%-w{}[%n %t]{}%+w)",
        s.label, s.hi, s.normal, s.bright, s.normal
    )
}

/// Key bindings for a session. Leaving a session with "previous/next" stores
/// a note in the session's environment and detaches; mcscreen reads the note
/// and opens the neighbouring session straight away.
///
/// With `unbind_fkeys`, switched-off F-keys are explicitly released (needed
/// for sessions that already have them bound).
pub fn session_keys(c: &Config, unbind_fkeys: bool) -> Vec<String> {
    let mut keys = vec![
        "bind , eval 'setenv MCS_NAV prev' detach".to_string(),
        "bind . eval 'setenv MCS_NAV next' detach".to_string(),
        "bind m eval 'setenv MCS_NAV none' detach".to_string(),
    ];
    // termcap names: k2..k6 = F2..F6, F2 = F12
    let fkeys = [
        ("k2", "screen"),
        ("k3", "eval 'setenv MCS_NAV prev' detach"),
        ("k4", "eval 'setenv MCS_NAV next' detach"),
        ("k5", "prev"),
        ("k6", "next"),
        ("F2", "eval 'setenv MCS_NAV none' detach"),
    ];
    for (key, action) in fkeys {
        if c.fkeys {
            keys.push(format!("bindkey -k {key} {action}"));
        } else if unbind_fkeys {
            keys.push(format!("bindkey -k {key}"));
        }
    }
    keys
}

// ───────────────────────────── managed blocks ─────────────────────────────

const SCREENRC_BEGIN: &str = "# >>> mcscreen >>>";
const SCREENRC_END: &str = "# <<< mcscreen <<<";
const AUTOSTART_BEGIN: &str = "# >>> mcscreen autostart >>>";
const AUTOSTART_END: &str = "# <<< mcscreen autostart <<<";

/// Replace (or with `None`, remove) the lines between two marker lines in a
/// file, leaving everything else alone. Returns whether the file changed.
pub fn replace_block(path: &Path, begin: &str, end: &str, block: Option<&str>) -> io::Result<bool> {
    let original = match fs::read_to_string(path) {
        Ok(t) => Some(t),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if original.is_none() && block.is_none() {
        return Ok(false);
    }
    let mut kept: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in original.as_deref().unwrap_or("").lines() {
        if line.trim_end() == begin {
            skipping = true;
        } else if line.trim_end() == end {
            skipping = false;
        } else if !skipping {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    let mut text = kept.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    if let Some(block) = block {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&format!("{begin}\n{}\n{end}\n", block.trim_end()));
    }
    if original.as_deref() == Some(text.as_str()) {
        return Ok(false);
    }
    // Write next to the real file (following a symlink, e.g. from a dotfiles
    // manager) and rename into place so a crash never leaves half a file.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let tmp = target.with_extension(format!("mcscreen-tmp-{}", std::process::id()));
    fs::write(&tmp, &text)?;
    if let Ok(meta) = fs::metadata(&target) {
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(meta.permissions().mode()));
    }
    fs::rename(&tmp, &target).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })?;
    Ok(true)
}

fn screenrc_path() -> PathBuf {
    env::var_os("SCREENRC")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home().join(".screenrc"))
}

fn screenrc_block(c: &Config) -> String {
    let mut lines = vec![
        "# Managed by mcscreen: `mcscreen --setup` rewrites this block.".to_string(),
        format!("# Settings: {}", config_path().display()),
        "# Top bar: session name and its tabs (mcscreen swaps in a live list of all".to_string(),
        "# sessions when it opens one). Bottom bar: the menu / shortcuts.".to_string(),
    ];
    if c.clickable_bars {
        // mcscreen draws the bars itself in this mode.
        lines.truncate(2);
        lines.push("# clickable_bars is on: mcscreen draws the bars itself.".to_string());
    } else {
        lines.extend([
            "hardstatus alwaysfirstline".to_string(),
            format!("hardstatus string '{}'", static_top_bar(c)),
            format!("caption always '{}'", menu_bar(c)),
        ]);
    }
    lines.extend([
        "# Mouse reports of today's terminals start with ESC[< . When screen knows that".to_string(),
        "# as the terminal's \"mouse key\" (Km) it rewrites it to ESC[M, and programs that".to_string(),
        "# use the mouse (Claude Code, for one) then see the rest as typed text such as".to_string(),
        "# ;53;16M. With the classic value for Km the reports reach the program untouched".to_string(),
        "# (taking Km away would switch the mouse off on terminals not named xterm).".to_string(),
        "termcapinfo * 'Km=\\E[M'".to_string(),
        "# Lines kept per tab for looking back (Ctrl-a Esc, then PgUp/PgDn; Esc ends).".to_string(),
        "defscrollback 5000".to_string(),
    ]);
    lines.extend([
        "# Ctrl-a ,  /  Ctrl-a .  previous / next session, Ctrl-a m  menu.".to_string(),
        "# They leave a note for mcscreen and detach; mcscreen opens the neighbour.".to_string(),
    ]);
    lines.extend(session_keys(c, false));
    lines.join("\n")
}

/// `mcscreen --setup`: write the settings sample (if there is no settings
/// file yet) and the block in ~/.screenrc.
pub fn setup() -> i32 {
    let c = config();
    for w in &c.warnings {
        eprintln!("mcscreen: {w}");
    }
    let cfg = config_path();
    if !cfg.exists() {
        let made = cfg
            .parent()
            .map(fs::create_dir_all)
            .unwrap_or(Ok(()))
            .and_then(|_| fs::write(&cfg, SAMPLE_CONFIG));
        match made {
            Ok(()) => println!("Settings file created: {}", cfg.display()),
            Err(e) => eprintln!("mcscreen: cannot create {}: {e}", cfg.display()),
        }
    }
    let rc = screenrc_path();
    match replace_block(&rc, SCREENRC_BEGIN, SCREENRC_END, Some(&screenrc_block(c))) {
        Ok(true) => println!("mcscreen block written to {}", rc.display()),
        Ok(false) => println!("{} is already up to date", rc.display()),
        Err(e) => {
            eprintln!("mcscreen: cannot update {}: {e}", rc.display());
            return 1;
        }
    }
    // After an update the web interface should run the new version too.
    crate::web::restart_if_running();
    0
}

const AUTOSTART_BLOCK: &str = "\
# Open the mcscreen menu on interactive SSH logins (not inside screen).
# Quit mcscreen (F10) to get the normal shell. Turn off: mcscreen --autostart off
if [ -n \"$SSH_CONNECTION\" ] && [ -z \"$STY\" ] && [ -t 0 ] && [ -t 1 ] \\
    && [[ $- == *i* ]] && command -v mcscreen >/dev/null 2>&1; then
    mcscreen
fi";

/// `mcscreen --autostart on|off`: start the menu automatically on SSH login.
pub fn autostart(arg: Option<&str>) -> i32 {
    let bashrc = home().join(".bashrc");
    let block = match arg {
        Some("on") => Some(AUTOSTART_BLOCK),
        Some("off") => None,
        _ => {
            let on = fs::read_to_string(&bashrc)
                .map(|t| t.lines().any(|l| l.trim_end() == AUTOSTART_BEGIN))
                .unwrap_or(false);
            println!("Autostart on SSH login is {}.", if on { "on" } else { "off" });
            println!("Change it with:  mcscreen --autostart on   or   mcscreen --autostart off");
            return 0;
        }
    };
    match replace_block(&bashrc, AUTOSTART_BEGIN, AUTOSTART_END, block) {
        Ok(_) if block.is_some() => {
            println!("Autostart is on: mcscreen opens when you log in over SSH.");
            println!("(Added a marked block to {}.)", bashrc.display());
            0
        }
        Ok(_) => {
            println!("Autostart is off.");
            0
        }
        Err(e) => {
            eprintln!("mcscreen: cannot update {}: {e}", bashrc.display());
            1
        }
    }
}

/// `mcscreen --uninstall`: remove everything the installer and mcscreen added.
/// Running sessions are left alone.
pub fn uninstall() -> i32 {
    let mut failed = false;
    let mut step = |what: &str, result: io::Result<bool>| match result {
        Ok(true) => println!("Removed {what}"),
        Ok(false) => {}
        Err(e) => {
            eprintln!("mcscreen: could not remove {what}: {e}");
            failed = true;
        }
    };
    step(
        "the mcscreen block from ~/.screenrc",
        replace_block(&screenrc_path(), SCREENRC_BEGIN, SCREENRC_END, None),
    );
    step("the web interface service", crate::web::remove_service());
    let bashrc = home().join(".bashrc");
    step(
        "the autostart block from ~/.bashrc",
        replace_block(&bashrc, AUTOSTART_BEGIN, AUTOSTART_END, None),
    );
    step("the PATH line the installer added to ~/.bashrc", remove_path_line(&bashrc));
    if let Some(dir) = config_path().parent() {
        step(
            "the settings folder",
            match fs::remove_dir_all(dir) {
                Ok(()) => Ok(true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e),
            },
        );
    }
    match env::current_exe() {
        Ok(exe) => step(&format!("the program {}", exe.display()), fs::remove_file(&exe).map(|_| true)),
        Err(e) => step("the program", Err(e)),
    }
    println!("Your screen sessions keep running. Sessions that are open now keep the");
    println!("bars and keys until they are closed; new ones start without them.");
    i32::from(failed)
}

fn remove_path_line(bashrc: &Path) -> io::Result<bool> {
    let text = match fs::read_to_string(bashrc) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if !text.contains("# added by mcscreen installer") {
        return Ok(false);
    }
    let kept: Vec<&str> = text
        .lines()
        .filter(|l| !l.ends_with("# added by mcscreen installer"))
        .collect();
    let target = fs::canonicalize(bashrc).unwrap_or_else(|_| bashrc.to_path_buf());
    let tmp = target.with_extension(format!("mcscreen-tmp-{}", std::process::id()));
    fs::write(&tmp, kept.join("\n") + "\n")?;
    if let Ok(meta) = fs::metadata(&target) {
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(meta.permissions().mode()));
    }
    fs::rename(&tmp, &target)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_settings() {
        let c = parse_config(
            "# comment\nfkeys = off\naccent = green  # nice\nbackground=default\nupdate_check=no\n",
        );
        assert!(!c.fkeys);
        assert!(!c.update_check);
        assert_eq!(c.accent, Color::Green);
        assert_eq!(c.background, Color::Reset);
        assert!(c.warnings.is_empty());
        assert!(parse_config(SAMPLE_CONFIG).fkeys);
        assert!(parse_config(SAMPLE_CONFIG).warnings.is_empty());
    }

    #[test]
    fn reports_bad_settings() {
        let c = parse_config("fkeys = maybe\ncolour = red\nnonsense\n");
        assert_eq!(c.warnings.len(), 3);
        assert!(c.fkeys);
    }

    #[test]
    fn fkeys_off_drops_fkey_bindings() {
        let on = session_keys(&Config::default(), true);
        assert_eq!(on.len(), 9);
        let off = parse_config("fkeys = off");
        assert_eq!(session_keys(&off, false).len(), 3);
        assert!(session_keys(&off, true).iter().any(|k| k == "bindkey -k k2"));
        assert!(menu_bar(&off).contains("C-a m"));
    }

    #[test]
    fn replaces_block_idempotently() {
        let dir = env::temp_dir().join(format!("mcscreen-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let f = dir.join("rc");
        fs::write(&f, "first line\n").unwrap();
        assert!(replace_block(&f, "# B", "# E", Some("one")).unwrap());
        assert!(!replace_block(&f, "# B", "# E", Some("one")).unwrap());
        assert!(replace_block(&f, "# B", "# E", Some("two")).unwrap());
        assert_eq!(fs::read_to_string(&f).unwrap(), "first line\n\n# B\ntwo\n# E\n");
        assert!(replace_block(&f, "# B", "# E", None).unwrap());
        assert_eq!(fs::read_to_string(&f).unwrap(), "first line\n");
        fs::remove_dir_all(&dir).unwrap();
    }
}
