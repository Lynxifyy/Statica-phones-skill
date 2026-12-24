#!/usr/bin/env python3
"""Statica Phone control plane + live device gateway.

A stdlib-only HTTP server exposing:
  * the marketing/showcase site (web/site/)
  * a REST API to create, activate, deactivate, and drive emulated phones/tablets
  * a live MJPEG screencap stream per device (real pixels from the guest)
  * click/key/text passthrough so a browser can fully operate a device
  * a live logcat overlay stream per device, with app filtering
  * usage tracking per device (booted minutes, cumulative CPU time, peak RAM)

Run:  python3 server.py [--port 12000] [--bind 127.0.0.1]
Env:  ANDROID_HOME, STATICA_HOME (state dir, default ~/.statica)
      STATICA_WEB_TOKEN (optional bearer token required for mutating calls)
      STATICA_MAX_UPLOAD (max APK upload bytes, default 2 GiB)
"""
from __future__ import annotations

import base64
import hashlib
import hmac
import io
import json
import os
import platform
import re
import shlex
import struct
import subprocess
import tempfile
import threading
import time
import urllib.parse
import xml.etree.ElementTree as ET
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from typing import Optional

try:  # optional: JPEG parts make the multipart stream true MJPEG
    from PIL import Image
except Exception:  # pragma: no cover - exercised on minimal hosts
    Image = None

ROOT = Path(__file__).resolve().parent
SITE = ROOT / "site"
DATA = ROOT / "data"
DEVICES_FILE = DATA / "devices.json"
USAGE_FILE = DATA / "usage.json"
def _find_android_home() -> Path:
    for env in ("ANDROID_HOME", "ANDROID_SDK_ROOT"):
        v = os.environ.get(env)
        if v and Path(v).exists():
            return Path(v)
    for cand in (Path.home() / ".statica/sdk", Path("/workspace/tools/android-sdk")):
        if cand.exists() and (cand / "platform-tools").is_dir():
            return cand
    return Path.home() / ".statica/sdk"


ANDROID_HOME = _find_android_home()
ADB = ANDROID_HOME / "platform-tools" / "adb"
EMULATOR = ANDROID_HOME / "emulator" / "emulator"
AVDMANAGER = ANDROID_HOME / "cmdline-tools" / "latest" / "bin" / "avdmanager"
STATE = Path(os.environ.get("STATICA_STATE", str(Path.home() / ".statica/run")))
ANDROID_AVD_HOME = Path(
    os.environ.get("STATICA_AVD_HOME")
    or os.environ.get("ANDROID_AVD_HOME", str(Path.home() / ".android/avd"))
)

PORT = int(os.environ.get("STATICA_WEB_PORT", "12000"))
# Optional shared secret. When set, mutating requests and the WebSocket PTY
# must present it (`X-Statica-Token` header or `?token=` query).
WEB_TOKEN = os.environ.get("STATICA_WEB_TOKEN", "").strip()
MAX_UPLOAD = int(os.environ.get("STATICA_MAX_UPLOAD", str(2 * 1024 ** 3)))
MAX_BUNDLE_UNCOMPRESSED = int(
    os.environ.get("STATICA_MAX_BUNDLE", str(8 * 1024 ** 3))
)
HOST_ABI = (
    "arm64-v8a"
    if platform.machine().lower() in ("aarch64", "arm64")
    else "x86_64"
)
IMAGE_FLAVOR = "google_apis" if HOST_ABI == "arm64-v8a" else "default"
SYSTEM_IMAGE = f"system-images;android-35;{IMAGE_FLAVOR};{HOST_ABI}"
TCG_ENV = dict(os.environ)


def _kvm_usable() -> bool:
    """True only when /dev/kvm can actually be opened read/write."""
    try:
        os.close(os.open("/dev/kvm", os.O_RDWR))
        return True
    except OSError:
        return False


def _accel() -> str:
    """Acceleration backend the host emulator can use."""
    if platform.system() == "Darwin":
        return "on"  # Hypervisor.framework
    return "on" if _kvm_usable() else "off"


def token_ok(supplied: Optional[str]) -> bool:
    """Validate a request token when STATICA_WEB_TOKEN is configured."""
    if not WEB_TOKEN:
        return True
    return hmac.compare_digest(supplied or "", WEB_TOKEN)


def origin_matches(origin: Optional[str], host: Optional[str]) -> bool:
    """Same-origin check for WebSocket upgrades (blocks cross-site hijacking).

    A missing Origin header is allowed: non-browser ADB-like clients do not
    send one, and the default loopback bind already keeps them local.
    """
    if not origin:
        return True
    return bool(host) and urllib.parse.urlparse(origin).netloc == host

PROFILES = {
    "phone":  {"avd": "statica-phone",   "port": 5554, "profile": "pixel_6",      "memory": 2048, "cores": 2, "desc": "Pixel 6 · 1080x2400"},
    "tablet": {"avd": "statica-tablet",  "port": 5556, "profile": "pixel_tablet", "memory": 3072, "cores": 2, "desc": "Pixel Tablet · 2560x1600"},
}

_lock = threading.Lock()


def log(msg: str) -> None:
    print(f"[statica-web] {msg}", flush=True)


def sh(args, timeout=20, env=None):
    try:
        r = subprocess.run(args, capture_output=True, text=True, timeout=timeout, env=env)
        return r.returncode, (r.stdout or "") + (r.stderr or "")
    except FileNotFoundError:
        return 127, f"not found: {args[0]}"
    except subprocess.TimeoutExpired:
        return 124, "timeout"


# ---------------------------------------------------------------- registry
def load_devices() -> dict:
    if DEVICES_FILE.exists():
        try:
            return json.loads(DEVICES_FILE.read_text())
        except Exception:
            pass
    # seed from built-in profiles
    now = time.time()
    devices = {}
    for did, p in PROFILES.items():
        devices[did] = {
            "id": did, "type": did, "name": did.capitalize(), "avd": p["avd"],
            "port": p["port"], "profile": p["profile"], "memory": p["memory"],
            "cores": p["cores"], "desc": p["desc"], "status": "stopped",
            "created_at": now, "last_active": None,
        }
    save_devices(devices)
    return devices


