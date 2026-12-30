use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::adb::Adb;
use crate::util;

pub const DEFAULT_API: u32 = 35;
pub const DEFAULT_IMAGE: &str = "default";
pub const DEFAULT_ABI: &str = "x86_64";
pub const DEFAULT_PORT: u16 = 5554;
pub const DEFAULT_DEVICE: &str = "pixel_6";
pub const SNAPSHOT_NAME: &str = "statica";

/// System-image tags worth offering in help text. `default` is AOSP; the
/// google_apis variants add Play Services (OAuth, Xbox Live, PlayFab);
/// `google_apis_playstore` also ships the Play Store.
pub const IMAGE_PRESETS: &[&str] = &[
    "default",
    "aosp_atd",
    "google_atd",
    "google_apis",
    "google_apis_playstore",
];

/// GPU backends the emulator accepts. `swiftshader_indirect` is the only one
/// that reliably renders on a host without a GPU; `host` needs a real driver.
pub const CAMERA_MODES: &[&str] = &["none", "emulated", "webcam0", "virtualscene"];
pub const ABIS: &[&str] = &["x86_64", "x86", "arm64-v8a", "armeabi-v7a"];

/// CPU family the host emulator can execute. The SDK ships one emulator build
/// per host arch; a linux-x86_64 emulator cannot boot an arm64 guest, and an
/// arm64 emulator cannot boot an x86_64 guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostAbi {
    X86,
    Arm64,
    Unknown,
}

pub fn host_abi() -> HostAbi {
    match crate::adb::host_arch() {
        "x86" | "x86_64" => HostAbi::X86,
        "aarch64" | "arm64" => HostAbi::Arm64,
        _ => HostAbi::Unknown,
    }
}

/// Default ABI for this host: arm64 hosts boot arm64-v8a natively, x86 hosts
/// boot x86_64 (arm64 requests go through the native bridge).
pub fn default_abi() -> &'static str {
    match host_abi() {
        HostAbi::Arm64 => "arm64-v8a",
        _ => DEFAULT_ABI,
    }
}

/// Default system-image flavour. arm64 images are published as `google_apis`
/// for every modern API, and that flavour carries Play Services; x86_64 keeps
/// the lighter AOSP `default`.
pub fn default_image_for(host: HostAbi) -> &'static str {
    match host {
        HostAbi::Arm64 => "google_apis",
        _ => DEFAULT_IMAGE,
    }
}

pub fn default_image() -> &'static str {
    default_image_for(host_abi())
}

pub struct Guest {
    pub api: u32,
    pub image: String,
    /// ABI of the actual system image. On x86 hosts an arm64-v8a request is
    /// translated and this becomes `x86_64`.
    pub abi: String,
    /// ABI the caller asked for, before translation.
    pub requested_abi: String,
    /// True when running on the x86_64 + libndk_translation compatibility layer.
    pub translation: bool,
    pub port: u16,
    pub device: String,
    pub gpu: String,
    pub audio: bool,
    pub camera_back: String,
    pub camera_front: String,
    /// Extra environment for the emulator (`VK_ICD_FILENAMES` for custom ICDs).
    pub gpu_env: Vec<(String, String)>,
    pub storage_mb: Option<u32>,
    /// Guest display refresh rate written as `hw.lcd.fps` when set.
    pub fps: Option<u32>,
    pub writable_system: bool,
    /// RAM and vCPU count written into config.ini and passed to the emulator.
    pub memory_mb: u32,
    pub cores: u32,
}

impl Guest {
    pub fn new(api: Option<u32>, image: Option<String>, abi: Option<String>, port: Option<u16>) -> Self {
        let abi = abi.unwrap_or_else(|| default_abi().to_string());
        Self {
            api: api.unwrap_or(DEFAULT_API),
            image: image.unwrap_or_else(|| default_image().to_string()),
            abi: abi.clone(),
            requested_abi: abi,
            translation: false,
            port: port.unwrap_or(DEFAULT_PORT),
            device: DEFAULT_DEVICE.to_string(),
            gpu: crate::gpu::DEFAULT_GPU.to_string(),
            gpu_env: Vec::new(),
            audio: false,
            camera_back: "none".to_string(),
            camera_front: "none".to_string(),
            storage_mb: None,
            fps: None,
            writable_system: false,
            memory_mb: 2048,
            cores: 2,
        }
    }

