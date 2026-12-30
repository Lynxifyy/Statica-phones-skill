mod gpu;
mod adb_proto;
mod adb;
mod avd;
mod cmd;
mod ui;
mod util;
mod zip;

use std::path::PathBuf;
use std::process::exit;

use cmd::Ctx;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn take_value(args: &mut Vec<String>, name: &str) -> Option<String> {
    if let Some(i) = args.iter().position(|a| a == name) {
        if i + 1 < args.len() {
            let v = args.remove(i + 1);
            args.remove(i);
            return Some(v);
        }
    }
    let prefix = format!("{name}=");
    if let Some(i) = args.iter().position(|a| a.starts_with(&prefix)) {
        let a = args.remove(i);
        return Some(a[prefix.len()..].to_string());
    }
    None
}

fn take_flag(args: &mut Vec<String>, name: &str) -> bool {
    if let Some(i) = args.iter().position(|a| a == name) {
        args.remove(i);
        true
    } else {
        false
    }
}

fn take_values(args: &mut Vec<String>, name: &str) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(v) = take_value(args, name) {
        out.push(v);
    }
    out
}

fn positional(args: &[String]) -> Vec<String> {
    args.iter()
        .filter(|a| !a.starts_with("--") && *a != "-h" && *a != "-V")
        .cloned()
        .collect()
}

fn usage() -> &'static str {
    "statica — disposable virtual phone for AI agents

USAGE
  statica [--json] [--serial S | --port N] <command> [args]

DEVICE
  snapshot list|save|load|delete [NAME]   quick-boot snapshots (ext4 AVD home)
  up [--api N] [--image default|aosp_atd|google_atd|google_apis|google_apis_playstore]
     [--abi x86_64|arm64-v8a] (default: host arch + image: arm64/arm64-v8a/google_apis, x86_64/default)
     [--device PROFILE] [--gpu auto|swiftshader_indirect|angle_indirect|host|guest|off|custom-icd:JSON] [--audio]
     [--camera-back none|emulated|webcam0] [--camera-front ...] [--storage MB]
     [--fps N] [--writable-system] [--bluetooth] [--port P] [--memory MB] [--cores N] [--timeout S]
     [--snapshot|--fast] [--wipe]
  setup [--fast]                one-shot bring-up
  connect HOST[:PORT]           attach to a physical phone or Redroid/Waydroid
  redroid up|down|status|check [IMAGE] [PORT]
           [--name NAME] [--gpu host|guest] [--width N] [--height N] [--dpi N] [--fps N]
           [--with-bridge]             check: assert the local image ships libndk/libhoudini
                                       persistent Redroid container (x86_64 or arm64)
  disconnect [SERIAL]           detach an adb-connect target
  down [--all] [--save]                  stop the device(s)
  pool up N|down|status [--base-port P] [--allow-slow]
                                      orchestrate multiple emulators (KVM recommended)
  wait [--timeout S]            block until boot completes
  status                        devices with android/api/abi/boot state
  doctor                        host, SDK, arch/ABI and AVD readiness
  avds                          list created AVDs

APPS
  install [--replace-system] [--aot] [--pkg P] <apk|.apks|.xapk|.obb|.mcpack|dir>...
                                      --aot AOT-compiles the package (fewer TCG ANRs)
  compile <package> [--mode speed|speed-profile|quicken]   AOT-compile an installed app
  uninstall <package>
  clear <package>               wipe app data
  launch <package> [--timeout S]
  wait-pkg <package> [--timeout S]   wait for a launcher to start its game
  stop <package>                force-stop
  preflight <apk>               package/minSdk/ABI checks before install
  grant <package> <permission>  runtime permission (pm grant)
  revoke <package> <permission>
  perms <package>               list granted runtime permissions
  appops <package> <op> <allow|deny|ignore|default|reset>
  accessibility <service> [--off]
  whitelist <package> [--off]   Doze/battery whitelist
  intent -a ACTION [-d URI] [-t MIME] [-n PKG/ACT] [-p PKG] [--es K V]...
  broadcast <action> [--pkg P] [--extra K V]...
  backup <package> <file> | restore <package> <file>

