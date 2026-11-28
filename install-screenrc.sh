#!/usr/bin/env bash
# Install (or refresh) the mcscreen block in ~/.screenrc. Safe to re-run:
# the block between the markers is replaced, everything else is kept.
set -euo pipefail

RC="${1:-$HOME/.screenrc}"
BEGIN='# >>> mcscreen >>>'
END='# <<< mcscreen <<<'

touch "$RC"
tmp="$(mktemp "${RC}.XXXXXX")"
trap 'rm -f "$tmp"' EXIT

# Copy everything outside an existing block.
awk -v b="$BEGIN" -v e="$END" '
    $0 == b { skip = 1; next }
    $0 == e { skip = 0; next }
    !skip
' "$RC" > "$tmp"

# Exactly one blank line between existing content and the block.
if [ -s "$tmp" ] && [ -n "$(tail -n 1 "$tmp")" ]; then
    echo >> "$tmp"
fi

cat >> "$tmp" <<'EOF'
# >>> mcscreen >>>
# Managed by mcscreen/install-screenrc.sh - edits inside this block are overwritten.
# Top bar: session name with its tabs in parentheses (active tab in brackets).
# (When mcscreen opens a session it replaces this with a live list of all sessions.)
hardstatus alwaysfirstline
hardstatus string '%{= kc} Session:%{= ck} %S %{= kw}(%-w%{= kW}[%n %t]%{= kw}%+w)'
# Bottom bar: the menu / shortcuts.
caption always '%{= ck} F12 Menu %{= kc} F3/F4 Prev/Next session   F2 New tab   F5/F6 Prev/Next tab %=mcscreen '
# Function keys (termcap names: k2..k6 = F2..F6, F2 = F12).
# F3/F4 leave a note for mcscreen and detach; mcscreen then opens the
# previous/next session straight away. F12 goes back to the mcscreen menu.
bindkey -k k2 screen
bindkey -k k3 eval 'setenv MCS_NAV prev' detach
bindkey -k k4 eval 'setenv MCS_NAV next' detach
bindkey -k k5 prev
bindkey -k k6 next
bindkey -k F2 eval 'setenv MCS_NAV none' detach
# <<< mcscreen <<<
EOF

chmod --reference="$RC" "$tmp" 2>/dev/null || true
mv "$tmp" "$RC"
trap - EXIT
echo "mcscreen block installed in $RC"
