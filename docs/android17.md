# Android 17 native integration

## Reproducible output overrides

`Dioxus.toml` uses `[application].android_main_activity` and
`android_manifest` to copy `android/MainActivity.kt` and the full
`android/AndroidManifest.xml` verbatim. These are not merge templates. The
manifest retains the generated Wry activity/library declarations, adds
`enableOnBackInvokedCallback="true"`, `POST_NOTIFICATIONS`, and
`POST_PROMOTED_NOTIFICATIONS`. It omits the generated `extractNativeLibs=true`:
AGP 9 rejects that explicit attribute during packaging. Native libraries use
AGP's packaging defaults instead.

All feature implementation is in separate files under
`android/src/main/kotlin/dev/dioxus/main`. The MainActivity integration is only
the `// --- android17 hooks begin/end ---` block: disable Wry's history-based
back handler and attach the bridge in `onWebViewCreate`. When combining with
other MainActivity work, retain that override value and call
`HkNativeBridge.attach(this, webView)` exactly once from the existing WebView
hook; preserve any other WebView setup.

`.github/scripts/build-android-apk.sh` copies `android/` with the project into
`target/android-release`, appends exactly one `[android]` table with compile
and target SDKs, and appends signing configuration. Do not add another
`[android]` table to the checked-in TOML. `[application].android_min_sdk_version`
is 24, matching the generated Gradle minimum of 24; otherwise dx's native
linker defaults to API 28 even though Gradle defaults to 24.

dx 0.7.10 has no regenerate-only/skip-assemble option in its build/bundle CLI;
`src/build/request.rs` calls `assemble` unconditionally after writing assets,
metadata and FFI files. The script therefore lets the first dx assembly fail
(its unpatched project lacks additional Kotlin sources and SDK support),
requires a freshly emitted ARM64 `libmain.so`, applies overrides, and runs a
second, authoritative `./gradlew --no-daemon assembleRelease`. It verifies the
signature, non-debuggable flag and ARM64-only ABI before publishing
`dist/hk-transit-arm64-v8a-release.apk`. The current signing certificate remains
the pre-existing build-copy debug keystore, not a production release key.

`android/apply-overrides.sh GENERATED_GRADLE_PROJECT` is idempotent. It copies
the additional Kotlin sources, unit tests and `hk-native.pro` (keeps the JS
entry points and native feature class names through R8). It patches:

- Root `build.gradle.kts`: AGP **9.1.1**, removing the generated Kotlin 2.0.20
  plugin classpath. AGP's built-in Kotlin compiler is **2.2.10** in the verified
  local dependency cache.
- App `build.gradle.kts`: remove `org.jetbrains.kotlin.android` and its old
  `kotlinOptions` block, retain Java 17 compatibility, pin build tools 37.0.0,
  use `compileSdk { version = release(37) { minorApiLevel = 0 } }`, and add
  JUnit/JSON test dependencies. Kotlin uses AGP's built-in integration.
- Wrapper properties: Gradle **9.3.1**, replacing generated 9.1.0.
- `gradle.properties`: remove obsolete generated BuildConfig/non-final-R
  switches and any unsupported-SDK suppression. No SDK suppression is needed
  in the final build.

The generated project root is
`target/android-release/target/dx/hk-transit-app/release/android/app`.
Do not manually edit generated files: dx rewrites them.

## SDK/toolchain verification

Verified release configuration: compile/target **37**, minimum **24**, SDK
package **platforms;android-37.0**, build tools **37.0.0**, NDK
**27.2.12479018**, Java **17**, dx **0.7.10**, ARM64 Rust target.

The initial experiment with generated AGP 8.7.0, `compileSdk=37`, and
`android.suppressUnsupportedCompileSdk=37` failed:

```text
Failed to find Platform SDK with path: platforms;android-37
```

