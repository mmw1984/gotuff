const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { test } = require('node:test');

const context = { window: {} };
runInNewContext(readFileSync(`${__dirname}/map-live-buses.js`, 'utf8'), context);
const { advancedProgress, interpolatePosition } = context.window.hkMapLiveBuses;

function runMap(source, sandbox) {
  sandbox.window.addEventListener = () => {};
  sandbox.MutationObserver = class { observe() {} };
  sandbox.document ??= {};
  runInNewContext(source, sandbox);
}

const createMockElement = (tagName) => ({
  tagName,
  children: [],
  style: { setProperty(name, value) { this[name] = value; } },
  appendChild(child) { this.children.push(child); },
  append(...children) { this.children.push(...children); },
  querySelector(selector) {
    const className = selector.replace(/^\./, '');
    return this.children.find((child) => child.className === className) || null;
  },
});

function renderLiveMarker(routeNumber, agency = 'ctb', progress) {
  const source = readFileSync(`${__dirname}/map.js`, 'utf8');
  const start = source.indexOf('  function addLiveMarker(');
  const end = source.indexOf('  function updateLiveBusPositions(', start);
  const markers = new Map();
  const sandbox = {
    document: { createElement: createMockElement },
    markerIcons: { liveBus: 'bus.svg' },
    map: {},
    liveMarkers: markers,
    liveConfig: null,
    maplibregl: { Marker: class {
      setLngLat() { return this; }
      addTo() { return this; }
    } },
  };
  runInNewContext(`${source.slice(start, end)}; this.render = addLiveMarker;`, sandbox);
  sandbox.render('bus', agency, [114.1, 22.3], routeNumber, progress);
  return markers.get('bus').element;
}

test('live marker displays route number safely in operator colour', () => {
  for (const route of ['1A', 'A123', '<img src=x>']) {
    const element = renderLiveMarker(route);
    const badge = element.children.find((child) => child.className === 'live-bus-badge');
    assert.equal(badge.textContent, route);
    assert.equal(badge.children.length, 0);
    assert.equal(element.style['--live-bus-color'], '#0053B9');
  }
  assert.equal(renderLiveMarker('1A', 'kmb').style['--live-bus-color'], '#EE171F');
});

test('live marker falls back to bus icon for missing or empty route numbers', () => {
  for (const route of [undefined, null, '']) {
    const element = renderLiveMarker(route);
    const badge = element.children.find((child) => child.className === 'live-bus-badge');
    assert.equal(badge.children[0].tagName, 'img');
    assert.equal(badge.children[0].src, 'bus.svg');
  }
});

