# Rust architecture

`statica` is a single Rust binary with no third-party crates in the default
release build. This document describes the layers added in 1.1.x, what they
actually make faster, and which problems remain properties of the host.

## Modules

| Module | Responsibility |
| --- | --- |
| `src/adb_proto.rs` | ADB server smart-socket client over `std::net::TcpStream`: framing, `OKAY`/`FAIL`, `host:transport`, `shell:`, `exec:`, persistent shell channel |
| `src/adb.rs` | Chooses the smart socket for cheap operations and falls back to the `adb` binary for everything else |
| `src/gpu.rs` | `GpuBackend` selection, `/dev/dri` / Vulkan ICD / EGL probing, custom-ICD hook |
| `src/avd.rs` | AVD lifecycle, boot detection, emulator launch (`gpu_env` is passed to the child) |
| `src/cmd.rs` | Command implementations, including `batch`, `bench` and `gpu-bench` |
| `src/main.rs` | Argument parsing and dispatch |

## ADB smart socket

The client connects to `127.0.0.1:5037` (or `ADB_SERVER_SOCKET`,
`ANDROID_ADB_SERVER_PORT`), writes a 4-byte ASCII hex length followed by the
service name, and reads a 4-byte `OKAY`/`FAIL` status. A `FAIL` carries its own
length-prefixed message. After `host:transport:<serial>`, a device service such
as `shell:<cmd>` streams raw bytes until EOF.

Operations routed through the socket:

| Operation | Service | Notes |
| --- | --- | --- |
| `get-state` | `host-serial:<serial>:get-state` | one round trip, no transport |
| `devices` | `host:devices` | parsed by the same code as the binary path |
| `getprop` / `pidof` / `pm path` | `shell:<cmd>` | liveness probes only |
| `props` | `shell:<echo R=...>` | one labelled round trip for six properties |
| screenshots | `exec:screencap -p` | raw PNG bytes |
| `batch` | persistent `shell:` | see below |

Everything else — `install`, `push`, `pull`, `logcat`, PTY, sync transfers —
continues to spawn the `adb` binary. `sync:` is recognised and rejected with a
clear error rather than opening the wrong protocol.

Fallback rules are deliberate:

- Connection refused, an unparseable server address, a malformed frame or a
  closed stream fall back to the binary, because a retry can work.
- A `FAIL` from a reachable server is authoritative and is reported, not
  retried. The exception is `exec:`, where older `adbd` versions may not know
  the service; that also falls back.
- A timeout is reported, not retried: retrying a hung guest only doubles the
  wait.

Timeouts are the existing per-command ceilings. Cheap probes get 30 s, captures
120 s, installs 1800 s; `STATICA_ADB_TIMEOUT` still overrides all of them.
Set `STATICA_NO_TCP=1` to force the binary path for comparison or debugging.

## Offline recovery

Post-boot adb can leave a serial in `offline` for a few seconds. `wait_boot`, `status`
and `connect` recover it instead of waiting out the boot timeout:

1. `adb reconnect offline` (non-destructive).
2. If the state is still `offline`, `adb kill-server` then `adb start-server`.
3. Poll `get-state` for up to 12 s for `device`.

The decision is a pure state machine (`recover_offline_with`) with injected state,
command runner and wait, so tests cover these cases without a device:

- `device` is a no-op; no server command runs;
- transient `offline` recovers after `reconnect offline`;
- repeated `offline` runs `reconnect offline` *before* `kill-server`/`start-server`;
- `booting` and unknown states never trigger recovery.

`wait_boot` requires three consecutive `offline` observations, and only makes one
recovery attempt per offline episode.

## Batch sessions

`statica batch FILE` (or stdin) accepts newline-delimited actions:

```
tap 540 1200
swipe 200 1800 200 600 300
key KEYCODE_HOME
sleep 250
shot evidence/home.png
```

When the smart socket is available, `batch` opens one `shell:` connection and
keeps it for the whole run. Input actions between screenshots are sent as one
script; screenshots are taken over separate `exec:` connections while the shell
stays alive. This means one guest shell process and one host process for an
arbitrary sequence, not one process per action.

Without the socket, the same scripts run through one `adb shell` per segment
between screenshots. No per-action process is spawned either way.

`set -e` is used by default, so the first failing action stops the run.
`--continue` records failures and keeps going. Parser errors report the source
line.

## Crash hints

Crash blocks get a hint from `classify_crash()`, surfaced by `logs --crash`,
`bugreport` (`summary.txt` and JSON) and `smoke` (`--json` and `report.md`):

| Class | Trigger | Meaning |
| --- | --- | --- |
| `native_bridge_fault` | `berberis::HandleHostSignal`, `libndk_translation.so`, `Cannot process signal 11` | ARM64 translator fault, not necessarily an app bug |
| `swappy_gl_init` | `swappy::SwappyGL`, `SwappyDisplayManager` | frame-pacing/display/EGL init failure under emulation |
| `known_tcg_quirk` | `bt_stack_manage`, or `droid.bluetooth` + SIGABRT | Bluetooth system-service noise, not an app crash |

The classifier is text-only and makes no claim to have patched `libndk_translation.so`.
`smoke` excludes `known_tcg_quirk` blocks from the pass/fail verdict.

## Display refresh rate

