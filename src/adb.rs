use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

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

    pub fn output(&self, args: &[&str]) -> Result<Output, String> {
        let mut c = self.base();
        c.args(args).stdin(Stdio::null());
        c.output().map_err(|e| format!("adb {}: {e}", args.join(" ")))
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

    pub fn alive(&self) -> bool {
        self.try_out(&["get-state"]).as_deref() == Some("device")
    }

    pub fn booted(&self) -> bool {
        self.sh_try("getprop sys.boot_completed").as_deref() == Some("1")
    }

    pub fn pid_of(&self, pkg: &str) -> Option<String> {
        self.sh_try(&format!("pidof {pkg}"))
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.split_whitespace().next().unwrap_or("").to_string())
            .filter(|s| !s.is_empty())
    }

    /// All key props in one adb round-trip instead of four.
    pub fn props(&self) -> Props {
        let raw = self
            .sh_try("getprop ro.build.version.release; getprop ro.build.version.sdk; getprop ro.product.cpu.abi; getprop ro.product.cpu.abilist; getprop sys.boot_completed")
            .unwrap_or_default();
        let mut it = raw.lines().map(|l| l.trim().to_string());
        Props {
            release: it.next().unwrap_or_default(),
            sdk: it.next().unwrap_or_default(),
            abi: it.next().unwrap_or_default(),
            abilist: it.next().unwrap_or_default(),
            boot_completed: it.next().unwrap_or_default(),
        }
    }
}

pub struct Props {
    pub release: String,
    pub sdk: String,
    pub abi: String,
    pub abilist: String,
    pub boot_completed: String,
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
