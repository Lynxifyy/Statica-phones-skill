---
name: statica-phone
description: This skill should be used when the user asks to "test on device", "test this app on a phone", "run this APK", "boot a virtual phone", "test on Android", "check the app on a real device", "take a screenshot of the app", "verify before release on a device", or needs a disposable phone/emulator to install and exercise an app, system image, or other phone OS on the agent's own CPU and RAM.
---

# Statica Phone

A Statica Phone is a disposable, headless phone that runs entirely on the agent's CPU and RAM.
It is an Android emulator (QEMU) with a writable data partition, so it can install apps, run them,
be driven through touch/keyboard input, screenshotted, and inspected through logcat. The OS under
test is swappable: pick an Android API level, image flavour, and guest ABI at boot. No physical
device, USB, cloud farm, or account is involved.

Use it to answer "does this actually run?" — before a release, after a refactor, or whenever the
user asks for evidence that an app or OS image boots and works.

Two front ends drive the same device:

- `scripts/statica` — a Rust CLI (source in `src/`). Primary. One process per command, one adb
  round-trip per fact, JSON output with `--json`, and behaviour that polls for state instead of
  sleeping.
- `scripts/phone.sh` — the original bash implementation. Fallback when `cargo` is unavailable, and
  a readable reference for the raw adb commands.

## When to use it

Use this skill when the user wants to:

- test an app on a device ("test on device", "check it on a phone", "run the APK")
- produce visual evidence (screenshots, UI trees) of an app running
- verify an app before release, or reproduce a crash outside unit tests
- boot an Android version other than the host tooling assumes
- exercise a non-Android phone OS in QEMU (see `references/other-phone-os.md`)

Do not use it for iOS. iOS simulators require macOS and Xcode; there is no legal or technical path
on a Linux container. Say so plainly instead of improvising.

## Quick start

```bash
# S points at this skill's scripts directory wherever you installed it.
S=.agents/skills/statica-phone/scripts
$S/bootstrap.sh            # once per container: JDK, SDK, emulator, image, Rust CLI
$S/statica up              # boot; prints the adb serial (default emulator-5554)
$S/statica install app.apk
$S/statica preflight app.apk     # package, minSdk, ABIs vs this device
$S/statica launch com.example.app
$S/statica shot out.png
$S/statica logs --crash
$S/statica down
```

`statica` builds itself on first use (`scripts/statica-build.sh` installs the binary to
`~/.statica/bin/statica`). `up` is idempotent: if the device is already booted it returns
immediately, so a session can call it at every step. `status` shows devices, Android version, API,
ABI, and boot state; `doctor` shows host/SDK readiness.

## Core workflow: prove the app works on a device

1. **Bootstrap once.** `scripts/bootstrap.sh` installs a JDK if missing, the Android command-line
   tools, `platform-tools`, `emulator`, one system image, and builds the Rust CLI when `cargo`
   exists.
2. **Boot the phone.** `statica up` creates an AVD named `statica-api<API>-<image>-<abi>` on demand,
   fixes its GPU config, launches it headless, waits for `sys.boot_completed`, wakes and unlocks the
   screen, disables animations, suppresses crash dialogs, and checks that the framebuffer is
   actually rendering. It prints the serial. Keep the device up for the session: cold boots are the
   slow part.
3. **Check the artifact before installing.** `statica preflight app.apk` reports package, version,
   minSdk, targetSdk, native ABIs, and the launcher activity, and fails when the APK needs a newer
   API or an ABI the guest lacks — the two install failures that waste the most time.
4. **Install.** `statica install app.apk`, or a directory of split APKs. Uses `install -r -g -t`, so
   runtime permissions are granted and test-only APKs are accepted.