test('live marker progress arc reflects segment progress', () => {
  const moving = renderLiveMarker('1A', 'ctb', 0.5).querySelector('.live-bus-progress');
  assert.match(moving.style.background, /conic-gradient\(#0053B9 0deg 180deg/);
  const idle = renderLiveMarker('1A', 'ctb', 0).querySelector('.live-bus-progress');
  assert.equal(idle.style.display, 'none');
});

const sampleBus = {
  id: 'uuid',
  route: '1A',
  bound: 'I',
  last_stop_id: 'AB057A63C24E990E',
  next_stop_id: '2946BA6CACA326DF',
  next_stop_seq: 3,
  progress: 0.63,
  departure_time_from_last_stop: 1795254599,
  predicted_arrival_at_next_stop: 1795254775,
  last_seen_timestamp: 1795254653,
  service_type_candidates: ['1'],
  speed_factor: 1.0,
};

const sampleStops = [
  { id: 'AB057A63C24E990E', lat: 22.3, lon: 114.1 },
  { id: '2946BA6CACA326DF', lat: 22.3, lon: 114.2 },
];

const sampleRoute = [
  [114.1, 22.3],
  [114.15, 22.3],
  [114.2, 22.3],
];

test('interpolates bus progress along the drawn route between official stops', () => {
  const position = interpolatePosition(sampleBus, sampleStops, sampleRoute);
  assert.ok(Math.abs(position[0] - 114.163) < 0.000001);
  assert.ok(Math.abs(position[1] - 22.3) < 0.000001);
});

test('clamps progress and matches tracker stop identifiers by official-id suffix', () => {
  const bus = {
    ...sampleBus,
    last_stop_id: `prefix-${sampleStops[0].id}`,
    next_stop_id: `prefix-${sampleStops[1].id}`,
    progress: 1.5,
  };
  const position = interpolatePosition(bus, sampleStops, sampleRoute);
  assert.ok(Math.abs(position[0] - 114.2) < 0.000001);
  assert.ok(Math.abs(position[1] - 22.3) < 0.000001);
});

test('falls back to straight-line interpolation when the route line is unavailable', () => {
  const position = interpolatePosition(sampleBus, sampleStops, []);
  assert.ok(Math.abs(position[0] - 114.163) < 0.000001);
  assert.ok(Math.abs(position[1] - 22.3) < 0.000001);
});

test('uses projected stop distances to follow the route geometry', () => {
  const stops = [
    { ...sampleStops[0], distance_along: 0 },
    { ...sampleStops[1], distance_along: 10300 },
  ];
  const route = [
    [114.1, 22.3],
    [114.15, 22.3],
    [114.2, 22.3],
  ];
  const position = interpolatePosition(
    { ...sampleBus, progress: 0.5 },
    stops,
    route,
  );
  assert.ok(Math.abs(position[0] - 114.15) < 0.001);
  assert.ok(Math.abs(position[1] - 22.3) < 0.000001);
});

test('advances bus progress smoothly between tracker updates', () => {
  const bus = {
    ...sampleBus,
    progress: 0.25,
    departure_time_from_last_stop: 100,
    predicted_arrival_at_next_stop: 200,
    _received_at: 100,
  };
  // Anchored on the sine ease-in-out curve through p=0.25: x0=1/3, and the
  // remaining curve is warped over the 100s left to the predicted arrival —
  // 30s in lands at x=1/3+2/3·0.3 ≈ 0.5523. Past the arrival the marker
  // keeps moving at the implied speed (x>1 → progress beyond 1, up to the
  // overshoot bound) rather than snapping to the next stop or freezing.
  assert.ok(Math.abs(advancedProgress(bus, 130) - 0.5522642) < 1e-6);
  assert.ok(Math.abs(advancedProgress(bus, 210) - 1.0666667) < 1e-6);
  assert.equal(advancedProgress(bus, 300), 1.15);
});

test('anchored advance reproduces the reported progress at receipt', () => {
  for (const progress of [0, 0.1, 0.5, 0.87, 1]) {
    const bus = {
      ...sampleBus,
      progress,
      departure_time_from_last_stop: 100,
      predicted_arrival_at_next_stop: 200,
      _received_at: 100,
    };
    assert.ok(Math.abs(advancedProgress(bus, 100) - progress) < 1e-9);
  }
});

test('external GMB vehicles replace snapshots and leave WebSocket tracking usable', () => {
  const sockets = [];
  const sandbox = {
    window: { hkMapLiveBuses: context.window.hkMapLiveBuses, cancelAnimationFrame() {}, clearTimeout() {} },
    WebSocket: class {
      constructor(url) { this.url = url; sockets.push(this); }
      close() { this.closed = true; }
    },
  };
  const source = readFileSync(`${__dirname}/map.js`, 'utf8').replace(
    '  if (Array.isArray(window.__hkMapCommandQueue))',
    '  window.liveState = () => ({ buses: [...liveBuses.values()], config: liveConfig });\n  if (Array.isArray(window.__hkMapCommandQueue))',
  );
  runMap(source, sandbox);
  const map = sandbox.window.hkMap;
  map.setLiveBuses({ route: '1A', direction: 'I', agencies: ['kmb'], stops: sampleStops });
  assert.match(sockets[0].url, /\/kmb\/1A$/);
  map.setGmbVehicles({ route: '1A', stops: sampleStops, vehicles: [{ ...sampleBus, last_seen_timestamp: Date.now() / 1000 }] });
  // Inferred vehicles share the session with the live tracker socket.
  assert.notEqual(sockets[0].closed, true);
  assert.equal(sandbox.window.liveState().buses.length, 1);
  assert.equal(sandbox.window.liveState().buses[0]._agency, 'eta');
  assert.ok(interpolatePosition(sandbox.window.liveState().buses[0], sampleStops, sampleRoute));
  // A stale/mismatched inferred push is rejected — it must never resurrect
  // a session or paint markers against another route's geometry.
  map.setGmbVehicles({ route: 'OTHER', stops: sampleStops, vehicles: [{ ...sampleBus, last_seen_timestamp: Date.now() / 1000 }] });
  assert.equal(sandbox.window.liveState().buses.length, 1);
  map.setGmbVehicles({ route: '1A', stops: sampleStops, vehicles: [] });
  assert.equal(sandbox.window.liveState().buses.length, 0);
  map.setGmbVehicles({ route: '1A', stops: sampleStops, vehicles: [{ ...sampleBus, last_seen_timestamp: 1 }] });
  assert.equal(sandbox.window.liveState().buses.length, 0);
  map.setLiveBuses({ route: 'A31', direction: 'O', agencies: ['kmb'], stops: sampleStops });
  assert.match(sockets[1].url, /\/kmb\/A31$/);
  sockets[1].onmessage({ data: 'invalid JSON' });
  assert.equal(sandbox.window.liveState().buses.length, 0);
  sockets[1].onmessage({ data: JSON.stringify({ active_buses: [{ ...sampleBus, route: 'A31', bound: 'O', last_seen_timestamp: Date.now() / 1000 }] }) });
  assert.equal(sandbox.window.liveState().buses.length, 1);
  map.setLiveBuses({});
  assert.equal(sockets[1].closed, true);
  assert.equal(sandbox.window.liveState().buses.length, 0);
});

test('ETA-inferred and tracked markers share identical Wheels styling', () => {
  const elements = [];
  const sandbox = {
    window: {},
    document: { createElement: createMockElement },
    maplibregl: {
      Marker: class {
        constructor({ element }) { this.element = element; elements.push(element); }
        setLngLat() { return this; }
        addTo() { return this; }
      },
    },
  };
  runMap(readFileSync(`${__dirname}/map.js`, 'utf8').replace(
    '  if (Array.isArray(window.__hkMapCommandQueue))',
    '  window.addLiveMarker = addLiveMarker;\n  if (Array.isArray(window.__hkMapCommandQueue))',
  ), sandbox);
  for (const agency of ['eta', 'kmb', 'ctb']) {
    sandbox.window.addLiveMarker(agency, agency, [114.1, 22.3], '1A', 0.5);
  }
  for (const element of elements) {
    assert.equal(element.className, 'live-bus-marker');
    assert.equal(element.children.some((child) => child.className === 'live-bus-pulse'), true);
    assert.equal(element.children.some((child) => child.className === 'live-bus-badge'), true);
    assert.equal(element.children.some((child) => child.className === 'live-bus-progress'), true);
    assert.equal(element.children.some((child) => child.className === 'live-bus-estimated-label'), false);
  }
  assert.equal(elements[0].style['--live-bus-color'], '#34C759');
  assert.equal(elements[1].style['--live-bus-color'], '#EE171F');
  assert.equal(elements[2].style['--live-bus-color'], '#0053B9');
});

test('GMB refresh preserves advanced progress only for the same vehicle and segment', () => {
  let now = 100;
  const sockets = [];
  const sandbox = {
    Date: { now: () => now * 1000 },
    window: {
      hkMapLiveBuses: context.window.hkMapLiveBuses,
      cancelAnimationFrame() {},
      clearTimeout() {},
      dispatchEvent() {},
    },
    CustomEvent: class {
      constructor(type, init) { this.type = type; Object.assign(this, init); }
    },
    WebSocket: class {
      constructor() { sockets.push(this); }
      close() {}
    },
  };
  runMap(readFileSync(`${__dirname}/map.js`, 'utf8').replace(
    '  if (Array.isArray(window.__hkMapCommandQueue))',
    '  window.buses = () => [...liveBuses.values()]; window.handleLiveMessage = handleLiveMessage;\n  if (Array.isArray(window.__hkMapCommandQueue))',
  ), sandbox);
  const snapshot = (overrides = {}) => ({
    ...sampleBus, progress: 0.1, departure_time_from_last_stop: 100,
    predicted_arrival_at_next_stop: 200, last_seen_timestamp: now, ...overrides,
  });
  // An inferred feed only feeds an existing live session — GMB routes open
  // one with no socket agencies.
  sandbox.window.hkMap.setLiveBuses({ route: '1A', direction: 'I', agencies: [], stops: sampleStops });
  const send = (bus) => sandbox.window.hkMap.setGmbVehicles({ route: '1A', stops: sampleStops, vehicles: [bus] });
  send(snapshot());
  now = 130;
  send(snapshot({ progress: 0 }));
  // x0 = acos(0.8)/π ≈ 0.2048, warped 30/100 through the remaining window →
  // eased ≈ 0.4115 — preserved, not the stale 0 the new snapshot reported.
  assert.ok(Math.abs(sandbox.window.buses()[0].progress - 0.4115343) < 1e-6);
  now = 160;
  send(snapshot({ progress: 0.2 }));
  assert.ok(Math.abs(sandbox.window.buses()[0].progress - 0.7704723) < 1e-6);
  send(snapshot({ next_stop_id: 'different', progress: 0.05 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.05);
  send(snapshot({ id: 'new-vehicle', progress: 0.02 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.02);
  send(snapshot({ progress: 0.8 }));
  now = 200;
  send(snapshot({ progress: 0.03, predicted_arrival_at_next_stop: 270 }));
  // The previous snapshot reached its arrival moment — the preserved
  // position wins so the marker never snaps backwards on a refresh.
  assert.equal(sandbox.window.buses()[0].progress, 1);
  send(snapshot({ progress: 1, predicted_arrival_at_next_stop: 270 }));
  send(snapshot({ progress: 0.04, predicted_arrival_at_next_stop: 280 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.04);
  send(snapshot({ progress: 0.8, predicted_arrival_at_next_stop: 280 }));
  send(snapshot({ progress: 0.05, predicted_arrival_at_next_stop: 400 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.05);
  sandbox.window.hkMap.setGmbVehicles({ route: '1A', vehicles: [] });
  send(snapshot({ progress: 0.01 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.01);
  for (const agency of ['kmb', 'ctb']) {
    sandbox.window.hkMap.setLiveBuses({ route: '1A', direction: 'I', agencies: [agency], stops: sampleStops });
    const sendTracker = progress => sockets.at(-1).onmessage({ data: JSON.stringify({ active_buses: [snapshot({ progress })] }) });
    sendTracker(0.8);
    now += 30;
    sendTracker(0.1);
    const tracked = sandbox.window.buses().find((bus) => bus._agency === agency);
    assert.equal(tracked.progress, 0.1);
  }
});

test('reuses route geometry calculations between frames and replaces them for new routes', () => {
  let trigCalls = 0;
  const math = Object.create(Math);
  math.sin = (value) => { trigCalls += 1; return Math.sin(value); };
  const cachedContext = { window: {}, Math: math };
  runInNewContext(readFileSync(`${__dirname}/map-live-buses.js`, 'utf8'), cachedContext);
  const interpolate = cachedContext.window.hkMapLiveBuses.interpolatePosition;
  for (const stops of [sampleStops, sampleStops.map((stop, index) => ({
    ...stop, distance_along: index * 10300,
  }))]) {
    const route = sampleRoute.map((point) => point.slice());
    interpolate(sampleBus, stops, route);
    const afterFirstFrame = trigCalls;
    const position = interpolate({ ...sampleBus, progress: 0.8 }, stops, route);
    assert.equal(trigCalls, afterFirstFrame);
    assert.ok(position[0] > 114.17);
    interpolate(sampleBus, stops, route.map((point) => point.slice()));
    assert.ok(trigCalls > afterFirstFrame);
  }
});

test('handles missing stops and degenerate route geometry', () => {
  assert.equal(interpolatePosition(sampleBus, [], sampleRoute), null);
  assert.equal(interpolatePosition(sampleBus, [{ id: sampleBus.last_stop_id, lat: null }], []), null);
  const stops = sampleStops.map((stop) => ({ ...stop, distance_along: 0 }));
  const position = interpolatePosition(sampleBus, stops, [[114.1, 22.3], [114.1, 22.3]]);
  assert.ok(Math.abs(position[0] - 114.163) < 0.000001);
});
