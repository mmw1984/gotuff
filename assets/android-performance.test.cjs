const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { test } = require('node:test');
const { runInNewContext } = require('node:vm');

const css = readFileSync(`${__dirname}/main.css`, 'utf8');
const map = readFileSync(`${__dirname}/map.js`, 'utf8');
const sheet = readFileSync(`${__dirname}/sheet-drag.js`, 'utf8');
const app = readFileSync(`${__dirname}/../src/ui/app.rs`, 'utf8');
const nearby = readFileSync(`${__dirname}/../src/api/nearby.rs`, 'utf8');
const bridge = readFileSync(`${__dirname}/../android/src/main/kotlin/dev/dioxus/main/HkNativeBridge.kt`, 'utf8');
const preferences = readFileSync(`${__dirname}/../src/store/preferences.rs`, 'utf8');
const dioxusConfig = readFileSync(`${__dirname}/../Dioxus.toml`, 'utf8');
const cargoToml = readFileSync(`${__dirname}/../Cargo.toml`, 'utf8');
const androidOverrides = readFileSync(`${__dirname}/../android/apply-overrides.sh`, 'utf8');
const androidManifest = readFileSync(`${__dirname}/../android/AndroidManifest.xml`, 'utf8');
const notifier = readFileSync(`${__dirname}/../android/src/main/kotlin/dev/dioxus/main/LiveUpdateNotifier.kt`, 'utf8');

test('home tram overlay cannot erase route detail geometry', () => {
  assert.match(app, /map::set_home_track\(&\[\], TRAM_LINE_COLOUR\)/);
  assert.match(app, /map::set_home_stops\(&\[\]\)/);
  assert.doesNotMatch(app, /map::set_track\(&\[\], TRAM_LINE_COLOUR\)/);
  assert.match(map, /hk-home-track/);
  assert.match(map, /hk-home-stops/);
  assert.match(map, /setHomeTrack\(lines, colour\)/);
  assert.match(map, /setHomeStops\(features\)/);
});