def save_devices(devices: dict) -> None:
    DATA.mkdir(parents=True, exist_ok=True)
    tmp = DEVICES_FILE.with_suffix(".tmp")
    tmp.write_text(json.dumps(devices, indent=2))
    tmp.replace(DEVICES_FILE)


def device(did: str) -> Optional[dict]:
    return load_devices().get(did)


def serial_of(d: dict) -> str:
    return d.get("serial") or f"emulator-{d['port']}"


def adb(d, *args):
    return sh([str(ADB), "-s", serial_of(d), *map(str, args)], timeout=60)


def is_running(d) -> bool:
    serial = d.get("serial")
    if serial:
        rc, out = sh([str(ADB), "-s", serial, "get-state"], timeout=10)
        return rc == 0 and out.strip() == "device"
    rc, out = sh(["pgrep", "-f", rf"qemu.*-avd {d.get('avd')}\b"], timeout=10)
    return rc == 0


def is_booted(d) -> bool:
    rc, out = adb(d, "shell", "getprop", "sys.boot_completed")
    return rc == 0 and out.strip() == "1"


_status_cache = {}
_status_ttl = 5.0


def device_status(d) -> str:
    if d is None:
        return "stopped"
    now = time.time()
    key = d.get("serial") or d.get("avd") or id(d)
    hit = _status_cache.get(key)
    if hit and now - hit[1] < _status_ttl:
        return hit[0]
    if not is_running(d):
        st = "stopped"
    elif is_booted(d):
        st = "running"
    else:
        st = "booting"
    _status_cache[key] = (st, now)
    return st


# ---------------------------------------------------------------- create / activate
def create_device(did: str, typ: str, memory: Optional[int] = None, cores: Optional[int] = None) -> dict:
    p = PROFILES.get(typ)
    if not p:
        raise ValueError(f"unknown device type {typ!r}")
    existing = load_devices()
    if did in existing:
        raise ValueError(f"device id {did!r} already exists")
    if any(x.get("type") == typ for x in existing.values()):
        raise ValueError(f"device type {typ!r} is already registered")
    avd = p["avd"]
    with _lock:
        rc, out = sh([str(AVDMANAGER), "create", "avd", "-n", avd, "-k",
                      SYSTEM_IMAGE, "-d", p["profile"]],
                     timeout=180, env=TCG_ENV)
    if rc != 0 and "already exists" not in out:
        sh([str(AVDMANAGER), "delete", "avd", "-n", avd], env=TCG_ENV)
        rc, out = sh([str(AVDMANAGER), "create", "avd", "-n", avd, "-k",
                      SYSTEM_IMAGE, "-d", p["profile"]],
                     timeout=180, env=TCG_ENV)
    if rc != 0:
        raise ValueError(f"avdmanager create failed: {out.strip()[:300]}")
    cfg = ANDROID_AVD_HOME / f"{avd}.avd" / "config.ini"
    if cfg.exists():
        fix_gpu_config(cfg, memory or p["memory"])
    dev = {
        "id": did, "type": typ, "name": p["desc"].split("·")[0].strip(), "avd": avd,
        "port": p["port"], "profile": p["profile"], "memory": memory or p["memory"],
        "cores": cores or p["cores"], "desc": p["desc"], "status": "stopped",
        "created_at": time.time(), "last_active": None,
    }
    devices = load_devices()
    devices[did] = dev
    save_devices(devices)
    return dev


def connect_device(did: str, serial: str) -> dict:
    serial = serial.strip()
    if not serial:
        raise ValueError("serial/host:port required")
    if ":" in serial:
        rc, out = sh([str(ADB), "connect", serial], timeout=30)
        if rc != 0 or "connected" not in out.lower():
            raise ValueError(f"adb connect failed: {out.strip()[:300]}")
    rc, out = sh([str(ADB), "-s", serial, "get-state"], timeout=15)
    if rc != 0 or out.strip() != "device":
        raise ValueError(f"no adb device {serial}: {out.strip()[:300]}")
    dev = device(did) or {
        "id": did, "created_at": time.time(), "memory": 0, "cores": 0,
    }
    dev.update({
        "type": "external", "name": serial, "avd": None, "port": None,
        "profile": "external", "desc": f"external adb · {serial}",
        "serial": serial, "status": "running", "last_active": time.time(),
    })
    devices = load_devices(); devices[did] = dev; save_devices(devices)
    return dev


def fix_gpu_config(cfg: Path, memory: int) -> None:
    raw = cfg.read_text()
    for k, v in [("hw.gpu.enabled", "yes"), ("hw.gpu.mode", "swiftshader_indirect"),
                 ("hw.keyboard", "yes"), ("hw.mainKeys", "no"), ("hw.ramSize", str(memory))]:
        if re.search(rf"^{re.escape(k)}\s*=", raw, re.M):
            raw = re.sub(rf"^{re.escape(k)}\s*=.*$", f"{k}={v}", raw, flags=re.M)
        else:
            raw += f"\n{k}={v}"
    cfg.write_text(raw)


def activate(did: str) -> dict:
    dev = device(did)
    if dev is None:
        raise ValueError(f"no device {did}")
    if dev.get("serial"):
        dev["status"] = device_status(dev)
        devices = load_devices(); devices[did] = dev; save_devices(devices)
        return dev
    if is_running(dev):
        dev["status"] = device_status(dev)
        devices = load_devices()
        devices[did] = dev
        save_devices(devices)
        return dev
    STATE.mkdir(parents=True, exist_ok=True)
    out = STATE / f"emulator-{dev['port']}.log"
    accel = _accel()
    cmd = [str(EMULATOR), "-avd", dev["avd"], "-no-window", "-gpu", "swiftshader_indirect",
           "-no-boot-anim", "-no-audio", "-accel", accel, "-port", str(dev["port"]),
           "-no-snapshot-save", "-memory", str(dev["memory"]), "-cores", str(dev["cores"]),
           "-wipe-data" if dev.get("wipe") else "-no-snapshot"]
    dev["wipe"] = False
    env = dict(TCG_ENV)
    if accel == "on":
        env.pop("ANDROID_I_WANT_MY_TCG", None)
    else:
        env["ANDROID_I_WANT_MY_TCG"] = "yes"
    log(f"activating {did}: {' '.join(x for x in cmd if x != '-no-snapshot')}")
    with open(out, "w") as f:
        f.write(" ".join(cmd) + "\n")
        f.flush()
        proc = subprocess.Popen(cmd, stdout=f, stderr=subprocess.STDOUT, env=env,
                                start_new_session=True)
    # Record the pid so the CLI (`statica down`) and this server can stop a
    # web-launched emulator with the same bookkeeping the Rust binary uses.
    try:
        (STATE / f"emulator-{dev['port']}.pid").write_text(f"{proc.pid}\n")
    except OSError as e:
        log(f"could not write pid file for {did}: {e}")
    dev["status"] = "booting"
    dev["last_active"] = time.time()
    devices = load_devices()
    devices[did] = dev
    save_devices(devices)
    mark_session_start(dev)
    return dev