    /// Name used for the AVD; the hardware profile and storage size are part of
    /// it so two profiles never share a disk image.
    pub fn name(&self) -> String {
        let mut base = format!("statica-api{}-{}-{}", self.api, self.image, self.abi);
        if self.device != DEFAULT_DEVICE {
            base = format!("{base}-{}", self.device);
        }
        if let Some(mb) = self.storage_mb {
            base = format!("{base}-s{mb}");
        }
        if self.port == DEFAULT_PORT {
            base
        } else {
            format!("{base}-p{}", self.port)
        }
    }

    pub fn serial(&self) -> String {
        format!("emulator-{}", self.port)
    }

    pub fn snapshot_dir(&self) -> PathBuf {
        avd_home()
            .join(format!("{}.avd/snapshots/{}", self.name(), SNAPSHOT_NAME))
    }
}

/// Where AVDs live. Put this on ext4 (e.g. `STATICA_AVD_HOME=/workspace/.android-avd`)
/// when the home directory is overlayfs, so quick-boot snapshots work.
pub fn avd_home() -> PathBuf {
    std::env::var_os("STATICA_AVD_HOME")
        .or_else(|| std::env::var_os("ANDROID_AVD_HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| util::home().join(".android/avd"))
}

pub fn emulator_bin() -> PathBuf {
    util::sdk_root().join("emulator/emulator")
}

pub fn avd_exists(name: &str) -> bool {
    avd_home().join(format!("{name}.ini")).is_file()
}

/// avdmanager writes `hw.gpu.enabled=no`, which makes the emulator ignore
/// `-gpu swiftshader_indirect` and fall back to in-guest software rendering that
/// composites a black framebuffer. Force host-side SwiftShader and apply the
/// requested camera/storage profile.
///
/// Merge Statica-managed keys into an existing `config.ini`. A custom
/// `disk.dataPartition.size` set on a previous run is preserved unless this
/// run passes `--storage`.
fn config_body(body: &str, g: &Guest) -> String {
    let existing_storage = body.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == "disk.dataPartition.size").then(|| v.trim().to_string())
    });
    let existing_fps = body.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == "hw.lcd.fps").then(|| v.trim().to_string())
    });
    let managed = [
        "hw.gpu.enabled",
        "hw.gpu.mode",
        "hw.camera.back",
        "hw.camera.front",
        "hw.ramSize",
        "hw.cpu.ncore",
        "showDeviceFrame",
        "disk.dataPartition.size",
        "hw.lcd.fps",
        "hw.keyboard",
        "hw.mainKeys",
    ];
    let mut lines: Vec<String> = body
        .lines()
        .filter(|l| {
            let k = l.split('=').next().unwrap_or("").trim();
            !managed.contains(&k)
        })
        .map(|l| l.to_string())
        .collect();
    lines.push(format!(
        "hw.gpu.enabled = {}",
        if g.gpu == "off" { "no" } else { "yes" }
    ));
    lines.push(format!("hw.gpu.mode = {}", g.gpu));
    lines.push(format!("hw.camera.back = {}", g.camera_back));
    lines.push(format!("hw.camera.front = {}", g.camera_front));
    lines.push(format!("hw.ramSize = {}", g.memory_mb));
    lines.push(format!("hw.cpu.ncore = {}", g.cores));
    lines.push("showDeviceFrame = no".to_string());
    lines.push("hw.keyboard = yes".to_string());
    lines.push("hw.mainKeys = no".to_string());
    match g.storage_mb {
        Some(mb) => lines.push(format!("disk.dataPartition.size = {mb}M")),
        None => {
            if let Some(v) = existing_storage {
                lines.push(format!("disk.dataPartition.size = {v}"));
            }
        }
    }
    match g.fps {
        Some(fps) => lines.push(format!("hw.lcd.fps = {fps}")),
        None => {
            if let Some(v) = existing_fps {
                lines.push(format!("hw.lcd.fps = {v}"));
            }
        }
    }
    lines.join("\n") + "\n"
}

