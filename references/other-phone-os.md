# Non-Android phone OSes in QEMU

## Reality check

The Android SDK emulator only boots Android system images. "Any phone OS" is therefore a two-part
capability:

1. **Android** — any API level, image flavour, and ABI the SDK publishes. This is the supported,
   scripted path (`scripts/phone.sh`).
2. **Other OSes** — boot a raw disk/ISO image with `qemu-system-*` under TCG. This works for
   generic x86_64 builds, but phone-specific ports (Ubuntu Touch, Halium, KaiOS) are tied to a
   device's kernel and device tree and are usually not bootable on generic virtual hardware.

iOS is out of scope: it requires macOS and Xcode, and virtualising it on Linux is neither
technically supported nor lawful.

Always tell the user which of the two paths was used. Do not describe a QEMU console boot as
"tested on a phone" unless the UI actually came up and was exercised.

## Option A: Android-x86 / Bliss OS ISO (fastest non-SDK Android)

Android-x86 publishes bootable x86_64 ISOs (Android 9 and later) that run on standard PC hardware,
which makes them a reasonable QEMU target when the SDK image cannot be used (for example, to test
a full desktop-style Android UI).

```bash
# Download from https://www.android-x86.org/download (or Bliss OS releases)
qemu-system-x86_64 \
  -m 3072 -smp 2 \
  -cdrom android-x86_64-9.0-r2.iso -boot d \
  -vga std -display none -vnc :1 \
  -netdev user,id=n0,hostfwd=tcp::5555-:5555 -device e1000,netdev=n0
```

Add `-accel kvm -cpu host` only when `/dev/kvm` exists; otherwise QEMU falls back to TCG
automatically. Without KVM, boot then takes tens of minutes. Attach to the display
with a VNC client, or capture evidence:

```bash
vncsnapshot -quiet localhost:1 shot.png        # apt install vncsnapshot
```

`adb` is available inside Android-x86. If the image exposes adbd over TCP, forward the port and use
`adb connect localhost:5555`; otherwise use the VM console and enable `adb tcpip 5555` there first.
Caveats: old security patches, no Play services in the AOSP builds, and no emulator extended
controls (sensors, battery, GPS).

## Option B: postmarketOS (Linux phone UI)

postmarketOS ships a generic `qemu-amd64` device and several phone shells (Phosh, Plasma Mobile,
Sway, Weston). It is built locally with `pmbootstrap`; there are no official prebuilt qemu images.

```bash
uv tool install pmbootstrap            # or: pipx install pmbootstrap
pmbootstrap init                       # vendor: qemu, device: qemu-amd64, UI: phosh
pmbootstrap install --disk pmos.img --filesystem ext4
```

Build time is typically 30–90 minutes and needs several GB of disk. Then boot it:

```bash
qemu-system-x86_64 \
  -m 2048 -smp 2 \
  -drive file=pmos.img,format=raw \
  -vga virtio -display none -vnc :1 \
  -device virtio-net-pci,netdev=n0 -netdev user,id=n0,hostfwd=tcp::2222-:22
```

- UI: connect a VNC client to `localhost:1`; screenshot with `vncsnapshot`.
- Shell: `ssh -p 2222 user@localhost` (password chosen during `pmbootstrap init`).
- Logs: add `-serial file:pmos-serial.log` or use `-nographic` for console-only images.

This is genuine Linux, so system-level tests (package installs, systemd services, Wayland clients)
are meaningful. It is not Android and cannot run APKs.

## Option C: Ubuntu Touch

Ubuntu Touch images are built per device (Halium ports with a device-specific kernel and device
tree). There is no generic x86_64 image, and the `system-image` server only serves supported
devices. Booting a port on QEMU requires the port's kernel plus a matching virtual device model,
which is a multi-day engineering task rather than a test step. Treat it as unsupported and say so.

## Option D: Tizen, KaiOS, Firefox OS

- **Tizen** publishes x86 emulator images through Tizen Studio, but downloads require a Samsung
  account and the emulator is its own QEMU wrapper, not a plain image.
- **KaiOS** has no public emulator image; builds target specific devices.
- **Firefox OS** is discontinued; the old simulator was a Firefox add-on.

None of these is a reliable "boot it now" path. Prefer Android for app testing and postmarketOS
when a Linux phone stack is required.

## Evidence capture for any QEMU guest

| Need | Method |
| --- | --- |
| Screen | `-display none -vnc :N`, then `vncsnapshot localhost:N out.png` |
| Video | `ffmpeg -f x11grab` against an Xvfb-backed VNC client, or `-display gtk` under Xvfb |
| Serial/console | `-serial file:serial.log`, or `-nographic` |
| Network | `-netdev user,hostfwd=tcp::PORT-:PORT` and connect from the host |
| Disk state | Keep the `.img`; snapshot with `qemu-img snapshot -c <name> disk.img` |

## Cost table

| Target | RAM | vCPU | Disk | First boot |
| --- | --- | --- | --- | --- |
| Android ATD (SDK) | 2 GB | 2 | ~3 GB | 5–20 min (TCG) |
| Android default/google_apis | 3 GB | 2 | ~4 GB | 10–30 min (TCG) |
| Android-x86 ISO | 3 GB | 2 | ~4 GB | 10–30 min (TCG) |
| postmarketOS + Phosh | 2 GB | 2 | ~6 GB (build) | 2–5 min after build |

Run one guest at a time on a 4-vCPU host. Stop it before starting another.
