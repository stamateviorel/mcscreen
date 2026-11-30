# mcscreen

A Midnight Commander-style menu for GNU `screen` sessions, written in Rust
with `ratatui` and `crossterm`.

- A menu with all sessions and a live preview of the selected one (nothing is
  typed into the session).
- Open, create, rename and kill sessions with single keys, mouse or touch.
- Optional web interface for phones and browsers, installable as an app.
- Inside a session, **F3/F4** jump straight to the previous/next session and
  **F12** returns to the menu.
- Two bars inside every session: the top bar lists all sessions (current one
  highlighted, tabs in parentheses, scrolling when it gets long); the bottom
  bar shows the keys.
- Opening a session takes it over from other terminals, so it always fits the
  device you are on (phone, laptop, ...).
- Quitting the menu never stops your sessions.

## Install

One command, on any Linux machine:

```sh
curl -fsSL https://raw.githubusercontent.com/stamateviorel/mcscreen/main/install.sh | bash
```

Then type `mcscreen`. That is all.

What the installer does:

1. Installs GNU `screen` if it is missing (asks for your sudo password).
2. Puts the `mcscreen` program in `~/.local/bin`. On PCs and servers (x86_64)
   and on Raspberry Pi (64-bit and 32-bit, including Pi Zero) it downloads a
   ready-made binary and checks its checksum, so you do **not** need Rust.
   Elsewhere it builds from source (needs Rust and `git`).
3. Adds a marked block to `~/.screenrc` for the bars and keys; the rest of
   the file is left alone.
4. Adds `~/.local/bin` to your `PATH` if needed.

## Quick guide

1. Type `mcscreen`. Your sessions are on the left, a preview on the right.
2. No sessions yet? Press **F7**, type a name, press Enter. You are now inside
   the new session and can work as in any terminal.
3. Press **F4** to jump to the next session and **F3** to the previous one.
   The bar at the top shows all sessions; the one you are in is highlighted.
