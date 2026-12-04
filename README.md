# Statica Phone

A disposable virtual phone for AI coding agents. It boots a real Android emulator on the agent's
own CPU and RAM — no KVM, no USB, no cloud device farm, no account — so an agent can install an
APK, launch it, drive it, screenshot it, and read logcat before claiming an app "works on device".

The guest OS is swappable: pick the API level, image flavour, and ABI at boot.

## What it gives an agent

| Command | Purpose |
| --- | --- |
| `phone.sh up` | Boot or reuse a headless device, print its adb serial |
| `phone.sh wait` / `status` | Block until boot completes / show devices |
| `phone.sh install app.apk` | Install APKs or a directory of split APKs |
| `phone.sh launch <package>` | Start the launcher activity |
| `phone.sh shot out.png` | Screenshot from the framebuffer |
| `phone.sh ui` | Accessibility tree with bounds and labels |
| `phone.sh tap/swipe/text/key` | Drive the app |
| `phone.sh logs [--crash]` | logcat, or only crash blocks |
| `phone.sh smoke --apk F --pkg P` | Full gate: install → launch → screenshot → UI → logcat |
| `phone.sh down [--all]` | Stop the device(s) |

`smoke` exits non-zero when the process dies, a `FATAL EXCEPTION`/`ANR` block mentions the package,
or the app rendered zero frames, and writes `report.md`, `screenshot.png`, `ui.txt`, and
`crashes.txt` as evidence.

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

$S/bootstrap.sh                  # once per container
$S/phone.sh up                   # boot; prints emulator-5554
$S/phone.sh install app.apk
$S/phone.sh launch com.example.app
$S/phone.sh shot out.png
$S/phone.sh logs --crash
$S/phone.sh down
```

## Verified matrix

Measured on a 4-vCPU / 15 GB container without KVM:

| Guest | Renders frames | Screenshots | Boot (cold / warm) |
| --- | --- | --- | --- |
| API 35 `default` x86_64 | yes | yes | ~7 min / 2–5 min |
| API 35 `aosp_atd` x86_64 | **no** | black | ~2 min / ~1 min |

The `aosp_atd` image resumes activities but never draws a frame on this host: `dumpsys gfxinfo`
reports `Total frames rendered: 0` and `screencap` returns a uniform black PNG, under both
`-gpu swiftshader_indirect` and `-gpu guest`. Use `default` whenever visual evidence matters; ATD
is fine for install/logcat-only checks. `smoke` fails on zero frames so a blind image cannot pass
silently.

## How it works

- QEMU with `-accel off` (TCG), `-no-window`, `-no-snapshot`, SwiftShader rendering.
- AVDs are created on demand as `statica-api<API>-<image>-<abi>` and reused across runs; the data
  partition persists, so only the first boot pays dex compilation.
- Boot readiness is `sys.boot_completed=1`; `wait` then unlocks the screen, disables animations,
  sets `hide_error_dialogs=1`, and closes system dialogs so ANR dialogs cannot cover the app.
- State (pids, logs) lives in `$STATICA_STATE` (default `$HOME/.statica/run`).

## Limitations

- No Play Store login, no real telephony/SMS/camera/NFC.
- GPU results are SwiftShader; not representative for games or benchmarks.
- iOS is out of scope: simulators need macOS and Xcode.
- Non-Android phone OSes are possible but unverified; see `references/other-phone-os.md`.

## Layout

```
SKILL.md                        # agent-facing instructions and workflow
scripts/bootstrap.sh            # idempotent SDK install
scripts/phone.sh                # device lifecycle and evidence commands
references/android-emulator.md  # flags, AVD tuning, adb recipes
references/troubleshooting.md   # failure modes and fixes
references/other-phone-os.md    # postmarketOS, Ubuntu Touch, Android-x86 notes
```

## License

MIT — see [LICENSE](LICENSE).
