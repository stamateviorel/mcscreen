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
# Top bar: mcscreen | session name | tabs (active one highlighted) | shortcut hints.
hardstatus alwaysfirstline
hardstatus string '%{= ck} mcscreen %{= kc} %S %{= kw}%-w%{= ck} %n %t %{= kw}%+w %=%{= kc}F2 New  F3 Prev  F4 Next  %{= ck} F12 Back '
# Function keys (termcap names: k2=F2, k3=F3, k4=F4, F2=F12).
bindkey -k k2 screen
bindkey -k k3 prev
bindkey -k k4 next
bindkey -k F2 detach
# <<< mcscreen <<<
EOF

chmod --reference="$RC" "$tmp" 2>/dev/null || true
mv "$tmp" "$RC"
trap - EXIT
echo "mcscreen block installed in $RC"
