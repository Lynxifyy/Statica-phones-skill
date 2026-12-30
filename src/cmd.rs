use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::adb::{self, Adb};
use crate::avd::{self, Guest};
use crate::gpu;
use crate::ui;
use crate::util::{self, jstr, log};

pub struct Ctx {
    pub serial: String,
    /// Local emulator port, or `None` when the serial is an external target
    /// (physical phone, `adb connect`-ed Redroid/Waydroid container).
    pub port: Option<u16>,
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

#[derive(Clone)]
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
    pub device: String,
    pub gpu: String,
    pub audio: bool,
    pub camera_back: String,
    pub camera_front: String,
    pub storage_mb: Option<u32>,
    pub fps: Option<u32>,
    pub writable_system: bool,
    pub bluetooth: bool,
}

pub fn up(ctx: &Ctx, o: &UpOpts) -> Result<(), String> {
    let mut g = Guest::new(o.api, o.image.clone(), o.abi.clone(), o.port);
    g.device = o.device.clone();
    let gpu_plan = gpu::resolve(&o.gpu)?;
    g.gpu = gpu_plan.emulator.clone();
    g.gpu_env = gpu_plan.env.clone();
    g.audio = o.audio;
    g.camera_back = o.camera_back.clone();
    g.camera_front = o.camera_front.clone();
    g.storage_mb = o.storage_mb;
    g.fps = o.fps;
    g.writable_system = o.writable_system;
    g.memory_mb = o.memory;
    g.cores = o.cores;

    if o.gpu == gpu::GPU_AUTO {
        log(&format!(
            "gpu auto: {} ({})",
            gpu_plan.backend.name(),
            gpu_plan.reason
        ));
    }
    if !avd::CAMERA_MODES.contains(&g.camera_back.as_str()) {
        return Err(format!(
            "unknown --camera-back {:?}; choose one of {}",
            g.camera_back,
            avd::CAMERA_MODES.join(", ")
        ));
    }
    if !avd::CAMERA_MODES.contains(&g.camera_front.as_str()) {
        return Err(format!(
            "unknown --camera-front {:?}; choose one of {}",
            g.camera_front,
            avd::CAMERA_MODES.join(", ")
        ));
    }
    if !avd::ABIS.contains(&g.abi.as_str()) {
        return Err(format!(
            "unknown --abi {:?}; choose one of {}",
            g.abi,
            avd::ABIS.join(", ")
        ));
    }
    if !avd::IMAGE_PRESETS.contains(&g.image.as_str()) {
        log(&format!(
            "warning: --image {:?} is not a known preset ({})",
            g.image,
            avd::IMAGE_PRESETS.join(", ")
        ));
    }
    if o.storage_mb == Some(0) {
        return Err("--storage must be greater than zero".into());
    }
    if o.fps == Some(0) {
        return Err("--fps must be greater than zero".into());
    }
    if o.memory == 0 || o.cores == 0 {
        return Err("--memory and --cores must be greater than zero".into());
    }

    // Apply the host's ABI plan: arm64 hosts boot arm64-v8a natively, x86_64
    // hosts serve an arm64 request through the ARM native bridge.
    avd::apply_abi_plan(&mut g)?;
    if g.translation {
        log("warning: arm64-v8a here is libndk_translation on x86_64, not a real arm64 phone; games, Frida, custom preloaders and prebuilt arm64 binaries may fail (use `statica redroid` or `statica connect` for native arm64)");
    }
    let mut restart_for_translation = false;
    if let Ok(adb) = Adb::new(&g.serial()) {
        if g.translation && adb.alive() {
            let bridge = adb.props().abilist;
            if !bridge.split(',').any(|a| a.trim() == "arm64-v8a") {
                log(&format!(
                    "{} is an x86 guest without the arm64 bridge; restarting with the compatibility image",
                    g.serial()
                ));
                if !avd::stop(g.port) {
                    return Err(format!("could not restart {} for the arm64 layer", g.serial()));
                }
                restart_for_translation = true;
            }
        }
        if !restart_for_translation && adb.alive() && adb.booted() && !o.wipe {
            log(&format!("{} already booted", g.serial()));
            ctx.emit(
                &g.serial(),
                &format!(
                    "{{\"serial\":{},\"booted\":true,\"reused\":true,\"abi\":{},\"requested_abi\":{},\"translation\":{},\"gpu\":{},\"gpu_backend\":{},\"gpu_reason\":{}}}",
                    jstr(&g.serial()),
                    jstr(&g.abi),
                    jstr(&g.requested_abi),
                    g.translation,
                    jstr(&g.gpu),
                    jstr(gpu_plan.backend.name()),
                    jstr(&gpu_plan.reason)
                ),
            );
            return Ok(());
        }
        if !restart_for_translation && adb.alive() && !o.wipe {
            log(&format!("{} is already booting; waiting instead of starting a duplicate", g.serial()));
            avd::wait_boot(&adb, Duration::from_secs(o.timeout), Some(g.port))?;
            avd::configure(&adb, o.bluetooth);
            ctx.emit(
                &g.serial(),
                &format!(
                    "{{\"serial\":{},\"booted\":true,\"reused\":true,\"abi\":{},\"requested_abi\":{},\"translation\":{},\"gpu\":{},\"gpu_backend\":{},\"gpu_reason\":{}}}",
                    jstr(&g.serial()),
                    jstr(&g.abi),
                    jstr(&g.requested_abi),
                    g.translation,
                    jstr(&g.gpu),
                    jstr(gpu_plan.backend.name()),
                    jstr(&gpu_plan.reason)
                ),
            );
            return Ok(());
        }
        if !restart_for_translation && adb.alive() && o.wipe {
            log(&format!("stopping {} for --wipe", g.serial()));
            if !avd::stop(g.port) {
                return Err(format!("could not stop {} for --wipe", g.serial()));
            }
        }
    }
    avd::ensure_avd(&g)?;
    if avd::accel() == "off" {
        log("TCG (no usable /dev/kvm): large debug APKs start slowly on the interpreter; \
             use `statica install --aot` or `statica compile <pkg> --mode speed` to avoid startup ANRs");
    }
    adb::warm_server();
    let snapshots_ok = util::snapshots_supported_at(&g.snapshot_dir());
    let snapshot_ready = o.snapshot && snapshots_ok && g.snapshot_dir().is_dir();
    if o.snapshot && !snapshots_ok {
        log("overlayfs/aufs: quick-boot snapshots are unsupported here; cold booting");
    } else if snapshot_ready {
        log("loading quickboot snapshot");
    } else if o.snapshot {
        log("no saved snapshot yet; cold booting and saving one");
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
    let mut boot = avd::wait_boot(&adb, Duration::from_secs(o.timeout), Some(g.port));
    if snapshot_ready && boot.is_err() {
        log("quick-boot snapshot failed to boot; falling back to a cold boot");
        let _ = fs::remove_dir_all(g.snapshot_dir());
        avd::stop(g.port);
        std::thread::sleep(Duration::from_secs(2));
        avd::launch(&g, o.memory, o.cores, None, o.wipe)?;
        boot = avd::wait_boot(&adb, Duration::from_secs(o.timeout), Some(g.port));
    }
    let mut secs = boot?;
    avd::configure(&adb, o.bluetooth);
    let mut display = wait_display(&adb, Duration::from_secs(90));
    if snapshot_ready && display.as_ref().map_or(false, |d| !d.live()) {
        log("quick-boot snapshot came up black; falling back to a cold boot");
        let _ = fs::remove_dir_all(g.snapshot_dir());
        adb.reboot()?;
        secs = avd::wait_boot(&adb, Duration::from_secs(o.timeout), Some(g.port))?;
        avd::configure(&adb, o.bluetooth);
        display = wait_display(&adb, Duration::from_secs(90));
    }
    // Only seed a snapshot on the first cold boot. A snapshot that loads black
    // is deleted by the fallback above and not re-saved, so `--fast` cannot
    // lock the AVD into a black-screen loop.
    if o.snapshot && snapshots_ok && !snapshot_ready && display.as_ref().map_or(true, |d| d.live()) {
        if avd::save_snapshot(&adb).is_ok() {
            log("quickboot snapshot saved");
        }
    }
    let props = adb.props();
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
    if g.translation {
        log(&format!(
            "arm64-v8a compatibility layer active: guest abilist is {}; install arm64 APKs normally",
            props.abilist
        ));
    }
    ctx.emit(
        &g.serial(),
        &format!(
            "{{\"serial\":{},\"booted\":true,\"reused\":false,\"boot_seconds\":{},\"wall_seconds\":{},\"android\":{},\"sdk\":{},\"abi\":{},\"requested_abi\":{},\"translation\":{},\"arm64\":{},\"native_bridge\":{},\"abilist\":{},\"snapshot\":{},\"display_live\":{},\"gpu\":{},\"gpu_backend\":{},\"gpu_reason\":{},\"accel\":{}}}",
            jstr(&g.serial()),
            secs,
            started.elapsed().as_secs(),
            jstr(&props.release),
            jstr(&props.sdk),
            jstr(&props.abi),
            jstr(&g.requested_abi),
            g.translation,
            jstr(adb::arm64_mode(&props.abi, &props.abilist, &props.native_bridge)),
            jstr(&props.native_bridge),
            jstr(&props.abilist),
            snapshot_ready,
            display.as_ref().map(|d| d.live()).unwrap_or(false),
            jstr(&g.gpu),
            jstr(gpu_plan.backend.name()),
            jstr(&gpu_plan.reason),
            jstr(avd::accel())
        ),
    );
    Ok(())
}

pub fn pool(
    ctx: &Ctx,
    sub: &str,
    count: u16,
    base_port: u16,
    opts: &UpOpts,
    allow_slow: bool,
) -> Result<(), String> {
    let state = util::home().join(".statica/pool.tsv");
    match sub {
        "up" => {
            if count == 0 {
                return Err("pool up needs a count greater than zero".into());
            }
            if count > 1 && !Path::new("/dev/kvm").exists() && !allow_slow {
                return Err(format!(
                    "this host has no /dev/kvm: {count} TCG guests will starve each other (system_server ANRs/crashes). \
                     Pass --allow-slow to try anyway, or run one guest at a time."
                ));
            }
            let mut rows = Vec::new();
            for i in 0..count {
                let port = base_port
                    .checked_add(i)
                    .ok_or("pool port overflow")?;
                let mut o = opts.clone();
                o.port = Some(port);
                o.snapshot = false;
                log(&format!("pool: starting port {port} ({}/{count})", i + 1));
                up(ctx, &o)?;
                let mut pg = Guest::new(o.api, o.image.clone(), o.abi.clone(), Some(port));
                pg.memory_mb = o.memory;
                pg.cores = o.cores;
                avd::apply_abi_plan(&mut pg)?;
                rows.push(format!("{port}\t{}\n", pg.name()));
                let _ = fs::write(&state, rows.concat());
            }
            let body = rows.concat();
            ctx.emit(
                &format!("pool up: {count} guest(s) from {base_port}\n{body}"),
                &format!("{{\"pool\":\"up\",\"count\":{count},\"base_port\":{base_port}}}"),
            );
            Ok(())
        }
        "down" => {
            let text = fs::read_to_string(&state).unwrap_or_default();
            let mut stopped = 0usize;
            for line in text.lines() {
                if let Some(port) = line.split_whitespace().next().and_then(|p| p.parse::<u16>().ok()) {
                    if avd::stop(port) {
                        stopped += 1;
                    }
                }
            }
            let _ = fs::remove_file(&state);
            ctx.emit(
                &format!("pool down: stopped {stopped} guest(s)"),
                &format!("{{\"pool\":\"down\",\"stopped\":{stopped}}}"),
            );
            Ok(())
        }
        "status" => {
            let text = fs::read_to_string(&state).unwrap_or_default();
            let mut rows = Vec::new();
            for line in text.lines() {
                let mut it = line.split_whitespace();
                let port = it.next().and_then(|p| p.parse::<u16>().ok());
                let avd = it.next().unwrap_or("?");
                if let Some(port) = port {
                    let serial = format!("emulator-{port}");
                    let state = Adb::new(&serial)
                        .ok()
                        .map(|a| if a.booted() { "running" } else if a.alive() { "booting" } else { "stopped" })
                        .unwrap_or("stopped");
                    rows.push(format!("{port}\t{avd}\t{state}"));
                }
            }
            if rows.is_empty() {
                rows.push("(no pool; run `statica pool up N`)".into());
            }
            let body = rows.join("\n");
            ctx.emit(&body, &format!("{{\"pool\":{}}}", jstr(&body)));
            Ok(())
        }
        other => Err(format!("pool: unknown {other:?} (up|down|status)")),
    }
}

pub fn down(ctx: &Ctx, all: bool, save: bool) -> Result<(), String> {
    if save {
        if let Ok(adb) = ctx.adb() {
            match avd::save_snapshot(&adb) {
                Ok(()) => log("saved quick-boot snapshot"),
                Err(e) => log(&format!("snapshot save skipped: {e}")),
            }
        }
    }
    if all {
        let mut stopped = Vec::new();
        for d in adb::devices() {
            match adb::parse_emulator_port(&d.serial) {
                Some(port) => {
                    if avd::stop(port) {
                        stopped.push(d.serial);
                    }
                }
                None => {
                    if let Ok(a) = Adb::new(&d.serial) {
                        a.emu_kill();
                    }
                    if d.serial.contains(':') && adb::disconnect(&d.serial).is_ok() {
                        stopped.push(d.serial);
                    }
                }
            }
        }
        log(&format!("stopped {} device(s)", stopped.len()));
        ctx.emit("", &format!("{{\"stopped\":{}}}", stopped.len()));
        return Ok(());
    }
    let ok = match ctx.port {
        Some(port) => avd::stop(port),
        None => {
            let adb = ctx.adb()?;
            let killed = adb.emu_kill();
            let disconnected = ctx.serial.contains(':') && adb::disconnect(&ctx.serial).is_ok();
            killed || disconnected
        }
    };
    if ok {
        log(&format!("stopped {}", ctx.serial));
    } else {
        log("no device to stop");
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
        let mut abilist = String::new();
        let mut bridge = String::new();
        let mut boot = String::new();
        let mut state = d.state.clone();
        if state == "offline" {
            let mut confirmed = 0u8;
            if let Ok(a) = Adb::new(&d.serial) {
                for _ in 0..2 {
                    if a.state().as_deref() == Some("offline") {
                        confirmed += 1;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
            if confirmed >= 2 {
                log(&format!("{} is offline; trying adb recovery", d.serial));
                if let Ok(true) = adb::recover_offline(&d.serial) {
                    state = "device".to_string();
                }
            }
        }
        if state == "device" {
            if let Ok(a) = Adb::new(&d.serial) {
                let p = a.props();
                release = p.release;
                sdk = p.sdk;
                abi = p.abi;
                abilist = p.abilist;
                bridge = p.native_bridge;
                boot = p.boot_completed;
            }
        }
        let booted = boot == "1";
        // `native`, `translated` (libndk/libhoudini) or `unsupported`.
        let arm64 = adb::arm64_mode(&abi, &abilist, &bridge);
        let translated = arm64 == "translated";
        rows.push(format!(
            "{}  state={}  android={}  api={}  abi={}  arm64={}  booted={}",
            d.serial,
            state,
            if release.is_empty() { "-" } else { &release },
            if sdk.is_empty() { "-" } else { &sdk },
            if abi.is_empty() { "-" } else { &abi },
            arm64,
            booted
        ));
        json.push(format!(
            "{{\"serial\":{},\"state\":{},\"android\":{},\"sdk\":{},\"abi\":{},\"abilist\":{},\"native_bridge\":{},\"arm64\":{},\"translation\":{},\"booted\":{}}}",
            jstr(&d.serial),
            jstr(&state),
            jstr(&release),
            jstr(&sdk),
            jstr(&abi),
            jstr(&abilist),
            jstr(&bridge),
            jstr(arm64),
            translated,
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
    avd::configure(&adb, false);
    log(&format!("booted in {secs}s"));
    ctx.emit("", &format!("{{\"booted\":true,\"seconds\":{secs}}}"));
    Ok(())
}

fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk_files(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

#[derive(Default)]
struct InstallPlan {
    apks: Vec<PathBuf>,
    /// APKs that must be installed together (`install-multiple`): a split set
    /// from one `.apks`/`.xapk` or one directory. Separate `--apk` files are
    /// separate groups and install one by one.
    groups: Vec<Vec<PathBuf>>,
    obbs: Vec<PathBuf>,
    imports: Vec<PathBuf>,
    temps: Vec<PathBuf>,
}

impl InstallPlan {
    fn cleanup(&self) {
        for d in &self.temps {
            let _ = fs::remove_dir_all(d);
        }
    }
}

fn unzip_to(file: &Path, dest: &Path) -> Result<(), String> {
    let status = Command::new("unzip")
        .args(["-o", "-q"])
        .arg(file)
        .arg("-d")
        .arg(dest)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|e| format!("unzip {}: {e}", file.display()))?;
    if !status.success() {
        return Err(format!("could not extract {}", file.display()));
    }
    Ok(())
}

fn temp_dir(tag: &str) -> Result<PathBuf, String> {
    let d = std::env::temp_dir().join(format!(
        "statica-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    util::ensure_dir(&d)?;
    Ok(d)
}

/// Accept APKs, directories, `.apks`/`.xapk` bundles, loose `.obb` files and
/// Minecraft packs. Bundles are unpacked into a temp dir that the caller
/// removes after install.
fn plan_install(paths: &[String]) -> Result<InstallPlan, String> {
    let mut plan = InstallPlan::default();
    for raw in paths {
        let path = PathBuf::from(raw);
        if !path.exists() {
            return Err(format!("{} does not exist", path.display()));
        }
        if path.is_dir() {
            let found: Vec<PathBuf> = walk_files(&path)
                .into_iter()
                .filter(|p| p.extension().map(|e| e.eq_ignore_ascii_case("apk")).unwrap_or(false))
                .collect();
            if found.is_empty() {
                return Err(format!("no .apk files in {}", path.display()));
            }
            plan.groups.push(found.clone());
            plan.apks.extend(found);
            continue;
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "apk" => {
                plan.groups.push(vec![path.clone()]);
                plan.apks.push(path);
            }
            "apks" | "xapk" => {
                let tmp = temp_dir(&ext)?;
                unzip_to(&path, &tmp)?;
                let files = walk_files(&tmp);
                let mut apks: Vec<PathBuf> = files
                    .iter()
                    .filter(|p| p.extension().map(|e| e.eq_ignore_ascii_case("apk")).unwrap_or(false))
                    .cloned()
                    .collect();
                apks.sort();
                if apks.is_empty() {
                    let _ = fs::remove_dir_all(&tmp);
                    return Err(format!("{} contains no .apk files", path.display()));
                }
                plan.groups.push(apks.clone());
                plan.apks.extend(apks);
                plan.obbs.extend(
                    files
                        .iter()
                        .filter(|p| p.extension().map(|e| e.eq_ignore_ascii_case("obb")).unwrap_or(false))
                        .cloned(),
                );
                plan.temps.push(tmp);
            }
            "obb" => plan.obbs.push(path),
            "mcpack" | "mcworld" | "mcaddon" | "mcstructure" => plan.imports.push(path),
            other => {
                return Err(format!(
                    "{}: unsupported file type {other:?} (apk|apks|xapk|obb|mcpack|mcworld|mcaddon)",
                    path.display()
                ))
            }
        }
    }
    Ok(plan)
}

fn push_obbs(adb: &Adb, pkg: &str, obbs: &[PathBuf]) -> Result<usize, String> {
    if obbs.is_empty() {
        return Ok(0);
    }
    if pkg.is_empty() {
        return Err("pushing .obb files needs a package: pass --pkg <package>".into());
    }
    let dir = format!("/sdcard/Android/obb/{pkg}");
    adb.sh(&format!("mkdir -p {}", shq(&dir)))?;
    for o in obbs {
        let name = o
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "asset.obb".into());
        adb.out(&["push", &o.display().to_string(), &format!("{dir}/{name}")])?;
    }
    Ok(obbs.len())
}

fn import_packs(adb: &Adb, packs: &[PathBuf]) -> Result<usize, String> {
    if packs.is_empty() {
        return Ok(0);
    }
    adb.sh("mkdir -p /sdcard/Download")?;
    for f in packs {
        let name = f
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "pack.mcpack".into());
        let dest = format!("/sdcard/Download/{name}");
        adb.out(&["push", &f.display().to_string(), &dest])?;
        // Minecraft registers VIEW filters for these extensions; the app shows
        // its own import confirmation.
        let uri = shq(&format!("file://{dest}"));
        let _ = adb.out(&[
            "shell",
            "am",
            "start",
            "-a",
            "android.intent.action.VIEW",
            "-d",
            &uri,
            "-t",
            "application/octet-stream",
        ]);
    }
    Ok(packs.len())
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

pub fn install(
    ctx: &Ctx,
    paths: &[String],
    replace_system: bool,
    pkg_hint: Option<&str>,
    abi: Option<&str>,
    aot: bool,
) -> Result<(), String> {
    let plan = plan_install(paths)?;
    let adb = match ctx.adb() {
        Ok(a) => a,
        Err(e) => {
            plan.cleanup();
            return Err(e);
        }
    };
    let result = (|| -> Result<(), String> {
        let started = Instant::now();
        let mut pkg = pkg_hint.unwrap_or("").to_string();
        let mut ms = 0u128;
        for group in &plan.groups {
            let mut args: Vec<String> = vec!["install".into(), "-r".into(), "-g".into(), "-t".into()];
            if group.len() > 1 {
                args[0] = "install-multiple".into();
            }
            if let Some(abi) = abi {
                args.push("--abi".into());
                args.push(abi.to_string());
            }
            for a in group {
                args.push(a.display().to_string());
            }
            let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
            let group_pkg = if pkg.is_empty() {
                group
                    .first()
                    .and_then(|p| apk_info(p).ok())
                    .map(|i| i.package)
                    .unwrap_or_default()
            } else {
                pkg.clone()
            };
            let first = adb.out(&refs);
            let out = match first {
                Ok(o) if o.contains("Success") => o,
                Ok(_) if replace_system => replace_system_apk(&adb, &group_pkg, &refs)?,
                Ok(o) => return Err(format!("install failed: {o}")),
                Err(e) if e.contains("UPDATE_INCOMPATIBLE") && !group_pkg.is_empty() => {
                    // A debug rebuild signed with another key cannot replace the installed copy.
                    if replace_system {
                        replace_system_apk(&adb, &group_pkg, &refs)?
                    } else {
                        log(&format!(
                            "signature mismatch for {group_pkg}: removing the installed copy (its data is lost) and retrying"
                        ));
                        let _ = adb.out(&["uninstall", &group_pkg]);
                        adb.out(&refs)?
                    }
                }
                Err(e) => return Err(format!("install failed: {e}")),
            };
            if !out.contains("Success") {
                return Err(format!("install failed: {out}"));
            }
            if pkg.is_empty() {
                pkg = group_pkg;
            }
            ms = started.elapsed().as_millis();
            log(&format!(
                "installed {} apk(s) in {ms}ms",
                group.len()
            ));
        }
        if aot && !pkg.is_empty() {
            compile_best_effort(&adb, &pkg, "speed");
        }
        let obbs = push_obbs(&adb, &pkg, &plan.obbs)?;
        let imports = import_packs(&adb, &plan.imports)?;
        if plan.apks.is_empty() && obbs == 0 && imports == 0 {
            return Err("nothing to install: pass an apk, .apks/.xapk bundle, .obb, or Minecraft pack".into());
        }
        ctx.emit(
            &format!(
                "installed {} apk(s), {} obb(s), {} pack(s){}",
                plan.apks.len(),
                obbs,
                imports,
                if pkg.is_empty() { String::new() } else { format!(" ({pkg})") }
            ),
            &format!(
                "{{\"installed\":{},\"package\":{},\"ms\":{},\"obbs\":{},\"packs\":{},\"aot\":{}}}",
                plan.apks.len(),
                jstr(&pkg),
                ms,
                obbs,
                imports,
                aot
            ),
        );
        Ok(())
    })();
    plan.cleanup();
    result
}

pub const COMPILE_MODES: [&str; 3] = ["speed", "speed-profile", "quicken"];

/// AOT-compile an installed package. Under TCG a fully compiled app skips the
/// interpreter warm-up that otherwise triggers startup ANRs.
pub fn compile(ctx: &Ctx, pkg: &str, mode: &str) -> Result<(), String> {
    if !COMPILE_MODES.contains(&mode) {
        return Err(format!(
            "unknown compile mode {mode:?}; choose one of {}",
            COMPILE_MODES.join(", ")
        ));
    }
    let adb = ctx.adb()?;
    let started = Instant::now();
    let out = adb.sh(&format!("cmd package compile -m {mode} -f {}", shq(pkg)))?;
    let ms = started.elapsed().as_millis();
    let msg = out.trim().to_string();
    ctx.emit(
        &format!("compiled {pkg} ({mode}) in {ms}ms: {msg}"),
        &format!(
            "{{\"package\":{},\"mode\":{},\"duration_ms\":{},\"output\":{}}}",
            jstr(pkg),
            jstr(mode),
            ms,
            jstr(&msg)
        ),
    );
    Ok(())
}

fn compile_best_effort(adb: &Adb, pkg: &str, mode: &str) {
    match adb.sh(&format!("cmd package compile -m {mode} -f {}", shq(pkg))) {
        Ok(o) => log(&format!("AOT {mode}: {}", o.trim())),
        Err(e) => log(&format!("warning: AOT compile ({mode}) failed: {e}")),
    }
}

pub fn uninstall(ctx: &Ctx, pkg: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.out(&["uninstall", pkg])?;
    ctx.emit(&format!("uninstalled {pkg}"), &format!("{{\"uninstalled\":{}}}", jstr(pkg)));
    Ok(())
}

pub fn clear(ctx: &Ctx, pkg: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let out = adb.sh(&format!("pm clear {}", shq(pkg)))?;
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
    adb.sh(&format!("am force-stop {}", shq(pkg)))?;
    ctx.emit(&format!("stopped {pkg}"), &format!("{{\"stopped\":{}}}", jstr(pkg)));
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchAction {
    Tap(i32, i32),
    Swipe(i32, i32, i32, i32, Option<u64>),
    Key(String),
    Sleep(u64),
    Shot(PathBuf),
}

impl BatchAction {
    fn shell_line(&self) -> Option<String> {
        match self {
            BatchAction::Tap(x, y) => Some(format!("input tap {x} {y}")),
            BatchAction::Swipe(x1, y1, x2, y2, ms) => Some(match ms {
                Some(ms) => format!("input swipe {x1} {y1} {x2} {y2} {ms}"),
                None => format!("input swipe {x1} {y1} {x2} {y2}"),
            }),
            BatchAction::Key(code) => Some(format!("input keyevent {code}")),
            BatchAction::Sleep(ms) => Some(format!(
                "sleep {}.{:03}",
                ms / 1000,
                ms % 1000
            )),
            BatchAction::Shot(_) => None,
        }
    }
}

fn batch_int(tok: Option<&str>, what: &str, line: usize) -> Result<i32, String> {
    let raw = tok.ok_or_else(|| format!("line {line}: {what} needs a numeric argument"))?;
    let v = raw
        .parse::<i32>()
        .map_err(|_| format!("line {line}: {what} is not a number: {raw:?}"))?;
    if !(0..=100_000).contains(&v) {
        return Err(format!("line {line}: {what} {v} is outside 0..100000"));
    }
    Ok(v)
}

fn parse_batch_line(raw: &str, line: usize) -> Result<Option<BatchAction>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return Ok(None);
    }
    let (verb, rest) = trimmed.split_once(char::is_whitespace).unwrap_or((trimmed, ""));
    let rest = rest.trim();
    match verb {
        "tap" => {
            let t: Vec<&str> = rest.split_whitespace().collect();
            if t.len() != 2 {
                return Err(format!("line {line}: tap needs X Y"));
            }
            Ok(Some(BatchAction::Tap(
                batch_int(t.first().copied(), "tap x", line)?,
                batch_int(t.get(1).copied(), "tap y", line)?,
            )))
        }
        "swipe" => {
            let t: Vec<&str> = rest.split_whitespace().collect();
            if !(4..=5).contains(&t.len()) {
                return Err(format!("line {line}: swipe needs X1 Y1 X2 Y2 [MS]"));
            }
            let ms = match t.get(4) {
                Some(v) => Some(
                    v.parse::<u64>()
                        .map_err(|_| format!("line {line}: swipe duration is not a number: {v:?}"))?,
                ),
                None => None,
            };
            if ms.is_some_and(|m| m > 600_000) {
                return Err(format!("line {line}: swipe duration over 600000 ms"));
            }
            Ok(Some(BatchAction::Swipe(
                batch_int(t.first().copied(), "swipe x1", line)?,
                batch_int(t.get(1).copied(), "swipe y1", line)?,
                batch_int(t.get(2).copied(), "swipe x2", line)?,
                batch_int(t.get(3).copied(), "swipe y2", line)?,
                ms,
            )))
        }
        "key" => {
            let t: Vec<&str> = rest.split_whitespace().collect();
            if t.len() != 1 {
                return Err(format!("line {line}: key needs one KEYCODE"));
            }
            let code = t[0];
            if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return Err(format!("line {line}: invalid key code {code:?}"));
            }
            Ok(Some(BatchAction::Key(code.to_string())))
        }
        "sleep" => {
            let t: Vec<&str> = rest.split_whitespace().collect();
            if t.len() != 1 {
                return Err(format!("line {line}: sleep needs milliseconds"));
            }
            let ms = t[0]
                .parse::<u64>()
                .map_err(|_| format!("line {line}: sleep is not a number: {:?}", t[0]))?;
            if ms > 600_000 {
                return Err(format!("line {line}: sleep over 600000 ms"));
            }
            Ok(Some(BatchAction::Sleep(ms)))
        }
        "shot" => {
            if rest.is_empty() {
                return Err(format!("line {line}: shot needs a local path"));
            }
            if rest.contains('\0') {
                return Err(format!("line {line}: shot path contains NUL"));
            }
            Ok(Some(BatchAction::Shot(PathBuf::from(rest))))
        }
        other => Err(format!(
            "line {line}: unknown action {other:?}; use tap, swipe, key, sleep or shot"
        )),
    }
}

pub fn parse_batch(text: &str) -> Result<Vec<BatchAction>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if let Some(action) = parse_batch_line(line, i + 1)? {
            out.push(action);
        }
    }
    Ok(out)
}

/// One remote shell invocation for a run of actions between screenshots.
fn batch_script(actions: &[BatchAction], keep_going: bool) -> String {
    let mut body = String::new();
    if keep_going {
        body.push_str("rc=0\n");
    }
    for action in actions {
        let Some(line) = action.shell_line() else {
            continue;
        };
        if keep_going {
            body.push_str(&format!("{line} || rc=$?\n"));
        } else {
            body.push_str(&line);
            body.push('\n');
        }
    }
    if keep_going {
        body.push_str("test $rc -eq 0");
        body
    } else {
        format!("( set -e\n{body})")
    }
}

trait BatchRunner {
    fn shell(&mut self, script: &str) -> Result<String, String>;
    fn shot(&mut self, path: &Path) -> Result<u64, String>;
}

#[derive(Default)]
struct BatchReport {
    actions: usize,
    steps: usize,
    failures: Vec<String>,
    shots: Vec<(PathBuf, u64)>,
    output: Vec<String>,
}

fn run_batch_plan(
    actions: &[BatchAction],
    keep_going: bool,
    runner: &mut impl BatchRunner,
) -> BatchReport {
    let mut report = BatchReport {
        actions: actions.len(),
        ..Default::default()
    };
    let mut i = 0;
    while i < actions.len() {
        if let BatchAction::Shot(path) = &actions[i] {
            report.steps += 1;
            match runner.shot(path) {
                Ok(bytes) => report.shots.push((path.clone(), bytes)),
                Err(e) => {
                    report.failures.push(format!("shot {}: {e}", path.display()));
                    if !keep_going {
                        break;
                    }
                }
            }
            i += 1;
            continue;
        }
        let start = i;
        while i < actions.len() && !matches!(actions[i], BatchAction::Shot(_)) {
            i += 1;
        }
        report.steps += 1;
        let script = batch_script(&actions[start..i], keep_going);
        match runner.shell(&script) {
            Ok(out) => {
                if !out.trim().is_empty() {
                    report.output.push(out);
                }
            }
            Err(e) => {
                report.failures.push(e);
                if !keep_going {
                    break;
                }
            }
        }
    }
    report
}

struct AdbBatch<'a> {
    adb: &'a Adb,
    channel: Option<crate::adb_proto::ShellChannel>,
    timeout: Duration,
}

impl BatchRunner for AdbBatch<'_> {
    fn shell(&mut self, script: &str) -> Result<String, String> {
        if let Some(ch) = self.channel.as_mut() {
            let (out, code) = ch
                .run(script, self.timeout)
                .map_err(|e| format!("persistent shell: {e}"))?;
            if code == 0 {
                Ok(out)
            } else {
                Err(format!(
                    "action failed in persistent shell (exit {code}){}",
                    if out.trim().is_empty() {
                        String::new()
                    } else {
                        format!(": {}", out.trim())
                    }
                ))
            }
        } else {
            let (code, out) = self.adb.shell_script(script, self.timeout)?;
            if code == 0 {
                Ok(out)
            } else {
                Err(format!(
                    "action failed (exit {code}){}",
                    if out.trim().is_empty() {
                        String::new()
                    } else {
                        format!(": {}", out.trim())
                    }
                ))
            }
        }
    }

    fn shot(&mut self, path: &Path) -> Result<u64, String> {
        let bytes = capture_png(self.adb)?;
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                util::ensure_dir(dir)?;
            }
        }
        fs::write(path, &bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
        Ok(bytes.len() as u64)
    }
}

pub fn batch(
    ctx: &Ctx,
    source: Option<&Path>,
    keep_going: bool,
    timeout: u64,
) -> Result<(), String> {
    let mut text = String::new();
    match source {
        Some(path) if path != Path::new("-") => {
            text = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        }
        _ => {
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| format!("read stdin: {e}"))?;
        }
    }
    let actions = parse_batch(&text)?;
    if actions.is_empty() {
        return Err("batch has no actions".into());
    }
    let adb = ctx.adb()?;
    let timeout = Duration::from_secs(timeout.clamp(1, 86_400));
    let channel = if std::env::var("STATICA_NO_TCP").ok().as_deref() == Some("1") {
        None
    } else {
        match crate::adb_proto::ShellChannel::open(&ctx.serial, Duration::from_secs(3)) {
            Ok(ch) => Some(ch),
            Err(e) => {
                log(&format!(
                    "persistent shell unavailable ({e}); batching into one adb shell per screenshot segment"
                ));
                None
            }
        }
    };
    let started = Instant::now();
    let mut runner = AdbBatch {
        adb: &adb,
        channel,
        timeout,
    };
    let report = run_batch_plan(&actions, keep_going, &mut runner);
    if let Some(ch) = runner.channel.take() {
        ch.close();
    }
    let ms = started.elapsed().as_millis();
    let exit = if report.failures.is_empty() { 0 } else { 1 };
    let human = format!(
        "batch: {} action(s), {} step(s), {} shot(s), exit={exit} ({} ms){}",
        report.actions,
        report.steps,
        report.shots.len(),
        ms,
        if report.failures.is_empty() {
            String::new()
        } else {
            format!("\nfailures:\n- {}", report.failures.join("\n- "))
        }
    );
    let shots = report
        .shots
        .iter()
        .map(|(p, n)| {
            format!(
                "{{\"path\":{},\"bytes\":{}}}",
                jstr(&p.display().to_string()),
                n
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    ctx.emit(
        &human,
        &format!(
            "{{\"actions\":{},\"steps\":{},\"exit\":{},\"shots\":[{}],\"failures\":[{}],\"output\":{},\"duration_ms\":{}}}",
            report.actions,
            report.steps,
            exit,
            shots,
            report.failures.iter().map(|f| jstr(f)).collect::<Vec<_>>().join(","),
            jstr(&report.output.join("\n")),
            ms
        ),
    );
    if exit == 0 {
        Ok(())
    } else {
        Err(format!(
            "batch failed: {} of {} step(s)",
            report.failures.len(),
            report.steps
        ))
    }
}

fn capture_png(adb: &Adb) -> Result<Vec<u8>, String> {
    let mut last = String::new();
    for attempt in 0..6 {
        if attempt == 2 {
            let _ = adb.sh("am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS >/dev/null 2>&1");
        }
        match adb.exec_out(&["exec-out", "screencap", "-p"]) {
            Ok(bytes) if bytes.len() > 1024 && bytes.starts_with(&[0x89, b'P', b'N', b'G']) => {
                return Ok(bytes);
            }
            Ok(bytes) => last = format!("screencap returned {} bytes", bytes.len()),
            Err(e) => last = e,
        }
        std::thread::sleep(Duration::from_millis(400));
    }
    Err(format!("screenshot failed: {last}"))
}

pub fn shot(ctx: &Ctx, out: &Path) -> Result<(), String> {
    let adb = ctx.adb()?;
    let bytes = capture_png(&adb)?;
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
    Ok(())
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
/// Poll the framebuffer until it renders or `timeout` elapses. SwiftShader needs
/// a few seconds after `boot_completed` before the launcher draws a real frame.
fn wait_display(adb: &Adb, timeout: Duration) -> Option<ScreenStats> {
    let start = Instant::now();
    loop {
        let stats = screen_stats(adb);
        if stats.as_ref().map_or(false, |d| d.live()) || start.elapsed() >= timeout {
            return stats;
        }
        std::thread::sleep(Duration::from_secs(3));
    }
}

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
    // A stale dump from an earlier run must never pass as this run's tree.
    let _ = adb.sh("rm -f /data/local/tmp/statica-ui.xml >/dev/null 2>&1");
    let start = Instant::now();
    let mut last: Option<String> = None;
    let mut timed_out = false;
    for attempt in 0..5 {
        if start.elapsed() >= timeout {
            timed_out = true;
            break;
        }
        if attempt == 2 {
            let _ = adb.sh("am broadcast -a android.intent.action.CLOSE_SYSTEM_DIALOGS >/dev/null 2>&1");
        }
        let remain = timeout.saturating_sub(start.elapsed()).as_secs().max(2).min(45);
        // --compressed shrinks huge trees enough that uiautomator can finish.
        let finished = shell_bounded(
            adb,
            "uiautomator dump --compressed /data/local/tmp/statica-ui.xml >/dev/null 2>&1",
            remain,
        );
        if let Ok(bytes) = adb.exec_out(&["exec-out", "cat", "/data/local/tmp/statica-ui.xml"]) {
            let xml = String::from_utf8_lossy(&bytes).to_string();
            if xml.contains("<hierarchy") {
                if finished {
                    return Ok((xml, false));
                }
                last = Some(xml);
            }
        }
        if !finished {
            timed_out = true;
            break;
        }
        if start.elapsed() >= timeout {
            timed_out = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(600));
    }
    if let Some(xml) = last {
        return Ok((xml, true));
    }
    Err(format!(
        "uiautomator produced no hierarchy within {}s; the app's tree is likely huge — rerun with --timeout N{}",
        timeout.as_secs(),
        if timed_out { " or --partial to keep whatever is on the device" } else { "" }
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
                "{{\"text\":{},\"desc\":{},\"class\":{},\"id\":{},\"package\":{},\"clickable\":{},\"focused\":{},\"scrollable\":{},\"checkable\":{},\"checked\":{},\"enabled\":{},\"selected\":{},\"password\":{},\"depth\":{},\"bounds\":[{},{},{},{}]}}",
                jstr(&n.text),
                jstr(&n.desc),
                jstr(&n.class),
                jstr(&n.id),
                jstr(&n.package),
                n.clickable,
                n.focused,
                n.scrollable,
                n.checkable,
                n.checked,
                n.enabled,
                n.selected,
                n.password,
                n.depth,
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

pub fn tap_text(ctx: &Ctx, query: &str, timeout_s: u64) -> Result<(), String> {
    let adb = ctx.adb()?;
    let (xml, _trunc) = ui_dump(&adb, Duration::from_secs(timeout_s.max(5)))?;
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

/// `input text` needs spaces as `%s`; the device's shell needs everything else
/// protected from expansion. `shq` single-quotes, so `"`, `&`, `;`, `$`, `\`
/// and friends stay literal.
fn input_text_arg(s: &str) -> String {
    s.replace(' ', "%s")
}

/// Standard base64, used to ship text to ADBKeyboard without the shell
/// mangling quotes, `$`, newlines or non-ASCII bytes.
fn b64(input: &[u8]) -> String {
    const TAB: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(TAB[(n >> 18) as usize & 63] as char);
        out.push(TAB[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { TAB[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { TAB[n as usize & 63] as char } else { '=' });
    }
    out
}

pub fn text(ctx: &Ctx, s: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    // Non-ASCII, newlines and other control characters break the stock
    // `input text` keymap, so route them through ADBKeyboard.
    let needs_ime = !s.is_ascii() || s.chars().any(|c| c.is_control());
    if needs_ime {
        let installed = adb
            .sh_try("pm path com.android.adbkeyboard 2>/dev/null")
            .is_some_and(|o| !o.trim().is_empty());
        if installed {
            let prev = adb
                .sh("settings get secure default_input_method")
                .unwrap_or_default()
                .trim()
                .to_string();
            adb.sh("ime enable com.android.adbkeyboard/.AdbIME")?;
            adb.sh("ime set com.android.adbkeyboard/.AdbIME")?;
            let payload = b64(s.as_bytes());
            let sent = adb.sh(&format!(
                "am broadcast -a ADB_INPUT_B64 --es msg {}",
                shq(&payload)
            ));
            if !prev.is_empty() && prev != "null" {
                let _ = adb.sh(&format!(
                    "settings put secure default_input_method {}",
                    shq(&prev)
                ));
            }
            sent?;
            ctx.emit(
                &format!("typed {s:?} via ADBKeyboard (base64)"),
                &format!("{{\"typed\":{},\"ime\":\"adbkeyboard\"}}", jstr(s)),
            );
            return Ok(());
        }
        return Err(
            "non-ASCII or control text needs ADBKeyboard (com.android.adbkeyboard) installed and enabled; the stock `input text` throws a NullPointerException for characters outside its keymap".to_string(),
        );
    }
    let arg = input_text_arg(s);
    adb.sh(&format!("input text {}", shq(&arg)))?;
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
        "BUTTON_A" | "GAMEPAD_A" => "96".to_string(),
        "BUTTON_B" | "GAMEPAD_B" => "97".to_string(),
        "BUTTON_C" => "98".to_string(),
        "BUTTON_X" | "GAMEPAD_X" => "99".to_string(),
        "BUTTON_Y" | "GAMEPAD_Y" => "100".to_string(),
        "BUTTON_Z" => "101".to_string(),
        "BUTTON_L1" => "102".to_string(),
        "BUTTON_R1" => "103".to_string(),
        "BUTTON_L2" => "104".to_string(),
        "BUTTON_R2" => "105".to_string(),
        "BUTTON_THUMBL" => "106".to_string(),
        "BUTTON_THUMBR" => "107".to_string(),
        "BUTTON_START" => "108".to_string(),
        "BUTTON_SELECT" => "109".to_string(),
        "BUTTON_MODE" => "110".to_string(),
        "DPAD_UP" => "19".to_string(),
        "DPAD_DOWN" => "20".to_string(),
        "DPAD_LEFT" => "21".to_string(),
        "DPAD_RIGHT" => "22".to_string(),
        "DPAD_CENTER" => "23".to_string(),
        other if other.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') => other.to_string(),
        _ => return Err(format!("unknown key: {name}")),
    };
    adb.sh(&format!("input keyevent {}", shq(&code)))?;
    ctx.emit(&format!("key {name}"), &format!("{{\"key\":{},\"code\":{}}}", jstr(name), jstr(&code)));
    Ok(())
}

pub fn wait_text(ctx: &Ctx, query: &str, timeout: u64) -> Result<(), String> {
    let adb = ctx.adb()?;
    let started = Instant::now();
    let deadline = started + Duration::from_secs(timeout);
    loop {
        if let Ok((xml, _trunc)) = ui_dump(&adb, Duration::from_secs(20)) {
            let nodes = ui::parse(&xml);
            if let Some(n) = ui::find(&nodes, query) {
                ctx.emit(
                    &format!("found {:?} after {}s", n.label(), started.elapsed().as_secs()),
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
        "bedrock" | "minecraft" => &[
            "MinecraftPE", "Minecraft", "mojang", "ContentLog", "Scripting", "FMOD", "PlayFab",
            "XboxLive", "Bedrock", "LevelDB",
        ],
        "berry" | "luau" | "scriptapi" => &["BerryAPI", "luau", "Luau", "Scripting", "ScriptApi"],
        "pojav" | "minecraft-java" => &["PojavLauncher", "jrelog", "LWJGL", "OpenGL", "GLFW"],
        _ => return None,
    })
}

pub struct LogOpts {
    pub crash: bool,
    pub pkg: Option<String>,
    pub lines: usize,
    pub engine: Option<String>,
    /// Extra tag substrings; comma-separated values are split.
    pub tags: Vec<String>,
    pub follow: bool,
    pub since: Option<String>,
    pub level: Option<char>,
    pub clear: bool,
}

fn level_rank(c: char) -> u8 {
    match c.to_ascii_uppercase() {
        'V' => 0,
        'D' => 1,
        'I' => 2,
        'W' => 3,
        'E' => 4,
        'F' => 5,
        _ => 2,
    }
}

/// threadtime: `MM-DD HH:MM:SS.mmm  PID  TID L Tag: msg` — level is field 5.
fn line_level(line: &str) -> Option<char> {
    let mut it = line.split_whitespace();
    it.next()?;
    it.next()?;
    it.next()?;
    it.next()?;
    let field = it.next()?;
    let mut chars = field.chars();
    let c = chars.next()?;
    if chars.next().is_some() || !"VDIWEF".contains(c) {
        return None;
    }
    Some(c)
}

fn log_keep(line: &str, min: char, tags: &[String], pkg: Option<&str>, pid: Option<&str>) -> bool {
    if let Some(level) = line_level(line) {
        if level_rank(level) < level_rank(min) {
            return false;
        }
    }
    if !tags.is_empty() {
        let lower = line.to_lowercase();
        if !tags.iter().any(|t| lower.contains(&t.to_lowercase())) {
            return false;
        }
    }
    if let Some(pkg) = pkg {
        let by_pid = pid.map(|p| line.contains(p)).unwrap_or(false);
        if !line.contains(pkg) && !by_pid {
            return false;
        }
    }
    true
}

pub fn logs(ctx: &Ctx, o: &LogOpts) -> Result<(), String> {
    let adb = ctx.adb()?;
    if o.clear {
        adb.out(&["logcat", "-c"])?;
        if !o.follow && !o.crash && o.pkg.is_none() && o.engine.is_none() && o.tags.is_empty() {
            ctx.emit("logcat cleared", "{\"cleared\":true}");
            return Ok(());
        }
    }
    let mut tags: Vec<String> = Vec::new();
    if let Some(engine) = &o.engine {
        if let Some(list) = engine_tags(engine) {
            tags.extend(list.iter().map(|s| s.to_string()));
        }
    }
    for t in &o.tags {
        for part in t.split(',') {
            let part = part.trim();
            if !part.is_empty() {
                tags.push(part.to_string());
            }
        }
    }
    let min = o.level.unwrap_or('V');
    let pkg = o.pkg.as_deref();
    let pid = pkg.and_then(|p| adb.pid_of(p));

    let mut args: Vec<String> = vec!["logcat".into(), "-v".into(), "threadtime".into()];
    if let Some(since) = &o.since {
        args.push("-T".into());
        args.push(since.clone());
    }
    if let Some(pid) = &pid {
        args.push("--pid".into());
        args.push(pid.clone());
    }
    if o.follow && o.crash {
        return Err("logs --crash cannot be combined with --follow; run --follow first, then logs --crash".into());
    }
    if o.follow {
        let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let mut child = adb.spawn_stream(&refs)?;
        if let Some(stdout) = child.stdout.take() {
            use std::io::{BufRead, BufReader, Write};
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if !log_keep(&line, min, &tags, pkg, pid.as_deref()) {
                    continue;
                }
                if ctx.json {
                    println!("{{\"line\":{}}}", jstr(&line));
                } else {
                    println!("{line}");
                }
                let _ = std::io::stdout().flush();
            }
        }
        let _ = child.kill();
        let _ = child.wait();
        return Ok(());
    }

    args.insert(1, "-d".into());
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let raw = adb.out(&refs)?;
    let mut hints = Vec::new();
    let filtered = if o.crash {
        let source = if tags.is_empty() {
            raw.clone()
        } else {
            raw.lines()
                .filter(|l| tags.iter().any(|t| l.to_lowercase().contains(&t.to_lowercase())))
                .collect::<Vec<_>>()
                .join("\n")
        };
        let blocks = crash_blocks(&source, pkg.unwrap_or(""));
        hints = crash_hints(&blocks);
        blocks.join("\n")
    } else {
        let keep: Vec<&str> = raw
            .lines()
            .filter(|l| log_keep(l, min, &tags, pkg, pid.as_deref()))
            .collect();
        keep[keep.len().saturating_sub(o.lines)..].join("\n")
    };
    if ctx.json {
        ctx.emit(
            "",
            &format!(
                "{{\"crash\":{},\"package\":{},\"lines\":{},\"crash_hints\":{},\"log\":{}}}",
                o.crash,
                jstr(pkg.unwrap_or("")),
                filtered.lines().count(),
                crash_hints_json(&hints),
                jstr(&filtered)
            ),
        );
    } else {
        println!("{filtered}");
        for hint in &hints {
            println!("hint [{}]: {}", hint.class, hint.summary);
        }
    }
    if o.crash && filtered.trim().is_empty() {
        log("no crash blocks found");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CrashHint {
    pub class: &'static str,
    pub summary: &'static str,
}

/// Classify a crash block without touching a device. Order matters: a
/// translator fault is the root cause even when the app later fails in Swappy.
pub fn classify_crash(block: &str) -> Option<CrashHint> {
    let lower = block.to_ascii_lowercase();
    if lower.contains("berberis::handlehostsignal")
        || lower.contains("libndk_translation.so")
        || lower.contains("libhoudini.so")
        || lower.contains("cannot process signal 11")
    {
        return Some(CrashHint {
            class: "native_bridge_fault",
            summary: "ARM64 binary translator fault (libndk_translation/berberis), not necessarily an app bug; try --gpu angle_indirect/guest or a real arm64 device",
        });
    }
    if lower.contains("swappy::swappygl") || lower.contains("swappydisplaymanager") {
        return Some(CrashHint {
            class: "swappy_gl_init",
            summary: "Swappy frame-pacing init crash; display/refresh-rate/EGL extension differences under emulation commonly trigger it (try --fps 60, --gpu angle_indirect/guest, or a real arm64 device)",
        });
    }
    let bluetooth_abort = lower.contains("bt_stack_manage")
        || (lower.contains("droid.bluetooth")
            && (lower.contains("sigabrt")
                || lower.contains("abort message")
                || lower.contains("fatal signal 6")));
    if bluetooth_abort {
        return Some(CrashHint {
            class: "known_tcg_quirk",
            summary: "Known TCG Bluetooth system-service abort (bt_stack_manage); usually unrelated to the app under test",
        });
    }
    None
}

pub fn crash_hints(blocks: &[String]) -> Vec<CrashHint> {
    let mut hints = Vec::new();
    for block in blocks {
        if let Some(hint) = classify_crash(block) {
            if !hints.iter().any(|h: &CrashHint| h.class == hint.class) {
                hints.push(hint);
            }
        }
    }
    hints
}

pub fn crash_hints_json(hints: &[CrashHint]) -> String {
    format!(
        "[{}]",
        hints
            .iter()
            .map(|h| format!(
                "{{\"class\":{},\"summary\":{}}}",
                jstr(h.class),
                jstr(h.summary)
            ))
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn is_crash_start(line: &str) -> bool {
    line.contains("FATAL EXCEPTION")
        || line.contains("ANR in ")
        || line.contains("beginning of crash")
        || line.contains("Fatal signal")
        || line.contains("Abort message:")
}

pub fn crash_blocks(log: &str, pkg: &str) -> Vec<String> {
    let mut blocks = Vec::new();
    let lines: Vec<&str> = log.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        if is_crash_start(lines[i]) {
            // Native tombstones (C++/Rust/NDK .so faults) can run hundreds of
            // frames; capture the whole block until the next crash header.
            let mut end = i + 1;
            while end < lines.len() && !is_crash_start(lines[end]) {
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
    versions.sort_by_key(|p| {
        p.parent()
            .and_then(|x| x.file_name())
            .and_then(|x| x.to_str())
            .map(|s| {
                s.split(|c: char| !c.is_ascii_digit())
                    .filter_map(|n| n.parse::<u64>().ok())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
    });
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

fn swappy_signals(entries: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for name in entries {
        let lower = name.to_ascii_lowercase();
        if (lower.contains("libswappy")
            || lower.contains("swappy")
            || lower.contains("libminecraftpe.so"))
            && !out.contains(name)
        {
            out.push(name.clone());
        }
    }
    out
}

type ApkProfile = (Vec<String>, Vec<String>, Vec<String>);

fn apk_native_profile(path: &Path) -> Result<ApkProfile, String> {
    let entries = crate::zip::entries(path)?;
    Ok((
        crate::zip::lib_abis(&entries),
        crate::zip::risk_signals(&entries),
        swappy_signals(&entries),
    ))
}

fn arm64_only(abis: &[String]) -> bool {
    !abis.is_empty() && abis.iter().all(|a| a == "arm64-v8a")
}

pub fn preflight(ctx: &Ctx, apk: &str) -> Result<(), String> {
    let path = PathBuf::from(apk);
    let profile = apk_native_profile(&path);
    let mut early_warnings = Vec::new();
    let aapt_ok = aapt2().is_ok();
    let (zip_abis, risk_signals, swappy_signals) = match profile {
        Ok(v) => v,
        Err(e) if aapt_ok => {
            early_warnings.push(format!(
                "could not inspect the APK zip ({e}); ABI checks use aapt2 output only"
            ));
            (Vec::new(), Vec::new(), Vec::new())
        }
        Err(e) => return Err(e),
    };
    let info = if aapt_ok {
        apk_info(&path)?
    } else {
        early_warnings.push(
            "aapt2 is unavailable (run scripts/bootstrap.sh); package/minSdk and the launcher are unknown, ABI checks below come from the APK's lib/ directory"
                .to_string(),
        );
        ApkInfo {
            package: String::new(),
            version_code: String::new(),
            version_name: String::new(),
            min_sdk: String::new(),
            target_sdk: String::new(),
            abis: Vec::new(),
            launchable: String::new(),
        }
    };
    let mut apk_abis = info.abis.clone();
    for abi in &zip_abis {
        if !apk_abis.contains(abi) {
            apk_abis.push(abi.clone());
        }
    }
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
    let arm64 = props
        .as_ref()
        .map(|p| adb::arm64_mode(&p.abi, &p.abilist, &p.native_bridge))
        .unwrap_or("unknown");
    let mut problems = Vec::new();
    let mut warnings = early_warnings;
    if device_sdk > 0 {
        if let Ok(min) = info.min_sdk.parse::<u32>() {
            if min > device_sdk {
                problems.push(format!(
                    "minSdk {min} > device API {device_sdk}; install will fail with INSTALL_FAILED_OLDER_SDK"
                ));
            }
        }
    }
    if !apk_abis.is_empty() && !device_abis.is_empty() {
        let ok = apk_abis.iter().any(|a| device_abis.contains(a));
        if !ok {
            problems.push(format!(
                "APK ships {:?} but device supports {:?}; install will fail with INSTALL_FAILED_NO_MATCHING_ABIS",
                apk_abis, device_abis
            ));
        }
    }
    if arm64 == "translated" && arm64_only(&apk_abis) {
        let mut w = String::from(
            "APK is arm64-v8a only and this guest runs it through libndk/libhoudini translation, not an arm64 CPU; normal apps often work, but heavy native engines, anti-cheat and custom preloaders may crash or hang. A physical arm64 phone (`connect`) or an arm64 Redroid image is the reliable path.",
        );
        if !risk_signals.is_empty() {
            w.push_str(&format!(
                " Translation is especially likely to fail here: the APK ships preloader/Frida sidecars ({}).",
                risk_signals.join(", ")
            ));
        }
        warnings.push(w);
    }
    let translation_risk = arm64 == "translated" && arm64_only(&apk_abis);
    let swappy_translation_risk = arm64 == "translated" && !swappy_signals.is_empty();
    if swappy_translation_risk {
        warnings.push(format!(
            "APK links Swappy/frame pacing ({}); SwappyGL/SwappyDisplayManager init has been observed to SIGABRT under libndk_translation/berberis before gameplay. This is not a bug Statica can patch in the closed-source translator: prefer a physical arm64 device (`connect`) or try --gpu angle_indirect/guest and pin --fps 60.",
            swappy_signals.join(", ")
        ));
    }
    let pkg_label = if info.package.is_empty() {
        "-".to_string()
    } else {
        info.package.clone()
    };
    let human = format!(
        "package: {}\nversion: {}\nminSdk: {}\ntargetSdk: {}\nnative ABIs: {}\nnative libraries: {}\nlaunchable: {}\ndevice API: {}\ndevice ABIs: {}\ndevice arm64: {}\n{}",
        pkg_label,
        match (info.version_name.is_empty(), info.version_code.is_empty()) {
            (true, true) => "unversioned".to_string(),
            (false, true) => info.version_name.clone(),
            (true, false) => format!("code {}", info.version_code),
            (false, false) => format!("{} (code {})", info.version_name, info.version_code),
        },
        if info.min_sdk.is_empty() { "-" } else { &info.min_sdk },
        if info.target_sdk.is_empty() { "-" } else { &info.target_sdk },
        if apk_abis.is_empty() { "none (pure Java/Kotlin)".to_string() } else { apk_abis.join(", ") },
        if zip_abis.is_empty() { "none listed in lib/".to_string() } else { zip_abis.join(", ") },
        if info.launchable.is_empty() { "-" } else { &info.launchable },
        if device_sdk == 0 { "unknown (no device)".to_string() } else { device_sdk.to_string() },
        if device_abis.is_empty() { "unknown".to_string() } else { device_abis.join(",") },
        arm64,
        match (problems.is_empty(), warnings.is_empty()) {
            (true, true) => "OK: installable".to_string(),
            (false, _) => format!(
                "PROBLEMS:\n- {}{}",
                problems.join("\n- "),
                if warnings.is_empty() { String::new() } else { format!("\nWARNINGS:\n- {}", warnings.join("\n- ")) }
            ),
            (true, false) => format!("OK: installable\nWARNINGS:\n- {}", warnings.join("\n- ")),
        }
    );
    ctx.emit(
        &human,
        &format!(
            "{{\"package\":{},\"aapt\":{},\"versionCode\":{},\"versionName\":{},\"minSdk\":{},\"targetSdk\":{},\"abis\":[{}],\"libAbis\":[{}],\"riskSignals\":[{}],\"swappySignals\":[{}],\"launchable\":{},\"deviceSdk\":{},\"deviceAbis\":[{}],\"deviceArm64\":{},\"translationRisk\":{},\"swappyTranslationRisk\":{},\"problems\":[{}],\"warnings\":[{}]}}",
            jstr(&info.package),
            aapt_ok,
            jstr(&info.version_code),
            jstr(&info.version_name),
            jstr(&info.min_sdk),
            jstr(&info.target_sdk),
            apk_abis.iter().map(|a| jstr(a)).collect::<Vec<_>>().join(","),
            zip_abis.iter().map(|a| jstr(a)).collect::<Vec<_>>().join(","),
            risk_signals.iter().map(|a| jstr(a)).collect::<Vec<_>>().join(","),
            swappy_signals.iter().map(|a| jstr(a)).collect::<Vec<_>>().join(","),
            jstr(&info.launchable),
            device_sdk,
            device_abis.iter().map(|a| jstr(a)).collect::<Vec<_>>().join(","),
            jstr(arm64),
            translation_risk,
            swappy_translation_risk,
            problems.iter().map(|p| jstr(p)).collect::<Vec<_>>().join(","),
            warnings.iter().map(|p| jstr(p)).collect::<Vec<_>>().join(",")
        ),
    );
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

/// One command that gathers the evidence an agent normally collects with six
/// separate adb calls. Files are written even when one capture fails.
pub fn bugreport(ctx: &Ctx, pkg: &str, out: &Path, ui_timeout: u64) -> Result<(), String> {
    if pkg.is_empty()
        || !pkg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(format!("invalid package name {pkg:?}"));
    }
    let adb = ctx.adb()?;
    if !adb.alive() {
        return Err(format!("{} is offline; run `statica up`", ctx.serial));
    }
    util::ensure_dir(out)?;
    let started = Instant::now();
    let props = adb.props();
    let pid = adb.pid_of(pkg);
    let focused = adb
        .sh_try("dumpsys window")
        .map(|d| {
            d.lines()
                .filter(|l| l.contains("mCurrentFocus") || l.contains("mFocusedApp"))
                .map(|l| l.trim().to_string())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let gfx = adb.sh_try(&format!("dumpsys gfxinfo {}", shq(pkg))).unwrap_or_default();
    let mem = adb.sh_try(&format!("dumpsys meminfo {}", shq(pkg))).unwrap_or_default();
    let frames = frames_rendered(&adb, pkg);
    let raw = adb
        .out(&["logcat", "-d", "-v", "threadtime"])
        .unwrap_or_default();
    let filtered: String = raw
        .lines()
        .filter(|l| {
            l.contains(pkg)
                || l.contains("FATAL EXCEPTION")
                || l.contains("ANR in")
                || l.contains("Fatal signal")
                || l.contains("am_crash")
                || l.contains("am_anr")
        })
        .collect::<Vec<_>>()
        .join("\n");
    let crashes = crash_blocks(&raw, pkg);
    let crash_text = crashes.join("\n\n");
    let hints = crash_hints(&crashes);
    let ui = ui_dump(&adb, Duration::from_secs(ui_timeout.max(5)))
        .map(|(xml, _)| ui::render(&ui::parse(&xml)))
        .unwrap_or_default();
    let screenshot = adb
        .exec_out(&["exec-out", "screencap", "-p"])
        .ok()
        .filter(|b| b.len() > 1024 && b.starts_with(&[0x89, b'P', b'N', b'G']));

    let device_text = format!(
        "serial: {}\nandroid: {}\napi: {}\nabi: {}\nabilist: {}\nnative bridge: {}\narm64: {}\npid: {}\nframes rendered: {}\n\n{}",
        ctx.serial,
        if props.release.is_empty() { "-" } else { &props.release },
        if props.sdk.is_empty() { "-" } else { &props.sdk },
        if props.abi.is_empty() { "-" } else { &props.abi },
        if props.abilist.is_empty() { "-" } else { &props.abilist },
        if props.native_bridge.is_empty() { "-" } else { &props.native_bridge },
        adb::arm64_mode(&props.abi, &props.abilist, &props.native_bridge),
        pid.as_deref().unwrap_or("not running"),
        frames,
        focused,
    );
    let mut files: Vec<String> = Vec::new();
    for (name, body) in [
        ("device.txt", device_text.as_bytes()),
        ("focused_window.txt", focused.as_bytes()),
        ("gfxinfo.txt", gfx.as_bytes()),
        ("meminfo.txt", mem.as_bytes()),
        ("logcat.txt", filtered.as_bytes()),
        ("crashes.txt", crash_text.as_bytes()),
        ("ui.txt", ui.as_bytes()),
    ] {
        fs::write(out.join(name), body).map_err(|e| format!("write {}: {e}", out.join(name).display()))?;
        files.push(name.to_string());
    }
    if let Some(png) = &screenshot {
        fs::write(out.join("screenshot.png"), png)
            .map_err(|e| format!("write {}: {e}", out.join("screenshot.png").display()))?;
        files.push("screenshot.png".to_string());
    } else {
        log("warning: screenshot capture failed; the report has no screenshot.png");
    }
    let mut summary = format!(
        "package: {pkg}
serial: {}
pid: {}
frames rendered: {frames}
focused: {}
crashes: {}
screenshot: {}
ui tree: {}

files: {}
",
        ctx.serial,
        pid.as_deref().unwrap_or("not running"),
        if focused.is_empty() { "unknown" } else { focused.trim() },
        crashes.len(),
        if screenshot.is_some() { "screenshot.png" } else { "unavailable" },
        if ui.is_empty() { "unavailable" } else { "ui.txt" },
        files.join(", ")
    );
    if !hints.is_empty() {
        summary.push_str("\ncrash hints:\n");
        for hint in &hints {
            summary.push_str(&format!("- {}: {}\n", hint.class, hint.summary));
        }
    }
    fs::write(out.join("summary.txt"), &summary)
        .map_err(|e| format!("write {}: {e}", out.join("summary.txt").display()))?;
    files.push("summary.txt".to_string());

    let ms = started.elapsed().as_millis();
    let human = format!(
        "bugreport for {pkg} -> {} ({} files, {ms}ms)\n{}",
        out.display(),
        files.len(),
        summary
    );
    ctx.emit(
        &human,
        &format!(
            "{{\"package\":{},\"out\":{},\"serial\":{},\"pid\":{},\"frames\":{},\"focused\":{},\"crashes\":{},\"crash_hints\":{},\"screenshot\":{},\"ui\":{},\"files\":[{}],\"duration_ms\":{}}}",
            jstr(pkg),
            jstr(&out.display().to_string()),
            jstr(&ctx.serial),
            jstr(pid.as_deref().unwrap_or("")),
            frames,
            jstr(&focused),
            crashes.len(),
            crash_hints_json(&hints),
            screenshot.is_some(),
            !ui.is_empty(),
            files.iter().map(|f| jstr(f)).collect::<Vec<_>>().join(","),
            ms
        ),
    );
    Ok(())
}

pub struct SmokeOpts {
    pub apks: Vec<String>,
    pub split_dir: Option<String>,
    pub pkg: Option<String>,
    pub out: PathBuf,
    pub dwell: u64,
    pub launch_timeout: u64,
    pub ui_timeout: u64,
    /// Shell commands to run after the app is up (deep links, taps, etc.).
    pub actions: Vec<String>,
    /// AOT-compile the package after install (faster, ANR-free TCG startups).
    pub aot: bool,
}

pub fn smoke(ctx: &Ctx, o: &SmokeOpts) -> Result<(), String> {
    let adb = ctx.adb()?;
    let mut paths = o.apks.clone();
    if let Some(dir) = &o.split_dir {
        paths.push(dir.clone());
    }
    if paths.is_empty() {
        return Err("smoke needs --apk FILE (repeatable) or --split-dir DIR".into());
    }
    util::ensure_dir(&o.out)?;

    let is_apk = |p: &PathBuf| p.extension().map(|e| e.eq_ignore_ascii_case("apk")).unwrap_or(false);
    let first_apk = paths
        .iter()
        .map(PathBuf::from)
        .find(is_apk)
        .or_else(|| {
            o.split_dir
                .as_ref()
                .and_then(|d| walk_files(Path::new(d)).into_iter().find(is_apk))
        });
    let info = first_apk.as_ref().and_then(|p| apk_info(p).ok());
    let package = o
        .pkg
        .clone()
        .or_else(|| info.as_ref().map(|i| i.package.clone()))
        .ok_or("smoke needs --pkg when no .apk is given")?;

    let report = o.out.join("report.md");
    let mut md = String::from("# Statica Phone smoke report\n\n");
    md.push_str(&format!("- inputs: {}\n- package: {package}\n", paths.join(", ")));

    let props = adb.props();
    md.push_str(&format!(
        "- device: {} (Android {}, API {})\n",
        ctx.serial, props.release, props.sdk
    ));

    // Fresh buffer so the report only carries this run's evidence.
    let _ = adb.out(&["logcat", "-c"]);
    let install_err = install(ctx, &paths, false, Some(&package), None, o.aot).err();
    md.push_str(&format!(
        "- install: {}\n",
        if install_err.is_some() { "failed" } else { "success" }
    ));
    if let Some(e) = &install_err {
        md.push_str(&format!("  - error: {e}\n"));
    }

    let launch_err = if install_err.is_none() {
        launch(ctx, &package, o.launch_timeout).err()
    } else {
        None
    };
    if let Some(e) = &launch_err {
        md.push_str(&format!("- launch error: {e}\n"));
    }
    std::thread::sleep(Duration::from_secs(o.dwell));

    if !o.actions.is_empty() {
        md.push_str("- actions:\n");
        for action in &o.actions {
            let out = adb.sh(action).unwrap_or_else(|e| format!("error: {e}"));
            md.push_str(&format!("  - `{action}` -> {}\n", out.trim().replace('\n', " ")));
        }
        std::thread::sleep(Duration::from_secs(1));
    }

    let pid = adb.pid_of(&package);
    let resumed = resumed_activity(&adb).unwrap_or_default();
    let frames = frames_rendered(&adb, &package);
    let shot_path = o.out.join("screenshot.png");
    let shot_ok = shot(ctx, &shot_path).is_ok();

    let xml = ui_dump(&adb, Duration::from_secs(o.ui_timeout))
        .map(|(x, _)| x)
        .unwrap_or_default();
    let nodes = ui::parse(&xml);
    let _ = fs::write(o.out.join("ui.txt"), ui::render(&nodes));

    let raw = adb.out(&["logcat", "-d", "-v", "threadtime"]).unwrap_or_default();
    let _ = fs::write(o.out.join("logcat.txt"), &raw);
    let all_crashes = crash_blocks(&raw, "");
    let crashes: Vec<String> = all_crashes
        .iter()
        .filter(|block| block.contains(&package))
        .cloned()
        .collect();
    let hints = crash_hints(&all_crashes);
    let app_crashes = crashes
        .iter()
        .filter(|block| {
            classify_crash(block)
                .map(|hint| hint.class != "known_tcg_quirk")
                .unwrap_or(true)
        })
        .count();
    let crash_text = crashes.join("\n\n");
    let _ = fs::write(o.out.join("crashes.txt"), &crash_text);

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
    md.push_str(&format!("- crash blocks: {}\n", crashes.len()));
    md.push_str(&format!(
        "- crash hints: {}\n\n",
        if hints.is_empty() {
            "none".to_string()
        } else {
            hints
                .iter()
                .map(|hint| hint.class)
                .collect::<Vec<_>>()
                .join(", ")
        }
    ));
    if crashes.is_empty() {
        md.push_str("No FATAL EXCEPTION or ANR found for this package.\n");
    } else {
        md.push_str("## Crashes\n```\n");
        md.push_str(&crash_text);
        md.push_str("\n```\n");
    }
    if !hints.is_empty() {
        md.push_str("\n## Crash hints\n");
        for hint in &hints {
            md.push_str(&format!("- **{}**: {}\n", hint.class, hint.summary));
        }
        if hints
            .iter()
            .any(|hint| hint.class == "known_tcg_quirk")
        {
            md.push_str("\nKnown TCG Bluetooth system-service aborts are ignored for the app verdict.\n");
        }
    }

    let ok = install_err.is_none()
        && launch_err.is_none()
        && pid.is_some()
        && frames > 0
        && shot_ok
        && live
        && app_crashes == 0;
    md.push_str(&format!(
        "\nresult: {}\n",
        if ok { "PASS" } else { "FAIL" }
    ));
    let _ = fs::write(&report, &md);
    if !ctx.json {
        print!("{md}");
    }
    ctx.emit(
        "",
        &format!(
            "{{\"package\":{},\"pass\":{},\"report\":{},\"installError\":{},\"launchError\":{},\"pid\":{},\"frames\":{},\"screenshot\":{},\"displayLive\":{},\"crashBlocks\":{},\"appCrashes\":{},\"crash_hints\":{},\"aot\":{}}}",
            jstr(&package),
            ok,
            jstr(&report.display().to_string()),
            jstr(install_err.as_deref().unwrap_or("")),
            jstr(launch_err.as_deref().unwrap_or("")),
            jstr(pid.as_deref().unwrap_or("")),
            frames,
            shot_ok,
            live,
            crashes.len(),
            app_crashes,
            crash_hints_json(&hints),
            o.aot
        ),
    );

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
    let temp_c = temp_tenths / 10.0;
    let temp = format!("{temp_c:.1}");
    let level_num = level.parse::<u32>().unwrap_or(0);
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
    let total_kb = total.parse::<u64>().unwrap_or(0);
    let avail_kb = avail.parse::<u64>().unwrap_or(0);
    let df = adb.sh_try("df -h /data | tail -n 1").unwrap_or_default();
    let uptime = adb.sh_try("cat /proc/uptime").unwrap_or_default();
    let uptime_s = uptime.split_whitespace().next().unwrap_or("0").to_string();
    let uptime_f = uptime_s.parse::<f64>().unwrap_or(0.0);
    let human = format!(
        "battery: {level}% (status {status}, {temp} C)\nmemory: {avail} kB available of {total} kB\ndata: {df}\nuptime: {uptime_s}s"
    );
    ctx.emit(
        &human,
        &format!(
            "{{\"battery\":{{\"level\":{},\"status\":{},\"temp_c\":{:.1}}},\"mem_total_kb\":{},\"mem_available_kb\":{},\"df\":{},\"uptime_s\":{:.2}}}",
            level_num,
            jstr(&status),
            temp_c,
            total_kb,
            avail_kb,
            jstr(df.trim()),
            uptime_f
        ),
    );
    Ok(())
}

/// screenrecord's encoder produces zero frames at 1080x2400 under TCG, so
/// capture at 720 (or 480) px on the short side and keep the aspect ratio.
fn record_sizes(adb: &Adb) -> Vec<String> {
    let (w, h) = display_size(adb).unwrap_or((1080, 2400));
    let (w, h) = (w.max(1), h.max(1));
    let mut out = Vec::new();
    for short in [720u32, 480] {
        let (mut rw, mut rh) = if w <= h {
            (short, (h as f64 * short as f64 / w as f64).round() as u32)
        } else {
            ((w as f64 * short as f64 / h as f64).round() as u32, short)
        };
        rw -= rw % 2;
        rh -= rh % 2;
        if rw >= 2 && rh >= 2 {
            out.push(format!("{rw}x{rh}"));
        }
    }
    out
}

pub fn record(ctx: &Ctx, file: &Path, seconds: u32) -> Result<(), String> {
    let seconds = seconds.max(1);
    let adb = ctx.adb()?;
    // Unique per-session remote path so two recordings never collide, and pull
    // the result to disk instead of buffering the whole video in memory.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let remote = format!("/sdcard/statica-rec-{}-{stamp}.mp4", std::process::id());
    log(&format!("recording {seconds}s"));
    let mut ok = false;
    for size in record_sizes(&adb) {
        for attempt in 0..2 {
            let _ = adb.sh(&format!("rm -f {remote}"));
            match adb.sh(&format!(
                "screenrecord --size {size} --time-limit {seconds} --bit-rate 4000000 {remote}"
            )) {
                Ok(_) => {
                    let target = file.display().to_string();
                    if adb.out(&["pull", &remote, &target]).is_ok()
                        && fs::metadata(file).map(|m| m.len() > 0).unwrap_or(false)
                    {
                        ok = true;
                    }
                    if ok {
                        break;
                    }
                }
                Err(e) if attempt == 0 => log(&format!("screenrecord {size} retry: {e}")),
                Err(e) => log(&format!("screenrecord {size} failed: {e}")),
            }
        }
        if ok {
            break;
        }
    }
    let _ = adb.sh(&format!("rm -f {remote}"));
    if !ok {
        let _ = fs::remove_file(file);
        return Err("screenrecord produced no frames".into());
    }
    let bytes = fs::metadata(file).map(|m| m.len()).unwrap_or(0);
    ctx.emit(
        &format!("{} ({})", file.display(), util::human_bytes(bytes)),
        &format!("{{\"file\":{},\"bytes\":{}}}", jstr(&file.display().to_string()), bytes),
    );
    Ok(())
}

pub fn pull(ctx: &Ctx, remote: &str, local: &Path) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.out(&["pull", remote, &local.display().to_string()])?;
    ctx.emit(&format!("pulled {remote}"), &format!("{{\"pulled\":{}}}", jstr(remote)));
    Ok(())
}

pub fn keymap(
    ctx: &Ctx,
    path: &str,
    press: Option<&str>,
    list: bool,
) -> Result<(), String> {
    use std::collections::HashMap;
    let text = fs::read_to_string(path).map_err(|e| format!("read {path}: {e}"))?;
    let mut keys: HashMap<String, Vec<String>> = HashMap::new();
    for (lineno, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let key = parts.next().ok_or_else(|| format!("line {}: missing key", lineno + 1))?;
        let action: Vec<String> = parts.map(|s| s.to_string()).collect();
        if action.is_empty() {
            return Err(format!("line {}: {key} has no action", lineno + 1));
        }
        keys.insert(key.to_string(), action);
    }
    if list {
        let mut rows: Vec<String> = keys
            .iter()
            .map(|(k, v)| format!("{k}\t{}", v.join(" ")))
            .collect();
        rows.sort();
        let body = rows.join("\n");
        ctx.emit(&body, &format!("{{\"keys\":{}}}", jstr(&body)));
        return Ok(());
    }
    let key = press.ok_or("keymap needs --press KEY (or --list)")?;
    let action = keys
        .get(key)
        .ok_or_else(|| format!("keymap has no binding for {key:?}"))?;
    let adb = ctx.adb()?;
    let dims = adb
        .sh_try("wm size")
        .and_then(|s| {
            s.lines()
                .find_map(|l| {
                    let l = l.trim();
                    let p = l.strip_prefix("Override size: ").or_else(|| l.strip_prefix("Physical size: "))?;
                    let (w, h) = p.split_once('x')?;
                    Some((w.parse::<f64>().ok()?, h.parse::<f64>().ok()?))
                })
        })
        .unwrap_or((1080.0, 2400.0));
    let coord = |value: &str, max: f64| -> Result<i32, String> {
        let v = if let Some(pct) = value.strip_suffix('%') {
            pct.parse::<f64>()
                .map_err(|_| format!("bad percentage {value:?}"))?
                * max
                / 100.0
        } else {
            value
                .parse::<f64>()
                .map_err(|_| format!("bad coordinate {value:?}"))?
        };
        Ok(v.round() as i32)
    };
    let need = |n: usize| -> Result<(), String> {
        if action.len() < n + 1 {
            Err(format!("{key}: action needs at least {n} argument(s)"))
        } else {
            Ok(())
        }
    };
    let out = match action[0].as_str() {
        "tap" => {
            need(2)?;
            let x = coord(&action[1], dims.0)?;
            let y = coord(&action[2], dims.1)?;
            adb.sh(&format!("input tap {x} {y}"))?
        }
        "longpress" => {
            need(2)?;
            let x = coord(&action[1], dims.0)?;
            let y = coord(&action[2], dims.1)?;
            let ms = action.get(3).and_then(|v| v.parse().ok()).unwrap_or(600);
            adb.sh(&format!("input swipe {x} {y} {x} {y} {ms}"))?
        }
        "swipe" => {
            need(4)?;
            let x1 = coord(&action[1], dims.0)?;
            let y1 = coord(&action[2], dims.1)?;
            let x2 = coord(&action[3], dims.0)?;
            let y2 = coord(&action[4], dims.1)?;
            let ms = action.get(5).and_then(|v| v.parse().ok()).unwrap_or(300);
            adb.sh(&format!("input swipe {x1} {y1} {x2} {y2} {ms}"))?
        }
        "key" => {
            need(1)?;
            let code = action[1]
                .parse::<u32>()
                .map_err(|_| format!("{key}: keycode must be numeric"))?;
            adb.sh(&format!("input keyevent {code}"))?
        }
        "text" => {
            need(1)?;
            let text = action[1..].join(" ").replace(' ', "%s");
            adb.sh(&format!("input text {}", shq(&text)))?
        }
        other => return Err(format!("{key}: unknown action {other:?}")),
    };
    let summary = format!("{key} -> {}", action.join(" "));
    ctx.emit(
        &format!("{summary}\n{out}"),
        &format!("{{\"key\":{},\"action\":{},\"output\":{}}}", jstr(key), jstr(&action.join(" ")), jstr(&out)),
    );
    Ok(())
}

pub fn sync(
    ctx: &Ctx,
    local: &str,
    remote: &str,
    watch: bool,
    interval: u64,
) -> Result<(), String> {
    use std::collections::HashMap;
    use std::time::UNIX_EPOCH;
    let adb = ctx.adb()?;
    let local_path = Path::new(local);
    if !local_path.exists() {
        return Err(format!("{local} does not exist"));
    }
    fn snapshot(root: &Path) -> HashMap<PathBuf, (u64, u128)> {
        fn walk(dir: &Path, root: &Path, out: &mut HashMap<PathBuf, (u64, u128)>) {
            if let Ok(entries) = fs::read_dir(dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        walk(&path, root, out);
                    } else if path.is_file() {
                        if let Ok(meta) = entry.metadata() {
                            let mtime = meta
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                .map(|d| d.as_nanos())
                                .unwrap_or(0);
                            let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
                            out.insert(rel, (meta.len(), mtime));
                        }
                    }
                }
            }
        }
        let mut out = HashMap::new();
        walk(root, root, &mut out);
        out
    }
    fn push_file(adb: &Adb, local: &Path, remote: &str) -> Result<(), String> {
        let parent = Path::new(remote).parent().unwrap_or(Path::new("/sdcard"));
        adb.sh(&format!("mkdir -p {}", shq(&parent.display().to_string())))?;
        adb.out(&["push", &local.display().to_string(), remote])?;
        Ok(())
    }

    if local_path.is_file() {
        adb.sh(&format!(
            "mkdir -p {}",
            shq(Path::new(remote).parent().unwrap_or(Path::new("/sdcard")).display().to_string().as_str())
        ))?;
        adb.out(&["push", local, remote])?;
        ctx.emit(
            &format!("synced {local} -> {remote}"),
            &format!("{{\"synced\":1,\"local\":{},\"remote\":{}}}", jstr(local), jstr(remote)),
        );
        return Ok(());
    }
    if !local_path.is_dir() {
        return Err(format!("{local} is neither a file nor a directory"));
    }
    adb.sh(&format!("mkdir -p {}", shq(remote)))?;
    adb.out(&["push", &format!("{}/.", local.trim_end_matches('/')), remote])?;
    let mut known = snapshot(local_path);
    log(&format!("synced {} files -> {remote}", known.len()));
    if !watch {
        ctx.emit(
            &format!("synced {} files -> {remote}", known.len()),
            &format!("{{\"synced\":{},\"local\":{},\"remote\":{}}}", known.len(), jstr(local), jstr(remote)),
        );
        return Ok(());
    }
    log(&format!("watching {local} every {interval}s (Ctrl-C to stop)"));
    loop {
        std::thread::sleep(Duration::from_secs(interval.max(1)));
        let now = snapshot(local_path);
        let mut changed = 0usize;
        for (rel, stamp) in &now {
            if known.get(rel) != Some(stamp) {
                let src = local_path.join(rel);
                let dst = format!("{}/{}", remote.trim_end_matches('/'), rel.display());
                if let Err(e) = push_file(&adb, &src, &dst) {
                    log(&format!("sync {} failed: {e}", rel.display()));
                } else {
                    changed += 1;
                }
            }
        }
        if changed > 0 {
            log(&format!("synced {changed} changed file(s)"));
            if ctx.json {
                ctx.emit(
                    "",
                    &format!("{{\"synced\":{changed},\"watching\":true}}"),
                );
            }
        }
        known = now;
    }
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
                let port: u16 = p
                    .parse()
                    .map_err(|_| format!("net proxy: port must be numeric in {arg:?}"))?;
                adb.sh(&format!(
                    "timeout 15 settings put global http_proxy {}; timeout 15 settings put global global_http_proxy_host {}; timeout 15 settings put global global_http_proxy_port {}",
                    shq(arg),
                    shq(h),
                    port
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
///   game logcat [unity|unreal|godot|flutter|cocos|libgdx|bedrock|berry|pojav]
///   game status
/// Read the effective framebuffer size, preferring an `wm size` override.
fn display_size(adb: &Adb) -> Option<(u32, u32)> {
    let out = adb.sh_try("timeout 15 wm size")?;
    let pick = |label: &str| {
        out.lines()
            .find_map(|l| l.trim().strip_prefix(label))
            .and_then(|v| v.trim().split_once('x'))
            .and_then(|(w, h)| Some((w.trim().parse().ok()?, h.trim().parse().ok()?)))
    };
    pick("Override size:").or_else(|| pick("Physical size:"))
}

fn display_density(adb: &Adb) -> Option<u32> {
    let out = adb.sh_try("timeout 15 wm density")?;
    out.lines()
        .find_map(|l| {
            l.trim()
                .strip_prefix("Override density:")
                .or_else(|| l.trim().strip_prefix("Physical density:"))
        })
        .and_then(|v| v.trim().parse().ok())
}

/// Scale the shortest side to 720 px, keeping the native aspect ratio and
/// scaling density with it: 1080x2400 @ 420 -> 720x1600 @ 280, while a
/// 2560x1600 tablet becomes 1152x720 @ 144 instead of a distorted 720x1600.
fn low_resolution(w: u32, h: u32, density: u32) -> (u32, u32, u32) {
    let short = w.min(h).max(1) as f64;
    let scale = 720.0 / short;
    let even = |v: f64| ((v.round() as u32).max(2) / 2) * 2;
    (
        even(w as f64 * scale),
        even(h as f64 * scale),
        ((density as f64 * scale).round() as u32).max(120),
    )
}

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
                    let (w, h) = display_size(&adb).unwrap_or((1080, 2400));
                    let density = display_density(&adb).unwrap_or(420);
                    let (lw, lh, ld) = low_resolution(w, h, density);
                    adb.sh(&format!(
                        "wm size {lw}x{lh} >/dev/null 2>&1; wm density {ld} >/dev/null 2>&1"
                    ))?;
                    ctx.emit(
                        &format!("game res: low ({lw}x{lh}, density {ld}) — preserves the {w}x{h} aspect"),
                        &format!("{{\"res\":\"low\",\"size\":\"{lw}x{lh}\",\"density\":{ld}}}"),
                    );
                }
                "native" => match (args.get(2), args.get(3)) {
                    (None, None) => {
                        adb.sh("wm size reset >/dev/null 2>&1; wm density reset >/dev/null 2>&1")?;
                        ctx.emit("game res: native (reset)", "{\"res\":\"native\"}");
                    }
                    (size, dens) => {
                        let size = size.cloned().unwrap_or_else(|| "1080x2400".into());
                        let dens = dens.cloned().unwrap_or_else(|| "440".into());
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
                },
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
                Some(e) if engine_tags(e).is_some() => logs(
                    ctx,
                    &LogOpts {
                        crash: false,
                        pkg: None,
                        lines: 200,
                        engine: Some(e.to_string()),
                        tags: Vec::new(),
                        follow: false,
                        since: None,
                        level: None,
                        clear: false,
                    },
                ),
                Some(e) => logs(
                    ctx,
                    &LogOpts {
                        crash: false,
                        pkg: Some(e.to_string()),
                        lines: 200,
                        engine: None,
                        tags: Vec::new(),
                        follow: false,
                        since: None,
                        level: None,
                        clear: false,
                    },
                ),
                None => {
                    println!("engine logcat modes: unity unreal godot flutter cocos libgdx bedrock berry pojav");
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
    let cmd = broadcast_command(args)?;
    let adb = ctx.adb()?;
    let out = adb.sh(&cmd)?;
    ctx.emit(out.trim(), &format!("{{\"result\":{}}}", jstr(out.trim())));
    Ok(())
}

fn broadcast_command(args: &[String]) -> Result<String, String> {
    let mut action: Option<String> = None;
    let mut pkg: Option<String> = None;
    let mut extras: Vec<(String, String, String)> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let next = |n: usize| args.get(i + n).cloned();
        match a {
            "-a" | "--action" => {
                let Some(v) = next(1) else { return Err(format!("{a} needs an action")) };
                action = Some(v);
                i += 2;
            }
            "--pkg" => {
                pkg = next(1);
                i += 2;
            }
            "--extra" => {
                let (Some(k), Some(v)) = (next(1), next(2)) else {
                    return Err("--extra needs KEY VALUE".into());
                };
                let kind = if v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("false") {
                    "--ez"
                } else if v.parse::<i64>().is_ok() {
                    "--ei"
                } else {
                    "--es"
                };
                extras.push((kind.into(), k, v));
                i += 3;
            }
            "--es" | "--ei" | "--ez" | "--ef" | "--eu" | "--el" | "--esa" | "--eia" => {
                let (Some(k), Some(v)) = (next(1), next(2)) else {
                    return Err(format!("{a} needs KEY VALUE"));
                };
                extras.push((a.into(), k, v));
                i += 3;
            }
            "--category" => {
                let Some(v) = next(1) else { return Err("--category needs a value".into()) };
                extras.push(("-c".into(), v, String::new()));
                i += 2;
            }
            _ if a.starts_with("--") => i += 1,
            _ => {
                if action.is_none() {
                    action = Some(a.to_string());
                }
                i += 1;
            }
        }
    }
    let action = action.ok_or("broadcast needs an action, e.g. android.intent.action.AIRPLANE_MODE")?;
    let mut cmd = format!("am broadcast -a {}", shq(&action));
    if let Some(p) = pkg {
        cmd.push_str(&format!(" -p {}", shq(&p)));
    }
    for (kind, key, value) in extras {
        if kind == "-c" {
            cmd.push_str(&format!(" -c {}", shq(&key)));
        } else {
            cmd.push_str(&format!(" {} {} {}", kind, shq(&key), shq(&value)));
        }
    }
    Ok(cmd)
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
    if !pkg.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') {
        return Err(format!("invalid package name {pkg:?}"));
    }
    // Debuggable apps: stream a tar of the app's data dir straight to the host.
    if adb.sh_try(&format!("run-as {pkg} ls . >/dev/null 2>&1")).is_some() {
        let bytes = adb.exec_out(&["exec-out", "run-as", pkg, "tar", "-cf", "-", "-C", ".", "."])?;
        if !bytes.is_empty() {
            fs::write(local, &bytes).map_err(|e| format!("write {}: {e}", local.display()))?;
            ctx.emit(
                &format!("backed up {pkg} data ({})", util::human_bytes(bytes.len() as u64)),
                &format!(
                    "{{\"package\":{},\"file\":{},\"bytes\":{},\"format\":\"tar\"}}",
                    jstr(pkg),
                    jstr(&local.display().to_string()),
                    bytes.len()
                ),
            );
            return Ok(());
        }
    }
    // Rooted devices (emulator -writable-system, Redroid, rooted phone) can
    // read /data/data directly; adb backup is deprecated and broken for most
    // modern non-debuggable apps, so do not pretend it works.
    let su0 = adb.sh_try("su 0 id 2>/dev/null").map(|s| s.contains("uid=0")).unwrap_or(false);
    let suc = adb.sh_try("su -c id 2>/dev/null").map(|s| s.contains("uid=0")).unwrap_or(false);
    if su0 || suc {
        let tar = format!("tar -cf - -C /data/data {}", shq(pkg));
        let cmd = if su0 {
            format!("su 0 sh -c {}", shq(&tar))
        } else {
            format!("su -c {}", shq(&tar))
        };
        let bytes = adb.exec_out(&["exec-out", "sh", "-c", &cmd])?;
        if bytes.is_empty() {
            return Err(format!("root tar produced no data for {pkg}"));
        }
        fs::write(local, &bytes).map_err(|e| format!("write {}: {e}", local.display()))?;
        ctx.emit(
            &format!("backed up {pkg} data via root ({})", util::human_bytes(bytes.len() as u64)),
            &format!(
                "{{\"package\":{},\"file\":{},\"bytes\":{},\"format\":\"tar-root\"}}",
                jstr(pkg), jstr(&local.display().to_string()), bytes.len()
            ),
        );
        return Ok(());
    }
    Err(format!(
        "{pkg} is not debuggable and the guest is not rooted; Android hides /data/data/{pkg}. Use a debuggable build, `statica root`, or a rooted/Redroid target."
    ))
}

pub fn restore(ctx: &Ctx, pkg: &str, local: &Path) -> Result<(), String> {
    let adb = ctx.adb()?;
    let bytes = fs::read(local).map_err(|e| format!("read {}: {e}", local.display()))?;
    if bytes.starts_with(b"ANDROID BACKUP") {
        adb.out(&["restore", &local.display().to_string()])?;
        ctx.emit(
            &format!("restored {pkg} from {}", local.display()),
            &format!("{{\"package\":{},\"file\":{},\"format\":\"adb-backup\"}}", jstr(pkg), jstr(&local.display().to_string())),
        );
        return Ok(());
    }
    if !pkg.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_') {
        return Err(format!("invalid package name {pkg:?}"));
    }
    let su0 = adb.sh_try("su 0 id 2>/dev/null").map(|s| s.contains("uid=0")).unwrap_or(false);
    let suc = adb.sh_try("su -c id 2>/dev/null").map(|s| s.contains("uid=0")).unwrap_or(false);
    if su0 || suc {
        // Debug tars start at `./`; root tars keep the package directory.
        let target = if bytes.starts_with(b"./") {
            format!("/data/data/{pkg}")
        } else {
            "/data/data".to_string()
        };
        let script = format!("mkdir -p {} && tar -xf - -C {}", shq(&target), shq(&target));
        let cmd = if su0 {
            format!("su 0 sh -c {}", shq(&script))
        } else {
            format!("su -c {}", shq(&script))
        };
        let mut c = adb.base();
        c.arg("shell")
            .arg(cmd)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        let mut child = c.spawn().map_err(|e| format!("restore: {e}"))?;
        if let Some(stdin) = child.stdin.as_mut() {
            stdin.write_all(&bytes).map_err(|e| format!("restore write: {e}"))?;
        }
        let out = child.wait_with_output().map_err(|e| format!("restore wait: {e}"))?;
        if !out.status.success() {
            return Err(format!("restore failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        ctx.emit(
            &format!("restored {pkg} via root from {}", local.display()),
            &format!("{{\"package\":{},\"file\":{},\"format\":\"tar-root\"}}", jstr(pkg), jstr(&local.display().to_string())),
        );
        return Ok(());
    }
    let mut c = adb.base();
    c.arg("shell")
        .arg(format!("run-as {} tar -xf - -C .", shq(pkg)))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("restore: {e}"))?;
    if let Some(stdin) = child.stdin.as_mut() {
        stdin
            .write_all(&bytes)
            .map_err(|e| format!("restore write: {e}"))?;
    }
    let out = child.wait_with_output().map_err(|e| format!("restore wait: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "restore failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    ctx.emit(
        &format!("restored {pkg} from {}", local.display()),
        &format!("{{\"package\":{},\"file\":{},\"format\":\"tar\"}}", jstr(pkg), jstr(&local.display().to_string())),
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
        device: avd::DEFAULT_DEVICE.to_string(),
        gpu: gpu::DEFAULT_GPU.to_string(),
        audio: false,
        camera_back: "none".to_string(),
        camera_front: "none".to_string(),
        storage_mb: None,
        fps: None,
        writable_system: false,
        bluetooth: false,
    };
    up(ctx, &opts)?;
    let adb = ctx.adb()?;
    avd::connect_wifi(&adb);
    let _ = game(ctx, &["mode".into(), "game".into()]);
    log("setup complete — device is booted, on wifi, and ready to install/launch/test");
    Ok(())
}

struct BenchRow {
    op: &'static str,
    transport: &'static str,
    samples: Vec<f64>,
    error: Option<String>,
}

impl BenchRow {
    fn new(op: &'static str, transport: &'static str) -> Self {
        Self {
            op,
            transport,
            samples: Vec::new(),
            error: None,
        }
    }

    fn run(&mut self, iterations: u32, mut f: impl FnMut() -> Result<(), String>) {
        for _ in 0..iterations {
            let started = Instant::now();
            match f() {
                Ok(()) => self.samples.push(started.elapsed().as_secs_f64() * 1000.0),
                Err(e) => {
                    self.error.get_or_insert(e);
                    break;
                }
            }
        }
    }
}

pub fn bench(ctx: &Ctx, iterations: u32) -> Result<(), String> {
    if iterations == 0 {
        return Err("bench needs --iterations greater than zero".into());
    }
    let adb = ctx.adb()?;
    let (tcp_ready, tcp_note) = match crate::adb_proto::host_version(Duration::from_secs(2)) {
        Ok(v) => (true, format!("host:version {v}")),
        Err(e) => (false, format!("{e}")),
    };
    let shot_n = iterations.min(3);
    let mut rows: Vec<BenchRow> = Vec::new();

    for transport in ["tcp", "subprocess"] {
        if transport == "tcp" && !tcp_ready {
            continue;
        }
        let n = iterations;
        let mut row = BenchRow::new("adb devices", transport);
        row.run(n, || {
            if transport == "tcp" {
                crate::adb_proto::host_devices(Duration::from_secs(5))
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            } else {
                adb.output_subprocess(&["devices"]).map(|_| ())
            }
        });
        rows.push(row);

        let mut row = BenchRow::new("props (1 round-trip)", transport);
        row.run(n, || {
            if transport == "tcp" {
                crate::adb_proto::shell(&ctx.serial, adb::PROPS_CMD, Duration::from_secs(30))
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            } else {
                adb.output_subprocess(&["shell", adb::PROPS_CMD])
                    .map(|_| ())
            }
        });
        rows.push(row);

        let mut row = BenchRow::new("getprop", transport);
        row.run(n, || {
            if transport == "tcp" {
                crate::adb_proto::shell(
                    &ctx.serial,
                    "getprop sys.boot_completed",
                    Duration::from_secs(30),
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
            } else {
                adb.output_subprocess(&["shell", "getprop sys.boot_completed"])
                    .map(|_| ())
            }
        });
        rows.push(row);

        let mut row = BenchRow::new("screencap", transport);
        row.run(shot_n, || {
            if transport == "tcp" {
                crate::adb_proto::exec(&ctx.serial, "screencap -p", Duration::from_secs(120))
                    .map(|_| ())
                    .map_err(|e| e.to_string())
            } else {
                adb.output_subprocess(&["exec-out", "screencap", "-p"])
                    .map(|_| ())
            }
        });
        rows.push(row);
    }

    let mut human = String::from("operation                 transport    n    min   median    mean     max  note\n");
    let mut json = Vec::new();
    for row in &rows {
        let n = row.samples.len();
        let note = row.error.clone().unwrap_or_default();
        if n > 0 {
            human.push_str(&format!(
                "{:<25} {:<11} {:>3} {:>6.1} {:>7.1} {:>7.1} {:>7.1}  {}\n",
                row.op,
                row.transport,
                n,
                util::min_of(&row.samples),
                util::median(row.samples.clone()),
                util::mean(&row.samples),
                util::max_of(&row.samples),
                note
            ));
        } else {
            human.push_str(&format!(
                "{:<25} {:<11}   0      -       -       -       -  {}\n",
                row.op, row.transport, note
            ));
        }
        json.push(format!(
            "{{\"op\":{},\"transport\":{},\"n\":{},\"min_ms\":{:.1},\"median_ms\":{:.1},\"mean_ms\":{:.1},\"max_ms\":{:.1},\"error\":{}}}",
            jstr(row.op),
            jstr(row.transport),
            n,
            if n > 0 { util::min_of(&row.samples) } else { 0.0 },
            if n > 0 { util::median(row.samples.clone()) } else { 0.0 },
            if n > 0 { util::mean(&row.samples) } else { 0.0 },
            if n > 0 { util::max_of(&row.samples) } else { 0.0 },
            jstr(&note)
        ));
    }
    human.push_str(&format!(
        "\ntcp: {} ({})\n",
        if tcp_ready { "available" } else { "unavailable" },
        tcp_note
    ));
    ctx.emit(
        &human,
        &format!(
            "{{\"tcp_available\":{},\"tcp_note\":{},\"bench\":[{}]}}",
            tcp_ready,
            jstr(&tcp_note),
            json.join(",")
        ),
    );
    Ok(())
}

/// Report the GPU backend `--gpu auto` chooses and the host graphics surface
/// it reasons about. This is an introspection command: it does not render a
/// frame or claim a frame rate.
pub fn gpu_bench(ctx: &Ctx) -> Result<(), String> {
    let plan = gpu::resolve(gpu::GPU_AUTO)?;
    let probe = gpu::probe();
    let list = |v: &[PathBuf]| {
        v.iter()
            .map(|p| jstr(&p.display().to_string()))
            .collect::<Vec<_>>()
            .join(",")
    };
    let env = plan
        .env
        .iter()
        .map(|(k, v)| format!("{}:{}", jstr(k), jstr(v)))
        .collect::<Vec<_>>()
        .join(",");
    let human = format!(
        "gpu auto: {} ({})\nemulator flag: -gpu {}\nenv: {}\ndri: {} exists={} render nodes=[{}] usable={}\nvulkan: VK_ICD_FILENAMES={} VK_DRIVER_FILES={} manifests=[{}] vulkaninfo={}\negl: EGL_VENDOR_LIBRARY_DIRS={} manifests=[{}] eglinfo={} glxinfo={}\nnote: filesystem/tool probe only; no frame was rendered",
        plan.backend.name(),
        plan.reason,
        plan.emulator,
        if plan.env.is_empty() {
            "none".to_string()
        } else {
            plan.env
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join(" ")
        },
        probe.dri_dir.display(),
        probe.dri_exists,
        probe
            .render_nodes
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(","),
        probe
            .usable_render_node
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "none".into()),
        probe.vulkan_icd_env.as_deref().unwrap_or("unset"),
        probe.vulkan_driver_files_env.as_deref().unwrap_or("unset"),
        probe
            .vulkan_icd_files
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(","),
        probe.vulkaninfo,
        probe.egl_vendor_env.as_deref().unwrap_or("unset"),
        probe
            .egl_vendor_files
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(","),
        probe.eglinfo,
        probe.glxinfo
    );
    ctx.emit(
        &human,
        &format!(
            "{{\"backend\":{},\"emulator_gpu\":{},\"reason\":{},\"env\":{{{}}},\"dri\":{{\"dir\":{},\"exists\":{},\"render_nodes\":[{}],\"usable\":{}}},\"vulkan\":{{\"icd_env\":{},\"driver_files_env\":{},\"manifests\":[{}],\"vulkaninfo\":{}}},\"egl\":{{\"vendor_env\":{},\"manifests\":[{}],\"eglinfo\":{},\"glxinfo\":{}}},\"rendered\":false}}",
            jstr(plan.backend.name()),
            jstr(&plan.emulator),
            jstr(&plan.reason),
            env,
            jstr(&probe.dri_dir.display().to_string()),
            probe.dri_exists,
            list(&probe.render_nodes),
            jstr(
                &probe
                    .usable_render_node
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            ),
            jstr(probe.vulkan_icd_env.as_deref().unwrap_or("")),
            jstr(probe.vulkan_driver_files_env.as_deref().unwrap_or("")),
            list(&probe.vulkan_icd_files),
            probe.vulkaninfo,
            jstr(probe.egl_vendor_env.as_deref().unwrap_or("")),
            list(&probe.egl_vendor_files),
            probe.eglinfo,
            probe.glxinfo
        ),
    );
    Ok(())
}

pub fn doctor(ctx: &Ctx) -> Result<(), String> {
    let sdk = util::sdk_root();
    let adb_ok = adb::adb_path().is_file();
    let emu_ok = avd::emulator_bin().is_file();
    let java = util::java_home();
    let kvm = avd::kvm_usable();
    let hvf = cfg!(target_os = "macos");
    let avds: Vec<String> = fs::read_dir(avd::avd_home())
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
    let host = adb::host_arch();
    let mut lines = vec![
        format!("sdk: {} ({})", sdk.display(), if sdk.is_dir() { "present" } else { "missing" }),
        format!("adb: {}", if adb_ok { "ok" } else { "missing" }),
        format!("emulator: {}", if emu_ok { "ok" } else { "missing" }),
        format!(
            "java: {}",
            java.as_ref().map(|j| j.display().to_string()).unwrap_or_else(|| "missing (run bootstrap)".into())
        ),
        format!("host arch: {host}"),
        format!("default abi: {}", avd::default_abi()),
        format!(
            "accel: {}",
            if hvf {
                "hvf (macOS)"
            } else if kvm {
                "kvm"
            } else {
                "tcg (software emulation)"
            }
        ),
        format!("host cpus: {cpus}"),
        format!("avds: {}", if avds.is_empty() { "none".to_string() } else { avds.join(", ") }),
        format!(
            "avd home: {} ({})",
            avd::avd_home().display(),
            util::fs_type(&avd::avd_home()).unwrap_or_else(|| "unknown".into())
        ),
        format!("system images: {}", avd::IMAGE_PRESETS.join(", ")),
        format!("gpu modes: {}", gpu::choices().join(", ")),
    ];
    let mut warnings = Vec::new();
    let docker = util::which("docker").is_some();
    let binder = binder_available();
    let binfmt = binfmt_aarch64();
    lines.push(format!(
        "redroid: docker={} binderfs={} binfmt-qemu-aarch64={}",
        yes_no(docker),
        yes_no(binder),
        yes_no(binfmt)
    ));
    let arm64 = if avd::host_abi() == avd::HostAbi::Arm64 {
        format!(
            "native (arm64-v8a; system-images;android-{};{};arm64-v8a)",
            avd::DEFAULT_API,
            avd::default_image()
        )
    } else if adb::host_is_x86() {
        match avd::arm_translation_image(avd::DEFAULT_API) {
            Some(image) => format!(
                "translated ({image} x86_64 + libndk_translation — partial; games, Frida, custom preloaders, and /data/local/tmp arm64 binaries may fail)"
            ),
            None if docker && binder && binfmt => {
                "redroid (needs docker + binderfs + binfmt qemu-aarch64; run `redroid up` with an arm64 image)".to_string()
            }
            None => format!(
                "none (run `bootstrap.sh --with-arm64` for the x86_64 bridge; needs system-images;android-{};google_apis_playstore;x86_64)",
                avd::DEFAULT_API
            ),
        }
    } else {
        format!("none (host arch {host} has no matching Android system images)")
    };
    lines.push(format!("arm64 support: {arm64}"));
    let guest = ctx.adb().ok().filter(|a| a.alive()).map(|a| a.props());
    if let Some(p) = &guest {
        let mode = adb::arm64_mode(&p.abi, &p.abilist, &p.native_bridge);
        lines.push(format!(
            "guest: api {}  abi {}  arm64 {}  abilist {}  bridge {}",
            if p.sdk.is_empty() { "-" } else { &p.sdk },
            if p.abi.is_empty() { "-" } else { &p.abi },
            mode,
            if p.abilist.is_empty() { "-" } else { &p.abilist },
            if p.native_bridge.is_empty() { "-" } else { &p.native_bridge }
        ));
    }
    let gpu_plan = gpu::resolve(gpu::GPU_AUTO)?;
    lines.push(format!(
        "gpu auto: {} ({})",
        gpu_plan.backend.name(),
        gpu_plan.reason
    ));
    // Warn about AVDs this host's emulator cannot execute natively.
    for name in &avds {
        if let Some(abi) = avd::avd_abi(name) {
            match avd::host_abi() {
                avd::HostAbi::X86 if abi.starts_with("arm") => warnings.push(format!(
                    "{name}: native {abi} AVD cannot boot on {host}; `up --abi arm64-v8a` uses the translation layer instead"
                )),
                avd::HostAbi::Arm64 if abi.starts_with("x86") => warnings.push(format!(
                    "{name}: native {abi} AVD cannot boot on {host}; use `up --abi arm64-v8a`"
                )),
                _ => {}
            }
        }
    }
    if !emu_ok {
        warnings.push("no SDK emulator: local guests cannot start; `statica connect` still works".to_string());
    }
    if !hvf && !kvm && emu_ok {
        warnings.push("no usable /dev/kvm: guests run under TCG (slow, 4-7 min cold boot); use `install --aot` or `compile <pkg> --mode speed` for large debug APKs".to_string());
    }
    if let Some(fs) = util::fs_type(&avd::avd_home()) {
        if fs == "overlay" || fs == "aufs" {
            warnings.push(format!(
                "AVD home is on {fs}: quick-boot snapshots are skipped; set STATICA_AVD_HOME to an ext4 path (e.g. /workspace/.android-avd)"
            ));
        }
    }
    for w in &warnings {
        lines.push(format!("warning: {w}"));
    }
    if let Some(port) = ctx.port {
        if let Some(pid) = avd::running_pid(port) {
            lines.push(format!("running: emulator-{} (pid {pid})", port));
        } else {
            lines.push("running: none".to_string());
        }
    } else {
        let alive = ctx.adb().map(|a| a.alive()).unwrap_or(false);
        lines.push(format!(
            "target: {} ({})",
            ctx.serial,
            if alive { "online" } else { "offline" }
        ));
    }
    let human = lines.join("\n");
    let guest_json = guest
        .as_ref()
        .map(|p| {
            format!(
                "{{\"api\":{},\"abi\":{},\"abilist\":{},\"native_bridge\":{},\"arm64\":{}}}",
                jstr(&p.sdk),
                jstr(&p.abi),
                jstr(&p.abilist),
                jstr(&p.native_bridge),
                jstr(adb::arm64_mode(&p.abi, &p.abilist, &p.native_bridge))
            )
        })
        .unwrap_or_else(|| "null".to_string());
    ctx.emit(
        &human,
        &format!(
            "{{\"sdk\":{},\"adb\":{},\"emulator\":{},\"java\":{},\"host_arch\":{},\"kvm\":{},\"accel\":{},\"cpus\":{},\"gpu_auto\":{},\"gpu_reason\":{},\"guest\":{},\"avds\":[{}],\"warnings\":[{}]}}",
            jstr(&sdk.display().to_string()),
            adb_ok,
            emu_ok,
            java.is_some(),
            jstr(host),
            kvm,
            jstr(avd::accel()),
            cpus,
            jstr(gpu_plan.backend.name()),
            jstr(&gpu_plan.reason),
            guest_json,
            avds.iter().map(|a| jstr(a)).collect::<Vec<_>>().join(","),
            warnings.iter().map(|w| jstr(w)).collect::<Vec<_>>().join(",")
        ),
    );
    Ok(())
}

pub fn avds(ctx: &Ctx) -> Result<(), String> {
    let dir = avd::avd_home();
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

// ---------------------------------------------------------------- persistent shell sessions
// A detached daemon keeps one `adb shell -t -t` alive per session. Clients
// send one command at a time over a Unix socket, so cwd, exported env and
// background jobs survive separate `statica shell --session` invocations.

fn session_dir() -> PathBuf {
    util::home().join(".statica/sessions")
}

/// Socket header magic. Older clients sent the length first; the daemon still
/// accepts that shape and falls back to the 300 s default timeout.
const SESSION_MAGIC: u32 = 0x5354_4131;
/// Same frame plus a separated-stdout/stderr reply. Older daemons see this as
/// an oversized length and drop the connection, so clients fall back cleanly.
const SESSION_MAGIC_STREAMS: u32 = 0x5354_4132;

fn session_socket(name: &str, serial: &str) -> Result<PathBuf, String> {
    if name.is_empty()
        || !name
            .chars()
            .next()
            .map(|c| c.is_ascii_alphanumeric())
            .unwrap_or(false)
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(format!("invalid session name {name:?}"));
    }
    let dir = session_dir();
    util::ensure_dir(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    let serial_key: String = serial
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    Ok(dir.join(format!("{name}-{serial_key}.sock")))
}

fn read_u32(r: &mut impl Read) -> std::io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn write_u32(w: &mut impl Write, n: u32) -> std::io::Result<()> {
    w.write_all(&n.to_le_bytes())
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn session_connect(name: &str, serial: &str) -> Result<std::os::unix::net::UnixStream, String> {
    use std::os::unix::net::UnixStream;
    let sock = session_socket(name, serial)?;
    if let Ok(stream) = UnixStream::connect(&sock) {
        return Ok(stream);
    }
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    let log_path = session_dir().join(format!("{name}.log"));
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("open {}: {e}", log_path.display()))?;
    Command::new(exe)
        .args(["__session", name, serial])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .map_err(|e| format!("start session daemon: {e}"))?;
    for _ in 0..60 {
        std::thread::sleep(Duration::from_millis(100));
        if let Ok(stream) = UnixStream::connect(&sock) {
            return Ok(stream);
        }
    }
    Err(format!(
        "session daemon did not start; see {}",
        log_path.display()
    ))
}

fn session_stop(name: &str, serial: &str) -> Result<(), String> {
    use std::os::unix::net::UnixStream;
    let sock = session_socket(name, serial)?;
    if let Ok(mut stream) = UnixStream::connect(&sock) {
        let _ = write_u32(&mut stream, 0);
    }
    let _ = fs::remove_file(&sock);
    log(&format!("session {name} stopped"));
    Ok(())
}

/// Kill a daemon that no longer answers on its socket (unclosed quote, hung
/// guest command). The socket alone cannot recover a daemon stuck mid-command.
fn session_kill_daemon(name: &str, serial: &str) {
    let Ok(rd) = fs::read_dir("/proc") else {
        return;
    };
    for entry in rd.flatten() {
        let pid = entry.file_name().to_string_lossy().to_string();
        if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let Ok(raw) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let args: Vec<String> = raw
            .split(|b| *b == 0)
            .map(|s| String::from_utf8_lossy(s).to_string())
            .collect();
        let is_daemon = args.iter().any(|a| a == "__session")
            && args.iter().any(|a| a == name)
            && args.iter().any(|a| a == serial);
        if is_daemon {
            let _ = Command::new("kill").args(["-9", &pid]).status();
        }
    }
}

fn session_reset(name: &str, serial: &str) -> Result<(), String> {
    use std::os::unix::net::UnixStream;
    let sock = session_socket(name, serial)?;
    if let Ok(mut stream) = UnixStream::connect(&sock) {
        let _ = write_u32(&mut stream, 0);
    }
    let _ = fs::remove_file(&sock);
    session_kill_daemon(name, serial);
    log(&format!("session {name} reset"));
    Ok(())
}

fn session_run(
    ctx: &Ctx,
    name: &str,
    cmd: &str,
    cwd: Option<&str>,
    envs: &[String],
    timeout_secs: u64,
) -> Result<(), String> {
    let mut full = String::new();
    if let Some(dir) = cwd {
        full.push_str("cd ");
        full.push_str(&shq(dir));
        full.push_str(" && ");
    }
    for env in envs {
        let (key, value) = env
            .split_once('=')
            .ok_or_else(|| format!("--env needs KEY=VALUE, got {env:?}"))?;
        if key.is_empty()
            || !key
                .chars()
                .next()
                .map(|c| c.is_ascii_alphabetic() || c == '_')
                .unwrap_or(false)
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(format!("--env has an invalid name {key:?}"));
        }
        full.push_str(&format!("export {}={}; ", shq(key), shq(value)));
    }
    full.push_str(cmd);
    let timeout_secs = timeout_secs.clamp(1, 86_400);
    let mut stream = session_connect(name, &ctx.serial)?;
    let started = Instant::now();
    let (code, out, err) = session_exchange(&mut stream, &full, timeout_secs, ctx.json)?;
    let ms = started.elapsed().as_millis();
    if ctx.json {
        ctx.emit(
            "",
            &format!(
                "{{\"session\":{},\"exit\":{code},\"stdout\":{},\"stderr\":{},\"duration_ms\":{ms}}}",
                jstr(name),
                jstr(&out),
                jstr(&err)
            ),
        );
    } else {
        print!("{out}");
        eprint!("{err}");
    }
    if code == SESSION_TIMEOUT_CODE {
        return Err(format!(
            "session {name} timed out after {timeout_secs}s and was restarted; rerun the command"
        ));
    }
    if code != 0 {
        let detail = if err.trim().is_empty() {
            format!("command exited with {code}")
        } else {
            err.trim().to_string()
        };
        return Err(format!("session {name}: {detail}"));
    }
    Ok(())
}

/// Exit code the daemon reports when it had to restart the guest shell.
const SESSION_TIMEOUT_CODE: i32 = -1;

#[derive(Clone, Copy)]
enum SessionStream {
    Out,
    Err,
}

struct SessionRequest {
    cmd: Vec<u8>,
    timeout: u64,
    separated: bool,
}

struct SessionRun {
    code: i32,
    out: Vec<u8>,
    err: Vec<u8>,
    /// stdout+stderr in arrival order, for clients on the legacy protocol.
    merged: Vec<u8>,
    timed_out: bool,
}

fn pump<R: Read + Send + 'static>(
    mut reader: R,
    tx: mpsc::Sender<(SessionStream, Vec<u8>)>,
    stream: SessionStream,
) {
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if tx.send((stream, buf[..n].to_vec())).is_err() {
                    break;
                }
            }
        }
    }
}

fn read_blob(r: &mut impl Read) -> std::io::Result<Vec<u8>> {
    let len = read_u32(r)? as usize;
    if len > 8 * 1024 * 1024 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "session frame too large",
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

fn write_blob(w: &mut impl Write, body: &[u8]) -> std::io::Result<()> {
    write_u32(w, body.len() as u32)?;
    w.write_all(body)
}

/// `None` means the client asked the daemon to stop. A frame that starts with
/// a small number is the pre-magic client shape (length first, 300 s timeout).
fn read_request(r: &mut impl Read) -> std::io::Result<Option<SessionRequest>> {
    let first = match read_u32(r) {
        Ok(0) => return Ok(None),
        Ok(n) => n,
        Err(e) => return Err(e),
    };
    let (len, timeout, separated) = match first {
        SESSION_MAGIC => (read_u32(r)?, read_u32(r)? as u64, false),
        SESSION_MAGIC_STREAMS => (read_u32(r)?, read_u32(r)? as u64, true),
        legacy => (legacy, 300, false),
    };
    if len as usize > 1_000_000 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "session command too large",
        ));
    }
    let mut cmd = vec![0u8; len as usize];
    r.read_exact(&mut cmd)?;
    Ok(Some(SessionRequest {
        cmd,
        timeout: timeout.clamp(1, 86_400),
        separated,
    }))
}

fn write_reply(w: &mut impl Write, run: &SessionRun, separated: bool) -> std::io::Result<()> {
    write_u32(w, run.code as u32)?;
    if separated {
        write_blob(w, &run.out)?;
        write_blob(w, &run.err)?;
    } else {
        write_blob(w, &run.merged)?;
    }
    Ok(())
}

fn session_exchange(
    stream: &mut std::os::unix::net::UnixStream,
    cmd: &str,
    timeout_secs: u64,
    separated: bool,
) -> Result<(i32, String, String), String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(timeout_secs + 5)))
        .map_err(|e| format!("session timeout: {e}"))?;
    let magic = if separated {
        SESSION_MAGIC_STREAMS
    } else {
        SESSION_MAGIC
    };
    write_u32(stream, magic).map_err(|e| format!("session write: {e}"))?;
    write_u32(stream, cmd.len() as u32).map_err(|e| format!("session write: {e}"))?;
    write_u32(stream, timeout_secs as u32).map_err(|e| format!("session write: {e}"))?;
    stream
        .write_all(cmd.as_bytes())
        .map_err(|e| format!("session write: {e}"))?;
    let code = read_u32(stream).map_err(|e| format!("session read: {e}"))? as i32;
    let out = read_blob(stream).map_err(|e| format!("session read: {e}"))?;
    let err = if separated {
        read_blob(stream).map_err(|e| format!("session read: {e}"))?
    } else {
        Vec::new()
    };
    Ok((
        code,
        String::from_utf8_lossy(&out).to_string(),
        String::from_utf8_lossy(&err).to_string(),
    ))
}

/// Drop the daemon's marker and the pty echo of the command itself.
fn clean_session_stream(body: &[u8], cmd_text: &str, drop_echo: bool) -> Vec<u8> {
    let text = String::from_utf8_lossy(body);
    let mut lines: Vec<&str> = text
        .lines()
        .filter(|l| !l.contains("__STATICA_DONE_") && !l.contains("stty -echo; export PS1"))
        .collect();
    if drop_echo {
        while lines
            .first()
            .map(|l| l.trim_end_matches('\r').trim() == cmd_text.trim())
            .unwrap_or(false)
        {
            lines.remove(0);
        }
    }
    lines.join("\n").into_bytes()
}

fn run_script(
    stdin: &mut impl Write,
    rx: &mpsc::Receiver<(SessionStream, Vec<u8>)>,
    cmd: &[u8],
    timeout_secs: u64,
    counter: u64,
) -> SessionRun {
    let mut run = SessionRun {
        code: -1,
        out: Vec::new(),
        err: Vec::new(),
        merged: Vec::new(),
        timed_out: false,
    };
    let marker = format!("__STATICA_DONE_{counter}__:");
    let script = format!(
        "{}\nprintf '\\n__STATICA_DONE_%s__:%s\\n' \"{counter}\" \"$?\"\n",
        String::from_utf8_lossy(cmd)
    );
    if stdin.write_all(script.as_bytes()).is_err() || stdin.flush().is_err() {
        run.err = b"guest shell exited".to_vec();
        run.merged = run.err.clone();
        return run;
    }
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok((stream, chunk)) => {
                run.merged.extend_from_slice(&chunk);
                match stream {
                    SessionStream::Out => {
                        run.out.extend_from_slice(&chunk);
                        if let Some(pos) = find_bytes(&run.out, marker.as_bytes()) {
                            let after = &run.out[pos + marker.len()..];
                            let end = after
                                .iter()
                                .position(|&b| b == b'\n' || b == b'\r')
                                .unwrap_or(after.len());
                            run.code = String::from_utf8_lossy(&after[..end])
                                .trim()
                                .parse::<i32>()
                                .unwrap_or(1);
                            run.out.truncate(pos);
                            break;
                        }
                    }
                    SessionStream::Err => run.err.extend_from_slice(&chunk),
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                // Restart the shell rather than leaving it mid-command:
                // a timed-out guest command would poison later calls.
                run.timed_out = true;
                run.err = b"session command timed out; session restarted".to_vec();
                run.merged = run.err.clone();
                break;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                run.err = b"guest shell exited".to_vec();
                run.merged = run.err.clone();
                break;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
    run
}

pub fn session_daemon(name: &str, serial: &str) -> Result<(), String> {
    use std::os::unix::net::UnixStream;
    let sock = session_socket(name, serial)?;
    if sock.exists() {
        if UnixStream::connect(&sock).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&sock);
    }
    let adb = adb::adb_path();
    if !adb.is_file() {
        return Err(format!("adb not found at {}", adb.display()));
    }
    session_daemon_at(&sock, &adb, serial)
}

fn session_daemon_at(sock: &Path, adb: &Path, serial: &str) -> Result<(), String> {
    use std::os::unix::net::UnixListener;
    let listener =
        UnixListener::bind(sock).map_err(|e| format!("bind {}: {e}", sock.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(sock, fs::Permissions::from_mode(0o600));
    }
    let mut child = Command::new(adb)
        .args(["-s", serial, "shell", "-t", "-t"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("start adb shell: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("adb shell has no stdin")?;
    let (tx, rx) = mpsc::channel();
    if let Some(out) = child.stdout.take() {
        let tx_out = tx.clone();
        std::thread::spawn(move || pump(out, tx_out, SessionStream::Out));
    }
    if let Some(err) = child.stderr.take() {
        std::thread::spawn(move || pump(err, tx, SessionStream::Err));
    }
    let _ = stdin.write_all(b"stty -echo; export PS1=''; unset PROMPT_COMMAND\n");
    let _ = stdin.flush();
    std::thread::sleep(Duration::from_millis(300));
    while rx.try_recv().is_ok() {}
    let mut counter = 0u64;
    let mut stopping = false;
    for conn in listener.incoming() {
        if stopping {
            break;
        }
        let mut stream = match conn {
            Ok(s) => s,
            Err(_) => continue,
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(300)));
        loop {
            let req = match read_request(&mut stream) {
                Ok(Some(r)) => r,
                Ok(None) => {
                    stopping = true;
                    break;
                }
                Err(_) => break,
            };
            while rx.try_recv().is_ok() {}
            counter += 1;
            let mut run = run_script(&mut stdin, &rx, &req.cmd, req.timeout, counter);
            let cmd_text = String::from_utf8_lossy(&req.cmd).to_string();
            run.out = clean_session_stream(&run.out, &cmd_text, true);
            run.err = clean_session_stream(&run.err, "", false);
            run.merged = clean_session_stream(&run.merged, &cmd_text, true);
            if write_reply(&mut stream, &run, req.separated).is_err() {
                break;
            }
            if run.timed_out {
                stopping = true;
                break;
            }
        }
        if stopping {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = fs::remove_file(sock);
    Ok(())
}

pub fn shell(
    ctx: &Ctx,
    cmd: Option<&str>,
    interactive: bool,
    cwd: Option<&str>,
    envs: &[String],
    session: Option<&str>,
    stop_session: bool,
    reset_session: bool,
    timeout: Option<u64>,
) -> Result<(), String> {
    if let Some(secs) = timeout {
        if secs == 0 {
            return Err("--timeout must be greater than zero".into());
        }
    }
    if let Some(name) = session {
        if stop_session {
            return session_stop(name, &ctx.serial);
        }
        if reset_session {
            session_reset(name, &ctx.serial)?;
            if cmd.is_none() {
                return Ok(());
            }
        }
        if interactive {
            return Err("--session runs persistent commands; use `shell -t` for an attached PTY".into());
        }
        let cmd = cmd.ok_or("shell --session needs a command")?;
        return session_run(ctx, name, cmd, cwd, envs, timeout.unwrap_or(300));
    }
    if timeout.is_some() {
        return Err(
            "--timeout applies to `shell --session`; set STATICA_ADB_TIMEOUT for one-shot shells"
                .into(),
        );
    }
    let adb = ctx.adb()?;
    if interactive || cmd.is_none() {
        let code = adb.interactive_shell(cmd)?;
        if code != 0 {
            return Err(format!("shell exited with {code}"));
        }
        return Ok(());
    }
    let mut full = String::new();
    if let Some(dir) = cwd {
        full.push_str("cd ");
        full.push_str(&shq(dir));
        full.push_str(" && ");
    }
    for env in envs {
        let (key, value) = env
            .split_once('=')
            .ok_or_else(|| format!("--env needs KEY=VALUE, got {env:?}"))?;
        if key.is_empty()
            || !key
                .chars()
                .next()
                .map(|c| c.is_ascii_alphabetic() || c == '_')
                .unwrap_or(false)
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(format!("--env has an invalid name {key:?}"));
        }
        full.push_str(&format!("export {}={}; ", shq(key), shq(value)));
    }
    full.push_str(cmd.unwrap());
    let started = Instant::now();
    let out = adb.output(&["shell", &full])?;
    let code = out.status.code().unwrap_or(1);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    if ctx.json {
        ctx.emit(
            "",
            &format!(
                "{{\"exit\":{code},\"command\":{},\"stdout\":{},\"stderr\":{},\"duration_ms\":{}}}",
                jstr(&full),
                jstr(&stdout),
                jstr(&stderr),
                started.elapsed().as_millis()
            ),
        );
    } else {
        print!("{stdout}");
        eprint!("{stderr}");
    }
    if code != 0 {
        return Err(format!("shell exited with {code}"));
    }
    Ok(())
}

// ---------------------------------------------------------------- external targets
pub fn connect(ctx: &Ctx, target: &str) -> Result<(), String> {
    let serial = adb::connect(target)?;
    let adb = Adb::new(&serial)?;
    if !adb.alive() {
        // Fresh `adb connect` targets can flap through offline. Confirm it is
        // actually offline before restarting the server; booting is not offline.
        let mut offline = 0u8;
        for _ in 0..2 {
            if adb.state().as_deref() == Some("offline") {
                offline += 1;
            }
            std::thread::sleep(Duration::from_millis(400));
        }
        if offline >= 2 {
            log(&format!("{serial} stayed offline; trying adb recovery"));
            let _ = adb::recover_offline(&serial);
        }
    }
    if !adb.alive() {
        return Err(format!("connected to {serial} but it is not online yet; retry in a few seconds"));
    }
    log(&format!("attached to {serial}; pass --serial {serial} to other commands"));
    ctx.emit(
        &serial,
        &format!("{{\"serial\":{},\"connected\":true}}", jstr(&serial)),
    );
    Ok(())
}

pub fn disconnect(ctx: &Ctx, serial: Option<&str>) -> Result<(), String> {
    let serial = serial.unwrap_or(&ctx.serial);
    let out = adb::disconnect(serial)?;
    ctx.emit(&out, &format!("{{\"disconnected\":{}}}", jstr(serial)));
    Ok(())
}

// ---------------------------------------------------------------- intents
/// `statica intent` wraps `am start` so deep links, file/MIME intents and
/// native `intent.request` hooks can be exercised without hand-quoting.
pub fn intent(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let cmd = intent_command(args)?;
    let adb = ctx.adb()?;
    let out = adb.sh(&cmd)?;
    ctx.emit(out.trim(), &format!("{{\"intent\":{},\"result\":{}}}", jstr(&cmd), jstr(out.trim())));
    Ok(())
}

/// Build the `am start` command line. Values are shell-quoted once, so spaces,
/// `&`, `?` and `$` survive the device shell.
fn intent_command(args: &[String]) -> Result<String, String> {
    let mut parts = vec!["am".to_string(), "start".to_string()];
    let mut target = false;
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let value = |n: usize| args.get(i + n).cloned();
        match a {
            "-a" | "--action" | "-d" | "--data" | "-t" | "--mime" | "-n" | "--component"
            | "-p" | "--pkg" | "-c" | "--category" | "-f" | "--flag" => {
                let Some(v) = value(1) else {
                    return Err(format!("{a} needs a value"));
                };
                let flag = match a {
                    "-a" | "--action" => "-a",
                    "-d" | "--data" => "-d",
                    "-t" | "--mime" => "-t",
                    "-n" | "--component" => "-n",
                    "-p" | "--pkg" => "-p",
                    "-c" | "--category" => "-c",
                    _ => "-f",
                };
                parts.push(flag.to_string());
                parts.push(shq(&v));
                target = true;
                i += 2;
            }
            "--es" | "--ei" | "--ez" | "--ef" | "--eu" | "--el" | "--esa" | "--eia" => {
                let (Some(k), Some(v)) = (value(1), value(2)) else {
                    return Err(format!("{a} needs KEY VALUE"));
                };
                parts.push(a.to_string());
                parts.push(shq(&k));
                parts.push(shq(&v));
                i += 3;
            }
            "--user" => {
                let Some(v) = value(1) else { return Err("--user needs an id".into()) };
                parts.push("--user".into());
                parts.push(v);
                i += 2;
            }
            "-W" | "--wait" => {
                parts.push("-W".into());
                i += 1;
            }
            "--activity-clear-top" | "--activity-single-top" | "--activity-new-task"
            | "--activity-clear-task" | "--activity-no-animation" => {
                parts.push(a.to_string());
                i += 1;
            }
            other => return Err(format!("intent: unknown option {other:?}")),
        }
    }
    if !target {
        return Err("intent needs -a ACTION, -d URI, or -n PKG/ACTIVITY".into());
    }
    Ok(parts.join(" "))
}

// ---------------------------------------------------------------- special permissions
pub fn appops(ctx: &Ctx, pkg: &str, op: &str, mode: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    if mode.is_empty() {
        let out = adb.sh(&format!("appops get {} {}", shq(pkg), shq(op)))?;
        let raw = out.trim();
        let value = raw
            .strip_prefix(&format!("{op}:"))
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .unwrap_or(if raw.is_empty() { "default" } else { raw });
        ctx.emit(
            &format!("{pkg} {op}: {value}"),
            &format!("{{\"package\":{},\"op\":{},\"value\":{}}}", jstr(pkg), jstr(op), jstr(value)),
        );
        return Ok(());
    }
    if !matches!(mode, "allow" | "deny" | "ignore" | "default" | "reset") {
        return Err("appops mode must be allow|deny|ignore|default|reset".into());
    }
    if mode == "reset" {
        adb.sh(&format!("appops reset {}", shq(pkg)))?;
    } else {
        adb.sh(&format!("appops set {} {} {}", shq(pkg), shq(op), mode))?;
    }
    ctx.emit(
        &format!("appops {op}={mode} for {pkg}"),
        &format!("{{\"package\":{},\"op\":{},\"mode\":{}}}", jstr(pkg), jstr(op), jstr(mode)),
    );
    Ok(())
}

pub fn accessibility(ctx: &Ctx, service: Option<&str>, off: bool) -> Result<(), String> {
    let adb = ctx.adb()?;
    if off {
        adb.sh(
            "settings delete secure enabled_accessibility_services >/dev/null 2>&1; \
             settings put secure accessibility_enabled 0",
        )?;
        ctx.emit("accessibility services cleared", "{\"accessibility\":null}");
        return Ok(());
    }
    let service = service.ok_or("accessibility needs a service component (or --off)")?;
    let current = adb
        .sh_try("settings get secure enabled_accessibility_services")
        .unwrap_or_default();
    let mut list: Vec<String> = current
        .trim()
        .trim_matches(|c| c == '[' || c == ']')
        .split(':')
        .filter(|s| !s.is_empty() && *s != "null")
        .map(|s| s.to_string())
        .collect();
    if !list.iter().any(|s| s == service) {
        list.push(service.to_string());
    }
    adb.sh(&format!(
        "settings put secure enabled_accessibility_services {}; settings put secure accessibility_enabled 1",
        shq(&list.join(":"))
    ))?;
    ctx.emit(
        &format!("accessibility enabled: {}", list.join(":")),
        &format!("{{\"accessibility\":{}}}", jstr(&list.join(":"))),
    );
    Ok(())
}

pub fn whitelist(ctx: &Ctx, pkg: &str, off: bool) -> Result<(), String> {
    let adb = ctx.adb()?;
    let sign = if off { "-" } else { "+" };
    adb.sh(&format!("dumpsys deviceidle whitelist {}", shq(&format!("{sign}{pkg}"))))?;
    ctx.emit(
        &format!("{} battery whitelist for {pkg}", if off { "removed" } else { "added" }),
        &format!("{{\"package\":{},\"whitelisted\":{}}}", jstr(pkg), !off),
    );
    Ok(())
}

// ---------------------------------------------------------------- networking
pub fn forward(ctx: &Ctx, local: &str, remote: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    if local == "--list" || local == "list" {
        let out = adb.out(&["forward", "--list"])?;
        ctx.emit(&out, &format!("{{\"forwards\":{}}}", jstr(&out)));
        return Ok(());
    }
    if local == "--remove" || local == "remove" {
        adb.forward_remove(remote)?;
        ctx.emit(&format!("removed forward {remote}"), &format!("{{\"removed\":{}}}", jstr(remote)));
        return Ok(());
    }
    adb.forward(local, remote)?;
    ctx.emit(
        &format!("forward {local} -> {remote}"),
        &format!("{{\"forward\":[{},{}]}}", jstr(local), jstr(remote)),
    );
    Ok(())
}

pub fn reverse(ctx: &Ctx, remote: &str, local: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    if remote == "--list" || remote == "list" {
        let out = adb.out(&["reverse", "--list"])?;
        ctx.emit(&out, &format!("{{\"reverses\":{}}}", jstr(&out)));
        return Ok(());
    }
    if remote == "--remove" || remote == "remove" {
        adb.reverse_remove(local)?;
        ctx.emit(&format!("removed reverse {local}"), &format!("{{\"removed\":{}}}", jstr(local)));
        return Ok(());
    }
    adb.reverse(remote, local)?;
    ctx.emit(
        &format!("reverse {remote} -> {local}"),
        &format!("{{\"reverse\":[{},{}]}}", jstr(remote), jstr(local)),
    );
    Ok(())
}


// ---------------------------------------------------------------- native binaries
pub fn run_bin(ctx: &Ctx, local: &str, args: &[String], timeout: Option<u64>) -> Result<(), String> {
    let adb = ctx.adb()?;
    let path = Path::new(local);
    if !path.is_file() {
        return Err(format!("{local} does not exist"));
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or("run-bin needs a file name")?;
    if let Some(machine) = elf_machine(path) {
        let guest = adb.props();
        let abilist = guest.abilist.trim();
        if !abilist.is_empty() {
            match abi_for_machine(machine) {
                Some(needed) if !abilist.split(',').any(|a| a == needed) => {
                    return Err(format!(
                        "{name} is {needed} but the guest ABI list is {abilist}; build for one of those ABIs or use a matching guest"
                    ));
                }
                Some("arm64-v8a") if guest.abi.starts_with("x86") => {
                    log("warning: arm64 binary on an x86_64 guest; native bridge may not cover direct /data/local/tmp execution");
                }
                Some(_) => {}
                None => log(&format!("warning: unknown ELF machine 0x{machine:x}; skipping ABI check")),
            }
        }
    }
    let remote = format!("/data/local/tmp/{name}");
    adb.out(&["push", local, &remote])?;
    adb.sh(&format!("chmod 755 {}", shq(&remote)))?;
    let mut cmd = String::from("cd /data/local/tmp && ");
    if let Some(secs) = timeout {
        cmd.push_str(&format!("timeout {secs} "));
    }
    cmd.push_str(&format!("./{}", shq(&name)));
    for a in args {
        cmd.push(' ');
        cmd.push_str(&shq(a));
    }
    log(&format!("running {cmd}"));
    let started = Instant::now();
    let mut c = adb.base();
    c.arg("shell").arg(&cmd).stdin(Stdio::null());
    let (code, stdout, stderr) = if ctx.json {
        let out = c.output().map_err(|e| format!("run-bin: {e}"))?;
        (
            out.status.code().unwrap_or(1),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    } else {
        c.stdout(Stdio::inherit()).stderr(Stdio::inherit());
        let status = c.status().map_err(|e| format!("run-bin: {e}"))?;
        (status.code().unwrap_or(1), String::new(), String::new())
    };
    let json = format!(
        "{{\"exit\":{code},\"binary\":{},\"stdout\":{},\"stderr\":{},\"duration_ms\":{}}}",
        jstr(&remote),
        jstr(&stdout),
        jstr(&stderr),
        started.elapsed().as_millis()
    );
    ctx.emit(&format!("{name} exited with {code}"), &json);
    if code != 0 {
        return Err(format!("{name} exited with {code}"));
    }
    Ok(())
}

fn elf_machine(path: &Path) -> Option<u16> {
    let mut data = [0u8; 20];
    fs::File::open(path).ok()?.read_exact(&mut data).ok()?;
    if &data[..4] != b"\x7fELF" {
        return None;
    }
    match data[5] {
        1 => Some(u16::from_le_bytes([data[18], data[19]])),
        2 => Some(u16::from_be_bytes([data[18], data[19]])),
        _ => None,
    }
}

fn abi_for_machine(machine: u16) -> Option<&'static str> {
    match machine {
        0x03 => Some("x86"),
        0x28 => Some("armeabi-v7a"),
        0x3e => Some("x86_64"),
        0xb7 => Some("arm64-v8a"),
        _ => None,
    }
}

// ---------------------------------------------------------------- sensors / telephony
pub fn sensor(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    let sub = args.first().map(|s| s.as_str()).unwrap_or("list");
    if sub == "list" {
        let text = "acceleration | gyroscope | magnetic-field | orientation | light | proximity | pressure | temperature | humidity\nfinger <id> | finger remove";
        ctx.emit(text, "{\"sensors\":[\"acceleration\",\"gyroscope\",\"magnetic-field\",\"orientation\",\"light\",\"proximity\",\"pressure\",\"temperature\",\"humidity\"]}");
        return Ok(());
    }
    if sub == "finger" {
        return match args.get(1).map(|s| s.as_str()) {
            Some("remove") | None => {
                adb.out(&["emu", "finger", "remove"])?;
                ctx.emit("finger removed", "{\"finger\":null}");
                Ok(())
            }
            Some(id) => {
                adb.out(&["emu", "finger", "touch", id])?;
                ctx.emit(&format!("finger {id} touched"), &format!("{{\"finger\":{}}}", jstr(id)));
                Ok(())
            }
        };
    }
    let name = match sub {
        "accel" | "accelerometer" => "acceleration",
        "gyro" => "gyroscope",
        "mag" | "magnetometer" => "magnetic-field",
        "orient" => "orientation",
        other => other,
    };
    let values: Vec<String> = args[1..].to_vec();
    if values.is_empty() {
        return Err("sensor needs NAME VALUE [VALUE VALUE]".into());
    }
    let value = values.join(":");
    adb.out(&["emu", "sensor", "set", name, &value])?;
    ctx.emit(
        &format!("sensor {name} = {value}"),
        &format!("{{\"sensor\":{},\"value\":{}}}", jstr(name), jstr(&value)),
    );
    Ok(())
}

pub fn sms(ctx: &Ctx, number: &str, text: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    adb.out(&["emu", "sms", "send", number, text])?;
    ctx.emit(
        &format!("SMS to {number}: {text}"),
        &format!("{{\"sms\":{{\"to\":{},\"text\":{}}}}}", jstr(number), jstr(text)),
    );
    Ok(())
}

pub fn call(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    match args.first().map(|s| s.as_str()) {
        Some("end") | Some("cancel") => {
            let mut cmd = vec!["emu", "gsm", "cancel"];
            if let Some(number) = args.get(1).filter(|n| !n.is_empty()) {
                cmd.push(number.as_str());
            }
            adb.out(&cmd)?;
            ctx.emit("call ended", "{\"call\":\"ended\"}");
        }
        Some(number) => {
            adb.out(&["emu", "gsm", "call", number])?;
            ctx.emit(&format!("calling {number}"), &format!("{{\"call\":{}}}", jstr(number)));
        }
        None => return Err("call needs a number, or `call end [number]`".into()),
    }
    Ok(())
}

pub fn airplane(ctx: &Ctx, on: bool) -> Result<(), String> {
    let adb = ctx.adb()?;
    let flag = if on { "1" } else { "0" };
    adb.sh(&format!(
        "settings put global airplane_mode_on {flag}; \
         am broadcast -a android.intent.action.AIRPLANE_MODE --ez state {} >/dev/null 2>&1",
        if on { "true" } else { "false" }
    ))?;
    ctx.emit(
        &format!("airplane mode {}", if on { "on" } else { "off" }),
        &format!("{{\"airplane\":{on}}}"),
    );
    Ok(())
}

pub fn battery(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    match args.first().map(|s| s.as_str()) {
        Some("reset") | None => {
            adb.sh("dumpsys battery reset")?;
            ctx.emit("battery reset to real values", "{\"battery\":\"reset\"}");
        }
        Some(level) => {
            let level: u32 = level.parse().map_err(|_| "battery level must be 0-100")?;
            if level > 100 {
                return Err("battery level must be 0-100".into());
            }
            let status = match args.get(1).map(|s| s.as_str()) {
                Some("charging") => 2,
                Some("discharging") => 3,
                Some("not-charging") => 4,
                Some("full") => 5,
                _ => 3,
            };
            adb.sh(&format!("dumpsys battery set level {level}; dumpsys battery set status {status}"))?;
            ctx.emit(
                &format!("battery level {level}, status {status}"),
                &format!("{{\"battery\":{{\"level\":{level},\"status\":{status}}}}}"),
            );
        }
    }
    Ok(())
}

pub fn rotate(ctx: &Ctx, mode: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let (auto, rotation) = match mode {
        "auto" => (1, None),
        "portrait" | "0" => (0, Some(0)),
        "landscape" | "90" | "1" => (0, Some(1)),
        "reverse-portrait" | "180" | "2" => (0, Some(2)),
        "reverse-landscape" | "270" | "3" => (0, Some(3)),
        other => {
            return Err(format!(
                "rotate: unknown {other:?} (auto|portrait|landscape|reverse-portrait|reverse-landscape)"
            ))
        }
    };
    adb.sh(&format!("settings put system accelerometer_rotation {auto}"))?;
    if let Some(r) = rotation {
        adb.sh(&format!("settings put system user_rotation {r}"))?;
    }
    ctx.emit(
        &format!("rotation: {mode}"),
        &format!("{{\"rotation\":{},\"auto\":{}}}", jstr(mode), auto == 1),
    );
    Ok(())
}

// ---------------------------------------------------------------- system inspection
pub fn notifications(ctx: &Ctx) -> Result<(), String> {
    let adb = ctx.adb()?;
    let out = adb.sh("dumpsys notification --noredact")?;
    ctx.emit(&out, &format!("{{\"notifications\":{}}}", jstr(&out)));
    Ok(())
}

pub fn windows(ctx: &Ctx) -> Result<(), String> {
    let adb = ctx.adb()?;
    let raw = adb.sh("dumpsys window windows")?;
    let kept: Vec<&str> = raw
        .lines()
        .filter(|l| {
            l.contains("Window #")
                || l.contains("mCurrentFocus")
                || l.contains("mFocusedApp")
                || l.contains("mObscuringWindow")
        })
        .collect();
    let out = kept.join("\n");
    ctx.emit(&out, &format!("{{\"windows\":{}}}", jstr(&out)));
    Ok(())
}

const CLIP_REMOTE: &str = "/data/local/tmp/statica-clip.dex";
const CLIP_DEX: &[u8] = include_bytes!("../assets/statica-clip.dex");

/// API 35 dropped `cmd clipboard`, but shell UID can call IClipboard directly.
/// The tiny dex uses `com.android.shell` as the calling package so appops
/// accepts it; it is pushed once per boot and runs through app_process.
fn clipboard_helper(adb: &Adb) -> Result<(), String> {
    if adb
        .sh_try(&format!("test -s {CLIP_REMOTE} && echo ok"))
        .as_deref()
        == Some("ok")
    {
        return Ok(());
    }
    let dir = temp_dir("clip")?;
    let local = dir.join("statica-clip.dex");
    fs::write(&local, CLIP_DEX).map_err(|e| format!("write clipboard helper: {e}"))?;
    let pushed = adb.out(&[
        "push",
        local.to_str().ok_or("clipboard helper path is not UTF-8")?,
        CLIP_REMOTE,
    ]);
    let _ = fs::remove_dir_all(&dir);
    pushed.map(|_| ())
}

fn clipboard_app(adb: &Adb, verb: &str, text: Option<&str>) -> Result<String, String> {
    clipboard_helper(adb)?;
    let base = format!("CLASSPATH={CLIP_REMOTE} app_process /system/bin com.statica.Clip {verb}");
    let cmd = match text {
        Some(t) => format!("{base} {}", shq(t)),
        None => base,
    };
    let o = adb.output(&["shell", &cmd])?;
    let out = format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    if !o.status.success() || out.contains("ERR ") {
        return Err(format!("clipboard helper failed: {}", out.trim()));
    }
    Ok(out.trim().to_string())
}

pub fn clipboard(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    match args.first().map(|s| s.as_str()) {
        Some("get") | None => {
            let out = clipboard_app(&adb, "get", None).or_else(|helper| {
                adb.sh_try("cmd clipboard get")
                    .filter(|s| !s.contains("No shell command"))
                    .ok_or(helper)
            })?;
            ctx.emit(&out, &format!("{{\"clipboard\":{}}}", jstr(out.trim())));
        }
        Some("set") => {
            let text = args[1..].join(" ");
            if text.is_empty() {
                return Err("clipboard set needs text".into());
            }
            clipboard_app(&adb, "set", Some(&text)).or_else(|helper| {
                adb.sh_try(&format!("cmd clipboard set text {}", shq(&text)))
                    .filter(|s| !s.contains("No shell command"))
                    .ok_or(helper)
                    .map(|_| String::new())
            })?;
            ctx.emit(&format!("clipboard set ({} chars)", text.chars().count()), "{\"clipboard\":\"set\"}");
        }
        Some(other) => return Err(format!("clipboard: unknown {other:?} (get|set TEXT)")),
    }
    Ok(())
}

pub fn root(ctx: &Ctx, unroot: bool) -> Result<(), String> {
    let adb = ctx.adb()?;
    let out = if unroot { adb.unroot()? } else { adb.root()? };
    let state = if unroot { "unroot" } else { "root" };
    ctx.emit(
        &format!("adbd {state}: {}", out.trim()),
        &format!("{{\"adbd\":{}}}", jstr(state)),
    );
    Ok(())
}

// ---------------------------------------------------------------- launcher handoff
pub fn wait_pkg(ctx: &Ctx, pkg: &str, timeout: u64) -> Result<(), String> {
    let adb = ctx.adb()?;
    let start = Instant::now();
    loop {
        if let Some(pid) = adb.pid_of(pkg) {
            ctx.emit(
                &format!("{pkg} is running (pid {pid})"),
                &format!("{{\"package\":{},\"pid\":{},\"running\":true}}", jstr(pkg), jstr(&pid)),
            );
            return Ok(());
        }
        if start.elapsed() >= Duration::from_secs(timeout.max(1)) {
            return Err(format!(
                "{pkg} did not start within {timeout}s; check `statica logs --crash`"
            ));
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

pub fn anim(ctx: &Ctx, on: bool) -> Result<(), String> {
    let adb = ctx.adb()?;
    let value = if on { "1" } else { "0" };
    for key in [
        "window_animation_scale",
        "transition_animation_scale",
        "animator_duration_scale",
    ] {
        adb.sh(&format!("settings put global {key} {value}"))?;
    }
    ctx.emit(
        &format!("animations {}", if on { "on" } else { "off" }),
        &format!("{{\"animations\":{}}}", if on { "true" } else { "false" }),
    );
    Ok(())
}

// ---------------------------------------------------------------- settings
/// Generic `settings get|put|delete` so dark mode, locale, font scale, animation
/// speed and other system state can be toggled without a bespoke subcommand.
pub fn setting(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    let op = args.first().map(|s| s.as_str()).unwrap_or("");
    let ns = args.get(1).ok_or("setting needs NAMESPACE (system|secure|global)")?;
    let key = args.get(2).ok_or("setting needs KEY")?;
    let cmd = match op {
        "get" => format!("settings get {} {}", shq(ns), shq(key)),
        "put" => {
            let value = args.get(3).ok_or("setting put needs VALUE")?;
            format!("settings put {} {} {}", shq(ns), shq(key), shq(value))
        }
        "delete" => format!("settings delete {} {}", shq(ns), shq(key)),
        other => return Err(format!("setting: unknown op {other:?} (get|put|delete)")),
    };
    let out = adb.sh(&cmd)?;
    ctx.emit(
        &format!("{} = {}", key, out.trim()),
        &format!("{{\"namespace\":{},\"key\":{},\"value\":{}}}", jstr(ns), jstr(key), jstr(out.trim())),
    );
    Ok(())
}

// ---------------------------------------------------------------- gestures
pub fn gesture(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    let sub = args.first().map(|s| s.as_str()).unwrap_or("");
    let num = |i: usize| -> Result<i32, String> {
        args.get(i)
            .and_then(|v| v.parse().ok())
            .ok_or_else(|| format!("{sub} needs numeric arguments"))
    };
    match sub {
        "long-press" | "longpress" => {
            let (x, y) = (num(1)?, num(2)?);
            let ms = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(800);
            adb.sh(&format!("input swipe {x} {y} {x} {y} {ms}"))?;
            ctx.emit(
                &format!("long-pressed {x},{y} for {ms}ms"),
                &format!("{{\"long_press\":[{x},{y}],\"ms\":{ms}}}"),
            );
        }
        "double-tap" | "doubletap" => {
            let (x, y) = (num(1)?, num(2)?);
            adb.sh(&format!("input tap {x} {y}; sleep 0.08; input tap {x} {y}"))?;
            ctx.emit(&format!("double-tapped {x},{y}"), &format!("{{\"double_tap\":[{x},{y}]}}"));
        }
        "drag" => {
            let (x1, y1, x2, y2) = (num(1)?, num(2)?, num(3)?, num(4)?);
            let ms = args.get(5).and_then(|v| v.parse().ok()).unwrap_or(800);
            adb.sh(&format!("input swipe {x1} {y1} {x2} {y2} {ms}"))?;
            ctx.emit(
                &format!("dragged {x1},{y1} -> {x2},{y2}"),
                &format!("{{\"drag\":[{x1},{y1},{x2},{y2}],\"ms\":{ms}}}"),
            );
        }
        "scroll" => {
            let dir = args.get(1).map(|s| s.as_str()).unwrap_or("down");
            let (dw, dh) = display_size(&adb).unwrap_or((1080, 2400));
            let (w, h) = (dw as i32, dh as i32);
            let amount: i32 = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(h / 3);
            let (a, b) = match dir {
                "down" => ((w / 2, h * 2 / 3), (w / 2, h * 2 / 3 - amount)),
                "up" => ((w / 2, h / 3), (w / 2, h / 3 + amount)),
                "right" => ((w / 3, h / 2), (w / 3 + amount, h / 2)),
                "left" => ((w * 2 / 3, h / 2), (w * 2 / 3 - amount, h / 2)),
                other => return Err(format!("scroll: unknown direction {other:?} (up|down|left|right)")),
            };
            adb.sh(&format!("input swipe {} {} {} {} 300", a.0, a.1, b.0, b.1))?;
            ctx.emit(&format!("scrolled {dir}"), &format!("{{\"scroll\":{}}}", jstr(dir)));
        }
        "pinch" => {
            let (human, json) = pinch(&adb, args)?;
            ctx.emit(&human, &json);
        }
        other => {
            return Err(format!(
                "gesture: unknown {other:?} (long-press|double-tap|drag|scroll|pinch)"
            ))
        }
    }
    Ok(())
}

/// Replay a file of raw `sendevent /dev/input/eventN TYPE CODE VALUE` lines.
/// This is the escape hatch for multi-touch and gamepad sequences that `input`
/// cannot express.
pub fn sendevent(ctx: &Ctx, file: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let path = Path::new(file);
    if !path.is_file() {
        return Err(format!("{file} does not exist"));
    }
    let remote = "/data/local/tmp/statica-events.sh";
    adb.out(&["push", file, remote])?;
    adb.sh(&format!("chmod 755 {remote}"))?;
    let out = adb.sh(&format!("sh {remote}"))?;
    ctx.emit(&out, &format!("{{\"sendevent\":{}}}", jstr(&out)));
    Ok(())
}

// ---------------------------------------------------------------- screen mirroring
pub fn scrcpy(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let mut rest = args.to_vec();
    let want_install = rest.iter().any(|a| a == "--install");
    rest.retain(|a| a != "--install");
    let bin = if want_install {
        let bin = install_scrcpy()?;
        if rest.is_empty() {
            ctx.emit(
                &bin.display().to_string(),
                &format!("{{\"scrcpy\":{}}}", jstr(&bin.display().to_string())),
            );
            return Ok(());
        }
        bin
    } else {
        scrcpy_bin().ok_or(
            "scrcpy not found; run `statica scrcpy --install` (Linux x86_64) or install it with your package manager",
        )?
    };
    let mut c = Command::new(bin);
    c.arg("-s")
        .arg(&ctx.serial)
        .args(&rest)
        .env("ADB", adb::adb_path());
    let status = c
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .map_err(|e| format!("scrcpy: {e}"))?;
    if !status.success() {
        return Err(format!("scrcpy exited with {}", status.code().unwrap_or(1)));
    }
    Ok(())
}

// ---------------------------------------------------------------- instrumentation / profiling
pub fn instrument(ctx: &Ctx, component: &str, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    let mut cmd = String::from("am instrument -w");
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--es" | "--ei" | "--ez" | "--ef" | "--e" => {
                if i + 2 >= args.len() {
                    return Err(format!("{} needs KEY VALUE", args[i]));
                }
                cmd.push_str(&format!(
                    " {} {} {}",
                    args[i],
                    shq(&args[i + 1]),
                    shq(&args[i + 2])
                ));
                i += 3;
            }
            "--no-window-animation" | "--no-isolated-storage" => {
                cmd.push(' ');
                cmd.push_str(&args[i]);
                i += 1;
            }
            other => return Err(format!("instrument: unknown option {other:?}")),
        }
    }
    cmd.push(' ');
    cmd.push_str(&shq(component));
    let out = adb.sh(&cmd)?;
    ctx.emit(out.trim(), &format!("{{\"instrument\":{},\"result\":{}}}", jstr(component), jstr(out.trim())));
    Ok(())
}

/// GLES/Vulkan/ABI/display capabilities, so a game run can be judged against
/// what the guest actually offers.
pub fn caps(ctx: &Ctx) -> Result<(), String> {
    let adb = ctx.adb()?;
    let props = adb.props();
    let get = |key: &str| {
        adb.sh_try(&format!("getprop {key}"))
            .unwrap_or_default()
            .trim()
            .to_string()
    };
    let gles = get("ro.opengles.version");
    let vulkan = get("ro.hardware.vulkan");
    let gpu = get("ro.hardware.egl");
    let bridge = get("ro.dalvik.vm.native.bridge");
    let bridge_exec = get("ro.enable.native.bridge.exec");
    let (w, h) = display_size(&adb).unwrap_or((0, 0));
    let density = display_density(&adb).unwrap_or(0);
    let human = format!(
        "android: {} (API {})\nabi: {}\nabilist: {}\ngles: {}\nvulkan: {}\negl: {}\nnative_bridge: {} (exec={})\ndisplay: {w}x{h} @ {density}dpi",
        props.release, props.sdk, props.abi, props.abilist, gles, vulkan, gpu, bridge, bridge_exec
    );
    ctx.emit(
        &human,
        &format!(
            "{{\"android\":{},\"sdk\":{},\"abi\":{},\"abilist\":{},\"gles\":{},\"vulkan\":{},\"egl\":{},\"native_bridge\":{},\"native_bridge_exec\":{},\"width\":{w},\"height\":{h},\"density\":{density}}}",
            jstr(&props.release),
            jstr(&props.sdk),
            jstr(&props.abi),
            jstr(&props.abilist),
            jstr(&gles),
            jstr(&vulkan),
            jstr(&gpu),
            jstr(&bridge),
            jstr(&bridge_exec)
        ),
    );
    Ok(())
}

/// meminfo + gfxinfo for one package, the quickest "why is it slow/heavy" pair.
pub fn profile(ctx: &Ctx, pkg: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let mem = adb.sh(&format!("dumpsys meminfo {}", shq(pkg)))?;
    let gfx = adb.sh(&format!("dumpsys gfxinfo {}", shq(pkg)))?;
    let human = format!("== meminfo ==\n{mem}\n== gfxinfo ==\n{gfx}");
    ctx.emit(
        &human,
        &format!("{{\"package\":{},\"meminfo\":{},\"gfxinfo\":{}}}", jstr(pkg), jstr(&mem), jstr(&gfx)),
    );
    Ok(())
}


// ---------------------------------------------------------------- multi-touch
#[derive(Debug, Clone, PartialEq)]
pub struct TouchDevice {
    pub path: String,
    pub name: String,
    pub max_x: u32,
    pub max_y: u32,
    pub has_slot: bool,
    pub has_btn_touch: bool,
}

fn max_of(line: &str) -> Option<u32> {
    let idx = line.find("max ")?;
    line[idx + 4..]
        .split(|c: char| !c.is_ascii_digit())
        .next()?
        .parse()
        .ok()
}

/// Parse `getevent -pl` into the multitouch devices it exposes.
pub fn parse_touch_devices(text: &str) -> Vec<TouchDevice> {
    let mut out = Vec::new();
    let mut cur: Option<TouchDevice> = None;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with("add device") {
            if let Some(d) = cur.take() {
                if d.max_x > 0 && d.max_y > 0 {
                    out.push(d);
                }
            }
            let path = t
                .split_once(": ")
                .map(|(_, p)| p.trim().to_string())
                .unwrap_or_default();
            cur = Some(TouchDevice {
                path,
                name: String::new(),
                max_x: 0,
                max_y: 0,
                has_slot: false,
                has_btn_touch: false,
            });
            continue;
        }
        let Some(d) = cur.as_mut() else { continue };
        if let Some(rest) = t.strip_prefix("name:") {
            d.name = rest.trim().trim_matches('"').to_string();
        }
        if t.contains("ABS_MT_SLOT") {
            d.has_slot = true;
        }
        if t.contains("BTN_TOUCH") {
            d.has_btn_touch = true;
        }
        if t.contains("ABS_MT_POSITION_X") {
            if let Some(v) = max_of(t) {
                d.max_x = v;
            }
        }
        if t.contains("ABS_MT_POSITION_Y") {
            if let Some(v) = max_of(t) {
                d.max_y = v;
            }
        }
    }
    if let Some(d) = cur {
        if d.max_x > 0 && d.max_y > 0 {
            out.push(d);
        }
    }
    out.sort_by_key(|d| !d.has_slot);
    out
}

fn touch_device(adb: &Adb) -> Result<TouchDevice, String> {
    let out = adb.sh("getevent -pl 2>/dev/null")?;
    parse_touch_devices(&out)
        .into_iter()
        .find(|d| d.has_slot)
        .or_else(|| parse_touch_devices(&out).into_iter().next())
        .ok_or_else(|| {
            "no multitouch input device found; `statica inputs` lists what the guest exposes".to_string()
        })
}

/// Protocol-B two-finger script. Coordinates are already in device units.
pub fn pinch_script(
    dev: &TouchDevice,
    cx: u32,
    cy: u32,
    start: u32,
    end: u32,
    steps: u32,
    ms: u32,
) -> String {
    let mut s = String::new();
    macro_rules! ev {
        ($ty:expr, $code:expr, $value:expr) => {
            s.push_str(&format!(
                "sendevent {} {} {} {};",
                dev.path, $ty, $code, $value
            ))
        };
    }
    let steps = steps.max(1);
    let delay_us = (ms as u64 * 1000 / steps as u64).max(1000);
    let left = |spread: u32| cx.saturating_sub(spread) as i64;
    let right = |spread: u32| (cx as u64 + spread as u64).min(dev.max_x as u64) as i64;

    ev!(3, 47, 0); // ABS_MT_SLOT
    ev!(3, 57, 1); // ABS_MT_TRACKING_ID
    ev!(3, 53, left(start)); // ABS_MT_POSITION_X
    ev!(3, 54, cy as i64);
    ev!(3, 47, 1);
    ev!(3, 57, 2);
    ev!(3, 53, right(start));
    ev!(3, 54, cy as i64);
    if dev.has_btn_touch {
        ev!(1, 330, 1); // BTN_TOUCH
    }
    ev!(0, 0, 0); // SYN_REPORT

    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        let spread = start as f64 + (end as f64 - start as f64) * t;
        let spread = spread.max(1.0) as u32;
        ev!(3, 47, 0);
        ev!(3, 53, left(spread));
        ev!(3, 54, cy as i64);
        ev!(3, 47, 1);
        ev!(3, 53, right(spread));
        ev!(3, 54, cy as i64);
        ev!(0, 0, 0);
        s.push_str(&format!("usleep {delay_us};"));
    }

    ev!(3, 47, 0);
    ev!(3, 57, -1);
    ev!(3, 47, 1);
    ev!(3, 57, -1);
    if dev.has_btn_touch {
        ev!(1, 330, 0);
    }
    ev!(0, 0, 0);
    s
}

fn pinch(adb: &Adb, args: &[String]) -> Result<(String, String), String> {
    let dir = args.get(1).map(|s| s.as_str()).unwrap_or("in");
    if dir != "in" && dir != "out" {
        return Err("gesture pinch needs in|out".into());
    }
    let dev = touch_device(adb)?;
    let writable = || {
        adb.sh(&format!("test -w {} && command -v sendevent >/dev/null && echo yes", dev.path))
            .unwrap_or_default()
            .contains("yes")
    };
    if !writable() {
        log("pinch: requesting root for sendevent");
        let _ = adb.root();
        if !writable() {
            return Err(format!(
                "{} is not writable or sendevent is missing; pinch needs root (`statica root`) on production devices",
                dev.path
            ));
        }
    }
    let (w, h) = display_size(adb).unwrap_or((dev.max_x + 1, dev.max_y + 1));
    let cx = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(w / 2);
    let cy = args.get(3).and_then(|v| v.parse().ok()).unwrap_or(h / 2);
    let spread = args.get(4).and_then(|v| v.parse().ok()).unwrap_or(w / 6);
    let ms = args.get(5).and_then(|v| v.parse().ok()).unwrap_or(400);
    let sx = |x: u32| ((x as u64 * dev.max_x as u64) / w.max(2) as u64) as u32;
    let sy = |y: u32| ((y as u64 * dev.max_y as u64) / h.max(2) as u64) as u32;
    let (cx, cy, spread) = (sx(cx).min(dev.max_x), sy(cy).min(dev.max_y), sx(spread).max(2));
    let (start, end) = if dir == "in" {
        (spread, (spread / 4).max(1))
    } else {
        ((spread / 4).max(1), spread)
    };
    let script = pinch_script(&dev, cx, cy, start, end, 12, ms);
    adb.sh(&script)?;
    Ok((
        format!("pinched {dir} at {cx},{cy} on {} (spread {start}->{end})", dev.path),
        format!(
            "{{\"pinch\":{},\"device\":{},\"center\":[{cx},{cy}],\"from\":{start},\"to\":{end}}}",
            jstr(dir),
            jstr(&dev.path)
        ),
    ))
}

// ---------------------------------------------------------------- input devices
pub fn inputs(ctx: &Ctx) -> Result<(), String> {
    let adb = ctx.adb()?;
    let out = adb.sh("getevent -pl 2>/dev/null")?;
    let kept: Vec<&str> = out
        .lines()
        .filter(|l| {
            let t = l.trim();
            t.starts_with("add device")
                || t.starts_with("name:")
                || t.contains("ABS_MT_SLOT")
                || t.contains("ABS_MT_TRACKING_ID")
                || t.contains("ABS_MT_TOUCH_MAJOR")
                || t.contains("ABS_MT_PRESSURE")
                || t.contains("ABS_MT_POSITION")
                || t.contains("ABS_X")
                || t.contains("ABS_Y")
                || t.contains("BTN_")
                || t.contains("KEY (")
                || t.contains("ABS (")
        })
        .collect();
    let human = kept.join("\n");
    ctx.emit(&human, &format!("{{\"inputs\":{}}}", jstr(&human)));
    Ok(())
}

pub fn gms(ctx: &Ctx) -> Result<(), String> {
    let adb = ctx.adb()?;
    let out = adb
        .sh_try("pm list packages | grep -E 'com.google.android.gms|com.android.vending|com.google.android.gsf'")
        .unwrap_or_default();
    let play = out.contains("com.android.vending");
    let gms = out.contains("com.google.android.gms");
    ctx.emit(
        &format!(
            "Google Play services: {}\nPlay Store: {}\n{}",
            if gms { "present" } else { "missing" },
            if play { "present" } else { "missing" },
            if play { "sign in manually in the Play Store" } else { "boot --image google_apis_playstore for Play services" }
        ),
        &format!("{{\"gms\":{gms},\"play_store\":{play}}}"),
    );
    Ok(())
}

pub fn play(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    let cmd = match args.first() {
        Some(pkg) => format!(
            "am start -a android.intent.action.VIEW -d {}",
            shq(&format!("market://details?id={pkg}"))
        ),
        None => "am start -n com.android.vending/.AssetBrowserActivity".to_string(),
    };
    let out = adb
        .sh_try(&cmd)
        .ok_or("Play Store is not installed; boot --image google_apis_playstore")?;
    if out.contains("Error") || out.contains("does not exist") {
        return Err("Play Store is not installed; boot --image google_apis_playstore".into());
    }
    ctx.emit(&out, &format!("{{\"play\":{}}}", jstr(out.trim())));
    Ok(())
}

pub fn camera(ctx: &Ctx) -> Result<(), String> {
    let mut host = Vec::new();
    if let Ok(rd) = fs::read_dir("/dev") {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.starts_with("video") {
                host.push(format!("/dev/{name}"));
            }
        }
    }
    host.sort();
    let adb = ctx.adb()?;
    let guest = adb
        .sh_try("dumpsys media.camera | grep -m8 -E 'Camera [0-9]|Number of camera'")
        .unwrap_or_default();
    ctx.emit(
        &format!(
            "host cameras: {}\nguest cameras:\n{}\nuse --camera-back webcam0|virtualscene|emulated",
            if host.is_empty() { "none (use virtualscene)".to_string() } else { host.join(", ") },
            guest.trim()
        ),
        &format!("{{\"host\":{},\"guest\":{}}}", jstr(&host.join(",")), jstr(guest.trim())),
    );
    Ok(())
}

pub fn snapshot(ctx: &Ctx, action: &str, name: &str) -> Result<(), String> {
    let adb = ctx.adb()?;
    let out = match action {
        "list" => adb.out(&["emu", "avd", "snapshot", "list"])?,
        "save" | "load" | "delete" => {
            let clean = name.trim();
            if clean.is_empty() {
                return Err("snapshot: a name is required for save/load/delete".into());
            }
            if clean.len() > 64
                || !clean
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
            {
                return Err(format!(
                    "snapshot: invalid name {clean:?} (use letters, digits, '_', '-', '.')"
                ));
            }
            if action == "save" && !util::snapshots_supported_at(&avd::avd_home()) {
                return Err(
                    "snapshots are unsupported on this filesystem (overlayfs/aufs); use a cold boot"
                        .to_string(),
                );
            }
            adb.out(&["emu", "avd", "snapshot", action, clean])?
        }
        other => return Err(format!("snapshot: unknown {other:?} (list|save|load|delete)")),
    };
    if action == "load" {
        // A loaded SwiftShader snapshot can restore to a uniform black screen
        // and still "succeed"; surface it so callers cold-boot instead.
        if let Some(d) = wait_display(&adb, Duration::from_secs(60)) {
            if !d.live() {
                return Err(format!(
                    "snapshot {name} loaded to a uniform/black frame ({}x{}, {} byte values); cold boot with `statica up --wipe`",
                    d.width, d.height, d.unique
                ));
            }
        }
    }
    ctx.emit(
        &format!("snapshot {action} {name}: {}", out.trim()),
        &format!("{{\"snapshot\":{},\"action\":{},\"output\":{}}}", jstr(name), jstr(action), jstr(out.trim())),
    );
    Ok(())
}

// ---------------------------------------------------------------- native profilers
fn pkg_and_seconds(args: &[String], default: u64, what: &str) -> Result<(String, u64), String> {
    let mut pkg = None;
    let mut seconds = default;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--seconds" => {
                let value = args
                    .get(i + 1)
                    .ok_or_else(|| format!("{what}: --seconds needs a value"))?;
                seconds = value
                    .parse::<u64>()
                    .map_err(|_| format!("{what}: invalid --seconds {value:?}"))?;
                i += 2;
            }
            other if other.starts_with("--") => {
                return Err(format!("{what}: unknown option {other}"));
            }
            other => {
                if pkg.is_some() {
                    return Err(format!("{what}: unexpected argument {other}"));
                }
                pkg = Some(other.to_string());
                i += 1;
            }
        }
    }
    let pkg = pkg.ok_or_else(|| format!("{what} needs a package"))?;
    Ok((pkg, seconds))
}

pub fn simpleperf(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    let (pkg, seconds) = pkg_and_seconds(args, 10, "simpleperf")?;
    let system_bin = adb.sh_try("command -v simpleperf").unwrap_or_default();
    let bin = if !system_bin.trim().is_empty() {
        "simpleperf".to_string()
    } else if adb
        .sh("test -x /data/local/tmp/simpleperf && echo yes")
        .unwrap_or_default()
        .contains("yes")
    {
        "./simpleperf".to_string()
    } else {
        return Err("simpleperf not found (system image lacks it and /data/local/tmp/simpleperf is missing); push the NDK binary and chmod +x it".into());
    };
    let pid = adb
        .pid_of(&pkg)
        .ok_or_else(|| format!("{pkg} is not running; launch it first"))?;
    let run = || -> Result<String, String> {
        let o = adb.output(&[
            "shell",
            &format!("cd /data/local/tmp && {bin} record -p {pid} --duration {seconds} -o perf.data && {bin} report -i perf.data"),
        ])?;
        Ok(format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ))
    };
    let mut out = run()?;
    if out.contains("Permission denied") {
        log("simpleperf needs root; restarting adbd as root");
        let _ = adb.root();
        out = run()?;
    }
    ctx.emit(
        &out,
        &format!("{{\"package\":{},\"pid\":{},\"seconds\":{},\"report\":{}}}", jstr(&pkg), jstr(&pid), seconds, jstr(&out)),
    );
    Ok(())
}

pub fn strace(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    let (pkg, seconds) = pkg_and_seconds(args, 5, "strace")?;
    if !adb
        .sh("command -v strace >/dev/null && echo yes")
        .unwrap_or_default()
        .contains("yes")
    {
        return Err("strace is not installed on the guest; push a static strace binary first".into());
    }
    let pid = adb
        .pid_of(&pkg)
        .ok_or_else(|| format!("{pkg} is not running; launch it first"))?;
    let run = || -> Result<String, String> {
        let o = adb.output(&["shell", &format!("timeout {seconds} strace -f -tt -T -p {pid} 2>&1")])?;
        Ok(format!(
            "{}{}",
            String::from_utf8_lossy(&o.stdout),
            String::from_utf8_lossy(&o.stderr)
        ))
    };
    let mut out = run()?;
    if out.contains("ptrace") || out.contains("Permission denied") {
        log("strace needs root; restarting adbd as root");
        let _ = adb.root();
        out = run()?;
    }
    ctx.emit(
        &out,
        &format!("{{\"package\":{},\"pid\":{},\"seconds\":{},\"strace\":{}}}", jstr(&pkg), jstr(&pid), seconds, jstr(&out)),
    );
    Ok(())
}

// ---------------------------------------------------------------- tracing
pub fn trace(ctx: &Ctx, seconds: u64, categories: &[String]) -> Result<(), String> {
    let adb = ctx.adb()?;
    let cats = if categories.is_empty() {
        "gfx view wm am".to_string()
    } else {
        categories
            .iter()
            .map(|c| shq(c))
            .collect::<Vec<_>>()
            .join(" ")
    };
    adb.sh(&format!("atrace --async_start {cats}"))?;
    std::thread::sleep(Duration::from_secs(seconds.max(1)));
    let dump = adb.sh("atrace --async_dump")?;
    let _ = adb.sh("atrace --async_stop");
    ctx.emit(&dump, &format!("{{\"seconds\":{},\"categories\":{},\"trace\":{}}}", seconds, jstr(&cats), jstr(&dump)));
    Ok(())
}


// ---------------------------------------------------------------- scrcpy bootstrap
fn downloaded_scrcpy() -> Option<PathBuf> {
    let root = util::home().join(".statica/tools");
    let rd = fs::read_dir(root).ok()?;
    let mut found: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path().join("scrcpy"))
        .filter(|p| p.is_file())
        .collect();
    found.sort();
    found.pop()
}

fn scrcpy_bin() -> Option<PathBuf> {
    util::which("scrcpy").or_else(downloaded_scrcpy)
}

/// Download the official Linux x86_64 scrcpy tarball into ~/.statica/tools.
fn install_scrcpy() -> Result<PathBuf, String> {
    if !cfg!(target_os = "linux") || !cfg!(target_arch = "x86_64") {
        return Err("scrcpy --install supports Linux x86_64; install scrcpy with your package manager".into());
    }
    let root = util::home().join(".statica/tools");
    util::ensure_dir(&root)?;
    let api = Command::new("curl")
        .args([
            "-fsSL",
            "https://api.github.com/repos/Genymobile/scrcpy/releases/latest",
        ])
        .output()
        .map_err(|e| format!("curl: {e}"))?;
    if !api.status.success() {
        return Err(format!(
            "could not query the scrcpy release: {}",
            String::from_utf8_lossy(&api.stderr).trim()
        ));
    }
    let body = String::from_utf8_lossy(&api.stdout);
    let url = body
        .lines()
        .flat_map(|l| l.split('"'))
        .find(|p| {
            p.starts_with("https://")
                && p.ends_with(".tar.gz")
                && p.contains("linux")
                && p.contains("x86_64")
        })
        .ok_or("no Linux x86_64 .tar.gz asset in the latest scrcpy release")?;
    let tar = root.join("scrcpy-download.tar.gz");
    let status = Command::new("curl")
        .args(["-fL", "--retry", "2", "-o"])
        .arg(&tar)
        .arg(url)
        .status()
        .map_err(|e| format!("curl: {e}"))?;
    if !status.success() {
        let _ = fs::remove_file(&tar);
        return Err(format!("download failed: {url}"));
    }
    let status = Command::new("tar")
        .arg("-xzf")
        .arg(&tar)
        .arg("-C")
        .arg(&root)
        .status()
        .map_err(|e| format!("tar: {e}"))?;
    let _ = fs::remove_file(&tar);
    if !status.success() {
        return Err("could not extract the scrcpy tarball".into());
    }
    downloaded_scrcpy().ok_or_else(|| "scrcpy extracted but no binary was found".to_string())
}

// ---------------------------------------------------------------- redroid (arm64)
fn docker_ready() -> Result<(), String> {
    if util::which("docker").is_none() {
        return Err("docker is not installed; install Docker to run an arm64 Redroid container".into());
    }
    let out = Command::new("docker")
        .arg("info")
        .output()
        .map_err(|e| format!("docker info: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if err.contains("permission denied") {
            return Err(format!(
                "docker socket permission denied: {err}; add your user to the docker group or run the daemon with a reachable socket"
            ));
        }
        return Err(format!(
            "docker daemon is not reachable: {err}; start it (e.g. `sudo dockerd &`)"
        ));
    }
    Ok(())
}

fn yes_no(v: bool) -> &'static str {
    if v {
        "yes"
    } else {
        "no"
    }
}

fn binder_available() -> bool {
    Path::new("/dev/binderfs").exists() || Path::new("/dev/binder").exists()
}

fn binfmt_aarch64() -> bool {
    fs::read_dir("/proc/sys/fs/binfmt_misc")
        .map(|d| {
            d.flatten().any(|e| {
                fs::read_to_string(e.path())
                    .map(|s| s.contains("qemu-aarch64"))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// Does a locally present Redroid image carry an ARM bridge? Images are not
/// pulled implicitly: a check must not start a multi-GB download.
fn redroid_image_bridge(image: &str) -> String {
    let present = Command::new("docker")
        .args(["image", "inspect", image])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);
    if !present {
        return "not inspected (image not local; docker pull first)".to_string();
    }
    if image.contains("arm64") && adb::host_is_x86() && !binfmt_aarch64() {
        return "not inspected (arm64 image needs binfmt/qemu-aarch64)".to_string();
    }
    let probe = "for f in /system/build.prop /system/system_ext/etc/build.prop /system/product/etc/build.prop /system/vendor/build.prop; do [ -f \"$f\" ] && grep -Eq 'libndk_translation\\.so|libhoudini\\.so|ro\\.product\\.cpu\\.abilist=.*arm64-v8a' \"$f\" && exit 0; done; exit 1";
    match Command::new("docker")
        .args(["run", "--rm", "--entrypoint", "sh", image, "-c", probe])
        .output()
    {
        Ok(o) if o.status.success() => "libndk/libhoudini".to_string(),
        Ok(_) => "none".to_string(),
        Err(e) => format!("not inspected ({e})"),
    }
}

/// Run an arm64 Redroid container and attach it over adb. This is the arm64
/// path on an x86_64 host (the SDK emulator cannot execute arm guests).
fn redroid_run_args(
    name: &str,
    bind: &str,
    port: u16,
    image: &str,
    data_dir: &Path,
    gpu: &str,
    width: &str,
    height: &str,
    dpi: &str,
    fps: &str,
) -> Vec<String> {
    let mut run: Vec<String> = vec![
        "run".into(),
        "-d".into(),
        "--privileged".into(),
        "--name".into(),
        name.to_string(),
        "-p".into(),
        // Publish ADB on loopback by default: a privileged container exposing
        // an unauthenticated ADB port on 0.0.0.0 is root-equivalent for the
        // whole LAN. Remote access is an explicit `--bind` opt-in.
        format!("{bind}:{port}:5555"),
        "-v".into(),
        format!("{}:/data", data_dir.display()),
    ];
    if gpu == "host" {
        run.push("--device".into());
        run.push("/dev/dri".into());
    }
    run.push(image.to_string());
    for prop in [
        format!("androidboot.redroid_gpu_mode={gpu}"),
        format!("androidboot.redroid_width={width}"),
        format!("androidboot.redroid_height={height}"),
        format!("androidboot.redroid_dpi={dpi}"),
        format!("androidboot.redroid_fps={fps}"),
    ] {
        run.push(prop);
    }
    run
}

pub fn redroid(ctx: &Ctx, args: &[String]) -> Result<(), String> {
    fn env_or(key: &str, default: &str) -> String {
        std::env::var(key).unwrap_or_else(|_| default.to_string())
    }
    fn next(rest: &[String], i: &mut usize, flag: &str) -> Result<String, String> {
        *i += 1;
        rest.get(*i)
            .cloned()
            .ok_or_else(|| format!("{flag} needs a value"))
    }

    let sub = args.first().map(|s| s.as_str()).unwrap_or("status");
    let rest = args.get(1..).unwrap_or(&[]);
    let mut name = "statica-redroid".to_string();
    let mut image: Option<String> = None;
    let mut port: Option<String> = None;
    let mut bind = env_or("STATICA_REDROID_BIND", "127.0.0.1");
    let mut gpu = env_or(
        "STATICA_REDROID_GPU",
        if Path::new("/dev/dri/renderD128").exists() {
            "host"
        } else {
            "guest"
        },
    );
    let mut width = env_or("STATICA_REDROID_WIDTH", "1280");
    let mut height = env_or("STATICA_REDROID_HEIGHT", "720");
    let mut dpi = env_or("STATICA_REDROID_DPI", "240");
    let mut fps = env_or("STATICA_REDROID_FPS", "60");
    let mut with_bridge = false;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--name" => name = next(rest, &mut i, "--name")?,
            "--image" => image = Some(next(rest, &mut i, "--image")?),

            "--gpu" => gpu = next(rest, &mut i, "--gpu")?,
            "--width" => width = next(rest, &mut i, "--width")?,
            "--height" => height = next(rest, &mut i, "--height")?,
            "--dpi" => dpi = next(rest, &mut i, "--dpi")?,
            "--fps" => fps = next(rest, &mut i, "--fps")?,
            "--bind" => bind = next(rest, &mut i, "--bind")?,
            "--with-bridge" => with_bridge = true,
            arg if arg.starts_with("--") => {
                return Err(format!("redroid: unknown option {arg:?}"));
            }
            arg => {
                if image.is_none() {
                    image = Some(arg.to_string());
                } else if port.is_none() {
                    port = Some(arg.to_string());
                } else {
                    return Err(format!("redroid: unexpected argument {arg:?}"));
                }
            }
        }
        i += 1;
    }
    if name.is_empty()
        || !name
            .chars()
            .next()
            .map(|c| c.is_ascii_alphanumeric())
            .unwrap_or(false)
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(format!("redroid: invalid --name {name:?}"));
    }
    if !matches!(gpu.as_str(), "host" | "guest") {
        return Err("redroid: --gpu must be host or guest".into());
    }
    if bind.is_empty() || bind.contains(':') || bind.chars().any(|c| c.is_whitespace()) {
        return Err(format!(
            "redroid: invalid --bind {bind:?} (use an IP such as 127.0.0.1 or 0.0.0.0)"
        ));
    }
    for (flag, value) in [
        ("--width", &width),
        ("--height", &height),
        ("--dpi", &dpi),
        ("--fps", &fps),
    ] {
        if value.parse::<u32>().map(|n| n == 0).unwrap_or(true) {
            return Err(format!("redroid: {flag} must be a positive integer"));
        }
    }
    let default_image = if adb::host_is_x86() {
        "redroid/redroid:14.0.0-latest"
    } else {
        "redroid/redroid:14.0.0_arm64"
    };
    let image = image.unwrap_or_else(|| default_image.to_string());
    let port = port.unwrap_or_else(|| env_or("STATICA_REDROID_PORT", "5555"));
    let port_num: u16 = port
        .parse()
        .map_err(|_| format!("redroid: invalid port {port:?}"))?;
    if port_num == 0 {
        return Err("redroid: port must be 1-65535".into());
    }
    let data_dir = util::home()
        .join(".statica/redroid")
        .join(&name)
        .join("data");

    if with_bridge && sub != "check" {
        return Err("redroid --with-bridge is a check-only assertion: the bridge has to ship inside the image; verify it with `redroid check --with-bridge`".into());
    }
    match sub {
        "check" => {
            let docker_bin = util::which("docker").is_some();
            let docker = docker_ready();
            let binder = binder_available();
            let binfmt = binfmt_aarch64();
            let host = adb::host_arch();
            let bridge = redroid_image_bridge(&image);
            let mut hints: Vec<String> = Vec::new();
            if !docker_bin {
                hints.push("install Docker (https://docs.docker.com/engine/install/) or `sudo apt-get install -y docker.io`".into());
            } else if docker.is_err() {
                hints.push("start the daemon: `sudo systemctl start docker` (or `sudo dockerd >/tmp/dockerd.log 2>&1 &`)".into());
            }
            if !binder {
                hints.push("enable binderfs (kernel CONFIG_ANDROID_BINDERFS), then `sudo mkdir -p /dev/binderfs && sudo mount -t binder binder /dev/binderfs`".into());
            }
            if !binfmt {
                hints.push("arm64 images on x86_64 need `sudo apt-get install -y qemu-user-static binfmt-support && sudo update-binfmts --enable qemu-aarch64`".into());
            }
            let bridge_note = if adb::host_is_x86() {
                "x86_64 images need libndk/libhoudini for arm64 APKs; statica never pulls images, so pull and verify yours first (`redroid check --with-bridge`)"
            } else {
                "arm64 host: use a native arm64 image, no bridge needed"
            };
            let mut human = format!(
                "host: {host}\ndocker: {}\ndocker daemon: {}\nbinderfs: {}\nbinfmt qemu-aarch64: {}\nname: {name}\nimage: {image}\nimage arm64 bridge: {bridge}\ngpu: {gpu}\npersistent data: {}",
                yes_no(docker_bin),
                if docker.is_ok() { "ok" } else { "unavailable" },
                yes_no(binder),
                yes_no(binfmt),
                data_dir.display(),
            );
            human.push_str(&format!("\nbridge note: {bridge_note}"));
            for h in &hints {
                human.push_str(&format!("\nhint: {h}"));
            }
            ctx.emit(
                &human,
                &format!(
                    "{{\"host\":{},\"docker\":{},\"dockerDaemon\":{},\"binderfs\":{},\"binfmt_aarch64\":{},\"image\":{},\"imageBridge\":{},\"bridgeNote\":{},\"hints\":[{}],\"withBridge\":{},\"name\":{},\"gpu\":{},\"data\":{}}}",
                    jstr(host),
                    docker_bin,
                    docker.is_ok(),
                    binder,
                    binfmt,
                    jstr(&image),
                    jstr(&bridge),
                    jstr(bridge_note),
                    hints.iter().map(|h| jstr(h)).collect::<Vec<_>>().join(","),
                    with_bridge,
                    jstr(&name),
                    jstr(&gpu),
                    jstr(&data_dir.display().to_string())
                ),
            );
            if with_bridge && adb::host_is_x86() {
                if bridge == "libndk/libhoudini" {
                    log("with-bridge: image ships libndk/libhoudini; arm64 APKs should install");
                } else if bridge.starts_with("not inspected") {
                    return Err(format!(
                        "cannot verify the bridge without the local image ({bridge}); `docker pull {image}` first, then rerun `redroid check --with-bridge` (statica does not pull images itself)"
                    ));
                } else {
                    return Err(format!(
                        "image {image} has no libndk/libhoudini; --with-bridge cannot run arm64 APKs. Use an arm64 image on a host with binfmt, or a physical arm64 phone."
                    ));
                }
            }
            docker?;
            if !binder {
                return Err("Redroid needs binderfs (`/dev/binderfs` or the binder kernel module); this host does not expose it".into());
            }
            if adb::host_is_x86() && !binfmt {
                log("x86_64 host: the default Redroid image is native x86_64; arm64 APKs need an image with libndk/libhoudini or a physical arm64 phone");
            }
            Ok(())
        }
        "up" => {
            docker_ready()?;
            if image.contains("arm64") && adb::host_is_x86() && !binfmt_aarch64() {
                return Err(
                    "arm64 Redroid on an x86_64 host needs binfmt/qemu-aarch64 (install qemu-user-static and register binfmt); use the default x86_64 image otherwise".into(),
                );
            }
            if !binder_available() {
                return Err(
                    "Redroid needs binderfs; enable the binder kernel module and mount binderfs, or attach a physical arm64 phone with `statica connect`".into(),
                );
            }
            if gpu == "host" && !Path::new("/dev/dri").exists() {
                log("warning: --gpu host requested but /dev/dri is missing; falling back to guest rendering");
                gpu = "guest".to_string();
            }
            util::ensure_dir(&data_dir)?;
            let _ = Command::new("docker").args(["rm", "-f", &name]).output();
            let run = redroid_run_args(
                &name, &bind, port_num, &image, &data_dir, &gpu, &width, &height, &dpi, &fps,
            );
            let out = Command::new("docker")
                .args(&run)
                .output()
                .map_err(|e| format!("docker run: {e}"))?;
            if !out.status.success() {
                return Err(format!(
                    "docker run failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
            std::thread::sleep(Duration::from_secs(3));
            let inspect = Command::new("docker")
                .args(["inspect", "-f", "{{.State.Running}}", &name])
                .output()
                .map_err(|e| format!("docker inspect: {e}"))?;
            if !String::from_utf8_lossy(&inspect.stdout).trim().eq("true") {
                let logs = Command::new("docker")
                    .args(["logs", "--tail", "30", &name])
                    .output()
                    .map(|o| {
                        format!(
                            "{}{}",
                            String::from_utf8_lossy(&o.stdout),
                            String::from_utf8_lossy(&o.stderr)
                        )
                    })
                    .unwrap_or_default();
                return Err(format!(
                    "container exited immediately (arm64 needs binfmt/qemu and binderfs):\n{logs}"
                ));
            }
            let target = format!("127.0.0.1:{port_num}");
            let mut serial = None;
            for _ in 0..45 {
                if let Ok(s) = adb::connect(&target) {
                    if let Ok(a) = Adb::new(&s) {
                        if a.alive() {
                            serial = Some(s);
                            break;
                        }
                    }
                }
                std::thread::sleep(Duration::from_secs(2));
            }
            let serial = serial.ok_or_else(|| {
                format!("container is running but adb never came up; check `docker logs {name}`")
            })?;
            ctx.emit(
                &serial,
                &format!(
                    "{{\"serial\":{},\"redroid\":true,\"name\":{},\"image\":{},\"port\":{},\"gpu\":{},\"data\":{}}}",
                    jstr(&serial),
                    jstr(&name),
                    jstr(&image),
                    jstr(&port),
                    jstr(&gpu),
                    jstr(&data_dir.display().to_string())
                ),
            );
            Ok(())
        }
        "down" => {
            docker_ready()?;
            let out = Command::new("docker")
                .args(["rm", "-f", &name])
                .output()
                .map_err(|e| format!("docker rm: {e}"))?;
            let err = String::from_utf8_lossy(&out.stderr);
            if !out.status.success() && !err.contains("No such container") {
                return Err(format!("docker rm failed: {}", err.trim()));
            }
            ctx.emit(
                &format!("redroid {name} down (data kept at {})", data_dir.display()),
                &format!("{{\"redroid\":\"down\",\"name\":{},\"data\":{}}}", jstr(&name), jstr(&data_dir.display().to_string())),
            );
            Ok(())
        }
        "status" => {
            docker_ready()?;
            let out = Command::new("docker")
                .args(["ps", "-a", "--filter", &format!("name={name}")])
                .output()
                .map_err(|e| format!("docker ps: {e}"))?;
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            ctx.emit(&text, &format!("{{\"redroid\":{},\"name\":{}}}", jstr(&text), jstr(&name)));
            Ok(())
        }
        other => Err(format!("redroid: unknown {other:?} (up|down|status|check)")),
    }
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
    fn abort_message_starts_a_native_crash_block() {
        let log = "Abort message: 'Cannot process signal 11'\n#04 libndk_translation.so (berberis::HandleHostSignal)\n";
        let blocks = crash_blocks(log, "");
        assert_eq!(blocks.len(), 1);
        assert_eq!(classify_crash(&blocks[0]).unwrap().class, "native_bridge_fault");
    }

    #[test]
    fn native_tombstone_keeps_full_backtrace() {
        let mut log = String::from("Fatal signal 11 (SIGSEGV), code 1 (SEGV_MAPERR)\n");
        for i in 0..400 {
            log.push_str(&format!("    #{i:02} pc 0000000000000000  libBerryAPI.so (frame{i})\n"));
        }
        let blocks = crash_blocks(&log, "");
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].contains("frame399"), "long native stack was truncated");
    }

    #[test]
    fn crash_blocks_ignore_clean_logs() {
        assert!(crash_blocks("I/ActivityManager: all good\nW/Foo: slow", "pkg").is_empty());
    }

    #[test]
    fn classifies_native_bridge_signal_faults() {
        let block = "Abort message: 'Cannot process signal 11'\n#04 /system/lib64/libndk_translation.so (berberis::HandleHostSignal+0x10)";
        let hint = classify_crash(block).unwrap();
        assert_eq!(hint.class, "native_bridge_fault");
        assert!(hint.summary.contains("libndk_translation"));
    }

    #[test]
    fn classifies_swappy_gl_init_crashes() {
        let block = "#02 libminecraftpe.so (swappy::SwappyDisplayManager::SwappyDisplayManager(...))\n#04 libminecraftpe.so (swappy::SwappyGL::SwappyGL(...))";
        let hint = classify_crash(block).unwrap();
        assert_eq!(hint.class, "swappy_gl_init");
        assert!(hint.summary.contains("refresh-rate"));
    }

    #[test]
    fn classifies_tcg_bluetooth_aborts_as_known_noise() {
        let block = "Abort message: 'SIGABRT'\n#00 libbluetooth.so (bt_stack_manage+0x40)\nProcess: com.android.bluetooth";
        let hint = classify_crash(block).unwrap();
        assert_eq!(hint.class, "known_tcg_quirk");

        let droid = "Fatal signal 6 (SIGABRT)\npid: 1234, tid: 1234, name: droid.bluetooth";
        assert_eq!(classify_crash(droid).unwrap().class, "known_tcg_quirk");
    }

    #[test]
    fn swappy_signals_find_swappy_and_bedrock_libraries() {
        let entries = vec![
            "lib/arm64-v8a/libminecraftpe.so".to_string(),
            "lib/arm64-v8a/libswappy.so".to_string(),
            "classes.dex".to_string(),
        ];
        let signals = swappy_signals(&entries);
        assert_eq!(
            signals,
            vec![
                "lib/arm64-v8a/libminecraftpe.so",
                "lib/arm64-v8a/libswappy.so"
            ]
        );
        assert!(swappy_signals(&["lib/x86_64/libfoo.so".to_string()]).is_empty());
    }

    #[test]
    fn unknown_crashes_have_no_hint_and_hints_dedupe() {
        assert!(classify_crash("FATAL EXCEPTION: main\njava.lang.RuntimeException: boom").is_none());
        let blocks = vec![
            "libndk_translation.so berberis::HandleHostSignal".to_string(),
            "Cannot process signal 11 in libndk_translation.so".to_string(),
        ];
        assert_eq!(crash_hints(&blocks).len(), 1);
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
    fn bedrock_and_pojav_log_presets_exist() {
        assert!(engine_tags("bedrock").unwrap().contains(&"ContentLog"));
        assert!(engine_tags("minecraft").unwrap().contains(&"MinecraftPE"));
        assert!(engine_tags("berry").unwrap().contains(&"BerryAPI"));
        assert!(engine_tags("pojav").unwrap().contains(&"PojavLauncher"));
    }

    #[test]
    fn low_resolution_preserves_aspect_ratio() {
        assert_eq!(low_resolution(1080, 2400, 420), (720, 1600, 280));
        // A tablet must not be squashed into a phone-shaped 720x1600.
        assert_eq!(low_resolution(2560, 1600, 320), (1152, 720, 144));
    }

    #[test]
    fn input_text_only_rewrites_spaces() {
        assert_eq!(input_text_arg("hello world"), "hello%sworld");
        assert_eq!(input_text_arg("a'b\"c&d;e$f"), "a'b\"c&d;e$f");
    }

    #[test]
    fn threadtime_level_is_field_five() {
        assert_eq!(line_level("12-04 21:25:04.005  4318  4318 E AndroidRuntime: boom"), Some('E'));
        assert_eq!(line_level("12-04 21:25:04.005  4318  4318 I ActivityManager: ok"), Some('I'));
        assert_eq!(line_level("not a logcat line"), None);
    }

    #[test]
    fn log_level_and_tag_filters() {
        let line = "12-04 21:25:04.005  4318  4318 I MinecraftPE: world loaded";
        assert!(log_keep(line, 'I', &[], None, None));
        assert!(!log_keep(line, 'W', &[], None, None));
        assert!(log_keep(line, 'I', &["Minecraft".into()], None, None));
        assert!(!log_keep(line, 'I', &["Unity".into()], None, None));
    }

    #[test]
    fn intent_builds_quoted_am_start() {
        let cmd = intent_command(&[
            "--action".into(), "android.intent.action.VIEW".into(),
            "-d".into(), "https://example.test/a?b=1&c=2".into(),
            "--es".into(), "extra key".into(), "value with space".into(),
            "--wait".into(),
        ])
        .unwrap();
        assert_eq!(
            cmd,
            "am start -a 'android.intent.action.VIEW' -d 'https://example.test/a?b=1&c=2' --es 'extra key' 'value with space' -W"
        );
    }

    #[test]
    fn intent_requires_a_target() {
        assert!(intent_command(&["--user".into(), "0".into()]).is_err());
    }

    #[test]
    fn broadcast_accepts_pkg_before_action_and_quotes_values() {
        let cmd = broadcast_command(&[
            "--pkg".into(), "com.example".into(),
            "com.example.REFRESH".into(),
            "--extra".into(), "state".into(), "true".into(),
            "--extra".into(), "label".into(), "hello world".into(),
        ])
        .unwrap();
        assert_eq!(
            cmd,
            "am broadcast -a 'com.example.REFRESH' -p 'com.example' --ez 'state' 'true' --es 'label' 'hello world'"
        );
    }

    #[test]
    fn broadcast_accepts_explicit_action_flag() {
        let cmd = broadcast_command(&["-a".into(), "com.example.PING".into()]).unwrap();
        assert_eq!(cmd, "am broadcast -a 'com.example.PING'");
        let cmd = broadcast_command(&["--action".into(), "com.example.PONG".into()]).unwrap();
        assert_eq!(cmd, "am broadcast -a 'com.example.PONG'");
    }

    #[test]
    fn parses_multitouch_devices() {
        let text = "add device 1: /dev/input/event1\n  name: \"gpio-keys\"\n  events:\n    KEY (0001): KEY_VOLUMEUP\nadd device 2: /dev/input/event2\n  name: \"sec_touchscreen\"\n  events:\n    ABS (0003): ABS_MT_SLOT           : value 0, min 0, max 9, fuzz 0, flat 0, resolution 0\n                ABS_MT_POSITION_X     : value 0, min 0, max 1079, fuzz 0, flat 0, resolution 0\n                ABS_MT_POSITION_Y     : value 0, min 0, max 2399, fuzz 0, flat 0, resolution 0\n    KEY (0001): BTN_TOUCH\n";
        let devs = parse_touch_devices(text);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].path, "/dev/input/event2");
        assert_eq!(devs[0].name, "sec_touchscreen");
        assert_eq!((devs[0].max_x, devs[0].max_y), (1079, 2399));
        assert!(devs[0].has_slot);
        assert!(devs[0].has_btn_touch);
    }

    #[test]
    fn pinch_script_has_down_moves_and_release() {
        let dev = TouchDevice {
            path: "/dev/input/event2".into(),
            name: "touch".into(),
            max_x: 1079,
            max_y: 2399,
            has_slot: true,
            has_btn_touch: true,
        };
        let script = pinch_script(&dev, 500, 1000, 200, 50, 2, 100);
        assert!(script.contains("sendevent /dev/input/event2 3 57 1;"));
        assert!(script.contains("sendevent /dev/input/event2 3 57 -1;"));
        assert!(script.contains("sendevent /dev/input/event2 1 330 1;"));
        assert!(script.contains("sendevent /dev/input/event2 1 330 0;"));
        assert!(script.contains("usleep 50000;"));
        assert!(script.matches("sendevent").count() > 20);
    }

    #[test]
    fn redroid_run_args_keep_data_and_display_props() {
        let args = redroid_run_args(
            "demo",
            "127.0.0.1",
            5556,
            "redroid/redroid:14.0.0-latest",
            Path::new("/tmp/redroid-demo"),
            "guest",
            "800",
            "600",
            "200",
            "30",
        );
        assert!(args.windows(2).any(|w| w[0] == "-v" && w[1] == "/tmp/redroid-demo:/data"));
        // ADB is published on loopback unless --bind asks otherwise.
        assert!(args.windows(2).any(|w| w[0] == "-p" && w[1] == "127.0.0.1:5556:5555"));
        assert!(!args.iter().any(|a| a == "5556:5555"));
        assert!(args.iter().any(|a| a == "androidboot.redroid_width=800"));
        assert!(args.iter().any(|a| a == "androidboot.redroid_fps=30"));
        assert!(!args.iter().any(|a| a == "--device"));
    }

    #[test]
    fn b64_matches_standard_vectors() {
        assert_eq!(b64(b""), "");
        assert_eq!(b64(b"f"), "Zg==");
        assert_eq!(b64(b"fo"), "Zm8=");
        assert_eq!(b64(b"foo"), "Zm9v");
        assert_eq!(b64(b"foobar"), "Zm9vYmFy");
        assert_eq!(b64("héllo\n".as_bytes()), "aMOpbGxvCg==");
    }

    #[test]
    fn elf_machine_and_abi_names() {
        assert_eq!(abi_for_machine(0xb7), Some("arm64-v8a"));
        assert_eq!(abi_for_machine(0x3e), Some("x86_64"));
        assert_eq!(abi_for_machine(0x28), Some("armeabi-v7a"));
        assert_eq!(abi_for_machine(0x03), Some("x86"));
        assert_eq!(abi_for_machine(0x99), None);
        let path = std::env::temp_dir().join(format!("statica-elf-{}", std::process::id()));
        let mut bytes = vec![0u8; 64];
        bytes[..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2;
        bytes[5] = 1;
        bytes[18] = 0xb7;
        fs::write(&path, &bytes).unwrap();
        assert_eq!(elf_machine(&path), Some(0xb7));
        bytes[18] = 0x3e;
        fs::write(&path, &bytes).unwrap();
        assert_eq!(elf_machine(&path), Some(0x3e));
        fs::remove_file(&path).ok();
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

    #[test]
    fn session_frames_roundtrip_and_split_streams() {
        use std::io::Cursor;
        let mut frame = Vec::new();
        write_u32(&mut frame, SESSION_MAGIC_STREAMS).unwrap();
        write_u32(&mut frame, 3).unwrap();
        write_u32(&mut frame, 7).unwrap();
        frame.extend_from_slice(b"pwd");
        let req = read_request(&mut Cursor::new(frame)).unwrap().unwrap();
        assert!(req.separated);
        assert_eq!(req.timeout, 7);
        assert_eq!(req.cmd, b"pwd");

        let run = SessionRun {
            code: 0,
            out: b"out".to_vec(),
            err: b"err".to_vec(),
            merged: b"out\nerr".to_vec(),
            timed_out: false,
        };
        let mut reply = Vec::new();
        write_reply(&mut reply, &run, true).unwrap();
        let mut cur = Cursor::new(reply);
        assert_eq!(read_u32(&mut cur).unwrap(), 0);
        assert_eq!(read_blob(&mut cur).unwrap(), b"out");
        assert_eq!(read_blob(&mut cur).unwrap(), b"err");
        assert_eq!(cur.position() as usize, cur.get_ref().len());

        // Legacy shape: length first, default 300 s timeout, merged reply.
        let mut legacy = Vec::new();
        write_u32(&mut legacy, 2).unwrap();
        legacy.extend_from_slice(b"ls");
        let req = read_request(&mut Cursor::new(legacy)).unwrap().unwrap();
        assert!(!req.separated);
        assert_eq!(req.timeout, 300);
        assert_eq!(req.cmd, b"ls");

        assert!(read_request(&mut Cursor::new(0u32.to_le_bytes().to_vec()))
            .unwrap()
            .is_none());
    }

    #[test]
    fn session_cleanup_drops_marker_and_echo() {
        let body = b"echo hi\nhi\n__STATICA_DONE_1__:0\n";
        assert_eq!(clean_session_stream(body, "echo hi", true), b"hi");
        // stderr keeps its text and never drops a line for matching the command.
        assert_eq!(clean_session_stream(b"echo hi\nharmless\n", "echo hi", false), b"echo hi\nharmless");
    }

    #[test]
    fn translation_risk_only_for_arm64_only_apks() {
        assert!(arm64_only(&["arm64-v8a".to_string()]));
        assert!(!arm64_only(&["arm64-v8a".to_string(), "x86_64".to_string()]));
        assert!(!arm64_only(&[]));
    }

    #[test]
    fn session_daemon_recovers_after_a_timeout() {
        use std::os::unix::net::UnixStream;
        let dir = std::env::temp_dir().join(format!("statica-sess-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("s.sock");
        let fake = dir.join("adb");
        fs::write(&fake, "#!/bin/sh\nexec /bin/sh\n").unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let connect = |path: &Path| loop {
            if let Ok(st) = UnixStream::connect(path) {
                break st;
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        let (s, f) = (sock.clone(), fake.clone());
        let daemon = std::thread::spawn(move || session_daemon_at(&s, &f, "test"));
        let mut stream = connect(&sock);
        let (code, out, err) = session_exchange(&mut stream, "echo hi", 10, true).unwrap();
        assert_eq!(code, 0, "stderr: {err}");
        assert!(out.contains("hi"), "{out:?}");
        let (code, out, err) = session_exchange(&mut stream, "echo second", 10, true).unwrap();
        assert_eq!(code, 0, "stderr: {err}");
        assert!(out.contains("second"), "{out:?}");

        let (code, _out, err) = session_exchange(&mut stream, "sleep 5", 1, true).unwrap();
        assert_eq!(code, SESSION_TIMEOUT_CODE);
        assert!(err.contains("timed out"), "{err:?}");
        drop(stream);
        let _ = daemon.join().unwrap();
        assert!(!sock.exists(), "timed-out daemon must remove its socket");

        // Production's session_connect starts a fresh daemon on the next call.
        let (s, f) = (sock.clone(), fake.clone());
        let daemon = std::thread::spawn(move || session_daemon_at(&s, &f, "test"));
        let mut stream = connect(&sock);
        let (code, out, err) = session_exchange(&mut stream, "echo recovered", 10, true).unwrap();
        assert_eq!(code, 0, "stderr: {err}");
        assert!(out.contains("recovered"), "{out:?}");
        drop(stream);
        // A daemon with no pending timeout keeps serving: stop it explicitly.
        let mut stop = connect(&sock);
        write_u32(&mut stop, 0).unwrap();
        drop(stop);
        let _ = daemon.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_parser_reads_actions_and_comments() {
        let text = "\
# open the menu
tap 12 34
swipe 1 2 3 4 250
key KEYCODE_HOME
sleep 1500
shot out/frame one.png
";
        let actions = parse_batch(text).unwrap();
        assert_eq!(
            actions,
            vec![
                BatchAction::Tap(12, 34),
                BatchAction::Swipe(1, 2, 3, 4, Some(250)),
                BatchAction::Key("KEYCODE_HOME".into()),
                BatchAction::Sleep(1500),
                BatchAction::Shot(PathBuf::from("out/frame one.png")),
            ]
        );
        assert!(parse_batch("\n# only comments\n").unwrap().is_empty());
    }

    #[test]
    fn batch_parser_reports_the_offending_line() {
        let err = parse_batch("tap 1 2\nbogus thing\n").unwrap_err();
        assert!(err.starts_with("line 2:"), "{err}");
        assert!(parse_batch("tap 1\n").unwrap_err().contains("line 1:"));
        assert!(parse_batch("key KEY CODE\n").unwrap_err().contains("line 1:"));
        assert!(parse_batch("shot\n").unwrap_err().contains("line 1:"));
    }

    #[test]
    fn batch_script_is_one_shell_body_and_keeps_going_when_asked() {
        let actions = vec![
            BatchAction::Tap(1, 2),
            BatchAction::Key("HOME".into()),
            BatchAction::Sleep(250),
        ];
        let stop = batch_script(&actions, false);
        assert!(stop.starts_with("( set -e\n"), "{stop}");
        assert!(stop.contains("input tap 1 2\n"));
        assert!(stop.contains("input keyevent HOME\n"));
        assert!(stop.contains("sleep 0.250\n"));
        let cont = batch_script(&actions, true);
        assert!(cont.contains("input tap 1 2 || rc=$?\n"), "{cont}");
        assert!(cont.ends_with("test $rc -eq 0"), "{cont}");
    }

    #[derive(Default)]
    struct FakeBatch {
        fail_shell_call: usize,
        shells: Vec<String>,
        shots: Vec<PathBuf>,
    }

    impl BatchRunner for FakeBatch {
        fn shell(&mut self, script: &str) -> Result<String, String> {
            self.shells.push(script.to_string());
            if self.shells.len() == self.fail_shell_call {
                Err(format!("segment {} failed", self.shells.len()))
            } else {
                Ok(String::new())
            }
        }
        fn shot(&mut self, path: &Path) -> Result<u64, String> {
            self.shots.push(path.to_path_buf());
            Ok(128)
        }
    }

    fn batch_fixture() -> Vec<BatchAction> {
        vec![
            BatchAction::Tap(1, 2),
            BatchAction::Key("HOME".into()),
            BatchAction::Shot(PathBuf::from("a.png")),
            BatchAction::Swipe(1, 2, 3, 4, None),
            BatchAction::Shot(PathBuf::from("b.png")),
        ]
    }

    #[test]
    fn batch_stops_after_the_failing_segment() {
        let mut fake = FakeBatch {
            fail_shell_call: 2,
            ..Default::default()
        };
        let report = run_batch_plan(&batch_fixture(), false, &mut fake);
        assert_eq!(fake.shells.len(), 2, "no later shell segment should run");
        assert_eq!(fake.shots, vec![PathBuf::from("a.png")]);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.steps, 3, "tap/key, shot a, failing swipe");
    }

    #[test]
    fn batch_continue_runs_every_step_and_reports_failures() {
        let mut fake = FakeBatch {
            fail_shell_call: 2,
            ..Default::default()
        };
        let report = run_batch_plan(&batch_fixture(), true, &mut fake);
        assert_eq!(fake.shells.len(), 2);
        assert_eq!(
            fake.shots,
            vec![PathBuf::from("a.png"), PathBuf::from("b.png")]
        );
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.steps, 4);
    }
}
