const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { test } = require('node:test');

function maplibreMocks(map, markers = []) {
  class Marker {
    constructor(options) { this.options = options; markers.push(this); }
    setLngLat(coordinates) { this.coordinates = coordinates; return this; }
    addTo() { return this; }
    remove() { this.removed = true; }
  }
  class AttributionControl {
    constructor(options) { this.options = options; }
  }
  return {
    maplibregl: { Map: function () { return map; }, Marker, AttributionControl, addProtocol() {} },
    pmtiles: { Protocol: class { constructor() { this.tile = () => {}; } add() {} }, PMTiles: class {} },
  };
}

const ICONS = {
  styleUrl: 'https://assets.local/mapstyles.json',
  pmtilesUrl: 'https://assets.local/hong-kong.pmtiles',
};

const mapFetch = async (url) => String(url).endsWith('.pmtiles')
  ? { ok: true, arrayBuffer: async () => new ArrayBuffer(0) }
  : { ok: true, json: async () => ({}) };

test('adds one compact attribution control above the bottom sheets', async () => {
  const controls = [];
  let defaultAttribution;
  const map = {
    attributionOptions: null,
    on() {},
    addControl(control, position) { controls.push({ control, position }); },
  };
  class Map {
    constructor(options) {
      defaultAttribution = options.attributionControl;
      return map;
    }
  }
  const { maplibregl, pmtiles } = maplibreMocks(map);
  maplibregl.Map = Map;
  const window = {
    hkMapStyle: (style) => style,
    maplibregl, pmtiles,
    addEventListener() {},
    setTimeout: () => assert.fail('map initialization should not retry'),
  };
  runInNewContext(readFileSync(`${__dirname}/map.js`, 'utf8'), {
    window, maplibregl, pmtiles, fetch: mapFetch,
    document: { documentElement: {}, querySelector: () => null },
    MutationObserver: class { observe() {} },
  });
  await window.hkMap.init('hk-transit-map', ICONS);
  await window.hkMap.init('hk-transit-map', ICONS);

  assert.equal(defaultAttribution, false);
  assert.equal(controls.length, 1);
  assert.equal(controls[0].position, 'bottom-left');
  assert.equal(controls[0].control.options.compact, true);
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
  const { maplibregl, pmtiles } = maplibreMocks(map, markers);
  const window = {
    maplibregl, pmtiles, hkMapStyle: (style) => style,
    __hkMainCssReady: true, dispatchEvent() {}, addEventListener() {},
    setTimeout: globalThis.setTimeout,
    matchMedia: () => ({ matches: false }),
  };
  const context = {
    window, maplibregl, pmtiles,
    MutationObserver: class { observe() {} },
    fetch: mapFetch,
    CustomEvent: class {},
    document: { documentElement: {}, querySelector: () => null, createElement: () => ({
      style: {}, children: [], appendChild(child) { this.children.push(child); },
      querySelector() { return null; },
      setAttribute() {},
    }) },
  };
  runInNewContext(readFileSync(`${__dirname}/map.js`, 'utf8'), context);
  await window.hkMap.init('map', ICONS);
  handlers.load();
  return { api: window.hkMap, markers };
}

test('selected sign anchors its lollipop without animating MapLibre positioning', async () => {
  const { api, markers } = await setup();
  api.setRoute([[114, 22], [115, 22]], '#EE171F');
  api.setStops([{ id: 'a', lon: 114.5, lat: 22 }]);
  api.selectStop('a');
  const marker = markers.at(-1);
  assert.equal(marker.options.anchor, 'center');
  assert.deepEqual(Array.from(marker.options.offset), [0, -25]);
  assert.deepEqual(Array.from(marker.coordinates), [114.5, 22]);
  const element = marker.options.element;
  assert.equal(element.className, undefined);
  assert.equal(element.style.color, '#EE171F');
  const sign = element.children[0];
  assert.equal(sign.className, 'map-pin-pop');
  assert.equal(sign.style.transformOrigin, 'bottom center');
  assert.match(sign.innerHTML, /cx="450" cy="339" r="256"/);
  assert.match(sign.innerHTML, /<rect x="282" y="244"/);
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

test('mtr stations snap onto the drawn track and adopt its colour', async () => {
  const markers = [];
  const handlers = {};
  const sources = new Map();
  const layers = new Map();
  const map = {
    on(name, ...args) { handlers[name] = args.at(-1); },
    addSource(id, source) { sources.set(id, { data: source.data, setData(data) { this.data = data; } }); },
    addLayer(layer) { layers.set(layer.id, layer); },
    addControl() {}, setPaintProperty() {}, easeTo() {}, stop() {}, setPadding() {},
    setLayoutProperty() {},
    getSource(id) { return sources.get(id) || null; },
    getLayer(id) { return layers.get(id) || null; },
    getZoom() { return 12; },
    getBounds() { return { getWest: () => 113, getEast: () => 115, getSouth: () => 21, getNorth: () => 23 }; },
  };
  const { maplibregl, pmtiles } = maplibreMocks(map, markers);
  const routes = {
    type: 'FeatureCollection',
    features: [{
      type: 'Feature',
      properties: { line_name: 'Island Line', color: '#0066CC' },
      geometry: { type: 'LineString', coordinates: [[114, 22], [115, 22]] },
    }],
  };
  const exits = [{ name_en: 'Central', name_zh: '中環', exit: 'A', lat: 22.28, lng: 114.16, barrierFree: true }];
  const fetch = async (url) => {
    const text = String(url);
    if (text.endsWith('.pmtiles')) return { ok: true, arrayBuffer: async () => new ArrayBuffer(0) };
    if (text.includes('routes')) return { ok: true, json: async () => routes };
    if (text.includes('exits')) return { ok: true, json: async () => exits };
    return { ok: true, json: async () => ({}) };
  };
  const rafQueue = [];
  const window = {
    maplibregl, pmtiles, hkMapStyle: (style) => style,
    __hkMainCssReady: true, dispatchEvent() {}, addEventListener() {},
    setTimeout: globalThis.setTimeout,
    requestAnimationFrame: (cb) => { rafQueue.push(cb); return rafQueue.length; },
    performance: { now: () => Date.now() },
  };
  const context = {
    window, maplibregl, pmtiles,
    MutationObserver: class { observe() {} },
    fetch,
    CustomEvent: class {},
    requestAnimationFrame: window.requestAnimationFrame,
    performance: window.performance,
    document: { documentElement: {}, querySelector: () => null, getElementById: () => null, createElement: () => ({
      style: {}, children: [], appendChild(child) { this.children.push(child); },
      querySelector() { return null; }, setAttribute() {},
    }), head: { appendChild() {} } },
  };
  runInNewContext(readFileSync(`${__dirname}/map.js`, 'utf8'), context);
  await window.hkMap.init('map', ICONS);
  handlers.load();
  // Station 500m north of the track, claimed by "Island Line".
  window.hkMap.setMtrOverlay({
    routesUrl: 'https://assets.local/mtr_routes.geojson',
    exitsUrl: 'https://assets.local/mtr_exits.json',
    exitIconUrl: 'https://assets.local/ExitMarker.svg',
    stations: {
      type: 'FeatureCollection',
      features: [{
        type: 'Feature',
        geometry: { type: 'Point', coordinates: [114.5, 22.002] },
        properties: { color: '#0075C2', lines: ['Island Line'] },
      }],
    },
    interchanges: { type: 'FeatureCollection', features: [] },
    enabled: true,
  });
  await new Promise((resolve) => setTimeout(resolve, 20));
  const stations = sources.get('mtr-stations');
  assert.ok(stations, 'mtr-stations source written');
  const point = stations.data.features[0].geometry.coordinates;
  assert.equal(point[1], 22, 'station dot sits exactly on the track');
  assert.equal(point[0], 114.5);
  assert.equal(stations.data.features[0].properties.color, '#0066CC', 'dot adopts drawn line colour');
  const exitsSource = sources.get('mtr-exits');
  assert.ok(exitsSource, 'mtr-exits source written');
  assert.equal(exitsSource.data.features[0].geometry.coordinates[0], 114.16);
  const exitsLayer = layers.get('mtr-exits-circle');
  assert.ok(exitsLayer, 'exits circle layer added');
  assert.equal(exitsLayer.minzoom, 13.5);
  assert.equal(exitsLayer.paint['circle-color'], '#00944F');
});

test('mtr exit markers track the camera when exits load before the map', async () => {
  const markers = [];
  const handlers = {};
  const sources = new Map();
  const layers = new Map();
  const map = {
    on(name, ...args) { handlers[name] = args.at(-1); },
    addSource(id, source) { sources.set(id, { data: source.data, setData(data) { this.data = data; } }); },
    addLayer(layer) { layers.set(layer.id, layer); },
    addControl() {}, setPaintProperty() {}, easeTo() {}, stop() {}, setPadding() {},
    setLayoutProperty() {},
    getSource(id) { return sources.get(id) || null; },
    getLayer(id) { return layers.get(id) || null; },
    getZoom() { return 12; },
    getBounds() { return { getWest: () => 113, getEast: () => 115, getSouth: () => 21, getNorth: () => 23 }; },
  };
  const { maplibregl, pmtiles } = maplibreMocks(map, markers);
  const routes = {
    type: 'FeatureCollection',
    features: [{
      type: 'Feature',
      properties: { line_name: 'Island Line', color: '#0066CC' },
      geometry: { type: 'LineString', coordinates: [[114, 22], [115, 22]] },
    }],
  };
  const exits = [{ name_en: 'Central', name_zh: '中環', exit: 'A', lat: 22.28, lng: 114.16, barrierFree: true }];
  const fetch = async (url) => {
    const text = String(url);
    if (text.endsWith('.pmtiles')) return { ok: true, arrayBuffer: async () => new ArrayBuffer(0) };
    if (text.includes('routes')) return { ok: true, json: async () => routes };
    if (text.includes('exits')) return { ok: true, json: async () => exits };
    return { ok: true, json: async () => ({}) };
  };
  const rafQueue = [];
  const window = {
    maplibregl, pmtiles, hkMapStyle: (style) => style,
    __hkMainCssReady: true, dispatchEvent() {}, addEventListener() {},
    setTimeout: globalThis.setTimeout,
    requestAnimationFrame: (cb) => { rafQueue.push(cb); return rafQueue.length; },
    performance: { now: () => Date.now() },
  };
  const context = {
    window, maplibregl, pmtiles,
    MutationObserver: class { observe() {} },
    fetch,
    CustomEvent: class {},
    requestAnimationFrame: window.requestAnimationFrame,
    performance: window.performance,
    document: { documentElement: {}, querySelector: () => null, getElementById: () => null, createElement: () => ({
      style: {}, children: [], appendChild(child) { this.children.push(child); },
      querySelector() { return null; }, setAttribute() {},
    }), head: { appendChild() {} } },
  };
  runInNewContext(readFileSync(`${__dirname}/map.js`, 'utf8'), context);
  // The exits download settles before the map exists.
  window.hkMap.setMtrOverlay({
    routesUrl: 'https://assets.local/mtr_routes.geojson',
    exitsUrl: 'https://assets.local/mtr_exits.json',
    exitIconUrl: 'https://assets.local/ExitMarker.svg',
    stations: {
      type: 'FeatureCollection',
      features: [{
        type: 'Feature',
        geometry: { type: 'Point', coordinates: [114.5, 22.002] },
        properties: { color: '#0075C2', lines: ['Island Line'] },
      }],
    },
    interchanges: { type: 'FeatureCollection', features: [] },
    enabled: true,
  });
  await new Promise((resolve) => setTimeout(resolve, 20));
  await window.hkMap.init('map', ICONS);
  handlers.load();
  assert.equal(typeof handlers.zoom, 'function', 'exit markers follow zoom');
  assert.ok(sources.get('mtr-exits'), 'mtr-exits source written');
});
