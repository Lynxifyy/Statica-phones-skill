# Statica Phone

A disposable virtual phone for AI coding agents. It boots a real Android emulator on the agent's
own CPU and RAM — no KVM, no USB, no cloud device farm, no account — so an agent can install an
APK, launch it, drive it, screenshot it, and read logcat before claiming an app "works on device".

The guest OS is swappable: pick the API level, image flavour, and ABI at boot.

Two front ends drive the same device: `statica`, a Rust CLI in `src/` (primary), and `phone.sh`,
the original bash implementation (fallback, and a readable reference for the raw adb commands).

## What it gives an agent

| Command | Purpose |
| --- | --- |
| `statica up` | Boot or reuse a headless device; `--image`, `--device`, `--gpu auto\|swiftshader_indirect\|angle_indirect\|host\|guest\|off\|custom-icd:JSON`, `--audio`, `--camera-*`, `--storage`, `--fps`, `--memory`, `--cores`, `--writable-system`, `--bluetooth`, `--fast`; `--gpu auto` uses the host GPU only when a `/dev/dri/renderD*` node is readable and writable, and logs why it fell back |
| `statica snapshot list\|save\|load\|delete [NAME]` | Quick-boot snapshots; `down --save` saves one before stopping |
| `statica connect HOST[:PORT]` | Attach a physical arm64 phone or Redroid/Waydroid container; use its serial with `--serial` |
| `statica redroid up\|down\|status\|check` | Persistent Redroid container (x86_64 or arm64); `--name`, `--gpu`, `--width/--height/--dpi/--fps`; data under `~/.statica/redroid/<name>/data`; `check` prints the exact install command for each missing prerequisite, and `check --with-bridge` asserts that a local x86_64 image actually ships libndk/libhoudini (statica never pulls images) |
| `statica status` / `doctor` | Devices and versions / host readiness, arch-vs-ABI warnings |
| `statica preflight app.apk` | minSdk, targetSdk, ABI (aapt + `lib/<abi>/` from the APK zip), launcher checks, Frida/gadget/preloader sidecars, and explicit warnings when an arm64-only APK or Swappy/libminecraftpe would run under libndk/libhoudini translation |
| `statica install app.apk` | APKs, split dirs, `.apks`/`.xapk` bundles, `.obb`, and `.mcpack`/`.mcworld`/`.mcaddon`; `--abi arm64-v8a` forces a translated ABI on the Play image; `--aot` compiles the app after install |
| `statica compile <package> [--mode speed\|speed-profile\|quicken]` | AOT-compile an installed app (`cmd package compile`); `speed` removes most startup ANRs on TCG |
| `statica launch <package>` | Start the launcher activity and wait for it to be resumed |
| `statica intent -a ACTION [-d URI] [-n PKG/ACT] [--es K V]` | Deep links, file/MIME intents, typed extras |
| `statica grant/revoke` / `appops` / `accessibility` / `whitelist` | Runtime permissions, app-ops (overlay, all-files), accessibility services, Doze |
| `statica shot out.png` | Screenshot from the framebuffer |
| `statica display` | Framebuffer size and whether it is actually rendering |
| `statica ui` / `tap-text` / `wait-text` | Nested accessibility tree (all attributes), tap by label, wait for text |
| `statica tap/swipe/text/key` / `gesture` | Coordinates, keys, long-press/double-tap/drag/scroll/pinch; `sendevent` replays raw multi-touch |
| `statica batch [FILE\|-] [--continue] [--timeout S]` | Newline-delimited `tap`, `swipe`, `key`, `sleep MS`, `shot PATH` actions over one persistent `shell:` connection; stops at the first failure unless `--continue` |
| `statica keymap FILE --press KEY` | BlueStacks-style keyboard-to-touch bindings (`tap`, `longpress`, `swipe`, `key`, `text`); coordinates accept `%` of the current display |
| `statica logs [--crash] [--pkg P] [--follow] [--level E] [--tag T] [--since T]` | logcat snapshots or a live filtered stream |
| `statica shell -t` / `shell --session NAME CMD` / `run-bin F` | Interactive PTY / persistent shell (cwd, exported env and background jobs survive separate calls) / execute a pushed native binary; `shell` accepts `--cwd`, repeatable `--env K=V`, `--session ... --timeout S`, and `--session ... --reset` to restart a wedged session; `--json` gives session runs structured `stdout`, `stderr`, `exit` and `duration_ms` instead of merged output; `run-bin` checks ELF ABI and `--json` captures output |
| `statica inputs` / `trace` | Input devices and multitouch caps / `atrace` capture |
| `statica instrument COMPONENT` | `am instrument -w` for JUnit/Espresso/UIAutomator suites |
| `statica caps` / `profile <pkg>` | GLES/Vulkan/ABI/native-bridge/display / meminfo + gfxinfo |
| `statica scrcpy --install` | Fetch the official Linux x86_64 scrcpy; mirror or record headless with `--no-window --record` |
| `statica simpleperf <pkg>` / `strace <pkg>` | Native CPU profile / syscall trace (guest binaries required) |
| `statica forward` / `reverse` | adb port forwarding for dev servers, MCP bridges, bundlers |
| `statica sync LOCAL REMOTE [--watch]` | Push a file/dir now, then re-push changed files on a timer (shared-folder workflow) |
| `statica pool up N\|down\|status` | Orchestrate several emulator ports; refuses >1 TCG guest without `--allow-slow` (KVM recommended) |
| `statica sensor` / `sms` / `call` / `airplane` / `battery` / `rotate` / `anim` | Sensors, fingerprint, telephony, system state |
| `statica wait-pkg <pkg>` | Wait for a companion launcher to start its game process |
| `statica setting get\|put\|delete <ns> KEY [V]` | Dark mode, locale, font scale, animation speed |
| `statica notifications` / `windows` / `clipboard` | Notification shade, window/surface focus, and real clipboard get/set (the CLI pushes a tiny `app_process` helper because API 35 AOSP dropped `cmd clipboard`) |
| `statica gms` / `play [PKG]` / `camera` | Play services status, open Play Store, host webcams + guest camera IDs |
| `statica health` / `record` / `geo` / `net` | Battery, memory, disk / screen recording / GPS / network shaping |
| `statica smoke --apk F [--apk F2] [--split-dir D] [--aot]` | Full gate: install → launch → screenshot → UI → logcat; `--json` returns `pass`, errors and the report path |
| `statica bugreport <pkg> [--out DIR] [--timeout S]` | One command for the usual evidence bundle: `device.txt`, `focused_window.txt`, `gfxinfo.txt`, `meminfo.txt`, filtered `logcat.txt`, `crashes.txt`, `ui.txt`, `screenshot.png`, `summary.txt` |
| `statica bench [--iterations N]` / `gpu-bench` | Side-by-side native-TCP vs `adb` subprocess latency / which GPU backend `auto` picks and what the host exposes (`/dev/dri`, Vulkan ICDs, EGL) |
| `statica down [--all]` | Stop the device(s) |

