---
name: statica-phone
description: This skill should be used when the user asks to "test on device", "test this app on a phone", "run this APK", "boot a virtual phone", "test on Android", "check the app on a real device", "take a screenshot of the app", "verify before release on a device", or needs a disposable phone/emulator to install and exercise an app, system image, or other phone OS on the agent's own CPU and RAM.
---

# Statica Phone

A Statica Phone is a disposable, headless phone that runs entirely on the agent's CPU and RAM.
It is an Android emulator backed by QEMU with a writable data partition, so it can install apps,
run them, be driven through touch/keyboard input, screenshotted, and inspected through logcat.
The OS under test is swappable: pick an Android API level, image flavour, and guest ABI at boot.
No physical device, USB, cloud farm, or account is involved.

Use it to answer "does this actually run?" — before a release, after a refactor, or when the user
asks for evidence that an app or OS image boots and works.

## When to use it

Use this skill when the user wants to:

- test an app on a device ("test on device", "check it on a phone", "run the APK")
- produce visual evidence (screenshots, UI trees) of an app running
- verify an app before release, or reproduce a crash outside unit tests
- boot an Android version other than the host's tooling assumes
- exercise a non-Android phone OS in QEMU (see `references/other-phone-os.md`)

Do not use it for iOS. iOS simulators require macOS and Xcode; there is no legal or technical path
on a Linux container. Say so plainly instead of improvising.

## Quick start

```bash
# Point S at this skill's scripts directory wherever you installed it.
S=.agents/skills/statica-phone/scripts   # e.g. ~/.claude/skills/statica-phone/scripts
$S/bootstrap.sh                 # once per container: JDK, SDK tools, emulator, image
$S/phone.sh up                  # boot; prints the adb serial (default emulator-5554)
$S/phone.sh install app.apk
$S/phone.sh launch com.example.app
$S/phone.sh shot out.png
$S/phone.sh logs --crash
$S/phone.sh down
```

`up` is idempotent: if the device is already booted it returns immediately, so a test session can
call it at every step. Run `$S/phone.sh status` at any time to see devices, Android version, ABI,
and boot state.

## Core workflow: prove the app works on a device

1. **Bootstrap once.** Run `scripts/bootstrap.sh`. It installs a JDK if missing, the Android
   command-line tools, `platform-tools`, `emulator`, and one system image. Verify with
   `phone.sh status` after the first boot.
2. **Boot the phone.** `phone.sh up` creates an AVD named `statica-api<API>-<image>-<abi>` on
   demand, launches it headless, waits for `sys.boot_completed`, unlocks the screen, and disables
   animations. It prints the serial. Keep this device up for the whole session; cold boots are the
   slow part.
3. **Install the artifact.** `phone.sh install path/to/app.apk`, or pass a directory containing
   split APKs. The script uses `install -r -g -t` so runtime permissions are granted and test-only
   APKs are accepted. An `INSTALL_FAILED_NO_MATCHING_ABIS` error means the APK ships native code
   only for an ABI the guest does not have; rebuild with the guest ABI or boot an `arm64-v8a` image.
4. **Launch and observe.** `phone.sh launch <package>` starts the launcher activity (falling back
   to `am start -W`). Then:
   - `phone.sh shot report.png` captures what the user would see
   - `phone.sh ui` dumps the accessibility tree with bounds, classes, and labels
   - `phone.sh tap X Y`, `swipe`, `text "..."`, `key BACK|HOME|ENTER|<code>` drive the app
   - `phone.sh logs` dumps logcat; `logs --crash` shows only `FATAL EXCEPTION`/`ANR` blocks
5. **Judge the result.** A run counts as tested only when all of these hold:
   - install output reports success
   - the process is alive: `phone.sh shell pidof <package>` is non-empty
   - the activity is resumed: `dumpsys activity activities` contains `topResumedActivity` or
     `mResumedActivity` for the package
   - the app actually drew frames: `dumpsys gfxinfo <package> | grep 'Total frames'` is greater
     than zero
   - the screenshot is a valid PNG and is not a uniform colour; open it and describe what it shows
   - `logs --crash` finds no `FATAL EXCEPTION` or `ANR in` for the package
   - the UI tree contains the text or controls the user expects, not an error dialog
6. **Tear down.** `phone.sh down` stops this device; `down --all` stops every emulator. Never leave
   emulators running: each one holds CPU and ~2 GB of RAM.

For a repeatable end-to-end gate, use the built-in smoke test:

```bash
$S/phone.sh smoke --apk app.apk --pkg com.example.app --out statica-report
```

It boots, installs, launches, waits, then screenshots, dumps UI and logcat, writes `report.md`,
`screenshot.png`, `ui.txt`, `crashes.txt`, and exits non-zero when the process is gone, a crash
block for the package exists, or the app rendered zero frames. Attach that directory to the final
answer as evidence.

## Commands

