use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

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

/// Write `body` to `path` via a uniquely named sibling temp file, then rename.
/// The temp name keeps the original extension and adds pid + a process-wide
/// counter so concurrent writers never clobber each other's staging file.
pub fn write_atomic(path: &Path, body: &str) -> Result<(), String> {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let mut name = path.file_name().map(|n| n.to_owned()).unwrap_or_default();
    name.push(format!(".tmp.{pid}.{seq}"));
    let tmp = path.with_file_name(name);
    std::fs::write(&tmp, body).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("rename {}: {e}", path.display())
    })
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

/// Snapshot support for the filesystem that will hold `path`. `path` may not
/// exist yet, so resolve the nearest existing ancestor before asking
/// `/proc/mounts` (an unresolvable path must not be reported as supported).
pub fn snapshots_supported_at(path: &Path) -> bool {
    let mut probe = path;
    let existing = loop {
        if probe.exists() {
            break Some(probe);
        }
        match probe.parent() {
            Some(parent) if parent != probe => probe = parent,
            _ => break None,
        }
    };
    match existing.and_then(fs_type) {
        Some(t) => snapshot_fs_ok(&t),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_preserves_extension_and_leaves_no_temp() {
        let dir = std::env::temp_dir().join(format!("statica-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("config.ini");
        write_atomic(&f, "a=1\n").unwrap();
        write_atomic(&f, "a=2\n").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "a=2\n");
        let temp_left: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(temp_left.is_empty(), "temp files left behind: {temp_left:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn snapshots_supported_resolves_missing_ancestor() {
        let dir = std::env::temp_dir();
        let missing = dir.join("statica-missing-dir").join("nested").join("snap");
        let expected = fs_type(&dir).map(|t| snapshot_fs_ok(&t)).unwrap_or(false);
        assert_eq!(snapshots_supported_at(&missing), expected);
    }

    #[test]
    fn overlay_filesystems_are_not_snapshot_safe() {
        assert!(!snapshot_fs_ok("overlay"));
        assert!(!snapshot_fs_ok("overlayfs"));
        assert!(!snapshot_fs_ok("aufs"));
        assert!(snapshot_fs_ok("ext4"));
        assert!(snapshot_fs_ok("tmpfs"));
    }

    #[test]
    fn json_strings_stay_parseable() {
        assert_eq!(jstr("plain"), "\"plain\"");
        assert_eq!(jstr("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(jstr("line\nnext\r\tend"), "\"line\\nnext\\r\\tend\"");
        assert_eq!(jstr("\u{1}"), "\"\\u0001\"");
        // UTF-8 passes through unchanged; JSON parsers accept it.
        assert_eq!(jstr("héllo 世界"), "\"héllo 世界\"");
    }
}