pub fn ensure_config(g: &Guest) -> Result<(), String> {
    let cfg = avd_home().join(format!("{}.avd/config.ini", g.name()));
    let body = std::fs::read_to_string(&cfg).map_err(|e| format!("read {}: {e}", cfg.display()))?;
    util::write_atomic(&cfg, &config_body(&body, g))
}

/// Install a missing system image through sdkmanager. The Play image is the
/// arm64 translation layer on x86_64, so an ABI request must not dead-end on a
/// package the SDK can fetch.
fn ensure_system_image(package: &str) -> Result<(), String> {
    let parts: Vec<&str> = package.split(';').collect();
    if parts.len() == 4 {
        let path = util::sdk_root().join(format!(
            "system-images/android-{}/{}/{}",
            parts[1], parts[2], parts[3]
        ));
        if path.is_dir() {
            return Ok(());
        }
    }
    let sdkmanager = util::sdk_root().join("cmdline-tools/latest/bin/sdkmanager");
    if !sdkmanager.is_file() {
        return Err(format!(
            "{} is missing and sdkmanager is not installed; run scripts/bootstrap.sh",
            package
        ));
    }
    util::log(&format!("installing {package} (first run, large download)"));
    let java = util::java_home().unwrap_or_else(|| PathBuf::from("/usr"));
    let path = format!("{}/bin:{}", java.display(), std::env::var("PATH").unwrap_or_default());
    let mut child = Command::new(&sdkmanager)
        .args(["--sdk_root", &util::sdk_root().to_string_lossy(), "--install", package])
        .env("JAVA_HOME", &java)
        .env("PATH", path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("sdkmanager: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        // Feed `y` for every prompt, then close stdin so sdkmanager sees EOF.
        // A fixed count used to hang once the image started asking more than
        // eight times.
        for _ in 0..64 {
            if stdin.write_all(b"y\n").is_err() {
                break;
            }
        }
        let _ = stdin.flush();
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("sdkmanager wait: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "sdkmanager could not install {package}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

pub fn ensure_avd(g: &Guest) -> Result<(), String> {
    let package = format!("system-images;android-{};{};{}", g.api, g.image, g.abi);
    if avd_exists(&g.name()) {
        ensure_system_image(&package)?;
        return ensure_config(g);
    }
    let avdmanager = util::sdk_root().join("cmdline-tools/latest/bin/avdmanager");
    if !avdmanager.is_file() {
        return Err(format!(
            "{} is missing; run scripts/bootstrap.sh",
            avdmanager.display()
        ));
    }
    let java = util::java_home().ok_or_else(|| {
        "no JDK found; run scripts/bootstrap.sh (it installs one into ~/.statica/jdk)".to_string()
    })?;
    ensure_system_image(&package)?;
    let path = format!("{}/bin:{}", java.display(), std::env::var("PATH").unwrap_or_default());
    let mut child = Command::new(&avdmanager)
        .args(["create", "avd", "-n", &g.name(), "-k", &package, "-d", &g.device, "--force"])
        .env("JAVA_HOME", &java)
        .env("ANDROID_AVD_HOME", avd_home())
        .env("PATH", path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("avdmanager: {e}"))?;
    if let Some(stdin) = child.stdin.as_mut() {
        let _ = stdin.write_all(b"no\n");
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("avdmanager wait: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "avdmanager create failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    ensure_config(g)
}

/// Host RAM in MiB, from /proc/meminfo (Linux). None elsewhere.
pub fn host_memory_mb() -> Option<u32> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let kb: u64 = text
        .lines()
        .find(|l| l.starts_with("MemTotal:"))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    Some((kb / 1024) as u32)
}

/// Half the host RAM, clamped to 2–8 GiB. The host also runs the emulator's
/// TCG translation, so leaving it half is the practical ceiling.
pub fn default_memory_mb() -> u32 {
    host_memory_mb()
        .map(|m| (m / 2).clamp(2048, 8192))
        .unwrap_or(2048)
}

/// One core less than the host, capped at the emulator's 4-core limit.
pub fn default_cores() -> u32 {
    let n = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(2);
    n.saturating_sub(1).clamp(1, 4)
}

/// Read the guest ABI recorded in an AVD's config (for doctor warnings).
pub fn avd_abi(name: &str) -> Option<String> {
    let cfg = avd_home().join(format!("{name}.avd/config.ini"));
    let body = std::fs::read_to_string(cfg).ok()?;
    body.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == "abi.type").then(|| v.trim().to_string())
    })
}

/// True when a build.prop advertises Android's ARM native bridge: either the
/// bridge library itself or an `abilist` that includes arm64-v8a.
fn prop_has_arm_bridge(body: &str) -> bool {
    body.contains("libndk_translation.so")
        || body.contains("libhoudini.so")
        || body.lines().any(|l| {
            let l = l.trim();
            l.starts_with("ro.product.cpu.abilist") && l.contains("arm64-v8a")
        })
}

/// Scan the split property files as well as the root `build.prop`: newer
/// images move the bridge declaration into product/vendor/system_ext.
fn props_indicate_arm_bridge(root: &Path) -> bool {
    [
        "build.prop",
        "system_ext/etc/build.prop",
        "product/etc/build.prop",
        "vendor/build.prop",
    ]
    .iter()
    .filter_map(|rel| std::fs::read_to_string(root.join(rel)).ok())
    .any(|s| prop_has_arm_bridge(&s))
}

/// True when this x86_64 image carries Android's ARM native bridge. The
/// `google_apis_playstore` image advertises `abilist=x86_64,arm64-v8a` and
/// `ro.dalvik.vm.native.bridge=libndk_translation.so` in its properties.
pub fn image_has_arm_translation(api: u32, image: &str) -> bool {
    let root = util::sdk_root().join(format!("system-images/android-{api}/{image}/x86_64"));
    props_indicate_arm_bridge(&root)
}

pub fn arm_translation_image(api: u32) -> Option<&'static str> {
    IMAGE_PRESETS
        .iter()
        .copied()
        .find(|image| image_has_arm_translation(api, image))
}

/// What to do with the requested ABI on this host.
#[derive(Debug, PartialEq, Eq)]
pub enum AbiPlan {
    /// Boot the requested ABI natively.
    Native,
    /// x86_64 host: boot the x86_64 image and rely on the ARM native bridge.
    TranslateX86,
}

/// Decide how (or whether) an ABI can run on a given host. Pure so every
/// host/ABI pair is testable without the matching hardware.
pub fn plan_abi(host: HostAbi, requested: &str) -> Result<AbiPlan, String> {
    match (host, requested) {
        (HostAbi::X86, "x86_64" | "x86") => Ok(AbiPlan::Native),
        (HostAbi::X86, "arm64-v8a") => Ok(AbiPlan::TranslateX86),
        (HostAbi::X86, "armeabi-v7a") => Err(
            "armeabi-v7a images are not published for modern API levels; use arm64-v8a \
             (on x86_64 it runs through libndk_translation)"
                .to_string(),
        ),
        (HostAbi::Arm64, "arm64-v8a") => Ok(AbiPlan::Native),
        (HostAbi::Arm64, "armeabi-v7a") => Err(
            "armeabi-v7a images are not published for modern API levels; use arm64-v8a".to_string(),
        ),
        (HostAbi::Arm64, abi @ ("x86" | "x86_64")) => Err(format!(
            "{abi} system images cannot run on an arm64 host; use --abi arm64-v8a"
        )),
        (HostAbi::Unknown, abi) => Err(format!(
            "no Android system images are available for {} hosts (requested {abi})",
            crate::adb::host_arch()
        )),
        (_, abi) => Err(format!(
            "unsupported ABI {abi:?}; choose one of {}",
            ABIS.join(", ")
        )),
    }
}

/// Apply the host's ABI plan to a guest. On x86_64 an arm64-v8a request is
/// served by the x86_64 Play image's libndk_translation bridge; on arm64 the
/// requested arm64 image boots natively. Anything else is a real error.
pub fn apply_abi_plan(g: &mut Guest) -> Result<(), String> {
    apply_abi_plan_for(host_abi(), g)
}

fn apply_abi_plan_for(host: HostAbi, g: &mut Guest) -> Result<(), String> {
    match plan_abi(host, &g.requested_abi)? {
        AbiPlan::Native => {
            g.abi = g.requested_abi.clone();
            g.translation = false;
            Ok(())
        }
        AbiPlan::TranslateX86 => {
            let image = if image_has_arm_translation(g.api, &g.image) {
                g.image.clone()
            } else if let Some(image) = arm_translation_image(g.api) {
                image.to_string()
            } else {
                // ensure_avd installs the missing image through sdkmanager.
                "google_apis_playstore".to_string()
            };
            if image != g.image {
                util::log(&format!(
                    "arm64-v8a on x86_64: using {image} x86_64 + libndk_translation (compatibility layer)"
                ));
            } else {
                util::log("arm64-v8a on x86_64: using the image's libndk_translation native bridge");
            }
            g.image = image;
            g.abi = "x86_64".to_string();
            g.translation = true;
            Ok(())
        }
    }
}

pub fn pid_file(port: u16) -> PathBuf {
    util::state_dir().join(format!("emulator-{port}.pid"))
}

pub fn log_file(port: u16) -> PathBuf {
    util::state_dir().join(format!("emulator-{port}.log"))
}

pub fn running_pid(port: u16) -> Option<u32> {
    let pid: u32 = util::read_trim(&pid_file(port))?.parse().ok()?;
    if Path::new(&format!("/proc/{pid}")).exists() {
        Some(pid)
    } else {
        None
    }
}

/// Spawn the emulator detached. The returned pid is the emulator's own pid
/// because nohup execs the binary in place.
/// KVM when the host exposes it *and* we can open it read/write. A node that
/// exists but is not usable (common in restricted containers) must fall back
/// to TCG rather than making the emulator exit immediately with `-accel on`.
/// Override with `STATICA_ACCEL=on|off|auto`.
pub fn kvm_usable() -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/kvm")
        .is_ok()
}

