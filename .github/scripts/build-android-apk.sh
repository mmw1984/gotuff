#!/usr/bin/env bash
set -euo pipefail

: "${ANDROID_HOME:?Set ANDROID_HOME to the Android SDK directory}"
: "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the pinned NDK directory}"

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
build_root="$repo_root/target/android-release"
output="$repo_root/dist/hk-transit-arm64-v8a-release.apk"
build_tools="$ANDROID_HOME/build-tools/${ANDROID_BUILD_TOOLS:-34.0.0}"

# dx 0.7.10 reads its signing config alongside Cargo.toml. Add it to a
# build copy so the project's Dioxus.toml and sources stay untouched.
mkdir -p "$build_root" "$repo_root/dist"
rm -rf "$build_root"/{assets,data,src,dist}
rm -f "$output"
cp -R "$repo_root"/{Cargo.toml,Cargo.lock,Dioxus.toml,assets,data,src} "$build_root"
cd "$build_root"

if [[ ! -f debug.keystore ]]; then
  keytool -genkeypair -keystore debug.keystore -storetype JKS -storepass android \
    -keypass android -alias androiddebugkey -dname "CN=Android Debug,O=Android,C=US" \
    -keyalg RSA -keysize 2048 -validity 10000
fi

cat >> Dioxus.toml <<EOF

[android]
compile_sdk = ${ANDROID_API_LEVEL:-35}

[bundle.android]
jks_file = "debug.keystore"
jks_password = "android"
key_alias = "androiddebugkey"
key_password = "android"
EOF

# Use a target directory directly under the build copy. dx's generated signing
# config resolves the relative keystore path from its Gradle project.
export CARGO_TARGET_DIR="$build_root/target"
dx bundle --platform android --target aarch64-linux-android --release \
  --package-types apk --locked --verbose

apk="dist/app-release.apk"
if [[ ! -s "$apk" ]]; then
  echo "::error::Dioxus did not produce $apk."
  exit 1
fi

"$build_tools/apksigner" verify --verbose --print-certs "$apk"
badging=$("$build_tools/aapt" dump badging "$apk")
if ! grep -Fxq "native-code: 'arm64-v8a'" <<< "$badging" ||
  [[ "$badging" == *application-debuggable* ]]; then
  echo "::error::Expected a non-debuggable APK with only arm64-v8a native code."
  printf '%s\n' "$badging"
  exit 1
fi

cp "$apk" "$output"
ls -lh "$output"