The SDK actually installs into `platforms/android-37.0`. AGP 9.1.1's explicit
major/minor SDK DSL resolves it without symlinks or modified SDK metadata.
The [AGP 9.1 release notes](https://developer.android.com/build/releases/agp-9-1-0-release-notes)
state that 9.1.1 supports API 37.0; the generated AGP 8.7 officially supports
only API 35. The final API-37 release APK built successfully, so no API-36
fallback was needed. Platforms 36, 37.0 and 37.2 are installed locally; the
build deliberately uses 37.0, not 37.2.

```sh
export ANDROID_HOME="$HOME/android-sdk"
export ANDROID_NDK_HOME="$ANDROID_HOME/ndk/27.2.12479018"
export ANDROID_NDK_VERSION=27.2.12479018
export ANDROID_API_LEVEL=37 ANDROID_SDK_PLATFORM=37.0 ANDROID_BUILD_TOOLS=37.0.0
bash .github/scripts/install-android-sdk.sh
bash .github/scripts/build-android-apk.sh
```

The installer separates numeric API level from SDK package suffix; API 37
defaults to package 37.0. CI sets both explicitly. Maven Central returned 429s
locally; a **local-only**, uncommitted `~/.gradle/init.d/maven-mirror.gradle`
prepends `https://maven-central.storage-download.googleapis.com/maven2/` to
buildscript and project repositories. Google Maven is still required for AGP
and AndroidX. No machine-specific mirror is committed.

## Predictive back and JS contract

Generated `WryActivity.kt` exposes `onWebViewCreate(WebView)` and
`handleBackNavigation=true`; its `onKeyDown` consumes BACK with
`webView.goBack()` when browser history exists. MainActivity overrides the flag
to false, preventing that path from double-firing.

The `HkAndroid` JavaScript interface exposes:

```js
HkAndroid.setBackEnabled(stackDepth > 0);
window.addEventListener('hk-back', () => {
  // Pop exactly one application navigation level, then update enabled state.
});
```

The UI must call `setBackEnabled(stackDepth > 0)` on **every** navigation
change, including after handling `hk-back`. Default is disabled. On API 33+
`HkBackHandler` registers a platform `OnBackInvokedCallback` at
`PRIORITY_DEFAULT` only while enabled; disabling unregisters it so Android
can finish/predictively animate back to home. Below 33 an enabled
`OnBackPressedDispatcher` callback emits the same event. There is no synthetic
WebView history navigation and no predictive gesture-progress animation for
in-app transitions. Activity destruction removes the callback and bridge.

All JS interface calls are posted from the JS thread onto the main looper.
Only trusted bundled app content should run in this WebView: Android exposes
JavascriptInterface methods to all frames, so do not embed untrusted frames
or navigate the app WebView to arbitrary sites. This change does not wire the
Rust UI to these contracts.

## Pinned departure / Live Update contract

```js
HkAndroid.pinRoute(JSON.stringify({
  route: '1A', destination: 'Central', stop: 'Pier',
  departureEpochMs: Date.now() + 180000,
  windowMs: 900000 // optional; default 15 minutes
}));
HkAndroid.unpinRoute();
```

The UI must expose an explicit **釘選班次 / 取消釘選** control. Live Updates
never start without user action: only an explicit `HkAndroid.pinRoute(...)`
call (or its pending permission grant) starts a timer/notification. Launch,
receiver creation, and bridge attachment do not restore or auto-pin routes.

The notification's **取消釘選** action sends an explicit, immutable broadcast
PendingIntent to the non-exported `UnpinRouteReceiver`. It immediately cancels
the notification, removes the refresh Handler callback and emits
`window.dispatchEvent(new CustomEvent('hk-unpinned'))` into the attached WebView.
The UI must listen for `hk-unpinned` and clear its pinned state. JS unpin,
departure expiry, notification-permission loss or denial, and an invalid
pinRoute payload also emit this event; replacing
a pin does not. A pending pin permission result is discarded on unpin.
Listeners detach when their Activity is destroyed; if there is no active
WebView, there is no JS event delivery and no saved pin to restore on launch.

The notification stays ongoing (preventing ordinary swipe dismissal on older
Android versions) but always has the cancel action. Its delete PendingIntent
uses the same unpin receiver: whenever the OS does allow dismissal, including
swiping an ongoing notification on newer Android versions, it stops refreshing
instead of reappearing. Programmatic cancellation does not trigger Android's
delete PendingIntent; the notifier emits the event itself.

One pinned departure is supported; pinning replaces it, unpinning is
idempotent. Strings must be nonblank and at most 256 characters. JSON is
limited to 8192 characters. Departure must be an integer future epoch in
milliseconds within 24 hours; optional integer window must be 1 ms–24 hours.
Empty, malformed, missing, expired or invalid fields are rejected without
replacing the current pin (a warning is logged, no payload content). No JS
return value or success callback is provided.

On API 33+ the first valid pin lacking notification permission requests
`POST_NOTIFICATIONS`; after grant the latest pending pin is posted. Denial
does not post. Unpin cancels the pending pin as well as any notification.
Permission results are registered with the activity result registry and
unregistered on activity destruction.

The low-importance notification is ongoing, only alerts once, and uses a
countdown chronometer. Its launch intent reopens the app (not a route-specific
deep link yet). A main-thread Handler refreshes every 20 seconds or at
departure, whichever comes first, and clears on expiry. API 26+ also sets a
system timeout. The timer uses application context and survives activity
destruction, not process death; this is not a foreground service or durable
background scheduler. On API 24–25, process death can leave the notification
until dismissed/replaced because there is no system timeout there.

API 36+ uses `Notification.ProgressStyle`, a segment, tracker icon, elapsed
window progress (clamped 0–1000), `setRequestPromotedOngoing(true)`, and
`setShortCriticalText("N min")`. The manifest declares promoted-notification
permission, but promotion is a **request**, not a guarantee: system eligibility,
user settings, and device UI decide whether to promote it. Older releases use
`Notification.Builder.setProgress` and the same chronometer. Disabled
notifications or permission revocation stop the refresh loop gracefully.

Colours use the system dynamic `android.R.color.system_accent1_500` on API
31+, with a teal fallback. `javap` against **both android-37.0 and android-37.2**
verified real semantic APIs:

```text
Notification.SEMANTIC_STYLE_CAUTION / DANGER / INFO / SAFE / UNSPECIFIED
Notification.createSemanticStyleAnnotation(int)
Notification.ProgressStyle.Segment.setSemanticStyle(int)
Notification.ProgressStyle.Segment.getSemanticStyle()
```

The segment uses `SEMANTIC_STYLE_INFO` on API 37+. API 36's jar has
`Segment.setColor(int)` but no semantic methods, so the semantic call has a
separate API-37 guard; all ProgressStyle/promoted calls have API-36 guards.

## Handoff evaluation (not implemented)

`unzip -Z1` and `javap` of android-37.0/android.jar found actual `android.app`
APIs, also present in the inspected 37.2 jar:

```text
Activity.setHandoffEnabled(boolean, HandoffActivityParams)
Activity.isHandoffEnabled()
Activity.onHandoffActivityDataRequested(HandoffActivityDataRequestInfo)
HandoffActivityData.createWebHandoff(Uri)
HandoffActivityData.Builder(ComponentName)
  .setExtras(PersistableBundle).setFallbackUri(Uri).build()
HandoffActivityParams.Builder()
  .setAllowHandoffWithoutPackageInstalled(boolean).build()
HandoffActivityDataRequestInfo.isActiveRequest()
```

No matching Handoff-named classes appeared under `android.companion` in that
class-name search. API presence is not proof of device/account pairing,
transport availability or cross-device delivery; none was exercised.

A WebView app can potentially supply a route/stop/operator/direction snapshot
as serialisable state, plus a stable HTTPS fallback/deep link, through the
native Activity callback. A receiver must validate that state, restore its
navigation stack and refetch live arrivals (do not transfer stale ETA data).
The app currently lacks that route-resume/deep-link contract and a tested
cross-device setup. Native API access is feasible from this Activity, but
end-to-end Handoff is not established by this implementation.

## Checks and limitations

Rust checks: `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`,
and `cargo test`. Native parser tests cover valid/default/explicit windows,
empty/malformed payloads, missing/blank fields, invalid numeric types,
expired/distant departures and oversized input:

```sh
cd target/android-release/target/dx/hk-transit-app/release/android/app
./gradlew --no-daemon testDebugUnitTest
```

AGP 9 defaults to unit tests for the debug tested build type only;
`testReleaseUnitTest` does not exist by default. Override idempotence and
invalid-project rejection were also checked. APK badging and dexdump verify
SDK levels, ARM64 output and retained native bridge classes/methods. Native
back gestures, notification permission UX, countdown appearance and Handoff
are not device-tested or visually verified. No AVD is configured on this
machine; its installed emulator image is x86_64 whereas this artifact is
ARM64-only.
