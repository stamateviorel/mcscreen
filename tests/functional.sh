#!/usr/bin/env bash
# Functional test of mcscreen: drives the real program through tmux with
# simulated keys and mouse clicks, in a private screen socket directory and a
# scratch HOME, so your own sessions and settings are never touched.
#
#   cargo build --release && tests/functional.sh
#
# Needs: tmux, screen, vim, less (mc is used when installed).
# BIN=<path> tests another binary; MCS_TEST_DIR=<dir> sets the scratch
# directory (keep it short: screen's socket paths are limited to ~100 bytes).
S=${MCS_TEST_DIR:-$(mktemp -d /tmp/mcst.XXXXXX)}
BIN=${BIN:-$(cd "$(dirname "$0")/.." && pwd)/target/release/mcscreen}
HERE="$(cd "$(dirname "$0")" && pwd)"
T="tmux -L ft"
pass=0; fail=0
ok()   { pass=$((pass+1)); echo "PASS  $*"; }
bad()  { fail=$((fail+1)); echo "FAIL  $*"; $T capture-pane -p -t m 2>/dev/null | grep -v '^ *$' | sed -n '1,4p;$p' | cut -c1-110 | sed 's/^/      | /'; screen -ls | grep -v Socket | sed 's/^/      # /'; }
scr()  { $T capture-pane -p -t m; }
escr() { $T capture-pane -e -p -t m; }
w()    { SECONDS=0; until scr | grep -q -- "$1"; do [ $SECONDS -gt ${2:-6} ] && return 1; done; return 0; }
gone() { SECONDS=0; while scr | grep -q -- "$1"; do [ $SECONDS -gt ${2:-6} ] && return 1; done; return 0; }
cur()  { SECONDS=0; until escr | sed -n 1p | grep -q "48;5;6m $1 "; do [ $SECONDS -gt 6 ] && return 1; done; return 0; }
att()  { SECONDS=0; until screen -ls | grep -q "\.$1[[:space:]].*Attached"; do [ $SECONDS -gt 6 ] && return 1; done; return 0; }
chk()  { if "${@:2}"; then ok "$1"; else bad "$1"; fi; }
click(){ $T send-keys -t m -l "$(printf '\033[<0;%d;%dM\033[<0;%d;%dm' $1 $2 $1 $2)"; }
keys() { $T send-keys -t m "$@"; }
typ()  { $T send-keys -t m -l "$1"; $T send-keys -t m Enter; }
colof(){ scr | sed -n "${2}p" | grep -bo -- "$1" | head -1 | cut -d: -f1; }
menu() { w "1Help"; }
start(){ $T kill-server 2>/dev/null; SECONDS=0; while $T has-session 2>/dev/null; do [ $SECONDS -gt 5 ] && break; done
         $T new-session -d -x ${1:-100} -y ${2:-30} -s m "$BIN" || $T new-session -d -x ${1:-100} -y ${2:-30} -s m "$BIN"; w "1Help"; }
# End every test session and wait until they are really gone.
allquit(){ for s in $(screen -ls | grep -o "[0-9]*\.[A-Za-z0-9_-]*"); do screen -S "$s" -X quit; done
           SECONDS=0; while screen -ls | grep -q "^[[:space:]]*[0-9]*\."; do [ $SECONDS -gt 5 ] && break; done; screen -wipe >/dev/null 2>&1; }

mkdir -p "$S"
export SCREENDIR="$S/s" HOME="$S/home" TMUX_TMPDIR="$S"; unset STY XDG_CONFIG_HOME SCREENRC
$T kill-server 2>/dev/null
[ -d "$S/s" ] && allquit
rm -rf "$S"; mkdir -p "$S/s" "$S/home/.config/mcscreen"; chmod 700 "$S/s"
cd "$S"
CFG="$HOME/.config/mcscreen/config"
echo "binary: $($BIN --version)"

