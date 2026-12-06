const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { test } = require('node:test');

function harness(timers = {}) {
  const listeners = {};
  const elements = {};
  const mutations = [];
  const camera = { padding: {}, calls: [] };
  const context = {
    window: { addEventListener: (name, fn) => { listeners[name] = fn; }, matchMedia: () => ({ matches: false }), requestAnimationFrame: (fn) => { fn(); return 1; } },
    document: { querySelector: (selector) => elements[selector], documentElement: {} },
    MutationObserver: class {
      constructor(callback) { this.callback = callback; }
      observe() { mutations.push(this.callback); }
      disconnect() { mutations.splice(mutations.indexOf(this.callback), 1); }
    },
    setTimeout, clearTimeout, ...timers,
    camera,
  };
  let source = readFileSync(`${__dirname}/map.js`, 'utf8');
  source = source.replace('function pointFeature(item)', `window.padding = homePadding;
    window.kickRepaint = kickRepaint;
    window.syncShellState = syncShellState;
    window.routePadding = routePadding;
    window.panCamera = () => claimCamera("gesture");
    window.focusStop = () => claimCamera("selection");
    window.isRouteProvisional = () => routeProvisional;
    window.setMapLoaded = (ready) => { loaded = ready; if (ready) applyPendingFit(); };
    loaded = true;
    map = {
      getCanvas: () => ({ style: {}, clientWidth: 800, clientHeight: 600 }),
      resize: () => camera.calls.push('resize'),
      redraw: () => camera.calls.push('redraw'),
      triggerRepaint: () => camera.calls.push('repaint'),
      getContainer: () => ({ clientWidth: 800, clientHeight: 600, getBoundingClientRect: () => ({ top: 0, bottom: 600, height: 600, left: 0, right: 800, width: 800 }) }),
      stop: () => camera.calls.push('stop'),
      setPadding: (padding) => { camera.padding = padding; camera.calls.push('padding'); },
      getZoom: () => 15,
      getCenter: () => camera.center,
      getPitch: () => 0,
      getBearing: () => 0,
      getPadding: () => camera.padding,
      isEasing: () => !!camera.easing,
      getSource: () => ({ setData() {} }),
      easeTo: (options) => { camera.calls.push('ease'); camera.easeOptions = options; },
      fitBounds: (bounds, options) => { camera.calls.push('fit'); camera.fitPoints = bounds.points; camera.fitOptions = options; },
    };
    function pointFeature(item)`);
  context.maplibregl = { LngLatBounds: class { points = []; extend(point) { this.points.push(point); } } };
  runInNewContext(source, context);
  return { ...context, listeners, elements, mutations };
}

const viewSelector = '.walk-nav, .destination-picker, .route-detail, .journey-screen:not(.nav-under), .amenity-spot, .amenity-screen:not(.under-spot)';

test('a slow Route exit does not recenter after restoring the Home camera', () => {
  let now = 0;
  const { window, elements, camera } = harness({
    Date: { now: () => now },
    requestAnimationFrame: (fn) => fn(),
  });
  window.setTimeout = () => {};
  camera.center = [114.2, 22.3];
  const home = '.home-page .home-overlay';
  elements[home] = {};
  window.syncShellState();
  window.hkMap.captureHomeCamera();
  delete elements[home];
  elements['.route-detail'] = {};
  window.syncShellState();
  camera.calls.length = 0;
  window.hkMap.restoreHomeCamera();
  now = 1600;
  window.hkMap.clear();
  delete elements['.route-detail'];
  elements[home] = {};
  window.syncShellState();
  assert.deepEqual(camera.calls, ['ease', 'redraw', 'repaint']);
  assert.deepEqual(camera.easeOptions.center, [114.2, 22.3]);
});