test('joint bus detail surfaces keep the diagonal Citybus blue and KMB red split', () => {
  assert.match(app, /route-arrival-card joint/);
  assert.match(app, /linear-gradient\(to bottom right, #0053B9 0%, #0053B9 49\.5%, #EE171F 50\.5%, #EE171F 100%\)/);
  assert.match(css, /\.result-number\.joint \{[\s\S]*?linear-gradient\(to bottom right, #0053b9 0%, #0053b9 49\.5%, #ee171f 50\.5%, #ee171f 100%\)/);
  assert.match(css, /\.route-arrival-card\.joint \.wrc-card \{[\s\S]*?background: #ee171f;/);
});

test('home keep-alive backing cannot time out before the route exit flips', () => {
  assert.doesNotMatch(app, /Delay::new\(Duration::from_millis\(650\)\)[\s\S]{0,120}MORPH_HOME_UNDER/);
  assert.match(css, /\.app-shell\.shell-has-cover-page\s*> \.home-overlay\.morph-under:not\(\.home-returning\) \{\s*visibility: hidden;\s*opacity: 0;/);
  assert.doesNotMatch(css, /\.app-shell:has\(> \.search-screen\.search-fresh\) > \.home-overlay/);
  assert.match(css, /search-under-route-fade 380ms/);
  assert.match(css, /data-route-geometry-state="loading"[\s\S]*route-map-loading-spin/);
  assert.match(css, /\.route-entry-preview-loading::before/);
  assert.match(css, /\.home-overlay\.morph-under \*:not\(\.eta-digit\)/);
  assert.match(css, /\.route-detail\[data-dismissed\],[\s\S]*?transition: transform 260ms cubic-bezier\(0\.215, 0\.61, 0\.355, 1\)/);
  assert.match(app, /hasExitMotion[\s\S]*setTimeout\(finish, hasExitMotion \? 620 : 40\)/);
});

test('route return keeps nearby ETAs warm across small GPS drift and forces WebGL redraws', () => {
  assert.match(app, /same_neighbourhood[\s\S]{0,180}haversine_distance\([\s\S]{0,120}\) <= 100\.0/);
  assert.match(map, /function kickRepaint\(\) \{[\s\S]*?map\.redraw\?\.\(\);[\s\S]*?map\.triggerRepaint\(\);/);
});

test('performance degradation is stepped and preserves search animationend state', () => {
  assert.match(css, /html\[data-perf="balanced"\] \.nearby-signal,/);
  assert.match(css, /html\[data-perf="balanced"\] \.live-bus-pulse \{/);
  assert.match(css, /html\[data-perf="low"\] \.search-screen\.search-fresh \{[\s\S]*?animation: search-open-reduced 180ms/);
  assert.match(css, /html\[data-perf="low"\] \.search-screen\.search-closing \{[\s\S]*?animation: search-close-reduced 160ms/);
  assert.match(css, /html\[data-perf="critical"\] \.search-screen\.search-fresh \{[\s\S]*?animation: search-open-no-motion 1ms !important;/);
  assert.match(css, /html\[data-perf="critical"\] \.search-screen\.search-closing \{[\s\S]*?animation: search-close-no-motion 1ms !important;/);
  assert.match(css, /:is\(html\[data-perf="low"\], html\[data-perf="critical"\]\) \.nearby-signal,/);
  const lowOpen = css.indexOf('html[data-perf="low"] .search-screen.search-fresh {');
  const reducedOverride = css.indexOf('@media (prefers-reduced-motion: reduce) {\n  html[data-perf="low"] .search-screen.search-fresh');
  assert.ok(reducedOverride > lowOpen, 'reduced-motion no-motion override must come after low-tier motion');
});

test('live tracker sockets and interpolation suspend in the background', () => {
  assert.match(map, /window\.addEventListener\("hk-app-visibility"/);
  assert.match(map, /function suspendLiveBuses\(\)/);
  assert.match(map, /function resumeLiveBuses\(\)/);
  assert.match(map, /if \(liveSuspended \|\| !liveConfig/);
  assert.match(map, /if \(tier >= 2\) return 66;/);
  assert.match(map, /if \(tier >= 2\) return 66;\n    return 33;/);
  assert.match(map, /frameNow - liveAnimationFrameTime < frameInterval/);
  assert.match(map, /document\.documentElement\?\.dataset\?\.perfTier/);
  assert.match(map, /function livePositionVisible\(position\)/);
  assert.match(map, /!livePositionVisible\(position\)/);
  assert.match(map, /element\._liveArcDegrees !== degrees/);
  assert.match(map, /etaVehicleSignature/);
  assert.match(map, /existing\.last_seen_timestamp = Number\.isFinite\(published\) \? published : now/);
  assert.match(map, /scheduleShellRepaintKicks\(\);/);
  assert.match(map, /map\.addSource\("hk-route",[\s\S]*?maxzoom: 15/);
  assert.match(map, /map\.addSource\("hk-journey-ride",[\s\S]*?maxzoom: 15/);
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
  assert.match(app, /thresholdAt\(1, 0\.45\)/);
  assert.match(app, /thresholdAt\(2, 0\.65\)/);
  assert.match(app, /thresholdAt\(3, 0\.85\)/);
  assert.match(app, /rawHeadroom >= lightHeadroom/);
  assert.match(app, /rawHeadroom >= moderateHeadroom/);
  assert.match(app, /rawHeadroom >= severeHeadroom/);
  assert.match(app, /cpuHeadroom/);
  assert.match(app, /gpuHeadroom/);
  assert.match(app, /__hkPerfTierController/);
  assert.match(app, /__hkLongTaskObserver/);
  assert.match(app, /\['longtask', 'long-animation-frame'\]/);
  assert.match(app, /entryTypes: frameEntryTypes/);
  assert.match(app, /entry\.startTime < itemEnd && entryEnd > item\.start/);
  assert.match(app, /Math\.min\(3, baseTier \+ framePressureTier\)/);
  assert.match(bridge, /fun thermalThresholds\(\): String/);
  assert.match(bridge, /OnThermalHeadroomChangedListener/);
  assert.match(bridge, /SystemHealthManager/);
  assert.match(app, /const tiers = \['high', 'balanced', 'low', 'critical'\]/);
  assert.doesNotMatch(app, /headroom < 0\.5/);
  assert.match(bridge, /if \(headroom\.isNaN\(\)\) -1\.0/);
  assert.match(app, /Sheet gestures install document-level listeners/);
  assert.match(app, /hk-perf-state/);
  assert.match(app, /PERFORMANCE_TIER_STATE/);
  assert.match(app, /PerformanceStatusSetting/);
  assert.match(app, /performance_status_summary\(lang\)/);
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

test('android builds always target Android 17 API 37', () => {
  assert.match(dioxusConfig, /\[android\]\s*compile_sdk = 37\s*target_sdk = 37/);
  assert.match(androidOverrides, /release\(37\)/);
  assert.match(androidOverrides, /targetSdk = 37/);
});

test('Android installs the range interceptor after Wry initializes its client', () => {
  assert.match(bridge, /webView\.post\s*\{\s*try\s*\{\s*val delegate = webView\.webViewClient\s*webView\.webViewClient = RangeAssetWebViewClient\(activity, delegate\)\s*bridge\.nativeRangeHttpEnabled = true/);
});


test('android asset ranges handle suffix ranges without leaking descriptors', () => {
  assert.match(bridge, /var suffixLength: Long\? = null/);
  assert.match(bridge, /if \(rawStart\.isEmpty\(\)\) [\s\S]*?suffixLength = suffix/);
  assert.match(bridge, /offset = \(total - suffix\)\.coerceAtLeast\(0L\)/);
  assert.match(bridge, /length = minOf\(suffix, total\)/);
  assert.match(bridge, /catch \(error: Throwable\) [\s\S]*?opened\.close\(\)[\s\S]*?throw error/);
  assert.match(bridge, /catch \(error: Throwable\) [\s\S]*?afd\.close\(\)[\s\S]*?throw error/);
});

test('pinned departure notifications restore after reboot and follow the app language', () => {
  assert.match(androidManifest, /RECEIVE_BOOT_COMPLETED/);
  assert.match(androidManifest, /BootReceiver[\s\S]*?BOOT_COMPLETED/);
  assert.match(bridge, /notifier\.refreshNow\(\)/);
  assert.match(app, /"lang": match lang \{[\s\S]*?Lang::En => "en"/);
  assert.match(notifier, /formatEtaLabel\(remaining, route\.lang\)/);
  assert.match(notifier, /if \(route\.lang == "en"\) "Unpin departure" else "取消釘選"/);
  assert.match(notifier, /return "而家"/);
});

test('a rejected Android range fetch falls back to the native byte reader', async () => {
  const window = { addEventListener() {} };
  const requests = [];
  const fetch = async (url) => {
    requests.push(url);
    if (requests.length === 1) {
      return { ok: true, arrayBuffer: async () => Uint8Array.of(1).buffer };
    }
    throw new TypeError('Failed to fetch');
  };
  runInNewContext(
    map.replace('window.hkMap = {', 'window.createRange = createNativeAssetRange; window.hkMap = {'),
    { window, fetch, atob, document: { documentElement: {} }, MutationObserver: class { observe() {} } },
  );
  const reads = [];
  const read = window.createRange({
    hasNativeRangeHttp: () => true,
    readAssetRange: (...args) => { reads.push(args); return 'Ag=='; },
  });
  assert.deepEqual([...new Uint8Array(await read('/tiles.pmtiles', 7, 1))], [1]);
  assert.deepEqual(reads, []);
  assert.deepEqual([...new Uint8Array(await read('/tiles.pmtiles', 8, 1))], [2]);
  assert.deepEqual([...new Uint8Array(await read('/tiles.pmtiles', 9, 1))], [2]);
  assert.deepEqual(requests, [
    'https://hk-local.asset/tiles.pmtiles?o=7&l=1',
    'https://hk-local.asset/tiles.pmtiles?o=8&l=1',
  ]);
  assert.deepEqual(reads, [['tiles.pmtiles', 8, 1], ['tiles.pmtiles', 9, 1]]);
});

test('startup defers non-home work and nearby ETA fanout is globally capped', () => {
  assert.match(app, /search-index-refresh/);
  assert.match(app, /Delay::new\(Duration::from_secs\(12\)\)\.await;/);
  assert.match(app, /never as a side effect of the\s*\/\/ user opening Search/);
  assert.match(app, /Delay::new\(Duration::from_secs\(4\)\)\.await;\s*api::journey::warm\(\);/);
  assert.match(nearby, /ETA_GLOBAL_IN_FLIGHT: usize = 6/);
  assert.match(nearby, /ETA_REQUEST_TIMEOUT: std::time::Duration/);
  assert.match(nearby, /schedule::service_window\(row, &stop\.stop\)/);
  assert.match(app, /should_commit_location/);
  assert.match(app, /haversine_distance\(slat, slon, lat, lon\) > 50\.0/);
  assert.match(app, /matches!\(\*screen\.peek\(\), Screen::Favourites\)[\s\S]*?favourite_revision \+= 1/);
  assert.match(app, /"location-denied" \| "location-unavailable" =>[\s\S]*?last_device_location_commit = None/);
  assert.match(app, /detail\.error === "permission_denied"[\s\S]*?"location-unavailable"/);
  assert.match(app, /walk_arrival_state\(\*arrived\.peek\(\), to_destination, fix\.accuracy\)/);
  assert.match(app, /accuracy <= WALK_ARRIVAL_RADIUS_M/);
  assert.match(bridge, /else if \(!anyWatchProviderEnabled\(\)\) [\s\S]*?emitLocationError\("unavailable"\)/);
  assert.match(bridge, /override fun onProviderDisabled\(provider: String\)[\s\S]*?emitLocationError\("unavailable"\)/);
  assert.match(app, /if rerouting\(\) \|\| fix\.unavailable \|\| fix\.denied/);
  assert.ok(
    app.indexOf('} else if fix.unavailable {') < app.indexOf('} else if off_route() {'),
    'location unavailable must take priority over a stale off-route card',
  );
  assert.match(nearby, /gmb_service_minutes\(&etas, &service\)\.is_some\(\)\s*\|\|/);
  assert.doesNotMatch(nearby, /operator_timeout\(/);
  const acquisitions = nearby.match(/eta_slot\(\)\.await/g) || [];
  assert.ok(acquisitions.length >= 6, 'every operator ETA job should acquire the global slot');
});


test('startup and idle loops avoid repeated expensive work', () => {
  assert.match(app, /static APP_CSS: LazyLock<String>/);
  assert.match(app, /fn AppStyle\(\) -> Element/);
  assert.match(app, /use_signal\(\|\| Arc::<\[api::search::SearchRoute\]>::from\(Vec::new\(\)\)\)/);
  assert.match(app, /Delay::new\(Duration::from_millis\(300\)\)\.await;\s*if search_routes\.peek\(\)\.is_empty\(\) \{\s*search_routes\.set\(api::search::bundled_index\(\)\);/);
  assert.match(app, /font-display: swap/);
  assert.doesNotMatch(map, /\.observe\(document\.documentElement, \{ childList: true, subtree: true, attributes: true/);
  assert.match(map, /shellObserver\.observe\(shell, \{\s*childList: true,\s*subtree: true,\s*attributes: true/);
  assert.match(app, /A network fetch already in flight when Home was hidden is[\s\S]*?break;/);
  const nearbyLoop = app.split('nearby_refresh_task.set(Some(spawn(async move {')[1].split('})));')[0];
  assert.equal((nearbyLoop.match(/nearby_rows\.set\(api::nearby::with_live_departures\(&bundled, &batches\)\)/g) || []).length, 1);
  assert.match(cargoToml, /opt-level = 3/);
});

test('animation paint work uses direct state classes and row containment', () => {
  assert.doesNotMatch(css, /:has\(/);
  assert.match(map, /shellStateClasses/);
  assert.match(map, /shell\.classList\.toggle\(className, !!shell\.querySelector\(selector\)\)/);
  assert.match(map, /screen\.classList\.toggle\("search-has-letters"/);
  assert.match(css, /body\.morph-closing[\s\S]*?backdrop-filter: none;/);
  assert.match(css, /\.nearby-row \{\s*position: relative;\s*content-visibility: auto;\s*contain-intrinsic-size: auto 136px;/);
  assert.match(css, /\.route-result \{\s*content-visibility: auto;\s*contain-intrinsic-size: auto 90px;/);
  assert.match(app, /fn RouteTimelineStop\(/);
  assert.match(app, /fn PickDestinationScreen\(/);
});

test('web runtime avoids invalid font and map paint resources', () => {
  assert.doesNotMatch(css, /@font-face/);
  assert.match(app, /asset!\("\/assets\/fonts\/Geist-Variable\.woff2"\)/);
  assert.doesNotMatch(map, /fill-outline-opacity/);
  assert.match(map, /id: "hk-nav-accuracy-outline"[\s\S]*"line-opacity": 0\.3/);
});

test('bundled route shapes use O(1) route-geom.bin with pre-projected stops and no runtime roadnet', () => {
  const shape = readFileSync(`${__dirname}/../src/api/shape.rs`, 'utf8');
  assert.match(shape, /include_bytes!\("\.\.\/\.\.\/data\/route-geom\.bin"\)/);
  assert.match(app, /let bundled_route = match &route/);
  assert.doesNotMatch(app, /api::roadnet::estimate_path/);
  assert.match(map, /Number\.isFinite\(feature\?\.properties\?\.distanceAlong\)/);
  assert.match(bridge, /class RangeAssetWebViewClient/);
  assert.match(bridge, /fun hasNativeRangeHttp\(\): Boolean/);
});

test('road geometry replaces route stops and camera fit in one bridge commit', () => {
  assert.match(map, /setRouteStopsFit\(coordinates, colour, features, focus, provisional = false\)/);
  assert.match(map, /rawStops = featureCollection\(features \|\| \[\]\);[\s\S]{0,360}applyStops\(\);\s*if \(loaded\)/);
  assert.match(map, /if \(\(wide \|\| focus \|\| !selectedStop\) && !passiveCameraBlocked\(\)\) \{[\s\S]*?queueFit\(coordinates, focus, "layout", true\);/);
  assert.doesNotMatch(app, /document\.documentElement\.dataset\.morphDone = "";\s*const m = window\.__hkMorphStack/);
  assert.match(app, /map::set_route_stops_fit\(\s*&coordinates,\s*&colour,\s*&map_stops,\s*focus,\s*provisional,?\s*\);/);
  assert.doesNotMatch(app, /map::set_route\(&coordinates, &colour, false\);\s*map::fit_route_wide\(&coordinates\);/);
});

test('android key back is owned by the app back handler instead of wry history navigation', () => {
  const mainActivity = readFileSync(`${__dirname}/../android/MainActivity.kt`, 'utf8');
  assert.match(mainActivity, /override val handleBackNavigation: Boolean\s*get\(\) = false/);
  assert.doesNotMatch(mainActivity, /handleBackNavigation[\s\S]{0,120}handlesBack != true/);
  assert.match(app, /kind: "native-back"/);
  assert.match(map, /hk-back-stepped/);
  assert.match(map, /commitNativeBack[\s\S]*route-detail[\s\S]*journey-screen[\s\S]*return/);
  assert.match(map, /nativeDetailBack = true/);
  assert.match(map, /popstate[\s\S]*!nativeDetailBack[\s\S]*commitBack/);
  assert.match(map, /if \(progress <= 0 && !backSearchShell\) return;/);
  assert.match(sheet, /inlineOffset\(f\.sheet\)[\s\S]*inlineOffset\(sheet\)/);
  assert.match(sheet, /transition[\s\S]*transform \$\{duration\}ms \$\{easeOutCubic\}[\s\S]*important/);
  assert.match(sheet, /f\.motionActive && sheet[\s\S]*getComputedStyle\(sheet\)\.transform/);
  const clearParts = sheet.match(/const clearParts = \(f\) => \{([\s\S]*?)\n    \};/)?.[1] || '';
  assert.ok(clearParts, 'missing clearParts');
  assert.doesNotMatch(clearParts, /style\.visibility = ""/, 'clearing inline visibility re-hides the returning sheet before Home flips back in');
  assert.match(css, /\.home-overlay\.home-returning \.nearby-sheet/);
  assert.match(app, /transitionend[\s\S]*propertyName === "transform"/);
  assert.match(sheet, /dispatchEvent\(new Event\("hk-morph-close-done"\)\)/);
  assert.match(sheet, /__hkMorphCloseFrame = requestAnimationFrame\(writeFrame\);\s*return true;/);
  assert.match(app, /hk-morph-close-done/);
  assert.match(app, /let _ = evaluation\.recv::<MapEvent>\(\)\.await;/);
  assert.match(app, /fn pop_route_stop[\s\S]*hk-back-stepped/);
  assert.match(app, /addEventListener\("hk-back-stepped"[\s\S]*__hkNativeBackPending = false/);
});

test('returning from ETA/route to Home never resizes map-root or flashes WebGL canvas opacity', () => {
  const mapRootRule = css.match(/\.map-root\s*\{[\s\S]*?\}/)?.[0] || '';
  assert.ok(mapRootRule, 'missing .map-root rule');
  assert.doesNotMatch(mapRootRule, /padding-bottom:\s*var\(--nearby-sheet-radius/);
  assert.doesNotMatch(map, /canvas\.style\.opacity\s*=\s*"0\.999"/);
  assert.match(map, /preserveDrawingBuffer:\s*true/);
  assert.match(map, /Math\.min\(window\.devicePixelRatio \|\| 1, tier >= 3 \? 1 : tier >= 2 \? 1\.5 : 2\)/);
  assert.match(map, /pauseLiveBusesForTransition\(\);/);
  assert.match(map, /liveTransitionSuspended/);
  assert.match(map, /canvas\.clientWidth !== container\.clientWidth/);
  assert.match(map, /hk-journey-walk[^\n]*setData\(EMPTY\);[\s\S]{0,320}kickRepaint\(\);/);
  assert.match(map, /repaintKickTimers = \[40, 250, 900\]\.map/);
});
