const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { test } = require('node:test');

test('adds one non-compact attribution control above the bottom sheets', async () => {
  const controls = [];
  let defaultAttribution;
  class Map {
    constructor(options) {
      defaultAttribution = options.attributionControl;
    }
    addControl(control, position) {
      controls.push({ control, position });
    }
    on() {}
  }
  class AttributionControl {
    constructor(options) {
      this.options = options;
    }
  }
  const maplibregl = { Map, AttributionControl };
  const window = {
    hkMapStyle: (style) => style,
    maplibregl,
    addEventListener() {},
    setTimeout: () => assert.fail('map initialization should not retry'),
  };
  const fetch = async () => ({ ok: true, json: async () => ({}) });
  runInNewContext(readFileSync(`${__dirname}/map.js`, 'utf8'), {
    window, maplibregl, fetch,
    document: { documentElement: {} },
    MutationObserver: class { observe() {} },
  });
  await window.hkMap.init('hk-transit-map');
  await window.hkMap.init('hk-transit-map');

  assert.equal(defaultAttribution, false);
  assert.equal(controls.length, 1);
  assert.equal(controls[0].position, 'top-left');
  assert.equal(controls[0].control.options.compact, false);
  assert.match(controls[0].control.options.customAttribution, /href="https:\/\/maplibre\.org\/"/);
});
