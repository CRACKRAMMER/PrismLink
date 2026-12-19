#!/usr/bin/env bash
# Run only on a disposable emulator. The APK is test-only and has no network permission.
set -euo pipefail
cd "$(dirname "$0")"
[[ ${ANDROID_SERIAL:?Supply the target emulator serial} =~ ^emulator-[0-9]+$ ]]
[[ $(adb shell getprop ro.kernel.qemu | tr -d '\r') == 1 ]]
SDK=${ANDROID_HOME:?Point ANDROID_HOME at the SDK}
TOOLS="$SDK/build-tools/${BUILD_TOOLS:-36.1.0}"
ANDROID_JAR="$SDK/platforms/android-36/android.jar"
PACKAGE=org.prismlink.ui.smoke
if adb shell pm list packages "$PACKAGE" | tr -d '\r' | grep -Fxq "package:$PACKAGE"; then
    echo "Use a fresh emulator without $PACKAGE installed" >&2
    exit 1
fi
WORK="$(mktemp -d)"
cleanup() {
    if [[ ${installed:-} == yes ]]; then adb uninstall "$PACKAGE"; fi
    rm -rf "$WORK"
}
trap cleanup EXIT
cat >"$WORK/AndroidManifest.xml" <<XML
<manifest xmlns:android="http://schemas.android.com/apk/res/android" package="$PACKAGE">
    <uses-sdk android:minSdkVersion="29" android:targetSdkVersion="36" />
    <application android:theme="@android:style/Theme.Material.Light.NoActionBar" android:debuggable="true">
        <activity android:name=".Main" android:exported="true" />
    </application>
</manifest>
XML
cat >"$WORK/Main.java" <<JAVA
package $PACKAGE;
import android.webkit.WebView;
public class Main extends android.app.Activity {
    public void onCreate(android.os.Bundle state) {
        super.onCreate(state);
        WebView.setWebContentsDebuggingEnabled(true);
        WebView view = new WebView(this);
        view.getSettings().setJavaScriptEnabled(true);
        view.getSettings().setDomStorageEnabled(true);
        view.getSettings().setUseWideViewPort(true);
        setContentView(view);
        view.loadUrl("about:blank");
    }
}
JAVA
(
    cd "$WORK"
    javac --release 11 -cp "$ANDROID_JAR" Main.java
    "$TOOLS/d8" --lib "$ANDROID_JAR" --min-api 29 Main.class
    "$TOOLS/aapt2" link -I "$ANDROID_JAR" --manifest AndroidManifest.xml -o test.apk
    zip -q test.apk classes.dex
    keytool -genkeypair -alias local -keyalg RSA -keystore test.jks -storepass android -dname CN=Local -validity 1
    "$TOOLS/apksigner" sign --ks test.jks --ks-pass pass:android test.apk
)
adb install --no-incremental "$WORK/test.apk"
installed=yes
adb shell am start -W -n "$PACKAGE/.Main"
node menu-browser.mjs --android
