const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { test } = require('node:test');
const source = readFileSync(`${__dirname}/overscroll.js`, 'utf8');

function setup(horizontal = false, reducedMotion = false) {
  const listeners = {};
  const timers = [];
  const classes = new Set();
  const values = {};
  const el = {
    scrollTop: 0, scrollLeft: 0, scrollHeight: 600, clientHeight: 200,
    scrollWidth: 600, clientWidth: 200,
    matches: selector => selector.includes(horizontal ? '.mode-chips' : '.nearby-list'),
    closest: () => el,
    contains: target => target === el,
    classList: {
      add: value => classes.add(value), remove: value => classes.delete(value),
      contains: value => classes.has(value),
      toggle: (value, on) => on ? classes.add(value) : classes.delete(value),
    },
    style: { setProperty: (key, value) => { values[key] = value; }, removeProperty: key => { delete values[key]; } },
  };
  const reduced = { matches: reducedMotion };
  const context = {
    window: { matchMedia: () => reduced }, Date, setTimeout: callback => timers.push(callback),
    document: { addEventListener: (type, callback) => { listeners[type] = callback; } },
  };
  runInNewContext(source, context);
  function emit(type, x = 0, y = 0, extra = {}) {
    const event = {
      target: el, touches: [{ clientX: x, clientY: y }], cancelable: true,
      preventDefault() { this.prevented = true; }, stopPropagation() { this.stopped = true; }, ...extra,
    };
    listeners[type](event);
    return event;
  }
  return { el, values, classes, emit, timers, reduced, context, listeners };
}

test('vertical edges damp and spring back, without activating a tapped row', () => {
  for (const bottom of [false, true]) {
    const s = setup();
    s.el.scrollTop = bottom ? 400 : 0;
    s.emit('touchstart');
    assert.equal(s.emit('touchmove', 0, bottom ? -100 : 100).prevented, true);
    const offset = parseFloat(s.values['--edge-y']);
    assert.ok(Math.abs(offset) > 0 && Math.abs(offset) < 48);
    assert.equal(Math.sign(offset), bottom ? -1 : 1);
    s.emit('touchend');
    assert.equal(s.values['--edge-y'], '0px');
    assert.ok(s.classes.has('edge-return'));
    assert.equal(s.emit('click').stopped, true);
    s.timers.forEach(callback => callback());
    assert.deepEqual(s.values, {});
  }
});

test('horizontal rows bounce at both edges, including a non-overflowing letter row', () => {
  for (const extent of [0, 400]) {
    for (const right of [false, true]) {
      const s = setup(true);
      s.el.scrollWidth = s.el.clientWidth + extent;
      s.el.scrollLeft = right ? extent : 0;
      s.emit('touchstart');
      assert.equal(s.emit('touchmove', right ? -90 : 90).prevented, true);
      assert.equal(Math.sign(parseFloat(s.values['--edge-x'])), right ? -1 : 1);
      s.emit('touchcancel');
      assert.equal(s.values['--edge-x'], '0px');
    }
  }
});

test('native scrolling, perpendicular gestures and taps are not intercepted', () => {
  const s = setup();
  s.el.scrollTop = 100;
  s.emit('touchstart');
  assert.equal(s.emit('touchmove', 0, 60).prevented, undefined);
  s.emit('touchend');
  assert.equal(s.emit('click').prevented, undefined);
  s.emit('touchstart');
  assert.equal(s.emit('touchmove', 90, 0).prevented, undefined);
  assert.deepEqual(s.values, {});
});

test('fade tracks position and reduced motion disables bounce', () => {
  const s = setup(false, true);
  s.el.scrollTop = 10;
  s.emit('scroll');
  assert.ok(s.classes.has('scroll-top-fade'));
  s.el.scrollTop = 0;
  s.emit('scroll');
  assert.ok(!s.classes.has('scroll-top-fade'));
  s.emit('touchstart');
  assert.equal(s.emit('touchmove', 0, 80).prevented, undefined);
  assert.deepEqual(s.values, {});
});

test('empty space, multitouch and noncancelable moves are safe; installation is idempotent', () => {
  const s = setup();
  const before = s.listeners.touchstart;
  runInNewContext(source, s.context);
  assert.equal(s.listeners.touchstart, before);
  s.emit('touchstart', 0, 0, { target: {} });
  s.emit('touchmove', 0, 90);
  s.emit('touchstart');
  assert.equal(s.emit('touchmove', 0, 90, { cancelable: false }).prevented, undefined);
  s.emit('touchmove', 0, 90, { touches: [{}, {}] });
  assert.deepEqual(s.values, {});
});
