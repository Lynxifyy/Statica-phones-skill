#!/usr/bin/env bash
# Statica Phone: disposable headless Android device on the agent's CPU/RAM.
#
# Usage: phone.sh <command> [options]
#   up        Boot (or reuse) a device. Prints its adb serial on success.
#   wait      Block until a device finishes booting.
#   status    Show devices, Android version, and boot state.
#   install   Install one or more APKs (or a directory of split APKs).
#   launch    Start an app by package name.
#   shot      Capture a PNG screenshot from the device.
#   ui        Dump the on-screen accessibility tree as text.
#   tap/swipe/text/key  Send input events.
#   logs      Dump logcat, optionally only crashes.
#   shell     Run an adb shell command.
#   smoke     Install + launch + screenshot + crash scan, write a report.
#   compile-speed PKG  AOT-compile an installed app (faster TCG startup).
#   pull      Copy a file from the device (pull REMOTE [LOCAL]).
#   push      Copy a file to the device (push LOCAL REMOTE).
#   forward   adb forward LOCAL REMOTE.
#   reverse   adb reverse REMOTE LOCAL.
#   dismiss   Close ANR/error dialogs and print the focused window.
#   doctor    Print SDK, emulator, acceleration and arm64 status.
#   down      Shut the device down.
set -euo pipefail

SDK=${ANDROID_HOME:-${STATICA_SDK:-$HOME/.statica/sdk}}
ADB="$SDK/platform-tools/adb"
EMULATOR="$SDK/emulator/emulator"
AVDMANAGER="$SDK/cmdline-tools/latest/bin/avdmanager"
STATE=${STATICA_STATE:-$HOME/.statica/run}

API=35
case "$(uname -m)" in
  aarch64|arm64) ABI=arm64-v8a; IMAGE=google_apis ;;
  *) ABI=x86_64; IMAGE=default ;;
esac
TRANSLATION=0
PORT=5554
MEMORY=2048
CORES=2
BOOT_TIMEOUT=${STATICA_BOOT_TIMEOUT:-1800}
COLD=0

mkdir -p "$STATE"

die() { printf 'statica: %s\n' "$*" >&2; exit 1; }
log() { printf 'statica: %s\n' "$*" >&2; }

require_sdk() {
  [ -x "$ADB" ] || die "platform-tools missing under $SDK; run scripts/bootstrap.sh"
  [ -x "$EMULATOR" ] || die "emulator missing under $SDK; run scripts/bootstrap.sh"
}

serial() { printf 'emulator-%s' "$PORT"; }

detect_accel() {
  if [ -r /dev/kvm ] && [ -w /dev/kvm ]; then
    ACCEL="-accel on"
  else
    # The emulator refuses TCG unless this opt-in variable is set.
    export ANDROID_I_WANT_MY_TCG=yes
    ACCEL="-accel off"
  fi
}

avd_name() {
  local base="statica-api${API}-${IMAGE}-${ABI}"
  if [ "$PORT" = 5554 ]; then printf '%s' "$base"; else printf '%s-p%s' "$base" "$PORT"; fi
}

# avdmanager writes hw.gpu.enabled=no, which makes the emulator ignore
# -gpu swiftshader_indirect and render a black framebuffer. Enforce the host
# GPU on AVDs created by older runs too, not just fresh ones.
force_gpu_config() {
  local cfg="${STATICA_AVD_HOME:-$HOME/.android/avd}/$1.avd/config.ini"
  [ -f "$cfg" ] || return 0
  sed -i -E \
    's/^hw\.gpu\.enabled=.*/hw.gpu.enabled=yes/; s/^hw\.gpu\.mode=.*/hw.gpu.mode=swiftshader_indirect/' \
    "$cfg"
  grep -q '^hw\.gpu\.enabled=' "$cfg" || echo 'hw.gpu.enabled=yes' >>"$cfg"
  grep -q '^hw\.gpu\.mode=' "$cfg" || echo 'hw.gpu.mode=swiftshader_indirect' >>"$cfg"
}

