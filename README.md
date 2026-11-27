# mcscreen

A Midnight Commander-style terminal UI for managing GNU `screen` sessions,
written in Rust with `ratatui` and `crossterm`.

- Left panel: all sessions from `screen -ls` (PID, name, status).
- Right panel: details of the selected session and a live preview of its
  current window (taken with `screen -X hardcopy`, nothing is typed into the
  session).
- Opening a session gives it a top bar with the session name and tab list;
  F12 detaches straight back to mcscreen.

## Keys

| Where | Key | Action |
|---|---|---|
| mcscreen | Up/Down, `j`/`k` | select a session |
| mcscreen | Enter, F3 | attach to the selected session |
| mcscreen | F7 | new session (asks for a name) and attach |
| mcscreen | F4 | rename the selected session |
| mcscreen | F8 | kill the selected session (asks `y`/`n`) |
| mcscreen | F2, `r` | refresh now |
| mcscreen | F10, `q` | quit (sessions keep running) |
| inside a session | F2 / F3 / F4 | new tab / previous tab / next tab |
| inside a session | F12 | detach back to mcscreen |

## Install

Requires GNU `screen` and a Rust toolchain.

```sh
cargo build --release
install -m 755 target/release/mcscreen ~/.local/bin/mcscreen
./install-screenrc.sh        # adds the top bar and F-key bindings to ~/.screenrc
```

`install-screenrc.sh` writes a marked block into `~/.screenrc` and replaces
that block when re-run, leaving the rest of the file alone.

## Notes

- Sessions that are attached elsewhere are previewed only on selection or
  manual refresh, because each hardcopy shows a notice on attached displays.
- F2/F3/F4/F12 are taken by screen inside sessions, so programs running there
  no longer receive those keys.
- When mcscreen first adds the top bar to an already running session, the
  window loses one row and its top line moves into scrollback.