OBSERVE
  shot [file.png]               screenshot
  ui [--timeout S] [--partial]  accessibility tree (nested, full attributes)
  dismiss                       close ANR dialogs
  logs [--crash] [--pkg P] [--engine E] [--tag T]... [--follow]
       [--since T] [--level E|W|I|D] [--clear] [--lines N]
  health                        battery, memory, storage, uptime
  notifications | windows | clipboard get|set TEXT
  record <file.mp4> [--seconds N]
  frames <package> | display | media [package] | ls <remote>

INPUT
  tap X Y | tap-text TEXT [--timeout S] | swipe X1 Y1 X2 Y2 [ms] | text STR | key CODE
  wait-text TEXT [--timeout S]
  gesture long-press X Y [ms] | double-tap X Y | drag X1 Y1 X2 Y2 [ms]
          scroll up|down|left|right [px] | pinch in|out [cx cy] [spread] [ms]
  sendevent FILE                replay raw sendevent lines (multi-touch)
  keymap FILE [--press KEY|--list]   tap/swipe/key/text bindings; % coordinates

TERMINAL
  root | unroot                 restart adbd as root / back to shell
  shell [-t|--interactive] [--cwd DIR] [--env K=V]... [--session NAME] [cmd...]
                                      one-shot, persistent session command, or interactive PTY
  shell --session NAME [--timeout S]  run in a persistent session (default 300 s)
  shell --session NAME --reset [cmd]  kill and restart a wedged session
  shell --session NAME --stop         stop a persistent shell session
  run-bin FILE [args...] [--timeout S]   push+chmod+execute; checks ELF ABI, --json captures output
  instrument COMPONENT [--es K V]...     am instrument -w (JUnit/Espresso)
  caps | profile <package>               GLES/Vulkan/ABI/display | meminfo+gfxinfo
  forward LOCAL REMOTE | --list | --remove LOCAL   adb port forwarding
  reverse REMOTE LOCAL | --list | --remove REMOTE  guest-to-host forwarding

GAME
  game res high|low|native [WxH DENSITY]   low keeps the native aspect ratio
  game fps 24|30|60|none
  game mode game|normal
  game logcat [unity|unreal|godot|flutter|cocos|libgdx|bedrock|berry|pojav]
  game status

SENSORS / TELEPHONY
  camera                        host webcams + guest camera IDs
  gms | play [PACKAGE]          Play services status / open Play Store
  sensor <name> <v...> | sensor finger <id>|remove
  sms <number> <text> | call <number> | call end [number]
  airplane on|off | battery <level> [charging|discharging|full] | battery reset
  rotate auto|portrait|landscape|reverse-portrait|reverse-landscape
  anim on|off                    window/transition/animator scales
  setting get|put|delete <system|secure|global> KEY [VALUE]

EVIDENCE
  smoke --apk F [--apk F2] [--split-dir D] [--pkg P] [--out D] [--dwell S]
        [--launch-timeout S] [--ui-timeout S] [--action CMD]... [--aot]
  bugreport <pkg> [--out DIR] [--timeout S]
                                one-shot evidence bundle: device, focus, gfxinfo,
                                meminfo, logcat, crashes, ui tree, screenshot
  batch [FILE|-] [--continue] [--timeout S]
                                run tap/swipe/key/sleep/shot lines as one persistent
                                shell session (stdin when FILE is omitted or -)
  bench [--iterations N]        compare native TCP and subprocess adb latency
  gpu-bench                     report the --gpu auto backend and probe host DRM/Vulkan/EGL