test('after a resize on Route, restored Home padding is measured at the shell handoff', () => {
  const { window, elements, camera } = harness({ requestAnimationFrame: (fn) => fn() });
  const delayed = [];
  window.setTimeout = (fn, ms) => { if (ms === 80) delayed.push(fn); };
  const home = '.home-page .home-overlay';
  window.innerHeight = 600;
  elements[home] = {};
  window.syncShellState();
  window.hkMap.captureHomeCamera();
  delete elements[home];
  elements['.route-detail'] = {};
  window.syncShellState();
  window.innerHeight = 620;
  window.hkMap.restoreHomeCamera();
  assert.equal(delayed.length, 0);
  window.hkMap.clear();
  delete elements['.route-detail'];
  elements[home] = {};
  elements['.nearby-sheet'] = { style: {}, getBoundingClientRect: () => ({ top: 400, bottom: 600, height: 200 }) };
  window.syncShellState();
  assert.equal(camera.easeOptions.padding.bottom, 200);
  assert.equal(camera.easeOptions.duration, 120);
  assert.equal(camera.easeOptions.center, undefined);
});

test('Home padding waits for the camera restore when a resized Route exits early', () => {
  const { window, elements, camera } = harness({ requestAnimationFrame: (fn) => fn() });
  const delayed = [];
  window.setTimeout = (fn, ms) => { if (ms === 80) delayed.push(fn); };
  const home = '.home-page .home-overlay';
  camera.center = [114.2, 22.3];
  window.innerHeight = 600;
  elements[home] = {};
  window.syncShellState();
  window.hkMap.captureHomeCamera();
  delete elements[home];
  elements['.route-detail'] = {};
  window.syncShellState();
  window.innerHeight = 620;
  window.hkMap.restoreHomeCamera();
  camera.easing = true;
  delete elements['.route-detail'];
  elements[home] = {};
  elements['.nearby-sheet'] = { style: {}, getBoundingClientRect: () => ({ top: 400, bottom: 600, height: 200 }) };
  window.syncShellState();
  assert.equal(camera.easeOptions.duration, 340);
  assert.equal(delayed.length, 1);
  window.hkMap.clear();
  delayed.shift()();
  assert.equal(camera.easeOptions.duration, 340);
  assert.equal(delayed.length, 1);
  camera.easing = false;
  delayed.shift()();
  assert.equal(camera.easeOptions.padding.bottom, 200);
  assert.equal(camera.easeOptions.duration, 120);
});

test('forced map repaint yields to an active Search-to-Route entrance', async () => {
  const { window, elements, camera } = harness({ window: {
    addEventListener() {},
    setTimeout() {},
  } });
  let finish;
  const entrance = { animationName: 'morph-open', playState: 'running', finished: new Promise(resolve => { finish = resolve; }) };
  elements['.search-under'] = {};
  elements['.route-detail'] = { isConnected: true, getAnimations: () => [entrance] };
  window.kickRepaint();
  window.kickRepaint();
  assert.deepEqual(camera.calls, []);
  entrance.playState = 'finished';
  finish();
  await entrance.finished;
  assert.deepEqual(camera.calls, ['redraw', 'repaint']);
});

test('route entrance repaint timeout bypasses a stuck finished promise', () => {
  const timers = [];
  const { window, elements, camera } = harness({ window: {
    addEventListener() {},
    setTimeout: (fn) => timers.push(fn),
  } });
  const entrance = { animationName: 'morph-open', playState: 'running', finished: new Promise(() => {}) };
  elements['.search-under'] = {};
  elements['.route-detail'] = { isConnected: true, getAnimations: () => [entrance] };
  window.kickRepaint();
  assert.deepEqual(camera.calls, []);
  timers.shift()();
  assert.deepEqual(camera.calls, ['redraw', 'repaint']);
});

test('Home padding measures only overlays intersecting the map', () => {
  const { window, elements } = harness();
  elements['.home-page .home-overlay'] = {};
  elements['.mode-chips'] = { getBoundingClientRect: () => ({ top: 550, bottom: 580, height: 30 }) };
  elements['.nearby-sheet'] = { getBoundingClientRect: () => ({ top: 600, bottom: 1000, height: 400 }) };
  assert.equal(window.padding().padding.bottom, 50);
  assert.equal(window.padding().retainPadding, false);
  elements['.nearby-sheet'].getBoundingClientRect = () => ({ top: 400, bottom: 1000, height: 600 });
  assert.equal(window.padding().padding.bottom, 200);
});

