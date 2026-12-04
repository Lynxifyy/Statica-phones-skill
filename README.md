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
| `statica up` | Boot or reuse a headless device, print its adb serial |
| `statica status` / `doctor` | Devices and versions / host readiness |
| `statica preflight app.apk` | minSdk, targetSdk, ABI and launcher checks before install |
| `statica install app.apk` | Install APKs or a directory of split APKs |
| `statica launch <package>` | Start the launcher activity and wait for it to be resumed |
| `statica shot out.png` | Screenshot from the framebuffer |
| `statica display` | Framebuffer size and whether it is actually rendering |
| `statica ui` / `tap-text` / `wait-text` | Accessibility tree, tap by label, wait for text |
| `statica tap/swipe/text/key` | Drive the app by coordinates and keys |
| `statica logs [--crash] [--pkg P]` | logcat, or only crash blocks for a package |
| `statica health` / `record` / `geo` / `net` | Battery, memory, disk / screen recording / GPS / network shaping |
| `statica smoke --apk F --pkg P` | Full gate: install → launch → screenshot → UI → logcat |
| `statica down [--all]` | Stop the device(s) |

`smoke` exits non-zero when install or launch fails, the process dies, a `FATAL EXCEPTION`/`ANR`
block mentions the package, zero frames rendered, or the framebuffer is uniform, and writes
`report.md`, `screenshot.png`, `ui.txt`, `logcat.txt`, and `crashes.txt` as evidence. Every command
accepts `--json`.

## Requirements

- Linux x86_64 (tested on Debian 13 in a container)
- 4 vCPUs and 8 GB RAM recommended; ~10 GB free disk for SDK + images
- `java` 17+ (bootstrap installs OpenJDK 21 via apt when missing)
- No `/dev/kvm` required — the emulator runs under QEMU TCG

`scripts/bootstrap.sh` installs everything into `$HOME/.statica/sdk`: Android command-line tools,
platform-tools, emulator, one system image, and build-tools. It is idempotent.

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
$S/statica up                    # boot; prints emulator-5554
$S/statica preflight app.apk
$S/statica install app.apk
$S/statica launch com.example.app
$S/statica shot out.png
$S/statica logs --crash
$S/statica down
```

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

- QEMU with `-accel off` (TCG), `-no-window`, `-no-snapshot`, SwiftShader rendering.
- AVDs are created on demand as `statica-api<API>-<image>-<abi>` and reused across runs; the data
  partition persists, so only the first boot pays dex compilation.
- The AVD's `config.ini` is rewritten to `hw.gpu.enabled=yes` / `hw.gpu.mode=swiftshader_indirect`
  before launch. `avdmanager` writes `hw.gpu.enabled=no`, and a guest booted with GPU disabled
  composites a black framebuffer forever — `up --wipe` re-initialises such an AVD.
- Boot readiness is `sys.boot_completed=1`; `up` then wakes the screen, disables animations, sets
  `hide_error_dialogs=1`, closes system dialogs, checks the framebuffer is not uniform, and
  `launch` taps "Wait" if a "System UI isn't responding" dialog holds focus.
- State (pids, logs) lives in `$STATICA_STATE` (default `$HOME/.statica/run`).
- Quick-boot snapshots are opt-in (`up --snapshot`) and unsupported on overlayfs: the emulator logs
  `Length mismatch ... device 'ram'` and cold boots.

## Limitations

- No Play Store login, no real telephony/SMS/camera/NFC.
- No snapshot quick-boot on non-ext4 storage; no `/dev/kvm`, so boot stays in the minutes.
- GPU results are SwiftShader; not representative for games or benchmarks.
- iOS is out of scope: simulators need macOS and Xcode.
- Non-Android phone OSes are possible but unverified; see `references/other-phone-os.md`.

## Layout

```
SKILL.md                        # agent-facing instructions and workflow
Cargo.toml, src/                # Rust CLI (statica)
scripts/bootstrap.sh            # idempotent SDK install + CLI build
scripts/statica                 # CLI wrapper, builds on first use
scripts/phone.sh                # bash implementation of the same lifecycle
tests/make-fixtures.sh          # builds hello.apk and crash.apk for a device self-test
references/android-emulator.md  # flags, AVD tuning, adb recipes
references/troubleshooting.md   # failure modes and fixes
references/other-phone-os.md    # postmarketOS, Ubuntu Touch, Android-x86 notes
```

## License

MIT — see [LICENSE](LICENSE).
