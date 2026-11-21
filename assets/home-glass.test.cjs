const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { test } = require('node:test');

const css = readFileSync(`${__dirname}/main.css`, 'utf8');
const rule = (selector) => css.slice(css.lastIndexOf(`${selector} {`)).split('}')[0];

test('home glass has translucent controls and prefixed WebView backdrop blur', () => {
  const controls = rule('.home-actions .search-pill');
  assert.match(controls, /rgba\(255, 255, 255, 0\.28\)/);
  assert.match(controls, /-webkit-backdrop-filter: blur\(12px\)/);
  assert.match(controls, /\n  backdrop-filter: blur\(12px\)/);
});

test('progressive layers grow blur downward without intercepting home actions', () => {
  assert.match(rule('.home-overlay::before'), /blur\(6px\)/);
  assert.match(rule('.home-overlay::after'), /blur\(18px\)/);
  assert.match(rule('.home-overlay::after'), /transparent 25%, #000 100%/);
  assert.match(rule('.home-overlay::before'), /saturate\(0\)/);
  assert.match(rule('.home-overlay::after'), /saturate\(0\)/);
  assert.match(rule('.home-overlay::after'), /rgba\(255, 255, 255, 0\.18\)/);
  assert.match(rule('.home-overlay::before,\n.home-overlay::after'), /pointer-events: none/);
  assert.ok(Number(rule('.home-overlay::before').match(/z-index: (\d+)/)[1]) > Number(rule('.nearby-sheet').match(/z-index: (\d+)/)[1]));
  assert.ok(Number(css.match(/\.home-actions \{[^}]*z-index: (\d+)/)[1]) > Number(rule('.home-overlay::after').match(/z-index: (\d+)/)[1]));
});

test('nearby rows extend under glass with end clearance inside the scroller', () => {
  const sheet = rule('.nearby-sheet');
  assert.match(sheet, /bottom: 0/);
  assert.match(sheet, /padding: 0;/);
  assert.doesNotMatch(sheet, /mask-image/);
  assert.doesNotMatch(css, /\.home-overlay \.nearby-sheet\s*\{/);
  const list = rule('.nearby-list');
  assert.match(list, /flex: 1/);
  assert.match(list, /overflow-y: auto/);
  assert.match(list, /padding-bottom: calc\(max\(env\(safe-area-inset-bottom, 0px\), var\(--sab, 0px\)\) \+ 118px\)/);
  assert.match(list, /scroll-padding-bottom: calc/);
  assert.match(rule('.home-page,\n.home-overlay,\n.home-actions'), /background: transparent/);
});