DEVICE CONTROL
  geo LAT LON | net [proxy HOST:PORT|off|status | delay/speed/status ...]
  pull <remote> <local> | push <local> <remote>
  sync <local> <remote> [--watch] [--interval S]   push now, then changed files on a timer
  scrcpy [--install] [args...]  low-latency mirroring; --install fetches Linux x86_64
  inputs                        input devices and multitouch capabilities
  trace [--seconds N] [cats...] atrace capture (gfx/view/wm/am by default)
  simpleperf <pkg> [--seconds N]  needs /data/local/tmp/simpleperf
  strace <pkg> [--seconds N]      needs strace on the guest
  "
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let json = take_flag(&mut args, "--json");
    let port_global: Option<u16> = take_value(&mut args, "--port").and_then(|p| p.parse().ok());
    let (serial, port) = match take_value(&mut args, "--serial") {
        Some(s) => {
            let p = adb::parse_emulator_port(&s);
            (s, p)
        }
        None => {
            let p = port_global.unwrap_or(avd::DEFAULT_PORT);
            (format!("emulator-{p}"), Some(p))
        }
    };
    let ctx = Ctx { serial, port, json };

    if args.is_empty()
        || matches!(args.first().map(|s| s.as_str()), Some("-h") | Some("--help"))
    {
        print!("{}", usage());
        exit(0);
    }
    if matches!(args.first().map(|s| s.as_str()), Some("-V") | Some("--version")) {
        println!("statica {VERSION}");
        exit(0);
    }

    let command = args.remove(0);
    let result = run(&ctx, &command, args);
    match result {
        Ok(()) => exit(0),
        Err(e) => {
            util::log(&format!("error: {e}"));
            exit(1);
        }
    }
}