parse_up_args() {
  while [ $# -gt 0 ]; do
    case "$1" in
      --api) API=$2; shift 2 ;;
      --image) IMAGE=$2; shift 2 ;;
      --abi) ABI=$2; shift 2 ;;
      --memory) MEMORY=$2; shift 2 ;;
      --cores) CORES=$2; shift 2 ;;
      --cold) COLD=1; shift ;;
      *) die "unknown up option: $1" ;;
    esac
  done
  case "$(uname -m)" in
    x86_64|amd64)
      if [ "$ABI" != "x86_64" ] && [ "$ABI" != "x86" ]; then
        # The bundled QEMU2 on an x86_64 host cannot run an arm guest. Use the
        # x86_64 Play image's libndk_translation native bridge instead.
        [ "$ABI" = "arm64-v8a" ] || die "$ABI cannot be translated on $(uname -m); use --abi arm64-v8a or a physical/Redroid arm device"
        log "$ABI on $(uname -m): using google_apis_playstore x86_64 + libndk_translation (compatibility layer)"
        ABI=x86_64
        IMAGE=google_apis_playstore
        TRANSLATION=1
      fi
      ;;
    aarch64|arm64)
      case "$ABI" in
        arm64-v8a) ;;
        x86|x86_64) die "$ABI system images cannot run on $(uname -m); use --abi arm64-v8a" ;;
        *) die "$ABI images are not published for modern API levels; use --abi arm64-v8a" ;;
      esac
      ;;
    *) die "no Android system images for host $(uname -m)" ;;
  esac
}

ensure_avd() {
  local name
  name=$(avd_name)
  local pkg="system-images;android-${API};${IMAGE};${ABI}"
  if "$AVDMANAGER" list avd 2>/dev/null | grep -q "Name: $name\$"; then
    if [ ! -d "$SDK/system-images/android-${API}/${IMAGE}/${ABI}" ]; then
      log "installing missing $pkg"
      yes | "$SDK/cmdline-tools/latest/bin/sdkmanager" --sdk_root="$SDK" "$pkg" >/dev/null
    fi
    force_gpu_config "$name"
    return
  fi
  log "creating AVD $name"
  if [ ! -d "$SDK/system-images/android-${API}/${IMAGE}/${ABI}" ]; then
    log "installing $pkg"
    yes | "$SDK/cmdline-tools/latest/bin/sdkmanager" --sdk_root="$SDK" "$pkg" >/dev/null
  fi
  local device=pixel_6
  "$AVDMANAGER" list device 2>/dev/null | grep -q 'id: .*pixel_6' || device=pixel
  echo no | "$AVDMANAGER" create avd -n "$name" -k "$pkg" -d "$device" --force >/dev/null
  local cfg="${STATICA_AVD_HOME:-$HOME/.android/avd}/$name.avd/config.ini"
  {
    echo 'hw.keyboard=yes'
    echo "hw.ramSize=$MEMORY"
    echo 'disk.dataPartition.size=6G'
    echo 'hw.gpu.enabled=yes'
    echo 'hw.gpu.mode=swiftshader_indirect'
    echo 'hw.audioInput=no'
    echo 'hw.audioOutput=no'
    echo 'showDeviceFrame=no'
  } >>"$cfg"
}

cmd_up() {
  parse_up_args "$@"
  require_sdk
  local s; s=$(serial)
  if [ "$("$ADB" -s "$s" get-state 2>/dev/null || true)" = device ]; then
    log "$s already running"
    echo "$s"
    return
  fi
  ensure_avd
  local logfile="$STATE/emulator-$PORT.log"
  detect_accel
  local note=""
  [ "$TRANSLATION" = 1 ] && note=", arm64 translation"
  log "booting $(avd_name) on port $PORT ($ACCEL$note)"
  local coldflag=""
  if [ "$COLD" = 1 ]; then coldflag="-wipe-data"; log "cold boot: wiping AVD data"; fi
  # shellcheck disable=SC2086
  nohup "$EMULATOR" -avd "$(avd_name)" \
    -port "$PORT" -no-window -no-audio -no-boot-anim -no-snapshot -no-metrics $coldflag \
    -gpu swiftshader_indirect -camera-back none -camera-front none \
    -memory "$MEMORY" -cores "$CORES" $ACCEL \
    >"$logfile" 2>&1 &
  echo $! >"$STATE/emulator-$PORT.pid"
  cmd_wait "$s"
  # join AndroidWifi on every image (non-default images skip it on first boot)
  "$ADB" -s "$s" shell "timeout 20 cmd wifi set-wifi-enabled enabled 2>/dev/null; sleep 1; timeout 20 cmd wifi connect-network AndroidWifi open >/dev/null 2>&1; timeout 10 svc wifi enable >/dev/null 2>&1; true" >/dev/null 2>&1 || true
  echo "$s"
}

