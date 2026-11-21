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
  assert.match(controls, /0 4px 16px rgba\(0, 0, 0, 0\.12\)/);
});

test('progressive layers grow blur downward without intercepting home actions', () => {
  for (const [selector, radius] of [['.home-bottom-glass::before', 2], ['.home-bottom-glass-blur', 8], ['.home-bottom-glass::after', 20]]) {
    const layer = rule(selector);
    assert.match(layer, new RegExp(`-webkit-backdrop-filter: blur\\(${radius}px\\) saturate\\(0\\)`));
    assert.match(layer, /-webkit-mask-image: linear-gradient/);
    assert.match(layer, /\n  mask-image: linear-gradient/);
  }
  assert.match(rule('.home-bottom-glass::before'), /blur\(2px\)/);
  assert.match(rule('.home-bottom-glass-blur'), /blur\(8px\)/);
  assert.match(rule('.home-bottom-glass::after'), /blur\(20px\)/);
  assert.match(rule('.home-bottom-glass::after'), /transparent 15%, #000 55%/);
  assert.match(rule('.home-bottom-glass::before'), /saturate\(0\)/);
  assert.match(rule('.home-bottom-glass::after'), /saturate\(0\)/);
  assert.match(rule('.home-bottom-glass::after'), /rgba\(255, 255, 255, 0\.78\) 55%/);
  assert.match(rule('.home-bottom-glass::after'), /rgba\(255, 255, 255, 0\.85\)/);
  assert.match(rule('.home-bottom-glass::before,\n.home-bottom-glass-blur,\n.home-bottom-glass::after'), /pointer-events: none/);
  assert.ok(Number(rule('.home-bottom-glass').match(/z-index: (\d+)/)[1]) > Number(rule('.nearby-sheet').match(/z-index: (\d+)/)[1]));
  assert.ok(Number(css.match(/\.home-actions \{[^}]*z-index: (\d+)/)[1]) > Number(rule('.home-bottom-glass').match(/z-index: (\d+)/)[1]));
});

test('glass is clipped to an app-relative footer rather than the viewport or buttons', () => {
  const glass = rule('.home-bottom-glass');
  assert.match(glass, /position: absolute/);
  for (const side of ['left', 'right', 'bottom']) assert.match(glass, new RegExp(`${side}: 0;`));
  assert.match(rule('.home-overlay'), /--home-glass-height: 231px/);
  assert.match(glass, /height: calc\(var\(--home-glass-height\) \+ max\(env\(safe-area-inset-bottom/);
  assert.match(glass, /overflow: hidden/);
  assert.match(glass, /pointer-events: none/);
  assert.doesNotMatch(glass, /background:|mask-image:|filter:|opacity:/);
  assert.match(rule('.home-bottom-glass::before,\n.home-bottom-glass-blur,\n.home-bottom-glass::after'), /inset: 0/);
  assert.doesNotMatch(css, /\.home-overlay::(?:before|after)/);
  const app = readFileSync(`${__dirname}/../src/ui/app.rs`, 'utf8');
  assert.match(app, /div \{ class: "home-bottom-glass", aria_hidden: "true",\s+div \{ class: "home-bottom-glass-blur" \}\s+\}\s+div \{ class: "home-actions"/);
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
  assert.match(list, /padding-bottom: calc\(max\(env\(safe-area-inset-bottom, 0px\), var\(--sab, 0px\)\) \+ var\(--home-glass-height\)\)/);
  assert.match(list, /scroll-padding-bottom: calc/);
  assert.match(rule('.home-page,\n.home-overlay,\n.home-actions'), /background: transparent/);
});
