use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::adb::{self, Adb};
use crate::avd::{self, Guest};
use crate::ui;
use crate::util::{self, jstr, log};

pub struct Ctx {
    pub serial: String,
    pub port: u16,
    pub json: bool,
}

impl Ctx {
    pub fn adb(&self) -> Result<Adb, String> {
        Adb::new(&self.serial)
    }

    pub fn emit(&self, human: &str, json: &str) {
        if self.json {
            println!("{json}");
        } else if !human.is_empty() {
            println!("{human}");
        }
    }
}

pub struct UpOpts {
    pub api: Option<u32>,
    pub image: Option<String>,
    pub abi: Option<String>,
    pub port: Option<u16>,
    pub memory: u32,
    pub cores: u32,
    pub timeout: u64,
    pub snapshot: bool,
    pub wipe: bool,
}

pub fn up(ctx: &Ctx, o: &UpOpts) -> Result<(), String> {
    let g = Guest::new(o.api, o.image.clone(), o.abi.clone(), o.port);
    if let Ok(adb) = Adb::new(&g.serial()) {
        if adb.alive() && adb.booted() {
            log(&format!("{} already booted", g.serial()));
            ctx.emit(
                &g.serial(),
                &format!("{{\"serial\":{},\"booted\":true,\"reused\":true}}", jstr(&g.serial())),
            );
            return Ok(());
        }
    }
    avd::ensure_avd(&g)?;
    adb::warm_server();
    let snapshot_ready = o.snapshot && g.snapshot_dir().is_dir();
    if snapshot_ready {
        log("loading quickboot snapshot");
    }
    let started = Instant::now();
    avd::launch(
        &g,
        o.memory,
        o.cores,
        if snapshot_ready { Some(avd::SNAPSHOT_NAME) } else { None },
        o.wipe,
    )?;
    let adb = Adb::new(&g.serial())?;
    let secs = avd::wait_boot(&adb, Duration::from_secs(o.timeout), g.port)?;
    avd::configure(&adb);
    if o.snapshot {
        if avd::save_snapshot(&adb).is_ok() {
            log("quickboot snapshot saved");
        }
    }
    let props = adb.props();
    let display = screen_stats(&adb);
    if let Some(d) = &display {
        if !d.live() {
            log(&format!(
                "warning: display is uniform ({}x{}, {} byte values); rendering failed, try `statica down` then `statica up`",
                d.width, d.height, d.unique
            ));
        }
    }
    log(&format!(
        "booted in {secs}s (Android {} / API {})",
        props.release, props.sdk
    ));
    ctx.emit(
        &g.serial(),
        &format!(
            "{{\"serial\":{},\"booted\":true,\"reused\":false,\"boot_seconds\":{},\"wall_seconds\":{},\"android\":{},\"sdk\":{},\"abi\":{},\"snapshot\":{},\"display_live\":{}}}",
            jstr(&g.serial()),
            secs,
            started.elapsed().as_secs(),
            jstr(&props.release),
            jstr(&props.sdk),
            jstr(&props.abi),
            snapshot_ready,
            display.as_ref().map(|d| d.live()).unwrap_or(false)
        ),
    );
    Ok(())
}

pub fn down(ctx: &Ctx, all: bool) -> Result<(), String> {
    if all {
        let mut stopped = Vec::new();
        for d in adb::devices() {
            if let Some(port) = d.serial.strip_prefix("emulator-").and_then(|p| p.parse().ok()) {
                if avd::stop(port) {
                    stopped.push(d.serial);
                }
            }
        }
        log(&format!("stopped {} emulator(s)", stopped.len()));
        ctx.emit("", &format!("{{\"stopped\":{}}}", stopped.len()));
        return Ok(());
    }
    let ok = avd::stop(ctx.port);
    if ok {
        log(&format!("stopped emulator-{}", ctx.port));
    } else {
        log("no emulator to stop");
    }
    ctx.emit("", &format!("{{\"stopped\":{ok}}}"));
    Ok(())
}

pub fn status(ctx: &Ctx) -> Result<(), String> {
    let list = adb::devices();
    let mut rows = Vec::new();
    let mut json = Vec::new();
    for d in &list {
        let mut release = String::new();
        let mut sdk = String::new();
        let mut abi = String::new();
        let mut boot = String::new();
        if d.state == "device" {
            if let Ok(a) = Adb::new(&d.serial) {
                let p = a.props();
                release = p.release;
                sdk = p.sdk;
                abi = p.abi;
                boot = p.boot_completed;
            }
        }
        let booted = boot == "1";
        rows.push(format!(
            "{}  state={}  android={}  api={}  abi={}  booted={}",
            d.serial,
            d.state,
            if release.is_empty() { "-" } else { &release },
            if sdk.is_empty() { "-" } else { &sdk },
            if abi.is_empty() { "-" } else { &abi },
            booted
        ));
        json.push(format!(
            "{{\"serial\":{},\"state\":{},\"android\":{},\"sdk\":{},\"abi\":{},\"booted\":{}}}",
            jstr(&d.serial),
            jstr(&d.state),
            jstr(&release),
            jstr(&sdk),
            jstr(&abi),
            booted
        ));
    }
    if rows.is_empty() {
        rows.push("no devices".to_string());
    }
    ctx.emit(&rows.join("\n"), &format!("{{\"devices\":[{}]}}", json.join(",")));
    Ok(())
}

pub fn wait(ctx: &Ctx, timeout: u64) -> Result<(), String> {
    let adb = ctx.adb()?;
    let secs = avd::wait_boot(&adb, Duration::from_secs(timeout), ctx.port)?;
    avd::configure(&adb);
    log(&format!("booted in {secs}s"));
    ctx.emit("", &format!("{{\"booted\":true,\"seconds\":{secs}}}"));
    Ok(())
}

fn collect_apks(paths: &[String]) -> Result<Vec<PathBuf>, String> {
    let mut apks = Vec::new();
    for p in paths {
        let path = PathBuf::from(p);
        if path.is_dir() {
            let mut found: Vec<PathBuf> = fs::read_dir(&path)
                .map_err(|e| format!("read {}: {e}", path.display()))?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().map(|e| e == "apk").unwrap_or(false))
                .collect();
            found.sort();
            if found.is_empty() {
                return Err(format!("no .apk files in {}", path.display()));
            }
            apks.extend(found);
        } else if path.is_file() {
            apks.push(path);
        } else {
            return Err(format!("{} does not exist", path.display()));
        }
    }
    Ok(apks)
}

/// Replace a pre-installed system/product app (e.g. YouTube) whose signature
/// cannot match the update. Root + remount the writable system partition, drop
/// the partition's copy, then let `pm install` take over as a user app.
fn replace_system_apk(adb: &Adb, pkg: &str, refs: &[&str]) -> Result<String, String> {
    log("replace-system: rooting and remounting /system + /product");
    let _ = adb.out(&["root"]);
    std::thread::sleep(Duration::from_millis(900));
    match adb.out(&["remount"]) {
        Ok(o) if o.contains("succeeded") || o.contains("remount succeeded") => {}
        Ok(o) if o.contains("already") => {}
        Ok(o) if o.is_empty() => {}
        Ok(o) => {
            return Err(format!(
                "remount failed ({o}); boot the emulator with -writable-system (or use a userdebug/google image) so --replace-system can work"
            ))
        }
        Err(e) => {
            return Err(format!(
                "remount failed ({e}); boot the emulator with -writable-system (or use a userdebug/google image) so --replace-system can work"
            ))
        }
    }
    let paths = adb.sh_try(&format!("pm path {pkg}")).unwrap_or_default();
    let dir = paths
        .split_whitespace()
        .map(|s| s.strip_prefix("package:").unwrap_or(s).to_string())
        .find(|p| {
            ["/system", "/product", "/vendor", "/system_ext", "/odm"]
                .iter()
                .any(|base| p.starts_with(base))
        })
        .map(|p| Path::new(&p).parent().map(|d| d.to_string_lossy().to_string()))
        .flatten()
        .ok_or_else(|| {
            format!(
                "could not find a system/product path for {pkg} in `pm path` output: {paths}"
            )
        })?;
    let _ = adb.sh(&format!("am force-stop {pkg}"));
    let _ = adb.sh(&format!("rm -rf {}", shq(&dir)));
    std::thread::sleep(Duration::from_millis(600));
    match adb.out(refs) {
        Ok(o) if o.contains("Success") => Ok(o),
        Ok(o) => Err(format!(
            "install still failed after removing {dir}: {o} — reboot (`statica down` then `statica up`) and retry"
        )),
        Err(e) => Err(format!(
            "install failed after removing {dir}: {e} — reboot (`statica down` then `statica up`) and retry"
        )),
    }
}

