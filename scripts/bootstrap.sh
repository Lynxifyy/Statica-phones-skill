#!/usr/bin/env bash
# Install the Android SDK pieces Statica Phone needs.
#
# Usage: bootstrap.sh [--with-arm64] [extra sdkmanager packages...]
# Env:   ANDROID_HOME (default: $HOME/.statica/sdk), CMDLINE_TOOLS_VERSION,
#        STATICA_CMDLINE_SHA256 (pin the tools zip checksum),
#        STATICA_ABI (default: host arch), STATICA_IMAGE (default: google_apis
#        on arm64, default on x86_64), STATICA_ARM64=1 (same as --with-arm64)
set -euo pipefail

SDK=${ANDROID_HOME:-${STATICA_SDK:-$HOME/.statica/sdk}}
CMDLINE_TOOLS_VERSION=${CMDLINE_TOOLS_VERSION:-13114758}
API=${STATICA_API:-35}
case "$(uname -m)" in
  aarch64|arm64) HOST_ABI=arm64-v8a ;;
  *) HOST_ABI=x86_64 ;;
esac
ABI=${STATICA_ABI:-$HOST_ABI}
if [ -n "${STATICA_IMAGE:-}" ]; then
  IMAGE=$STATICA_IMAGE
elif [ "$HOST_ABI" = "arm64-v8a" ]; then
  IMAGE=google_apis
else
  IMAGE=default
fi

die() { printf 'bootstrap: %s\n' "$*" >&2; exit 1; }
log() { printf 'bootstrap: %s\n' "$*" >&2; }

# The Play image is the x86_64 ARM bridge. Verify the bridge declaration after
# install, including the split property files newer images use.
verify_arm_bridge() {
  local base="$SDK/system-images/android-${API}/google_apis_playstore/x86_64"
  local rel found=""
  for rel in build.prop system_ext/etc/build.prop product/etc/build.prop vendor/build.prop; do
    [ -f "$base/$rel" ] || continue
    if grep -qE 'libndk_translation\.so|libhoudini\.so|ro\.product\.cpu\.abilist=.*arm64-v8a' "$base/$rel"; then
      found=$rel
      break
    fi
  done
  if [ -n "$found" ]; then
    log "arm64 bridge: verified in $base/$found"
  else
    log "warning: no libndk/libhoudini/arm64 abilist under $base; translation may not work"
  fi
}

command -v java >/dev/null || die "no java found; install a JDK 17+ first (Debian: sudo apt-get install -y openjdk-21-jdk-headless)"
command -v unzip >/dev/null || die "unzip is required"
command -v curl >/dev/null || die "curl is required"

mkdir -p "$SDK"
avail_kb=$(df -Pk "$SDK" 2>/dev/null | awk 'NR==2{print $4}')
if [ -n "${avail_kb:-}" ] && [ "$avail_kb" -lt 8000000 ]; then
  log "warning: under 8 GB free under $SDK; system images and AVDs need several GB"
fi
mem_kb=$(awk '/MemTotal/{print $2}' /proc/meminfo 2>/dev/null || echo 0)
if [ "${mem_kb:-0}" -lt 4000000 ]; then
  log "warning: under 4 GB RAM; the emulator (especially TCG) will be very slow"
fi

mkdir -p "$SDK/cmdline-tools"
if [ ! -x "$SDK/cmdline-tools/latest/bin/sdkmanager" ]; then
  log "downloading command-line tools"
  tmp=$(mktemp -d)
  curl -fsSL -o "$tmp/tools.zip" \
    "https://dl.google.com/android/repository/commandlinetools-linux-${CMDLINE_TOOLS_VERSION}_latest.zip"
  if [ -n "${STATICA_CMDLINE_SHA256:-}" ]; then
    echo "${STATICA_CMDLINE_SHA256}  $tmp/tools.zip" | sha256sum -c - \
      || die "command-line tools checksum mismatch (STATICA_CMDLINE_SHA256)"
  fi
  unzip -tq "$tmp/tools.zip" >/dev/null || die "downloaded command-line tools zip is corrupt"
  unzip -q "$tmp/tools.zip" -d "$SDK/cmdline-tools"
  rm -rf "$SDK/cmdline-tools/latest"
  mv "$SDK/cmdline-tools/cmdline-tools" "$SDK/cmdline-tools/latest"
  rm -rf "$tmp"
fi

SDKMANAGER="$SDK/cmdline-tools/latest/bin/sdkmanager"
log "accepting licenses"
if ! yes | "$SDKMANAGER" --sdk_root="$SDK" --licenses >/dev/null 2>&1; then
  log "warning: sdkmanager --licenses exited non-zero (often harmless if licenses were already accepted)"
fi

packages=("platform-tools" "emulator" "system-images;android-${API};${IMAGE};${ABI}")
WITH_ARM64=${STATICA_ARM64:-0}
extra_packages=()
for arg in "$@"; do
  case "$arg" in
    --with-arm64) WITH_ARM64=1 ;;
    *) extra_packages+=("$arg") ;;
  esac
done
if [ "$WITH_ARM64" = "1" ] && [ "$HOST_ABI" = "x86_64" ]; then
  packages+=("system-images;android-${API};google_apis_playstore;x86_64")
elif [ "$WITH_ARM64" = "1" ]; then
  log "arm64 host: system images are native arm64-v8a; no x86_64 bridge needed"
fi
if [ ${#extra_packages[@]} -gt 0 ]; then packages+=("${extra_packages[@]}"); fi
log "installing: ${packages[*]}"
"$SDKMANAGER" --sdk_root="$SDK" --install "${packages[@]}"

if [ "$WITH_ARM64" = "1" ] && [ "$HOST_ABI" = "x86_64" ]; then
  verify_arm_bridge
fi

if command -v cargo >/dev/null; then
  log "building the statica CLI (Rust)"
  if ! "$(dirname "$0")/statica-build.sh" >/tmp/statica-build.log 2>&1; then
    log "CLI build failed; see /tmp/statica-build.log (scripts/phone.sh still works)"
  fi
else
  log "cargo not found: the Rust CLI is optional, scripts/phone.sh works without it"
  log "install Rust for the faster CLI: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal"
fi

cat >&2 <<EOF
bootstrap: done
export ANDROID_HOME=$SDK
export PATH=\$ANDROID_HOME/platform-tools:\$ANDROID_HOME/emulator:\$PATH
EOF