def deactivate(did: str) -> dict:
    dev = device(did)
    if dev is None:
        raise ValueError(f"no device {did}")
    if dev.get("serial"):
        serial = dev["serial"]
        if serial.startswith("emulator-"):
            adb(dev, "emu", "kill")
        elif ":" in serial:
            sh([str(ADB), "disconnect", serial], timeout=15)
        dev["status"] = device_status(dev)
        devices = load_devices(); devices[did] = dev; save_devices(devices)
        return dev
    adb(dev, "emu", "kill")
    mark_session_stop(dev)
    dev["status"] = "stopped"
    devices = load_devices()
    devices[did] = dev
    save_devices(devices)
    return dev


# ---------------------------------------------------------------- usage tracking
def load_usage() -> dict:
    if USAGE_FILE.exists():
        try:
            return json.loads(USAGE_FILE.read_text())
        except Exception:
            pass
    return {}


def save_usage(u: dict) -> None:
    DATA.mkdir(parents=True, exist_ok=True)
    tmp = USAGE_FILE.with_suffix(".tmp")
    tmp.write_text(json.dumps(u, indent=2))
    tmp.replace(USAGE_FILE)


CLK_TCK = os.sysconf("SC_CLK_TCK") if hasattr(os, "sysconf") else 100


def proc_stats(d) -> Optional[dict]:
    """Return {pid, cpu_sec, rss_kb} for the qemu process of this device."""
    rc, pids = sh(["pgrep", "-f", rf"qemu.*-avd {d['avd']}\b"], timeout=10)
    if rc != 0:
        return None
    pid = pids.strip().splitlines()[0]
    try:
        stat = open(f"/proc/{pid}/stat").read()
        status = open(f"/proc/{pid}/status").read()
    except Exception:
        return None
    m = re.search(r"\)\s+\S+\s+\S+\s+\S+\s+\S+\s+\S+\s+\S+\s+\S+\s+\S+\s+\S+\s+\S+\s+\S+\s+\S+\s+\S+\s+(\d+)\s+(\d+)", stat)
    if not m:
        return None
    utime, stime = int(m.group(1)), int(m.group(2))
    hwm = re.search(r"VmHWM:\s+(\d+)\s+kB", status)
    return {"pid": int(pid), "cpu_sec": (utime + stime) / CLK_TCK,
            "rss_kb": int(hwm.group(1)) if hwm else 0}


_sessions = {}  # avd -> {start, log_start}  wall-clock minutes on device


def mark_session_start(d) -> None:
    key = d["avd"]
    if key not in _sessions:
        _sessions[key] = {"start": time.time()}
    _sessions[key]["log_start"] = time.time()


def mark_session_stop(d) -> None:
    key = d["avd"]
    if key not in _sessions:
        return
    u = load_usage()
    rec = u.setdefault(key, {"minutes": 0.0, "cpu_sec": 0.0, "peak_ram_kb": 0})
    rec["minutes"] += (time.time() - _sessions[key]["log_start"]) / 60.0
    save_usage(u)
    del _sessions[key]


def _usage_loop(stop: threading.Event) -> None:
    """Every 5 s: accumulate uptime while a device is running and CPU/RAM deltas."""
    last_cpu: dict[str, float] = {}
    while not stop.is_set():
        try:
            for dev in load_devices().values():
                key = dev.get("avd")
                if not key:
                    continue
                st = proc_stats(dev)
                u = load_usage()
                rec = u.setdefault(key, {"minutes": 0.0, "cpu_sec": 0.0, "peak_ram_kb": 0})
                prev = last_cpu.get(key)
                if st is not None:
                    rec["cpu_sec"] += 0 if prev is None else max(0.0, st["cpu_sec"] - prev)
                    rec["peak_ram_kb"] = max(rec["peak_ram_kb"], st["rss_kb"])
                    last_cpu[key] = st["cpu_sec"]
                save_usage(u)
        except Exception:
            pass
        time.sleep(5)


# ---------------------------------------------------------------- logcat buffer
UI_ATTRS = ("text", "content-desc", "resource-id", "class", "package", "bounds",
            "clickable", "long-clickable", "scrollable", "checkable", "checked",
            "enabled", "selected", "focused", "password")


def parse_ui(xml: str) -> list:
    """Flatten uiautomator XML while keeping depth and interaction flags."""
    try:
        root = ET.fromstring(xml)
    except ET.ParseError:
        return []
    nodes = []

    def walk(parent, depth):
        for child in parent.findall("node"):
            node = {k: child.get(k) for k in UI_ATTRS if child.get(k) is not None}
            node["depth"] = depth
            node["label"] = node.get("text") or node.get("content-desc") or node.get("resource-id") or ""
            nodes.append(node)
            walk(child, depth + 1)

    walk(root, 0)
    return nodes


def read_remote(d, path: str, tries: int = 3) -> str:
    """Read a guest file, retrying the transient permission race after a dump."""
    for _ in range(tries):
        rc, out = sh([str(ADB), "-s", serial_of(d), "exec-out", "cat", path], timeout=30)
        if rc == 0 and "<hierarchy" in out:
            return out
        time.sleep(0.3)
    return ""


def logcat_tail(d, lines=500):
    rc, out = adb(d, "logcat", "-d", "-v", "time")
    if rc != 0:
        return ""
    return "\n".join(out.splitlines()[-lines:])


# ---------------------------------------------------------------- screencap streaming
_SCREEN_LOCK = threading.Lock()
_SCREEN_CACHE = {}
_REC_LOCK = threading.Lock()