pub fn accel() -> &'static str {
    match std::env::var("STATICA_ACCEL").ok().as_deref() {
        Some("on") => "on",
        Some("off") => "off",
        // macOS uses Hypervisor.framework instead of /dev/kvm.
        _ if cfg!(target_os = "macos") || kvm_usable() => "on",
        _ => "off",
    }
}

/// Raw pid recorded for `port`, without the live-process filter that
/// `running_pid` applies. Boot detection needs to distinguish "pid recorded
/// then died" (fatal) from "no pid recorded at all".
fn pid_from_file(port: u16) -> Option<u32> {
    util::read_trim(&pid_file(port))?.parse().ok()
}

pub fn launch(
    g: &Guest,
    memory_mb: u32,
    cores: u32,
    snapshot: Option<&str>,
    wipe: bool,
) -> Result<u32, String> {
    util::ensure_dir(&util::state_dir())?;
    let log = log_file(g.port);
    let out = std::fs::File::create(&log).map_err(|e| format!("log {}: {e}", log.display()))?;
    let err = out.try_clone().map_err(|e| format!("log clone: {e}"))?;

    let mut c = Command::new("nohup");
    c.arg(emulator_bin())
        .arg("-avd")
        .arg(g.name())
        .args(["-no-window", "-no-metrics", "-no-boot-anim", "-gpu"])
        .arg(&g.gpu)
        .args(["-camera-back", &g.camera_back, "-camera-front", &g.camera_front]);
    if !g.audio {
        c.arg("-no-audio");
    }
    if g.writable_system {
        c.arg("-writable-system");
    }
    c.arg("-memory")
        .arg(memory_mb.to_string())
        .arg("-cores")
        .arg(cores.to_string())
        .arg("-accel")
        .arg(accel())
        .arg("-port")
        .arg(g.port.to_string());
    match snapshot {
        Some(name) => {
            c.arg("-snapshot").arg(name);
        }
        None => {
            c.arg("-no-snapshot");
        }
    }
    if wipe {
        c.arg("-wipe-data");
    }
    if accel() == "off" {
        c.env("ANDROID_I_WANT_MY_TCG", "yes");
    }
    for (key, value) in &g.gpu_env {
        c.env(key, value);
    }
    c.env("ANDROID_HOME", util::sdk_root())
        .env("ANDROID_SDK_ROOT", util::sdk_root())
        .env("ANDROID_AVD_HOME", avd_home())
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err);
    let child = c.spawn().map_err(|e| format!("emulator spawn: {e}"))?;
    let pid = child.id();
    util::write_atomic(&pid_file(g.port), &format!("{pid}\n"))?;
    Ok(pid)
}

    /// Wait for `sys.boot_completed`. `port` is `None` for an external target
    /// (physical phone / Redroid), where there is no local emulator process to
    /// watch for an early exit.
    pub fn wait_boot(adb: &Adb, timeout: Duration, port: Option<u16>) -> Result<u64, String> {
        let start = Instant::now();
        let mut last_report = 0u64;
        let mut poll = Duration::from_millis(500);
        let mut offline_streak = 0u8;
        let mut recovery_tried = false;
        loop {
            if adb.booted() {
                return Ok(start.elapsed().as_secs());
            }
            match adb.state().as_deref() {
                Some("offline") => {
                    offline_streak = offline_streak.saturating_add(1);
                    if offline_streak >= 3 && !recovery_tried {
                        recovery_tried = true;
                        util::log("adb reports the device offline; trying `reconnect offline`, then a server restart");
                        match crate::adb::recover_offline(&adb.serial) {
                            Ok(true) => util::log("adb device recovered from offline"),
                            Ok(false) => {}
                            Err(e) => util::log(&format!("adb offline recovery failed: {e}")),
                        }
                    }
                }
                Some("device") => {
                    offline_streak = 0;
                    recovery_tried = false;
                }
                _ => offline_streak = 0,
            }
            if let Some(port) = port {
                // `running_pid` returns None once the process is gone, so it
                // cannot tell "died during boot" from "never recorded". Read
                // the recorded pid directly and fail fast when its /proc entry
                // has vanished instead of waiting out the whole timeout.
                if let Some(pid) = pid_from_file(port) {
                    if !Path::new(&format!("/proc/{pid}")).exists() {
                        return Err(format!(
                            "emulator exited during boot; see {}",
                            log_file(port).display()
                        ));
                    }
                }
            }
            let elapsed = start.elapsed().as_secs();
            if elapsed > timeout.as_secs() {
                let hint = port
                    .map(|p| format!("; see {}", log_file(p).display()))
                    .unwrap_or_default();
                return Err(format!(
                    "boot did not complete in {}s{hint}",
                    timeout.as_secs()
                ));
            }
            if elapsed >= last_report + 15 {
                last_report = elapsed;
                util::log(&format!("waiting for boot ({elapsed}s)"));
            }
            // Back off from 0.5s to 3s: polling every 500ms for a
            // multi-minute TCG boot is needless subprocess churn.
            std::thread::sleep(poll);
            poll = (poll * 2).min(Duration::from_secs(3));
        }
    }

