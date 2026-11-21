const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { test } = require('node:test');

function harness() {
  const context = {
    window: { addEventListener() {}, matchMedia: () => ({ matches: false }) },
    document: { querySelector: () => null, documentElement: {} },
    MutationObserver: class { observe() {} },
    setTimeout, clearTimeout,
  };
  let source = readFileSync(`${__dirname}/map.js`, 'utf8');
  source = source.replace('function pointFeature(item)', `window.walk = (state) => {
      if ('location' in state) (state.verified === false ? window.hkMap.setFallbackLocation : window.hkMap.setUserLocation)(state.location[1], state.location[0], false);
      if ('selected' in state) selectedStop = state.selected;
      if ('stops' in state) stops = featureCollection(state.stops);
      return walkFeatures();
    };
    function pointFeature(item)`);
  runInNewContext(source, context);
  return context.window;
}

const stop = { id: 'a', kind: 'stop', lat: 22.3, lon: 114.17 };

test('walking line joins the user location to the selected stop', () => {
  const window = harness();
  const walk = window.walk({ location: [114.172, 22.301], selected: 'a', stops: [stop] });
  assert.equal(walk.features.length, 1);
  assert.deepEqual(JSON.parse(JSON.stringify(walk.features[0].geometry.coordinates)), [[114.172, 22.301], [114.17, 22.3]]);
});

test('no walking line without a location, a selected stop, or when the stop is far away', () => {
  assert.equal(harness().walk({ selected: 'a', stops: [stop] }).features.length, 0);
  assert.equal(harness().walk({ location: [114.172, 22.301], selected: null, stops: [stop] }).features.length, 0);
  assert.equal(harness().walk({ location: [114.3, 22.45], selected: 'a', stops: [stop] }).features.length, 0);
  assert.equal(harness().walk({ location: [114.172, 22.301], verified: false, selected: 'a', stops: [stop] }).features.length, 0);
});
