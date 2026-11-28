# mcscreen

A Midnight Commander-style terminal UI for managing GNU `screen` sessions,
written in Rust with `ratatui` and `crossterm`.

- Left panel: all sessions from `screen -ls` (PID, name, status).
- Right panel: details of the selected session and a live preview of its
  current window (taken with `screen -X hardcopy`, nothing is typed into the
  session).
- Opening a session gives it two bars. The **top bar** lists all sessions,
  the current one highlighted, with the tabs of a session in parentheses; it
  refreshes every few seconds and scrolls (cut with `...`) when the list is
  longer than the terminal. The **bottom bar** shows the menu keys.
- F3/F4 inside a session jump straight to the previous/next session; F12
  goes back to the mcscreen menu.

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
| mcscreen | mouse / touch | tap a session to select, tap again to open; tap the bottom-bar buttons and dialog buttons; wheel scrolls |
| inside a session | F3 / F4 | jump straight to the previous / next session |
| inside a session | F12 | back to the mcscreen menu |
| inside a session | F2 | new tab in this session |
| inside a session | F5 / F6 | previous / next tab in this session |

## Install

One command, on any Linux machine:

```sh
curl -fsSL https://raw.githubusercontent.com/stamateviorel/mcscreen/main/install.sh | bash
```

Then type `mcscreen`. That is all.

What the installer does:

1. Installs GNU `screen` if it is missing (asks for your sudo password).
2. Puts the `mcscreen` program in `~/.local/bin`. On normal PCs and servers
   (x86_64) and on Raspberry Pi (64-bit and 32-bit, including Pi Zero) it
   downloads a ready-made binary, so you do **not** need Rust. On other
   machines it builds from source (needs Rust and `git`).
3. Adds the top bar and the F2-F6/F12 keys to `~/.screenrc`. Only a marked
   block is written; the rest of the file is left alone.
4. Adds `~/.local/bin` to your `PATH` if needed.

## Update

```sh
mcscreen --update
```

This downloads and installs the newest version; if you already have it,
nothing is downloaded. (On versions before 0.2.1,
run the install command above again instead - it does the same.) Running
sessions are not affected.

## Quick guide

1. Type `mcscreen`. You see your sessions on the left, a preview on the right.
2. No sessions yet? Press **F7**, type a name, press Enter. You are now inside
   the new session and can work as in any terminal.
3. Press **F4** to jump to the next session and **F3** to the previous one.
   The bar at the top shows all sessions; the one you are in is highlighted.
   The bar at the bottom reminds you of the keys.
4. Press **F12** to go back to the mcscreen menu. The session keeps running.
   There, pick a session with the arrow keys and press **Enter** to open it.
5. A *tab* is an extra terminal inside the same session (for example one
   for logs, one for a shell). Want several terminals inside one session? **F2** opens another tab,
   **F5**/**F6** switch tabs.
6. **F10** or `q` leaves mcscreen. Your sessions keep running in the
   background, even if you log out; start `mcscreen` again to return to them.
7. Everything in mcscreen also works with the mouse or a touch screen: tap a
   session to select it, tap it again to open it, tap the buttons in the
   bottom bar. (To select text with the mouse, hold Shift while dragging.)
8. To really end a session: select it and press **F8**, then `y`.

## Troubleshooting

- **`mcscreen: command not found`** - open a new terminal, or run
  `source ~/.bashrc`, or start it as `~/.local/bin/mcscreen`.
- **F3/F4 only work when the session was opened from mcscreen** - they hand
  over to mcscreen, which opens the neighbouring session. If you attached
  with plain `screen -r`, they just detach.
- **The F-keys do nothing inside an old session** - open it once from mcscreen
  with Enter; that adds the bar and keys to it.
- **Building from source instead** - clone the repository and run
  `MCSCREEN_FROM_SOURCE=1 ./install.sh` (needs Rust from https://rustup.rs and
  a C compiler).

## Uninstall

```sh
rm ~/.local/bin/mcscreen
```

and delete the lines between `# >>> mcscreen >>>` and `# <<< mcscreen <<<` in
`~/.screenrc`.

## Notes

- Sessions that are attached elsewhere are previewed only on selection or
  manual refresh, because each hardcopy shows a notice on attached displays.
- F2-F6 and F12 are taken by screen inside sessions, so programs running there
  no longer receive those keys.
- When mcscreen first adds the bars to an already running session, the
  window loses two rows and its top lines move into scrollback.
- Opening a session from mcscreen detaches it from any other terminal first
  (for example a phone you left connected), so its windows always take the
  size of the terminal you are using now. The other terminal drops back to
  its mcscreen menu.
- The key bar is at the bottom because GNU screen 4.x can only draw one bar
  at the top of the terminal.
- For the session you are in, the tabs are shown with their number and title
  (active one in brackets). For other sessions the bar shows the programs
  started in their tabs.
