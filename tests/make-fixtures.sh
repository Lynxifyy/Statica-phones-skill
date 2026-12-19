#!/usr/bin/env bash
# Build tiny APKs used to prove the device gate works:
#   hello.apk  renders a counter and increments it on tap
#   crash.apk  throws in onCreate, so logcat shows FATAL EXCEPTION
#   arm64.apk  loads a real AArch64 .so, for the libndk_translation layer
#
# Usage: make-fixtures.sh [outdir]        (default: ./statica-fixtures)
# Needs: JDK 17+, Android SDK build-tools and platform android-35.
# arm64.apk is skipped when no aarch64 cross compiler is installed.
set -euo pipefail

OUT=${1:-statica-fixtures}
SDK=${ANDROID_HOME:-${STATICA_SDK:-$HOME/.statica/sdk}}
BT=$(ls -d "$SDK"/build-tools/*/ 2>/dev/null | sort -V | tail -1)
ANDROID_JAR="$SDK/platforms/android-35/android.jar"
CROSS_CC=${STATICA_ARM64_CC:-aarch64-linux-gnu-gcc}
[ -n "$BT" ] || { echo "no build-tools under $SDK; run scripts/bootstrap.sh" >&2; exit 1; }
[ -f "$ANDROID_JAR" ] || { echo "missing $ANDROID_JAR; install platform android-35" >&2; exit 1; }

WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
KS="$WORK/debug.keystore"
keytool -genkeypair -keystore "$KS" -storepass android -keypass android \
  -alias androiddebugkey -dname "CN=Android Debug,O=Android,C=US" \
  -keyalg RSA -keysize 2048 -validity 10000 >/dev/null 2>&1

write_sources() {
  local dir=$1 pkg=$2 label=$3 body=$4
  mkdir -p "$dir/src/${pkg//.//}"
  cat >"$dir/AndroidManifest.xml" <<EOF
<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="$pkg">
  <uses-sdk android:minSdkVersion="24" android:targetSdkVersion="35"/>
  <application android:label="$label">
    <activity android:name=".MainActivity" android:exported="true">
      <intent-filter>
        <action android:name="android.intent.action.MAIN"/>
        <category android:name="android.intent.category.LAUNCHER"/>
      </intent-filter>
    </activity>
  </application>
</manifest>
EOF
  cat >"$dir/src/${pkg//.//}/MainActivity.java" <<EOF
package $pkg;

import android.app.Activity;
import android.os.Bundle;
import android.widget.Button;
import android.widget.LinearLayout;
import android.widget.TextView;

public class MainActivity extends Activity {
    int taps = 0;

    @Override
    protected void onCreate(Bundle b) {
        super.onCreate(b);
$body
    }
}
EOF
}

HELLO_BODY='        LinearLayout root = new LinearLayout(this);
        root.setOrientation(LinearLayout.VERTICAL);
        root.setPadding(48, 96, 48, 48);
        TextView title = new TextView(this);
        title.setText("Statica Phone OK");
        title.setTextSize(28);
        root.addView(title);
        final TextView counter = new TextView(this);
        counter.setText("taps: 0");
        counter.setTextSize(22);
        root.addView(counter);
        Button button = new Button(this);
        button.setText("Tap me");
        button.setOnClickListener(new android.view.View.OnClickListener() {
            public void onClick(android.view.View v) {
                taps++;
                counter.setText("taps: " + taps);
            }
        });
        root.addView(button);
        setContentView(root);'

CRASH_BODY='        throw new IllegalStateException("intentional statica crash");'

build() {
  local dir=$1 out=$2 lib=${3:-}
  (
    cd "$dir"
    mkdir -p build/classes build/dex
    javac -source 1.8 -target 1.8 -bootclasspath "$ANDROID_JAR" \
      -d build/classes $(find src -name '*.java') 2>/dev/null
    "$BT/d8" --lib "$ANDROID_JAR" --min-api 24 --output build/dex \
      $(find build/classes -name '*.class')
    "$BT/aapt2" link -o build/unsigned.apk -I "$ANDROID_JAR" --manifest AndroidManifest.xml
    python3 - "$lib" <<'PY'
import sys, zipfile
z = zipfile.ZipFile('build/unsigned.apk', 'a')
z.write('build/dex/classes.dex', 'classes.dex')
if len(sys.argv) > 1 and sys.argv[1]:
    z.write(sys.argv[1], 'lib/arm64-v8a/libstatica_probe.so')
z.close()
PY
    "$BT/zipalign" -f 4 build/unsigned.apk build/aligned.apk
    "$BT/apksigner" sign --ks "$KS" --ks-pass pass:android --key-pass pass:android \
      --out "$out" build/aligned.apk
    rm -f "$out.idsig"
  )
}

write_arm64_sources() {
  local dir=$1
  mkdir -p "$dir/src/com/example/staticaarm64"
  cat >"$dir/AndroidManifest.xml" <<'EOF'
<?xml version="1.0" encoding="utf-8"?>
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="com.example.staticaarm64">
  <uses-sdk android:minSdkVersion="24" android:targetSdkVersion="35"/>
  <application android:label="StaticaARM64">
    <activity android:name=".MainActivity" android:exported="true">
      <intent-filter>
        <action android:name="android.intent.action.MAIN"/>
        <category android:name="android.intent.category.LAUNCHER"/>
      </intent-filter>
    </activity>
  </application>
</manifest>
EOF
  cat >"$dir/src/com/example/staticaarm64/MainActivity.java" <<'EOF'
package com.example.staticaarm64;

import android.app.Activity;
import android.os.Bundle;
import android.util.Log;
import android.widget.TextView;

public class MainActivity extends Activity {
    static { System.loadLibrary("statica_probe"); }
    native int statica_add(int a, int b);

    @Override
    protected void onCreate(Bundle b) {
        super.onCreate(b);
        int sum = statica_add(20, 22);
        Log.i("StaticA", "arm64 sum=" + sum);
        TextView text = new TextView(this);
        text.setText("ARM64 bridge: " + sum);
        text.setTextSize(24);
        setContentView(text);
    }
}
EOF
  cat >"$dir/probe.c" <<'EOF'
int Java_com_example_staticaarm64_MainActivity_statica_1add(
    void *env, void *thiz, int a, int b) {
  (void)env;
  (void)thiz;
  return a + b;
}
EOF
}

mkdir -p "$OUT"
write_sources "$WORK/hello" com.example.staticahello StaticaHello "$HELLO_BODY"
write_sources "$WORK/crash" com.example.staticacrash StaticaCrash "$CRASH_BODY"
build "$WORK/hello" "$OUT/hello.apk"
build "$WORK/crash" "$OUT/crash.apk"
if command -v "$CROSS_CC" >/dev/null 2>&1; then
  write_arm64_sources "$WORK/arm64"
  mkdir -p "$WORK/arm64/lib"
  "$CROSS_CC" -shared -fPIC -nostdlib -Wl,-soname,libstatica_probe.so \
    -o "$WORK/arm64/lib/libstatica_probe.so" "$WORK/arm64/probe.c"
  build "$WORK/arm64" "$OUT/arm64.apk" "$WORK/arm64/lib/libstatica_probe.so"
  printf 'built %s, %s and %s\n' "$OUT/hello.apk" "$OUT/crash.apk" "$OUT/arm64.apk"
else
  printf 'built %s and %s (arm64.apk skipped: no %s)\n' "$OUT/hello.apk" "$OUT/crash.apk" "$CROSS_CC"
fi
