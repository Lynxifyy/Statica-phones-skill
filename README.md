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

## Web control plane + showcase site

`web/server.py` is a stdlib-only HTTP server that serves both an advertising/showcase site and the
same device layer over HTTP, so a human opens a browser instead of a terminal:

```
python3 server.py --port 12000     # then open http://localhost:12000
```

| Route | What it does |
| --- | --- |
| `/` (site) | Marketing/showcase page with a terminal theme, live stats, and real framebuffer captures of a real app running on the emulated phone and tablet |
| `dashboard.html` | Device grid: create, activate ("cold-boot now"), stop, wipe; live CPU/RAM tracking; live framebuffer per running device |
| `console.html?d=phone` | Browser console: real-time framebuffer, click-to-tap, swipe/type, HOME/BACK/RECENTS keys, live logcat overlay, install-APK and launch boxes |
| `/api/devices` | Registry REST: create/activate/deactivate/wipe, plus `shot` (PNG frame), `stream.mjpg` (MJPEG feed), `logcat.lines`, `logcat.clear`, `ui`, `tap` |

API responses are JSON; frames are real PNGs pulled from each guest's framebuffer (`screencap -p`);
usage rows show the host time the device burned. The showcase site ships with real captures
(`web/site/bo-phone-frame.png`, `web/site/bo-tablet-frame.png`) taken from the Bedrock Offset
Extractor APK (com.chimerateam.offsetextractor) actually running on each AVD.

## Performance: what "fast" means here

This host runs QEMU **TCG** (`-accel off`) — there is no `/dev/kvm`, so the guest is a pure
software translation loop. Numbers observed on a 4-vCPU Debian container (Honest, not marketing):

| Step | TCG reality |
| --- | --- |
| Cold boot to `sys.boot_completed` | ~4–7 min first boot (dex compile); ~3–4 min warm |
| Reboot (guest restart) | ~2–3 min |
| APK install (8 MB) | ~1 min single-guest, much slower under load |
| First launch of an activity | ~20–60 s; first frame up to ~2–3 min on a loaded host |
| `screencap -p` frame | ~5–10 s each (frame is the guest composing via SwiftShader) |
| Live stream | real frames, but ~0.1–0.2 fps — a slide deck, not 60 Hz |

The skill fights back with the cheap wins: `-no-boot-anim`, animations set to 0,
`hide_error_dialogs=1`, SwiftShader compositor (GPU off ⇒ black framebuffer), keeping the AVD data
partition warm, and running one device at a time. A "500ms boot" needs KVM or cloud hardware —
on this host it is **not physically reachable**, and that is stated plainly rather than faked.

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