echo "──────── clickable_bars = on ────────"
echo "clickable_bars = on" > "$CFG"; $BIN --setup >/dev/null
chk "setup: screenrc has no screen-drawn bars" bash -c "! grep -q '^hardstatus\|^caption' '$HOME/.screenrc'"
screen -dmS aa; screen -dmS bb; screen -dmS cc
start
keys Home Enter
chk "open session from menu" cur aa
chk "bottom buttons drawn" w " Menu   <Session   Session>   +Tab   <Tab   Tab> "
chk "top bar lists all sessions" w "Sessions: aa  bb  cc"
chk "no second (screen-drawn) bar" bash -c "! $T capture-pane -p -t m | grep -q 'F12 Menu'"

typ 'echo typed-$((6*7))'
chk "typing and output" w "^typed-42"
typ "clear; printf 'caf\\xc3\\xa9 \\xe6\\x97\\xa5\\xe6\\x9c\\xac \\xe2\\x9c\\x93 end\\n'"
chk "UTF-8 and wide characters" w "^café 日本 ✓ end"
typ "clear; printf '\\033[1;31mRED\\033[0m \\033[38;5;208mORANGE\\033[0m \\033[7mINV\\033[0m \\033[4mUL\\033[0m\\n'"
w "^RED ORANGE"
line=$(escr | grep "RED.*ORANGE" | tail -1 | cat -v)
chk "colours: bold red, 256-colour, inverse, underline" bash -c "echo '$line' | grep -q '\[1m.*38;5;1m.*RED.*38;5;208m.*ORANGE.*\[7m.*INV.*\[4m.*UL'"

typ "clear"; gone "ORANGE"
keys -l 'echo cursorcheck'
w "cursorcheck$"
row=$(scr | grep -n 'cursorcheck$' | tail -1 | cut -d: -f1); col=$(scr | sed -n "${row}p" | awk '{print length($0)}')
pos=$($T display-message -p -t m '#{cursor_x},#{cursor_y}')
chk "cursor is where the text ends ($pos)" [ "$pos" = "$col,$((row-1))" ]
keys Enter

typ "seq 1 200000 | tail -1; yes | head -300000 > /dev/null; seq 1 30000; echo flood-done"
chk "large output does not hang" w "^flood-done" 20
chk "last lines correct after flood" w "^30000$"

typ "clear; cat > paste.txt"; w "cat > paste.txt"
big=$(for i in $(seq 1 300); do printf 'line-%04d-abcdefghijklmnopqrstuvwxyz0123\n' $i; done)
$T send-keys -t m -l "$big"; keys Enter; keys C-d
SECONDS=0; until [ "$(wc -l < paste.txt 2>/dev/null)" = 300 ]; do [ $SECONDS -gt 10 ] && break; done
chk "large paste (300 lines, 12300 characters) arrives whole" [ "$(md5sum < paste.txt)" = "$(printf '%s\n' "$big" | md5sum)" ]

typ "clear; vim -u NONE v.txt"; w "v.txt"
keys -l 'ione'; keys Enter; keys -l 'two'; keys Escape; keys Up; keys -l 'Aplus'; keys Escape; keys -l ':wq'; keys Enter
SECONDS=0; until [ -s v.txt ]; do [ $SECONDS -gt 5 ] && break; done
chk "vim: Esc and arrow keys (file is 'oneplus/two')" [ "$(tr '\n' '/' < v.txt)" = "oneplus/two/" ]
chk "bars intact after full-screen program" w " Menu   <Session"

typ "clear; seq 1 500 | less"; w "^29$"
keys G
chk "less: full-screen paging" w "^500$"
keys q
typ "clear; echo after-less"
chk "screen restored after less" w "^after-less"

if command -v mc >/dev/null; then
  typ "clear; mc -x";
  chk "mc renders" w "10Quit"
  l=$(scr | grep -n "10Quit" | cut -d: -f1); c=$(colof "Quit" $l)
  click $((c+2)) $l
  if w "Do you really want to quit" 3; then keys Enter; fi
  chk "mouse click reaches a program that asks for it (mc quits on click)" gone "10Quit"
else echo "SKIP  mc not installed"; fi

