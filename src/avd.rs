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
pub const SNAPSHOT_NAME: &str = "statica";

pub struct Guest {
    pub api: u32,
    pub image: String,
    pub abi: String,
    pub port: u16,
}

impl Guest {
    pub fn new(api: Option<u32>, image: Option<String>, abi: Option<String>, port: Option<u16>) -> Self {
        Self {
            api: api.unwrap_or(DEFAULT_API),
            image: image.unwrap_or_else(|| DEFAULT_IMAGE.to_string()),
            abi: abi.unwrap_or_else(|| DEFAULT_ABI.to_string()),
            port: port.unwrap_or(DEFAULT_PORT),
        }
    }

    pub fn name(&self) -> String {
        let base = format!("statica-api{}-{}-{}", self.api, self.image, self.abi);
        if self.port == DEFAULT_PORT {
            base
        } else {
            format!("{base}-p{}", self.port)
        }
    }

    pub fn serial(&self) -> String {
        format!("emulator-{}", self.port)
    }

    fn avd_home(&self) -> PathBuf {
        util::home().join(".android/avd")
    }

    pub fn snapshot_dir(&self) -> PathBuf {
        self.avd_home()
            .join(format!("{}.avd/snapshots/{}", self.name(), SNAPSHOT_NAME))
    }
}

pub fn emulator_bin() -> PathBuf {
    util::sdk_root().join("emulator/emulator")
}

pub fn avd_exists(name: &str) -> bool {
    util::home()
        .join(".android/avd")
        .join(format!("{name}.ini"))
        .is_file()
}

/// avdmanager writes `hw.gpu.enabled=no`, which makes the emulator ignore
/// `-gpu swiftshader_indirect` and fall back to in-guest software rendering that
/// composites a black framebuffer. Force host-side SwiftShader.
pub fn ensure_gpu_config(g: &Guest) -> Result<(), String> {
    let cfg = util::home()
        .join(".android/avd")
        .join(format!("{}.avd/config.ini", g.name()));
    let body = std::fs::read_to_string(&cfg).map_err(|e| format!("read {}: {e}", cfg.display()))?;
    let mut lines: Vec<String> = body
        .lines()
        .filter(|l| {
            let k = l.split('=').next().unwrap_or("").trim();
            k != "hw.gpu.enabled" && k != "hw.gpu.mode"
        })
        .map(|l| l.to_string())
        .collect();
    lines.push("hw.gpu.enabled = yes".to_string());
    lines.push("hw.gpu.mode = swiftshader_indirect".to_string());
    util::write_atomic(&cfg, &(lines.join("\n") + "\n"))
}

pub fn ensure_avd(g: &Guest) -> Result<(), String> {
    if avd_exists(&g.name()) {
        return ensure_gpu_config(g);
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
    let image = format!("system-images;android-{};{};{}", g.api, g.image, g.abi);
    let path = format!("{}/bin:{}", java.display(), std::env::var("PATH").unwrap_or_default());
    let mut child = Command::new(&avdmanager)
        .args(["create", "avd", "-n", &g.name(), "-k", &image, "-d", "pixel_6", "--force"])
        .env("JAVA_HOME", &java)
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
    ensure_gpu_config(g)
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

/// Spawn the emulator detached. The returned pid is the emulator's own pid because
/// nohup execs the binary in place.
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
        .args([
            "-no-window",
            "-no-audio",
            "-no-metrics",
            "-no-boot-anim",
            "-gpu",
            "swiftshader_indirect",
            "-camera-back",
            "none",
            "-camera-front",
            "none",
        ])
        .arg("-memory")
        .arg(memory_mb.to_string())
        .arg("-cores")
        .arg(cores.to_string())
        .arg("-accel")
        .arg("off")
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
    c.env("ANDROID_I_WANT_MY_TCG", "yes")
        .env("ANDROID_HOME", util::sdk_root())
        .env("ANDROID_SDK_ROOT", util::sdk_root())
        .stdin(Stdio::null())
        .stdout(out)
        .stderr(err);
    let child = c.spawn().map_err(|e| format!("emulator spawn: {e}"))?;
    let pid = child.id();
    util::write_atomic(&pid_file(g.port), &format!("{pid}\n"))?;
    Ok(pid)
}

pub fn wait_boot(adb: &Adb, timeout: Duration, port: u16) -> Result<u64, String> {
    let start = Instant::now();
    let mut last_report = 0u64;
    loop {
        if adb.booted() {
            return Ok(start.elapsed().as_secs());
        }
        if let Some(pid) = running_pid(port) {
            if !Path::new(&format!("/proc/{pid}")).exists() {
                return Err(format!(
                    "emulator exited during boot; see {}",
                    log_file(port).display()
                ));
            }
        }
        let elapsed = start.elapsed().as_secs();
        if elapsed > timeout.as_secs() {
            return Err(format!(
                "boot did not complete in {}s; see {}",
                timeout.as_secs(),
                log_file(port).display()
            ));
        }
        if elapsed >= last_report + 15 {
            last_report = elapsed;
            util::log(&format!("waiting for boot ({elapsed}s)"));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// One adb round-trip: unlocking, animations off, dialogs suppressed.
/// Also joins the emulated `AndroidWifi` network (every image, not just default),
/// so `net`/download paths work on google_atd/aosp_atd too.
pub fn configure(adb: &Adb) {
    let _ = adb.sh(
        "input keyevent 224; \
         wm dismiss-keyguard; \
         svc power stayon true; \
         input keyevent 82; \
         settings put global window_animation_scale 0; \
         settings put global transition_animation_scale 0; \
         settings put global animator_duration_scale 0; \
         settings put global hide_error_dialogs 1; \
         settings put system screen_off_timeout 2147483647; \
         am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS >/dev/null 2>&1",
    );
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

pub fn stop(port: u16) -> bool {
    let serial = format!("emulator-{port}");
    let stopped = Adb::new(&serial)
        .ok()
        .and_then(|a| a.try_out(&["emu", "kill"]))
        .is_some();
    if let Some(pid) = running_pid(port) {
        for _ in 0..20 {
            if !Path::new(&format!("/proc/{pid}")).exists() {
                let _ = std::fs::remove_file(pid_file(port));
                return true;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
        let _ = std::fs::remove_file(pid_file(port));
        return true;
    }
    stopped
}
