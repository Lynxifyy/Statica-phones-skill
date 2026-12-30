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

- `scripts/statica` — a Rust CLI (source in `src/`). Primary. Cheap adb operations go straight to
  the ADB server's smart socket (no `adb` process), complex transfers still use the binary, JSON
  output with `--json`, and behaviour that polls for state instead of sleeping.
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
   exists. Add `--with-arm64` on x86_64 to also install and verify the Play image's ARM bridge.
   Without Rust, `scripts/statica` downloads a prebuilt release instead of building.
2. **Boot the phone.** `statica up` creates an AVD named `statica-api<API>-<image>-<abi>` on demand,
   fixes its GPU config (`--gpu auto` picks a usable `/dev/dri/renderD*` or falls back to
   SwiftShader), launches it headless, waits for `sys.boot_completed`, wakes and unlocks the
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

For an app that already misbehaves, `statica bugreport <pkg>` writes the same kind of evidence
without reinstalling: device props/arm64 mode, focused window, gfxinfo, meminfo, filtered logcat,
crash blocks, UI tree, screenshot and `summary.txt`.

## Commands

| Command | Purpose |
| --- | --- |
| `up [--api N] [--image default\|aosp_atd\|google_atd\|google_apis\|google_apis_playstore] [--abi A] [--device PROFILE] [--gpu auto\|swiftshader_indirect\|angle_indirect\|host\|guest\|off] [--audio] [--camera-back M] [--camera-front M] [--storage MB] [--fps N] [--writable-system] [--bluetooth] [--port P] [--memory MB] [--cores N] [--timeout S] [--snapshot\|--fast] [--wipe]` | Boot or reuse a device; prints serial; `--fps` writes `hw.lcd.fps` |
| `snapshot list\|save\|load\|delete [NAME]` / `down --save` | Quick-boot snapshots (ext4 AVD home) |
| `connect HOST[:PORT]` / `disconnect [SERIAL]` | Attach a physical phone or Redroid/Waydroid container; the web Devices page has the same form and stores the serial so the console can target it |
| `down [--all]` | Stop device(s) |
| `wait [--timeout S]` | Block until boot completes |
| `status` | Devices with Android version, API, ABI, `arm64: native\|translated\|unsupported`, native bridge, boot flag |
| `doctor` | SDK, adb, emulator, JDK, host arch, acceleration, `arm64 support: native/translated/redroid/none`, guest arm64 mode/bridge, the GPU `--gpu auto` would pick (and why), redroid docker/binderfs/binfmt, AVD checks |
| `avds` | List AVDs |
| `preflight <apk>` | Package/minSdk/ABI checks before install; ABIs also come from `lib/<abi>/` in the APK zip, jni/preloader sidecars are flagged, and it still works without aapt2 (ABI-only warning); warns when an arm64-only APK or Swappy/libminecraftpe would run through libndk/libhoudini translation |
| `install [--pkg P] [--abi A] [--aot] <apk\|.apks\|.xapk\|.obb\|.mcpack\|dir>...` | Apps, split bundles, OBB data, Minecraft packs; `--abi arm64-v8a` on the Play image; `--aot` compiles after install |
| `compile <pkg> [--mode speed\|speed-profile\|quicken]` | AOT-compile an installed app; `speed` cuts startup ANRs on TCG |
| `uninstall <pkg>` / `clear <pkg>` | Remove an app / wipe its data |
| `launch <pkg> [--timeout S]` / `stop <pkg>` | Start / force-stop |
| `intent -a A [-d URI] [-t MIME] [-n PKG/ACT] [--es K V]...` | Deep links and typed intent extras |
| `grant` / `revoke` / `perms` | Runtime permissions |
| `appops <pkg> <op> <mode>` / `accessibility <svc>` / `whitelist <pkg>` | Overlay/all-files app-ops, accessibility, Doze |
| `shot [file.png]` | Screenshot |
| `ui [--partial]` | Nested accessibility tree with scrollable/checked/enabled/selected |
| `display` | Framebuffer size and liveness |
| `frames <pkg>` | Frames rendered |
| `tap X Y` / `tap-text TEXT` / `swipe ...` / `text STR` / `key CODE` | Input; `text` switches to ADBKeyboard for CJK/emoji when `com.android.adbkeyboard` is installed, otherwise fails with install instructions (stock `input text` crashes on them) |
| `gesture long-press\|double-tap\|drag\|scroll\|pinch` / `sendevent FILE` | Richer gestures incl. real two-finger pinch; raw replay |
| `wait-text TEXT [--timeout S]` | Wait for text to appear |
| `dismiss` | Close "isn't responding" dialogs |
| `logs [--crash] [--pkg P] [--follow] [--since T] [--level E\|W\|I\|D] [--tag T]... [--engine E] [--clear]` | logcat snapshot or live filtered stream |
| `shell [-t] [--cwd DIR] [--env K=V]... [--session NAME] [cmd...]` / `shell --session NAME --timeout S` / `shell --session NAME --reset [cmd]` / `shell --session NAME --stop` / `run-bin FILE [args...] [--timeout S]` | One-shot shell (JSON exit/stdout/stderr), persistent session (cwd/env/jobs survive calls; explicit timeout, reset a wedged session; a timeout restarts it instead of leaving it stuck; `--json` has separate stdout/stderr), interactive PTY, native binary (ELF ABI preflight) |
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
| `notifications` / `windows` / `clipboard get\|set TEXT` | Shade, focus/overlays, real clipboard (bundled `app_process` helper on API 35) |
| `gms` / `play [PKG]` / `camera` | Play services status, open Store, host/guest cameras |
| `pull <remote> <local>` / `push <local> <remote>` | File transfer |
| `scrcpy [--install] [args...]` | Mirroring/recording; `--install` fetches Linux x86_64; `--no-window --record out.mp4` for headless |
| `sync LOCAL REMOTE [--watch] [--interval S]` | Push now, then changed files on a timer; shared-folder loop for games/scripts |
| `keymap FILE [--press KEY\|--list]` | Keyboard-to-touch bindings (`tap/longpress/swipe/key/text`, `%` coordinates) |
| `pool up N\|down\|status [--base-port P] [--allow-slow]` | Multi-emulator orchestration; one TCG guest at a time unless forced |
| `redroid up\|down\|status\|check [IMAGE] [PORT]` | Redroid over Docker/adb; `--name NAME --gpu host\|guest --width N --height N --dpi N --fps N`; persistent `/data`; `check` prints docker/binderfs/binfmt plus the exact fix command and the image's libndk/libhoudini; `check --with-bridge` fails unless a local image ships the bridge |
| `inputs` / `trace [--seconds N] [cats...]` | Input devices + MT caps / atrace capture |
| `simpleperf <pkg> [--seconds N]` / `strace <pkg> [--seconds N]` | Native CPU profile / syscall trace |
| `smoke --apk F [--apk F2] [--split-dir D] [--pkg P] [--out D] [--dwell S] [--launch-timeout S] [--ui-timeout S] [--action CMD]... [--aot]` | Evidence gate; `--json` returns `pass`, install/launch errors and the report path |
| `bugreport <pkg> [--out DIR] [--timeout S]` | One-shot bundle: device props, focused window, gfxinfo, meminfo, filtered logcat, crashes, UI tree, screenshot, `summary.txt` |
| `batch [FILE\|-] [--continue] [--timeout S]` | Run `tap`, `swipe`, `key`, `sleep MS`, `shot PATH` lines over one persistent shell; stop at the first failure unless `--continue` |
| `bench [--iterations N]` | Native-TCP vs `adb` subprocess latency, side by side |
| `gpu-bench` | Which backend `--gpu auto` picks plus `/dev/dri`, Vulkan ICD and EGL probes; does not render |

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
  The default follows the host: arm64 hosts (Apple Silicon, arm64 Linux) boot
  `system-images;android-35;google_apis;arm64-v8a` (`google_apis`, override with `--image default`
  for AOSP), while x86_64 hosts boot `system-images;android-35;default;x86_64`.
  On x86_64, `up --abi arm64-v8a` automatically boots the `google_apis_playstore` x86_64 image
  with `libndk_translation.so`; the guest advertises `abilist x86_64,arm64-v8a`, and
  `install --abi arm64-v8a` runs real AArch64 JNI code. The bridge is image-specific: the
  `android-34` and `android-35` `google_apis_playstore` x86_64 images ship `libndk_translation`,
  but the `android-33 google_apis_playstore x86_64` image advertises `abilist=x86_64` only, so
  `--api 33 --abi arm64-v8a` cannot run arm64 APKs — keep the default API 35 (on a KVM-less TCG
  host the API 34 image booted its kernel and started `system_server` but never reached adb/boot
  completion, while API 35 booted in ~9–13 min). `status` reports `arm64=translated`;
  `doctor` shows the layer and the host's default ABI. The SDK's x86_64 emulator cannot run a
  native arm64 guest, so use an arm64 host, `statica redroid` with an arm64 image, or
  `statica connect` for one.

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

