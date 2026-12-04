#!/usr/bin/env bash
# Build two tiny APKs used to prove the device gate works:
#   hello.apk  renders a counter and increments it on tap
#   crash.apk  throws in onCreate, so logcat shows FATAL EXCEPTION
#
# Usage: make-fixtures.sh [outdir]        (default: ./statica-fixtures)
# Needs: JDK 17+, Android SDK build-tools and platform android-35.
set -euo pipefail

OUT=${1:-statica-fixtures}
SDK=${ANDROID_HOME:-${STATICA_SDK:-$HOME/.statica/sdk}}
BT=$(ls -d "$SDK"/build-tools/*/ 2>/dev/null | sort -V | tail -1)
ANDROID_JAR="$SDK/platforms/android-35/android.jar"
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
  local dir=$1 out=$2
  (
    cd "$dir"
    mkdir -p build/classes build/dex
    javac -source 1.8 -target 1.8 -bootclasspath "$ANDROID_JAR" \
      -d build/classes $(find src -name '*.java') 2>/dev/null
    "$BT/d8" --lib "$ANDROID_JAR" --min-api 24 --output build/dex \
      $(find build/classes -name '*.class')
    "$BT/aapt2" link -o build/unsigned.apk -I "$ANDROID_JAR" --manifest AndroidManifest.xml
    python3 -c "import zipfile,sys; z=zipfile.ZipFile('build/unsigned.apk','a'); z.write('build/dex/classes.dex','classes.dex'); z.close()"
    "$BT/zipalign" -f 4 build/unsigned.apk build/aligned.apk
    "$BT/apksigner" sign --ks "$KS" --ks-pass pass:android --key-pass pass:android \
      --out "$out" build/aligned.apk
    rm -f "$out.idsig"
  )
}

mkdir -p "$OUT"
write_sources "$WORK/hello" com.example.staticahello StaticaHello "$HELLO_BODY"
write_sources "$WORK/crash" com.example.staticacrash StaticaCrash "$CRASH_BODY"
build "$WORK/hello" "$OUT/hello.apk"
build "$WORK/crash" "$OUT/crash.apk"
printf 'built %s and %s\n' "$OUT/hello.apk" "$OUT/crash.apk"