`smoke` exits non-zero when install or launch fails, the process dies, a `FATAL EXCEPTION`/`ANR`
block mentions the package, zero frames rendered, or the framebuffer is uniform, and writes
`report.md`, `screenshot.png`, `ui.txt`, `logcat.txt`, and `crashes.txt` as evidence. Crash blocks
carry a hint in `logs --crash`, `bugreport`, and `smoke --json`: `native_bridge_fault` (libndk/
berberis), `swappy_gl_init`, or `known_tcg_quirk` (Bluetooth SIGABRT noise, ignored for the smoke
verdict). Every command accepts `--json`.

Four agent-facing details are deliberate: cheap adb operations (`get-state`, `devices`,
`getprop`, `pidof`, `pm path`, `props`, screenshots, `batch`) go through the ADB server's
smart-socket protocol instead of spawning a process, with transparent fallback to the `adb`
binary; `status` and `doctor` report arm64 capability as `native`, `translated`
(libndk/libhoudini) or `unsupported` from one bounded `getprop` round-trip; and `doctor` /
`gpu-bench` print which GPU `--gpu auto` would pick and why; and a device that reports `offline`
is recovered with `adb reconnect offline`, then a bounded adb server restart, instead of waiting
out the boot timeout or failing a status check. Persistent session runs separate stdout and
stderr; a timed-out command restarts the session and says so instead of leaving the shell wedged
mid-command. Architecture and honest limits: `docs/RUST_ARCHITECTURE.md`.

## Requirements

- Linux x86_64 or arm64 (tested on Debian 13 x86_64 in a container); macOS x86_64/arm64 via HVF
- The guest ABI follows the host: x86_64 hosts boot x86_64 images, arm64 hosts boot arm64-v8a
- 4 vCPUs and 8 GB RAM recommended; ~10 GB free disk for SDK + images
- `up` sizes the guest to the host: half of host RAM (2–8 GiB) and one core less than the host
  (1–4) unless `--memory`/`--cores` override it
