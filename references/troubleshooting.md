# Statica Phone troubleshooting

## The emulator exits immediately

**Symptom:** `ERROR | Software CPU emulation (-accel off) is not supported. A hardware CPU
accelerator is required (or set ANDROID_I_WANT_MY_TCG=yes to force TCG software emulation).`

**Fix:** `export ANDROID_I_WANT_MY_TCG=yes`. `phone.sh` does this automatically when `/dev/kvm` is
not writable. If you launch the emulator by hand, set it yourself.

**Symptom:** `KVM is required to run this AVD` or `x86_64 emulation currently requires hardware
acceleration`.

**Fix:** same as above. Do not try to install KVM inside the container; nested virtualisation is
not exposed.

## `adb devices` shows `offline` for a long time

This is normal during TCG boot: the adb daemon in the guest is not up yet. Check progress with:

```bash
tail -f $HOME/.statica/run/emulator-5554.log
adb -s emulator-5554 logcat -d -t 20
```

If logcat is still printing `PackageManager` scan lines, it is booting. Wait. If the log stops and
the process is gone, read the last 30 lines of the emulator log; common causes are a missing system
image, a corrupt AVD, or the OOM killer (check `dmesg | tail`).

## Boot never completes

- Raise the timeout: `STATICA_BOOT_TIMEOUT=3600 phone.sh up`.
- Wipe state: `phone.sh down`, `avdmanager delete avd -n <name>`, `phone.sh up`.
- Try the smaller image: `phone.sh up --image aosp_atd`.
- Confirm the guest ABI matches the image: `ls $ANDROID_HOME/system-images/android-35/`.
- Check host memory: each TCG device needs ~2 GB RSS plus guest RAM.

## `INSTALL_FAILED_NO_MATCHING_ABIS`

The APK contains native libraries only for an ABI the guest does not provide (typically `arm64-v8a`
only, on an `x86_64` guest). Options, in order of preference:

1. Build the APK with `x86_64` native libraries (ABI splits or a universal build).
2. Boot an `arm64-v8a` image: `phone.sh down && phone.sh up --abi arm64-v8a`. Expect a much slower
   boot and run.
3. For pure-Java apps, confirm the failure is not a stale APK from a previous build.

## `INSTALL_FAILED_UPDATE_INCOMPATIBLE`

The installed copy is signed with a different key, or was installed for another user.
`adb uninstall <package>` (or `pm clear` plus uninstall for all users) and install again. This also
erases app data, which is usually what you want for a clean test.

## `INSTALL_FAILED_INSUFFICIENT_STORAGE`

The default data partition filled up. `phone.sh` requests 6 GB at AVD creation; if an AVD was
created earlier, delete it and let the script recreate it, or uninstall unused packages with
`adb shell pm uninstall --user 0 <package>`.

## The app starts and immediately disappears

```bash
phone.sh logs --crash
adb shell dumpsys activity activities | grep -m1 mResumedActivity
adb shell pidof <package>
```

A missing `mResumedActivity` for the package plus a `FATAL EXCEPTION` block is a real crash. If the
log shows `Permission Denial` or a `SecurityException`, the app needs a runtime permission that was
not granted; `phone.sh install` already passes `-g`, but some permissions still require an
interactive grant:

```bash
adb shell pm grant <package> android.permission.CAMERA
adb shell appops set <package> MANAGE_EXTERNAL_STORAGE allow
```

## ANR (`ANR in <package>`)

The main thread blocked. Collect evidence before dismissing it:

```bash
adb shell dumpsys activity lastanr
adb shell cat /data/anr/traces.txt        # may require root; use dumpsys first
phone.sh logs --crash
```

Slow TCG execution makes ANRs more likely for CPU-heavy startup work. Let first-boot dex
compilation finish, dismiss any system ANR dialog, and re-run before concluding the app is at
fault.

## Screenshot is black or empty

1. Check whether the app drew any frame:

   ```bash
   adb shell dumpsys gfxinfo <package> | grep 'Total frames'
   ```

   `0` means nothing reached the framebuffer. On this host the `aosp_atd` image never renders;
   reboot with the `default` image (`phone.sh down && phone.sh up --image default`).
2. The screen may be off: `phone.sh key 224` (wake) then `phone.sh key 82` (unlock).
3. The app may set `FLAG_SECURE`, which blanks screenshots by design.
4. The device may still be booting; wait for `sys.boot_completed=1`.
5. A zero-byte file means `exec-out` was interrupted; retry.

## `uiautomator dump` fails or returns an empty tree

UiAutomation can time out while `system_server` is busy; `phone.sh ui` retries four times and
broadcasts `CLOSE_SYSTEM_DIALOGS` between attempts. If it still falls back to the focused window:

- Wait until a window is focused: `adb shell dumpsys window | grep mCurrentFocus`.
- System dialogs (permission prompts, "app isn't responding") block the app's tree; dismiss them
  with `phone.sh key BACK` or tap the dialog button found in `phone.sh ui`.
- As a last resort, `adb shell dumpsys activity top` prints the native view hierarchy for the
  foreground app.
- Some Compose/Flutter surfaces expose little text; rely on screenshots and `content-desc` values.

## Two devices collide

Each emulator needs a unique port and AVD. Pass `--port 5556` to `up` and to every later command;
the script derives a separate AVD name (`...-p5556`) and pid file. Never start two emulators on the
same port.

## Disk pressure

```bash
du -sh $ANDROID_HOME/system-images/* $HOME/.android/avd/*
df -h /workspace
```

Remove unused API levels with `sdkmanager --uninstall "system-images;android-34;default;x86_64"` and
delete stale AVDs. A single Android 35 ATD image is ~1.5 GB installed; userdata grows with installs.

## Everything is extremely slow

Expected without KVM. Mitigations: use `aosp_atd`, keep one device, keep 2 vCPUs, avoid
`google_apis` unless Play services are required, disable animations (automatic in `phone.sh wait`),
and reuse the running device instead of rebooting between steps.

## Cleaning up completely

```bash
phone.sh down --all
adb kill-server
rm -rf $HOME/.statica/run
```