4. Press **F12** to go back to the menu. The session keeps running.
5. A *tab* is an extra terminal inside the same session (for example one for
   logs, one for a shell). **F2** opens a tab, **F5**/**F6** switch tabs.
6. **F10** or `q` leaves the menu. Your sessions keep running in the
   background, even if you log out.
7. To really end a session: select it in the menu, press **F8**, then `y`.
8. **F1** in the menu shows all of this.

## Keys

| Where | Key | Action |
|---|---|---|
| menu | Up/Down, `j`/`k` | select a session |
| menu | Enter, F3 | open the selected session |
| menu | F7 / F4 / F8 | new / rename / kill |
| menu | F2, `r` | refresh |
| menu | `/` | filter the list by name (Esc shows all again) |
| menu | `w` | remove dead sessions |
| menu | `u` | install an update when one is offered |
| menu | F1, `?` | help |
| menu | F10, `q` | quit (sessions keep running) |
| menu | mouse / touch | tap a session to select, tap again to open; tap the buttons |
| in a session | F3 / F4 or `Ctrl-a ,` / `Ctrl-a .` | previous / next session |
| in a session | F12 or `Ctrl-a m` | back to the menu |
| in a session | F2 or `Ctrl-a c` | new tab |
| in a session | F5 / F6 or `Ctrl-a p` / `Ctrl-a n` | previous / next tab |

`Ctrl-a m` means: press Ctrl+A, let go, then press `m`.

## Open the menu automatically on SSH login

```sh
mcscreen --autostart on      # and: mcscreen --autostart off
```

When you connect over SSH the menu opens straight away; F10 gives you the
normal shell. It adds a marked block to `~/.bashrc`.

## Updates

When the menu starts it checks GitHub for a newer version and, if there is
one, shows a line at the bottom: press `u` to install it. Or from the shell:

```sh
mcscreen --update
```

If you already have the newest version nothing is downloaded. A menu that is
open on another device restarts itself into the new version.

## Settings

`~/.config/mcscreen/config` (created on install, everything commented out):

```
fkeys = off          # do not take F2-F6/F12 inside sessions (for htop, mc, ...)
update_check = off   # never contact GitHub on its own
clickable_bars = on  # bars inside sessions can be clicked / tapped (see below)
background = black   # black, blue or default
accent = cyan        # cyan, green, yellow, magenta, red, blue or white
```

After changing it run `mcscreen --setup` and reopen your sessions from the
menu. With `fkeys = off` the `Ctrl-a` shortcuts above keep working.

### Clickable bars (optional)

Normally the two bars inside a session are drawn by `screen` and cannot be
clicked. With `clickable_bars = on` mcscreen draws them itself:

- **Top bar** - click or tap a session name to open that session. `<` and `>`
  at the ends scroll the list when it does not fit.
- **Bottom bar** - buttons: `Menu`, `<Session`, `Session>`, `+Tab`, `<Tab`,
  `Tab>` (shortened on narrow phone screens).

All keys keep working as before. What to know before turning it on:

- Everything the session shows passes through mcscreen, which interprets it
  as an xterm-like terminal. If a program looks wrong, turn the setting off.
- mcscreen holds the mouse, so to select text hold **Shift** while dragging
  (the gesture differs between terminal apps). Mouse clicks are still passed
  on to programs that ask for the mouse.
- The setting is per device: one device can use it while another does not.

## Web interface (optional)

mcscreen can also serve your sessions to a browser: a terminal per session,
session tabs on top, and a row of touch keys (Esc, Tab, Ctrl, Alt, arrows,
PgUp/PgDn, tab switching) made for phones. It is off until you enable it.

```bash
mcscreen --web on          # asks for a password, then starts the service
```

It prints the addresses to open, e.g. `https://192.168.1.10:8022`. The
service starts again after a reboot. Other commands:

```bash
mcscreen --web status      # running? at which addresses?
mcscreen --web off         # stop and disable (sessions keep running)
mcscreen --web password    # change the password (signs everyone out)
mcscreen --web cert NAME   # new certificate, with an extra host name/address
mcscreen --web name "Garage" orange   # app name and colour of this server
mcscreen --web on --port 9000 --bind 10.0.0.2   # another port / one address only
```

In the page:

- Tap a session to open it; `+` creates one; `⋮` has rename, kill, new tab,
  copy screen text, paste, text size and sign out.
- **Scroll** back through the output with a finger (flick to keep it rolling)
  or the mouse wheel; a round button jumps back to the newest line. In
  programs that use the mouse themselves (mc, htop) the swipe scrolls inside
  the program instead.
- The page title shows the open session and the programs in its tabs, so
  browser tabs are easy to tell apart.
- When there are more sessions than fit in the top row, arrows at its ends
  show that there are more that way; tap one to move along. (Inside a
  session in the terminal, the top bar shows `<` and `>` the same way.)
- **Pinch** with two fingers to make the text bigger or smaller.
- **Copy and paste by touch:** hold a finger on a word to select it, keep
  dragging to select more; lifting the finger copies it and shows a small bar
  with Copy, Paste and Select all. Holding on empty space offers Paste.
  A handle hangs below each end of the selection: drag it to move that end
  one character at a time (past the top or bottom edge the output scrolls).
- **Copy and paste with mouse and keyboard:** selecting with the mouse copies
  (as in PuTTY); `Ctrl+C` copies when something is selected and interrupts
  otherwise; `Ctrl+V` pastes (`Ctrl+Shift+C` / `Ctrl+Shift+V` work too). To
  send a real `Ctrl+V` to a program, use the `Ctrl` key of the bottom row.
  If a program inside uses the mouse itself, hold `Shift` while selecting.
- **Upload files to the server:** "Upload file to the server" in the menu
  opens the phone's picker (files, photos, camera); on a laptop you can also
  drag files onto the page or paste a screenshot with `Ctrl+V`. The file is
  stored in `~/uploads` on the server and its path is put on the command line
  of the session, ready to use - for example to hand a file or picture to
  Claude Code. Up to 50 MB per file; an existing file is never overwritten
  (the new one gets a number); names are reduced to letters, digits and
  `. - _ +`. Another folder: `mcscreen --web uploads DIR`; no uploads at all:
  `mcscreen --web uploads off`.
- **Commands from the history:** while you type at a shell prompt, matching
  commands from the shell history are offered next to the cursor, newest
  first. Tap one to put it on the command line (Enter is left to you); the
  right-arrow key at the end of the line takes the first one; the cross
  hides the list. "Command history" in the menu shows the whole list with a
  filter. The list is the server's `~/.bash_history` (and `~/.zsh_history`)
  plus the commands entered through the page, which are kept in the browser
  and forgotten on sign-out. Bash writes its file only when a shell exits;
  for commands of other open shells to show up at once, add
  `PROMPT_COMMAND='history -a'` to `~/.bashrc`. Nothing is offered in
  programs without a shell prompt (`$ ` or `# `). Switch it off with
  "Suggest commands while typing" in the menu.
- The phone's keyboard appears only when asked for: with `⌨` or a tap on the
  terminal. Scrolling, the key bar and new output never bring it up, and once
  put away it stays away.
- Bottom row: `⌨` shows or hides the phone's keyboard, `Fn` swaps the row to
  F1-F12, Ins and Del. Keys repeat while held. Ctrl and Alt apply to the next
  key you type.
- Several sessions can stay open at once and switching is instant, or switch
  "Keep several sessions open" off to hold only one.
- A session shown here is detached from wherever else it was open (same as in
  the menu), and the other place says so and offers "Take it back".
- It reconnects by itself after the phone slept or the network changed.

**Install as an app (PWA).** mcscreen makes its own small certificate
authority and a server certificate signed by it. Until a phone trusts that
authority the browser warns once; accept it and the page works, but it cannot
be *installed* ("Add to home screen", full screen, own icon). To install:

1. On the phone open `https://<address>:8022/cert` (also offered in the `⋮`
   menu) - it downloads `mcscreen-ca.crt`.
2. Android: *Settings > Security > Encryption & credentials > Install a
   certificate > **CA certificate*** and pick the file. (Not "VPN & app user
   certificate" - that kind is not used for web pages.)
   iPhone: install the downloaded profile, then switch it on under *Settings >
   General > About > Certificate Trust Settings*.
3. Close the browser completely, open it again and load the page: the address
   bar must show a lock without a warning.
4. Open the `⋮` menu: it now shows **Install as app** (or tells you which
   entry of the browser's own menu to use). If something is still missing,
   the same place says what.

**Several servers.** Each server is its own app on the phone. So that they
can be told apart, a server's app carries its name (the host name unless you
choose one) and its own colour for the icon and the highlights in the page:
`mcscreen --web name "Garage" orange` (colours: cyan, green, orange, magenta,
yellow, red, blue, white; without one, a colour is picked from the name).
Each server has its own certificate authority to install. An app that is
already installed keeps its old name and icon - remove it and install again.

The server certificate lists the server's host name and addresses at the time
it was made. If you reach the server under another name or address, add it:
`mcscreen --web cert <name or address>`. That only renews the server
certificate - phones that already trust the authority need to do nothing.

**Security.** A web terminal is a login to your server, so:

- Use it on your home network or through a VPN (WireGuard, Tailscale). Do not
  forward the port to the internet.
- The password is stored hashed, logins last 30 days, and five wrong
  passwords block that address for five minutes.
- The encryption (HTTPS) uses a pure-Rust library that has not had a
  professional security audit. It keeps the binary free of system
  dependencies and is fine behind a VPN, which is the real protection.
  With your own reverse proxy use `mcscreen --web on --no-tls --bind 127.0.0.1`.
- Needs `openssl` (to create the certificate) and systemd (for the service;
  without it: `mcscreen --web on --no-service`, then `mcscreen --web run`).

Limits: the page remembers output from the moment a session is opened in it
(older history is in screen's copy mode, `Ctrl-a Esc`), full-screen programs
such as vim leave their redraws in that history. The browser asks once for
permission to read the clipboard the first time you paste.

## Troubleshooting

- **`mcscreen: command not found`** - open a new terminal, or run
  `source ~/.bashrc`, or start it as `~/.local/bin/mcscreen`.
- **htop / mc inside a session do not get their F-keys** - set `fkeys = off`
  (see Settings).
- **F3/F4 just detach** - the jump needs the session to be opened from the
  mcscreen menu; with plain `screen -r` there is nobody to open the next one.
- **No bars or keys in an old session** - open it once from the menu.
- **Stray text such as `;53;16M` appears when the mouse moves** (in Claude
  Code's fullscreen display, for example) - GNU screen rewrites the mouse
  reports of terminals of type `xterm-256color`, and the program then reads
  them as typed text. The block mcscreen keeps in `~/.screenrc` switches
  that off (`termcapinfo * 'Km=\E[M'`); run `mcscreen --setup` if the line is
  missing, then leave the session and open it again. The program inside
  keeps running.
- **Looking back at earlier output inside a session** - `Ctrl-a Esc`, then
  PgUp / PgDn or the arrow keys; `Esc` ends it. New tabs keep 5000 lines.
  In the web page, just scroll.
- **Building from source instead** - clone the repository and run
  `MCSCREEN_FROM_SOURCE=1 ./install.sh` (needs Rust from https://rustup.rs and
  a C compiler).

## Testing

`cargo test` runs the unit tests. `tests/functional.sh` (needs `tmux`) drives
the real program with simulated keys and mouse clicks in a private scratch
setup - both bar modes, switching sessions, full-screen programs, resizing,
and several menus working at the same time. `tests/web.sh` tests the web
interface the same way: the server with `python3`, and the page itself in a
headless phone-sized browser when Playwright is installed.

## Uninstall

```sh
mcscreen --uninstall
```

Removes the program, its blocks in `~/.screenrc` and `~/.bashrc`, and the
settings. Your screen sessions keep running.

## Notes

- Sessions attached on another terminal are previewed only when selected or
  refreshed by hand, because each preview shows a notice on that terminal.
- The bars take two rows. The key bar is at the bottom because GNU screen 4.x
  can only draw one bar at the top.
- For the session you are in, the top bar shows tabs with number and title;
  for other sessions it shows the programs started in their tabs.
- A session opened from the menu is shown on one device at a time; the device
  that opens it last gets it.

## Licence

MIT - see [LICENSE](LICENSE).
