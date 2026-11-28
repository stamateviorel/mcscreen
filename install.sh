#!/usr/bin/env bash
# mcscreen installer. Run it from a clone, or straight from GitHub:
#
#   curl -fsSL https://raw.githubusercontent.com/stamateviorel/mcscreen/main/install.sh | bash
#
# It installs the mcscreen binary to ~/.local/bin and lets it add its bars and
# keys to ~/.screenrc. Safe to run again (it just updates).
set -euo pipefail

REPO="stamateviorel/mcscreen"
RAW="https://raw.githubusercontent.com/$REPO/main"
BIN_DIR="${MCSCREEN_BIN_DIR:-$HOME/.local/bin}"
BIN="$BIN_DIR/mcscreen"

say()  { printf '\033[1;36m==>\033[0m %s\n' "$*"; }
warn() { printf '\033[1;33m!!\033[0m  %s\n' "$*" >&2; }
die()  { printf '\033[1;31mERROR:\033[0m %s\n' "$*" >&2; exit 1; }

fetch() { # fetch <url> <destination>
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$1" -o "$2"
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$2" "$1"
    else
        die "need curl or wget to download files"
    fi
}

# Directory of this script when run from a clone; empty when piped from curl.
SRC_DIR=""
if [ -n "${BASH_SOURCE[0]:-}" ] && [ -f "${BASH_SOURCE[0]}" ]; then
    SRC_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
fi

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

[ "$(uname -s)" = "Linux" ] || die "mcscreen only supports Linux"

# ── 1. GNU screen ───────────────────────────────────────────────────────────
if ! command -v screen >/dev/null 2>&1; then
    say "GNU screen is not installed - trying to install it (may ask for your sudo password)"
    if   command -v apt-get >/dev/null 2>&1; then sudo apt-get install -y screen
    elif command -v dnf     >/dev/null 2>&1; then sudo dnf install -y screen
    elif command -v yum     >/dev/null 2>&1; then sudo yum install -y screen
    elif command -v pacman  >/dev/null 2>&1; then sudo pacman -S --noconfirm screen
    elif command -v zypper  >/dev/null 2>&1; then sudo zypper install -y screen
    elif command -v apk     >/dev/null 2>&1; then sudo apk add screen
    else die "please install GNU screen with your package manager, then run this again"
    fi
    command -v screen >/dev/null 2>&1 || die "screen is still missing - install it and run this again"
fi

# ── 2. the mcscreen binary ──────────────────────────────────────────────────
build_from_source() {
    say "Building mcscreen from source"
    if ! command -v cargo >/dev/null 2>&1 && [ -f "$HOME/.cargo/env" ]; then
        . "$HOME/.cargo/env"
    fi
    command -v cargo >/dev/null 2>&1 || die "no ready-made binary for $(uname -m) and Rust is not installed.
       Install Rust from https://rustup.rs and run this again."
    command -v cc >/dev/null 2>&1 || die "a C compiler is needed to build (e.g. sudo apt install build-essential)"
    local src="$SRC_DIR"
    if [ -z "$src" ] || [ ! -f "$src/Cargo.toml" ]; then
        command -v git >/dev/null 2>&1 || die "git is needed to download the source"
        git clone --depth 1 "https://github.com/$REPO.git" "$WORK/src"
        src="$WORK/src"
    fi
    (cd "$src" && cargo build --release)
    cp "$src/target/release/mcscreen" "$WORK/mcscreen"
}

# Ready-made static binaries exist for PCs/servers and Raspberry Pi.
case "$(uname -m)" in
    x86_64|amd64)   ASSET="mcscreen-x86_64-linux" ;;
    aarch64|arm64)  ASSET="mcscreen-aarch64-linux" ;;   # Raspberry Pi 3/4/5, 64-bit OS
    armv7l|armv8l)  ASSET="mcscreen-armv7-linux" ;;     # Raspberry Pi 2/3/4, 32-bit OS
    armv6l)         ASSET="mcscreen-armv6-linux" ;;     # Raspberry Pi Zero / 1
    *)              ASSET="" ;;
esac

# Compare a downloaded binary with the release's SHA256SUMS file. Releases
# made before checksums existed have no such file; those are accepted as is.
verify_checksum() { # verify_checksum <asset name> <file>
    command -v sha256sum >/dev/null 2>&1 || return 0
    fetch "https://github.com/$REPO/releases/latest/download/SHA256SUMS" "$WORK/SHA256SUMS" 2>/dev/null || return 0
    local expected actual
    expected="$(awk -v a="$1" '$2 == a { print $1 }' "$WORK/SHA256SUMS")"
    [ -n "$expected" ] || return 0
    actual="$(sha256sum "$2" | cut -d' ' -f1)"
    if [ "$expected" != "$actual" ]; then
        warn "checksum mismatch for $1 - not using the download"
        return 1
    fi
}

# Skip the download when the newest release is already installed.
latest=""
if command -v curl >/dev/null 2>&1; then
    latest="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/$REPO/releases/latest" 2>/dev/null \
        | sed -n 's|.*/tag/v||p')" || latest=""
fi
up_to_date=0
if [ "${MCSCREEN_FORCE:-0}" != "1" ] && [ -n "$latest" ] && [ -x "$BIN" ] \
    && [ "$("$BIN" --version 2>/dev/null)" = "mcscreen $latest" ]; then
    up_to_date=1
fi

got_binary=0
if [ "$up_to_date" = 1 ]; then
    :
elif [ "${MCSCREEN_FROM_SOURCE:-0}" != "1" ] && [ -n "$ASSET" ]; then
    say "Downloading the ready-made mcscreen binary ($ASSET)"
    if fetch "https://github.com/$REPO/releases/latest/download/$ASSET" "$WORK/mcscreen" \
        && verify_checksum "$ASSET" "$WORK/mcscreen" \
        && chmod +x "$WORK/mcscreen" && "$WORK/mcscreen" --version >/dev/null 2>&1; then
        got_binary=1
    else
        warn "download failed - falling back to building from source"
    fi
fi
if [ "$up_to_date" = 1 ]; then
    say "mcscreen $latest is already the latest version - nothing to download"
else
    [ "$got_binary" = 1 ] || build_from_source
    mkdir -p "$BIN_DIR"
    install -m 755 "$WORK/mcscreen" "$BIN"
    say "Installed $("$BIN" --version) to $BIN"
fi

# ── 3. ~/.screenrc (bars + keys) and the settings file ──────────────────────
"$BIN" --setup || warn "could not set up ~/.screenrc - run:  mcscreen --setup"

# ── 4. make sure the command is found ───────────────────────────────────────
case ":$PATH:" in
    *":$BIN_DIR:"*) ;;
    *)
        if [ "$BIN_DIR" = "$HOME/.local/bin" ] && ! grep -qs 'added by mcscreen installer' "$HOME/.bashrc"; then
            printf '\nexport PATH="$HOME/.local/bin:$PATH"  # added by mcscreen installer\n' >> "$HOME/.bashrc"
            say "Added ~/.local/bin to your PATH in ~/.bashrc"
        fi
        warn "Open a new terminal (or run:  source ~/.bashrc ) before typing mcscreen."
        ;;
esac

cat <<EOF

Done. Start it with:   mcscreen

  Up/Down   choose a session        F7   new session      F1  help
  Enter     open the session        F4   rename           F8  kill
  Inside a session:  F3/F4 previous/next session,  F12 back to the menu
  F10 / q   quit - your sessions keep running

Open the menu automatically when you log in over SSH:  mcscreen --autostart on
EOF
