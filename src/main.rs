mod adb;
mod avd;
mod cmd;
mod ui;
mod util;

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

fn positional(args: &[String]) -> Vec<String> {
    args.iter()
        .filter(|a| !a.starts_with("--") && *a != "-h" && *a != "-V")
        .cloned()
        .collect()
}

fn usage() -> &'static str {
    "statica — disposable virtual phone for AI agents

USAGE
  statica [--json] [--port N] [--serial S] <command> [args]

DEVICE
  up [--api N] [--image default|aosp_atd|google_atd] [--abi x86_64|arm64-v8a]
     [--port P] [--memory MB] [--cores N] [--timeout S] [--snapshot|--fast] [--wipe]
  setup [--fast]                one-shot bring-up: checks, AVD, boot, wifi, game mode
  down [--all]                  stop the device(s)
  wait [--timeout S]            block until boot completes
  status                        devices with android/api/abi/boot state
  doctor                        host and SDK readiness checks
  avds                          list created AVDs

APPS
  install [--replace-system] <apk|dir>...
  uninstall <package>
  clear <package>               wipe app data
  launch <package> [--timeout S]
  stop <package>                force-stop
  preflight <apk>               package/minSdk/ABI checks before install
  grant <package> <permission>  pm grant (runtime perm, e.g. android.permission.CAMERA)
  revoke <package> <permission> pm revoke
  perms <package>               list granted runtime permissions
  broadcast <action> [--pkg P] [--extra K V]...
  backup <package> <file>       export app data (run-as tar | adb backup)
  restore <package> <file>      import app data (adb restore)

OBSERVE
  shot [file.png]               screenshot
  ui [--timeout S] [--partial]  accessibility tree (bounded, partial on huge trees)
  dismiss                       close ANR dialogs
  logs [--crash] [--pkg P] [--engine unity|unreal|godot|flutter|cocos|libgdx] [--lines N]
  health                        battery, memory, storage, uptime
  record <file.mp4> [--seconds N]
  frames <package>              frames rendered by the app
  display                       framebuffer size and whether it is rendering
  media [package]               media-session state (playing/paused) for playback asserts
  ls <remote>                   device-side file listing

INPUT
  tap X Y | tap-text TEXT | swipe X1 Y1 X2 Y2 [ms] | text STR | key CODE
  wait-text TEXT [--timeout S]

GAME
  game res high|low|native [WxH DENSITY]
  game fps 24|30|60|none
  game mode game|normal
  game logcat [engine]
  game status

EVIDENCE
  smoke --apk F [--pkg P] [--out D] [--dwell S]
  bench [--iterations N]

DEVICE CONTROL
  geo LAT LON | net [proxy HOST:PORT|off|status | delay/speed/status ...] | shell <cmd...>
  pull <remote> <local> | push <local> <remote>
"
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let json = take_flag(&mut args, "--json");
    let port: u16 = take_value(&mut args, "--port")
        .and_then(|p| p.parse().ok())
        .unwrap_or(avd::DEFAULT_PORT);
    let serial = take_value(&mut args, "--serial")
        .unwrap_or_else(|| format!("emulator-{port}"));
    let ctx = Ctx { serial, port, json };

    if take_flag(&mut args, "-h") || take_flag(&mut args, "--help") || args.is_empty() {
        print!("{}", usage());
        exit(0);
    }
    if take_flag(&mut args, "-V") || take_flag(&mut args, "--version") {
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
        "up" => {
            let api = take_value(&mut args, "--api").and_then(|v| v.parse().ok());
            let image = take_value(&mut args, "--image");
            let abi = take_value(&mut args, "--abi");
            let port = take_value(&mut args, "--port").and_then(|v| v.parse().ok());
            let memory = take_value(&mut args, "--memory")
                .and_then(|v| v.parse().ok())
                .unwrap_or(2048);
            let cores = take_value(&mut args, "--cores")
                .and_then(|v| v.parse().ok())
                .unwrap_or(2);
            let timeout = take_value(&mut args, "--timeout")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1800);
            let snapshot = take_flag(&mut args, "--snapshot") || take_flag(&mut args, "--fast");
            let wipe = take_flag(&mut args, "--wipe");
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
                },
            )
        }
        "setup" => {
            let fast = take_flag(&mut args, "--fast");
            cmd::setup(ctx, fast)
        }
        "down" => cmd::down(ctx, take_flag(&mut args, "--all")),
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
        "status" => cmd::status(ctx),
        "doctor" => cmd::doctor(ctx),
        "avds" => cmd::avds(ctx),
        "install" => {
            let replace_system = take_flag(&mut args, "--replace-system");
            let paths = positional(&args);
            if paths.is_empty() {
                return Err("install needs at least one apk or directory".into());
            }
            cmd::install(ctx, &paths, replace_system)
        }
        "uninstall" => {
            let p = positional(&args);
            let pkg = p.first().ok_or("uninstall needs a package")?;
            cmd::uninstall(ctx, pkg)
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
            let p = positional(&args);
            let q = p.join(" ");
            if q.is_empty() {
                return Err("tap-text needs text to look for".into());
            }
            cmd::tap_text(ctx, &q)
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
            cmd::logs(ctx, crash, pkg.as_deref(), lines, engine.as_deref())
        }
        "shell" => {
            let cmdline = positional(&args).join(" ");
            if cmdline.is_empty() {
                return Err("shell needs a command".into());
            }
            cmd::shell(ctx, &cmdline)
        }
        "smoke" => {
            let apk = take_value(&mut args, "--apk").ok_or("smoke needs --apk FILE")?;
            let pkg = take_value(&mut args, "--pkg");
            let out = take_value(&mut args, "--out").unwrap_or_else(|| "statica-report".into());
            let dwell = take_value(&mut args, "--dwell")
                .and_then(|v| v.parse().ok())
                .unwrap_or(5);
            cmd::smoke(ctx, &apk, pkg.as_deref(), &PathBuf::from(out), dwell)
        }
        "preflight" => {
            let p = positional(&args);
            let apk = p.first().ok_or("preflight needs an apk")?;
            cmd::preflight(ctx, apk)
        }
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
        other => Err(format!("unknown command {other:?}; run `statica --help`")),
    }
}
