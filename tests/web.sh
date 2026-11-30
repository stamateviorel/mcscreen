#!/usr/bin/env bash
# Tests of the web interface (`mcscreen --web`), in a private scratch setup:
# its own HOME, screen socket directory, port and certificate. Your sessions,
# settings and any running web service are not touched.
#
#   cargo build --release && tests/web.sh
#
# Part 1 (always): HTTPS API and terminal protocol, with python3.
# Part 2 (when Playwright is available): the page in a headless, phone-sized
#   Chromium. Enable with:  npm install playwright && npx playwright install chromium-headless-shell
#   (run from a directory whose node_modules is on NODE_PATH).
# BIN=<path> tests another binary; MCS_TEST_DIR=<dir> sets the scratch directory.
set -u
HERE="$(cd "$(dirname "$0")" && pwd)"
S=${MCS_TEST_DIR:-$(mktemp -d /tmp/mcsw.XXXXXX)}
export BIN=${BIN:-$HERE/../target/release/mcscreen}
PORT=${PORT:-18022}
mkdir -p "$S/s" "$S/home" "$S/shots"; chmod 700 "$S/s"; cd "$S"
export SCREENDIR="$S/s" HOME="$S/home"; unset STY XDG_CONFIG_HOME SCREENRC
CERT="$HOME/.config/mcscreen/web-ca.pem"
allquit(){ for s in $(screen -ls | grep -o "[0-9]*\.[A-Za-z0-9_-]*"); do screen -S "$s" -X quit; done
           SECONDS=0; while screen -ls | grep -q "^[[:space:]]*[0-9]*\."; do [ $SECONDS -gt 5 ] && break; done; }
serve(){ ( "$BIN" --web run > server.log 2>&1 & echo $! > server.pid )
         n=0; until curl -s --cacert "$CERT" "https://127.0.0.1:$PORT/" -o /dev/null 2>/dev/null; do n=$((n+1)); [ $n -gt 300 ] && { echo "server did not start"; cat server.log; exit 1; }; done; }
stop(){ kill "$(cat server.pid)" 2>/dev/null; }
trap 'stop; allquit' EXIT

allquit; rm -rf "$HOME/.config"
"$BIN" --setup > /dev/null
MCSCREEN_WEB_PASSWORD="test-pass-123" "$BIN" --web on --port "$PORT" --bind 127.0.0.1 --no-service > /dev/null || exit 1
"$BIN" --web name "Test box" orange > /dev/null || exit 1
rc=0

echo "──────── API and terminal protocol ────────"
serve
python3 -I "$HERE/web-api.py" "$PORT" "$CERT" test-pass-123 || rc=1
stop; allquit

echo "──────── upload folder settings ────────"
t(){ if [ "$2" = "$3" ]; then echo "PASS  $1"; else echo "FAIL  $1 (got: $2)"; rc=1; fi; }
curlq(){ curl -s --cacert "$CERT" -b jar -c jar -H "Origin: https://127.0.0.1:$PORT" "$@"; }
login(){ rm -f jar; curlq -o /dev/null -H 'Content-Type: application/json' -d '{"password":"test-pass-123"}' "https://127.0.0.1:$PORT/api/login"; }
"$BIN" --web uploads "$S/my files" > /dev/null; serve; login
out=$(curlq --data-binary "custom" -H 'Content-Type: application/octet-stream' "https://127.0.0.1:$PORT/api/upload?name=c.txt")
t "uploads go to the folder that was set" "$(cat "$S/my files/c.txt" 2>/dev/null)" "custom"
t "its path is reported" "$(echo "$out" | grep -c "my files/c.txt")" "1"
stop
"$BIN" --web uploads off > /dev/null; serve; login
code=$(curlq -o off.json -w '%{http_code}' --data-binary "nope" -H 'Content-Type: application/octet-stream' "https://127.0.0.1:$PORT/api/upload?name=d.txt")
t "uploads switched off: refused" "$code $(grep -c 'switched off' off.json)" "403 1"
t "and the page is told so" "$(curlq "https://127.0.0.1:$PORT/api/me" | grep -c '"upload":0')" "1"
stop
"$BIN" --web uploads on > /dev/null
t "switched on again: the default folder" "$("$BIN" --web uploads | grep -c "$HOME/uploads")" "1"

if node -e "require('playwright')" 2>/dev/null; then
  echo "──────── page in a phone-sized browser ────────"
  rm -f webvim.txt; screen -dmS aa; screen -dmS bb
  serve
  node "$HERE/web-browser.js" "$PORT" test-pass-123 "$S/shots" || rc=1
else
  echo "(browser part skipped: Playwright is not installed)"
fi
[ -z "${MCS_TEST_DIR:-}" ] && { stop; allquit; rm -rf "$S"; }
exit $rc
