const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { test } = require('node:test');

const context = { window: {} };
runInNewContext(readFileSync(`${__dirname}/map-live-buses.js`, 'utf8'), context);
const { interpolatePosition } = context.window.hkMapLiveBuses;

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