test('expanded sheet chips remain a bottom obstruction even in the upper half of the map', () => {
  const { window, elements } = harness();
  elements['.home-page .home-overlay'] = {};
  elements['.mode-chips'] = { getBoundingClientRect: () => ({ top: 180, bottom: 210, height: 30 }) };
  elements['.nearby-sheet'] = { getBoundingClientRect: () => ({ top: 210, bottom: 1000, height: 790 }) };
  const { padding } = window.padding();
  assert.equal(padding.top, 48);
  assert.equal(padding.bottom, 420);
  const dotY = padding.top + (600 - padding.top - padding.bottom) / 2;
  assert.ok(dotY < 180);
});

test('Home padding clears old insets if less than 120 pixels would remain visible', () => {
  const { window, elements } = harness();
  elements['.home-page .home-overlay'] = {};
  elements['.mode-chips'] = { getBoundingClientRect: () => ({ top: 60, bottom: 90, height: 30 }) };
  elements['.nearby-sheet'] = { getBoundingClientRect: () => ({ top: 90, bottom: 1000, height: 910 }) };
  assert.equal(JSON.stringify(window.padding().padding), '{"top":0,"bottom":0,"left":0,"right":0}');
});

test('Home padding ignores a prewarmed search header until search is shown', () => {
  const { window, elements } = harness();
  elements['.home-page .home-overlay'] = {};
  const header = { getBoundingClientRect: () => ({ top: 0, bottom: 84, height: 84 }) };
  elements['.search-header'] = header;
  assert.equal(window.padding().padding.top, 48);
  elements['.search-screen .search-header'] = header;
  assert.equal(window.padding().padding.top, 84);
});

test('route framing clears retained Home padding before single-stop and route fits', () => {
  const { window, camera } = harness();
  for (const coordinates of [[[114, 22]], [[114, 22], [115, 23]]]) {
    camera.padding = { top: 48, bottom: 210 };
    camera.calls = [];
    window.hkMap.fit(coordinates);
    assert.equal(JSON.stringify(camera.padding), '{"top":0,"bottom":0,"left":0,"right":0}');
    assert.deepEqual(camera.calls, ['padding', coordinates.length === 1 ? 'ease' : 'fit']);
  }
});

test('regular width route fits suppress immediate stop-centering while the camera settles', () => {
  const map = readFileSync(`${__dirname}/map.js`, 'utf8');
  assert.match(map, /focusGuardUntil = focus \|\| wide \? Date\.now\(\) \+ 1500 : 0;/);
});

test('regular width fits the whole route instead of zooming to the boarding stop', () => {
  const { window, camera } = harness();
  window.matchMedia = (query) => ({ matches: query.includes('min-width: 600px') });
  camera.calls = [];
  window.hkMap.fit([[114, 22], [115, 23]], [114.5, 22.5]);
  assert.deepEqual(camera.calls, ['padding', 'fit']);
  assert.equal(camera.easeOptions, undefined);
});

test('a late route fit does not reclaim a panned view, but can fit a new view', () => {
  const { window, elements, camera } = harness();
  window.matchMedia = (query) => ({ matches: query.includes('min-width: 600px') });
  elements[viewSelector] = {};
  window.panCamera();
  window.hkMap.fitWide([[114, 22], [115, 23]]);
  assert.deepEqual(camera.calls, []);
  elements[viewSelector] = {};
  window.hkMap.fitWide([[114, 22], [115, 23]]);
  assert.deepEqual(camera.calls, ['padding', 'fit']);
});

test('amenity results respect a pan but opening a spot applies its explicit fit', () => {
  const { window, elements, camera } = harness();
  const finder = {};
  elements[viewSelector] = finder;
  window.panCamera();
  window.hkMap.fit([[114, 22], [115, 23]], null, 'layout');
  assert.deepEqual(camera.calls, []);
  elements[viewSelector] = {};
  window.hkMap.fit([[114.17, 22.3], [114.18, 22.31]]);
  assert.deepEqual(camera.calls, ['padding', 'fit']);
});

