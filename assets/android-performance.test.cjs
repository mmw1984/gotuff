const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { test } = require('node:test');

const css = readFileSync(`${__dirname}/main.css`, 'utf8');
const map = readFileSync(`${__dirname}/map.js`, 'utf8');
const app = readFileSync(`${__dirname}/../src/ui/app.rs`, 'utf8');
const nearby = readFileSync(`${__dirname}/../src/api/nearby.rs`, 'utf8');
const bridge = readFileSync(`${__dirname}/../android/src/main/kotlin/dev/dioxus/main/HkNativeBridge.kt`, 'utf8');
const preferences = readFileSync(`${__dirname}/../src/store/preferences.rs`, 'utf8');

test('low-power mode removes perpetual decorative animation without breaking search animationend state', () => {
  assert.match(css, /html\[data-perf="low"\] \.nearby-signal,/);
  assert.match(css, /html\[data-perf="low"\] \.live-bus-pulse \{/);
  assert.match(css, /html\[data-perf="low"\] \.search-screen\.search-fresh \{[\s\S]*?animation: search-open-no-motion 1ms !important;/);
  assert.match(css, /html\[data-perf="low"\] \.search-screen\.search-closing \{[\s\S]*?animation: search-close-no-motion 1ms !important;/);
});

test('live tracker sockets and interpolation suspend in the background', () => {
  assert.match(map, /window\.addEventListener\("hk-app-visibility"/);
  assert.match(map, /function suspendLiveBuses\(\)/);
  assert.match(map, /function resumeLiveBuses\(\)/);
  assert.match(map, /if \(liveSuspended \|\| !liveConfig/);
  assert.match(map, /frameNow - liveAnimationFrameTime < 33/);
  assert.match(map, /document\.documentElement\?\.dataset\?\.perf/);
});

test('settings persist animation, performance and thermal preferences', () => {
  assert.match(preferences, /pub search_animation: SearchAnimation/);
  assert.match(preferences, /pub performance_mode: PerformanceMode/);
  assert.match(preferences, /pub thermal_optimization: bool/);
  assert.match(app, /Screen::Settings/);
  assert.match(app, /fn SettingsSheet/);
  assert.match(app, /window\.__hkPerfConfig/);
  assert.match(app, /config\.performanceMode === 'on'/);
  assert.match(app, /config\.thermalOptimization !== false/);
  assert.match(app, /role: "switch",\s*aria_label: text\(lang, Text::ThermalOptimizationSetting\),\s*aria_checked: thermal_optimization\(\),/);
  assert.doesNotMatch(app, /aria_pressed: thermal_optimization\(\),/);
  assert.match(app, /rawHeadroom >= 0\.8/);
  assert.doesNotMatch(app, /headroom < 0\.5/);
  assert.match(bridge, /if \(headroom\.isNaN\(\)\) -1\.0/);
  assert.match(app, /Sheet gestures install document-level listeners/);
});

test('webview inspection is debug-only and Android reports foreground transitions', () => {
  assert.match(bridge, /if \(BuildConfig\.DEBUG\) WebView\.setWebContentsDebuggingEnabled\(true\)/);
  assert.match(bridge, /fun deviceMemoryGb\(\): Double/);
  assert.match(bridge, /fun thermalStatus\(\): Int/);
  assert.match(bridge, /fun thermalHeadroom\(\): Double/);
  assert.match(bridge, /OnThermalStatusChangedListener/);
  assert.match(map, /window\.HkAndroid\?\.deviceMemoryGb\?/);
  assert.match(map, /window\.HkAndroid\?\.thermalStatus\?/);
  assert.match(app, /window\.HkAndroid\?\.deviceMemoryGb\?/);
  assert.match(app, /window\.HkAndroid\?\.thermalStatus\?/);
  assert.match(app, /hk-thermal-status/);
  assert.match(bridge, /override fun onStop\(owner: LifecycleOwner\)[\s\S]*?emitAppVisibility\(false\)/);
  assert.match(bridge, /override fun onStart\(owner: LifecycleOwner\)[\s\S]*?emitAppVisibility\(true\)/);
});

test('startup defers non-home work and nearby ETA fanout is globally capped', () => {
  assert.match(app, /search-index-refresh/);
  assert.match(app, /Delay::new\(Duration::from_secs\(12\)\)\.await;/);
  assert.match(app, /never as a side effect of the\s*\/\/ user opening Search/);
  assert.match(app, /Delay::new\(Duration::from_secs\(4\)\)\.await;\s*api::journey::warm\(\);/);
  assert.match(nearby, /ETA_GLOBAL_IN_FLIGHT: usize = 6/);
  assert.match(nearby, /ETA_REQUEST_TIMEOUT: std::time::Duration/);
  assert.match(nearby, /schedule::service_window\(row, &stop\.stop\)/);
  assert.match(nearby, /gmb_service_minutes\(&etas, &service\)\.is_some\(\)\s*\|\|/);
  assert.doesNotMatch(nearby, /operator_timeout\(/);
  const acquisitions = nearby.match(/eta_slot\(\)\.await/g) || [];
  assert.ok(acquisitions.length >= 6, 'every operator ETA job should acquire the global slot');
});
