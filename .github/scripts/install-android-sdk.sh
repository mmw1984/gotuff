#!/usr/bin/env bash
set -euo pipefail

: "${ANDROID_HOME:?Set ANDROID_HOME to the SDK installation directory}"
: "${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME to the pinned NDK directory}"
: "${ANDROID_API_LEVEL:?Set ANDROID_API_LEVEL to the Android API level}"
: "${ANDROID_BUILD_TOOLS:?Set ANDROID_BUILD_TOOLS to the build-tools version}"
: "${ANDROID_NDK_VERSION:?Set ANDROID_NDK_VERSION to the NDK version}"

sdk_platform="$ANDROID_HOME/platforms/android-$ANDROID_API_LEVEL"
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

if ! sdkmanager_path=$(command -v sdkmanager); then
  echo "::error::Android SDK command-line tools (sdkmanager) are missing from PATH."
  exit 1
fi

mkdir -p "$ANDROID_HOME"
for attempt in 1 2 3; do
  echo "::group::Install Android SDK $ANDROID_API_LEVEL, build tools $ANDROID_BUILD_TOOLS and NDK $ANDROID_NDK_VERSION (attempt $attempt/3)"
  # sdkmanager can leave a damaged archive or a partially unpacked package.
  rm -rf "$ANDROID_HOME/.temp" "$sdk_platform" "$build_tools" \
    "$ANDROID_HOME/platform-tools" "$ANDROID_NDK_HOME"
  if (set +o pipefail; yes | timeout 2m "$sdkmanager_path" --sdk_root="$ANDROID_HOME" --licenses) &&
    timeout 5m "$sdkmanager_path" --sdk_root="$ANDROID_HOME" --install \
      "platforms;android-$ANDROID_API_LEVEL" "build-tools;$ANDROID_BUILD_TOOLS" \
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