def screencap_png(d) -> Optional[bytes]:
    # One capture at a time: parallel screencaps starve a TCG guest and make
    # every caller slower than sharing the newest frame.
    with _SCREEN_LOCK:
        try:
            p = subprocess.run([str(ADB), "-s", serial_of(d), "exec-out", "screencap", "-p"],
                               capture_output=True, timeout=90)
        except (subprocess.TimeoutExpired, OSError):
            return None
    if p.returncode != 0 or len(p.stdout) < 1000:
        return None
    return p.stdout


def screencap_jpeg(d) -> Optional[bytes]:
    """Raw screencap -> JPEG. Raw avoids the guest PNG compressor, which is the
    slowest part of a TCG frame; Pillow is optional and this falls back to PNG."""
    if Image is None:
        return None
    key = serial_of(d)
    now = time.time()
    with _SCREEN_LOCK:
        hit = _SCREEN_CACHE.get(key)
        if hit and now - hit[0] < 1.5:
            return hit[1]
        try:
            p = subprocess.run([str(ADB), "-s", key, "exec-out", "screencap"],
                               capture_output=True, timeout=90)
        except (subprocess.TimeoutExpired, OSError):
            return None
        if p.returncode != 0 or len(p.stdout) < 13:
            return None
        try:
            w, h, fmt = struct.unpack("<III", p.stdout[:12])
            if fmt != 1 or not (0 < w <= 4096 and 0 < h <= 4096) or len(p.stdout) < 12 + w * h * 4:
                return None
            im = Image.frombytes("RGBA", (w, h), p.stdout[12:12 + w * h * 4]).convert("RGB")
            out = io.BytesIO()
            im.save(out, format="JPEG", quality=int(os.environ.get("STATICA_MJPEG_QUALITY", "70")))
            jpeg = out.getvalue()
            _SCREEN_CACHE[key] = (now, jpeg)
            return jpeg
        except Exception:
            return None


WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def ws_accept(key: str) -> str:
    return base64.b64encode(hashlib.sha1((key + WS_GUID).encode()).digest()).decode()


def ws_frame(payload: bytes, opcode: int = 2) -> bytes:
    n = len(payload)
    head = bytes([0x80 | opcode])
    if n < 126:
        return head + bytes([n]) + payload
    if n < 65536:
        return head + bytes([126]) + struct.pack("!H", n) + payload
    return head + bytes([127]) + struct.pack("!Q", n) + payload


def ws_read(rfile):
    h = rfile.read(2)
    if len(h) < 2:
        return None, b""
    opcode = h[0] & 0x0F
    masked = h[1] & 0x80
    n = h[1] & 0x7F
    if n == 126:
        n = struct.unpack("!H", rfile.read(2))[0]
    elif n == 127:
        n = struct.unpack("!Q", rfile.read(8))[0]
    mask = rfile.read(4) if masked else b""
    payload = rfile.read(n) if n else b""
    if masked and len(mask) == 4:
        payload = bytes(b ^ mask[i % 4] for i, b in enumerate(payload))
    return opcode, payload


def tap_input(d, x: int, y: int) -> None:
    adb(d, "shell", "input", "tap", str(int(x)), str(int(y)))


def record_sizes(d) -> list:
    w, h = physical_size(d)
    out = []
    for short in (720, 480):
        if w <= h:
            rw, rh = short, round(h * short / max(1, w))
        else:
            rw, rh = round(w * short / max(1, h)), short
        rw -= rw % 2
        rh -= rh % 2
        if rw >= 2 and rh >= 2:
            out.append(f"{rw}x{rh}")
    return out


def record_clip(d, seconds: int) -> Optional[bytes]:
    """screenrecord -> pull bytes -> cache under data/<id>-rec.mp4 for download."""
    seconds = max(1, int(seconds))
    serial = serial_of(d)
    remote = "/sdcard/statica-rec.mp4"
    with _REC_LOCK:
        for size in record_sizes(d):
            for _attempt in range(2):
                sh([str(ADB), "-s", serial, "shell", "rm", "-f", remote])
                rc, _ = sh([str(ADB), "-s", serial, "shell", "screenrecord",
                            "--size", size, "--time-limit", str(seconds),
                            "--bit-rate", "4000000", remote],
                           timeout=seconds + 40)
                if rc != 0:
                    continue
                try:
                    r = subprocess.run([str(ADB), "-s", serial, "exec-out", "cat", remote],
                                       capture_output=True, timeout=seconds + 40)
                except (subprocess.TimeoutExpired, OSError):
                    continue
                if r.returncode == 0 and r.stdout:
                    (DATA / f"{d.get('id')}-rec.mp4").write_bytes(r.stdout)
                    sh([str(ADB), "-s", serial, "shell", "rm", "-f", remote])
                    return r.stdout
                time.sleep(0.5)
        sh([str(ADB), "-s", serial, "shell", "rm", "-f", remote])
        return None


def physical_size(d):
    rc, out = adb(d, "shell", "wm", "size")
    if rc == 0:
        m = re.search(r"Physical size:\s*(\d+)x(\d+)", out)
        if m:
            return int(m.group(1)), int(m.group(2))
    return 1080, 2400


def physical_density(d):
    rc, out = adb(d, "shell", "wm", "density")
    if rc == 0:
        m = re.search(r"Physical density:\s*(\d+)", out)
        if m:
            return int(m.group(1))
    return 420


def type_text(d, text: str) -> None:
    if not text.isascii():
        rc, out = adb(d, "shell", "pm", "path", "com.android.adbkeyboard")
        if rc == 0 and "package:" in out:
            rc, prev = adb(d, "shell", "settings", "get", "secure", "default_input_method")
            prev = prev.strip()
            adb(d, "shell", "ime", "enable", "com.android.adbkeyboard/.AdbIME")
            adb(d, "shell", "ime", "set", "com.android.adbkeyboard/.AdbIME")
            adb(d, "shell", f"am broadcast -a ADB_INPUT_TEXT --es msg {shlex.quote(text)}")
            if prev and prev != "null":
                adb(d, "shell", f"settings put secure default_input_method {shlex.quote(prev)}")
            return
        raise ValueError("non-ASCII text needs ADBKeyboard (com.android.adbkeyboard); stock input text crashes on it")
    adb(d, "shell", f"input text {shlex.quote(text.replace(' ', '%s'))}")


