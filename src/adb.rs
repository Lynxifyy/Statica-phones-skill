use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::util;

#[derive(Clone)]
pub struct Adb {
    pub serial: String,
    pub path: PathBuf,
}

pub struct DeviceInfo {
    pub serial: String,
    pub state: String,
}

pub fn adb_path() -> PathBuf {
    util::sdk_root().join("platform-tools/adb")
}

/// Host CPU architecture (`x86_64`, `aarch64`, ...). Used to reject emulator
/// guests the bundled QEMU cannot execute.
pub fn host_arch() -> &'static str {
    std::env::consts::ARCH
}

/// True when this host can run x86/x86_64 system images under the SDK emulator.
pub fn host_is_x86() -> bool {
    matches!(host_arch(), "x86" | "x86_64")
}

pub fn parse_emulator_port(serial: &str) -> Option<u16> {
    serial.strip_prefix("emulator-")?.parse().ok()
}

/// `host[:port]` -> `host:port`, defaulting to adb's 5555.
pub fn normalize_target(target: &str) -> String {
    if target.contains(':') || target.starts_with("emulator-") || target.contains('/') {
        target.to_string()
    } else {
        format!("{target}:5555")
    }
}

/// `adb forward`/`reverse` require a socket spec; accept a bare port as tcp.
fn socket_spec(spec: &str) -> String {
    if spec.chars().all(|c| c.is_ascii_digit()) && !spec.is_empty() {
        format!("tcp:{spec}")
    } else {
        spec.to_string()
    }
}

/// Attach to a device adb can already reach (physical phone, Redroid/Waydroid
/// container, another emulator). Returns the serial to pass to `--serial`.
pub fn connect(target: &str) -> Result<String, String> {
    let path = adb_path();
    if !path.is_file() {
        return Err(format!(
            "adb not found at {}; run scripts/bootstrap.sh first",
            path.display()
        ));
    }
    let target = normalize_target(target);
    let out = Command::new(&path)
        .args(["connect", &target])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("adb connect {target}: {e}"))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let lower = text.to_lowercase();
    if lower.contains("failed") || lower.contains("cannot") || lower.contains("unable") {
        return Err(format!("adb connect {target} failed: {}", text.trim()));
    }
    Ok(target)
}