cmd_setup() {
  cmd_up "$@"
  local s; s=$(serial)
  log "$s ready (boot + wifi)"
  echo "$s"
}

cmd_grant() {
  require_sdk
  local s; s=$(serial)
  local pkg=${1:-} perm=${2:-}
  [ -n "$pkg" ] && [ -n "$perm" ] || die "usage: statica grant PACKAGE PERMISSION"
  "$ADB" -s "$s" shell pm grant "$pkg" "$perm"
  echo "granted $perm to $pkg"
}

cmd_net() {
  require_sdk
  local s; s=$(serial)
  if [ "${1:-}" = proxy ]; then
    local arg="${2:-}"
    if [ -z "$arg" ]; then
      "$ADB" -s "$s" shell settings get global http_proxy
    elif [ "$arg" = off ]; then
      "$ADB" -s "$s" shell "settings delete global http_proxy; settings delete global global_http_proxy_host; settings delete global global_http_proxy_port" >/dev/null
      echo "proxy cleared"
    else
      "$ADB" -s "$s" shell "settings put global http_proxy $arg; settings put global global_http_proxy_host ${arg%%:*}; settings put global global_http_proxy_port ${arg##*:}" >/dev/null
      echo "proxy set to $arg"
    fi
    return
  fi
  "$ADB" -s "$s" emu network "$@" 
}

cmd_wait() {
  local s=${1:-$(serial)}
  local start=$SECONDS deadline=$((SECONDS + BOOT_TIMEOUT)) boot=""
  while [ $SECONDS -lt $deadline ]; do
    boot=$("$ADB" -s "$s" shell getprop sys.boot_completed 2>/dev/null | tr -d '\r' || true)
    if [ "$boot" = 1 ]; then
      "$ADB" -s "$s" shell input keyevent 82 >/dev/null 2>&1 || true
      "$ADB" -s "$s" shell settings put global window_animation_scale 0 >/dev/null 2>&1 || true
      "$ADB" -s "$s" shell settings put global transition_animation_scale 0 >/dev/null 2>&1 || true
      "$ADB" -s "$s" shell settings put global animator_duration_scale 0 >/dev/null 2>&1 || true
      # TCG boots can ANR system services; keep those dialogs from covering the app.
      "$ADB" -s "$s" shell settings put global hide_error_dialogs 1 >/dev/null 2>&1 || true
      "$ADB" -s "$s" shell am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS >/dev/null 2>&1 || true
      log "booted in $((SECONDS - start))s"
      return 0
    fi
    if ! kill -0 "$(cat "$STATE/emulator-$PORT.pid" 2>/dev/null || echo 0)" 2>/dev/null; then
      log "emulator process is gone; last log lines:"
      tail -5 "$STATE/emulator-$PORT.log" >&2 || true
      return 1
    fi
    if [ $((SECONDS % 15)) -lt 2 ]; then
      log "waiting for boot ($((SECONDS - start))s, state=$("$ADB" -s "$s" get-state 2>/dev/null || echo none))"
    fi
    sleep 3
  done
  die "boot timed out after ${BOOT_TIMEOUT}s; see $STATE/emulator-$PORT.log"
}

cmd_status() {
  require_sdk
  "$ADB" devices -l
  local s
  for s in $("$ADB" devices | awk '/^emulator-/{print $1}'); do
    local abi list bridge arm64
    abi=$(timeout 20 "$ADB" -s "$s" shell timeout 15 getprop ro.product.cpu.abi 2>/dev/null | tr -d '\r')
    list=$(timeout 20 "$ADB" -s "$s" shell timeout 15 getprop ro.product.cpu.abilist 2>/dev/null | tr -d '\r')
    bridge=$(timeout 20 "$ADB" -s "$s" shell timeout 15 getprop ro.dalvik.vm.native.bridge 2>/dev/null | tr -d '\r')
    arm64=native
    case "$abi" in x86*) case ",$list," in *,arm64-v8a,*) arm64=translated ;; esac ;; esac
    printf '%s: android=%s sdk=%s abi=%s abilist=%s arm64=%s bridge=%s boot=%s\n' "$s" \
      "$(timeout 20 "$ADB" -s "$s" shell timeout 15 getprop ro.build.version.release 2>/dev/null | tr -d '\r')" \
      "$(timeout 20 "$ADB" -s "$s" shell timeout 15 getprop ro.build.version.sdk 2>/dev/null | tr -d '\r')" \
      "$abi" "$list" "$arm64" "${bridge:-none}" \
      "$(timeout 20 "$ADB" -s "$s" shell timeout 15 getprop sys.boot_completed 2>/dev/null | tr -d '\r')"
  done
}