def perf_preset(d, res: Optional[str], fps: Optional[str]) -> bool:
    """wm size/density + refresh-rate caps — mirrors `statica game res/fps`."""
    serial = serial_of(d)
    cmds = []
    if res == "low":
        w, h = physical_size(d)
        dens = physical_density(d)
        # 720 px on the short side, preserving the device's aspect ratio.
        short = max(1, min(w, h))
        lw = max(320, round(w * 720 / short))
        lh = max(320, round(h * 720 / short))
        cmds += [["shell", "wm", "size", f"{lw}x{lh}"],
                 ["shell", "wm", "density", str(max(120, round(dens * 720 / short)))]]
    elif res == "high":
        cmds += [["shell", "wm", "size", "reset"], ["shell", "wm", "density", "reset"]]
    if fps and fps != "none":
        if not re.fullmatch(r"\d{1,3}", fps):
            return False
        for k in ("min_refresh_rate", "max_refresh_rate", "peak_refresh_rate"):
            cmds.append(["shell", "settings", "put", "system", k, fps])
        cmds.append(["shell", "settings", "put", "global", "game_driver_fps_cap", fps])
    elif fps == "none":
        for k in ("min_refresh_rate", "max_refresh_rate", "peak_refresh_rate"):
            cmds.append(["shell", "settings", "delete", "system", k])
        cmds.append(["shell", "settings", "delete", "global", "game_driver_fps_cap"])
    ok = True
    for c in cmds:
        rc, _ = sh([str(ADB), "-s", serial] + c, timeout=20)
        ok = ok and rc == 0
    return ok


# ---------------------------------------------------------------- HTTP plumbing
MIME = {
    ".html": "text/html; charset=utf-8", ".css": "text/css; charset=utf-8",
    ".js": "application/javascript; charset=utf-8", ".png": "image/png",
    ".jpg": "image/jpeg", ".svg": "image/svg+xml", ".ico": "image/x-icon",
    ".mp4": "video/mp4", ".webm": "video/webm", ".ogg": "audio/ogg",
    ".woff2": "font/woff2", ".json": "application/json",
}


def _safe_path(root: Path, relative: str) -> Optional[Path]:
    """Resolve a request path and reject anything outside the allowed root."""
    try:
        base = root.resolve()
        target = (base / relative.lstrip("/")).resolve()
        return target if target.is_relative_to(base) else None
    except (OSError, RuntimeError):
        return None


