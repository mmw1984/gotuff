const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { test } = require('node:test');
const { runInNewContext } = require('node:vm');

const css = readFileSync(`${__dirname}/main.css`, 'utf8');
const app = readFileSync(`${__dirname}/../src/ui/app.rs`, 'utf8');
const map = readFileSync(`${__dirname}/map.js`, 'utf8');

test('press feedback uses one control scale and one large-row scale', () => {
  const blocks = [...css.matchAll(/([^{}]+:active[^{}]*)\{([^{}]*scale\([^)]+\)[^{}]*)\}/g)];
  assert.ok(blocks.length >= 10, 'expected pressed controls to scale');

  for (const [, selectors, body] of blocks) {
    const scale = body.match(/scale\(([^)]+)\)/)?.[1];
    if (selectors.includes('row') || selectors.includes('card-main') || selectors.includes('favourite-card')) {
      assert.equal(scale, '0.985', `${selectors} should keep the large-row press scale`);
    } else {
      assert.equal(scale, '0.96', `${selectors} should use the control press scale`);
    }
  }
});

test('compositing hints never name layout-only inset', () => {
  assert.doesNotMatch(css, /will-change:\s*inset\b/);
});

test('search morph fills preserve gradient, rounded corners, and shadow; keypad press stays composited', () => {
  const keyframes = new Map();
  for (const match of css.matchAll(/@keyframes\s+([\w-]+)\s*\{/g)) {
    let depth = 1;
    let end = match.index + match[0].length;
    while (depth && end < css.length) {
      if (css[end] === '{') depth += 1;
      if (css[end] === '}') depth -= 1;
      end += 1;
    }
    keyframes.set(match[1], css.slice(match.index + match[0].length, end - 1));
  }
  for (const name of [
    'search-pill-fill-open',
    'search-pill-fill-close',
    'search-b-bubble-open-inset',
    'search-b-bubble-close-inset',
  ]) {
    const body = keyframes.get(name);
    assert.ok(body, `missing @keyframes ${name}`);
    assert.match(body, /\binset\s*:/, `${name} must animate inset so gradient fills the morphing rect`);
    assert.match(body, /\bborder-radius\s*:/, `${name} must animate border-radius so corners stay rounded`);
    assert.match(body, /\bbox-shadow\s*:/, `${name} must animate box-shadow so the pill/bubble shadow stays visible`);
  }
  assert.match(css, /\.search-keypad-fill \{\s*animation: search-b-bubble-open-inset/);
  assert.match(css, /\.search-keypad-fill \{\s*animation: search-b-bubble-close-inset/);
  const keypadHit = keyframes.get('keypad-key-hit');
  assert.ok(keypadHit);
  assert.doesNotMatch(keypadHit, /^\s*(inset|border-radius|box-shadow|background(?:-color)?)\s*:/m);
  assert.match(css, /\.route-keypad button::before \{[^}]*opacity: 0/);
  assert.match(css, /\.route-keypad button:active::before \{\s*animation: keypad-key-hit-fill/);
});

test('prewarmed Search does not hide the Home search pill', () => {
  const mapping = map.match(/"shell-has-search":\s*"([^"]+)"/);
  assert.ok(mapping);
  assert.match(mapping[1], /:not\(\.search-prewarm\)/);
});

test('earlier timeline stops stay mounted for the collapse animation', () => {
  const block = app.match(/timeline-earlier-in[\s\S]{0,600}?route_stops\.iter\(\)/);
  assert.ok(block);
  assert.doesNotMatch(block[0], /if earlier_expanded\(\) \{/);
});

test('MTR exit markers release will-change after their entrance', () => {
  const factory = map.match(/function mtrExitMarkerElement\(exit\) \{[\s\S]*?function updateMtrExitMarkers/);
  assert.ok(factory);
  assert.match(factory[0], /animationend", finishIn/);
  assert.match(factory[0], /inner\.style\.willChange = ""/);
  assert.match(factory[0], /inner\.style\.opacity = "1"/);
});

test('ETA digit flips do not stay composited after finishing', () => {
  const block = css.match(/\.eta-digit \{([^}]*)\}/);
  assert.ok(block);
  assert.match(block[1], /animation:\s*eta-digit-flip[^;]*\sbackwards;/);
  assert.doesNotMatch(block[1], /both;/);
  assert.doesNotMatch(block[1], /transform-style/);
});

test('route result press feedback does not interpolate box shadows', () => {
  const block = css.match(/html\[data-route-design="unified"\] \.route-result \{([^}]*)\}/);
  assert.ok(block);
  const transition = block[1].match(/transition:([^;]+);/)?.[1] ?? '';
  assert.match(transition, /transform/);
  assert.doesNotMatch(transition, /box-shadow/);
});

test('Search prewarm is re-armed after each closing animation', () => {
  assert.match(app, /"search-closed" => \{\s*\*SEARCH_CLOSING\.write\(\) = false;\s*\/\/ The first open consumes[\s\S]*?warm_search\.set\(None\);/);
  assert.match(app, /else if prewarm \{\s*"search-screen search-prewarm"/);
  const prewarm = css.match(/\.search-prewarm \{([^}]*)\}/);
  assert.ok(prewarm);
  assert.match(prewarm[1], /opacity:\s*0\.001/);
  assert.doesNotMatch(prewarm[1], /^\s*visibility:\s*hidden/m);
});

test('Search sends only its own opening and closing animation completions to Rust', () => {
  const listener = app.match(/document\.addEventListener\("animationend", \(event\) => \{[^]*?\}, true\);/);
  assert.ok(listener);
  assert.doesNotMatch(app, /onanimationend: move \|event\| match event\.animation_name\(\)/);
  let end;
  const sent = [];
  runInNewContext(listener[0], {
    document: { addEventListener: (_, callback) => { end = callback; } },
    dioxus: { send: message => sent.push(message.kind) },
  });
  const event = (animationName, state) => ({
    animationName,
    target: { closest: () => state && { classList: { contains: value => value === state } } },
  });
  end(event('morph-open', 'search-under'));
  end(event('search-b-shell-rise', null));
  end(event('search-b-shell-rise', 'search-closing'));
  end(event('search-b-shell-rise', 'search-fresh'));
  end(event('search-close-reduced', 'search-closing'));
  assert.deepEqual(sent, ['search-opened', 'search-closed']);
});

test('the search animation setting moves one persistent selection pill', () => {
  assert.match(app, /class: "settings-segments settings-search-segments",\s*"data-selection":[^\n]+\s*span \{ class: "settings-selection-pill", aria_hidden: "true" \}/);
  assert.match(css, /\.settings-selection-pill \{[^}]*transition: transform 200ms var\(--search-morph-curve\)/);
  assert.match(css, /\[data-selection="b"\] \.settings-selection-pill \{\s*transform: translateX\(calc\(100% \+ var\(--segment-gap\)\)\)/);
  assert.match(css, /html\[data-perf="low"\] \.settings-selection-pill \{\s*transition-duration: 120ms/);
  assert.match(css, /html\[data-perf="critical"\] \.settings-selection-pill \{\s*transition: none/);
  assert.match(css, /@media \(prefers-reduced-motion: reduce\) \{\s*html \.settings-selection-pill \{\s*transition: none !important/);
});

test('walk navigation progress animates on the compositor', () => {
  const rule = css.split('\n.walk-nav-progress::before {')[1]?.split('}')[0];
  assert.ok(rule, 'missing walk progress rule');
  assert.match(rule, /width: 100%;/);
  assert.match(rule, /transform: scaleX\(var\(--progress, 0\)\);/);
  assert.match(rule, /transition: transform 200ms linear;/);
  assert.doesNotMatch(rule, /transition: width/);
  assert.match(app, /style: "--progress: \{progress:\.4\}",/);
});

test('route map redraws only stops belonging to the current route selection', () => {
  assert.match(app, /route_stops_selection\.set\(None\);\s*\n\s*route_stops\.set\(None\);/);
  assert.match(app, /route_stops_selection\.set\(Some\(route\.clone\(\)\)\);\s*\n\s*route_stops\.set\(Some\(result\)\);/);
  const mapEffect = app.match(/use_effect\(use_reactive!\(\|\(\s*route_for_map,[\s\S]*?route_stops_selection,[\s\S]*?\)\| \{[\s\S]*?if route_stops_selection\(\)\.as_ref\(\) != Some\(&route_for_map\)/);
  assert.ok(mapEffect, 'map effect must subscribe to route_stops and reject stale selections');
  assert.match(app, /match bundled_route_stops\(&route\) \{\s*Some\(stops\) => Ok\(stops\),\s*None => match load_route_stops\(&route\)/);
});

test('Route and Journey loading yield a frame, then precise Search geometry waits for entrance', async () => {
  const paintGate = app.match(/async fn wait_for_navigation_paint\(\) \{[\s\S]*?r#"([^]*?)"#,/);
  assert.ok(paintGate, 'the route and journey paint gate must exist');
  assert.match(app, /wait_for_navigation_paint\(\)\.await;\s*let result = match bundled_route_stops\(&route\)/);
  assert.match(app, /wait_for_navigation_paint\(\)\.await;\s*api::journey::plan\(origin, destination, use_cloud\)/);
  const frames = [];
  let fallback;
  let ready = false;
  const afterFrame = runInNewContext(`(async () => { ${paintGate[1]} })()`, {
    requestAnimationFrame: (callback) => frames.push(callback),
    setTimeout: (callback) => (fallback = callback),
    clearTimeout: () => { fallback = undefined; },
  }).then(() => { ready = true; });
  frames.shift()();
  await Promise.resolve();
  assert.equal(ready, false);
  frames.shift()();
  await afterFrame;
  assert.equal(fallback, undefined);

  const geometry = app.match(/if returns_to_search && !is_tram \{\s*map::set_route\(&fallback, &colour, true\);\s*\}\s*let task = spawn\(async move \{\s*if returns_to_search \{[\s\S]*?r#"([^]*?)"#,[\s\S]*?let bundled_route/);
  assert.ok(geometry, 'only the refined geometry waits; the provisional line can render');
  const runGeometryGate = (animations) => runInNewContext(`(async () => { ${geometry[1]} })()`, {
    document: { querySelector: () => ({ getAnimations: () => animations }) },
    setTimeout: () => 0,
  });
  assert.equal(await runGeometryGate([]), true);
  let finish;
  const finished = new Promise((resolve) => { finish = resolve; });
  let refined = false;
  const afterEntrance = runGeometryGate([{ animationName: 'morph-open', finished }]).then(() => { refined = true; });
  await Promise.resolve();
  assert.equal(refined, false);
  finish();
  await afterEntrance;
  assert.equal(refined, true);
  assert.match(geometry[1], /setTimeout\(resolve, 700\)/);
});

test('route back into Search keeps opaque backing and moves only transform and opacity', () => {
  assert.match(css, /body\.nav-exiting-search \.search-screen\.search-under \{\s*visibility: visible !important;/);
  assert.doesNotMatch(css, /body\.morph-closing\.nav-exiting-search \.search-screen\.search-under/);
  assert.match(app, /const routeSearchReturn = window\.__hkPrepareRouteSearchReturn\?\.\(el\);\s*el.setAttribute\("\{attr\}"/);
  assert.match(app, /if \(routeSearchReturn\) \{\{[\s\S]*parseFloat\(shellStyle.getPropertyValue\("--route-search-duration"\)\)[\s\S]*kind: waitMs > 20 \? "wait" : "now"/);
  assert.match(app, /if \(exit\) await Promise.race\(\[exit.finished.catch/);
  assert.match(app, /else await timeout;/);
  assert.match(css, /\.route-search-return > \.search-screen\.search-under \{\s*background: #fff;\s*visibility: visible;/);
  assert.match(css, /opacity: var\(--route-search-progress\);\s*transform: scale\(calc\(0\.97 \+ 0\.03 \* var\(--route-search-progress\)\)\)/);
  assert.match(css, /opacity: calc\(1 - var\(--route-search-progress\)\);\s*transform: translateY\(calc\(var\(--route-sheet-compact\) \* 0\.55 \* var\(--route-search-progress\)\)\)/);
  assert.match(css, /@media \(prefers-reduced-motion: reduce\) \{\s*\.app-shell\.route-search-return \{\s*--route-search-duration: 0ms;/);
  const map = readFileSync(`${__dirname}/map.js`, 'utf8');
  assert.match(map, /panel\.style\.setProperty\("transition", `transform \$\{duration\} \$\{ease\}, opacity \$\{duration\} \$\{ease\}`, "important"\)/);
  assert.match(map, /panel\.style\.setProperty\("opacity", "0", "important"\)/);
  const sheet = readFileSync(`${__dirname}/sheet-drag.js`, 'utf8');
  assert.match(sheet, /entry\.timeout = setTimeout\(/);
  assert.match(sheet, /clearTimeout\(entry\.timeout\)/);
});

test('home route exits reveal the retained Home before starting the slide', () => {
  assert.match(app, /let morph_close = morph_target != "route"\s*\|\| \(!home_landing && !matches!\(peek_next, Screen::Search\(_\)\)\);/);
  assert.match(app, /home_under && NAV_EXITING\(\) && !matches!\(displayed, Screen::Route\(_\)\)/);
  assert.match(app, /const homeRoute = \{home_landing\} && "\{morph_target\}" === "route";\s*if \(homeRoute\) el\?\.setAttribute\("data-return-home", ""\);/);
  assert.match(app, /__hkMorphFlipCancel\(\{home_landing\} && !homeRoute \? "hold" : undefined\)/);
  assert.match(css, /\.route-detail\[data-dismissed\],[\s\S]*?animation: none;[\s\S]*?transform: translateY\(105%\) !important;/);
  assert.match(css, /\.app-shell\.shell-has-dismissed-route > \.map-tool\.close,[\s\S]*animation: none;/);
  const sheetDrag = readFileSync(`${__dirname}/sheet-drag.js`, 'utf8');
  assert.match(sheetDrag, /rec\.holding = false;\s*window\.__hkMorphFlipCancel\(\);/);
  assert.match(sheetDrag, /window\.addEventListener\(\s*"animationend",[\s\S]*?routeEntry[\s\S]*?completeMorphAnimation\(event\);[\s\S]*?stopPropagation[\s\S]*?\.eta-digit, \.map-pin-pop, \.wrc-card, \.live-source-chip, \.route-map-label, \.route-map-tools, \.map-tool\.close[\s\S]*?stopPropagation/);
  assert.match(css, /:is\(html\[data-perf="low"\], html\[data-perf="critical"\]\) \.eta-digit,[\s\S]*?\.map-pin-pop \{\s*animation: none !important;/);
  assert.match(css, /\.timeline-stop \{\s*position: relative;\s*content-visibility: auto;/);
  assert.match(app, /use_signal\(\|\| 12_usize\)[\s\S]*?Duration::from_millis\(650\)[\s\S]*?saturating_add\(12\)/);
  assert.match(sheetDrag, /function|const currentSheetOffset/);
  assert.match(sheetDrag, /const from = currentSheetOffset\(f\);/);
  assert.doesNotMatch(sheetDrag, /rec\.holding = false;\s*requestAnimationFrame\(\(\) => window\.__hkMorphFlipCancel\(\)\);/);
});

test('home route returns restore the pre-route camera during the exit', () => {
  const map = readFileSync(`${__dirname}/map.js`, 'utf8');
  const sheet = readFileSync(`${__dirname}/sheet-drag.js`, 'utf8');
  assert.match(map, /let homeCameraBeforeRoute = null;/);
  assert.match(map, /function captureHomeCamera\(\) \{[\s\S]*center: map\.getCenter\(\)[\s\S]*padding: map\.getPadding/);
  assert.match(map, /function restoreHomeCamera\(\) \{[\s\S]*duration: cameraDuration\(340\)/);
  assert.match(map, /function restoreHomeCamera\(\) \{[\s\S]*layoutChanged[\s\S]*padding,[\s\S]*refreshHomeCameraPadding/);
  assert.match(sheet, /src\.closest\("\.nearby-sheet"\)[\s\S]*window\.hkMap\?\.captureHomeCamera\?/);
  assert.match(app, /window\.hkMap\?\.restoreHomeCamera\?/);
  assert.match(app, /window\.hkMap\?\.clearHomeCamera\?/);
  assert.match(app, /fn close_navigation_back[\s\S]*handle_navigation_back[\s\S]*__hkSuppressPopstate[\s\S]*history\.back/);
  assert.match(app, /window\.addEventListener\("popstate"[\s\S]*__hkSuppressPopstate[\s\S]*return/);
  assert.match(app, /kind: "native-back"/);
  assert.match(app, /"native-back" =>[\s\S]*close_navigation_back/);
  assert.match(app, /fn pop_route_stop[\s\S]*?\n\}\n\nfn handle_navigation_back/);
  assert.doesNotMatch(app.match(/fn pop_route_stop[\s\S]*?\n\}/)?.[0] || '', /push_browser_history/);
  assert.match(map, /const restored = homeCameraReturn;\s*homeCameraReturn = null;/);
  assert.match(map, /if \(!restored\) \{\s*window\.hkMap\.recenter\(true\)/);
  assert.match(map, /function sheetLayoutRect[\s\S]*DOMMatrixReadOnly[\s\S]*rect\.top - matrix\.m42/);
  assert.match(map, /const rect = sheetLayoutRect\(sheet\);/);
});

test('search route entries morph from their result row with search visible underneath', () => {
  const js = readFileSync(`${__dirname}/sheet-drag.js`, 'utf8');
  assert.match(js, /document\.documentElement\.dataset\.morphOriginKey = key \|\| "";/);
  assert.doesNotMatch(js, /dataset\.morphKey/);
  assert.doesNotMatch(css, /html\[data-morph-active="route"\]\[data-morph-key\^="search-"\]/);
  assert.match(css, /html\[data-morph-active="route"\]\[data-morph-origin-key\^="search-"\] \.route-detail,[\s\S]*animation: morph-open/);
  assert.match(css, /html\[data-morph-active="route"\]:not\(\[data-morph-origin-key\^="search-"\]\) \.route-detail \{\s*animation: screen-push-in/);
  assert.match(css, /html\[data-morph-active="route"\]\[data-morph-origin-key\^="search-"\] \.search-screen\.search-under \{\s*visibility: visible;/);
  const reduced = css.split('/* Page-transition animations added with the seamless-navigation pass')[1]?.split('/* Stepped Android performance tiers')[0];
  assert.match(reduced, /html\[data-morph-active="route"\]:not\(\[data-morph-origin-key\^="search-"\]\) \.route-detail,/);
  assert.match(reduced, /html\[data-morph-active="route"\]\[data-morph-origin-key\^="search-"\] \.route-detail,/);
  assert.match(app, /prefers-reduced-motion: reduce[\s\S]*dataset\.morphActive = "";/);
});

test('unified route design is persisted and switchable', () => {
  const preferences = readFileSync(`${__dirname}/../src/store/preferences.rs`, 'utf8');
  assert.match(preferences, /pub unified_route_design: bool,/);
  assert.match(preferences, /unified_route_design: true,/);
  assert.match(app, /document\.documentElement\.dataset\.routeDesign/);
  assert.match(css, /html\[data-route-design="unified"\] \.nearby-route-number,[\s\S]*font-family: var\(--route-typeface\)/);
  assert.match(css, /html\[data-route-design="unified"\] \.route-result \{/);
});


test('element morphs stay single-motion in Safari layouts', () => {
  // The compact column uses its horizontal panel entrance even while
  // data-morph-active selects the mobile push-in rule.
  assert.ok(css.includes('.route-detail,\n  html[data-morph-active="route"] .route-detail {'));
  assert.match(css, /html\[data-morph-active="route"\] \.route-detail \{[\s\S]*?animation: regular-panel-in 260ms/);
  const regularPanel = css.indexOf('animation: regular-panel-in 260ms');
  const reducedRegular = css.indexOf('@media (min-width: 600px) and (min-height: 480px) and (prefers-reduced-motion: reduce)');
  assert.ok(reducedRegular > regularPanel, 'regular-width reduced-motion rule must override the panel entrance');
  // The dismissed sheet's slide-down transform is !important, so the
  // replacement morph must explicitly win or both motions play at once.
  assert.ok(css.includes('body.morph-closing .route-detail[data-dismissed],\nbody.morph-closing .journey-screen[data-dismissed] {\n  transform: none !important;\n  transition: none !important;'));
});

test('wide Search to Route uses local tablet coordinates and a reversible desktop column', () => {
  const sheet = readFileSync(`${__dirname}/sheet-drag.js`, 'utf8');
  assert.match(sheet, /setProperty\(prefix \+ "-shell-width", sr.right - sr.left \+ "px"\)/);
  for (const edge of ['top', 'right', 'bottom', 'left']) {
    assert.ok(css.includes(`var(--morph-local-${edge}, var(--morph-from-${edge},`));
    assert.ok(css.includes(`--morph-local-${edge}: calc(`));
  }
  assert.match(css, /min-width: 1180px[\s\S]*animation: route-column-in 260ms/);
  assert.match(css, /@media \(min-width: 600px\) and \(min-height: 480px\) \{\s*body\.nav-exiting-search \.route-detail\[data-dismissed\][\s\S]*?transform: translateX\(24px\) !important/);
  assert.match(css, /body.nav-exiting-search \.route-detail\[data-dismissed\] \{\s*opacity: 0;\s*animation: none;/);
  assert.match(css, /data-morph-done="route"[^\n]*\.route-detail:not\(\[data-dismissed\]\) \{\s*animation: none;/);
  assert.match(sheet, /event.animationName !== "route-column-in"/);
  assert.match(app, /const clipExit = \{morph_close\} && !crossColumn/);
});

test('Search route tools wait behind the surface and the anchor gives feedback on click', () => {
  const sheet = readFileSync(`${__dirname}/sheet-drag.js`, 'utf8');
  assert.match(sheet, /if \(target === "route"\) \{\s*src.setAttribute\("data-route-opening", ""\)/);
  assert.match(sheet, /src.removeAttribute\("data-route-opening"\)/);
  assert.match(css, /\[data-morph-src="route"\]\[data-route-opening\] \{\s*outline:/);
  assert.match(css, /data-morph-origin-key\^="search-"[^\n]* > \.route-map-tools \{\s*animation: route-tools-enter [^;]* 120ms both/);
  assert.match(css, /@keyframes route-tools-enter \{\s*from \{ opacity: 0;/);
});

test('splash closes as soon as the first home surface is ready', () => {
  assert.doesNotMatch(app, /Delay::new\(Duration::from_millis\(750\)\)\.await;[\s\S]*?dismiss_splash/);
  assert.match(app, /if main_css_ready\(\) && onboarded\(\)\.is_some\(\) \{\s*dismiss_splash/);
});

test('Home-family sheets exit without holding or restarting the Home overlay', () => {
  const sheet = readFileSync(`${__dirname}/sheet-drag.js`, 'utf8');
  assert.match(app, /let home_landing = is_home_family\(&peek_next\) && !is_home_family\(&leaving_screen\)/);
  assert.match(app, /if !leaving_route\s*&& !is_home_family\(&leaving_screen\)[\s\S]*?hk-spring-back/);
  assert.doesNotMatch(sheet, /addEventListener\("hk-back"/);
  assert.match(css, /\.favourites-backdrop\[data-closing\] > \.favourites-sheet \{\s*animation-name: regular-panel-out/);
});

test('walk navigation crossfades its visible chrome with the kept-alive detail', () => {
  assert.doesNotMatch(app, /"data-morph-src": "walknav"/);
  assert.doesNotMatch(css, /data-morph-active="walknav"/);
  assert.match(css, /\.app-shell\.shell-has-open-walk[^{]*\.nav-under \{\s*visibility: visible !important;\s*animation: walk-detail-out var\(--walk-nav-handoff\)/);
  assert.match(css, /animation: walk-nav-in var\(--walk-nav-handoff\)/);
});

test('photo viewer owns its history entry and shares one animated close', () => {
  const sheet = readFileSync(`${__dirname}/sheet-drag.js`, 'utf8');
  assert.match(sheet, /history\.pushState\(\{ hkAmenityPhoto: src \}/);
  assert.match(sheet, /else if \(photoSession\?\.inHistory\) \{\s*photoSession\.inHistory = false;\s*photoSession\.requestClose\(\);\s*return true;/);
  assert.match(app, /addEventListener\("popstate", \(event\) => \{\s*if \(window\.__hkPhotoPopstate\?\.\(event\.state\)\) return;/);
  assert.match(sheet, /if \(session\.inHistory\) window\.history\.back\(\);[\s\S]*?animation\.finished/);
  assert.match(sheet, /if \(!exitFinished \|\| session\.inHistory\) return;[\s\S]*?photo\.focus/);
  assert.match(sheet, /if \(key\.key === "Escape"\) \{\s*key\.preventDefault\(\);\s*requestClose\(\)/);
  assert.match(sheet, /close\.addEventListener\("click", requestClose\)/);
  assert.match(sheet, /touchZoomAt = Date\.now\(\);[\s\S]*?setScale\(scale > 1 \? 1 : 2\.5\)/);
  assert.match(sheet, /if \(Date\.now\(\) - touchZoomAt < 500\) return;/);
  assert.match(app, /if \(window\.__hkPhotoClose\?\.\(\)\) return;/);
});

test('only discrete Home filters animate the still-mounted results viewport', () => {
  const filter = app.split('fn toggle_home_mode')[1].split('fn nearby_for_modes')[0];
  assert.match(filter, /prefers-reduced-motion: reduce[\s\S]*\.nearby-list[\s\S]*__hkFilterFade\?\.cancel\(\)[\s\S]*duration: 130/);
  assert.equal((app.match(/__hkFilterFade =/g) || []).length, 1);
  assert.match(css, /\.mode-chip\[aria-pressed="true"\]::after \{\s*opacity: 0\.8/);
});

test('exit unmounts wait for the visible animations to finish', () => {
  const onboarding = readFileSync(`${__dirname}/../src/ui/onboarding.rs`, 'utf8');
  assert.match(onboarding, /event\.animation_name\(\) == "onboarding-exit"[\s\S]*?finish_once/);
  assert.match(onboarding, /Delay::new\(FINISH_FALLBACK\)/);
  const delays = [...css.matchAll(/\.confetti:nth-child\(\d+\) \{[\s\S]*?animation-delay: (\d+)ms;/g)].map((match) => Number(match[1]));
  assert.ok(Math.max(...delays) + 1000 <= 1400, 'fallback must allow the full decorative sequence');
  assert.match(css, /\.onboarding-container\.finishing \{\s*animation: onboarding-exit 1ms linear both;/);
  assert.match(app, /transition: opacity 260ms ease-out/);
  assert.match(app, /dismiss_splash[\s\S]*?Delay::new\(Duration::from_millis\(300\)\)/);
  assert.match(app, /node\.addEventListener\("transitionend"/);
  assert.match(app, /node\.addEventListener\("animationend"/);
  assert.match(app, /kind: "done"/);
  assert.match(app, /let _ = evaluation\.recv::<MapEvent>\(\)\.await;/);
});

test('route close keeps its rendered state through the exit animation', () => {
  const detail = app.split('Screen::Route(route) => rsx! {')[1]?.split('on_swap: move |route|')[0];
  assert.ok(detail, 'missing route detail close handler');
  assert.match(detail, /on_close: move \|_\| \{\s*\/\/ Close means leave the route, not step back through[\s\S]*?stop_history\.set\(Vec::new\(\)\);\s*close_navigation_back\(/);
  assert.doesNotMatch(detail, /selected_stop\.set\(None\)|map::clear\(\)/);

  const closeButton = app.split('class: "map-tool close"')[1]?.split('CloseIcon')[0];
  assert.ok(closeButton, 'missing route close button');
  assert.doesNotMatch(closeButton, /map::clear\(\)/);
});

test('navigation exit waits for matching motion, including a separate frame-driven child', () => {
  assert.match(app, /frameDrivenNode !== el\) exitTargets.push\(frameDrivenNode\)/);
  assert.match(app, /pendingExitTargets = exitTargets.length/);
  assert.match(app, /event.target === node &&\s*exitAnimation === event.animationName/);
  assert.match(app, /node.addEventListener\("animationcancel", finishAnimation, opts\)/);
  assert.match(app, /node.addEventListener\("transitioncancel", finishTransition, opts\)/);
  assert.doesNotMatch(app, /node.addEventListener\("transitionend"[^\n]*once/);
});

test('live-source menu stays mounted through the shared Presence exit', () => {
  assert.match(app, /presence.set\(MotionPresence::Closing\);[\s\S]*animation.finished[\s\S]*presence.set\(MotionPresence::Closed\);/);
  assert.match(app, /if source_menu\(\) != MotionPresence::Closed\s*\{\s*div \{ class: "live-source-menu"/);
  assert.match(css, /\.live-source-menu\[data-presence-exit\],[\s\S]*?animation: live-source-exit var\(--motion-popover-exit\)/);
  assert.match(css, /prefers-reduced-motion: reduce[\s\S]*?\.live-source-menu\[data-presence-exit\],[\s\S]*?animation: none/);
});

test('journey sheets do not turn drags into text selection', () => {
  const rule = css.split('-webkit-user-select: none;')[0];
  assert.match(rule, /\.journey-screen, \.route-detail, \.settings-list/);
});

test('journey loading and detail polish have reduced-motion-safe compositor animations', () => {
  assert.match(css, /\.journey-skeleton-time::after,[\s\S]*animation: journey-skeleton-sweep/);
  assert.match(css, /\.journey-detail-leg \{[\s\S]*animation: eta-enter 240ms ease-out backwards/);
  assert.match(css, /\.journey-detail-leg:not\(:last-of-type\)::before/);
  assert.ok(css.includes('  .journey-card-main,\n  .journey-detail-leg,'));
  assert.ok(css.includes('  .journey-skeleton-time::after,\n  .journey-skeleton-legs::after {\n    animation: none;'));
});

test('search prompt flips whole words instead of em-positioned Latin letters', () => {
  assert.match(app, /class: if active \{ "search-word-layer off" \}/);
  assert.doesNotMatch(app, /left:\s*\{index\}em/);
  assert.match(css, /\.search-word-layer \{[\s\S]*position: absolute/);
});

test('amenity finder and spot transitions avoid return flash and exit smoothly', () => {
  assert.match(css, /body\.nav-return \.amenity-screen,[\s\S]*body\.nav-return \.amenity-spot-label \{/);
  assert.match(css, /body\.nav-exiting \.app-shell\.shell-has-closing-amenity-spot > \.amenity-screen\.under-spot,\s*body\.nav-exiting \.app-shell\.shell-has-closing-walk > \.amenity-spot\.nav-under \{\s*visibility: visible !important;\s*opacity: 1;\s*animation: none;/);
  assert.match(css, /html\[data-morph-active="amenity"\] body:not\(\.nav-exiting\) \.amenity-screen\.under-spot \{\s*visibility: visible;/);
  assert.match(css, /\.app-shell\.shell-has-open-amenity-screen \.home-overlay/);
  assert.match(css, /\.amenity-screen\[data-closing\] \.amenity-sheet \{\s*animation: amenity-sheet-exit/);
  assert.match(css, /\.nav-under \* \{\s*pointer-events: none !important;/);
  assert.match(app, /screen\.set\(final_next\.clone\(\)\);[\s\S]*!exiting\.isConnected[\s\S]*clearExitClasses\(\)/);
});

test('predictive back targets active amenity screens and excludes hidden kept-alive search', () => {
  const mapJs = readFileSync(`${__dirname}/map.js`, 'utf8');
  assert.match(mapJs, /if \(document\.querySelector\("\.walk-nav, \.destination-picker"\)\) return;/);
  assert.match(mapJs, /\.amenity-spot:not\(\.nav-under\), \.amenity-screen:not\(\.under-spot\)/);
  assert.match(mapJs, /\.search-screen:not\(\.search-under\)/);
});

test('walk navigation exit over journey detail keeps deeper journey list hidden', () => {
  assert.match(css, /body\.nav-exiting-journey \.app-shell\.shell-has-closing-walk > :is\(\.detail-screen, \.detail-header\)\.nav-under/);
  assert.match(css, /\.amenity-screen\[data-closing\] \.amenity-sheet,\s*\.amenity-spot\[data-closing\],/);
});

test('android back collapses expanded home nearby sheet by scrolling home-overlay to top', () => {
  assert.match(app, /else if \(document\.querySelector\("\.nearby-sheet\.expanded"\)\) \{[\s\S]*const homeOverlay = document\.querySelector\("\.home-overlay"\);[\s\S]*homeOverlay\.scrollTo\(\{ top: 0, behavior: "smooth" \}\);/);
});