test('replacing a panned route fits its new geometry without remounting the panel', () => {
  const { window, elements, camera } = harness();
  elements[viewSelector] = {};
  window.panCamera();
  window.hkMap.fit([[114, 22], [115, 23]]);
  assert.deepEqual(camera.calls, ['padding', 'fit']);
});

test('Journey results preserve a pan until the rider selects an itinerary', () => {
  const { window, elements, camera } = harness();
  elements[viewSelector] = {};
  window.panCamera();
  const itinerary = [[114.17, 22.3], [114.18, 22.31]];
  window.hkMap.fit(itinerary, null, 'layout');
  assert.deepEqual(camera.calls, []);
  window.hkMap.fit(itinerary);
  assert.deepEqual(camera.calls, ['padding', 'fit']);

  const app = readFileSync(`${__dirname}/../src/ui/app.rs`, 'utf8');
  const journey = app.slice(app.indexOf('fn JourneyScreen('), app.indexOf('fn stop_label('));
  assert.match(journey, /std::mem::take\(&mut \*itinerary_fit_requested\.write\(\)\) \{\s*map::fit_route\(&points, None\);\s*\} else \{\s*map::fit_results\(&points\);/);
  assert.match(journey, /select_itinerary\(first\)/);
  assert.match(journey, /select_itinerary\(member\)/);
});

test('a route that loads before the map fits the stops and full line in one pass', () => {
  const { window, elements, camera } = harness();
  elements[viewSelector] = {};
  window.matchMedia = (query) => ({ matches: query.includes('min-width: 600px') });
  window.setMapLoaded(false);
  const stops = [[114.17, 22.3], [114.18, 22.31]];
  const bend = [114.2, 22.29];
  window.hkMap.fit(stops, stops[0]);
  window.hkMap.setRouteStopsFit([stops[0], bend, stops[1]], '#123456', [], stops[0]);
  assert.deepEqual(camera.calls, []);
  window.setMapLoaded(true);
  assert.deepEqual(camera.calls, ['padding', 'fit']);
  assert.ok(camera.fitPoints.includes(bend));
  assert.ok(stops.every((stop) => camera.fitPoints.includes(stop)));
});

test('reduced motion zeroes the route and recenter camera durations', () => {
  const { window, camera } = harness();
  window.matchMedia = (query) => ({ matches: query.includes('prefers-reduced-motion') });
  window.hkMap.fit([[114, 22]]);
  assert.equal(camera.easeOptions.duration, 0);
  window.hkMap.recenter();
  assert.equal(camera.easeOptions.duration, 0);
  assert.notEqual(camera.easeOptions.essential, true);
});

test('a packed stop-to-stop line stays provisional for live markers', () => {
  const { window } = harness();
  window.setMapLoaded(false);
  const line = [[114.17, 22.3], [114.18, 22.31]];
  window.hkMap.setRouteStopsFit(line, '#123456', [], null, true);
  assert.equal(window.isRouteProvisional(), true);
  window.hkMap.setRouteStopsFit(line, '#123456', [], null);
  assert.equal(window.isRouteProvisional(), false);
});

test('route bottom padding follows the journey sheet when present', () => {
  const { window, elements } = harness();
  // No sheet in the DOM: bounded fallback.
  assert.equal(window.routePadding().bottom, 180);
  // Route sheet keeps the existing behaviour: covered height plus 36px.
  elements['.route-sheet'] = { getBoundingClientRect: () => ({ top: 420, bottom: 600, height: 180 }) };
  assert.equal(window.routePadding().bottom, 216);
  // A journey sheet wins over the route sheet when both are mounted.
  elements['.journey-sheet'] = { getBoundingClientRect: () => ({ top: 360, bottom: 600, height: 240 }) };
  assert.equal(window.routePadding().bottom, 276);
});

test('route padding sync eases toward the sheet-covering inset', () => {
  const { window, elements, camera } = harness();
  elements['.route-detail, .journey-screen, .amenity-sheet'] = {};
  elements['.route-sheet'] = { getBoundingClientRect: () => ({ top: 300, bottom: 600, height: 300 }) };
  camera.calls = [];
  window.hkMap.syncRoutePadding();
  assert.deepEqual(camera.calls, ['ease']);
  assert.equal(camera.easeOptions.padding.bottom, 336);
  assert.equal(camera.easeOptions.duration, 140);
});

test('compact route bounds fit uses settled padding during an adopted entry', () => {
  const { window, elements, camera } = harness({
    getComputedStyle: () => ({ transform: 'matrix(0.94, 0, 0, 0.94, 0, 72)', transformOrigin: '400px 300px' }),
    DOMMatrixReadOnly: class {
      constructor(value) {
        [this.m11, , , this.m22, this.m41, this.m42] = value.slice(7, -1).split(', ').map(Number);
      }
    },
  });
  const container = {
    style: {},
    getBoundingClientRect: () => ({ top: 90, left: 24 }),
  };
  elements[viewSelector] = container;
  elements['.route-sheet'] = {
    closest: () => container,
    getBoundingClientRect: () => ({ top: 466, bottom: 748, left: 24, right: 776, height: 282, width: 752 }),
  };
  window.hkMap.fit([[114.17, 22.3], [114.18, 22.31]]);
  assert.equal(camera.fitOptions.padding.bottom, 236);
});

test('sheet padding follows a focused stop without reclaiming a rider pan', () => {
  const { window, elements, camera } = harness();
  elements[viewSelector] = {};
  elements['.route-detail, .journey-screen, .amenity-sheet'] = {};
  let top = 420;
  elements['.route-sheet'] = { getBoundingClientRect: () => ({ top, bottom: 600, height: 600 - top }) };
  const frames = [];
  window.requestAnimationFrame = (fn) => frames.push(fn);
  window.focusStop();
  window.hkMap.syncRoutePadding();
  frames.shift()();
  assert.equal(camera.easeOptions.padding.bottom, 216);

  top = 300;
  window.hkMap.syncRoutePadding();
  frames.shift()();
  assert.equal(camera.easeOptions.padding.bottom, 336);
  assert.equal(camera.easeOptions.center, undefined);

  window.hkMap.syncRoutePadding();
  window.panCamera();
  frames.shift()();
  window.hkMap.syncRoutePadding();
  assert.deepEqual(camera.calls, ['ease', 'ease']);
  assert.equal(frames.length, 0);
});

test('regular width pads the right edge by the side column instead', () => {
  const { window, elements } = harness();
  window.matchMedia = (query) => ({ matches: query.includes('min-width: 600px') });
  // Sheet floats inset from the right edge (safe area + margin) — the
  // padding must cover the gap to the map's right edge too.
  elements['.route-sheet'] = {
    getBoundingClientRect: () => ({ left: 388, right: 760, top: 0, bottom: 600, height: 600 }),
  };
  const padding = window.routePadding();
  assert.equal(padding.right, 448);
  assert.equal(padding.bottom, 48);
  delete elements['.route-sheet'];
  assert.equal(window.routePadding().right, 36);
});

test('missing Home overlays use bounded fallbacks; other screens do not change camera padding', () => {
  const { window, elements } = harness();
  assert.equal(JSON.stringify(window.padding()), '{}');
  elements['.home-page .home-overlay'] = {};
  assert.equal(window.padding().padding.bottom, 210);
  assert.equal(window.padding().padding.top, 48);
});

test('predictive back clamps progress and restores original style on commit', async () => {
  const { elements, listeners } = harness();
  let restored;
  const target = { style: {}, getAttribute: () => 'color:red', setAttribute: (_, value) => { restored = value; } };
  elements['.amenity-spot:not(.nav-under), .amenity-screen:not(.under-spot), .favourites-sheet, .station-sheet, .search-screen:not(.search-under), .route-detail, .nearby-sheet.expanded'] = target;
  listeners['hk-back-progress']({ detail: { progress: 2, edge: 'right' } });
  assert.equal(target.style.transform, 'translateX(-8vw) scale(0.9)');
  // Commit springs the surface home first and only restores the original
  // inline style once the 210ms settle timer fires — a hard reset would jump.
  listeners['hk-back']();
  assert.equal(target.style.transform, 'translateX(0) scale(1)');
  await new Promise((resolve) => setTimeout(resolve, 230));
  assert.equal(restored, 'color:red');
});

test('predictive back ignores invalid progress and absent surfaces', () => {
  const { listeners } = harness();
  assert.doesNotThrow(() => listeners['hk-back-progress']({ detail: { progress: NaN } }));
  assert.doesNotThrow(() => listeners['hk-back-progress']({ detail: { progress: 0.5 } }));
  assert.doesNotThrow(() => listeners['hk-back-cancel']());
});

test('predictive Back with stop history never previews a page dismissal', () => {
  const { elements, listeners } = harness();
  const route = { style: {}, hasAttribute: (name) => name === 'data-back-step' };
  elements['.route-detail'] = route;
  listeners['hk-back-progress']({ detail: { progress: 0.5 } });
  route.hasAttribute = () => false;
  listeners['hk-back-progress']({ detail: { progress: 0.8 } });
  listeners['hk-back']();
  assert.deepEqual(route.style, {});
});

test('detail Back keeps its offset until the exiting page unmounts', () => {
  const timers = [];
  const { document, elements, listeners, mutations } = harness({
    setTimeout: (callback, delay) => timers.push({ callback, delay }),
    clearTimeout: () => {},
  });
  document.createElement = () => ({ style: {} });
  const classes = new Set(['route-detail']);
  const route = {
    style: {},
    hasAttribute: () => false,
    classList: {
      contains: (name) => classes.has(name),
      add: (name) => classes.add(name),
      remove: (name) => classes.delete(name),
    },
    isConnected: true,
  };
  elements['.route-detail'] = route;
  listeners['hk-back-progress']({ detail: { progress: 0.65 } });
  listeners['hk-back']();
  listeners.popstate();
  for (const { callback, delay } of timers.slice()) {
    if (delay <= 620) callback();
  }
  const observeExit = mutations.at(-1);
  observeExit();
  assert.equal(route.style.transform, 'translateY(6.5vh)');
  assert.ok(classes.has('back-dragging'));
  route.isConnected = false;
  observeExit();
  assert.equal(route.style.transform, '');
  assert.ok(!classes.has('back-dragging'));
});

test('expanded Home sheet cancels back to its original style', async () => {
  const { document, listeners } = harness();
  let restored = false;
  const target = { style: {}, getAttribute: () => null, removeAttribute: () => { restored = true; } };
  document.querySelector = (selector) => selector.includes('.nearby-sheet.expanded') ? target : null;
  listeners['hk-back-progress']({ detail: { progress: 0.5, edge: 'left' } });
  assert.equal(target.style.transform, 'translateX(4vw) scale(0.95)');
  listeners['hk-back-cancel']();
  assert.equal(target.style.transform, 'translateX(0) scale(1)');
  await new Promise((resolve) => setTimeout(resolve, 230));
  assert.equal(restored, true);
});

test('compact Route to Search shares scrub, commit and cancel progress', () => {
  const timers = new Map();
  let timer = 0;
  const { window, elements, listeners, mutations } = harness({
    setTimeout: (callback) => { timers.set(++timer, callback); return timer; },
    clearTimeout: (id) => timers.delete(id),
  });
  const classes = new Set();
  const properties = new Map();
  const shell = {
    querySelector: (selector) => selector === '.search-screen.search-under' ? {} : null,
    classList: {
      contains: (name) => classes.has(name),
      add: (...names) => names.forEach((name) => classes.add(name)),
      remove: (...names) => names.forEach((name) => classes.delete(name)),
    },
    style: {
      setProperty: (name, value) => properties.set(name, value),
      removeProperty: (name) => properties.delete(name),
    },
  };
  const route = {
    parentElement: shell,
    get offsetWidth() {
      if (properties.get('--route-search-progress') === 0) {
        assert.ok(classes.has('route-search-scrubbing'), 'seed the initial pose without transitioning from visible Search');
      }
      return 400;
    },
    hasAttribute: (name) => name === 'data-return-to-search',
    classList: { contains: (name) => name === 'route-detail', remove() {} },
    style: { setProperty() {}, removeProperty() {} },
    isConnected: true,
  };
  elements['.route-detail'] = route;
  const progress = () => properties.get('--route-search-progress');
  const scrub = (progress) => listeners['hk-back-progress']({ detail: { progress } });
  scrub(0);
  assert.equal(progress(), undefined);
  scrub(0.6);
  assert.ok(classes.has('route-search-scrubbing'));
  assert.equal(progress(), 0.6);
  scrub(0);
  assert.equal(progress(), 0);
  scrub(1.5);
  assert.equal(progress(), 1);
  listeners['hk-back-cancel']();
  assert.equal(progress(), 0);
  assert.ok(!classes.has('route-search-scrubbing'));
  assert.ok(classes.has('route-search-return'));
  timers.values().next().value();
  assert.equal(progress(), undefined);
  assert.equal(classes.size, 0);

  scrub(0.4);
  listeners['hk-back']();
  listeners.popstate();
  assert.equal(progress(), 0.4);
  window.__hkPrepareRouteSearchReturn(route);
  assert.equal(progress(), 1);
  assert.ok(!classes.has('route-search-scrubbing'));
  route.isConnected = false;
  mutations.at(-1)();
  assert.equal(progress(), undefined);
  assert.equal(classes.size, 0);

  route.isConnected = true;
  window.__hkPrepareRouteSearchReturn(route);
  route.hasAttribute = (name) => ['data-return-to-search', 'data-dismissed'].includes(name);
  listeners.popstate();
  assert.equal(progress(), 1, 'the close button’s companion popstate cannot reverse the exit');
  route.isConnected = false;
  mutations.at(-1)();

  window.matchMedia = (query) => ({ matches: query.includes('min-width') });
  window.__hkPrepareRouteSearchReturn(route);
  assert.equal(progress(), undefined, 'wide column uses its own exit');
});

test('reduced motion leaves the surface untouched', () => {
  const { window, listeners } = harness();
  window.matchMedia = () => ({ matches: true });
  assert.doesNotThrow(() => listeners['hk-back-progress']({ detail: { progress: 1 } }));
});

test('regular width home and route padding follow leading panels as well as trailing panels', () => {
  const { window, elements } = harness();
  window.matchMedia = (query) => ({ matches: query.includes('min-width: 600px') });
  elements['.home-page .home-overlay'] = {};
  elements['.mode-chips'] = {
    getBoundingClientRect: () => ({ left: 12, right: 392, top: 0, bottom: 90, height: 90 }),
  };
  elements['.nearby-sheet'] = {
    getBoundingClientRect: () => ({ left: 12, right: 392, top: 100, bottom: 600, height: 500 }),
  };
  const home = window.padding().padding;
  assert.equal(home.left, 392);
  assert.equal(home.right, 0);

  elements['.route-sheet'] = {
    getBoundingClientRect: () => ({ left: 12, right: 392, top: 0, bottom: 600, height: 600 }),
  };
  const route = window.routePadding();
  assert.equal(route.left, 428);
  assert.equal(route.right, 48);
});

test('desktop route padding reserves both the search and detail columns', () => {
  const { window, elements } = harness();
  window.matchMedia = (query) => ({ matches: query.includes('min-width: 600px') });
  elements['.search-screen.search-under'] = {
    getBoundingClientRect: () => ({ left: 12, right: 392, top: 0, bottom: 600, height: 600, width: 380 }),
  };
  elements['.route-sheet'] = {
    getBoundingClientRect: () => ({ left: 500, right: 788, top: 0, bottom: 600, height: 600 }),
  };
  const route = window.routePadding();
  assert.equal(route.left, 428);
  assert.equal(route.right, 336);
});

test('resizing across wide layout classes replays the last route fit', () => {
  const map = readFileSync(`${__dirname}/map.js`, 'utf8');
  assert.match(map, /lastFitCoordinates = coordinates;/);
  assert.match(map, /resizeFitTimer = window\.setTimeout\(\(\) => \{[\s\S]*?revision !== cameraIntent\.revision \|\| view !== cameraView\(\)[\s\S]*?queueFit\(lastFitCoordinates, lastFitFocus, "layout"\);[\s\S]*?\}, 180\);/);
});
