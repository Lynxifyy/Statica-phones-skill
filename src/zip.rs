//! Minimal ZIP central-directory reader: entry names only, no decompression.
//! Enough to inspect an APK's `lib/<abi>/` contents without a zip crate.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const EOCD: &[u8; 4] = b"PK\x05\x06";
const CENTRAL: &[u8; 4] = b"PK\x01\x02";

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn find_eocd(data: &[u8]) -> Option<usize> {
    if data.len() < 22 {
        return None;
    }
    let last = data.len() - 22;
    let first = last.saturating_sub(65_535);
    (first..=last).rev().find(|&i| &data[i..i + 4] == EOCD)
}

pub fn entries(path: &Path) -> Result<Vec<String>, String> {
    let mut file = fs::File::open(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let len = file
        .metadata()
        .map_err(|e| format!("stat {}: {e}", path.display()))?
        .len();
    if len < 22 {
        return Err(format!("{} is not a zip", path.display()));
    }
    // Read only the EOCD tail and the central directory: a 2 GB game APK must
    // not be loaded into RAM just to list `lib/`.
    let tail_len = len.min(22 + 65_535) as usize;
    let mut tail = vec![0u8; tail_len];
    file.seek(SeekFrom::Start(len - tail_len as u64))
        .map_err(|e| format!("seek {}: {e}", path.display()))?;
    file.read_exact(&mut tail)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    let pos = find_eocd(&tail).ok_or_else(|| format!("{} is not a zip", path.display()))?;
    let count = u16_at(&tail, pos + 10).ok_or("truncated zip directory")? as usize;
    if count == u16::MAX as usize {
        return Err("zip64 archives are not supported".into());
    }
    let cd_size = u32_at(&tail, pos + 12).ok_or("truncated zip directory")? as usize;
    let cd_off = u32_at(&tail, pos + 16).ok_or("truncated zip directory")? as usize;
    if cd_size > 512 * 1024 * 1024 || cd_off as u64 + cd_size as u64 > len {
        return Err("corrupt zip central directory".into());
    }
    let mut data = vec![0u8; cd_size];
    file.seek(SeekFrom::Start(cd_off as u64))
        .map_err(|e| format!("seek {}: {e}", path.display()))?;
    file.read_exact(&mut data)
        .map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut off = 0usize;
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        if data.get(off..off + 4) != Some(&CENTRAL[..]) {
            return Err("corrupt zip central directory".into());
        }
        let name_len = u16_at(&data, off + 28).ok_or("truncated zip entry")? as usize;
        let extra_len = u16_at(&data, off + 30).ok_or("truncated zip entry")? as usize;
        let comment_len = u16_at(&data, off + 32).ok_or("truncated zip entry")? as usize;
        let start = off + 46;
        let raw = data
            .get(start..start + name_len)
            .ok_or("truncated zip entry name")?;
        names.push(String::from_utf8_lossy(raw).to_string());
        off = start + name_len + extra_len + comment_len;
    }
    Ok(names)
}

/// ABI directories that contain at least one `.so`, e.g. `arm64-v8a`.
pub fn lib_abis(entries: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in entries {
        let mut parts = name.split('/');
        if parts.next() != Some("lib") {
            continue;
        }
        let Some(abi) = parts.next() else { continue };
        let rest = parts.collect::<Vec<_>>().join("/");
        if abi.is_empty() || !rest.ends_with(".so") {
            continue;
        }
        if !out.iter().any(|a| a == abi) {
            out.push(abi.to_string());
        }
    }
    out
}

/// Injection/preloader sidecars that are known to break under ARM translation.
pub fn risk_signals(entries: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for name in entries {
        let lower = name.to_ascii_lowercase();
        if !(lower.ends_with(".so") || lower.ends_with(".jar")) {
            continue;
        }
        let risky = lower.contains("frida")
            || lower.contains("gadget")
            || lower.ends_with(".config.so")
            || lower.contains("xposed")
            || lower.contains("substrate");
        if risky {
            out.push(name.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_zip(names: &[&str]) -> Vec<u8> {
        build_zip_padded(names, 0)
    }

    fn build_zip_padded(names: &[&str], pad: usize) -> Vec<u8> {
        let mut body = Vec::new();
        let mut central = Vec::new();
        for name in names {
            let name = name.as_bytes();
            let off = body.len() as u32;
            body.extend_from_slice(b"PK\x03\x04");
            for v in [20u16, 0, 0, 0, 0] {
                body.extend_from_slice(&v.to_le_bytes());
            }
            for v in [0u32, 0, 0] {
                body.extend_from_slice(&v.to_le_bytes());
            }
            body.extend_from_slice(&(name.len() as u16).to_le_bytes());
            body.extend_from_slice(&0u16.to_le_bytes());
            body.extend_from_slice(name);

            central.extend_from_slice(CENTRAL);
            for v in [20u16, 20, 0, 0, 0, 0] {
                central.extend_from_slice(&v.to_le_bytes());
            }
            for v in [0u32, 0, 0] {
                central.extend_from_slice(&v.to_le_bytes());
            }
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            for v in [0u16, 0, 0, 0] {
                central.extend_from_slice(&v.to_le_bytes());
            }
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&off.to_le_bytes());
            central.extend_from_slice(name);
        }
        body.resize(body.len() + pad, 0);
        let cd_off = body.len() as u32;
        body.extend_from_slice(&central);
        body.extend_from_slice(EOCD);
        for v in [0u16, 0, names.len() as u16, names.len() as u16] {
            body.extend_from_slice(&v.to_le_bytes());
        }
        body.extend_from_slice(&(central.len() as u32).to_le_bytes());
        body.extend_from_slice(&cd_off.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body
    }

    #[test]
    fn reads_entry_names_and_abis() {
        let dir = std::env::temp_dir().join(format!("statica-zip-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("app.apk");
        let names = [
            "AndroidManifest.xml",
            "lib/arm64-v8a/libgame.so",
            "lib/arm64-v8a/libgadget.config.so",
            "lib/x86_64/libgame.so",
            "assets/data.bin",
        ];
        fs::write(&path, build_zip(&names)).unwrap();
        let found = entries(&path).unwrap();
        assert_eq!(found, names);
        assert_eq!(lib_abis(&found), vec!["arm64-v8a", "x86_64"]);
        let risks = risk_signals(&found);
        assert_eq!(risks, vec!["lib/arm64-v8a/libgadget.config.so"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_directory_past_the_eocd_tail() {
        let dir = std::env::temp_dir().join(format!("statica-zip-big-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("big.apk");
        let names = ["lib/arm64-v8a/libbig.so"];
        fs::write(&path, build_zip_padded(&names, 200_000)).unwrap();
        let found = entries(&path).unwrap();
        assert_eq!(found, names);
        assert_eq!(lib_abis(&found), vec!["arm64-v8a"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_non_zip_input() {
        let dir = std::env::temp_dir().join(format!("statica-zip-bad-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("not.apk");
        fs::write(&path, b"plain text").unwrap();
        assert!(entries(&path).unwrap_err().contains("not a zip"));
        let _ = fs::remove_dir_all(&dir);
    }
}