Host-side transport is no longer the bottleneck. On a loopback ADB stub (fake device output),
`devices`, `props`, `getprop` and a `screencap` request took 0.2–0.3 ms through the smart socket
versus 20.3–20.4 ms through an `adb` subprocess; those are transport numbers, not guest latency.
`docs/RUST_ARCHITECTURE.md` records the measurement and the limits of what Rust can fix.

If adb briefly reports `offline` after boot, `wait_boot`, `status`, and `connect` try
`adb reconnect offline` first and only then a bounded `kill-server`/`start-server`; a normal
`booting` device is left alone. Crash output from `logs --crash`, `bugreport`, and `smoke --json`
carries a hint: `native_bridge_fault` means libndk/berberis failed on an ARM64 signal, not proof
of an app bug; `swappy_gl_init` points at frame-pacing/EGL init; `known_tcg_quirk` is Bluetooth
system-service noise and does not fail `smoke`. `preflight` warns before launch when an APK links
Swappy/libminecraftpe and the guest is arm64-translated. Statica cannot patch `berberis`.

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
- **Snapshots need ext4 and may load black.** `up --fast` loads `statica`, `down --save` saves it;
  a warm boot measured 226 s vs 559 s cold. If the snapshot comes up uniform (SwiftShader), `up`
  deletes it and cold boots, so a black screen is never left behind. On overlayfs/aufs snapshots are
  skipped; set `STATICA_AVD_HOME` to an ext4 path.
