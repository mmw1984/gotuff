#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source ../env.sh 2>/dev/null || true
if [[ ! -f android/debug.keystore ]]; then
  keytool -genkeypair -keystore android/debug.keystore -storetype JKS -storepass android \
    -keypass android -alias androiddebugkey -dname "CN=Android Debug,O=Android,C=US" \
    -keyalg RSA -keysize 2048 -validity 10000
fi
# Without an explicit Rust target dx chooses the host/emulator ABI (x86_64
# here) even though the distributable APK is the arm64 build.
dx bundle --release --platform android --target aarch64-linux-android 2>&1 | tail -2 || true
# Generated projects accumulate ABI outputs from earlier local builds. Keep
# only the requested arm64 library before Gradle merges jniLibs.
jni_libs=target/dx/hk-transit-app/release/android/app/app/src/main/jniLibs
arm64_lib="$jni_libs/arm64-v8a/libmain.so"
if [[ ! -f "$arm64_lib" ]]; then
  echo "error: dx bundle did not produce $arm64_lib" >&2
  exit 1
fi
find "$jni_libs" -mindepth 1 -maxdepth 1 ! -name arm64-v8a -exec rm -rf {} +
bash android/apply-overrides.sh target/dx/hk-transit-app/release/android/app >/dev/null
(cd target/dx/hk-transit-app/release/android/app && ./gradlew -q assembleRelease 2>&1 | tail -3)
BT="${ANDROID_BUILD_TOOLS_DIR:-${ANDROID_HOME:-$HOME/Android/Sdk}/build-tools/${ANDROID_BUILD_TOOLS:-37.0.0}}"
$BT/zipalign -f 4 target/dx/hk-transit-app/release/android/app/app/build/outputs/apk/release/app-release-unsigned.apk dist/hk-transit-arm64-v8a-release.apk
$BT/apksigner sign --ks android/debug.keystore --ks-pass pass:android --ks-key-alias androiddebugkey --key-pass pass:android dist/hk-transit-arm64-v8a-release.apk
echo "OK: dist/hk-transit-arm64-v8a-release.apk"
