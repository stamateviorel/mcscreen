#!/usr/bin/env bash
# Build the static release binaries into dist/ (maintainer script).
# Needs: rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl \
#        armv7-unknown-linux-musleabihf arm-unknown-linux-musleabihf
set -euo pipefail
cd "$(dirname "$0")"
mkdir -p dist
build() { # build <rust target> <asset name> [extra RUSTFLAGS]
    RUSTFLAGS="${3:-}" cargo build --release --target "$1"
    cp "target/$1/release/mcscreen" "dist/$2"
}
build x86_64-unknown-linux-musl      mcscreen-x86_64-linux
build aarch64-unknown-linux-musl     mcscreen-aarch64-linux "-C linker=rust-lld"
build armv7-unknown-linux-musleabihf mcscreen-armv7-linux   "-C linker=rust-lld"
build arm-unknown-linux-musleabihf   mcscreen-armv6-linux   "-C linker=rust-lld"
(cd dist && sha256sum mcscreen-*-linux > SHA256SUMS)
ls -l dist