class Handler(BaseHTTPRequestHandler):
    server_version = "StaticaWeb/1.0"

    def log_message(self, fmt, *args):
        pass

    def _send(self, code, body, ctype="text/plain; charset=utf-8", headers=None):
        if isinstance(body, str):
            body = body.encode()
        self.send_response(code)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        for k, v in (headers or {}).items():
            self.send_header(k, v)
        self.end_headers()
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass

    def _json(self, obj, code=200):
        self._send(code, json.dumps(obj, default=str), "application/json; charset=utf-8")

    def _authorized(self, q) -> bool:
        """Enforce STATICA_WEB_TOKEN when one is configured."""
        supplied = self.headers.get("X-Statica-Token") or (q.get("token") or [""])[0]
        return token_ok(supplied)

    def _origin_ok(self) -> bool:
        """Reject cross-site WebSocket hijacking: Origin must match Host."""
        return origin_matches(self.headers.get("Origin"), self.headers.get("Host"))

    def _serve_file(self, path: Optional[Path], root: Optional[Path] = None):
        if path is None:
            self._send(404, "not found")
            return
        if path.is_dir():
            path = path / "index.html"
        if root is not None:
            try:
                root = root.resolve()
                path = path.resolve()
                if not path.is_relative_to(root):
                    self._send(404, "not found")
                    return
            except (OSError, RuntimeError):
                self._send(404, "not found")
                return
        if not path.is_file():
            self._send(404, "not found")
            return
        ct = MIME.get(path.suffix.lower(), "application/octet-stream")
        body = path.read_bytes()
        self._send(200, body, ct)

    def do_GET(self):
        u = urllib.parse.urlparse(self.path)
        q = urllib.parse.parse_qs(u.query)
        path = u.path.rstrip("/") or "/"
        if path.startswith("/api") and not self._authorized(q):
            self._json({"error": "unauthorized"}, 401)
            return

        # ---- static site + recorded clips
        if path != "/api" and not path.startswith("/api/"):
            if path == "/":
                self._serve_file(_safe_path(SITE, "index.html"), SITE)
            elif path.startswith("/rec/"):
                self._serve_file(_safe_path(DATA, path[len("/rec/"):]), DATA)
            else:
                self._serve_file(_safe_path(SITE, path.lstrip("/")), SITE)
            return

        parts = path.split("/")                    # /api/...
        if parts[1] == "api":
            if len(parts) == 2 and parts[1:2] == ["api"]:
                self._json({"ok": True, "service": "statica"})
                return
            if len(parts) == 3 and parts[2] == "devices":
                devs = []
                for d in load_devices().values():
                    d = dict(d)
                    d["status"] = device_status(d)
                    devs.append(d)
                self._json({"devices": devs})
                return
            if len(parts) == 3 and parts[2] == "usage":
                self._json({**load_usage(), "_meta": {"clk_tck": CLK_TCK}})
                return
            if len(parts) >= 4 and parts[2] == "devices":
                did = parts[3]
                if len(parts) == 4:                 # /api/devices/<id>
                    d = device(did)
                    if d:
                        d = dict(d); d["status"] = device_status(d)
                    self._json(d or {"error": "no such device"}, 200 if d else 404)
                    return
                what = parts[4]
                if what == "status":
                    d = device(did)
                    if not d:
                        self._json({"error": "no such device"}, 404); return
                    self._json({"id": did, "status": device_status(d)})
                    return
                elif what == "shot":
                    d = device(did)
                    if not d:
                        self._send(404, "no such device"); return
                    # JPEG from the raw framebuffer is far cheaper than the
                    # guest's PNG compressor on a TCG host.
                    img = screencap_jpeg(d)
                    ctype = "image/jpeg"
                    if img is None:
                        img = screencap_png(d)
                        ctype = "image/png"
                    if img is None:
                        self._send(503, "no frame yet")
                    else:
                        self._send(200, img, ctype, {"Cache-Control": "no-store"})
                    return
            if len(parts) >= 5 and parts[2] == "devices":
                did, what = parts[3], parts[4]
                d = device(did)
                if not d:
                    self._json({"error": "no such device"}, 404); return
                if what in ("shot", "stream.mjpg", "ui", "logcat.lines", "pty") and not is_running(d):
                    self._json({"error": "device stopped"}, 503); return
                if what == "stream.mjpg":
                    self._mjpg(d)
                elif what == "pty":
                    self._pty(d, q)
                elif what == "ui":
                    xml = ""
                    for attempt in range(2):
                        rc, _ = sh([str(ADB), "-s", serial_of(d), "shell", "uiautomator",
                                    "dump", "/data/local/tmp/statica-ui.xml"], timeout=60)
                        xml = read_remote(d, "/data/local/tmp/statica-ui.xml") if rc == 0 else ""
                        if "<hierarchy" in xml:
                            break
                        if attempt == 0:
                            time.sleep(1)
                    if "<hierarchy" not in xml:
                        self._json({"error": "uiautomator dump failed"}, 503)
                    else:
                        nodes = parse_ui(xml)
                        self._json({"xml": xml, "nodes": nodes, "count": len(nodes)})
                elif what == "logcat.lines":
                    try:
                        lines = int(q.get("lines", ["200"])[0])
                    except ValueError:
                        self._json({"error": "lines must be an integer"}, 400)
                        return
                    self._json({"lines": logcat_tail(d, max(1, min(lines, 5000)))})
                else:
                    self._json({"error": "unknown api"}, 404)
                return
        self._send(404, "not found")

    def _body_json(self, body: bytes):
        try:
            obj = json.loads(body or b"{}")
        except (json.JSONDecodeError, UnicodeDecodeError) as e:
            self._json({"error": f"invalid json: {e}"}, 400)
            return None
        if not isinstance(obj, dict):
            self._json({"error": "json body must be an object"}, 400)
            return None
        return obj

    def do_POST(self):
        u = urllib.parse.urlparse(self.path)
        q = urllib.parse.parse_qs(u.query)
        if not self._authorized(q):
            self._json({"error": "unauthorized"}, 401)
            return
        parts = u.path.rstrip("/").split("/")       # /api/...
        if len(parts) < 5 or parts[1] != "api" or parts[2] != "devices":
            self._send(404, "not found"); return
        did, what = parts[3], parts[4]
        d = device(did)
        if not d and what not in ("connect", "create"):
            self._json({"error": "no such device"}, 404); return
        try:
            ln = int(self.headers.get("Content-Length") or 0)
        except ValueError:
            self._json({"error": "invalid content length"}, 400)
            return
        if ln > MAX_UPLOAD:
            self._json({"error": f"upload too large (max {MAX_UPLOAD} bytes)"}, 413)
            return
        body = self.rfile.read(ln) if ln else b""
        if d is not None and what not in ("activate", "deactivate", "wipe", "create", "connect") and not is_running(d):
            self._json({"error": "device stopped"}, 503)
            return
        if what == "logcat.clear":
            adb(d, "logcat", "-c")
            self._json({"ok": True})
        elif what == "activate":
            self._json(activate(did))
        elif what == "deactivate":
            self._json(deactivate(did))
        elif what == "wipe":
            if d.get("serial"):
                self._json({"error": "external devices cannot be wiped"}, 400)
                return
            d["wipe"] = True
            devices = load_devices(); devices[did] = d; save_devices(devices)
            self._json({"ok": True, "note": "will wipe data on next activation"})
        elif what == "create":
            data = self._body_json(body) if body.strip() else {}
            if data is None:
                return
            try:
                typ = str(data.get("type") or q.get("type", ["phone"])[0])
                memory = int(data.get("memory") or q.get("memory", ["0"])[0]) or None
                cores = int(data.get("cores") or q.get("cores", ["0"])[0]) or None
                dev = create_device(did, typ, memory, cores)
                self._json(dev)
            except (TypeError, ValueError) as e:
                self._json({"error": str(e)}, 400)
        elif what == "connect":
            data = self._body_json(body)
            if data is None:
                return
            try:
                self._json(connect_device(did, str(data.get("serial") or q.get("serial", [""])[0])))
            except ValueError as e:
                self._json({"error": str(e)}, 400)
        elif what == "tap":
            try:
                data = self._body_json(body)
                if data is None:
                    return
                # normalized 0..1 coordinates
                scr = screen_size(d)
                x, y = data["x"] / 100.0 * scr[0], data["y"] / 100.0 * scr[1]
                tap_input(d, x, y)
                self._json({"ok": True})
            except Exception as e:
                self._json({"error": str(e)}, 400)
        elif what == "key":
            data = self._body_json(body)
            if data is None:
                return
            try:
                key = int(data.get("key", 4))
            except (TypeError, ValueError):
                self._json({"error": "key must be an integer keycode"}, 400)
                return
            adb(d, "shell", "input", "keyevent", str(key))
            self._json({"ok": True})
        elif what == "swipe":
            data = self._body_json(body)
            if data is None:
                return
            try:
                vals = [float(data.get(k, 50)) for k in ("x1", "y1", "x2", "y2")]
                scr = screen_size(d)
                x1, y1, x2, y2 = (vals[0] / 100.0 * scr[0], vals[1] / 100.0 * scr[1],
                                  vals[2] / 100.0 * scr[0], vals[3] / 100.0 * scr[1])
            except (TypeError, ValueError):
                self._json({"error": "swipe coordinates must be numbers"}, 400)
                return
            adb(d, "shell", "input", "swipe", str(int(x1)), str(int(y1)), str(int(x2)), str(int(y2)))
            self._json({"ok": True})
        elif what == "text":
            data = self._body_json(body)
            if data is None:
                return
            try:
                type_text(d, str(data.get("text") or ""))
            except ValueError as e:
                self._json({"error": str(e)}, 400)
                return
            self._json({"ok": True})
        elif what == "launch":
            data = self._body_json(body)
            if data is None:
                return
            pkg = str(data.get("package") or "").strip()
            if not pkg:
                self._json({"error": "package required"}, 400)
                return
            rc, out = sh([str(ADB), "-s", serial_of(d), "shell", "monkey", "-p", pkg,
                          "-c", "android.intent.category.LAUNCHER", "1"], timeout=60)
            self._json({"ok": rc == 0, "out": out.splitlines()[-1] if out else ""})
        elif what == "install":
            pkg = self._install_apk(d, body, self.headers.get("X-Filename", "app.apk"))
            self._json({"ok": bool(pkg), "package": pkg} if pkg else {"error": "install failed"}, 200 if pkg else 400)
        elif what == "record":
            data = self._body_json(body)
            if data is None:
                return
            try:
                secs = max(2, min(int(data.get("seconds", 8)), 60))
            except (TypeError, ValueError):
                self._json({"error": "seconds must be an integer"}, 400)
                return
            if record_clip(d, secs) is None:
                self._json({"error": "record failed"}, 400)
            else:
                self._json({"ok": True, "seconds": secs, "url": f"/rec/{did}-rec.mp4"})
        elif what == "perf":
            data = self._body_json(body)
            if data is None:
                return
            ok = perf_preset(d, data.get("res"), str(data.get("fps") or "") or None)
            self._json({"ok": ok}, 200 if ok else 500)
        elif what == "shell":
            data = self._body_json(body)
            if data is None:
                return
            cmd = str(data.get("cmd") or "")
            if not cmd.strip():
                self._json({"error": "empty command"}, 400); return
            rc, out = sh([str(ADB), "-s", serial_of(d), "shell", cmd], timeout=120)
            self._json({"ok": rc == 0, "exit": rc, "out": out})
        else:
            self._json({"error": "unknown api"}, 404)

    def _install_apk(self, d, body: bytes, filename: str) -> Optional[str]:
        name = os.path.basename(urllib.parse.unquote(filename or "app.apk")) or "app.apk"
        if not body:
            log("empty APK upload")
            return None
        if len(body) > MAX_UPLOAD:
            log(f"upload {name} is {len(body)} bytes; over the {MAX_UPLOAD} byte limit")
            return None
        apk = DATA / f"upload-{time.time_ns()}-{name}"
        apk.write_bytes(body)
        suffix = Path(name).suffix.lower()
        tmpdir: Optional[tempfile.TemporaryDirectory] = None
        try:
            before = third_party_packages(d)
            if suffix in (".apks", ".xapk"):
                tmpdir = tempfile.TemporaryDirectory(prefix="statica-bundle-")
                files = []
                obbs = []
                total = 0
                with zipfile.ZipFile(apk) as z:
                    for info in z.infolist():
                        if info.is_dir():
                            continue
                        low = info.filename.lower()
                        if not (low.endswith(".apk") or low.endswith(".obb")):
                            continue
                        # Bound the decompressed size before extracting so a
                        # zip bomb cannot exhaust memory or disk.
                        total += info.file_size
                        if total > MAX_BUNDLE_UNCOMPRESSED:
                            log(f"bundle {name} decompresses past {MAX_BUNDLE_UNCOMPRESSED} bytes")
                            return None
                        # Flatten members: archives are untrusted and must not
                        # be allowed to choose an extraction path. APKs get a
                        # numeric prefix; obb files keep their exact basename
                        # because games look them up by name.
                        if low.endswith(".apk"):
                            dest = Path(tmpdir.name) / f"{len(files):03d}-{Path(info.filename).name}"
                            dest.write_bytes(z.read(info))
                            files.append(dest)
                        else:
                            obb_dir = Path(tmpdir.name) / "obb"
                            obb_dir.mkdir(exist_ok=True)
                            dest = obb_dir / Path(info.filename).name
                            dest.write_bytes(z.read(info))
                            obbs.append(dest)
                if not files:
                    log(f"bundle {name} contains no APKs")
                    return None
                # Split APKs share one package id, but prefer the base APK so
                # the reported package is never a config split.
                base = next((f for f in files if "base" in f.name.lower()), files[0])
                pkg = apk_package(base)
                cmd = [str(ADB), "-s", serial_of(d), "install-multiple", "-r", "-g", "-t"] + [str(f) for f in files]
                rc, out = sh(cmd, timeout=1800)
            else:
                pkg = apk_package(apk)
                # A ~480 MB APK under TCG can take several minutes.
                rc, out = sh([str(ADB), "-s", serial_of(d), "install", "-r", "-g", "-t", str(apk)], timeout=1800)
            if rc != 0 or "Success" not in out:
                log(f"install failed for {name}: {out.strip()[:400]}")
                return None
            if not pkg:
                # A split bundle installed fine but we could not read its id;
                # compare the third-party package set instead of guessing.
                after = third_party_packages(d)
                new = sorted(after - before)
                if len(new) == 1:
                    pkg = new[0]
                else:
                    log(f"could not determine installed package (new: {new})")
            if pkg and suffix in (".apks", ".xapk") and obbs:
                remote_dir = f"/sdcard/Android/obb/{pkg}"
                sh([str(ADB), "-s", serial_of(d), "shell", "mkdir", "-p", remote_dir], timeout=60)
                for obb in obbs:
                    rc2, out2 = sh(
                        [str(ADB), "-s", serial_of(d), "push", str(obb), f"{remote_dir}/{Path(obb).name}"],
                        timeout=1800,
                    )
                    if rc2 != 0:
                        log(f"obb push failed for {Path(obb).name}: {out2.strip()[:200]}")
            return pkg
        except (zipfile.BadZipFile, OSError) as e:
            log(f"install failed for {name}: {e}")
            return None
        finally:
            apk.unlink(missing_ok=True)
            if tmpdir is not None:
                tmpdir.cleanup()


    def _mjpg(self, d):
        if not is_running(d):
            self._send(503, "device not running")
            return
        log(f"mjpg start for {d.get('id')}")
        _SCREEN_CACHE.pop(serial_of(d), None)
        # HTTP/1.1 + explicit part lengths let Chrome keep reading frames;
        # without them it can latch onto the first (often black) frame.
        self.protocol_version = "HTTP/1.1"
        self.close_connection = False
        self.send_response(200)
        self.send_header("Content-Type", "multipart/x-mixed-replace; boundary=stframe")
        self.send_header("Cache-Control", "no-store")
        self.send_header("Connection", "keep-alive")
        self.end_headers()
        try:
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError, OSError):
            return
        while is_running(d):
            # JPEG needs Pillow; without it send PNG parts. Chrome renders
            # both, so the console keeps a live stream on a bare host.
            frame = screencap_jpeg(d)
            ctype = b"image/jpeg"
            if not frame:
                frame = screencap_png(d)
                ctype = b"image/png"
            if not frame:
                time.sleep(1)
                continue
            try:
                part = (b"--stframe\r\nContent-Type: " + ctype +
                        b"\r\nContent-Length: " + str(len(frame)).encode() +
                        b"\r\n\r\n" + frame + b"\r\n")
                self.wfile.write(part)
                self.wfile.flush()
            except (BrokenPipeError, ConnectionResetError, OSError):
                break
            # Yield between frames so /shot and /ui are not starved by a
            # tight TCG capture loop.
            time.sleep(0.75)
        try:
            self.wfile.write(b"--stframe--\r\n")
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError, OSError):
            pass
        self.close_connection = True

    def _pty(self, d, q):
        """Bridge a real adb PTY to one browser WebSocket.

        The shell process stays alive for the whole connection, so cwd, env,
        jobs and full-screen curses programs behave like a local terminal.
        """
        if self.headers.get("Upgrade", "").lower() != "websocket":
            self._send(426, "websocket upgrade required", "text/plain")
            return
        if not self._origin_ok():
            self._send(403, "cross-origin websocket blocked", "text/plain")
            return
        if not self._authorized(q):
            self._send(401, "unauthorized", "text/plain")
            return
        key = self.headers.get("Sec-WebSocket-Key", "")
        if not key:
            self._send(400, "missing Sec-WebSocket-Key", "text/plain")
            return
        self.close_connection = True
        self.send_response(101, "Switching Protocols")
        self.send_header("Upgrade", "websocket")
        self.send_header("Connection", "Upgrade")
        self.send_header("Sec-WebSocket-Accept", ws_accept(key))
        self.end_headers()
        try:
            self.wfile.flush()
        except (BrokenPipeError, ConnectionResetError, OSError):
            return
        try:
            cols = max(20, min(400, int(q.get("cols", ["100"])[0])))
            rows = max(10, min(200, int(q.get("rows", ["30"])[0])))
        except ValueError:
            cols, rows = 100, 30
        env = dict(os.environ)
        env.update({"TERM": "xterm-256color", "COLUMNS": str(cols), "LINES": str(rows)})
        try:
            proc = subprocess.Popen(
                [str(ADB), "-s", serial_of(d), "shell", "-t", "-t"],
                stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                bufsize=0, env=env,
            )
        except Exception as exc:
            try:
                self.wfile.write(ws_frame(f"cannot start adb shell: {exc}\r\n".encode(), 1))
                self.wfile.write(ws_frame(b"", 8))
            except OSError:
                pass
            return
        lock = threading.Lock()
        def send(payload: bytes, opcode: int = 2) -> bool:
            with lock:
                try:
                    self.wfile.write(ws_frame(payload, opcode))
                    self.wfile.flush()
                    return True
                except (BrokenPipeError, ConnectionResetError, OSError):
                    return False
        def pump():
            try:
                while True:
                    chunk = proc.stdout.read(4096)
                    if not chunk:
                        break
                    if not send(chunk, 2):
                        break
            finally:
                send(b"", 8)
        threading.Thread(target=pump, daemon=True).start()
        try:
            proc.stdin.write(f"stty cols {cols} rows {rows} 2>/dev/null\n".encode())
            proc.stdin.flush()
        except OSError:
            pass
        try:
            while True:
                opcode, payload = ws_read(self.rfile)
                if opcode is None or opcode == 8:
                    break
                if opcode == 9:
                    send(payload, 10)
                    continue
                if opcode in (1, 2):
                    try:
                        proc.stdin.write(payload)
                        proc.stdin.flush()
                    except OSError:
                        break
        finally:
            try:
                proc.terminate()
                proc.wait(timeout=2)
            except Exception:
                try:
                    proc.kill()
                except Exception:
                    pass



