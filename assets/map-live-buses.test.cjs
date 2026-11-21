const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { test } = require('node:test');

const context = { window: {} };
runInNewContext(readFileSync(`${__dirname}/map-live-buses.js`, 'utf8'), context);
const { advancedProgress, interpolatePosition } = context.window.hkMapLiveBuses;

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