typ "clear; printf '\\033[?1000h'; cat -v"; w "cat -v"
$T send-keys -t m -l "$(printf '\033[M 4*')"
chk "old-style mouse report is translated and passed on" w "\^\[\[M 4)"
keys C-c; typ "printf '\\033[?1000l'; clear"

typ "printf '\\a'; echo bell-sent"; chk "bell does not break the display" w "^bell-sent"

echo "-- bars"
click 60 30; click 95 1
typ "echo still-here"; chk "click on empty bar area does nothing" w "^still-here"
click 30 30; chk "+Tab button" w "aa (bash, bash)"
typ "echo tab-two"; w "^tab-two"
click 37 30; chk "<Tab button" gone "^tab-two"
click 44 30; chk "Tab> button" w "^tab-two"
c=$(colof " bb " 1); click $((c+3)) 1; chk "click session name (bb)" cur bb
click 22 30; chk "Session> button (cc)" cur cc
click 11 30; chk "<Session button (bb)" cur bb
keys F4; chk "F4 key next session (cc)" cur cc
keys F3; chk "F3 key previous session (bb)" cur bb
keys C-a .; chk "Ctrl-a . next session (cc)" cur cc
keys C-a ,; chk "Ctrl-a , previous session (bb)" cur bb
keys F2; chk "F2 new tab" w "bb (bash, bash)"
click 3 30; chk "Menu button returns to menu" menu
chk "nothing left attached" [ "$(screen -ls | grep -c Attached)" = 0 ]
keys Up; keys Down; keys Home
chk "menu keys work after leaving (arrows)" w "Selected: [0-9]*.aa"

echo "-- resize / narrow"
keys Enter; cur aa
$T resize-window -t m -x 60 -y 20; typ "clear; stty size"
chk "resize: session follows terminal size (18 rows x 60)" w "^18 60"
$T resize-window -t m -x 38 -y 20
chk "narrow screen: short button labels" w " Menu   <S   S>   +T   <T   T>"
for i in 1 2 3 4 5 6; do screen -dmS longname$i; done
SECONDS=0; until scr | sed -n 1p | grep -q ">$"; do [ $SECONDS -gt 6 ] && break; done
chk "long session list shows > marker" bash -c "$T capture-pane -p -t m | sed -n 1p | grep -q '>$'"
click 38 1; SECONDS=0; until scr | sed -n 1p | grep -q "^<"; do [ $SECONDS -gt 4 ] && break; done
chk "click > scrolls the list" bash -c "$T capture-pane -p -t m | sed -n 1p | grep -q '^<'"
$T resize-window -t m -x 100 -y 30
c=""; SECONDS=0; until c=$(colof " longname5 " 1) && [ -n "$c" ]; do [ $SECONDS -gt 6 ] && break; done
click $((c+4)) 1; chk "open a session far right in the list" cur longname5
for i in 1 2 3 4 6; do screen -S longname$i -X quit; done

echo "-- leaving in other ways"
keys C-a d; chk "Ctrl-a d detaches to menu" menu
keys Home Enter; cur aa
screen -S aa -X quit; chk "session killed from outside -> menu" menu
keys Home; w "Selected: [0-9]*.bb"; keys Enter; cur bb
( $T new-window -d -t m: "screen -d -r bb" ) ; chk "session taken over by another terminal -> menu" menu
chk "bb still alive after take-over" bash -c "screen -ls | grep -q '\.bb'"
$T kill-window -t m:1 2>/dev/null
keys Home; keys Enter; cur bb
typ "exit"; typ "exit"
chk "typing exit in the last tab ends the session -> menu" menu
chk "ended session is gone" bash -c "! screen -ls | grep -q '\.bb'"
menu; keys F7; w "Session name"; keys -l newone; keys Enter
chk "F7 new session opens in clickable mode" cur newone
typ "echo in-newone"; chk "new session usable" w "^in-newone"
pid=$(pgrep -f "^$BIN" | head -1)
$T kill-server
SECONDS=0; while kill -0 "$pid" 2>/dev/null; do [ $SECONDS -gt 6 ] && break; done
chk "terminal closed: mcscreen exits" bash -c "! kill -0 $pid 2>/dev/null"
chk "terminal closed: sessions keep running" bash -c "screen -ls | grep -q '\.newone'"
SECONDS=0; while screen -ls | grep -q "Attached"; do [ $SECONDS -gt 6 ] && break; done
chk "terminal closed: session is released (detached)" bash -c "! screen -ls | grep -q Attached"
chk "no leftover attach processes" bash -c "! pgrep -f 'screen -d -r [0-9]+\.' -u $(id -u) | xargs -r ps -o args= -p | grep -q newone"

