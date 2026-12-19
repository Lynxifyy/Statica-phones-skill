use std::io::Write;
use std::path::{Path, PathBuf};

pub fn log(msg: &str) {
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "statica: {msg}");
}

pub fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn jstr(s: &str) -> String {
    format!("\"{}\"", json_escape(s))
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
}

pub fn sdk_root() -> PathBuf {
    if let Some(v) = std::env::var_os("ANDROID_HOME") {
        return PathBuf::from(v);
    }
    if let Some(v) = std::env::var_os("ANDROID_SDK_ROOT") {
        return PathBuf::from(v);
    }
    home().join(".statica/sdk")
}

pub fn state_dir() -> PathBuf {
    std::env::var_os("STATICA_STATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".statica/run"))
}

pub fn ensure_dir(p: &Path) -> Result<(), String> {
    std::fs::create_dir_all(p).map_err(|e| format!("cannot create {}: {e}", p.display()))
}

pub fn read_trim(path: &Path) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn write_atomic(path: &Path, body: &str) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, body).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("rename {}: {e}", path.display()))
}

pub fn median(mut v: Vec<f64>) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    v[v.len() / 2]
}

pub fn mean(v: &[f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.iter().sum::<f64>() / v.len() as f64
}

pub fn min_of(v: &[f64]) -> f64 {
    v.iter().cloned().fold(f64::INFINITY, f64::min)
}

pub fn max_of(v: &[f64]) -> f64 {
    v.iter().cloned().fold(f64::NEG_INFINITY, f64::max)
}

pub fn human_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut f = n as f64;
    let mut i = 0;
    while f >= 1024.0 && i < U.len() - 1 {
        f /= 1024.0;
        i += 1;
    }
    format!("{f:.1}{}", U[i])
}

pub fn which(bin: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(bin);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// Locate a JDK: JAVA_HOME first, then PATH, then a JDK unpacked beside the SDK.
pub fn java_home() -> Option<PathBuf> {
    if let Some(h) = std::env::var_os("JAVA_HOME") {
        let p = PathBuf::from(h);
        if p.join("bin/java").is_file() {
            return Some(p);
        }
    }
    if let Some(j) = which("java") {
        if let Some(bin) = j.parent() {
            if let Some(root) = bin.parent() {
                return Some(root.to_path_buf());
            }
        }
    }
    let local = sdk_root().join("../jdk");
    if let Ok(entries) = std::fs::read_dir(&local) {
        for e in entries.flatten() {
            let p = e.path();
            if p.join("bin/java").is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Filesystem type for `path`, using the longest matching `/proc/mounts` entry.
pub fn fs_type(path: &Path) -> Option<String> {
    let canon = path.canonicalize().ok()?;
    let mounts = std::fs::read_to_string("/proc/mounts").ok()?;
    let mut best: Option<(usize, String)> = None;
    for line in mounts.lines() {
        let mut it = line.split_whitespace();
        let (Some(_dev), Some(mp), Some(fstype)) = (it.next(), it.next(), it.next()) else {
            continue;
        };
        let mp = mp.replace("\\040", " ");
        if canon.starts_with(Path::new(&mp)) && best.as_ref().map_or(true, |(len, _)| mp.len() > *len) {
            best = Some((mp.len(), fstype.to_string()));
        }
    }
    best.map(|(_, t)| t)
}

/// overlayfs/aufs cannot host the emulator's quick-boot snapshot (`Length
/// mismatch ... device 'ram'`), so callers must cold-boot instead.
pub fn snapshot_fs_ok(fstype: &str) -> bool {
    !matches!(fstype, "overlay" | "overlayfs" | "aufs")
}

pub fn snapshots_supported_at(path: &Path) -> bool {
    fs_type(path)
        .map(|t| snapshot_fs_ok(&t))
        .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_filesystems_are_not_snapshot_safe() {
        assert!(!snapshot_fs_ok("overlay"));
        assert!(!snapshot_fs_ok("overlayfs"));
        assert!(!snapshot_fs_ok("aufs"));
        assert!(snapshot_fs_ok("ext4"));
        assert!(snapshot_fs_ok("tmpfs"));
    }
}
