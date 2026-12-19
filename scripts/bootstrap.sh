#!/usr/bin/env bash
# Install the Android SDK pieces Statica Phone needs.
#
# Usage: bootstrap.sh [extra sdkmanager packages...]
# Env:   ANDROID_HOME (default: $HOME/.statica/sdk), CMDLINE_TOOLS_VERSION,
#        STATICA_ARM64=1 (also install the x86_64 Play image used by the arm64 layer)
set -euo pipefail

SDK=${ANDROID_HOME:-${STATICA_SDK:-$HOME/.statica/sdk}}
CMDLINE_TOOLS_VERSION=${CMDLINE_TOOLS_VERSION:-13114758}
API=${STATICA_API:-35}
IMAGE=${STATICA_IMAGE:-default}
ABI=${STATICA_ABI:-x86_64}

die() { printf 'bootstrap: %s\n' "$*" >&2; exit 1; }
log() { printf 'bootstrap: %s\n' "$*" >&2; }

command -v java >/dev/null || die "no java found; install a JDK 17+ first (Debian: sudo apt-get install -y openjdk-21-jdk-headless)"
command -v unzip >/dev/null || die "unzip is required"
command -v curl >/dev/null || die "curl is required"

mkdir -p "$SDK/cmdline-tools"
if [ ! -x "$SDK/cmdline-tools/latest/bin/sdkmanager" ]; then
  log "downloading command-line tools"
  tmp=$(mktemp -d)
  curl -fsSL -o "$tmp/tools.zip" \
    "https://dl.google.com/android/repository/commandlinetools-linux-${CMDLINE_TOOLS_VERSION}_latest.zip"
  unzip -q "$tmp/tools.zip" -d "$SDK/cmdline-tools"
  rm -rf "$SDK/cmdline-tools/latest"
  mv "$SDK/cmdline-tools/cmdline-tools" "$SDK/cmdline-tools/latest"
  rm -rf "$tmp"
fi

SDKMANAGER="$SDK/cmdline-tools/latest/bin/sdkmanager"
log "accepting licenses"
yes | "$SDKMANAGER" --sdk_root="$SDK" --licenses >/dev/null 2>&1 || true

packages=("platform-tools" "emulator" "system-images;android-${API};${IMAGE};${ABI}")
if [ "${STATICA_ARM64:-0}" = "1" ]; then
  packages+=("system-images;android-${API};google_apis_playstore;x86_64")
fi
if [ $# -gt 0 ]; then packages+=("$@"); fi
log "installing: ${packages[*]}"
"$SDKMANAGER" --sdk_root="$SDK" --install "${packages[@]}"

if command -v cargo >/dev/null; then
  log "building the statica CLI (Rust)"
  "$(dirname "$0")/statica-build.sh" >/dev/null || log "CLI build failed; phone.sh still works"
else
  log "cargo not found: the Rust CLI is optional, scripts/phone.sh works without it"
  log "install Rust for the faster CLI: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal"
fi

cat >&2 <<EOF
bootstrap: done
export ANDROID_HOME=$SDK
export PATH=\$ANDROID_HOME/platform-tools:\$ANDROID_HOME/emulator:\$PATH
EOF
