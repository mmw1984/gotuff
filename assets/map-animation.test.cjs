const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { test } = require('node:test');

test('live animation sleeps without buses, resumes on data, and stops after expiry or clear', async () => {
  const frames = new Map();
  const timers = new Map();
  const sockets = [];
  const handlers = {};
  let now = 1000000;
  let frameId = 0;
  let timerId = 0;
  class Marker {
    setLngLat() { return this; }
    addTo() { return this; }
    remove() {}
  }
  const window = {
    __hkMainCssReady: true,
    hkMapStyle: (style) => style,
    hkMapLiveBuses: { interpolatePosition: () => [114.1, 22.3] },
    requestAnimationFrame: (callback) => { frames.set(++frameId, callback); return frameId; },
    cancelAnimationFrame: (id) => frames.delete(id),
    setTimeout: (callback) => { timers.set(++timerId, callback); return timerId; },
    clearTimeout: (id) => timers.delete(id),
    dispatchEvent() {},
    addEventListener() {},
  };
  const maplibregl = {
    Map: class {
      addControl() {}
      on(event, handler) { if (typeof handler === 'function') handlers[event] = handler; }
      addSource() {}
      addLayer() {}
      addControl() {}
      getSource() { return { setData() {} }; }
    },
    AttributionControl: class {},
    Marker,
    AttributionControl: class {},
  };
  window.maplibregl = maplibregl;
  const element = () => ({ style: { setProperty() {} }, append() {}, appendChild() {} });
  runInNewContext(readFileSync(`${__dirname}/map.js`, 'utf8'), {
    window, maplibregl, console,
    Date: { now: () => now },
    CustomEvent: class {},
    document: { createElement: element, querySelector: () => null, documentElement: {} },
    MutationObserver: class { observe() {} },
    fetch: async () => ({ ok: true, json: async () => ({}) }),
    WebSocket: class { constructor() { sockets.push(this); } close() {} },
  });
  await window.hkMap.init('map');
  assert.equal(timers.size, 0);
  handlers.load();
  window.hkMap.setLiveBuses({ route: '1A', direction: 'I', agencies: ['kmb'], stops: [] });
  assert.equal(frames.size, 0);
  const socket = sockets[0];
  socket.onmessage({ data: 'not JSON' });
  socket.onmessage({ data: JSON.stringify({ active_buses: [] }) });
  assert.equal(frames.size, 0);
  const sendBus = () => socket.onmessage({ data: JSON.stringify({ active_buses: [{
    id: 'bus', route: '1A', bound: 'I', last_seen_timestamp: now / 1000,
  }] }) });
  const runFrame = () => {
    const [id, callback] = frames.entries().next().value;
    frames.delete(id);
    callback();
  };
  sendBus();
  sendBus();
  assert.equal(frames.size, 1);
  runFrame();
  assert.equal(frames.size, 1);
  now += 181000;
  runFrame();
  assert.equal(frames.size, 0);
  sendBus();
  assert.equal(frames.size, 1);
  socket.onclose();
  assert.equal(timers.size, 1);
  window.hkMap.clear();
  assert.equal(frames.size, 0);
  assert.equal(timers.size, 0);
});