- **System ANRs are normal while the guest is busy.** `up` sets `hide_error_dialogs=1`, closes
  system dialogs, and `launch` taps "Wait" when a "System UI isn't responding" window holds focus.
  `statica dismiss` does the same on demand.
- **Disk.** One image plus userdata is roughly 2–4 GB. Check `df -h` before adding API levels;
  remove stale AVDs with `avdmanager delete avd -n <name>`.
- **Play image is heavy but is the ARM64 compatibility layer on x86_64.** `up --abi arm64-v8a`
  selects `google_apis_playstore` x86_64 automatically; it exposes `abilist x86_64,arm64-v8a` and
  `libndk_translation.so`. This is translation, not a real arm64 phone: `up` warns, and games,
  Frida, custom preloaders and prebuilt `/data/local/tmp` arm64 binaries may fail. `gms` reports
  Play services and `play` opens the Store, but sign-in is manual. Real arm64 JNI code runs
  translated (slow under TCG; KVM/real hardware for games). The image boots in ~15 min here and
  can ANR under TCG; use `default` for ordinary app tests. Install it with
  `scripts/bootstrap.sh --with-arm64` (or
  `sdkmanager "system-images;android-35;google_apis_playstore;x86_64"`). `doctor` prints
  `arm64 support: native|translated|redroid|none`; `redroid check` adds docker/binderfs/binfmt and
  whether the configured image carries libndk/libhoudini. On an arm64 host the default is already
  `google_apis`/`arm64-v8a` and no bridge is involved.