def aapt2() -> Optional[Path]:
    bt = ANDROID_HOME / "build-tools"
    if not bt.is_dir():
        return None
    cands = [(p / "aapt2") for p in bt.iterdir() if (p / "aapt2").is_file()]
    if not cands:
        return None
    return max(cands, key=lambda p: tuple(int(x) for x in re.findall(r"\d+", p.parent.name)))


def apk_package(apk: Path) -> Optional[str]:
    a = aapt2()
    if not a:
        return None
    rc, out = sh([str(a), "dump", "badging", str(apk)], timeout=60)
    if rc != 0:
        return None
    m = re.search(r"package: name='([^']+)'", out)
    return m.group(1) if m else None


def third_party_packages(d) -> set[str]:
    rc, out = sh([str(ADB), "-s", serial_of(d), "shell", "pm", "list", "packages", "-3"], timeout=60)
    if rc != 0:
        return set()
    return {
        ln.split("package:")[-1].strip()
        for ln in out.splitlines()
        if ln.startswith("package:")
    }


def screen_size(d):
    rc, out = adb(d, "shell", "wm", "size")
    if rc == 0:
        m = (re.search(r"Override size:\s*(\d+)x(\d+)", out)
             or re.search(r"Physical size:\s*(\d+)x(\d+)", out)
             or re.search(r"(\d+)x(\d+)", out))
        if m:
            return int(m.group(1)), int(m.group(2))
    return 1080, 2400


def main():
    import argparse
    ap = argparse.ArgumentParser()
    ap.add_argument("--port", type=int, default=PORT)
    ap.add_argument("--bind", default="127.0.0.1")
    args = ap.parse_args()
    DATA.mkdir(parents=True, exist_ok=True)
    load_devices()
    stop = threading.Event()
    threading.Thread(target=_usage_loop, args=(stop,), daemon=True).start()
    httpd = ThreadingHTTPServer((args.bind, args.port), Handler)
    log(f"listening on http://{args.bind}:{args.port}")
    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        stop.set()


if __name__ == "__main__":
    main()