- `java` 17+ (bootstrap installs OpenJDK 21 via apt when missing)
- No `/dev/kvm` required — the emulator runs under QEMU TCG

`scripts/bootstrap.sh` installs everything into `$HOME/.statica/sdk`: Android command-line tools,
platform-tools, emulator, one system image, and build-tools. It is idempotent. `bootstrap.sh
--with-arm64` additionally installs the x86_64 Play image that provides the ARM bridge and verifies
its `libndk_translation.so` / `abilist` declaration in the root and split property files.

`scripts/statica` runs the CLI without requiring Rust: it uses `STATICA_BIN`, then a local
`cargo build`, then downloads `statica-<target>` from the latest GitHub release (checksum verified
when published). The bash fallback `scripts/phone.sh` needs neither.

## Install

Copy this repository into your agent's skills directory:

```bash
# OpenHands / workspace-scoped skills
git clone https://github.com/Lynxifyy/Statica-phones-skill.git .agents/skills/statica-phone

# Claude Code / user-scoped skills
git clone https://github.com/Lynxifyy/Statica-phones-skill.git ~/.claude/skills/statica-phone
```

The skill triggers on phrases such as "test on device", "run this APK", "boot a virtual phone",
"take a screenshot of the app", or "verify before release on a device".

## Quick start

```bash
S=.agents/skills/statica-phone/scripts   # adjust to your install path

$S/bootstrap.sh                  # once per container (SDK + Rust CLI)
$S/statica setup --fast          # one-shot: checks + AVD + cold-boot + wifi + game mode
$S/statica preflight app.apk
$S/statica install app.apk
$S/statica grant com.example.app android.permission.CAMERA
$S/statica launch com.example.app
$S/statica shot out.png
$S/statica logs --pkg com.example.app
$S/statica ui --timeout 30
$S/statica game res low          # 720 px short side, native aspect — biggest TCG win
$S/statica down
```

`setup` is idempotent: rerun it and it just reports the booted device. `up --fast` resumes a saved
quick-boot snapshot instead of cold-booting. All commands emit JSON with `--json` for agents.

## Verified matrix

Measured on a 4-vCPU / 15 GB container without KVM:

| Guest | Renders frames | Screenshots | Boot (cold / warm) |
| --- | --- | --- | --- |
| API 35 `default` x86_64 | yes | yes | ~7 min / 4–7 min |
| API 35 `aosp_atd` x86_64 | **no** | black | ~2 min / ~1 min |

Boot time is dominated by TCG; it is not improved by the Rust front end. What the Rust CLI removes
is per-command overhead (median of 3–5 runs): `status` −19%, `launch` −9%, `shot` −2%, `ui` ~0%.
The guest itself spends ~7 s on a uiautomator dump and ~5.7 s on a screencap. Reproduce with
`statica bench`.

The `aosp_atd` image resumes activities but never draws a frame on this host: `dumpsys gfxinfo`
reports `Total frames rendered: 0` and `screencap` returns a uniform black PNG, under both
`-gpu swiftshader_indirect` and `-gpu guest`. Use `default` whenever visual evidence matters; ATD
is fine for install/logcat-only checks. `smoke` fails on zero frames so a blind image cannot pass
silently.

## How it works

- QEMU with `-accel off` (TCG), `-no-window`, SwiftShader rendering; `-no-snapshot` unless `--fast`.
- AVDs are created on demand as `statica-api<API>-<image>-<abi>` and reused across runs; the data
  partition persists, so only the first boot pays dex compilation.
- The AVD's `config.ini` is rewritten to `hw.gpu.enabled=yes` / `hw.gpu.mode=swiftshader_indirect`
  before launch. `avdmanager` writes `hw.gpu.enabled=no`, and a guest booted with GPU disabled
  composites a black framebuffer forever — `up --wipe` re-initialises such an AVD.
- Boot readiness is `sys.boot_completed=1`; `up` then wakes the screen, disables animations, sets
  `hide_error_dialogs=1`, closes system dialogs, checks the framebuffer is not uniform, and
  `launch` taps "Wait" if a "System UI isn't responding" dialog holds focus.