pub fn install(ctx: &Ctx, paths: &[String], replace_system: bool) -> Result<(), String> {
    let adb = ctx.adb()?;
    let apks = collect_apks(paths)?;
    let started = Instant::now();
    let mut args: Vec<String> = vec!["install".into(), "-r".into(), "-g".into(), "-t".into()];
    if apks.len() > 1 {
        args[0] = "install-multiple".into();
    }
    for a in &apks {
        args.push(a.display().to_string());
    }
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let pkg = apks
        .first()
        .and_then(|p| apk_info(p).ok())
        .map(|i| i.package)
        .unwrap_or_default();
    let first = adb.out(&refs);
    let out = match first {
        Ok(o) if o.contains("Success") => o,
        Ok(_) if replace_system => replace_system_apk(&adb, &pkg, &refs)?,
        Ok(o) => return Err(format!("install failed: {o}")),
        Err(e) if e.contains("UPDATE_INCOMPATIBLE") && !pkg.is_empty() => {
            // A debug rebuild signed with another key cannot replace the installed copy.
            if replace_system {
                replace_system_apk(&adb, &pkg, &refs)?
            } else {
                log(&format!(
                    "signature mismatch for {pkg}: removing the installed copy (its data is lost) and retrying"
                ));
                let _ = adb.out(&["uninstall", &pkg]);
                adb.out(&refs)?
            }
        }
        Err(e) => return Err(format!("install failed: {e}")),
    };
    if !out.contains("Success") {
        return Err(format!("install failed: {out}"));
    }
    let ms = started.elapsed().as_millis();
    log(&format!("installed {} apk(s) in {ms}ms", apks.len()));
    ctx.emit(
        &format!("installed {}", apks.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(" ")),
        &format!(
            "{{\"installed\":{},\"package\":{},\"ms\":{}}}",
            apks.len(),
            jstr(&pkg),
            ms
        ),
    );
    Ok(())
}

pub fn uninstall(ctx: &Ctx, pkg: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.out(&["uninstall", pkg])?;
    ctx.emit(&format!("uninstalled {pkg}"), &format!("{{\"uninstalled\":{}}}", jstr(pkg)));
    Ok(())
}

pub fn clear(ctx: &Ctx, pkg: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let out = adb.sh(&format!("pm clear {pkg}"))?;
    ctx.emit(&out, &format!("{{\"cleared\":{},\"result\":{}}}", jstr(pkg), jstr(&out)));
    Ok(())
}

/// Parse on the host: toybox grep in the guest segfaults under TCG on some images.
fn resumed_activity(adb: &Adb) -> Option<String> {
    let dump = adb.sh_try("dumpsys activity activities")?;
    dump.lines()
        .find(|l| l.contains("topResumedActivity") || l.contains("mResumedActivity"))
        .map(|l| l.trim().to_string())
}