5. **Launch and observe.**
   - `statica launch <package>` resolves the launcher activity, runs `am start -W`, waits until the
     package owns the resumed activity, and dismisses any "isn't responding" dialog that stole
     focus.
   - `statica shot report.png` captures the framebuffer (retries through blank frames).
   - `statica ui` dumps the accessibility tree with bounds, classes, ids, and labels.
   - `statica tap X Y`, `tap-text "Label"`, `swipe X1 Y1 X2 Y2 [ms]`, `text "..."`,
     `key BACK|HOME|ENTER|<code>` drive the app.
   - `statica wait-text "taps: 1"` blocks until the text appears in the UI tree.
   - `statica logs` dumps logcat; `logs --crash [--pkg P]` shows only `FATAL EXCEPTION`/`ANR`
     blocks for that package.
   - `statica health` reports battery, memory, storage, and uptime; `display` reports framebuffer
     size and whether pixels vary (a black screen is a failed render, not a passing test).
6. **Judge the result.** A run counts as tested only when all of these hold:
   - install reports success
   - the process is alive (`statica shell pidof <package>` is non-empty)
   - the package owns `topResumedActivity`
   - `statica frames <package>` is greater than zero
   - `statica display` reports `live=true` and the screenshot is not a uniform colour; open it and
     describe what it shows
   - `logs --crash --pkg <package>` finds nothing
   - the UI tree contains the text or controls the user expects, not an error dialog
7. **Tear down.** `statica down` stops this device; `down --all` stops every emulator. Never leave
   emulators running: each holds CPU and ~2 GB of RAM.

For a repeatable end-to-end gate:

```bash
$S/statica smoke --apk app.apk --pkg com.example.app --out statica-report --dwell 5
```

It clears logcat, installs, launches, waits, screenshots, dumps UI and logcat, writes `report.md`,
`screenshot.png`, `ui.txt`, `logcat.txt`, and `crashes.txt`, and exits non-zero when the install or
launch fails, the process is gone, a crash block exists, zero frames rendered, or the display is
uniform. It keeps going after a launch failure so the crash evidence still lands in the report.

## Commands

| Command | Purpose |
| --- | --- |
| `up [--api N] [--image default\|aosp_atd\|google_atd\|google_apis\|google_apis_playstore] [--abi A] [--device PROFILE] [--gpu MODE] [--audio] [--camera-back M] [--camera-front M] [--storage MB] [--writable-system] [--port P] [--memory MB] [--cores N] [--timeout S] [--snapshot] [--wipe]` | Boot or reuse a device; prints serial |
| `connect HOST[:PORT]` / `disconnect [SERIAL]` | Attach a physical phone or Redroid/Waydroid container |
| `down [--all]` | Stop device(s) |
| `wait [--timeout S]` | Block until boot completes |
| `status` | Devices with Android version, API, ABI, boot flag |
| `doctor` | SDK, adb, emulator, JDK, host arch, ABI warnings, AVD checks |
| `avds` | List AVDs |
| `preflight <apk>` | Package/minSdk/ABI checks before install |
| `install [--pkg P] <apk\|.apks\|.xapk\|.obb\|.mcpack\|dir>...` | Apps, split bundles, OBB data, Minecraft packs |
| `uninstall <pkg>` / `clear <pkg>` | Remove an app / wipe its data |
| `launch <pkg> [--timeout S]` / `stop <pkg>` | Start / force-stop |
| `intent -a A [-d URI] [-t MIME] [-n PKG/ACT] [--es K V]...` | Deep links and typed intent extras |
| `grant` / `revoke` / `perms` | Runtime permissions |
| `appops <pkg> <op> <mode>` / `accessibility <svc>` / `whitelist <pkg>` | Overlay/all-files app-ops, accessibility, Doze |
| `shot [file.png]` | Screenshot |
| `ui [--partial]` | Nested accessibility tree with scrollable/checked/enabled/selected |
| `display` | Framebuffer size and liveness |
| `frames <pkg>` | Frames rendered |
| `tap X Y` / `tap-text TEXT` / `swipe ...` / `text STR` / `key CODE` | Input |
| `gesture long-press\|double-tap\|drag\|scroll\|pinch` / `sendevent FILE` | Richer gestures incl. real two-finger pinch; raw replay |
| `wait-text TEXT [--timeout S]` | Wait for text to appear |
| `dismiss` | Close "isn't responding" dialogs |
| `logs [--crash] [--pkg P] [--follow] [--since T] [--level E\|W\|I\|D] [--tag T]... [--engine E] [--clear]` | logcat snapshot or live filtered stream |
| `shell [-t] [cmd...]` / `run-bin FILE [args...] [--timeout S]` | One-shot shell, interactive PTY, native binary |
| `instrument COMPONENT [--es K V]...` | `am instrument -w` (JUnit/Espresso/UIAutomator) |
| `caps` / `profile <pkg>` | GLES/Vulkan/ABI/native bridge/display / meminfo + gfxinfo |
| `forward LOCAL REMOTE` / `reverse REMOTE LOCAL` | adb port forwarding |
| `health` | Battery, memory, storage, uptime |
| `record <file.mp4> [--seconds N]` | Screen recording |
| `geo LAT LON` / `net [...]` | Emulated GPS / network shaping |
| `sensor NAME V...` / `sensor finger ID` | Accelerometer, gyro, light, fingerprint |
| `sms NUMBER TEXT` / `call NUMBER` / `airplane on\|off` / `battery LEVEL` / `rotate MODE` / `anim on\|off` | Telephony and system state |
| `wait-pkg PACKAGE [--timeout S]` | Wait for a companion launcher to spawn the game |
| `setting get\|put\|delete <ns> KEY [VALUE]` | Dark mode, locale, font scale, animations |
| `notifications` / `windows` / `clipboard get\|set TEXT` | Shade, focus/overlays, clipboard |
| `pull <remote> <local>` / `push <local> <remote>` | File transfer |
| `scrcpy [--install] [args...]` | Low-latency mirroring; `--install` fetches Linux x86_64 |
| `redroid up\|down\|status [IMAGE] [PORT]` | arm64 Redroid container over Docker/adb |
| `inputs` / `trace [--seconds N] [cats...]` | Input devices + MT caps / atrace capture |
| `simpleperf <pkg> [--seconds N]` / `strace <pkg> [--seconds N]` | Native CPU profile / syscall trace |
| `smoke --apk F [--apk F2] [--split-dir D] [--pkg P] [--out D] [--dwell S] [--launch-timeout S] [--ui-timeout S] [--action CMD]...` | Evidence gate |
| `bench [--iterations N]` | Latency of adb operations on this host |

