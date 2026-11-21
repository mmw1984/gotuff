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

function renderLiveMarker(routeNumber, agency = 'ctb') {
  const source = readFileSync(`${__dirname}/map.js`, 'utf8');
  const start = source.indexOf('  function addLiveMarker(');
  const end = source.indexOf('  function updateLiveBusPositions(', start);
  const markers = new Map();
  const createElement = (tagName) => ({
    tagName,
    children: [],
    style: { setProperty() {} },
    appendChild(child) { this.children.push(child); },
    append(...children) { this.children.push(...children); },
  });
  const sandbox = {
    document: { createElement },
    markerIcons: { liveBus: 'bus.svg' },
    map: {},
    liveMarkers: markers,
    maplibregl: { Marker: class {
      setLngLat() { return this; }
      addTo() { return this; }
    } },
  };
  runInNewContext(`${source.slice(start, end)}; this.render = addLiveMarker;`, sandbox);
  sandbox.render('bus', agency, [114.1, 22.3], routeNumber);
  return markers.get('bus').element.children[1];
}

test('live marker displays route number safely in operator colour', () => {
  for (const route of ['1A', 'A123', '<img src=x>']) {
    const badge = renderLiveMarker(route);
    assert.equal(badge.textContent, route);
    assert.equal(badge.children.length, 0);
    assert.equal(badge.style.backgroundColor, '#0053B9');
  }
  assert.equal(renderLiveMarker('1A', 'kmb').style.backgroundColor, '#EF4444');
});

test('live marker falls back to bus icon for missing or empty route numbers', () => {
  for (const route of [undefined, null, '']) {
    const badge = renderLiveMarker(route);
    assert.equal(badge.children[0].tagName, 'img');
    assert.equal(badge.children[0].src, 'bus.svg');
  }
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
  assert.equal(advancedProgress(bus, 130), 0.55);
  assert.equal(advancedProgress(bus, 300), 1);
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
  map.setGmbVehicles({ stops: sampleStops, vehicles: [{ ...sampleBus, last_seen_timestamp: Date.now() / 1000 }] });
  assert.equal(sockets[0].closed, true);
  assert.equal(sandbox.window.liveState().buses.length, 1);
  assert.equal(sandbox.window.liveState().buses[0]._agency, 'gmb');
  assert.ok(interpolatePosition(sandbox.window.liveState().buses[0], sampleStops, sampleRoute));
  map.setGmbVehicles({ stops: sampleStops, vehicles: [] });
  assert.equal(sandbox.window.liveState().buses.length, 0);
  map.setGmbVehicles({ stops: sampleStops, vehicles: [{ ...sampleBus, last_seen_timestamp: 1 }] });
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

test('GMB markers are faded and labelled estimated without changing KMB or CTB', () => {
  const elements = [];
  const sandbox = {
    window: {},
    document: {
      createElement() {
        return {
          children: [],
          style: { setProperty() {} },
          appendChild(child) { this.children.push(child); },
        };
      },
    },
    maplibregl: {
      Marker: class {
        constructor({ element }) { this.element = element; elements.push(element); }
        setLngLat() { return this; }
        addTo() { this.element.style.opacity = '1'; return this; }
      },
    },
  };
  runMap(readFileSync(`${__dirname}/map.js`, 'utf8').replace(
    '  if (Array.isArray(window.__hkMapCommandQueue))',
    '  window.addLiveMarker = addLiveMarker;\n  if (Array.isArray(window.__hkMapCommandQueue))',
  ), sandbox);
  for (const agency of ['gmb', 'kmb', 'ctb']) {
    sandbox.window.addLiveMarker(agency, agency, [114.1, 22.3]);
  }
  assert.match(elements[0].className, /live-bus-estimated/);
  assert.equal(elements[0].style.opacity, '1');
  assert.equal(elements[0].children.find(child => child.className === 'live-bus-badge').style.opacity, '0.6');
  assert.equal(elements[0].children.find(child => child.className === 'live-bus-estimated-label').style.opacity, '0.6');
  assert.equal(elements[0].children.some(child => child.className === 'live-bus-pulse'), false);
  assert.equal(elements[0].children.find(child => child.className === 'live-bus-estimated-label').textContent, '預計');
  for (const element of elements.slice(1)) {
    assert.equal(element.className, 'live-bus-marker');
    assert.equal(element.style.opacity, '1');
    assert.equal(element.children.find(child => child.className === 'live-bus-badge').style.opacity, undefined);
    assert.equal(element.children.some(child => child.className === 'live-bus-pulse'), true);
    assert.equal(element.children.some(child => child.className === 'live-bus-estimated-label'), false);
  }
});

test('GMB refresh preserves advanced progress only for the same vehicle and segment', () => {
  let now = 100;
  const sockets = [];
  const sandbox = {
    Date: { now: () => now * 1000 },
    window: { hkMapLiveBuses: context.window.hkMapLiveBuses, cancelAnimationFrame() {}, clearTimeout() {} },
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
  const send = (bus) => sandbox.window.hkMap.setGmbVehicles({ stops: sampleStops, vehicles: [bus] });
  send(snapshot());
  now = 130;
  send(snapshot({ progress: 0 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.4);
  now = 160;
  send(snapshot({ progress: 0.2 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.7);
  send(snapshot({ next_stop_id: 'different', progress: 0.05 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.05);
  send(snapshot({ id: 'new-vehicle', progress: 0.02 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.02);
  send(snapshot({ progress: 0.8 }));
  now = 200;
  send(snapshot({ progress: 0.03, predicted_arrival_at_next_stop: 270 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.03);
  send(snapshot({ progress: 1, predicted_arrival_at_next_stop: 270 }));
  send(snapshot({ progress: 0.04, predicted_arrival_at_next_stop: 280 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.04);
  send(snapshot({ progress: 0.8, predicted_arrival_at_next_stop: 280 }));
  send(snapshot({ progress: 0.05, predicted_arrival_at_next_stop: 400 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.05);
  sandbox.window.hkMap.setGmbVehicles({ vehicles: [] });
  send(snapshot({ progress: 0.01 }));
  assert.equal(sandbox.window.buses()[0].progress, 0.01);
  for (const agency of ['kmb', 'ctb']) {
    sandbox.window.hkMap.setLiveBuses({ route: '1A', direction: 'I', agencies: [agency], stops: sampleStops });
    const sendTracker = progress => sockets.at(-1).onmessage({ data: JSON.stringify({ active_buses: [snapshot({ progress })] }) });
    sendTracker(0.8);
    now += 30;
    sendTracker(0.1);
    assert.equal(sandbox.window.buses()[0].progress, 0.1);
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