/// One adb round-trip: unlocking, animations off, dialogs suppressed.
/// Also joins the emulated `AndroidWifi` network (every image, not just default),
/// so `net`/download paths work on google_atd/aosp_atd too.
pub fn configure(adb: &Adb, bluetooth: bool) {
    let _ = adb.sh(
        "input keyevent 224; \
         wm dismiss-keyguard; \
         svc power stayon true; \
         input keyevent 82; \
         input keyevent 3; \
         settings put global window_animation_scale 0; \
         settings put global transition_animation_scale 0; \
         settings put global animator_duration_scale 0; \
         settings put global hide_error_dialogs 1; \
         settings put system screen_off_timeout 2147483647; \
         am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS >/dev/null 2>&1",
    );
    if !bluetooth {
        // The emulated BT stack SIGABRTs under TCG (bt_stack_manage); keep it off
        // unless the test explicitly needs Bluetooth.
        let _ = adb.sh("timeout 10 svc bluetooth disable >/dev/null 2>&1; true");
    }
    connect_wifi(adb);
}

/// Best-effort join of the emulator's `AndroidWifi` access point. Non-default
/// images do not auto-join it during first boot, which breaks anything that
/// needs a network (downloads, `curl`, assets, ads SDKs).
pub fn connect_wifi(adb: &Adb) {
    // `cmd wifi` can stall under TCG; bound the whole best-effort join.
    let _ = adb.sh(
        "timeout 20 cmd wifi set-wifi-enabled enabled 2>/dev/null; \
         sleep 1; \
         timeout 20 cmd wifi connect-network AndroidWifi open >/dev/null 2>&1; \
         timeout 10 svc wifi enable >/dev/null 2>&1; \
         true",
    );
}

