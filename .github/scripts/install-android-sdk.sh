#!/usr/bin/env bash
set -euo pipefail

: "${ANDROID_HOME:?Set ANDROID_HOME to the SDK installation directory}"
: "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the pinned NDK directory}"
: "${ANDROID_API_LEVEL:?Set ANDROID_API_LEVEL to the Android API level}"
: "${ANDROID_BUILD_TOOLS:?Set ANDROID_BUILD_TOOLS to the build-tools version}"
: "${ANDROID_NDK_VERSION:?Set ANDROID_NDK_VERSION to the NDK version}"

sdk_package="${ANDROID_SDK_PLATFORM:-$ANDROID_API_LEVEL}"
if [[ "$sdk_package" == 37 ]]; then sdk_package=37.0; fi
sdk_platform="$ANDROID_HOME/platforms/android-$sdk_package"
build_tools="$ANDROID_HOME/build-tools/$ANDROID_BUILD_TOOLS"
ndk_clang="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin/clang"

sdk_is_ready() {
  [[ -s "$sdk_platform/android.jar" && -x "$build_tools/apksigner" &&
    -x "$build_tools/aapt" && -x "$ANDROID_HOME/platform-tools/adb" ]] &&
    [[ -s "$ANDROID_NDK_HOME/source.properties" ]] &&
    grep -Fxq "Pkg.Revision = $ANDROID_NDK_VERSION" "$ANDROID_NDK_HOME/source.properties" &&
    "$ndk_clang" --version
}

if sdk_is_ready; then
  echo "Using installed Android SDK $ANDROID_API_LEVEL, build tools $ANDROID_BUILD_TOOLS and NDK $ANDROID_NDK_VERSION."
  exit 0
fi

cmdline_tools="$ANDROID_HOME/cmdline-tools/19.0"
sdkmanager_path="$cmdline_tools/bin/sdkmanager"
if [[ ! -x "$sdkmanager_path" ]]; then
  echo "Installing Android SDK command-line tools 19.0"
  download_dir=$(mktemp -d)
  trap 'rm -rf "$download_dir"' EXIT
  archive="$download_dir/commandlinetools.zip"
  curl --fail --show-error --silent --location --retry 3 --retry-all-errors \
    --connect-timeout 15 --max-time 120 --retry-max-time 240 --output "$archive" \
    https://dl.google.com/android/repository/commandlinetools-linux-13114758_latest.zip
  printf '%s  %s\n' 7ec965280a073311c339e571cd5de778b9975026cfcbe79f2b1cdcb1e15317ee "$archive" |
    sha256sum --check
  unzip -q "$archive" -d "$download_dir"
  mkdir -p "$ANDROID_HOME/cmdline-tools"
  rm -rf "$cmdline_tools"
  mv "$download_dir/cmdline-tools" "$cmdline_tools"
fi

for attempt in 1 2 3; do
  echo "::group::Install Android SDK $ANDROID_API_LEVEL, build tools $ANDROID_BUILD_TOOLS and NDK $ANDROID_NDK_VERSION (attempt $attempt/3)"
  # sdkmanager can leave a damaged archive or a partially unpacked package.
  rm -rf "$ANDROID_HOME/.temp" "$sdk_platform" "$build_tools" \
    "$ANDROID_HOME/platform-tools" "$ANDROID_NDK_HOME"
  if (set +o pipefail; yes | timeout 2m "$sdkmanager_path" --sdk_root="$ANDROID_HOME" --licenses) &&
    timeout 5m "$sdkmanager_path" --sdk_root="$ANDROID_HOME" --install \
      "platforms;android-$sdk_package" "build-tools;$ANDROID_BUILD_TOOLS" \
      "platform-tools" "ndk;$ANDROID_NDK_VERSION" &&
    sdk_is_ready; then
    echo "::endgroup::"
    exit 0
  fi
  echo "::endgroup::"
  echo "::warning::Android SDK installation or verification failed on attempt $attempt/3."
  if (( attempt < 3 )); then
    sleep "$((attempt * 10))"
  fi
done

echo "::error::Failed to install and verify the pinned Android SDK and NDK after 3 attempts. See the sdkmanager logs above."
exit 1