Every command accepts `--json` for machine-readable output, and `--port N` / `--serial S` to pick a
device. Environment overrides: `ANDROID_HOME` (SDK root, default `$HOME/.statica/sdk`),
`STATICA_STATE` (pid/log directory, default `$HOME/.statica/run`).

## Choosing the guest OS

The guest is defined by three coordinates passed to `up`:

- **API level** (`--api 30` … `--api 36`): test the minimum and target SDK the app declares.
- **Image flavour** (`--image`):
  - `default` — AOSP with launcher and System UI. The only flavour verified here to render frames.
  - `aosp_atd` — Automated Test Device, faster to boot, but on this host it renders no frames:
    `Total frames rendered` stays 0 and screenshots are uniform black. Use for non-visual checks.
  - `google_atd` / `google_apis` — includes Play services; needed for FCM, Maps, or Google sign-in.
    Allocate at least 3 GB.
- **Guest ABI** (`--abi x86_64` or `arm64-v8a`): must match the APK's native libraries.
  The SDK emulator on an x86_64 host can only execute x86 guests; `up --abi arm64-v8a`
  fails fast with that explanation. For arm64-only apps (Minecraft Bedrock, most modern
  games) attach a real phone, run `statica redroid up`, or use another arm64 container:
  `statica connect phone.local:5555`, then `statica --serial phone.local:5555 install app.apk`.
  `doctor` warns about any AVD whose guest ABI this host cannot boot.

For a second device at the same time, pass `--port 5556` and use `--port 5556` on every command.

## Performance, measured

The emulator is QEMU in TCG mode (no `/dev/kvm`), and its CPU translation is C++. Rust does not
speed that up: boot time is unchanged by this rewrite. What the Rust CLI removes is per-command
overhead — process spawns, redundant adb round-trips, and fixed sleeps. Measured on the same booted
API 35 `default` x86_64 guest (median of 3–5 runs, wall clock, `bash scripts/phone.sh` vs
`scripts/statica`):