fn run(ctx: &Ctx, command: &str, mut args: Vec<String>) -> Result<(), String> {
    match command {
        "__session" => {
            let name = args.first().ok_or("__session needs a name")?;
            let serial = args.get(1).ok_or("__session needs a serial")?;
            cmd::session_daemon(name, serial)
        }
        "up" => {
            let api = take_value(&mut args, "--api").and_then(|v| v.parse().ok());
            let image = take_value(&mut args, "--image");
            let abi = take_value(&mut args, "--abi");
            let playstore = take_flag(&mut args, "--playstore");
            let google = take_flag(&mut args, "--google");
            let port = take_value(&mut args, "--port")
                .and_then(|v| v.parse().ok())
                .or(ctx.port);
            let memory = take_value(&mut args, "--memory")
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(avd::default_memory_mb);
            let cores = take_value(&mut args, "--cores")
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(avd::default_cores);
            let timeout = take_value(&mut args, "--timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1800);
            let snapshot = take_flag(&mut args, "--snapshot") || take_flag(&mut args, "--fast");
            let wipe = take_flag(&mut args, "--wipe");
            let image = image.or_else(|| {
                if playstore {
                    Some("google_apis_playstore".to_string())
                } else if google {
                    Some("google_apis".to_string())
                } else {
                    None
                }
            });
            cmd::up(
                ctx,
                &cmd::UpOpts {
                    api,
                    image,
                    abi,
                    port,
                    memory,
                    cores,
                    timeout,
                    snapshot,
                    wipe,
                    device: take_value(&mut args, "--device")
                        .unwrap_or_else(|| avd::DEFAULT_DEVICE.to_string()),
                    gpu: take_value(&mut args, "--gpu")
                        .unwrap_or_else(|| gpu::DEFAULT_GPU.to_string()),
                    audio: take_flag(&mut args, "--audio"),
                    camera_back: take_value(&mut args, "--camera-back")
                        .unwrap_or_else(|| "none".to_string()),
                    camera_front: take_value(&mut args, "--camera-front")
                        .unwrap_or_else(|| "none".to_string()),
                    storage_mb: take_value(&mut args, "--storage").and_then(|v| v.parse().ok()),
                    fps: take_value(&mut args, "--fps").and_then(|v| v.parse().ok()),
                    writable_system: take_flag(&mut args, "--writable-system"),
                    bluetooth: take_flag(&mut args, "--bluetooth"),
                },
            )
        }
        "setup" => {
            let fast = take_flag(&mut args, "--fast");
            cmd::setup(ctx, fast)
        }
        "pool" => {
            let allow_slow = take_flag(&mut args, "--allow-slow");
            let count = take_value(&mut args, "--count")
                .and_then(|v| v.parse().ok())
                .or_else(|| positional(&args).get(1).and_then(|v| v.parse().ok()))
                .unwrap_or(1);
            let base_port = take_value(&mut args, "--base-port")
                .and_then(|v| v.parse().ok())
                .unwrap_or(avd::DEFAULT_PORT);
            let sub = positional(&args)
                .first()
                .cloned()
                .unwrap_or_else(|| "status".into());
            let api = take_value(&mut args, "--api").and_then(|v| v.parse().ok());
            let image = take_value(&mut args, "--image");
            let abi = take_value(&mut args, "--abi");
            let memory = take_value(&mut args, "--memory")
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(avd::default_memory_mb);
            let cores = take_value(&mut args, "--cores")
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(avd::default_cores);
            let timeout = take_value(&mut args, "--timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1800);
            let opts = cmd::UpOpts {
                api,
                image,
                abi,
                port: None,
                memory,
                cores,
                timeout,
                snapshot: false,
                wipe: false,
                device: take_value(&mut args, "--device")
                    .unwrap_or_else(|| avd::DEFAULT_DEVICE.to_string()),
                gpu: take_value(&mut args, "--gpu")
                    .unwrap_or_else(|| gpu::DEFAULT_GPU.to_string()),
                audio: take_flag(&mut args, "--audio"),
                camera_back: take_value(&mut args, "--camera-back")
                    .unwrap_or_else(|| "none".to_string()),
                camera_front: take_value(&mut args, "--camera-front")
                    .unwrap_or_else(|| "none".to_string()),
                storage_mb: take_value(&mut args, "--storage").and_then(|v| v.parse().ok()),
                fps: take_value(&mut args, "--fps").and_then(|v| v.parse().ok()),
                writable_system: take_flag(&mut args, "--writable-system"),
                bluetooth: take_flag(&mut args, "--bluetooth"),
            };
            cmd::pool(ctx, &sub, count, base_port, &opts, allow_slow)
        }
        "down" => {
            let all = take_flag(&mut args, "--all");
            let save = take_flag(&mut args, "--save");
            cmd::down(ctx, all, save)
        }
        "wait" => {
            let timeout = take_value(&mut args, "--timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1800);
            cmd::wait(ctx, timeout)
        }
        "version" | "--version" | "-V" => {
            println!("statica {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        "snapshot" => {
            let p = positional(&args);
            let action = p.first().map(|s| s.as_str()).unwrap_or("list");
            let name = p.get(1).map(|s| s.as_str()).unwrap_or("statica");
            cmd::snapshot(ctx, action, name)
        }
        "status" => cmd::status(ctx),
        "doctor" => cmd::doctor(ctx),
        "avds" => cmd::avds(ctx),
        "install" => {
            let replace_system = take_flag(&mut args, "--replace-system");
            let aot = take_flag(&mut args, "--aot");
            let pkg = take_value(&mut args, "--pkg");
            let abi = take_value(&mut args, "--abi");
            let paths = positional(&args);
            if paths.is_empty() {
                return Err("install needs at least one apk, bundle, or directory".into());
            }
            cmd::install(ctx, &paths, replace_system, pkg.as_deref(), abi.as_deref(), aot)
        }
        "uninstall" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("uninstall needs a package")?;
            cmd::uninstall(ctx, pkg)
        }
        "compile" => {
            let mode = take_value(&mut args, "--mode").unwrap_or_else(|| "speed-profile".into());
            let p = positional(&args);
            let pkg = p.first().ok_or("compile needs a package")?;
            cmd::compile(ctx, pkg, &mode)
        }
        "clear" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("clear needs a package")?;
            cmd::clear(ctx, pkg)
        }
        "grant" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("grant needs a package")?;
            let perm = p.get(1).ok_or("grant needs a permission, e.g. android.permission.CAMERA")?;
            cmd::grant(ctx, pkg, perm)
        }
        "revoke" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("revoke needs a package")?;
            let perm = p.get(1).ok_or("revoke needs a permission")?;
            cmd::revoke(ctx, pkg, perm)
        }
        "perms" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("perms needs a package")?;
            cmd::perms(ctx, pkg)
        }
        "broadcast" => cmd::broadcast(ctx, &args),
        "backup" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("backup needs a package")?;
            let file = p.get(1).ok_or("backup needs a destination file")?;
            cmd::backup(ctx, pkg, &PathBuf::from(file))
        }
        "restore" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("restore needs a package")?;
            let file = p.get(1).ok_or("restore needs a backup file")?;
            cmd::restore(ctx, pkg, &PathBuf::from(file))
        }
        "launch" => {
            let timeout = take_value(&mut args, "--timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(60);
            let p = positional(&args);
            let pkg = p.first().ok_or("launch needs a package")?;
            cmd::launch(ctx, pkg, timeout)
        }
        "stop" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("stop needs a package")?;
            cmd::force_stop(ctx, pkg)
        }
        "shot" => {
            let p = positional(&args);
            let file = p.first().cloned().unwrap_or_else(|| "shot.png".into());
            cmd::shot(ctx, &PathBuf::from(file))
        }
        "ui" => {
            let timeout = take_value(&mut args, "--timeout").and_then(|v| v.parse().ok());
            let partial = take_flag(&mut args, "--partial");
            cmd::ui_cmd(ctx, timeout, partial)
        }
        "media" => {
            let p = positional(&args);
            cmd::media(ctx, p.first().map(|s| s.as_str()))
        }
        "ls" => {
            let p = positional(&args);
            let remote = p.first().ok_or("ls needs a remote path")?;
            cmd::ls(ctx, remote)
        }
        "game" => cmd::game(ctx, &positional(&args)),
        "dismiss" => {
            let adb = ctx.adb()?;
            let done = cmd::dismiss_dialogs(&adb, 3);
            ctx.emit(
                &format!("dismissed={done}"),
                &format!("{{\"dismissed\":{done}}}"),
            );
            Ok(())
        }
        "tap" => {
            let p = positional(&args);
            if p.len() < 2 {
                return Err("tap needs X Y".into());
            }
            let x: i32 = p[0].parse().map_err(|_| "tap X must be a number")?;
            let y: i32 = p[1].parse().map_err(|_| "tap Y must be a number")?;
            cmd::tap(ctx, x, y)
        }
        "tap-text" => {
            let timeout = take_value(&mut args, "--timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(60);
            let p = positional(&args);
            let q = p.join(" ");
            if q.is_empty() {
                return Err("tap-text needs text to look for".into());
            }
            cmd::tap_text(ctx, &q, timeout)
        }
        "swipe" => {
            let p = positional(&args);
            if p.len() < 4 {
                return Err("swipe needs X1 Y1 X2 Y2 [ms]".into());
            }
            let n = |i: usize| p[i].parse::<i32>().map_err(|_| "swipe coordinates must be numbers");
            let ms = p.get(4).and_then(|v| v.parse().ok()).unwrap_or(300);
            cmd::swipe(ctx, (n(0)?, n(1)?), (n(2)?, n(3)?), ms)
        }
        "text" => {
            let p = positional(&args);
            let s = p.join(" ");
            if s.is_empty() {
                return Err("text needs a string".into());
            }
            cmd::text(ctx, &s)
        }
        "key" => {
            let p = positional(&args);
            let k = p.first().ok_or("key needs a key name or code")?;
            cmd::key(ctx, k)
        }
        "wait-text" => {
            let timeout = take_value(&mut args, "--timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(30);
            let q = positional(&args).join(" ");
            if q.is_empty() {
                return Err("wait-text needs text to look for".into());
            }
            cmd::wait_text(ctx, &q, timeout)
        }
        "logs" => {
            let crash = take_flag(&mut args, "--crash");
            let pkg = take_value(&mut args, "--pkg");
            let engine = take_value(&mut args, "--engine");
            let lines = take_value(&mut args, "--lines")
                .and_then(|v| v.parse().ok())
                .unwrap_or(400);
            let follow = take_flag(&mut args, "--follow") || take_flag(&mut args, "-f");
            let since = take_value(&mut args, "--since");
            let level = take_value(&mut args, "--level").and_then(|v| v.chars().next());
            let tags = take_values(&mut args, "--tag");
            let clear = take_flag(&mut args, "--clear");
            cmd::logs(
                ctx,
                &cmd::LogOpts {
                    crash,
                    pkg,
                    lines,
                    engine,
                    tags,
                    follow,
                    since,
                    level,
                    clear,
                },
            )
        }
        "shell" => {
            let interactive = take_flag(&mut args, "--interactive") || take_flag(&mut args, "-t");
            let cwd = take_value(&mut args, "--cwd");
            let envs = take_values(&mut args, "--env");
            let session = take_value(&mut args, "--session");
            let stop_session = take_flag(&mut args, "--stop");
            let reset_session = take_flag(&mut args, "--reset");
            let timeout = take_value(&mut args, "--timeout").and_then(|v| v.parse().ok());
            let cmdline = positional(&args).join(" ");
            if cmdline.is_empty() && !interactive && !stop_session && !reset_session {
                return Err("shell needs a command (or -t for an interactive PTY)".into());
            }
            let command = if cmdline.is_empty() { None } else { Some(cmdline.as_str()) };
            cmd::shell(
                ctx,
                command,
                interactive,
                cwd.as_deref(),
                &envs,
                session.as_deref(),
                stop_session,
                reset_session,
                timeout,
            )
        }
        "smoke" => {
            let apks = take_values(&mut args, "--apk");
            let split_dir = take_value(&mut args, "--split-dir");
            if apks.is_empty() && split_dir.is_none() {
                return Err("smoke needs --apk FILE (repeatable) or --split-dir DIR".into());
            }
            let pkg = take_value(&mut args, "--pkg");
            let out = take_value(&mut args, "--out").unwrap_or_else(|| "statica-report".into());
            let dwell = take_value(&mut args, "--dwell")
                .and_then(|v| v.parse().ok())
                .unwrap_or(5);
            let launch_timeout = take_value(&mut args, "--launch-timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(120);
            let ui_timeout = take_value(&mut args, "--ui-timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(60);
            let actions = take_values(&mut args, "--action");
            let aot = take_flag(&mut args, "--aot");
            cmd::smoke(
                ctx,
                &cmd::SmokeOpts {
                    apks,
                    split_dir,
                    pkg,
                    out: PathBuf::from(out),
                    dwell,
                    launch_timeout,
                    ui_timeout,
                    actions,
                    aot,
                },
            )
        }
        "preflight" => {
            let p = positional(&args);
            let apk = p.first().ok_or("preflight needs an apk")?;
            cmd::preflight(ctx, apk)
        }
        "bugreport" => {
            let out = take_value(&mut args, "--out");
            let timeout = take_value(&mut args, "--timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(60);
            let p = positional(&args);
            let pkg = p.first().ok_or("bugreport needs a package name")?;
            let out = out.unwrap_or_else(|| format!("statica-bugreport-{pkg}"));
            cmd::bugreport(ctx, pkg, &PathBuf::from(out), timeout)
        }
        "batch" => {
            let keep_going = take_flag(&mut args, "--continue");
            let timeout = take_value(&mut args, "--timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(180);
            let p = positional(&args);
            let source = p.first().map(PathBuf::from);
            cmd::batch(ctx, source.as_deref(), keep_going, timeout)
        }
        "gpu-bench" => cmd::gpu_bench(ctx),
        "health" => cmd::health(ctx),
        "display" => {
            let adb = ctx.adb()?;
            let st = cmd::screen_stats(&adb)
                .ok_or("could not read the framebuffer; is the device online?")?;
            ctx.emit(
                &format!(
                    "{}x{} unique_bytes={} live={}",
                    st.width, st.height, st.unique, st.live()
                ),
                &format!(
                    "{{\"width\":{},\"height\":{},\"unique_bytes\":{},\"live\":{}}}",
                    st.width, st.height, st.unique, st.live()
                ),
            );
            Ok(())
        }
        "record" => {
            let seconds = take_value(&mut args, "--seconds")
                .and_then(|v| v.parse().ok())
                .unwrap_or(10);
            let p = positional(&args);
            let file = p.first().cloned().unwrap_or_else(|| "screen.mp4".into());
            cmd::record(ctx, &PathBuf::from(file), seconds)
        }
        "pull" => {
            let p = positional(&args);
            if p.len() < 2 {
                return Err("pull needs REMOTE LOCAL".into());
            }
            cmd::pull(ctx, &p[0], &PathBuf::from(&p[1]))
        }
        "push" => {
            let p = positional(&args);
            if p.len() < 2 {
                return Err("push needs LOCAL REMOTE".into());
            }
            cmd::push(ctx, &p[0], &p[1])
        }
        "keymap" => {
            let press = take_value(&mut args, "--press");
            let list = take_flag(&mut args, "--list");
            let p = positional(&args);
            let path = p.first().ok_or("keymap needs FILE")?;
            cmd::keymap(ctx, path, press.as_deref(), list)
        }
        "sync" => {
            let watch = take_flag(&mut args, "--watch");
            let interval = take_value(&mut args, "--interval")
                .and_then(|v| v.parse().ok())
                .unwrap_or(2);
            let p = positional(&args);
            if p.len() < 2 {
                return Err("sync needs LOCAL REMOTE [--watch] [--interval S]".into());
            }
            cmd::sync(ctx, &p[0], &p[1], watch, interval)
        }
        "geo" => {
            let p = positional(&args);
            if p.len() < 2 {
                return Err("geo needs LAT LON".into());
            }
            cmd::geo(ctx, &p[0], &p[1])
        }
        "net" => cmd::net(ctx, &positional(&args)),
        "frames" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("frames needs a package")?;
            let adb = ctx.adb()?;
            let n = cmd::frames_rendered(&adb, pkg);
            ctx.emit(&n.to_string(), &format!("{{\"frames\":{n}}}"));
            Ok(())
        }
        "bench" => {
            let iters = take_value(&mut args, "--iterations")
                .and_then(|v| v.parse().ok())
                .unwrap_or(5);
            cmd::bench(ctx, iters)
        }
        "connect" => {
            let p = positional(&args);
            let target = p.first().ok_or("connect needs HOST[:PORT]")?;
            cmd::connect(ctx, target)
        }
        "disconnect" => {
            let p = positional(&args);
            cmd::disconnect(ctx, p.first().map(|s| s.as_str()))
        }
        "intent" => cmd::intent(ctx, &args),
        "appops" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("appops needs PACKAGE")?;
            let op = p.get(1).ok_or("appops needs an operation, e.g. SYSTEM_ALERT_WINDOW")?;
            let mode = p.get(2).map(|s| s.as_str()).unwrap_or("");
            cmd::appops(ctx, pkg, op, mode)
        }
        "accessibility" => {
            let off = take_flag(&mut args, "--off");
            let p = positional(&args);
            cmd::accessibility(ctx, p.first().map(|s| s.as_str()), off)
        }
        "whitelist" => {
            let off = take_flag(&mut args, "--off");
            let p = positional(&args);
            let pkg = p.first().ok_or("whitelist needs a package")?;
            cmd::whitelist(ctx, pkg, off)
        }
        "forward" => {
            if args.iter().any(|a| a == "--list" || a == "list") {
                return cmd::forward(ctx, "--list", "");
            }
            let p = positional(&args);
            if args.iter().any(|a| a == "--remove" || a == "remove") {
                let local = p.first().ok_or("forward --remove needs LOCAL")?;
                return cmd::forward(ctx, "--remove", local);
            }
            if p.len() < 2 {
                return Err("forward needs LOCAL REMOTE (e.g. tcp:8080 tcp:8080)".into());
            }
            cmd::forward(ctx, &p[0], &p[1])
        }
        "reverse" => {
            if args.iter().any(|a| a == "--list" || a == "list") {
                return cmd::reverse(ctx, "--list", "");
            }
            let p = positional(&args);
            if args.iter().any(|a| a == "--remove" || a == "remove") {
                let remote = p.first().ok_or("reverse --remove needs REMOTE")?;
                return cmd::reverse(ctx, "--remove", remote);
            }
            if p.len() < 2 {
                return Err("reverse needs REMOTE LOCAL (e.g. tcp:8080 tcp:8080)".into());
            }
            cmd::reverse(ctx, &p[0], &p[1])
        }
        "inputs" => cmd::inputs(ctx),
        "gms" => cmd::gms(ctx),
        "play" => cmd::play(ctx, &args),
        "camera" => cmd::camera(ctx),
        "root" => cmd::root(ctx, false),
        "unroot" => cmd::root(ctx, true),
        "wait-pkg" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("wait-pkg needs a package")?;
            let timeout = take_value(&mut args, "--timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(60);
            cmd::wait_pkg(ctx, pkg, timeout)
        }
        "anim" => match positional(&args).first().map(|s| s.as_str()) {
            Some("on") => cmd::anim(ctx, true),
            Some("off") => cmd::anim(ctx, false),
            _ => Err("anim needs on|off".into()),
        },
        "simpleperf" => cmd::simpleperf(ctx, &args),
        "strace" => cmd::strace(ctx, &args),
        "trace" => {
            let seconds = take_value(&mut args, "--seconds")
                .and_then(|v| v.parse().ok())
                .unwrap_or(5);
            let cats = positional(&args);
            cmd::trace(ctx, seconds, &cats)
        }
        "redroid" => cmd::redroid(ctx, &args),
        "instrument" => {
            if args.is_empty() {
                return Err("instrument needs a runner component (pkg/runner)".into());
            }
            let component = args.remove(0);
            cmd::instrument(ctx, &component, &args)
        }
        "caps" => cmd::caps(ctx),
        "profile" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("profile needs a package")?;
            cmd::profile(ctx, pkg)
        }
        "run-bin" => {
            let timeout = take_value(&mut args, "--timeout").and_then(|v| v.parse().ok());
            if args.is_empty() {
                return Err("run-bin needs a local binary".into());
            }
            let file = args.remove(0);
            cmd::run_bin(ctx, &file, &args, timeout)
        }
        "sensor" => cmd::sensor(ctx, &positional(&args)),
        "sms" => {
            let p = positional(&args);
            let number = p.first().ok_or("sms needs a number")?;
            let text = p[1..].join(" ");
            if text.is_empty() {
                return Err("sms needs message text".into());
            }
            cmd::sms(ctx, number, &text)
        }
        "call" => cmd::call(ctx, &positional(&args)),
        "airplane" => {
            let p = positional(&args);
            match p.first().map(|s| s.as_str()) {
                Some("on") => cmd::airplane(ctx, true),
                Some("off") => cmd::airplane(ctx, false),
                _ => Err("airplane needs on|off".into()),
            }
        }
        "battery" => cmd::battery(ctx, &positional(&args)),
        "rotate" => {
            let p = positional(&args);
            let mode = p.first().ok_or("rotate needs auto|portrait|landscape")?;
            cmd::rotate(ctx, mode)
        }
        "notifications" => cmd::notifications(ctx),
        "windows" => cmd::windows(ctx),
        "clipboard" => cmd::clipboard(ctx, &positional(&args)),
        "setting" => cmd::setting(ctx, &positional(&args)),
        "gesture" => cmd::gesture(ctx, &positional(&args)),
        "sendevent" => {
            let p = positional(&args);
            let file = p.first().ok_or("sendevent needs a script file")?;
            cmd::sendevent(ctx, file)
        }
        "scrcpy" => cmd::scrcpy(ctx, &args),
        other => Err(format!("unknown command {other:?}; run `statica --help`")),
    }
}
