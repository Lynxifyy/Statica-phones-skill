use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use crate::adb_proto::{self, ProtoError};
use crate::util;

/// Batched property probe used by `props`; keep in sync with `Props::parse`.
pub const PROPS_CMD: &str = "echo R=$(getprop ro.build.version.release); \
     echo S=$(getprop ro.build.version.sdk); \
     echo A=$(getprop ro.product.cpu.abi); \
     echo L=$(getprop ro.product.cpu.abilist); \
     echo B=$(getprop ro.dalvik.vm.native.bridge); \
     echo C=$(getprop sys.boot_completed)";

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
                if native_shell_eligible(&sub) {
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
        let timeout = Self::timeout_for(args);
        if let Some(native) = self.native_request(args) {
            match native {
                Ok(bytes) => return Ok(ok_output(bytes)),
                // A server we cannot reach or that speaks the wrong protocol
                // is exactly what the binary fallback is for.
                Err(e) if e.should_fallback() => {}
                Err(e)
                    if matches!(e, ProtoError::Service(_))
                        && args.first() == Some(&"exec-out") => {}
                Err(e) => return Err(format!("adb {} via tcp: {e}", args.join(" "))),
            }
        }
        self.output_subprocess_timeout(args, timeout)
    }

    /// Always spawn the `adb` binary. Used as the fallback and by `bench` so
    /// both transports can be measured under identical framing.
    pub fn output_subprocess(&self, args: &[&str]) -> Result<Output, String> {
        let timeout = Self::timeout_for(args);
        self.output_subprocess_timeout(args, timeout)
    }

    fn timeout_for(args: &[&str]) -> Duration {
        std::env::var("STATICA_ADB_TIMEOUT")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(Duration::from_secs)
            .unwrap_or_else(|| Self::default_timeout(args))
    }

    /// Services safe to run through the smart socket. Installs, pushes,
    /// pulls, logcat streams and PTYs stay on the binary.
    fn native_request(&self, args: &[&str]) -> Option<Result<Vec<u8>, ProtoError>> {
        if std::env::var("STATICA_NO_TCP").ok().as_deref() == Some("1") {
            return None;
        }
        let timeout = Self::timeout_for(args);
        match args {
            ["get-state"] => Some(
                adb_proto::get_state(&self.serial, timeout).map(String::into_bytes),
            ),
            ["shell", cmd] if native_shell_eligible(cmd) => {
                Some(adb_proto::shell(&self.serial, cmd, timeout))
            }
            ["exec-out", rest @ ..] if !rest.is_empty() => {
                Some(adb_proto::exec(&self.serial, &rest.join(" "), timeout))
            }
            _ => None,
        }
    }

    fn output_subprocess_timeout(&self, args: &[&str], timeout: Duration) -> Result<Output, String> {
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

    /// Run a multi-line shell script in one `shell:` invocation (one process
    /// on the fallback path) and return its exit status and merged output.
    pub fn shell_script(
        &self,
        script: &str,
        timeout: Duration,
    ) -> Result<(i32, String), String> {
        let marker = "__STATICA_BATCH_DONE__:";
        let body = format!("{script}\nprintf '\\n{marker}%s\\n' \"$?\"\n");
        let cmd = format!("sh -c {}", sh_single_quote(&body));
        let bytes = if std::env::var("STATICA_NO_TCP").ok().as_deref() != Some("1") {
            match adb_proto::shell(&self.serial, &cmd, timeout) {
                Ok(b) => b,
                Err(e) if e.should_fallback() => {
                    self.output_subprocess_timeout(&["shell", &cmd], timeout)?
                        .stdout
                }
                Err(e) => return Err(format!("adb shell script via tcp: {e}")),
            }
        } else {
            self.output_subprocess_timeout(&["shell", &cmd], timeout)?
                .stdout
        };
        Ok(parse_script_reply(&String::from_utf8_lossy(&bytes)))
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

    /// Raw adb device state, including `offline` and `unauthorized`.
    /// `get-state` exits non-zero while offline, but the message still says so.
    pub fn state(&self) -> Option<String> {
        let text = match self.output(&["get-state"]) {
            Ok(o) => format!(
                "{}\n{}",
                String::from_utf8_lossy(&o.stdout),
                String::from_utf8_lossy(&o.stderr)
            ),
            Err(e) => e,
        };
        parse_state(&text).map(str::to_string)
    }

    fn host_command_timeout(&self, args: &[&str], timeout: Duration) -> Result<(), String> {
        let mut child = Command::new(&self.path)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("adb {}: {e}", args.join(" ")))?;
        let started = Instant::now();
        loop {
            if let Some(status) = child
                .try_wait()
                .map_err(|e| format!("adb {}: {e}", args.join(" ")))?
            {
                let mut err = String::new();
                if let Some(mut stderr) = child.stderr.take() {
                    let _ = stderr.read_to_string(&mut err);
                }
                if status.success() {
                    return Ok(());
                }
                return Err(format!(
                    "adb {} failed: {}",
                    args.join(" "),
                    if err.trim().is_empty() {
                        status.to_string()
                    } else {
                        err.trim().to_string()
                    }
                ));
            }
            if started.elapsed() > timeout {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "adb {} timed out after {}s",
                    args.join(" "),
                    timeout.as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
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
        Props::parse(&self.sh_try(PROPS_CMD).unwrap_or_default())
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

/// Shell commands cheap enough to run without spawning `adb`.
fn sh_single_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn parse_script_reply(text: &str) -> (i32, String) {
    let marker = "__STATICA_BATCH_DONE__:";
    match text.rfind(marker) {
        Some(pos) => {
            let after = &text[pos + marker.len()..];
            let code = after
                .lines()
                .next()
                .unwrap_or("1")
                .trim()
                .parse::<i32>()
                .unwrap_or(1);
            (
                code,
                text[..pos]
                    .trim_end_matches(['\n', '\r'])
                    .to_string(),
            )
        }
        None => (1, text.trim_end_matches(['\n', '\r']).to_string()),
    }
}

fn native_shell_eligible(cmd: &str) -> bool {
    let cmd = cmd.trim_start();
    cmd.starts_with("getprop")
        || cmd.starts_with("pidof ")
        || cmd.starts_with("pm path ")
        || cmd.starts_with("echo R=$(getprop")
}

fn parse_device_list(text: &str) -> Vec<DeviceInfo> {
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

#[cfg(unix)]
fn ok_output(stdout: Vec<u8>) -> Output {
    use std::os::unix::process::ExitStatusExt;
    Output {
        status: std::process::ExitStatus::from_raw(0),
        stdout,
        stderr: Vec::new(),
    }
}

// ---------------------------------------------------------------- offline recovery

fn parse_state(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("offline") {
        Some("offline")
    } else if lower.contains("unauthorized") {
        Some("unauthorized")
    } else if lower.lines().any(|l| l.trim() == "device") {
        Some("device")
    } else if lower.contains("bootloader") {
        Some("bootloader")
    } else if lower.contains("recovery") {
        Some("recovery")
    } else if lower.contains("sideload") {
        Some("sideload")
    } else {
        None
    }
}

fn wait_for_device<S, W>(state: &mut S, wait: &mut W) -> bool
where
    S: FnMut() -> Option<String>,
    W: FnMut(Duration),
{
    for _ in 0..24 {
        if state().as_deref() == Some("device") {
            return true;
        }
        wait(Duration::from_millis(500));
    }
    false
}

/// State machine behind [`recover_offline`], injectable so tests do not need
/// a running adb server. A healthy device is a no-op; an offline device is
/// reconnected first, and only a still-offline device restarts the server.
fn recover_offline_with<S, R, W>(
    mut state: S,
    mut run: R,
    mut wait: W,
) -> Result<bool, String>
where
    S: FnMut() -> Option<String>,
    R: FnMut(&[&str], Duration) -> Result<(), String>,
    W: FnMut(Duration),
{
    if state().as_deref() != Some("offline") {
        return Ok(false);
    }
    run(&["reconnect", "offline"], Duration::from_secs(10))?;
    if wait_for_device(&mut state, &mut wait) {
        return Ok(true);
    }
    run(&["kill-server"], Duration::from_secs(15))?;
    run(&["start-server"], Duration::from_secs(20))?;
    if wait_for_device(&mut state, &mut wait) {
        return Ok(true);
    }
    Err("adb device is still offline after `reconnect offline` and a server restart".to_string())
}

/// Recover a device stuck in `offline` after boot or after `adb connect`:
/// try the non-destructive `adb reconnect offline` first, then restart the
/// local adb server. Returns `Ok(false)` when the device was not offline.
pub fn recover_offline(serial: &str) -> Result<bool, String> {
    let adb = Adb::new(serial)?;
    let state = || adb.state();
    let run = |args: &[&str], timeout: Duration| adb.host_command_timeout(args, timeout);
    let wait = |d: Duration| std::thread::sleep(d);
    recover_offline_with(state, run, wait)
}

pub fn devices() -> Vec<DeviceInfo> {
    if std::env::var("STATICA_NO_TCP").ok().as_deref() != Some("1") {
        if let Ok(text) = adb_proto::host_devices(Duration::from_secs(5)) {
            let devices = parse_device_list(&text);
            if !devices.is_empty() || text.contains("attached") {
                return devices;
            }
        }
    }
    let path = adb_path();
    let out = match Command::new(&path)
        .arg("devices")
        .stdin(Stdio::null())
        .output()
    {
        Ok(o) => o,
        Err(_) => return Vec::new(),
    };
    parse_device_list(&String::from_utf8_lossy(&out.stdout))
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
    fn adb_state_parser_distinguishes_offline_from_booting() {
        assert_eq!(parse_state("device\n"), Some("device"));
        assert_eq!(parse_state("error: device offline"), Some("offline"));
        assert_eq!(parse_state("error: device unauthorized"), Some("unauthorized"));
        assert_eq!(parse_state("error: device 'emulator-5554' not found"), None);
    }

    #[test]
    fn healthy_device_does_not_restart_adb() {
        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let recovered = recover_offline_with(
            || Some("device".to_string()),
            |args, _| {
                calls.borrow_mut().push(args.join(" "));
                Ok(())
            },
            |_| {},
        )
        .unwrap();
        assert!(!recovered);
        assert!(calls.borrow().is_empty());
    }

    #[test]
    fn reconnect_alone_recovers_transient_offline() {
        let reconnected = std::cell::Cell::new(false);
        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let recovered = recover_offline_with(
            || {
                Some(if reconnected.get() { "device" } else { "offline" }.to_string())
            },
            |args, _| {
                calls.borrow_mut().push(args.join(" "));
                if args == ["reconnect", "offline"] {
                    reconnected.set(true);
                }
                Ok(())
            },
            |_| {},
        )
        .unwrap();
        assert!(recovered);
        assert_eq!(*calls.borrow(), vec!["reconnect offline"]);
    }

    #[test]
    fn repeated_offline_reconnects_before_restarting_the_server() {
        let server_started = std::cell::Cell::new(false);
        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let recovered = recover_offline_with(
            || {
                Some(if server_started.get() { "device" } else { "offline" }.to_string())
            },
            |args, _| {
                calls.borrow_mut().push(args.join(" "));
                if args == ["start-server"] {
                    server_started.set(true);
                }
                Ok(())
            },
            |_| {},
        )
        .unwrap();
        assert!(recovered);
        assert_eq!(
            *calls.borrow(),
            vec!["reconnect offline", "kill-server", "start-server"]
        );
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
    fn script_reply_quotes_and_parses_exit_status() {
        assert_eq!(sh_single_quote("echo it's fine"), "'echo it'\\''s fine'");
        assert_eq!(
            parse_script_reply("noise\n__STATICA_BATCH_DONE__:0\n"),
            (0, "noise".to_string())
        );
        assert_eq!(
            parse_script_reply("boom\n__STATICA_BATCH_DONE__:7\n"),
            (7, "boom".to_string())
        );
        assert_eq!(parse_script_reply("no marker").0, 1);
    }

    #[test]
    fn only_cheap_shell_probes_use_the_socket() {
        for cmd in [
            "getprop sys.boot_completed",
            "pidof com.example.app",
            "pm path com.example.app",
            PROPS_CMD,
        ] {
            assert!(native_shell_eligible(cmd), "{cmd}");
        }
        for cmd in [
            "dumpsys window",
            "am start -n a/b",
            "uiautomator dump /sdcard/x.xml",
            "logcat -d",
        ] {
            assert!(!native_shell_eligible(cmd), "{cmd}");
        }
    }

    #[test]
    fn device_list_parses_states_and_ignores_the_header() {
        let rows = parse_device_list(
            "List of devices attached\nemulator-5554\tdevice\n192.168.1.9:5555\toffline\n",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].serial, "emulator-5554");
        assert_eq!(rows[0].state, "device");
        assert_eq!(rows[1].state, "offline");
    }

    #[test]
    fn closed_socket_falls_back_to_the_binary() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        std::env::set_var("ADB_SERVER_SOCKET", format!("tcp:127.0.0.1:{port}"));
        let adb = Adb {
            serial: "emulator-5554".into(),
            path: PathBuf::from("/bin/true"),
        };
        let out = adb.output(&["get-state"]);
        std::env::remove_var("ADB_SERVER_SOCKET");
        assert!(out.is_ok(), "{out:?}");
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
