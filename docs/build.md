# Build HK Transit

Run these commands from the repository root. CI uses Ubuntu 24.04, Rust
1.100.0, Node.js 22 and JDK 17.

## Rust and asset checks

On Ubuntu, install the native libraries needed by the desktop dependencies.

```sh
sudo apt-get update
sudo apt-get install -y libwebkit2gtk-4.1-dev libxdo-dev libayatana-appindicator3-dev
rustup toolchain install 1.100.0 --component rustfmt --component clippy
cargo +1.100.0 fmt --check
cargo +1.100.0 clippy --locked --all-targets -- -D warnings
cargo +1.100.0 test --locked
```

When the checkout includes asset tests, run them with Node.js 22.

```sh
node --test assets/*.test.cjs
```

## Build and install the Android release APK

Install JDK 17 and the Android SDK command-line tools. Set `JAVA_HOME` to your
JDK and `ANDROID_HOME` to your SDK directory, then install the pinned toolchain.

```sh
export ANDROID_HOME="$HOME/Android/Sdk"
export ANDROID_SDK_ROOT="$ANDROID_HOME"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/27.2.12479018"
export NDK_HOME="$ANDROID_NDK_HOME"
export PATH="$JAVA_HOME/bin:$ANDROID_HOME/cmdline-tools/latest/bin:$ANDROID_HOME/platform-tools:$PATH"
export RUSTUP_TOOLCHAIN=1.100.0

rustup toolchain install "$RUSTUP_TOOLCHAIN"
rustup target add aarch64-linux-android
sdkmanager --licenses
sdkmanager "platforms;android-35" "build-tools;34.0.0" "ndk;27.2.12479018" platform-tools
cargo install dioxus-cli --version 0.7.10 --locked

bash .github/scripts/build-android-apk.sh
adb install -r dist/hk-transit-arm64-v8a-release.apk
```

Connect an ARM64 Android device with USB debugging enabled, or use an ARM64
Android emulator. The script uses a debug keystore under
`target/android-release/` and checks that the resulting APK is signed,
non-debuggable and ARM64-only. Each fresh CI build generates a debug key.
Android requires the same certificate for in-place updates, so switching to a
build signed with a different key may require uninstalling the existing app
first, which removes its local data.

Download `hk-transit-android-arm64-v8a-release` from the workflow run's
Artifacts section and extract the APK before installing it. A pushed tag runs
the same checks and attaches the APK to the corresponding GitHub Release.
