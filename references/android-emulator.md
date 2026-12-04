# Android emulator reference

## What actually runs

`scripts/phone.sh` launches the Android SDK emulator, which is QEMU with Android-specific devices.
On a host without `/dev/kvm` it runs the guest CPU in TCG (binary translation), so every guest
instruction is interpreted. Expect 5–20 minutes for a cold boot and roughly 10–20× slower execution
than a KVM-accelerated emulator. That is still enough for functional checks, screenshots, UI
automation, and crash triage.

## AVD coordinates

An AVD is fully described by three values:

| Coordinate | Values | Notes |
| --- | --- | --- |
| API level | 30–36 (installed images only) | Match the app's `minSdk`/`targetSdk` |
| Image flavour | `aosp_atd`, `google_atd`, `default`, `google_apis`, `google_apis_playstore` | ATD = stripped, fastest |
| ABI | `x86_64`, `arm64-v8a` | Must cover the APK's native libraries |

`phone.sh` names AVDs `statica-api<API>-<image>-<abi>` (plus `-p<port>` for non-default ports) and
creates them on first use. Inspect with:

```bash
$ANDROID_HOME/cmdline-tools/latest/bin/avdmanager list avd
$ANDROID_HOME/cmdline-tools/latest/bin/sdkmanager --list_installed
```

Delete a stale AVD with `avdmanager delete avd -n <name>`; userdata lives in
`~/.android/avd/<name>.avd/`.

## Emulator flags used by the script

| Flag | Why |
| --- | --- |
| `-no-window` | Headless; there is no X server |
| `-gpu swiftshader_indirect` | Software GL; required without a GPU |
| `-accel off` + `ANDROID_I_WANT_MY_TCG=yes` | Software CPU; the emulator refuses TCG without the env var |
| `-no-snapshot` | Quick-boot snapshots need ext4; containers usually lack it |
| `-no-boot-anim` | Saves CPU during boot |
| `-no-audio`, `-camera-back none`, `-camera-front none` | Remove unused virtual hardware |
| `-no-metrics` | No telemetry prompt |
| `-memory 2048 -cores 2` | Leave headroom for the agent on a 4-vCPU/15 GB host |
| `-port 5554` | Serial becomes `emulator-5554`; use 5556, 5558… for more devices |

Add `-wipe-data` to reset a device to factory state, `-read-only` to share a base image, and
`-verbose` when diagnosing startup failures. Extended controls (GPS, battery, network) are only
available through the GUI, so drive them with `adb shell` instead (`svc wifi disable`,
`settings put global airplane_mode_on 1`, `dumpsys battery set level 5`).

## Boot sequence and how to read it

1. Emulator process starts; `adb devices` shows the serial as `offline`.
2. Kernel and `init` start; logcat begins with `--------- beginning of kernel`.
3. `system_server` scans packages: logcat shows `PackageManager: ... changed; collecting certs`
   and `PackageParsing: Parse times for ...`.
4. Boot animation runs, then `init.svc.bootanim=stopped`.
5. `sys.boot_completed=1` — the only reliable readiness signal.

`phone.sh wait` polls `sys.boot_completed`, then sends `keyevent 82` (unlock), sets all three
animation scales to 0, sets `hide_error_dialogs=1`, and broadcasts
`android.intent.action.CLOSE_SYSTEM_DIALOGS`. If the process dies, it prints the last lines of
`$STATICA_STATE/emulator-<port>.log`.

Measured boot times on a 4-vCPU/15 GB host without KVM:

| Image | First cold boot | Later boots (data kept) |
| --- | --- | --- |
| `default` (API 35) | ~7 min | ~2–5 min |
| `aosp_atd` (API 35) | ~2 min | ~1 min |

## Rendering and screenshots

Host-side SwiftShader is mandatory. `avdmanager create` writes `hw.gpu.enabled = no` into
`config.ini`; with that value the emulator ignores `-gpu swiftshader_indirect`, the guest still
counts frames in `dumpsys gfxinfo`, and the composited framebuffer is uniform black. `statica up`
rewrites the file before every launch:

```
hw.gpu.enabled = yes
hw.gpu.mode = swiftshader_indirect
```

An AVD whose userdata was first initialised with GPU disabled stays black even after the config is
fixed; boot it once with `statica up --wipe` to re-initialise the guest. `statica display` reads the
raw framebuffer and reports `live=true|false` plus the number of distinct byte values, which is the
cheapest way to tell a real render from a black one.

The `default` image renders through HWUI into the emulator's SwiftShader surface and screenshots
work. The `aosp_atd` image does not draw frames on this host: `dumpsys gfxinfo <package>` reports
`Total frames rendered: 0` and `screencap` returns a uniform black PNG even though the activity is
resumed. Treat visual evidence as unavailable on ATD and boot `default` instead.

Check before trusting a screenshot:

```bash
statica frames com.example.app          # >0 means the app drew
statica display                         # live=true means the compositor produced pixels
adb exec-out screencap -p > shot.png
python3 - shot.png <<'PY'
import struct, sys, zlib
data = open(sys.argv[1], 'rb').read()
pos, idat = 8, b''
while pos < len(data):
    length = struct.unpack('>I', data[pos:pos + 4])[0]
    kind = data[pos + 4:pos + 8]
    chunk = data[pos + 8:pos + 8 + length]
    pos += 12 + length
    if kind == b'IDAT':
        idat += chunk
print('unique bytes:', len(set(zlib.decompress(idat))))
PY
```

A uniform frame yields 2–4 unique bytes; real UI yields dozens or hundreds.

## adb recipes

All commands below assume `SERIAL=emulator-5554`; prefix with `adb -s $SERIAL`.

```bash
# Packages
adb shell pm list packages -3                 # third-party only
adb shell pm path com.example.app             # APK location(s)
adb shell dumpsys package com.example.app | grep -E 'versionName|versionCode|firstInstallTime'
adb uninstall com.example.app
adb shell pm clear com.example.app            # wipe app data

# Activities and lifecycle
adb shell am start -W -n com.example.app/.MainActivity
adb shell am force-stop com.example.app
adb shell dumpsys activity activities | grep -m1 mResumedActivity
adb shell dumpsys activity lastanr

# Files and environment
adb push local.txt /sdcard/Download/local.txt
adb pull /sdcard/Download/result.json .
adb shell getprop | grep -E 'ro.product|ro.build.version'

# Display
adb exec-out screencap -p > shot.png
adb shell screenrecord --time-limit 10 /sdcard/demo.mp4   # then adb pull
adb shell wm size                                          # override: wm size 720x1280
adb shell wm density                                       # override: wm density 320
adb shell cmd uimode night yes                             # dark mode
adb shell settings put system font_scale 1.3

# Input
adb shell input tap 540 1200
adb shell input swipe 540 1800 540 400 300
adb shell input text 'hello%sworld'                        # %s = space
adb shell input keyevent KEYCODE_BACK                      # 4; HOME=3, ENTER=66, POWER=26
adb shell input keyevent 224                               # wake screen

# UI tree
adb shell uiautomator dump /sdcard/ui.xml && adb pull /sdcard/ui.xml
# bounds are "[x1,y1][x2,y2]"; tap the centre: ((x1+x2)/2, (y1+y2)/2)

# Network and locale
adb shell svc wifi disable
adb shell settings put global airplane_mode_on 1
adb shell am broadcast -a android.intent.action.AIRPLANE_MODE --ez state true
adb shell setprop persist.sys.locale fr-FR && adb shell stop && adb shell start   # full restart
```

## Crash and ANR evidence

```bash
adb logcat -d -v threadtime > logcat.txt
grep -nE 'FATAL EXCEPTION|ANR in |beginning of crash' -A 12 logcat.txt
adb shell dumpsys dropbox --print data_app_crash | tail -100
adb shell ls /data/tombstones/                # native crashes (root image needed to read)
adb shell dumpsys activity processes | grep -A 5 com.example.app
```

A Java crash block starts with `FATAL EXCEPTION: main` and includes `Process:`, `PID:`, the
exception class, and the first `at ...` frame. An ANR includes `ANR in <package>` and an
`Reason:` line. Quote those lines in the report; do not paraphrase them.

## UI automation without Appium

`uiautomator dump` plus `input tap` is enough for scripted flows:

```bash
phone.sh ui                                   # human-readable tree with bounds
phone.sh tap 540 1200                         # press the centre of a control
phone.sh text "user@example.com"
phone.sh key ENTER
phone.sh ui | grep -i 'error\|denied'         # assert absence of failure UI
```

For waits, poll `phone.sh ui` for the expected label instead of sleeping a fixed time. For
scrollable lists, `input swipe 540 1600 540 600 250` and re-dump.

## Multiple devices

```bash
phone.sh up --port 5556 --memory 1536 --cores 1
phone.sh install app.apk --port 5556
```

Each port gets its own AVD, pid file, and log. Two TCG devices on four vCPUs will be slow; prefer
sequential testing unless cross-version comparison is the point.

## Performance notes

`statica bench --iterations 5` measures the adb operations that dominate agent sessions. On a
4-vCPU TCG host: `adb devices` ~2 ms, batched `getprop` ~1.1 s, `dumpsys gfxinfo` ~1.4–3 s,
`screencap` ~5.7 s, `uiautomator dump` ~7.4 s. Those guest-side costs set the floor for every
workflow; the Rust CLI only removes host-side overhead around them (`status` −19%, `launch` −9%).

- Use `default` + `x86_64` whenever screenshots or UI dumps matter; `aosp_atd` boots faster but
  draws no frames on this host.
- Keep the device running across steps. Every cold boot repeats the full package scan.
- Do not allocate more vCPUs than the host has; oversubscription makes TCG slower, not faster.
- 2 GB guest RAM is enough for most apps; 3 GB for Play services images.
- Disabling animations (done by `phone.sh wait`) removes multi-second UI stalls.