pub fn disconnect(serial: &str) -> Result<String, String> {
    let path = adb_path();
    let out = Command::new(&path)
        .args(["disconnect", serial])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("adb disconnect {serial}: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}


impl Adb {
    pub fn new(serial: &str) -> Result<Self, String> {
        let path = adb_path();
        if !path.is_file() {
            return Err(format!(
                "adb not found at {}; run scripts/bootstrap.sh first",
                path.display()
            ));
        }
        Ok(Self {
            serial: serial.to_string(),
            path,
        })
    }

    pub fn base(&self) -> Command {
        let mut c = Command::new(&self.path);
        c.arg("-s").arg(&self.serial);
        c
    }

    /// Per-subcommand timeout. Cheap liveness probes must fail fast; only
    /// genuinely long operations (install, pull, recording) get the ceiling.
    /// `STATICA_ADB_TIMEOUT` still overrides everything.
    fn default_timeout(args: &[&str]) -> Duration {
        let joined = args.join(" ");
        match args.first().copied().unwrap_or("") {
            "get-state" | "getprop" | "pidof" | "devices" | "wait-for-device" => {
                Duration::from_secs(30)
            }
            "emu" => Duration::from_secs(120),
            "shell" => {
                let sub = args.get(1..).map(|a| a.join(" ")).unwrap_or_default();
                let sub = sub.trim_start();
                let liveness = sub.starts_with("getprop")
                    || sub.starts_with("pidof")
                    || sub.starts_with("pm path");
                if liveness {
                    Duration::from_secs(30)
                } else if joined.contains("screencap") || joined.contains("uiautomator") {
                    Duration::from_secs(120)
                } else {
                    Duration::from_secs(1800)
                }
            }
            _ => Duration::from_secs(1800),
        }
    }

    pub fn output(&self, args: &[&str]) -> Result<Output, String> {
        let timeout = std::env::var("STATICA_ADB_TIMEOUT")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(Duration::from_secs)
            .unwrap_or_else(|| Self::default_timeout(args));
        let mut c = self.base();
        c.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| format!("adb {}: {e}", args.join(" ")))?;
        let mut stdout = child.stdout.take().ok_or("adb stdout unavailable")?;
        let mut stderr = child.stderr.take().ok_or("adb stderr unavailable")?;
        let out_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        });
        let err_thread = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf);
            buf
        });
        let started = Instant::now();
        let status = loop {
            if let Some(status) = child
                .try_wait()
                .map_err(|e| format!("adb {}: {e}", args.join(" ")))?
            {
                break status;
            }
            if started.elapsed() > timeout {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "adb {} timed out after {}s (raise STATICA_ADB_TIMEOUT for slow installs)",
                    args.join(" "),
                    timeout.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let stdout = out_thread.join().unwrap_or_default();
        let stderr = err_thread.join().unwrap_or_default();
        Ok(Output { status, stdout, stderr })
    }

    pub fn out(&self, args: &[&str]) -> Result<String, String> {
        let o = self.output(args)?;
        if !o.status.success() {
            let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
            return Err(format!(
                "adb {} failed: {}",
                args.join(" "),
                if err.is_empty() { "exit ".to_string() + &o.status.to_string() } else { err }
            ));
        }
        Ok(String::from_utf8_lossy(&o.stdout).trim().to_string())
    }

    pub fn try_out(&self, args: &[&str]) -> Option<String> {
        self.output(args).ok().and_then(|o| {
            if o.status.success() {
                Some(String::from_utf8_lossy(&o.stdout).trim().to_string())
            } else {
                None
            }
        })
    }

    pub fn sh(&self, cmd: &str) -> Result<String, String> {
        self.out(&["shell", cmd])
    }

    pub fn sh_try(&self, cmd: &str) -> Option<String> {
        self.try_out(&["shell", cmd])
    }

    pub fn exec_out(&self, args: &[&str]) -> Result<Vec<u8>, String> {
        let o = self.output(args)?;
        if !o.status.success() {
            return Err(format!(
                "adb {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&o.stderr).trim()
            ));
        }
        Ok(o.stdout)
    }

    fn wait_reconnect(&self) -> Result<(), String> {
        for _ in 0..40 {
            if self.alive() {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        Err(format!("{} did not come back after 20s", self.serial))
    }

    /// `adb root` restarts adbd; wait for the device to come back.
    pub fn root(&self) -> Result<String, String> {
        let out = self.out(&["root"])?;
        let lower = out.to_lowercase();
        if lower.contains("cannot run as root") || lower.contains("not allowed") {
            return Err(format!("adb root failed: {}", out.trim()));
        }
        self.wait_reconnect()?;
        Ok(out)
    }

    pub fn reboot(&self) -> Result<(), String> {
        self.try_out(&["reboot"])
            .ok_or_else(|| "adb reboot failed".to_string())?;
        self.wait_reconnect()
    }

    pub fn unroot(&self) -> Result<String, String> {
        let out = self.out(&["unroot"])?;
        self.wait_reconnect()?;
        Ok(out)
    }

    pub fn alive(&self) -> bool {
        self.try_out(&["get-state"]).as_deref() == Some("device")
    }

    /// Host -> guest socket forwarding (`adb forward tcp:8080 tcp:8080`).
    pub fn forward(&self, local: &str, remote: &str) -> Result<String, String> {
        let local = socket_spec(local);
        let remote = socket_spec(remote);
        self.out(&["forward", &local, &remote])
    }

    pub fn forward_remove(&self, local: &str) -> Result<String, String> {
        self.out(&["forward", "--remove", &socket_spec(local)])
    }

    pub fn reverse_remove(&self, remote: &str) -> Result<String, String> {
        self.out(&["reverse", "--remove", &socket_spec(remote)])
    }

    /// Guest -> host socket forwarding (`adb reverse tcp:8080 tcp:8080`), so a
    /// bundler or MCP bridge on the host is reachable from the app under test.
    pub fn reverse(&self, remote: &str, local: &str) -> Result<String, String> {
        let remote = socket_spec(remote);
        let local = socket_spec(local);
        self.out(&["reverse", &remote, &local])
    }

    /// `adb shell -t` with inherited stdio: a real PTY the operator can type in.
    pub fn interactive_shell(&self, command: Option<&str>) -> Result<i32, String> {
        let mut c = self.base();
        c.arg("shell").arg("-t");
        if let Some(cmd) = command {
            c.arg(cmd);
        }
        let status = c
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .map_err(|e| format!("adb shell -t: {e}"))?;
        Ok(status.code().unwrap_or(1))
    }

    /// Spawn a long-lived adb command whose stdout can be read line by line
    /// (logcat --follow, screenrecord streams).
    pub fn spawn_stream(&self, args: &[&str]) -> Result<std::process::Child, String> {
        let mut c = self.base();
        c.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        c.spawn().map_err(|e| format!("adb {}: {e}", args.join(" ")))
    }

    /// Best-effort emulator shutdown; harmless for physical devices.
    pub fn emu_kill(&self) -> bool {
        self.try_out(&["emu", "kill"]).is_some()
    }


    pub fn booted(&self) -> bool {
        self.sh_try("getprop sys.boot_completed").as_deref() == Some("1")
    }

    pub fn pid_of(&self, pkg: &str) -> Option<String> {
        let quoted = format!("'{}'", pkg.replace('\'', "'\\''"));
        self.sh_try(&format!("pidof {quoted}"))
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.split_whitespace().next().unwrap_or("").to_string())
            .filter(|s| !s.is_empty())
    }

    /// All key props in one adb round-trip instead of six. Values are labelled
    /// so an empty property cannot shift the fields that follow it.
    pub fn props(&self) -> Props {
        let raw = self
            .sh_try(
                "echo R=$(getprop ro.build.version.release); \
                 echo S=$(getprop ro.build.version.sdk); \
                 echo A=$(getprop ro.product.cpu.abi); \
                 echo L=$(getprop ro.product.cpu.abilist); \
                 echo B=$(getprop ro.dalvik.vm.native.bridge); \
                 echo C=$(getprop sys.boot_completed)",
            )
            .unwrap_or_default();
        Props::parse(&raw)
    }
}

pub struct Props {
    pub release: String,
    pub sdk: String,
    pub abi: String,
    pub abilist: String,
    /// `ro.dalvik.vm.native.bridge`, e.g. `libndk_translation.so`.
    pub native_bridge: String,
    pub boot_completed: String,
}

impl Props {
    fn parse(raw: &str) -> Self {
        let mut p = Props {
            release: String::new(),
            sdk: String::new(),
            abi: String::new(),
            abilist: String::new(),
            native_bridge: String::new(),
            boot_completed: String::new(),
        };
        for line in raw.lines() {
            let line = line.trim();
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().to_string();
            match key {
                "R" => p.release = value,
                "S" => p.sdk = value,
                "A" => p.abi = value,
                "L" => p.abilist = value,
                "B" => p.native_bridge = value,
                "C" => p.boot_completed = value,
                _ => {}
            }
        }
        p
    }
}

/// How this guest runs arm64 APKs: `native`, `translated` or `unsupported`.
/// Translation needs both an arm64 entry in `abilist` and a bridge library.
pub fn arm64_mode(abi: &str, abilist: &str, native_bridge: &str) -> &'static str {
    let lists_arm64 = abilist.split(',').any(|a| a.trim() == "arm64-v8a");
    if abi.starts_with("arm64") || abi.starts_with("armv8") {
        "native"
    } else if lists_arm64 && !native_bridge.trim().is_empty() {
        "translated"
    } else {
        "unsupported"
    }
}

