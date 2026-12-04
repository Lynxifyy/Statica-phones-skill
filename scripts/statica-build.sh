#!/usr/bin/env bash
# Build the Statica Phone CLI (Rust) and install it under ~/.statica/bin.
#
# Usage: statica-build.sh [--prefix DIR]
# Env:   STATICA_PREFIX (default: $HOME/.statica/bin)
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
PREFIX=${STATICA_PREFIX:-$HOME/.statica/bin}
if [ "${1:-}" = "--prefix" ] && [ -n "${2:-}" ]; then PREFIX=$2; fi

if ! command -v cargo >/dev/null; then
  cat >&2 <<'EOF'
bootstrap: cargo not found.
Install Rust with:
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal
  . "$HOME/.cargo/env"
EOF
  exit 1
fi

cd "$ROOT"
cargo build --release
mkdir -p "$PREFIX"
install -m 0755 target/release/statica "$PREFIX/statica"
printf 'installed %s\n' "$PREFIX/statica" >&2
printf '%s\n' "$PREFIX/statica"