- State (pids, logs) lives in `$STATICA_STATE` (default `$HOME/.statica/run`).
- Quick-boot snapshots are opt-in (`up --fast`); on ext4 a warm boot measured 226 s vs 559 s cold,
  but SwiftShader snapshots can load black on this host. `up --fast` detects a uniform framebuffer,
  deletes the bad snapshot, and falls back to a cold boot instead of leaving a black screen.
  `down --save` (or `snapshot save`) writes a snapshot explicitly; overlayfs/aufs is skipped with a
  warning.

## Web control plane + showcase site

`web/server.py` is a stdlib-only HTTP server that serves both an advertising/showcase site and the
same device layer over HTTP, so a human opens a browser instead of a terminal:

```
python3 server.py --port 12000     # then open http://localhost:12000
```

It listens on `127.0.0.1` by default. Add `--bind 0.0.0.0` only on a trusted,
isolated host to expose it to the network, and consider `STATICA_WEB_TOKEN=...`
to require an `X-Statica-Token` header (or `?token=`) on API calls and the
WebSocket PTY; cross-origin WebSocket upgrades are rejected. APK uploads are
capped by `STATICA_MAX_UPLOAD` (default 2 GiB), and `.xapk`/`.apks` bundles
install their split APKs and push their `.obb` assets to the guest.
The server honours `STATICA_AVD_HOME`, writes `emulator-<port>.pid` like the
CLI, and records TCG/latency flags in `web/data/`.

| Route | What it does |
| --- | --- |
| `/` (site) | Marketing/showcase page with a terminal theme, live stats, and real framebuffer captures of a real app running on the emulated phone and tablet |
| `dashboard.html` | Device grid: create, activate ("cold-boot now"), stop, wipe; live CPU/RAM tracking; live framebuffer per running device |
| `console.html` | Browser console: **auto-opens a running device**; if none is running it shows the setup screen with one-click `ACTIVATE + STREAM`. Real-time framebuffer, click-to-tap, HOME/BACK/RECENTS keys, live logcat overlay, install-APK / launch boxes, device picker, in-page **REC (screenrecord)**, **game settings** (RES 720p/FHD, FPS caps), and an **interactive WebSocket PTY** (cwd/jobs survive the page) |
| `/api/devices` | Registry REST: create/activate/deactivate/wipe, plus `shot` (JPEG/PNG frame), `stream.mjpg` (JPEG parts with Pillow, PNG parts without; Chrome renders both), `pty` (WebSocket bridge to a real `adb shell -t`), `logcat.lines`, `logcat.clear`, `ui`, `tap`, `record`, `perf`; clips download from `/rec/<id>-rec.mp4` |
| `/api/devices/<id>/connect` | `POST {"serial":"host:port"}` or a USB serial: register an already-running physical/Redroid/Waydroid phone as a first-class device; `activate` no longer tries to boot it, `deactivate` only disconnects network targets. The Devices page has the same form. |

API responses are JSON; frames are real captures pulled from each guest's framebuffer (`screencap -p`; JPEG conversion uses optional Pillow);
usage rows show the host time the device burned. The showcase site ships with real captures
(`web/site/bo-phone-frame.png`, `web/site/bo-tablet-frame.png`) taken from the Bedrock Offset
Extractor APK (com.chimerateam.offsetextractor) actually running on each AVD.

## Performance: what "fast" means here

This host runs QEMU **TCG** (`-accel off`) — there is no `/dev/kvm`, so the guest is a pure
software translation loop. Numbers observed on a 4-vCPU Debian container (Honest, not marketing):

| Step | TCG reality | KVM reality (for contrast) |
| --- | --- | --- |
| Cold boot to `sys.boot_completed` | ~400 s (≈7 min) first `google_apis` boot, up to ~14 min on a busy `google_atd`; `aosp_atd` ~2 min | 30–60 s |
| APK install (211 MB) | ~5 min 38 s | 10–30 s |
| First launch of an activity | ~29 s (NewPipe) | 2–5 s |
| `screencap -p` frame | ~5–10 s each (frame is the guest composing via SwiftShader) | <1 s |
| Live stream | real frames, but ~0.1–0.2 fps — a slide deck, not 60 Hz | smooth |

Every number in the TCG column is the guest translating ARM/x86 through software; the **CLI itself
is free** (thin adb/emulator wrappers returning immediately) — the seconds are the phone, not the
harness. Slowness is TCG, full stop, and any claim of "500 ms boot" without KVM is false.