pub fn devices() -> Vec<DeviceInfo> {
    let path = adb_path();
    let out = match Command::new(&path)
        .arg("devices")
        .stdin(Stdio::null())
        .output()
    {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let serial = parts.next()?.to_string();
            let state = parts.next().unwrap_or("unknown").to_string();
            Some(DeviceInfo { serial, state })
        })
        .collect()
}

/// Start the adb server once so the first real command does not pay for it.
pub fn warm_server() {
    let path = adb_path();
    if path.is_file() {
        let _ = Command::new(&path)
            .arg("start-server")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_targets_with_default_port() {
        assert_eq!(normalize_target("192.168.1.20"), "192.168.1.20:5555");
        assert_eq!(normalize_target("phone:5556"), "phone:5556");
        assert_eq!(normalize_target("emulator-5554"), "emulator-5554");
    }

    #[test]
    fn bare_ports_become_tcp_specs() {
        assert_eq!(socket_spec("8080"), "tcp:8080");
        assert_eq!(socket_spec("tcp:8080"), "tcp:8080");
        assert_eq!(socket_spec("localabstract:foo"), "localabstract:foo");
        assert_eq!(socket_spec(""), "");
    }

    #[test]
    fn parses_emulator_serials_only() {
        assert_eq!(parse_emulator_port("emulator-5554"), Some(5554));
        assert_eq!(parse_emulator_port("192.168.1.20:5555"), None);
        assert_eq!(parse_emulator_port("R58M12345"), None);
    }

    #[test]
    fn host_arch_is_known() {
        assert!(!host_arch().is_empty());
    }

    #[test]
    fn arm64_mode_needs_both_abilist_and_bridge_for_translation() {
        assert_eq!(arm64_mode("arm64-v8a", "arm64-v8a,armeabi-v7a", ""), "native");
        assert_eq!(
            arm64_mode("x86_64", "x86_64,arm64-v8a", "libndk_translation.so"),
            "translated"
        );
        assert_eq!(
            arm64_mode("x86_64", "x86_64,arm64-v8a", "libhoudini.so"),
            "translated"
        );
        assert_eq!(arm64_mode("x86_64", "x86_64,x86", ""), "unsupported");
        // An abilist alone is not enough: without a bridge the guest cannot run it.
        assert_eq!(
            arm64_mode("x86_64", "x86_64,arm64-v8a", ""),
            "unsupported"
        );
    }

    #[test]
    fn props_survive_empty_values() {
        let p = Props::parse("R=\nS=35\nA=x86_64\nL=x86_64,arm64-v8a\nB=libndk_translation.so\nC=1");
        assert_eq!(p.release, "");
        assert_eq!(p.sdk, "35");
        assert_eq!(p.abi, "x86_64");
        assert_eq!(p.abilist, "x86_64,arm64-v8a");
        assert_eq!(p.native_bridge, "libndk_translation.so");
        assert_eq!(p.boot_completed, "1");
    }

    #[test]
    fn liveness_probes_get_short_timeouts() {
        for args in [
            vec!["get-state"],
            vec!["getprop", "sys.boot_completed"],
            vec!["pidof", "system_server"],
            vec!["devices"],
        ] {
            assert_eq!(
                Adb::default_timeout(&args).as_secs(),
                30,
                "args: {args:?}"
            );
        }
    }

    #[test]
    fn shell_liveness_probes_are_short_but_capture_is_not() {
        assert_eq!(
            Adb::default_timeout(&["shell", "getprop sys.boot_completed"]).as_secs(),
            30
        );
        assert_eq!(
            Adb::default_timeout(&["shell", "pidof", "com.example"]).as_secs(),
            30
        );
        assert_eq!(
            Adb::default_timeout(&["shell", "pm path com.example"]).as_secs(),
            30
        );
        assert_eq!(
            Adb::default_timeout(&["shell", "screencap -p /sdcard/x.png"]).as_secs(),
            120
        );
        assert_eq!(
            Adb::default_timeout(&["shell", "ls /sdcard"]).as_secs(),
            1800
        );
    }

    #[test]
    fn slow_operations_get_a_high_ceiling() {
        assert_eq!(Adb::default_timeout(&["install", "app.apk"]).as_secs(), 1800);
        assert_eq!(Adb::default_timeout(&["pull", "/sdcard/a"]).as_secs(), 1800);
        assert_eq!(Adb::default_timeout(&["emu", "kill"]).as_secs(), 120);
        assert_eq!(
            Adb::default_timeout(&["shell", "screencap -p /sdcard/x.png"]).as_secs(),
            120
        );
        assert_eq!(Adb::default_timeout(&["shell", "uiautomator dump"]).as_secs(), 120);
    }
}
