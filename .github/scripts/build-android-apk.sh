#!/usr/bin/env bash
set -euo pipefail

: "${ANDROID_HOME:?Set ANDROID_HOME to the Android SDK directory}"
: "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the pinned NDK directory}"

repo_root=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)
build_root="$repo_root/target/android-release"
output="$repo_root/dist/hk-transit-arm64-v8a-release.apk"
build_tools="$ANDROID_HOME/build-tools/${ANDROID_BUILD_TOOLS:-37.0.0}"

# dx 0.7.10 reads its signing config alongside Cargo.toml. Add it to a
# build copy so the project's Dioxus.toml and sources stay untouched.
mkdir -p "$build_root" "$repo_root/dist"
rm -rf "$build_root"/{assets-src,assets,data,src,dist,android,planner,pack-builder}
rm -f "$output"
cp -R "$repo_root"/{Cargo.toml,Cargo.lock,Dioxus.toml,build.rs,assets-src,assets,data,src,android,planner,pack-builder} "$build_root"
cd "$build_root"

if [[ ! -f android/debug.keystore ]]; then
  keytool -genkeypair -keystore android/debug.keystore -storetype JKS -storepass android \
    -keypass android -alias androiddebugkey -dname "CN=Android Debug,O=Android,C=US" \
    -keyalg RSA -keysize 2048 -validity 10000
fi

cat >> Dioxus.toml <<EOF

[bundle.android]
jks_file = "android/debug.keystore"
jks_password = "android"
key_alias = "androiddebugkey"
key_password = "android"
EOF

# Use a target directory directly under the build copy. dx's generated signing
# config resolves the relative keystore path from its Gradle project.
export CARGO_TARGET_DIR="$build_root/target"
gradle_project="$CARGO_TARGET_DIR/dx/hk-transit-app/release/android/app"
# Regenerate the Gradle project on every build. Deleting or renaming an override
# resource otherwise leaves the old generated copy beside the new one (for
# example konggo_foreground.png next to konggo_foreground.xml), while retaining
# the rest of CARGO_TARGET_DIR still preserves the Rust build cache.
rm -rf "$gradle_project"
# dx 0.7.10 always assembles before returning. Its first assembly lacks our
# extra Kotlin sources; require fresh native output before the patched assembly.
rm -f "$gradle_project/app/src/main/jniLibs/arm64-v8a/libmain.so"
dx_status=0
dx bundle --platform android --target aarch64-linux-android --release \
  --package-types apk --locked --verbose || dx_status=$?
if [[ ! -s "$gradle_project/app/src/main/jniLibs/arm64-v8a/libmain.so" ]]; then
  echo "::error::dx failed before producing the native library (status $dx_status)."
  exit 1
fi
bash android/apply-overrides.sh "$gradle_project"
(cd "$gradle_project" && ./gradlew --no-daemon assembleRelease)
mkdir -p dist
cp "$gradle_project/app/build/outputs/apk/release/app-release.apk" dist/app-release.apk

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

signing_copy="$build_root/dist/hk-transit-arm64-v8a-release.apk"
cp "$apk" "$signing_copy"
# Devin cloud sessions can use the same stable signature as GitHub Actions by
# injecting matching ANDROID_KEYSTORE_* secrets; CI signs in the workflow step.
# Keep failed signing output inside the build copy so the documented artifact
# path never contains an installable debug-signed APK after a signing error.
if [[ -n ${ANDROID_KEYSTORE_BASE64:-} ]]; then
  bash "$repo_root/.github/scripts/sign-android-apk.sh" "$signing_copy"
fi
mv "$signing_copy" "$output"
ls -lh "$output"