The skill fights back with the cheap wins: `-no-boot-anim`, animations set to 0,
`hide_error_dialogs=1`, SwiftShader compositor (GPU off ⇒ black framebuffer), keeping the AVD data
partition warm, and running one device at a time. New levers for speed:

- `statica ui --timeout N [--partial]` — the accessibility dump is now bounded, so a huge app tree
  can no longer hang a step; partial trees are returned on demand.
- `statica game res low` or the console's **RES 720p** — halves/de-quarters the surface the guest
  has to composite, the biggest TCG win after boot.
- `statica up --fast` / `statica setup --fast` resume a saved quick-boot snapshot when the
  filesystem allows it; measured 226 s warm vs 559 s cold. If the snapshot loads black (SwiftShader),
  `up` falls back to a cold boot and removes the snapshot rather than showing a black screen.
- `statica logs --engine` and console **FPS** caps target the exact engine lines and cap rendering.
- Native ADB transport removes host-side process overhead: on a loopback stub, `devices`,
  `props`, `getprop` and a `screencap` request measured 0.2–0.3 ms over TCP versus
  20.3–20.4 ms through an `adb` subprocess. That is transport only; guest-side work is still
  TCG/SwiftShader. `statica bench` reports both side by side, and `docs/RUST_ARCHITECTURE.md`
  explains the measurement.
- `statica batch` sends a whole tap/swipe/key/sleep sequence over one persistent shell, so a
  10-step UI flow costs one shell instead of ten CLI invocations.
- `statica up --fps 60` writes `hw.lcd.fps` into the AVD config, so Choreographer/Swappy sees a
  stable refresh rate rather than the emulator default. This changes pacing, not TCG throughput.
- `statica preflight` warns when an APK links Swappy/libminecraftpe and the target is an
  arm64-on-x86_64 (`libndk_translation`) guest; that path has been observed to SIGABRT in
  `berberis` before gameplay. Statica does not patch Google's translator.
- `statica up --gpu auto` picks the host GPU only when a `/dev/dri/renderD*` node is readable
  and writable, and logs the fallback reason; `--gpu custom-icd:JSON` is the hook for a custom
  Vulkan ICD (the renderer boundary is in `src/gpu.rs`). `statica install --aot` compiles a large
  debug APK so the first launch skips interpreter warm-up (the usual TCG ANR), and `doctor`
  states the same trade-off instead of pretending startup is fast without KVM.

A "500ms boot" needs KVM or cloud hardware — on this host it is **not physically reachable**, and
that is stated plainly rather than faked.

## GitHub Pages

The static marketing site (`web/site/`) is published to
**https://Lynxifyy.github.io/Statica-phones-skill/**.

- Live console/dashboard endpoints only work while the control-plane server
  (`web/server.py`) is running on a host with an emulated device; the Pages
  build detects the missing backend and falls back to the bundled captures.
- Update it:
  - `scripts/publish-pages.sh` — push the current `web/site` to `gh-pages`.
  - Or merge to `main`: `.github/workflows/pages.yml` re-publishes it on any
    change under `web/site/`.

## Limitations

- `redroid check` preflights Docker, binderfs and (for arm64 on x86_64) binfmt/qemu. `redroid up`
  fails with the exact missing prerequisite instead of a container that exits. It keeps `/data` in
  `~/.statica/redroid/<name>/data` across `down`/`up`, and accepts `--name`, `--gpu host|guest`,
  `--width`, `--height`, `--dpi`, `--fps`. A host without binderfs (this container) cannot run
  Redroid; use `statica connect` to a phone.
- **Native ARM64 guests.** The ABI and image follow the host. On an arm64 host (Apple Silicon,
  arm64 Linux) `statica up` defaults to `--abi arm64-v8a --image google_apis` and boots
  `system-images;android-35;google_apis;arm64-v8a` natively; override the flavour with `--image`.
  `--abi x86_64` there is rejected with a clear error instead of leaving a dead emulator, and
  `doctor` reports `default abi`, the image and the acceleration backend (`kvm`, `hvf`, or `tcg`).
