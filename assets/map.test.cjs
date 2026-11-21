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

async function setup() {
  const markers = [];
  const handlers = {};
  const map = {
    on(name, ...args) { handlers[name] = args.at(-1); },
    addSource() {}, addLayer() {}, addControl() {}, setPaintProperty() {}, easeTo() {},
    stop() {}, setPadding() {},
    getSource() { return { setData() {} }; },
  };
  class Marker {
    constructor(options) { this.options = options; markers.push(this); }
    setLngLat(coordinates) { this.coordinates = coordinates; return this; }
    addTo() { return this; }
    remove() { this.removed = true; }
  }
  const window = {
    maplibregl: {}, hkMapStyle: (style) => style,
    __hkMainCssReady: true, dispatchEvent() {}, addEventListener() {},
  };
  const context = {
    window, maplibregl: { Map: function () { return map; }, Marker, AttributionControl: class {} },
    MutationObserver: class { observe() {} },
    fetch: async () => ({ ok: true, json: async () => ({}) }),
    CustomEvent: class {},
    document: { documentElement: {}, querySelector: () => null, createElement: () => ({
      style: {}, children: [], appendChild(child) { this.children.push(child); },
    }) },
  };
  runInNewContext(readFileSync(`${__dirname}/map.js`, 'utf8'), context);
  await window.hkMap.init('map', {});
  handlers.load();
  return { api: window.hkMap, markers };
}

test('selected sign anchors its pole base without animating MapLibre positioning', async () => {
  const { api, markers } = await setup();
  api.setRoute([[114, 22], [115, 22]], '#ef4444');
  api.setStops([{ id: 'a', lon: 114.5, lat: 22 }]);
  api.selectStop('a');
  const marker = markers.at(-1);
  assert.equal(marker.options.anchor, 'bottom');
  assert.deepEqual(Array.from(marker.options.offset), [0, 0]);
  assert.deepEqual(Array.from(marker.coordinates), [114.5, 22]);
  const element = marker.options.element;
  assert.equal(element.className, undefined);
  assert.equal(element.style.color, '#ef4444');
  const sign = element.children[0];
  assert.equal(sign.className, 'map-pin-pop');
  assert.equal(sign.style.transformOrigin, 'bottom center');
  assert.match(sign.innerHTML, /M12 18V36/);
  assert.match(sign.innerHTML, /<rect/);
  api.selectStop(null);
  assert.equal(marker.removed, true);
});

test('empty, missing and invalid stops do not create selected markers', async () => {
  const { api, markers } = await setup();
  const before = markers.length;
  api.setStops([]);
  api.selectStop('missing');
  api.setStops([{ id: 'bad', lon: 'invalid', lat: 22 }]);
  api.selectStop('bad');
  assert.equal(markers.length, before);
});