pub fn save_snapshot(adb: &Adb) -> Result<(), String> {
    adb.out(&["emu", "avd", "snapshot", "save", SNAPSHOT_NAME])
        .map(|_| ())
}

/// Does `/proc/<pid>` belong to an emulator/qemu process? Guards against
/// killing an unrelated process that reused a stale pid from the pid file.
fn process_is_emulator(pid: u32) -> bool {
    std::fs::read(format!("/proc/{pid}/cmdline"))
        .map(|b| {
            let s = String::from_utf8_lossy(&b);
            s.contains("emulator") || s.contains("qemu")
        })
        .unwrap_or(false)
}

pub fn stop(port: u16) -> bool {
    let serial = format!("emulator-{port}");
    let stopped = Adb::new(&serial)
        .ok()
        .and_then(|a| a.try_out(&["emu", "kill"]))
        .is_some();
    let Some(pid) = running_pid(port) else {
        return stopped;
    };
    for _ in 0..20 {
        if !Path::new(&format!("/proc/{pid}")).exists() {
            let _ = std::fs::remove_file(pid_file(port));
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if process_is_emulator(pid) {
        let _ = Command::new("kill").arg("-15").arg(pid.to_string()).status();
        for _ in 0..20 {
            if !Path::new(&format!("/proc/{pid}")).exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        if Path::new(&format!("/proc/{pid}")).exists() {
            let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
        }
    } else {
        util::log(&format!(
            "pid {pid} is not an emulator process; leaving it alone"
        ));
    }
    let _ = std::fs::remove_file(pid_file(port));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_options() {
        assert!(ABIS.contains(&DEFAULT_ABI));
        assert!(ABIS.contains(&default_abi()));
        assert!(CAMERA_MODES.contains(&"none"));
        assert!(IMAGE_PRESETS.contains(&default_image()));
    }

    #[test]
    fn arm64_hosts_default_to_the_google_apis_image() {
        assert_eq!(default_image_for(HostAbi::Arm64), "google_apis");
        assert_eq!(default_image_for(HostAbi::X86), DEFAULT_IMAGE);
        assert_eq!(default_image_for(HostAbi::Unknown), DEFAULT_IMAGE);
    }

    #[test]
    fn abi_plan_is_host_aware() {
        assert_eq!(plan_abi(HostAbi::X86, "x86_64").unwrap(), AbiPlan::Native);
        assert_eq!(
            plan_abi(HostAbi::X86, "arm64-v8a").unwrap(),
            AbiPlan::TranslateX86
        );
        assert_eq!(
            plan_abi(HostAbi::Arm64, "arm64-v8a").unwrap(),
            AbiPlan::Native
        );
        assert!(plan_abi(HostAbi::Arm64, "x86_64").is_err());
        assert!(plan_abi(HostAbi::X86, "armeabi-v7a").is_err());
        assert!(plan_abi(HostAbi::Arm64, "armeabi-v7a").is_err());
        assert!(plan_abi(HostAbi::Unknown, "arm64-v8a").is_err());
    }

    #[test]
    fn arm64_host_boots_the_arm64_image() {
        let mut g = Guest::new(
            Some(DEFAULT_API),
            Some("google_apis".into()),
            Some("arm64-v8a".into()),
            None,
        );
        apply_abi_plan_for(HostAbi::Arm64, &mut g).unwrap();
        assert_eq!(g.abi, "arm64-v8a");
        assert_eq!(g.image, "google_apis");
        assert!(!g.translation);
        assert!(g.name().contains("arm64-v8a"));
    }

    #[test]
    fn x86_host_translates_arm64_to_the_bridge_image() {
        let mut g = Guest::new(
            Some(DEFAULT_API),
            Some("default".into()),
            Some("arm64-v8a".into()),
            None,
        );
        apply_abi_plan_for(HostAbi::X86, &mut g).unwrap();
        assert_eq!(g.abi, "x86_64");
        assert_eq!(g.requested_abi, "arm64-v8a");
        assert!(g.translation);
        assert!(IMAGE_PRESETS.contains(&g.image.as_str()));
        assert!(g.name().contains("x86_64"));
    }

    #[test]
    fn x86_request_on_arm_host_fails_instead_of_booting_a_dead_guest() {
        let mut g = Guest::new(Some(DEFAULT_API), None, Some("x86_64".into()), None);
        let err = apply_abi_plan_for(HostAbi::Arm64, &mut g).unwrap_err();
        assert!(err.contains("arm64-v8a"), "{err}");
    }

    #[test]
    fn config_body_preserves_storage_and_forces_host_gpu() {
        let mut g = Guest::new(Some(DEFAULT_API), None, None, None);
        let body = "hw.gpu.enabled = no\ndisk.dataPartition.size = 12G\nhw.ramSize = 4096\n";
        let merged = config_body(body, &g);
        assert!(merged.contains("hw.gpu.enabled = yes"), "{merged}");
        assert!(merged.contains("disk.dataPartition.size = 12G"), "{merged}");
        // RAM is Statica-managed now; the launch flags decide the value.
        assert!(merged.contains("hw.ramSize = 2048"), "{merged}");
        // Exactly one dataPartition line even though one already existed.
        assert_eq!(merged.matches("disk.dataPartition.size").count(), 1);

        g.storage_mb = Some(2048);
        let overridden = config_body(body, &g);
        assert!(overridden.contains("disk.dataPartition.size = 2048M"), "{overridden}");
        assert_eq!(overridden.matches("disk.dataPartition.size").count(), 1);
    }

    #[test]
    fn config_body_merges_ram_cores_and_frame() {
        let mut g = Guest::new(Some(DEFAULT_API), None, None, None);
        g.memory_mb = 3072;
        g.cores = 4;
        let body =
            "hw.ramSize = 4096\nhw.cpu.ncore = 2\nshowDeviceFrame = yes\ndisk.dataPartition.size = 12G\n";
        let merged = config_body(body, &g);
        assert!(merged.contains("hw.ramSize = 3072"), "{merged}");
        assert!(merged.contains("hw.cpu.ncore = 4"), "{merged}");
        assert!(merged.contains("showDeviceFrame = no"), "{merged}");
        assert!(merged.contains("disk.dataPartition.size = 12G"), "{merged}");
        for key in [
            "hw.ramSize",
            "hw.cpu.ncore",
            "showDeviceFrame",
            "disk.dataPartition.size",
        ] {
            assert_eq!(merged.matches(key).count(), 1, "{key} duplicated in {merged}");
        }
    }

    #[test]
    fn config_body_sets_and_preserves_guest_fps() {
        let mut g = Guest::new(Some(DEFAULT_API), None, None, None);
        let body = "hw.lcd.fps = 90\nhw.ramSize = 2048\n";
        let preserved = config_body(body, &g);
        assert!(preserved.contains("hw.lcd.fps = 90"), "{preserved}");
        assert_eq!(preserved.matches("hw.lcd.fps").count(), 1);

        g.fps = Some(60);
        let pinned = config_body(body, &g);
        assert!(pinned.contains("hw.lcd.fps = 60"), "{pinned}");
        assert_eq!(pinned.matches("hw.lcd.fps").count(), 1);
    }

    #[test]
    fn host_sizing_defaults_are_bounded() {
        assert!((2048..=8192).contains(&default_memory_mb()));
        assert!((1..=4).contains(&default_cores()));
    }

    #[test]
    fn arm_bridge_props_are_detected_in_split_files() {
        assert!(prop_has_arm_bridge(
            "ro.dalvik.vm.native.bridge=libndk_translation.so\n"
        ));
        assert!(prop_has_arm_bridge(
            "ro.product.cpu.abilist=x86_64,arm64-v8a\n"
        ));
        assert!(prop_has_arm_bridge(
            "ro.dalvik.vm.native.bridge=libhoudini.so\n"
        ));
        assert!(!prop_has_arm_bridge(
            "ro.product.cpu.abilist=x86_64,x86\n"
        ));
    }

    #[test]
    fn image_props_scan_product_and_vendor_files() {
        let root = std::env::temp_dir().join(format!("statica-props-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("product/etc")).unwrap();
        std::fs::write(
            root.join("product/etc/build.prop"),
            "ro.product.cpu.abilist=x86_64,arm64-v8a\n",
        )
        .unwrap();
        assert!(props_indicate_arm_bridge(&root));
        std::fs::write(root.join("product/etc/build.prop"), "ro.product.cpu.abilist=x86_64\n")
            .unwrap();
        assert!(!props_indicate_arm_bridge(&root));
        let _ = std::fs::remove_dir_all(&root);
    }
}