/// Single-quote a value for the device's /system/bin/sh so `$`, backticks and
/// quotes inside component names survive (e.g. `...Shell$HomeActivity`).
fn shq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn launch(ctx: &Ctx, pkg: &str, timeout: u64) -> Result<(), String> {
    let adb = ctx.adb()?;
    if !adb.alive() {
        return Err(format!("{} is not online; run `statica up`", ctx.serial));
    }
    let started = Instant::now();
    let component = adb
        .sh_try(&format!(
            "cmd package resolve-activity --brief {} 2>/dev/null | tail -n 1",
            shq(pkg)
        ))
        .filter(|c| c.contains('/') && !c.contains("No activity"));
    match &component {
        Some(c) => {
            adb.out(&["shell", "am", "start", "-W", "-n", &shq(c)])
                .map_err(|e| format!("am start {c}: {e}"))?;
        }
        None => {
            adb.out(&[
                "shell",
                "monkey",
                "-p",
                pkg,
                "-c",
                "android.intent.category.LAUNCHER",
                "1",
            ])
            .map_err(|e| format!("monkey launch: {e}"))?;
        }
    }
    let deadline = Instant::now() + Duration::from_secs(timeout);
    let mut resumed = None;
    while Instant::now() < deadline {
        if let Some(r) = resumed_activity(&adb) {
            if r.contains(pkg) {
                resumed = Some(r);
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    if dialog_visible(&focused_window(&adb)) {
        if dismiss_dialogs(&adb, 3) {
            log("dismissed a system dialog covering the app");
        }
    }
    let pid = adb.pid_of(pkg);
    let ms = started.elapsed().as_millis();
    match (&resumed, &pid) {
        (Some(r), _) => log(&format!("resumed in {ms}ms ({})", component.as_deref().unwrap_or(r))),
        (None, Some(_)) => log(&format!("process up after {ms}ms but no resumed activity yet")),
        (None, None) => return Err(format!("{pkg} did not start; check `statica logs --crash --pkg {pkg}`")),
    }
    ctx.emit(
        &format!("launched {pkg} (pid {})", pid.as_deref().unwrap_or("none")),
        &format!(
            "{{\"package\":{},\"component\":{},\"pid\":{},\"resumed\":{},\"ms\":{}}}",
            jstr(pkg),
            jstr(component.as_deref().unwrap_or("")),
            jstr(pid.as_deref().unwrap_or("")),
            jstr(resumed.as_deref().unwrap_or("")),
            ms
        ),
    );
    Ok(())
}

pub fn force_stop(ctx: &Ctx, pkg: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.sh(&format!("am force-stop {pkg}"))?;
    ctx.emit(&format!("stopped {pkg}"), &format!("{{\"stopped\":{}}}", jstr(pkg)));
    Ok(())
}

pub fn shot(ctx: &Ctx, out: &Path) -> Result<(), String> {
    let adb = ctx.adb()?;
    let mut last = String::new();
    for attempt in 0..6 {
        if attempt == 2 {
            let _ = adb.sh("am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS >/dev/null 2>&1");
        }
        match adb.exec_out(&["exec-out", "screencap", "-p"]) {
            Ok(bytes) if bytes.len() > 1024 && bytes.starts_with(&[0x89, b'P', b'N', b'G']) => {
                if let Some(dir) = out.parent() {
                    if !dir.as_os_str().is_empty() {
                        util::ensure_dir(dir)?;
                    }
                }
                fs::write(out, &bytes).map_err(|e| format!("write {}: {e}", out.display()))?;
                let bytes_len = bytes.len();
                ctx.emit(
                    &format!("{} ({})", out.display(), util::human_bytes(bytes_len as u64)),
                    &format!(
                        "{{\"file\":{},\"bytes\":{}}}",
                        jstr(&out.display().to_string()),
                        bytes_len
                    ),
                );
                return Ok(());
            }
            Ok(bytes) => last = format!("screencap returned {} bytes", bytes.len()),
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    Err(format!("screenshot failed: {last}"))
}

pub struct ScreenStats {
    pub width: u32,
    pub height: u32,
    pub unique: usize,
}

impl ScreenStats {
    pub fn live(&self) -> bool {
        self.unique >= 8
    }
}

/// Raw screencap keeps the pixel buffer uncompressed, so a byte histogram is a
/// cheap way to tell a rendered UI from a uniform (black) frame without a PNG decoder.
pub fn screen_stats(adb: &Adb) -> Option<ScreenStats> {
    let raw = adb.exec_out(&["exec-out", "screencap"]).ok()?;
    if raw.len() < 16 {
        return None;
    }
    let u32le = |i: usize| u32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
    let (width, height) = (u32le(0), u32le(4));
    let expected = (width as usize) * (height as usize) * 4;
    let header = raw.len().saturating_sub(expected);
    if header > 64 || header < 12 {
        return None;
    }
    let mut seen = [false; 256];
    for b in raw[header..].iter().step_by(97) {
        seen[*b as usize] = true;
    }
    Some(ScreenStats {
        width,
        height,
        unique: seen.iter().filter(|v| **v).count(),
    })
}

pub fn frames_rendered(adb: &Adb, pkg: &str) -> u64 {
    let cmd = if pkg.is_empty() {
        "dumpsys gfxinfo 2>/dev/null".to_string()
    } else {
        format!("dumpsys gfxinfo {pkg} 2>/dev/null")
    };
    let text = adb.sh_try(&cmd).unwrap_or_default();
    text.lines()
        .find_map(|l| l.trim().strip_prefix("Total frames rendered:"))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

/// Run `adb shell <cmd>` but abort it after `secs`. Returns whether it finished.
/// Prevents a hung guest tool (e.g. `uiautomator` on a huge accessibility tree)
/// from blocking the agent indefinitely.
fn shell_bounded(adb: &Adb, cmd: &str, secs: u64) -> bool {
    use std::sync::mpsc;
    let mut c = adb.base();
    c.arg("shell")
        .arg(cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = match c.spawn() {
        Ok(ch) => ch,
        Err(_) => return false,
    };
    let (tx, rx) = mpsc::channel();
    let id = child.id();
    std::thread::spawn(move || {
        let ok = child.wait_with_output().is_ok();
        let _ = tx.send(ok);
    });
    match rx.recv_timeout(Duration::from_secs(secs)) {
        Ok(v) => v,
        Err(_) => {
            let _ = Command::new("kill").arg("-9").arg(id.to_string()).status();
            let _ = rx.recv_timeout(Duration::from_secs(2));
            false
        }
    }
}

/// Dump the accessibility tree, bounded by `timeout`. Returns `(xml, truncated)`.
/// A truncated result means the dump never completed (the app's tree is huge);
/// callers can decide to surface whatever partial data exists.
pub fn ui_dump(adb: &Adb, timeout: Duration) -> Result<(String, bool), String> {
    let start = Instant::now();
    for attempt in 0..5 {
        if start.elapsed() >= timeout {
            break;
        }
        if attempt == 2 {
            let _ = adb.sh("am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS >/dev/null 2>&1");
        }
        let remain = timeout.saturating_sub(start.elapsed()).as_secs().max(2).min(45);
        shell_bounded(adb, "uiautomator dump /sdcard/statica-ui.xml >/dev/null 2>&1", remain);
        if let Ok(bytes) = adb.exec_out(&["exec-out", "cat", "/sdcard/statica-ui.xml"]) {
            let xml = String::from_utf8_lossy(&bytes).to_string();
            if xml.contains("<hierarchy") {
                return Ok((xml, false));
            }
        }
        std::thread::sleep(Duration::from_millis(600));
        if start.elapsed() >= timeout {
            break;
        }
    }
    Err(format!(
        "uiautomator produced no hierarchy within {:?}s; the app's tree is likely huge — rerun with --timeout N or --partial",
        timeout.as_secs()
    ))
}

pub fn focused_window(adb: &Adb) -> String {
    adb.sh_try("dumpsys window")
        .and_then(|d| {
            d.lines()
                .find(|l| l.contains("mCurrentFocus"))
                .map(|l| l.to_string())
        })
        .unwrap_or_default()
}

fn dialog_visible(focus: &str) -> bool {
    focus.contains("Not Responding")
        || focus.contains("Application Error")
        || focus.contains("Application Not Responding")
        || focus.contains("ANR")
}

/// TCG boots make SystemUI slow enough to raise "isn't responding" dialogs that
/// steal focus from the app under test. Tap "Wait" until the app owns the window.
pub fn dismiss_dialogs(adb: &Adb, max: u32) -> bool {
    let mut dismissed = false;
    for _ in 0..max {
        if !dialog_visible(&focused_window(adb)) {
            break;
        }
        let (xml, _trunc) = match ui_dump(adb, Duration::from_secs(20)) {
            Ok(x) => x,
            Err(_) => break,
        };
        let nodes = ui::parse(&xml);
        let target = ["Wait", "wait", "OK"]
            .iter()
            .find_map(|label| ui::find(&nodes, label));
        match target {
            Some(n) => {
                let (x, y) = n.center();
                if adb.sh(&format!("input tap {x} {y}")).is_err() {
                    break;
                }
                dismissed = true;
                std::thread::sleep(Duration::from_millis(800));
            }
            None => break,
        }
    }
    dismissed
}

pub fn ui_cmd(ctx: &Ctx, timeout: Option<u64>, partial: bool) -> Result<(), String> {
    let secs = timeout.unwrap_or(45).max(5);
    let adb = ctx.adb()?;
    let (xml, truncated) = ui_dump(&adb, Duration::from_secs(secs))?;
    if truncated && !partial {
        return Err(format!(
            "ui tree not fully available within {secs}s (app tree is huge) — rerun with --partial to get what we have, or --timeout {}",
            secs * 4
        ));
    }
    let nodes = ui::parse(&xml);
    let human = if truncated {
        format!(
            "(ui tree truncated after {secs}s — partial nodes below)\n{}",
            ui::render(&nodes)
        )
    } else {
        ui::render(&nodes)
    };
    let json_nodes: Vec<String> = nodes
        .iter()
        .filter(|n| !(n.text.is_empty() && n.desc.is_empty() && n.id.is_empty()))
        .map(|n| {
            format!(
                "{{\"text\":{},\"desc\":{},\"class\":{},\"id\":{},\"package\":{},\"clickable\":{},\"bounds\":[{},{},{},{}]}}",
                jstr(&n.text),
                jstr(&n.desc),
                jstr(&n.class),
                jstr(&n.id),
                jstr(&n.package),
                n.clickable,
                n.bounds.0,
                n.bounds.1,
                n.bounds.2,
                n.bounds.3
            )
        })
        .collect();
    ctx.emit(
        &human,
        &format!(
            "{{\"truncated\":{},\"timeout_secs\":{},\"nodes\":[{}]}}",
            truncated,
            secs,
            json_nodes.join(",")
        ),
    );
    Ok(())
}

pub fn tap(ctx: &Ctx, x: i32, y: i32) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.sh(&format!("input tap {x} {y}"))?;
    ctx.emit(&format!("tapped {x},{y}"), &format!("{{\"tap\":[{x},{y}]}}"));
    Ok(())
}

pub fn tap_text(ctx: &Ctx, query: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let (xml, _trunc) = ui_dump(&adb, Duration::from_secs(20))?;
    let nodes = ui::parse(&xml);
    let node = ui::find(&nodes, query)
        .ok_or_else(|| format!("no node matching {query:?} on screen"))?;
    let (x, y) = node.center();
    adb.sh(&format!("input tap {x} {y}"))?;
    log(&format!("tapped {:?} at {x},{y}", node.label()));
    ctx.emit(
        &format!("tapped {query:?} at {x},{y}"),
        &format!("{{\"tap\":[{x},{y}],\"text\":{}}}", jstr(node.label())),
    );
    Ok(())
}

pub fn swipe(ctx: &Ctx, a: (i32, i32), b: (i32, i32), ms: u32) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.sh(&format!("input swipe {} {} {} {} {ms}", a.0, a.1, b.0, b.1))?;
    ctx.emit("swiped", &format!("{{\"swipe\":[{},{},{},{}]}}", a.0, a.1, b.0, b.1));
    Ok(())
}

pub fn text(ctx: &Ctx, s: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let escaped = s.replace(' ', "%s").replace('\'', "\\'");
    adb.sh(&format!("input text '{escaped}'"))?;
    ctx.emit(&format!("typed {s:?}"), &format!("{{\"typed\":{}}}", jstr(s)));
    Ok(())
}

pub fn key(ctx: &Ctx, name: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let code = match name.to_ascii_uppercase().as_str() {
        "BACK" => "4".to_string(),
        "HOME" => "3".to_string(),
        "ENTER" => "66".to_string(),
        "MENU" => "82".to_string(),
        "POWER" => "26".to_string(),
        "TAB" => "61".to_string(),
        "ESCAPE" | "ESC" => "111".to_string(),
        "DELETE" | "DEL" => "67".to_string(),
        "VOLUME_UP" => "24".to_string(),
        "VOLUME_DOWN" => "25".to_string(),
        "APP_SWITCH" | "RECENTS" => "187".to_string(),
        other => other.to_string(),
    };
    adb.sh(&format!("input keyevent {code}"))?;
    ctx.emit(&format!("key {name}"), &format!("{{\"key\":{},\"code\":{}}}", jstr(name), jstr(&code)));
    Ok(())
}

pub fn wait_text(ctx: &Ctx, query: &str, timeout: u64) -> Result<(), String> {
    let adb = ctx.adb()?;
    let deadline = Instant::now() + Duration::from_secs(timeout);
    loop {
        if let Ok((xml, _trunc)) = ui_dump(&adb, Duration::from_secs(20)) {
            let nodes = ui::parse(&xml);
            if let Some(n) = ui::find(&nodes, query) {
                ctx.emit(
                    &format!("found {:?} after {}s", n.label(), 0),
                    &format!("{{\"found\":true,\"text\":{}}}", jstr(n.label())),
                );
                return Ok(());
            }
        }
        if Instant::now() >= deadline {
            return Err(format!("{query:?} did not appear within {timeout}s"));
        }
        std::thread::sleep(Duration::from_millis(700));
    }
}

/// Engine -> logcat tag prefixes. Lets `logs --engine` (or `game logcat`) show
/// exactly the game-engine noise the reviewer wants, filtered by the engine.
fn engine_tags(name: &str) -> Option<&'static [&'static str]> {
    Some(match name {
        "unity" => &["Unity", "UnityMain", "UnityPlayerActivity", "libunity", "libil2cpp"],
        "unreal" | "ue4" | "ue" => &["UE4", "LogUnreal", "Unreal", "LogOutputDevice", "LogAndroid"],
        "godot" => &["godot", "Godot", "libgodot"],
        "flutter" => &["flutter", "FlutterJNI", "FlutterView"],
        "cocos" => &["cocos", "Cocos2d", "libcocos"],
        "libgdx" | "gdx" => &["gdx", "libgdx", "AndroidGraphics"],
        _ => return None,
    })
}

pub fn logs(
    ctx: &Ctx,
    crash: bool,
    pkg: Option<&str>,
    lines: usize,
    engine: Option<&str>,
) -> Result<(), String> {
    let adb = ctx.adb()?;
    let tags = engine.and_then(engine_tags);
    let raw = if crash {
        adb.out(&["logcat", "-d", "-v", "threadtime"])?
    } else if let Some(pkg) = pkg {
        // Resolve the live pid and use logcat --pid so we get exactly this app's
        // lines (its threads included), not a substring match of shared service tags.
        match adb.pid_of(pkg) {
            Some(pid) => {
                if !ctx.json {
                    log(&format!("{pkg} is running as pid {pid}; using logcat --pid"));
                }
                adb.out(&["logcat", "-d", "-v", "threadtime", "--pid", &pid])?
            }
            None => {
                if !ctx.json {
                    log(&format!(
                        "{pkg} is not running; falling back to a package-name filter"
                    ));
                }
                adb.out(&["logcat", "-d", "-v", "threadtime"])?
            }
        }
    } else {
        adb.out(&["logcat", "-d", "-v", "threadtime"])?
    };
    let mut keep: Vec<&str> = raw.lines().collect();
    if let Some(tags) = tags {
        keep.retain(|l| tags.iter().any(|t| l.contains(t)));
    }
    if let Some(pkg) = pkg {
        let pid_hint = adb.pid_of(pkg).map(|p| format!(" {p} "));
        keep.retain(|l| match &pid_hint {
            Some(p) => l.contains(pkg) || l.contains(p) || l.contains(p.trim()),
            None => l.contains(pkg),
        });
    }
    let filtered = if crash {
        crash_blocks(&raw, pkg.unwrap_or("")).join("\n")
    } else {
        let v = keep;
        v[v.len().saturating_sub(lines)..].join("\n")
    };
    if ctx.json {
        let text = if crash {
            filtered.clone()
        } else {
            filtered.clone()
        };
        ctx.emit(
            "",
            &format!(
                "{{\"crash\":{},\"package\":{},\"lines\":{},\"log\":{}}}",
                crash,
                jstr(pkg.unwrap_or("")),
                filtered.lines().count(),
                jstr(&text)
            ),
        );
    } else {
        println!("{filtered}");
    }
    if crash && filtered.trim().is_empty() {
        log("no crash blocks found");
    }
    Ok(())
}

fn is_crash_start(line: &str) -> bool {
    line.contains("FATAL EXCEPTION")
        || line.contains("ANR in ")
        || line.contains("beginning of crash")
        || line.contains("Fatal signal")
}

pub fn crash_blocks(log: &str, pkg: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let lines: Vec<&str> = log.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if is_crash_start(lines[i]) {
            let cap = (i + 16).min(lines.len());
            let mut end = i + 1;
            while end < cap && !is_crash_start(lines[end]) {
                end += 1;
            }
            let block = lines[i..end].join("\n");
            let relevant = if pkg.is_empty() {
                true
            } else {
                block.contains(pkg)
            };
            if relevant {
                blocks.push(block);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    blocks
}

pub struct ApkInfo {
    pub package: String,
    pub version_code: String,
    pub version_name: String,
    pub min_sdk: String,
    pub target_sdk: String,
    pub abis: Vec<String>,
    pub launchable: String,
}

pub fn aapt2() -> Result<PathBuf, String> {
    let bt = util::sdk_root().join("build-tools");
    let mut versions: Vec<PathBuf> = fs::read_dir(&bt)
        .map_err(|e| format!("read {}: {e}", bt.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("aapt2").is_file())
        .collect();
    versions.sort();
    versions
        .pop()
        .map(|p| p.join("aapt2"))
        .ok_or_else(|| format!("no aapt2 under {}; run scripts/bootstrap.sh", bt.display()))
}

pub fn apk_info(path: &Path) -> Result<ApkInfo, String> {
    let aapt = aapt2()?;
    let out = Command::new(&aapt)
        .args(["dump", "badging"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("aapt2: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "aapt2 failed on {}: {}",
            path.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut info = ApkInfo {
        package: String::new(),
        version_code: String::new(),
        version_name: String::new(),
        min_sdk: String::new(),
        target_sdk: String::new(),
        abis: Vec::new(),
        launchable: String::new(),
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("package: ") {
            info.package = field(rest, "name");
            info.version_code = field(rest, "versionCode");
            info.version_name = field(rest, "versionName");
        } else if let Some(rest) = line
            .strip_prefix("minSdkVersion:")
            .or_else(|| line.strip_prefix("sdkVersion:"))
        {
            info.min_sdk = rest.trim().trim_matches('\'').to_string();
        } else if let Some(rest) = line.strip_prefix("targetSdkVersion:") {
            info.target_sdk = rest.trim().trim_matches('\'').to_string();
        } else if let Some(rest) = line.strip_prefix("native-code:") {
            info.abis = rest
                .split_whitespace()
                .map(|s| s.trim_matches('\'').to_string())
                .filter(|s| !s.is_empty())
                .collect();
        } else if let Some(rest) = line.strip_prefix("launchable-activity:") {
            info.launchable = field(rest, "name");
        }
    }
    if info.package.is_empty() {
        return Err(format!("{} is not a readable APK", path.display()));
    }
    Ok(info)
}

fn field(line: &str, key: &str) -> String {
    let pat = format!("{key}='");
    if let Some(i) = line.find(&pat) {
        let rest = &line[i + pat.len()..];
        if let Some(j) = rest.find('\'') {
            return rest[..j].to_string();
        }
    }
    String::new()
}

pub fn preflight(ctx: &Ctx, apk: &str) -> Result<(), String> {
    let path = PathBuf::from(apk);
    let info = apk_info(&path)?;
    let adb = ctx.adb().ok();
    let props = adb.as_ref().map(|a| a.props());
    let device_sdk: u32 = props
        .as_ref()
        .and_then(|p| p.sdk.parse().ok())
        .unwrap_or(0);
    let device_abis: Vec<String> = props
        .as_ref()
        .map(|p| p.abilist.split(',').map(|s| s.trim().to_string()).collect())
        .unwrap_or_default();
    let mut problems = Vec::new();
    if device_sdk > 0 {
        if let Ok(min) = info.min_sdk.parse::<u32>() {
            if min > device_sdk {
                problems.push(format!(
                    "minSdk {min} > device API {device_sdk}; install will fail with INSTALL_FAILED_OLDER_SDK"
                ));
            }
        }
    }
    if !info.abis.is_empty() && !device_abis.is_empty() {
        let ok = info.abis.iter().any(|a| device_abis.contains(a));
        if !ok {
            problems.push(format!(
                "APK ships {:?} but device supports {:?}; install will fail with INSTALL_FAILED_NO_MATCHING_ABIS",
                info.abis, device_abis
            ));
        }
    }
    let human = format!(
        "package: {}\nversion: {}\nminSdk: {}\ntargetSdk: {}\nnative ABIs: {}\nlaunchable: {}\ndevice API: {}\ndevice ABIs: {}\n{}",
        info.package,
        match (info.version_name.is_empty(), info.version_code.is_empty()) {
            (true, true) => "unversioned".to_string(),
            (false, true) => info.version_name.clone(),
            (true, false) => format!("code {}", info.version_code),
            (false, false) => format!("{} (code {})", info.version_name, info.version_code),
        },
        if info.min_sdk.is_empty() { "-" } else { &info.min_sdk },
        if info.target_sdk.is_empty() { "-" } else { &info.target_sdk },
        if info.abis.is_empty() { "none (pure Java/Kotlin)".to_string() } else { info.abis.join(", ") },
        if info.launchable.is_empty() { "-" } else { &info.launchable },
        if device_sdk == 0 { "unknown (no device)".to_string() } else { device_sdk.to_string() },
        if device_abis.is_empty() { "unknown".to_string() } else { device_abis.join(",") },
        if problems.is_empty() { "OK: installable".to_string() } else { format!("PROBLEMS:\n- {}", problems.join("\n- ")) }
    );
    ctx.emit(
        &human,
        &format!(
            "{{\"package\":{},\"versionCode\":{},\"versionName\":{},\"minSdk\":{},\"targetSdk\":{},\"abis\":[{}],\"launchable\":{},\"deviceSdk\":{},\"deviceAbis\":[{}],\"problems\":[{}]}}",
            jstr(&info.package),
            jstr(&info.version_code),
            jstr(&info.version_name),
            jstr(&info.min_sdk),
            jstr(&info.target_sdk),
            info.abis.iter().map(|a| jstr(a)).collect::<Vec<_>>().join(","),
            jstr(&info.launchable),
            device_sdk,
            device_abis.iter().map(|a| jstr(a)).collect::<Vec<_>>().join(","),
            problems.iter().map(|p| jstr(p)).collect::<Vec<_>>().join(",")
        ),
    );
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

pub fn smoke(
    ctx: &Ctx,
    apk: &str,
    pkg: Option<&str>,
    out_dir: &Path,
    dwell: u64,
) -> Result<(), String> {
    let adb = ctx.adb()?;
    util::ensure_dir(out_dir)?;
    let info = apk_info(Path::new(apk))?;
    let package = pkg.map(|s| s.to_string()).unwrap_or_else(|| info.package.clone());
    let report = out_dir.join("report.md");
    let mut md = String::from("# Statica Phone smoke report\n\n");
    md.push_str(&format!("- apk: {apk}\n- package: {package}\n"));

    let props = adb.props();
    md.push_str(&format!(
        "- device: {} (Android {}, API {})\n",
        ctx.serial, props.release, props.sdk
    ));

    // Fresh buffer so the report only carries this run's evidence.
    let _ = adb.out(&["logcat", "-c"]);
    let install_err = install(ctx, &[apk.to_string()], false).err();
    md.push_str(&format!(
        "- install: {}\n",
        if install_err.is_some() { "failed" } else { "success" }
    ));
    if let Some(e) = &install_err {
        md.push_str(&format!("  - error: {e}\n"));
    }

    let launch_err = if install_err.is_none() {
        launch(ctx, &package, 60).err()
    } else {
        None
    };
    if let Some(e) = &launch_err {
        md.push_str(&format!("- launch error: {e}\n"));
    }
    std::thread::sleep(Duration::from_secs(dwell));

    let pid = adb.pid_of(&package);
    let resumed = resumed_activity(&adb).unwrap_or_default();
    let frames = frames_rendered(&adb, &package);
    let shot_path = out_dir.join("screenshot.png");
    let shot_ok = shot(ctx, &shot_path).is_ok();

    let xml = ui_dump(&adb, Duration::from_secs(15)).map(|(x, _)| x).unwrap_or_default();
    let nodes = ui::parse(&xml);
    let _ = fs::write(out_dir.join("ui.txt"), ui::render(&nodes));

    let raw = adb.out(&["logcat", "-d", "-v", "threadtime"]).unwrap_or_default();
    let _ = fs::write(out_dir.join("logcat.txt"), &raw);
    let crashes = crash_blocks(&raw, &package);
    let crash_text = crashes.join("\n\n");
    let _ = fs::write(out_dir.join("crashes.txt"), &crash_text);

    let stats = screen_stats(&adb);
    let live = stats.as_ref().map(|s| s.live()).unwrap_or(false);

    md.push_str(&format!("- pid after launch: {}\n", pid.as_deref().unwrap_or("none")));
    md.push_str(&format!(
        "- resumed activity: {}\n",
        if resumed.is_empty() { "unknown" } else { resumed.trim() }
    ));
    md.push_str(&format!("- frames rendered: {frames}\n"));
    md.push_str(&format!("- screenshot: {}\n", shot_path.display()));
    md.push_str(&format!(
        "- display live: {} ({} distinct byte values)\n",
        live,
        stats.as_ref().map(|s| s.unique).unwrap_or(0)
    ));
    md.push_str(&format!("- crash blocks: {}\n\n", crashes.len()));
    if crashes.is_empty() {
        md.push_str("No FATAL EXCEPTION or ANR found.\n");
    } else {
        md.push_str("## Crashes\n```\n");
        md.push_str(&crash_text);
        md.push_str("\n```\n");
    }

    let ok = install_err.is_none()
        && launch_err.is_none()
        && pid.is_some()
        && frames > 0
        && shot_ok
        && live
        && crashes.is_empty();
    md.push_str(&format!(
        "\nresult: {}\n",
        if ok { "PASS" } else { "FAIL" }
    ));
    let _ = fs::write(&report, &md);
    print!("{md}");

    if !live {
        log("screen is uniform/black: the guest never composed a frame");
    }
    if frames == 0 {
        log("no frames rendered: the app never drew");
    }
    if !ok {
        log("SMOKE FAILED");
        return Err(format!("smoke failed; see {}", report.display()));
    }
    log("SMOKE PASSED");
    Ok(())
}

pub fn health(ctx: &Ctx) -> Result<(), String> {
    let adb = ctx.adb()?;
    let battery = adb.sh_try("dumpsys battery").unwrap_or_default();
    let level = battery
        .lines()
        .find_map(|l| l.trim().strip_prefix("level:"))
        .map(|v| v.trim().to_string())
        .unwrap_or_default();
    let status = battery
        .lines()
        .find_map(|l| l.trim().strip_prefix("status:"))
        .map(|v| v.trim().to_string())
        .unwrap_or_default();
    let temp_tenths = battery
        .lines()
        .find_map(|l| l.trim().strip_prefix("temperature:"))
        .and_then(|v| v.trim().parse::<f64>().ok())
        .unwrap_or(0.0);
    let temp = format!("{:.1}", temp_tenths / 10.0);
    let mem = adb.sh_try("cat /proc/meminfo").unwrap_or_default();
    let total = mem
        .lines()
        .find_map(|l| l.strip_prefix("MemTotal:"))
        .map(|v| v.trim().trim_end_matches(" kB").to_string())
        .unwrap_or_default();
    let avail = mem
        .lines()
        .find_map(|l| l.strip_prefix("MemAvailable:"))
        .map(|v| v.trim().trim_end_matches(" kB").to_string())
        .unwrap_or_default();
    let df = adb.sh_try("df -h /data | tail -n 1").unwrap_or_default();
    let uptime = adb.sh_try("cat /proc/uptime").unwrap_or_default();
    let uptime_s = uptime.split_whitespace().next().unwrap_or("0").to_string();
    let human = format!(
        "battery: {level}% (status {status}, {temp} C)\nmemory: {avail} kB available of {total} kB\ndata: {df}\nuptime: {uptime_s}s"
    );
    ctx.emit(
        &human,
        &format!(
            "{{\"battery\":{{\"level\":{},\"status\":{},\"temp_tenths_c\":{}}},\"mem_total_kb\":{},\"mem_available_kb\":{},\"df\":{},\"uptime_s\":{}}}",
            jstr(&level),
            jstr(&status),
            jstr(&temp),
            jstr(&total),
            jstr(&avail),
            jstr(df.trim()),
            jstr(&uptime_s)
        ),
    );
    Ok(())
}

pub fn record(ctx: &Ctx, file: &Path, seconds: u32) -> Result<(), String> {
    let adb = ctx.adb()?;
    let remote = "/sdcard/statica-rec.mp4";
    log(&format!("recording {seconds}s"));
    adb.sh(&format!(
        "screenrecord --time-limit {seconds} --bit-rate 4000000 {remote}"
    ))?;
    let bytes = adb.exec_out(&["exec-out", "cat", remote])?;
    fs::write(file, &bytes).map_err(|e| format!("write {}: {e}", file.display()))?;
    let _ = adb.sh(&format!("rm -f {remote}"));
    ctx.emit(
        &format!("{} ({})", file.display(), util::human_bytes(bytes.len() as u64)),
        &format!("{{\"file\":{},\"bytes\":{}}}", jstr(&file.display().to_string()), bytes.len()),
    );
    Ok(())
}

pub fn pull(ctx: &Ctx, remote: &str, local: &Path) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.out(&["pull", remote, &local.display().to_string()])?;
    ctx.emit(&format!("pulled {remote}"), &format!("{{\"pulled\":{}}}", jstr(remote)));
    Ok(())
}

pub fn push(ctx: &Ctx, local: &str, remote: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.out(&["push", local, remote])?;
    ctx.emit(&format!("pushed {local}"), &format!("{{\"pushed\":{}}}", jstr(local)));
    Ok(())
}

pub fn geo(ctx: &Ctx, lat: &str, lon: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.out(&["emu", "geo", "fix", lon, lat])?;
    ctx.emit(
        &format!("location set to {lat},{lon}"),
        &format!("{{\"lat\":{},\"lon\":{}}}", jstr(lat), jstr(lon)),
    );
    Ok(())
}

pub fn net(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    // `net proxy HOST:PORT|off|status` manages the guest HTTP proxy.
    if args.first().map(|s| s.as_str()) == Some("proxy") {
        let arg = args.get(1).map(|s| s.as_str()).unwrap_or("status");
        match arg {
            "off" | "clear" => {
                adb.sh(
                    "timeout 15 settings delete global http_proxy; timeout 15 settings delete global global_http_proxy_host; timeout 15 settings delete global global_http_proxy_port >/dev/null 2>&1",
                )?;
                ctx.emit("proxy cleared", "{\"proxy\":null}");
                Ok(())
            }
            "status" => {
                let cur = adb
                    .sh_try("timeout 15 settings get global http_proxy")
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                ctx.emit(
                    &format!("http_proxy: {cur}"),
                    &format!("{{\"proxy\":{}}}", jstr(&cur)),
                );
                Ok(())
            }
            _ if arg.contains(':') => {
                let (h, p) = arg.rsplit_once(':').unwrap_or(("", ""));
                adb.sh(&format!(
                    "timeout 15 settings put global http_proxy {}; timeout 15 settings put global global_http_proxy_host {}; timeout 15 settings put global global_http_proxy_port {}",
                    shq(arg),
                    shq(h),
                    p
                ))?;
                ctx.emit(
                    &format!("proxy set to {arg}"),
                    &format!("{{\"proxy\":{}}}", jstr(arg)),
                );
                Ok(())
            }
            other => Err(format!("net proxy: unknown value {other:?} (HOST:PORT|off|status)")),
        }
    } else {
        let mut full = vec!["emu".to_string(), "network".to_string()];
        full.extend(args.iter().cloned());
        if args.is_empty() {
            full.push("status".to_string());
        }
        let refs: Vec<&str> = full.iter().map(|s| s.as_str()).collect();
        let out = adb.out(&refs)?;
        ctx.emit(&out, &format!("{{\"network\":{}}}", jstr(&out)));
        Ok(())
    }
}

pub fn grant(ctx: &Ctx, pkg: &str, perm: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.sh(&format!("pm grant {} {}", shq(pkg), shq(perm)))?;
    ctx.emit(
        &format!("granted {perm} to {pkg}"),
        &format!("{{\"package\":{},\"permission\":{}}}", jstr(pkg), jstr(perm)),
    );
    Ok(())
}

pub fn revoke(ctx: &Ctx, pkg: &str, perm: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.sh(&format!("pm revoke {} {}", shq(pkg), shq(perm)))?;
    ctx.emit(
        &format!("revoked {perm} from {pkg}"),
        &format!("{{\"package\":{},\"permission\":{}}}", jstr(pkg), jstr(perm)),
    );
    Ok(())
}

/// List granted (and requested) runtime permissions for a package.
pub fn perms(ctx: &Ctx, pkg: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let dump = adb.sh_try(&format!("dumpsys package {}", shq(pkg))).unwrap_or_default();
    let mut granted: Vec<String> = dump
        .lines()
        .filter(|l| l.contains("granted=true") && l.contains("android.permission."))
        .map(|l| l.trim().split_whitespace().next().unwrap_or("").to_string())
        .collect();
    granted.sort();
    granted.dedup();
    let text = if granted.is_empty() {
        "no granted runtime permissions".to_string()
    } else {
        granted.join("\n")
    };
    ctx.emit(
        &text,
        &format!(
            "{{\"package\":{},\"granted\":[{}]}}",
            jstr(pkg),
            granted.iter().map(|g| jstr(g)).collect::<Vec<_>>().join(",")
        ),
    );
    Ok(())
}

/// "Professional game settings": resolution/density presets, a refresh-rate
/// preference, animation/performance mode, and engine-scoped logcat.
///   game res high|low|native [DENSITY]
///   game fps 24|30|60|none
///   game mode game|normal
///   game logcat [unity|unreal|godot|flutter|cocos|libgdx]
///   game status
pub fn game(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    let sub = args.first().map(|s| s.as_str()).unwrap_or("status");
    match sub {
        "res" => {
            let preset = args.get(1).map(|s| s.as_str()).unwrap_or("high");
            match preset {
                "high" => {
                    adb.sh("wm size reset >/dev/null 2>&1; wm density reset >/dev/null 2>&1")?;
                    ctx.emit(
                        "game res: native full resolution (wm size/density reset)",
                        "{\"res\":\"high\"}",
                    );
                }
                "low" => {
                    adb.sh("wm size 720x1600 >/dev/null 2>&1; wm density 240 >/dev/null 2>&1")?;
                    ctx.emit(
                        "game res: low (720x1600, density 240) — much faster in TCG",
                        "{\"res\":\"low\",\"size\":\"720x1600\",\"density\":240}",
                    );
                }
                "native" => {
                    let size = args.get(2).cloned().unwrap_or_else(|| "1080x2400".into());
                    let dens = args.get(3).cloned().unwrap_or_else(|| "440".into());
                    adb.sh(&format!(
                        "wm size {} >/dev/null 2>&1; wm density {} >/dev/null 2>&1",
                        shq(&size),
                        shq(&dens)
                    ))?;
                    ctx.emit(
                        &format!("game res: {size} @ density {dens}"),
                        &format!("{{\"res\":\"native\",\"size\":{},\"density\":{}}}", jstr(&size), jstr(&dens)),
                    );
                }
                other => return Err(format!("game res: unknown preset {other:?} (high|low|native)")),
            }
            Ok(())
        }
        "fps" => {
            let v = args.get(1).map(|s| s.as_str()).unwrap_or("30");
            let t = "timeout 20";
            match v {
                "24" | "30" | "60" => {
                    // `settings` can hang under TCG, so each statement is bounded.
                    adb.sh(&format!(
                        "{t} settings put system min_refresh_rate {v} >/dev/null 2>&1; \
                         {t} settings put system max_refresh_rate {v} >/dev/null 2>&1; \
                         {t} settings put system peak_refresh_rate {v} >/dev/null 2>&1; \
                         {t} settings put global game_driver_fps_cap {v} >/dev/null 2>&1"
                    ))?;
                    ctx.emit(
                        &format!("game fps: {v} (refresh-rate + game-driver cap set; TCG host still governs real throughput)"),
                        &format!("{{\"fps\":{}}}", v),
                    );
                    Ok(())
                }
                "none" => {
                    adb.sh(&format!(
                        "{t} settings delete system min_refresh_rate; \
                         {t} settings delete system max_refresh_rate; \
                         {t} settings delete system peak_refresh_rate; \
                         {t} settings delete global game_driver_fps_cap >/dev/null 2>&1"
                    ))?;
                    ctx.emit("game fps: uncapped", "{\"fps\":null}");
                    Ok(())
                }
                other => Err(format!("game fps: unknown {other:?} (24|30|60|none)")),
            }
        }
        "mode" => {
            let m = args.get(1).map(|s| s.as_str()).unwrap_or("game");
            let t = "timeout 20";
            match m {
                "game" => {
                    adb.sh(&format!(
                        "{t} settings put global window_animation_scale 0; \
                         {t} settings put global transition_animation_scale 0; \
                         {t} settings put global animator_duration_scale 0; \
                         {t} settings put secure immersive_mode_confirmations confirmed >/dev/null 2>&1; \
                         svc power stayon true"
                    ))?;
                    ctx.emit("game mode: performance (animations off, stay awake, immersive confirmed)", "{\"mode\":\"game\"}");
                }
                "normal" => {
                    adb.sh(&format!(
                        "{t} settings put global window_animation_scale 1; \
                         {t} settings put global transition_animation_scale 1; \
                         {t} settings put global animator_duration_scale 1 >/dev/null 2>&1; \
                         svc power stayon false"
                    ))?;
                    ctx.emit("game mode: normal (animations restored)", "{\"mode\":\"normal\"}");
                }
                other => return Err(format!("game mode: unknown {other:?} (game|normal)")),
            }
            Ok(())
        }
        "logcat" => {
            let engine_to_filter = args.get(1).map(|s| s.to_string());
            let engine_arg = engine_to_filter.as_deref();
            match engine_arg {
                Some(e) if engine_tags(e).is_some() => logs(ctx, false, None, 200, Some(e)),
                Some(e) => logs(ctx, false, Some(e), 200, None),
                None => {
                    println!("engine logcat modes: unity unreal godot flutter cocos libgdx");
                    println!("e.g. `statica game logcat unity` pipes the engine's own lines to stdout.");
                    Ok(())
                }
            }
        }
        "status" => {
            // `settings get` can hang under TCG -> bound every read.
            let size = adb.sh_try("timeout 15 wm size").unwrap_or_default();
            let dens = adb.sh_try("timeout 15 wm density").unwrap_or_default();
            let refresh = adb
                .sh_try("timeout 15 settings get system max_refresh_rate")
                .unwrap_or_default()
                .trim()
                .to_string();
            let anim = adb
                .sh_try("timeout 15 settings get global animator_duration_scale")
                .unwrap_or_default()
                .trim()
                .to_string();
            let text = format!(
                "size: {size}\ndensity: {dens}\nmax_refresh_rate: {refresh}\nanimator_scale: {anim}"
            );
            ctx.emit(
                &text,
                &format!(
                    "{{\"size\":{},\"density\":{},\"max_refresh_rate\":{},\"animator_scale\":{}}}",
                    jstr(size.trim()),
                    jstr(dens.trim()),
                    jstr(&refresh),
                    jstr(&anim)
                ),
            );
            Ok(())
        }
        other => Err(format!("game: unknown subcommand {other:?} (res|fps|mode|logcat|status)")),
    }
}

/// Send an explicit broadcast, e.g.
///   broadcast android.intent.action.AIRPLANE_MODE --extra state true
///   broadcast com.example.REFRESH --pkg com.example.app
pub fn broadcast(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    let action = args
        .first()
        .ok_or("broadcast needs an action, e.g. android.intent.action.AIRPLANE_MODE")?;
    let mut am = vec!["am".to_string(), "broadcast".to_string(), "-a".to_string(), action.clone()];
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--pkg" if i + 1 < args.len() => {
                i += 1;
                am.push("-p".to_string());
                am.push(args[i].clone());
            }
            "--extra" if i + 2 < args.len() => {
                let (k, v) = (&args[i + 1], &args[i + 2]);
                i += 2;
                let lowered = v.to_lowercase();
                if lowered == "true" || lowered == "false" {
                    am.push(format!("--ez {}", k));
                    am.push(v.clone());
                } else if v.parse::<i64>().is_ok() {
                    am.push(format!("--ei {}", k));
                    am.push(v.clone());
                } else {
                    am.push(format!("--es {}", k));
                    am.push(v.clone());
                }
            }
            _ => {}
        }
        i += 1;
    }
    let out = adb.sh(&am.join(" "))?;
    ctx.emit(&out.trim(), &format!("{{\"action\":{},\"result\":{}}}", jstr(action), jstr(out.trim())));
    Ok(())
}

/// Media-session snapshot: does the app believe it is playing/paused/stopped?
///   media [pkg]
pub fn media(ctx: &Ctx, pkg: Option<&str>) -> Result<(), String> {
    let adb = ctx.adb()?;
    let dump = adb.sh_try("dumpsys media_session").unwrap_or_default();
    let mut out = String::new();
    let mut cur_pkg = String::new();
    for line in dump.lines() {
        let t = line.trim();
        if t.starts_with("package=") {
            cur_pkg = t
                .split_whitespace()
                .find(|s| s.starts_with("package="))
                .unwrap_or("")
                .trim_start_matches("package=")
                .trim_matches('"')
                .to_string();
        }
        let interested = pkg.map(|p| cur_pkg == p).unwrap_or(true);
        if interested && (t.contains("state=") || t.contains("position=") || t.contains("metadata") || t.contains("title=") || t.contains("artist=")) {
            out.push_str(&format!("{}: {}\n", cur_pkg, t));
        }
        if interested && cur_pkg.is_empty() && t.contains("isPlaybackActive") {
            out.push_str(&format!("? {}", t));
        }
    }
    let summary = if out.is_empty() {
        format!("no media session{} found", pkg.map(|p| format!(" for {p}")).unwrap_or_default())
    } else {
        out.trim_end().to_string()
    };
    ctx.emit(&summary, &format!("{{\"media\":{}}}", jstr(&summary)));
    Ok(())
}

/// Best-effort app-data backup/restore. Prefers `run-as` tar when the app is
/// debuggable, falls back to `adb backup`/`adb restore`.
pub fn backup(ctx: &Ctx, pkg: &str, local: &Path) -> Result<(), String> {
    let adb = ctx.adb()?;
    let remote = format!("/sdcard/statica-{pkg}.ab");
    let ok = adb.sh_try(&format!("run-as {pkg} ls . >/dev/null 2>&1")).is_some();
    if ok {
        let out = adb.sh_try(&format!(
            "run-as {pkg} tar -cf /sdcard/statica-data.tar -C . . && mv /sdcard/statica-data.tar {} 2>/dev/null",
            shq(&remote)
        ));
        if out.is_some() {
            let bytes = adb.exec_out(&["exec-out", "cat", &remote])?;
            fs::write(local, &bytes).map_err(|e| format!("write {}: {e}", local.display()))?;
            let _ = adb.sh(&format!("rm -f {} /sdcard/statica-data.tar", shq(&remote)));
            ctx.emit(
                &format!("backed up {pkg} data ({})", util::human_bytes(bytes.len() as u64)),
                &format!("{{\"package\":{},\"file\":{},\"bytes\":{}}}", jstr(pkg), jstr(&local.display().to_string()), bytes.len()),
            );
            return Ok(());
        }
    }
    adb.out(&["backup", "-f", &local.display().to_string(), "-noapk", pkg])?;
    ctx.emit(
        &format!("ran `adb backup` for {pkg} (needs the app to accept the keyguard prompt)"),
        &format!("{{\"package\":{},\"file\":{},\"adb_backup\":true}}", jstr(pkg), jstr(&local.display().to_string())),
    );
    Ok(())
}

pub fn restore(ctx: &Ctx, pkg: &str, local: &Path) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.out(&["restore", &local.display().to_string()])?;
    ctx.emit(
        &format!("restored {pkg} from {}", local.display()),
        &format!("{{\"package\":{},\"file\":{}}}", jstr(pkg), jstr(&local.display().to_string())),
    );
    Ok(())
}

/// Tiny device-side file explorer.
pub fn ls(ctx: &Ctx, remote: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let out = adb.sh(&format!("ls -la {} 2>&1", shq(remote)))?;
    ctx.emit(&out, &format!("{{\"path\":{},\"listing\":{}}}", jstr(remote), jstr(&out)));
    Ok(())
}

/// Idempotent one-shot bring-up: runtime checks -> AVD exists -> boot -> config
/// -> wifi -> a quick game-mode baseline so the device is immediately usable.
pub fn setup(ctx: &Ctx, fast: bool) -> Result<(), String> {
    doctor(ctx)?;
    let opts = UpOpts {
        api: None,
        image: None,
        abi: None,
        port: None,
        memory: 2048,
        cores: 2,
        timeout: 1800,
        snapshot: fast,
        wipe: false,
    };
    up(ctx, &opts)?;
    let adb = ctx.adb()?;
    avd::connect_wifi(&adb);
    let _ = game(ctx, &["mode".into(), "game".into()]);
    log("setup complete — device is booted, on wifi, and ready to install/launch/test");
    Ok(())
}

pub fn bench(ctx: &Ctx, iterations: u32) -> Result<(), String> {
    let adb = ctx.adb()?;
    let mut results: Vec<(String, Vec<f64>)> = Vec::new();

    let mut t = Vec::new();
    for _ in 0..iterations {
        let s = Instant::now();
        let _ = adb::devices();
        t.push(s.elapsed().as_secs_f64() * 1000.0);
    }
    results.push(("adb devices".into(), t));

    let mut t = Vec::new();
    for _ in 0..iterations {
        let s = Instant::now();
        let _ = adb.props();
        t.push(s.elapsed().as_secs_f64() * 1000.0);
    }
    results.push(("props (1 round-trip)".into(), t));

    let mut t = Vec::new();
    for _ in 0..iterations {
        let s = Instant::now();
        let _ = adb.sh("dumpsys gfxinfo 2>/dev/null | grep 'Total frames'");
        t.push(s.elapsed().as_secs_f64() * 1000.0);
    }
    results.push(("gfxinfo".into(), t));

    let mut t = Vec::new();
    for _ in 0..iterations {
        let s = Instant::now();
        let _ = adb.exec_out(&["exec-out", "screencap", "-p"]);
        t.push(s.elapsed().as_secs_f64() * 1000.0);
    }
    results.push(("screencap".into(), t));

    let mut t = Vec::new();
    for _ in 0..iterations.min(3) {
        let s = Instant::now();
        let _ = ui_dump(&adb, Duration::from_secs(15));
        t.push(s.elapsed().as_secs_f64() * 1000.0);
    }
    results.push(("ui dump".into(), t));

    let mut human = String::from("operation                    n   min    median  mean   max\n");
    let mut json = Vec::new();
    for (name, v) in &results {
        human.push_str(&format!(
            "{:<28} {:>3} {:>6.1} {:>7.1} {:>6.1} {:>6.1}\n",
            name,
            v.len(),
            util::min_of(v),
            util::median(v.clone()),
            util::mean(v),
            util::max_of(v)
        ));
        json.push(format!(
            "{{\"op\":{},\"n\":{},\"min_ms\":{:.1},\"median_ms\":{:.1},\"mean_ms\":{:.1},\"max_ms\":{:.1}}}",
            jstr(name),
            v.len(),
            util::min_of(v),
            util::median(v.clone()),
            util::mean(v),
            util::max_of(v)
        ));
    }
    ctx.emit(&human, &format!("{{\"bench\":[{}]}}", json.join(",")));
    Ok(())
}

pub fn doctor(ctx: &Ctx) -> Result<(), String> {
    let sdk = util::sdk_root();
    let adb_ok = adb::adb_path().is_file();
    let emu_ok = avd::emulator_bin().is_file();
    let java = util::java_home();
    let kvm = Path::new("/dev/kvm").exists();
    let avds: Vec<String> = fs::read_dir(util::home().join(".android/avd"))
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let p = e.path();
                    (p.extension()? == "ini").then(|| {
                        p.file_stem().unwrap_or_default().to_string_lossy().to_string()
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(0);
    let mut lines = vec![
        format!("sdk: {} ({})", sdk.display(), if sdk.is_dir() { "present" } else { "missing" }),
        format!("adb: {}", if adb_ok { "ok" } else { "missing" }),
        format!("emulator: {}", if emu_ok { "ok" } else { "missing" }),
        format!(
            "java: {}",
            java.as_ref().map(|j| j.display().to_string()).unwrap_or_else(|| "missing (run bootstrap)".into())
        ),
        format!("kvm: {}", if kvm { "available" } else { "absent (TCG software emulation)" }),
        format!("host cpus: {cpus}"),
        format!("avds: {}", if avds.is_empty() { "none".to_string() } else { avds.join(", ") }),
    ];
    if let Some(pid) = avd::running_pid(ctx.port) {
        lines.push(format!("running: emulator-{} (pid {pid})", ctx.port));
    } else {
        lines.push("running: none".to_string());
    }
    let human = lines.join("\n");
    ctx.emit(
        &human,
        &format!(
            "{{\"sdk\":{},\"adb\":{},\"emulator\":{},\"java\":{},\"kvm\":{},\"cpus\":{},\"avds\":[{}]}}",
            jstr(&sdk.display().to_string()),
            adb_ok,
            emu_ok,
            java.is_some(),
            kvm,
            cpus,
            avds.iter().map(|a| jstr(a)).collect::<Vec<_>>().join(",")
        ),
    );
    Ok(())
}

pub fn avds(ctx: &Ctx) -> Result<(), String> {
    let dir = util::home().join(".android/avd");
    let mut names: Vec<String> = fs::read_dir(&dir)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let p = e.path();
                    (p.extension()? == "ini")
                        .then(|| p.file_stem().unwrap_or_default().to_string_lossy().to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    let human = if names.is_empty() {
        "no AVDs".to_string()
    } else {
        names.join("\n")
    };
    ctx.emit(
        &human,
        &format!("{{\"avds\":[{}]}}", names.iter().map(|n| jstr(n)).collect::<Vec<_>>().join(",")),
    );
    Ok(())
}

pub fn shell(ctx: &Ctx, cmd: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let out = adb.sh(cmd)?;
    if ctx.json {
        ctx.emit("", &format!("{{\"output\":{}}}", jstr(&out)));
    } else {
        println!("{out}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "12-04 21:25:04.005  4318  4318 E AndroidRuntime: FATAL EXCEPTION: main
12-04 21:25:04.005  4318  4318 E AndroidRuntime: Process: com.example.staticacrash, PID: 4318
12-04 21:25:04.005  4318  4318 E AndroidRuntime: java.lang.IllegalStateException: intentional statica crash
12-04 21:25:05.000   999   999 I ActivityManager: Start proc com.example.other
12-04 21:25:06.000   111   111 E AndroidRuntime: FATAL EXCEPTION: main
12-04 21:25:06.000   111   111 E AndroidRuntime: Process: com.example.other, PID: 111
12-04 21:25:06.000   111   111 E AndroidRuntime: java.lang.RuntimeException: boom";

    #[test]
    fn crash_blocks_filter_by_package() {
        let all = crash_blocks(LOG, "");
        assert_eq!(all.len(), 2);
        let mine = crash_blocks(LOG, "com.example.staticacrash");
        assert_eq!(mine.len(), 1);
        assert!(mine[0].contains("intentional statica crash"));
        assert!(!mine[0].contains("RuntimeException: boom"));
    }

    #[test]
    fn crash_blocks_ignore_clean_logs() {
        assert!(crash_blocks("I/ActivityManager: all good\nW/Foo: slow", "pkg").is_empty());
    }

    #[test]
    fn anr_lines_start_a_block() {
        let log = "E/ActivityManager: ANR in com.example.app (com.example.app/.Main)\nE/ActivityManager: Reason: Input dispatching timed out";
        let blocks = crash_blocks(log, "com.example.app");
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].contains("ANR in"));
    }

    #[test]
    fn engine_tags_map_known_and_reject_unknown() {
        assert!(engine_tags("unity").is_some());
        assert!(engine_tags("unreal").is_some());
        assert!(engine_tags("ue4").is_some());
        assert!(engine_tags("godot").is_some());
        assert!(engine_tags("flutter").is_some());
        assert!(engine_tags("bogus").is_none());
        assert!(engine_tags("unity").unwrap().contains(&"UnityPlayerActivity"));
        assert!(engine_tags("unreal").unwrap().contains(&"LogUnreal"));
    }

    #[test]
    fn logs_engine_filter_matches_only_engine_lines() {
        let lines = vec![
            "12-04 21:00:00.000    12    12 I Unity : splash",
            "12-04 21:00:01.000    12    12 I UWP    : other",
            "12-04 21:00:02.000    12    12 I UnityMain : frame",
            "12-04 21:00:03.000    13    13 I FlutterW: dart",
        ];
        // Same retain logic as `logs`: engine tag is a substring over the line.
        let engine = engine_tags("unity").unwrap();
        let kept: Vec<&str> = lines.iter().cloned().filter(|l| engine.iter().any(|t| l.contains(t))).collect();
        assert_eq!(kept.len(), 2);
        assert!(kept[0].contains("Unity"));
        assert!(kept[1].contains("UnityMain"));
    }

    #[test]
    fn shq_keeps_component_meta_chars_literal() {
        assert_eq!(
            shq("com.google.android.youtube/.app.honeycomb.Shell$HomeActivity"),
            "'com.google.android.youtube/.app.honeycomb.Shell$HomeActivity'"
        );
        assert_eq!(shq("com.a/.B`touch /tmp/x`"), "'com.a/.B`touch /tmp/x`'");
        assert_eq!(shq("com.a/.B'C"), "'com.a/.B'\\''C'");
        assert_eq!(shq("plain"), "'plain'");
    }
}