echo "-- mcscreen running inside a session, fkeys off"
printf 'clickable_bars = on\nfkeys = off\n' > "$CFG"; $BIN --setup >/dev/null
allquit; screen -dmS aa; screen -dmS bb
start; keys Home Enter; cur aa
keys F4; typ "echo f4-not-taken"
chk "fkeys = off: F4 stays in the session" cur aa
keys C-a .; chk "fkeys = off: Ctrl-a . still switches" cur bb
click 3 30; menu; keys F10
echo "clickable_bars = on" > "$CFG"; $BIN --setup >/dev/null
allquit; screen -dmS aa; screen -dmS host
screen -S host -X stuff "$BIN\n"
$T kill-server 2>/dev/null; SECONDS=0; while $T has-session 2>/dev/null; do [ $SECONDS -gt 5 ] && break; done
$T new-session -d -x 100 -y 30 -s m "screen -r host"; w "1Help"
keys Home; w "Selected: [0-9]*.aa"; keys Enter
SECONDS=0; until screen -ls | grep -q "\.aa.*Attached"; do [ $SECONDS -gt 6 ] && break; done
chk "nested: open another session from mcscreen inside screen" bash -c "screen -ls | grep -q '\.aa.*Attached'"
typ "echo nested-ok"; chk "nested: typing works" w "nested-ok"
$T kill-server 2>/dev/null

echo "──────── clickable_bars off (normal mode, regression) ────────"
echo "# defaults" > "$CFG"; $BIN --setup >/dev/null
chk "setup: screen-drawn bars are back in screenrc" grep -q '^hardstatus alwaysfirstline' "$HOME/.screenrc"
allquit; screen -dmS aa; screen -dmS bb; screen -dmS cc
start; keys Home Enter
chk "normal: bottom bar by screen" w "F12 Menu  F3/F4 Prev/Next session"
chk "normal: top bar by screen" w "Sessions:  aa   bb  cc"
typ "echo normal-typed"; chk "normal: typing" w "^normal-typed"
if command -v mc >/dev/null; then
  typ "clear; mc -x"; w "10Quit"
  l=$(scr | grep -n "10Quit" | cut -d: -f1); c=$(colof "Quit" $l); click $((c+2)) $l
  if w "Do you really want to quit" 3; then keys Enter; fi
  chk "normal: mouse click reaches mc" gone "10Quit"
fi
typ "echo normal-after-mc"; w "^normal-after-mc"
keys F4; chk "normal: F4 next session" att bb
keys C-a ,; chk "normal: Ctrl-a , previous" att aa
keys F12; chk "normal: F12 back to menu" menu
r=$(scr | grep -n "bb  *Detached" | cut -d: -f1); click 12 $r; click 12 $r
chk "normal: double tap opens session" att bb
keys F12; menu; click 90 30
SECONDS=0; while $T has-session -t m 2>/dev/null; do [ $SECONDS -gt 5 ] && break; done
chk "normal: Quit button" bash -c "! $T has-session -t m 2>/dev/null"
chk "sessions survive quitting" [ "$(screen -ls | grep -c Detached)" = 3 ]

echo "──────── switching a session between the two modes ────────"
echo "clickable_bars = on" > "$CFG"
start; keys Home Enter; cur aa
chk "session last used in normal mode: screen bars removed" bash -c "S=0; while $T capture-pane -p -t m | grep -q 'F12 Menu'; do S=\$((S+1)); [ \$S -gt 300 ] && exit 1; done"
chk "its earlier text is still there" w "^normal-after-mc"
click 3 30; menu; keys F10
echo "# defaults" > "$CFG"
start; keys Home Enter
chk "back in normal mode: screen bars return" w "F12 Menu  F3/F4"
keys F12; menu; keys F10