- **ARM64 compatibility layer on x86_64.** The SDK's x86_64 emulator cannot boot an arm64 guest
  (Google does not ship the aarch64 QEMU for it). `statica up --abi arm64-v8a` on x86_64 therefore
  boots the `google_apis_playstore` x86_64 image, whose `libndk_translation.so` exposes
  `abilist x86_64,arm64-v8a`. This is **translation, not a real arm64 phone**: `up` prints a
  warning, and games, Frida, custom preloaders and prebuilt `/data/local/tmp` arm64 binaries may
  fail. `statica install --abi arm64-v8a` installs and runs real AArch64 JNI libraries; `status`
  reports `arm64=translated` and `doctor` shows `arm64 support: translated (...)`. Install the
  image with `scripts/bootstrap.sh --with-arm64` (or
  `sdkmanager "system-images;android-35;google_apis_playstore;x86_64"`). `doctor` and
  `redroid check` report the available paths (`native`, `translated`, `redroid`, `none`); the
  latter also prints docker/binderfs/binfmt status, the exact fix command for each missing
  prerequisite, and whether the configured image carries libndk/libhoudini; `preflight` warns
  before an arm64-only APK is installed onto a translated guest. For a real arm64 guest on an x86_64 host, run
  `statica redroid up --image redroid/redroid:14.0.0_arm64` (needs Docker, binderfs and qemu
  binfmt) or attach a phone with `statica connect`; translation is correct but slow under TCG.
- No automated Play Store login. Boot `--image google_apis_playstore` for Play services and the
  Store, then sign in manually; `statica gms` reports what is installed and `statica play [PKG]`
  opens the Store.
- Telephony/SMS, sensors, fingerprint and battery state are emulated; there is no real radio, NFC,
  or camera capture. `statica camera` lists host webcams and guest camera IDs; use
  `--camera-back virtualscene` for a synthetic scene or `webcam0` when the host exposes `/dev/video*`.
- Quick-boot snapshots work on ext4: measured warm boot 248 s vs 559 s cold on this host. On
  overlayfs/aufs `doctor` warns and snapshots are skipped; set `STATICA_AVD_HOME` to an ext4 path.
  No `/dev/kvm`, so boots and frames still take minutes.
- Bluetooth is disabled after boot by default because the emulated BT stack SIGABRTs under TCG;
  pass `--bluetooth` when the app under test needs it.
- `clipboard get/set` works on API 35 AOSP without root: `statica` pushes
  `assets/statica-clip.dex` to `/data/local/tmp` and calls `IClipboard` through `app_process` as
  `com.android.shell`. If a device blocks that path it falls back to `cmd clipboard` when present.
- `text` is ASCII-only on the stock AOSP image; Android's `input text` throws a
  `NullPointerException` for CJK/emoji. Install ADBKeyboard (`com.android.adbkeyboard`) and
  `statica text`/the console automatically switch IMEs, inject Unicode, and restore the previous
  IME. Without it the command fails with that instruction instead of crashing the shell.
- `backup` streams `run-as tar` for debuggable apps and `su 0`/`su -c tar` on rooted targets
  (emulator, Redroid, rooted phone). Android 12+ removed the old `adb backup` path for
  non-debuggable apps; `statica backup` says so instead of producing a useless file.
- scrcpy connects and records (`--no-window --record out.mp4`), but a CPU-only guest encodes far
  slower than real time; `statica record` captures at 720 px on the short side (falling back to 480)
  because the TCG encoder emits zero frames at 1080x2400, so use it for evidence, not benchmarking.
- GPU results are SwiftShader; not representative for games or benchmarks.
- Changing display resolution (`game res`, console RES) restarts the guest UI and occasionally
  trips the emulated Bluetooth stack into a native crash loop (SIGABRT in `bt_stack_manage`) that
  needs a device reboot to clear — keep 720p only when you need it, and `wipe`/`deactivate` + `up`
  if the guest ever fails to settle.
- iOS is out of scope: simulators need macOS and Xcode.
- Non-Android phone OSes are possible but unverified; see `references/other-phone-os.md`.

## Layout

```
SKILL.md                        # agent-facing instructions and workflow
Cargo.toml, src/                # Rust CLI (statica)
scripts/bootstrap.sh            # idempotent SDK install + CLI build
scripts/statica                 # CLI wrapper, builds on first use
scripts/phone.sh                # original bash lifecycle (subset; no bundles/intent/sensors)
tests/make-fixtures.sh          # builds hello/crash/arm64 APKs for a device self-test
references/android-emulator.md  # flags, AVD tuning, adb recipes
references/troubleshooting.md   # failure modes and fixes
references/other-phone-os.md    # postmarketOS, Ubuntu Touch, Android-x86 notes
docs/RUST_ARCHITECTURE.md       # adb_proto / batch / gpu boundary, honest limits and measurements
```

## License

MIT — see [LICENSE](LICENSE).