| Command | Purpose |
| --- | --- |
| `up [--api N] [--image default\|aosp_atd\|google_atd] [--abi A] [--port P] [--memory MB] [--cores N]` | Boot or reuse a device; prints serial |
| `wait [serial]` | Block until boot completes (default timeout 1800 s) |
| `status` | List devices with Android version, SDK, ABI, boot flag |
| `install <apk\|dir>...` | Install APK(s), including split APK directories |
| `launch <package>` | Start the app's launcher activity |
| `shot [file.png]` | Screenshot from the framebuffer |
| `ui` | Text dump of the accessibility tree |
| `tap X Y` / `swipe X1 Y1 X2 Y2 [ms]` / `text STR` / `key CODE` | Input events |
| `logs [--crash]` | Full logcat, or crash blocks only |
| `shell <cmd...>` | Arbitrary adb shell command |
| `smoke --apk F [--pkg P] [--out D] [--dwell S]` | Install→launch→screenshot/UI/logcat gate; fails on crash, dead process, or zero frames |
| `down [--all]` | Stop device(s) |

All commands accept environment overrides: `ANDROID_HOME` (SDK root, default
`$HOME/.statica/sdk`), `STATICA_STATE` (pid/log directory, default `$HOME/.statica/run`),
`STATICA_BOOT_TIMEOUT` (seconds). Select a non-default device with `--port`.

## Choosing the guest OS

The guest is defined by three coordinates passed to `up`:

- **API level** (`--api 30` … `--api 36`): Android version. Test the minimum and target SDK the app
  declares, not only the newest.
- **Image flavour** (`--image`):
  - `default` — AOSP with a launcher and System UI. The default choice, and the only flavour
    verified here to render frames and produce usable screenshots.
  - `aosp_atd` — Automated Test Device, smaller and faster to boot, but on this host it renders
    no frames: `dumpsys gfxinfo` stays at `Total frames rendered: 0` and `screencap` returns a
    uniform black PNG. Use it only for non-visual checks (install, process alive, logcat).
  - `google_atd` / `google_apis` — includes Play services; needed for apps that use FCM, Maps, or
    Google sign-in. Allocate at least 3 GB of RAM.
- **Guest ABI** (`--abi x86_64` or `arm64-v8a`): must match the APK's native libraries. x86_64 is
  the fast path on x86_64 hosts; arm64 guests run under full instruction translation and are much
  slower.

For a second device at the same time, pass `--port 5556` (and another `--memory`/`--cores` split);
then use `--port 5556` on every subsequent command.

## Constraints on a CPU-only host

- **No `/dev/kvm`.** The emulator refuses to start in software mode unless
  `ANDROID_I_WANT_MY_TCG=yes` is exported; `phone.sh` sets it automatically and passes
  `-accel off`. Boot takes minutes, not seconds. Measured on this 4-vCPU/15 GB host: about 2–5 minutes
  for a warm `default` image and about 7 minutes for the first cold boot; `aosp_atd` boots in about
  2 minutes even cold but renders no frames.
- **No snapshots.** Quick-boot snapshots need an ext4 backing store; containers usually lack it, so
  `phone.sh` boots cold with `-no-snapshot`. The AVD's data partition survives restarts, so the
  second boot skips first-boot dex compilation.
- **No GPU.** Rendering goes through SwiftShader (`-gpu swiftshader_indirect`). Screenshots work on
  the `default` image; heavy games and GPU benchmarks are not representative. On `aosp_atd` the
  guest never draws a frame, so screenshots are black.
- **System ANRs are normal while the guest is busy.** `phone.sh wait` sets
  `hide_error_dialogs=1` and closes system dialogs so they do not cover the app; if an ANR dialog
  still appears, dismiss it with `am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS`.
- **Disk.** One image plus userdata is roughly 2–4 GB. Check `df -h` before installing several API
  levels; remove stale AVDs with `avdmanager delete avd -n <name>`.
- **No Play Store login, no real telephony/SMS/camera.** Emulated sensors, GPS, and network are
  available through extended controls, but do not claim hardware-specific behaviour was tested.

## Reporting

State exactly what ran: API level, image flavour, ABI, APK version, and the evidence paths. Quote
the crash lines when a test fails. Never claim "tested on device" from a build alone, and never
present a screenshot taken before the app finished launching as proof that it works.

This workflow was verified on API 35 `default` x86_64: a hello-world APK installed, launched,
rendered (screenshot shows its activity), and passed `smoke`; a deliberately crashing APK made
`smoke` exit non-zero with the `FATAL EXCEPTION` block in `crashes.txt`.

## Additional resources

- **`references/android-emulator.md`** — flags, AVD tuning, adb recipes, UI automation, multi-device
  setups, and how to read the boot log.
- **`references/other-phone-os.md`** — booting postmarketOS, Ubuntu Touch, and Android-x86 images in
  QEMU when the task requires a non-Android OS, plus what is not feasible.
- **`references/troubleshooting.md`** — failure modes (offline device, boot loop, no matching ABIs,
  disk pressure, TCG refusal) and their fixes.
- **`scripts/bootstrap.sh`** — idempotent SDK install.
- **`scripts/phone.sh`** — device lifecycle and evidence commands.