echo "──────── other menus listing sessions at the same time ────────"
for mode in "# defaults" "clickable_bars = on"; do
  echo "$mode" > "$CFG"; $BIN --setup >/dev/null
  allquit; screen -dmS aa; screen -dmS bb; screen -dmS cc
  touch "$S/run"; for k in 1 2 3; do ( while [ -e "$S/run" ]; do timeout 5 screen -ls >/dev/null 2>&1; done ) & done
  start; keys Home Enter; att aa
  good=0; order=(bb cc aa)
  for i in $(seq 0 29); do keys F4; if att ${order[$((i%3))]}; then good=$((good+1)); else menu && { keys Home; keys Enter; att aa; }; fi; done
  rm -f "$S/run"; wait 2>/dev/null
  chk "[$mode] F4 hop under contention: $good of 30 worked" [ $good = 30 ]
  chk "[$mode] no stray query sockets left" bash -c "! ls '$S/s' | grep -q query"
  keys C-a d; menu; keys F10
done

echo "──────── more sessions than fit in the top bar ────────"
top(){ scr | sed -n 1p; }
wtop(){ SECONDS=0; until top | grep -q -- "$1"; do [ $SECONDS -gt 8 ] && return 1; done; return 0; }
for mode in "# defaults" "clickable_bars = on"; do
  echo "$mode" > "$CFG"; $BIN --setup >/dev/null
  allquit; for n in alpha bravo charlie delta echo foxtrot; do screen -dmS sess-$n; done
  start 60 30; keys Home Enter
  chk "[$mode] first session: '>' tells there are more to the right" wtop '> *$'
  chk "[$mode] and no '<' at the left" bash -c "! $T capture-pane -p -t m | sed -n 1p | grep -q 'Sessions: \?<'"
  keys F3
  chk "[$mode] last session: '<' tells there are more to the left" wtop 'Sessions: \?<'
  chk "[$mode] and no '>' at the right" bash -c "! $T capture-pane -p -t m | sed -n 1p | grep -q '> *\$'"
  keys F12; menu; keys F10
done

echo "──────── killed or hung up: the terminal is given back ────────"
mflag(){ $T display-message -p -t m "#{mouse_any_flag}#{mouse_all_flag}"; }
for mode in "# defaults" "clickable_bars = on"; do
  echo "$mode" > "$CFG"; $BIN --setup >/dev/null
  allquit; screen -dmS aa
  $T kill-server 2>/dev/null; SECONDS=0; while $T has-session 2>/dev/null; do [ $SECONDS -gt 5 ] && break; done
  $T new-session -d -x 100 -y 30 -s m "bash --norc --noprofile"; typ "$BIN"; menu
  chk "[$mode] menu asks for clicks, not for every mouse movement" [ "$(mflag)" = 10 ]
  pkill -TERM -x "$(basename "$BIN" | cut -c1-15)"
  chk "[$mode] killed in the menu: mouse reports are switched off" bash -c "for i in 1 2 3 4 5 6 7 8 9 10; do [ \"\$($T display-message -p -t m '#{mouse_any_flag}')\" = 0 ] && exit 0; read -t 0.3 < /dev/zero; done; exit 1"
  typ "echo back-$((20+3))"
  chk "[$mode] and the shell is usable again" w "^back-23"
done

echo "──────── mouse reports through screen (real pty) ────────"
$T kill-server 2>/dev/null; allquit
while read -r line; do
  echo "$line"
  case "$line" in PASS*) pass=$((pass+1));; FAIL*) fail=$((fail+1));; esac
done < <(python3 -I "$HERE/mouse-pty.py" "$S/p" "$BIN" 2>&1 || true)
export SCREENDIR="$S/s" HOME="$S/home"

$T kill-server 2>/dev/null; allquit
echo; echo "RESULT: $pass passed, $fail failed"
[ -z "${MCS_TEST_DIR:-}" ] && rm -rf "$S"
[ "$fail" = 0 ]