- **Translated games get further on older APIs (observed).** On a KVM-less TCG host, Minecraft
  Bedrock 1.26.71 on **API 30 `google_apis` x86_64** (which also ships `libndk_translation`;
  `abilist` includes `arm64-v8a`) passes Swappy's refresh-rate init, gains a GLES3 context, runs
  `MinecraftGame::init` and renders frames, then dies with `SIGILL` in its render thread. On
  **API 35 `google_apis_playstore` x86_64** it aborts before any frame: `SIGABRT` in
  `SwappyDisplayManager.nSetSupportedRefreshPeriods` (`berberis: Cannot process signal 11`). Both
  still crash under translation — API 30 just gets further; neither is playable on this host.
- **No real telephony/SMS/camera/NFC.** Emulated GPS and network shaping are available (`geo`,
  `net`); `camera` shows host webcams and guest IDs; use `--camera-back virtualscene` or `webcam0`.
- **Bluetooth is off by default** because the emulated BT stack SIGABRTs under TCG; `--bluetooth`
  opts in. **Clipboard** uses a bundled `app_process` helper on API 35 AOSP (no root needed).

## Verification status

Verified end to end on API 35 in this container:

- `default` x86_64: cold boot 559 s; a snapshot load took 226 s but the SwiftShader framebuffer was
  black. `up --fast` now waits for a frame, deletes a black snapshot, and falls back to a cold boot;
  the fallback path is implemented but was not observed end-to-end in this run.
- `smoke --apk hello.apk` → PASS (pid, frames, live display, 0 crash blocks); `smoke --apk crash.apk`
  → FAIL with `FATAL EXCEPTION`, exit 1; two separate `--apk` inputs install as separate packages.
- `gesture pinch` (auto-roots), `strace` on an active process, `simpleperf` (system binary, auto-root),
  `forward`/`reverse`, `shell -t`, `shell --session`, `run-bin`, `sync`, `keymap`, `pool`, `wait-pkg`, `anim`, `appops`, `intent`, `broadcast`,
  `notifications`, `snapshot save/list`, `scrcpy --install` + connection all exercised.
- `google_apis_playstore` x86_64: `gms` reports Play services/Store present; `play` starts the
  Store; `caps` shows `abilist x86_64,arm64-v8a` and `native_bridge libndk_translation.so (exec=1)`;
  Termux forced with `install --abi arm64-v8a` reports `primaryCpuAbi=arm64-v8a` and its process
  runs, but the Play image ANRs under TCG.
- `redroid check` correctly reports this host lacks binderfs (and binfmt for arm64).

Not verified, and not claimed: iOS, automated Play Store sign-in, Minecraft Bedrock itself (no
licensed APK), hardware NFC/camera capture, `aosp_atd` rendering.

## Additional resources

- **`references/android-emulator.md`** — flags, AVD tuning, adb recipes, UI automation, multi-device
  setups, and how to read the boot log.
- **`references/other-phone-os.md`** — booting postmarketOS, Ubuntu Touch, and Android-x86 images in
  QEMU, plus what is not feasible.
- **`references/troubleshooting.md`** — failure modes (offline device, black screen, ANR dialogs,
  no matching ABIs, disk pressure, snapshot errors) and their fixes.
- **`scripts/bootstrap.sh`** — idempotent SDK install plus CLI build; `--with-arm64` adds the
  x86_64 Play image (ARM bridge) and verifies its build.prop/abilist.
- **`scripts/statica`** — CLI wrapper: `STATICA_BIN`, then `cargo build`, then a prebuilt
  release binary (checksum verified when published), so Rust is not required.
- **`scripts/phone.sh`** — original bash lifecycle, no Rust needed; includes `pull`, `push`,
  `forward`, `reverse`, `doctor`, `dismiss`, and `compile-speed`.
- **`tests/make-fixtures.sh`** — builds `hello.apk`, `crash.apk`, and (with `aarch64-linux-gnu-gcc`) `arm64.apk`, a real AArch64 JNI fixture for the translation layer.