`statica up --fps N` writes `hw.lcd.fps = N` into the AVD `config.ini`. Re-running without
`--fps` preserves an existing value; `--fps` replaces it. This changes the refresh rate
reported to Choreographer/Swappy, not the speed at which TCG can render frames.

`preflight` additionally scans the APK central directory for `libswappy`/`Swappy`/
`libminecraftpe.so`. When the target guest is `translated` (libndk/libhoudini), it warns
that Swappy GL init has been observed to SIGABRT in `berberis` before gameplay and suggests
a real ARM64 device or `--gpu angle_indirect`/`guest` with `--fps 60`.

## GPU boundary

`GpuBackend` is the only place that maps a user request to an emulator flag:

| Backend | Emulator flag | Requirement |
| --- | --- | --- |
| `Host` | `host` | usable `/dev/dri/renderD*` |
| `AngleIndirect` | `angle_indirect` | host EGL/ANGLE support |
| `SwiftShaderIndirect` | `swiftshader_indirect` | none; software renderer |
| `Guest` | `guest` | guest-side renderer |
| `Off` | `off` | none |
| `CustomIcd { path }` | `host` + `VK_ICD_FILENAMES` | an existing Vulkan ICD JSON |

`--gpu auto` selects `Host` only when a render node is readable **and**
writable. Otherwise it selects `SwiftShaderIndirect` and records the reason.
`statica gpu-bench` reports the same decision plus the DRM nodes, Vulkan ICD
manifests, EGL vendor manifests, loader environment and the presence of
`vulkaninfo` / `eglinfo` / `glxinfo`.

`gpu-bench` is an introspection command. It does not create a Vulkan instance,
render a frame, or measure a frame rate.

### Custom ICD hook

`--gpu custom-icd:/path/to/icd.json` passes `-gpu host` and exports
`VK_ICD_FILENAMES=/path/to/icd.json` to the emulator process. If
`EGL_VENDOR_LIBRARY_DIRS` is already set in the environment it is forwarded
unchanged. This is the integration point for a future Rust software
Vulkan/EGL implementation: build the ICD/EGL vendor library, point the flag at
it, and the rest of Statica does not change.

The emulator only honours the variable if its host renderer actually loads
Vulkan ICDs. `gpu-bench` shows the manifest and the flag, not a promise that
the emulator used it; check the emulator log for the chosen driver.

## What Rust speeds up, and what it cannot

Rust removes host-side process and parsing overhead:

- one `adb` process per command becomes one TCP round trip for probes,
  properties, state and screenshots;
- a multi-step input sequence becomes one guest shell;
- property and device parsing happen in-process.

Rust does **not** virtualise a CPU. Without `/dev/kvm` (Linux) or
`Hypervisor.framework` (macOS), QEMU still translates every guest instruction
in software. Nothing in userspace can replace kernel VT-x/AMD-V. Likewise,
SwiftShader is a software rasteriser: a Rust renderer can replace the
rasterisation path, but not make a 4-vCPU TCG guest interactive at 60 fps.

| Symptom | Real fix |
| --- | --- |
| Cold boot takes minutes | `/dev/kvm`, or a physical/cloud device |
| 3D games stutter or crash in Swappy | real GPU + vendor driver, or a physical ARM64 phone |
| ARM64 APK is slow on x86_64 | run on an ARM64 host or device; translation is not native |
| Screenshot/UI dump is slow | guest-side composition and `uiautomator`; the host transport is no longer the bottleneck |
| No Play Store / DRM / Play Integrity | a Play image plus a signed-in account and hardware-backed keystore; not emulated here |

## Measured transport overhead

On 2026-12-29, in this 4-vCPU x86_64 Linux container, `statica bench
--iterations 3` was run against a loopback ADB-server stub and a fake `adb`
script that returns fixed output without touching a device. This isolates
transport overhead; it is **not** a device benchmark.

| Operation | Native TCP | `adb` subprocess |
| --- | --- | --- |
| `devices` | 0.2–0.3 ms | 20.3–20.4 ms |
| `props` (one round trip) | ~0.3 ms | 20.3–20.4 ms |
| `getprop` | 0.2–0.3 ms | 20.3–20.4 ms |
| `screencap` request | 0.2–0.3 ms | 20.3–20.4 ms |

The subprocess column is dominated by process creation on this host. Real
device latency (guest `getprop`, SwiftShader `screencap`) is additional and
measured separately in `README.md`. The numbers above say what the transport
change removes, not what a phone costs.

`statica bench` prints both transports side by side and emits
`transport: "tcp" | "subprocess"` in `--json`. It reports `tcp_available:
false` and the connection error rather than inventing samples when no server
is listening.

## Tests

`cargo test --locked` covers the protocol with a loopback mock server:

- `OKAY` and `FAIL` framing, including the failure message;
- `host:version`, `host:devices`, `host:transport` + `shell` streaming;
- `exec:` failure and `sync:` rejection;
- truncated frames and malformed lengths;
- read timeout classification and closed-port fallback;
- environment parsing for both server variables;
- batch parsing, line-numbered errors, stop-on-error vs `--continue`, and
  script construction.

The mock tests bind `127.0.0.1:0` and take the address directly, so they do not
race on process-wide environment variables. The one fallback test that needs
the real `Adb::output` path points `ADB_SERVER_SOCKET` at a closed port and uses
`/bin/true` as the binary, which proves the subprocess branch is reached.