| Operation | bash | Rust | Change |
| --- | --- | --- | --- |
| `status` | 1322 ms | 1066 ms | −19% |
| `launch` | 5371 ms | 4887 ms | −9% |
| `shot` | 5686 ms | 5570 ms | −2% |
| `ui` | 7591 ms | 7578 ms | ~0% |

The remaining time is the guest doing the work (uiautomator dump ~7 s, screencap ~5.7 s under TCG).
An 80% overall speed-up is not achievable without hardware virtualisation or snapshots; treat any
claim of one as false for this environment. `statica bench` reproduces these numbers per host.

## Constraints on a CPU-only host

- **No `/dev/kvm`.** The emulator refuses to start in software mode unless
  `ANDROID_I_WANT_MY_TCG=yes` is set; both front ends set it and pass `-accel off`. Measured on this
  4-vCPU/15 GB host: 250–420 s cold boot of API 35 `default`, and ~9 minutes for a first boot that
  also wipes userdata.
- **GPU must be host-side SwiftShader.** `avdmanager` writes `hw.gpu.enabled = no`, which makes the
  emulator ignore `-gpu swiftshader_indirect` and composite a black framebuffer while the guest
  still reports frames. `statica up` rewrites the AVD's `config.ini` to `hw.gpu.enabled = yes` and
  `hw.gpu.mode = swiftshader_indirect` before launching. If an AVD was ever booted with GPU
  disabled, its userdata stays in software mode: boot once with `up --wipe` (or
  `phone.sh up --cold`) to re-initialise it. `statica display` tells you whether the screen renders.
- **No snapshots on overlayfs.** Quick-boot needs an ext4 backing store; `up --snapshot` now
  detects overlayfs/aufs, logs the reason, and cold boots instead of failing. Snapshots are opt-in
  and are not used by default, because a failed load silently costs a full boot plus a save.
- **System ANRs are normal while the guest is busy.** `up` sets `hide_error_dialogs=1`, closes
  system dialogs, and `launch` taps "Wait" when a "System UI isn't responding" window holds focus.
  `statica dismiss` does the same on demand.
- **Disk.** One image plus userdata is roughly 2–4 GB. Check `df -h` before adding API levels;
  remove stale AVDs with `avdmanager delete avd -n <name>`.
- **No Play Store login, no real telephony/SMS/camera.** Emulated GPS and network shaping are
  available (`geo`, `net`); do not claim hardware-specific behaviour was tested.

## Verification status

Verified end to end on API 35 `default` x86_64 in this container:

- `up` cold boot 250–420 s; `display` reports `live=true`; screenshot shows the launcher.
- `preflight` on the fixture APKs reports `minSdk 24`, `targetSdk 35`, no native ABIs, launcher
  activity resolved.
- `install` + `launch` + `tap-text "Tap me"` + `ui` shows `taps: 1` (input reaches the app).
- `smoke --apk hello.apk` → `result: PASS` (pid alive, 4 frames, display live, 0 crash blocks).
- `smoke --apk crash.apk` → `result: FAIL` with the `FATAL EXCEPTION` block in `report.md`; exit
  code 1.
- `record`, `push`/`pull`, `shell`, `geo`, `net`, `health`, `logs --crash`, `dismiss` all exercised.

Not verified, and not claimed: iOS, Play Store sign-in, hardware sensors, snapshot quick-boot,
`aosp_atd` rendering.

## Additional resources

- **`references/android-emulator.md`** — flags, AVD tuning, adb recipes, UI automation, multi-device
  setups, and how to read the boot log.
- **`references/other-phone-os.md`** — booting postmarketOS, Ubuntu Touch, and Android-x86 images in
  QEMU, plus what is not feasible.
- **`references/troubleshooting.md`** — failure modes (offline device, black screen, ANR dialogs,
  no matching ABIs, disk pressure, snapshot errors) and their fixes.
- **`scripts/bootstrap.sh`** — idempotent SDK install plus CLI build.
- **`scripts/statica`** — Rust CLI wrapper (builds on first use).
- **`scripts/phone.sh`** — original bash lifecycle (subset of commands), no Rust needed.
- **`tests/make-fixtures.sh`** — builds `hello.apk` and `crash.apk` to prove a device works.