cmd_install() {
  require_sdk
  local s; s=$(serial)
  [ $# -gt 0 ] || die "install needs an APK path or split-APK directory"
  local -a apks=()
  local arg
  for arg in "$@"; do
    if [ -d "$arg" ]; then
      while IFS= read -r f; do apks+=("$f"); done < <(find "$arg" -maxdepth 1 -name '*.apk' | sort)
    else
      apks+=("$arg")
    fi
  done
  [ ${#apks[@]} -gt 0 ] || die "no .apk files found"
  local out
  if [ ${#apks[@]} -eq 1 ]; then
    out=$("$ADB" -s "$s" install -r -g -t "${apks[0]}" 2>&1) || { echo "$out"; die "install failed"; }
  else
    out=$("$ADB" -s "$s" install-multiple -r -g -t "${apks[@]}" 2>&1) || { echo "$out"; die "install-multiple failed"; }
  fi
  echo "$out" | tail -1
}

resolve_launcher() {
  local s=$1 pkg=$2
  "$ADB" -s "$s" shell cmd package resolve-activity --brief \
    -c android.intent.category.LAUNCHER "$(printf '%q' "$pkg")" 2>/dev/null | tr -d '\r' | tail -1
}

cmd_launch() {
  require_sdk
  local s; s=$(serial)
  local pkg=${1:-}; [ -n "$pkg" ] || die "launch needs a package name"
  local out
  out=$("$ADB" -s "$s" shell monkey -p "$pkg" -c android.intent.category.LAUNCHER 1 2>&1) || true
  if ! echo "$out" | grep -qE 'Events injected: [1-9]'; then
    local component; component=$(resolve_launcher "$s" "$pkg")
    [ -n "$component" ] && [ "$component" != "No activity found" ] || die "no launcher activity for $pkg"
    # %q escapes $ and backticks so Shell$HomeActivity-style names survive the device shell.
    "$ADB" -s "$s" shell am start -W -n "$(printf '%q' "$component")" 2>&1 | tr -d '\r' | grep -E 'Status|Activity|TotalTime' || true
  fi
  echo "launched $pkg"
}

cmd_shot() {
  require_sdk
  local s; s=$(serial)
  local out=${1:-statica-shot-$(date +%Y%m%d-%H%M%S).png}
  mkdir -p "$(dirname "$out")"
  local attempt size
  for attempt in 1 2 3 4; do
    "$ADB" -s "$s" exec-out screencap -p >"$out" 2>/dev/null || true
    if [ -s "$out" ] && [ "$(head -c 4 "$out" | od -An -tx1 | tr -d ' \n')" = "89504e47" ]; then
      size=$(wc -c <"$out")
      # A uniform/black SwiftShader frame compresses to a tiny PNG; a rendered
      # UI is much larger. Retry, then warn rather than fail on a heuristic.
      if [ "$size" -ge 8000 ]; then
        echo "$out"; return 0
      fi
      if [ "$attempt" -lt 4 ]; then sleep 2; continue; fi
      log "warning: $out looks uniform/black (${size} bytes); the guest may not have composed a frame"
      echo "$out"; return 0
    fi
    sleep 2
  done
  die "screenshot is empty or not a PNG (device may be asleep or showing a secure window)"
}

cmd_ui() {
  require_sdk
  local s; s=$(serial)
  local tmp; tmp=$(mktemp -d)
  local attempt
  for attempt in 1 2 3 4; do
    "$ADB" -s "$s" shell rm -f /sdcard/statica-ui.xml >/dev/null 2>&1 || true
    if "$ADB" -s "$s" shell uiautomator dump /sdcard/statica-ui.xml >/dev/null 2>&1 &&
       "$ADB" -s "$s" pull /sdcard/statica-ui.xml "$tmp/ui.xml" >/dev/null 2>&1 &&
       grep -q '<node' "$tmp/ui.xml"; then
      python3 - "$tmp/ui.xml" <<'PY'
import sys, xml.etree.ElementTree as ET
for node in ET.parse(sys.argv[1]).iter('node'):
    text = node.get('text', '')
    desc = node.get('content-desc', '')
    rid = node.get('resource-id', '')
    label = text or desc or rid
    if label or node.get('clickable') == 'true':
        print(f"{node.get('bounds')}  clickable={node.get('clickable')}  class={node.get('class')}  {label}")
PY
      rm -rf "$tmp"
      return 0
    fi
    "$ADB" -s "$s" shell am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS >/dev/null 2>&1 || true
    sleep 8
  done
  # UiAutomation often times out on a CPU-starved guest; report the focused window instead.
  log "uiautomator unavailable; showing focused window"
  "$ADB" -s "$s" shell dumpsys window 2>/dev/null | grep -E 'mCurrentFocus|mFocusedApp' | tr -d '\r' || true
  rm -rf "$tmp"
}

cmd_tap() {
  require_sdk
  [ $# -eq 2 ] || die "tap needs X Y"
  "$ADB" -s "$(serial)" shell input tap "$1" "$2"
}

cmd_swipe() {
  require_sdk
  [ $# -eq 4 ] || die "swipe needs X1 Y1 X2 Y2"
  "$ADB" -s "$(serial)" shell input swipe "$1" "$2" "$3" "$4" "${5:-300}"
}

cmd_text() {
  require_sdk
  [ $# -ge 1 ] || die "text needs a string"
  local text="$*"
  "$ADB" -s "$(serial)" shell input text "${text// /%s}"
}

cmd_key() {
  require_sdk
  [ $# -ge 1 ] || die "key needs a keycode or name (e.g. 4, HOME, ENTER)"
  local key=$1
  case "$key" in
    HOME|BACK|ENTER|TAB|ESCAPE|POWER|MENU|DEL|SPACE|UP|DOWN|LEFT|RIGHT) : ;;
    *) [[ "$key" =~ ^[0-9]+$ ]] || die "unknown key: $key" ;;
  esac
  "$ADB" -s "$(serial)" shell input keyevent "$key"
}

cmd_logs() {
  require_sdk
  local s; s=$(serial)
  if [ "${1:-}" = "--crash" ]; then
    "$ADB" -s "$s" logcat -d -v threadtime 2>/dev/null \
      | grep -nE 'FATAL EXCEPTION|ANR in |beginning of crash|Force finishing' -A 12 || echo "no crashes found"
  else
    "$ADB" -s "$s" logcat -d -v threadtime 2>/dev/null
  fi
}

cmd_shell() {
  require_sdk
  [ $# -gt 0 ] || die "shell needs a command"
  "$ADB" -s "$(serial)" shell "$@"
}

cmd_pull() {
  require_sdk
  [ $# -ge 1 ] || die "pull needs REMOTE [LOCAL]"
  "$ADB" -s "$(serial)" pull "$1" "${2:-.}"
}

cmd_push() {
  require_sdk
  [ $# -eq 2 ] || die "push needs LOCAL REMOTE"
  "$ADB" -s "$(serial)" push "$1" "$2"
}

cmd_forward() {
  require_sdk
  [ $# -eq 2 ] || die "forward needs LOCAL REMOTE (e.g. tcp:8080 tcp:8080)"
  "$ADB" -s "$(serial)" forward "$1" "$2"
}

cmd_reverse() {
  require_sdk
  [ $# -eq 2 ] || die "reverse needs REMOTE LOCAL"
  "$ADB" -s "$(serial)" reverse "$1" "$2"
}

cmd_dismiss() {
  require_sdk
  local s; s=$(serial)
  "$ADB" -s "$s" shell settings put global hide_error_dialogs 1 >/dev/null 2>&1 || true
  "$ADB" -s "$s" shell am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS >/dev/null 2>&1 || true
  "$ADB" -s "$s" shell input keyevent 4 >/dev/null 2>&1 || true
  local focus
  focus=$("$ADB" -s "$s" shell dumpsys window 2>/dev/null | grep -m1 mCurrentFocus | tr -d '\r' || true)
  echo "${focus:-no focused window}"
}

cmd_compile_speed() {
  require_sdk
  local pkg=${1:-}
  [ -n "$pkg" ] || die "compile-speed needs a package"
  "$ADB" -s "$(serial)" shell cmd package compile -m speed -f "$pkg"
}

cmd_doctor() {
  local sdk_state=missing adb_state=missing emu_state=missing java_state=missing accel=tcg
  if [ -d "$SDK" ]; then sdk_state=present; fi
  if [ -x "$ADB" ]; then adb_state=ok; fi
  if [ -x "$EMULATOR" ]; then emu_state=ok; fi
  java_state=$(command -v java 2>/dev/null || echo missing)
  if [ -r /dev/kvm ] && [ -w /dev/kvm ]; then accel=kvm; fi
  echo "sdk: $SDK ($sdk_state)"
  echo "adb: $adb_state"
  echo "emulator: $emu_state"
  echo "java: $java_state"
  echo "host arch: $(uname -m)"
  echo "default abi: $ABI"
  echo "accel: $accel"
  echo "avd home: ${STATICA_AVD_HOME:-$HOME/.android/avd}"
  case "$(uname -m)" in
    aarch64|arm64)
      echo "arm64 support: native (arm64-v8a)"
      ;;
    *)
      local img="$SDK/system-images/android-${API}/google_apis_playstore/x86_64" rel found=""
      for rel in build.prop system_ext/etc/build.prop product/etc/build.prop vendor/build.prop; do
        [ -f "$img/$rel" ] || continue
        if grep -qE 'libndk_translation\.so|libhoudini\.so|ro\.product\.cpu\.abilist=.*arm64-v8a' "$img/$rel"; then
          found=$rel
          break
        fi
      done
      if [ -n "$found" ]; then
        echo "arm64 support: translated (libndk_translation — partial; games, Frida, prebuilt arm64 binaries may fail)"
      elif command -v docker >/dev/null 2>&1 && { [ -e /dev/binderfs ] || [ -e /dev/binder ]; } && grep -qs qemu-aarch64 /proc/sys/fs/binfmt_misc/* 2>/dev/null; then
        echo "arm64 support: redroid (docker + binderfs + binfmt qemu-aarch64)"
      else
        echo "arm64 support: none (run bootstrap.sh --with-arm64, or redroid/connect)"
      fi
      ;;
  esac
}

cmd_smoke() {
  require_sdk
  local apk="" pkg="" out="statica-report" dwell=10
  while [ $# -gt 0 ]; do
    case "$1" in
      --apk) apk=$2; shift 2 ;;
      --pkg) pkg=$2; shift 2 ;;
      --out) out=$2; shift 2 ;;
      --dwell) dwell=$2; shift 2 ;;
      *) die "unknown smoke option: $1" ;;
    esac
  done
  [ -n "$apk" ] || die "smoke needs --apk <path>"
  mkdir -p "$out"
  local s; s=$(cmd_up | tail -1)
  local version; version=$("$ADB" -s "$s" shell getprop ro.build.version.release | tr -d '\r')
  local sdk; sdk=$("$ADB" -s "$s" shell getprop ro.build.version.sdk | tr -d '\r')

  log "installing $apk"
  cmd_install "$apk" >"$out/install.txt" || { echo "install failed"; cat "$out/install.txt"; return 1; }

  if [ -z "$pkg" ]; then
    pkg=$("$ADB" -s "$s" shell pm list packages -3 2>/dev/null | sed 's/^package://' | tr -d '\r' | head -1)
  fi
  [ -n "$pkg" ] || die "could not determine package name; pass --pkg"

  "$ADB" -s "$s" logcat -c || true
  log "launching $pkg"
  cmd_launch "$pkg" >"$out/launch.txt" 2>&1 || { echo "launch failed"; cat "$out/launch.txt"; return 1; }
  sleep "$dwell"

  local frames=0 attempt
  for attempt in 1 2 3 4 5; do
    frames=$("$ADB" -s "$s" shell dumpsys gfxinfo "$pkg" 2>/dev/null |
      sed -n 's/.*Total frames rendered: \([0-9]*\).*/\1/p' | head -1 || true)
    frames=${frames:-0}
    if [ "$frames" -gt 0 ]; then
      break
    fi
    sleep 10
  done

  local shot="$out/screenshot.png"
  cmd_shot "$shot" >/dev/null
  cmd_ui >"$out/ui.txt" 2>/dev/null || true
  "$ADB" -s "$s" logcat -d -v threadtime >"$out/logcat.txt" 2>/dev/null || true
  local crashes="$out/crashes.txt"
  # Only report crash blocks that belong to the app under test; system services
  # also log FATAL EXCEPTION under heavy emulation.
  python3 - "$out/logcat.txt" "$pkg" >"$crashes" <<'PY' || true
import re, sys
lines = open(sys.argv[1], errors='replace').read().splitlines()
pkg = sys.argv[2]
pattern = re.compile(r'FATAL EXCEPTION|ANR in |beginning of crash|Fatal signal')
out, i = [], 0
while i < len(lines):
    if pattern.search(lines[i]):
        block = lines[i:i + 14]
        if any(pkg in line for line in block):
            out.extend(block + [''])
        i += 14
    else:
        i += 1
if out:
    print('\n'.join(out))
PY

  local pid; pid=$("$ADB" -s "$s" shell pidof "$pkg" 2>/dev/null | tr -d '\r' || true)
  local resumed; resumed=$("$ADB" -s "$s" shell dumpsys activity activities 2>/dev/null | grep -m1 -E 'topResumedActivity|mResumedActivity' | tr -d '\r' || true)

  {
    echo "# Statica Phone smoke report"
    echo
    echo "- device: $s (Android $version, API $sdk)"
    echo "- apk: $apk"
    echo "- package: $pkg"
    echo "- pid after launch: ${pid:-none}"
    echo "- resumed activity: ${resumed:-unknown}"
    echo "- frames rendered: $frames"
    echo "- screenshot: $shot"
    echo "- crash lines: $(wc -l <"$crashes")"
    echo
    if [ -s "$crashes" ]; then echo '## Crashes'; echo '```'; cat "$crashes"; echo '```'; else echo "No FATAL EXCEPTION or ANR found."; fi
  } >"$out/report.md"

  cat "$out/report.md"
  if [ -s "$crashes" ] || [ -z "$pid" ] || [ "$frames" -eq 0 ]; then
    if [ "$frames" -eq 0 ]; then
      log "no frames rendered: the app never drew (wrong image or hidden screen)"
    fi
    log "SMOKE FAILED"
    return 1
  fi
  log "SMOKE PASSED"
}

cmd_down() {
  require_sdk
  local s; s=$(serial)
  if [ "${1:-}" = "--all" ]; then
    local d
    for d in $("$ADB" devices | awk '/^emulator-/{print $1}'); do
      "$ADB" -s "$d" emu kill >/dev/null 2>&1 || true
    done
    rm -f "$STATE"/emulator-*.pid
    echo "stopped all emulators"
    return
  fi
  "$ADB" -s "$s" emu kill >/dev/null 2>&1 || true
  local pidfile="$STATE/emulator-$PORT.pid"
  if [ -f "$pidfile" ]; then
    local pid; pid=$(cat "$pidfile")
    for _ in $(seq 1 20); do kill -0 "$pid" 2>/dev/null || break; sleep 1; done
    kill -9 "$pid" 2>/dev/null || true
    rm -f "$pidfile"
  fi
  echo "stopped $s"
}

usage() { sed -n '2,23p' "$0" | sed 's/^# \{0,1\}//'; }

main() {
  local cmd=${1:-}; [ -n "$cmd" ] || { usage; exit 1; }
  shift || true
  local -a rest=()
  while [ $# -gt 0 ]; do
    case "$1" in
      --port) PORT=$2; shift 2 ;;
      *) rest+=("$1"); shift ;;
    esac
  done
  case "$cmd" in
    up|setup|wait|status|install|launch|shot|ui|tap|swipe|text|key|logs|shell|smoke|down|grant|net|pull|push|forward|reverse|dismiss|doctor) "cmd_$cmd" "${rest[@]}" ;;
    compile-speed) cmd_compile_speed "${rest[@]}" ;;
    *) usage; exit 1 ;;
  esac
}

main "$@"
