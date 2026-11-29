const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { test } = require('node:test');

const css = readFileSync(`${__dirname}/main.css`, 'utf8');
// Anchor at line start so `body.spring-back .home-bottom-glass {` and similar
// qualified selectors can't shadow the base rule being asserted.
const rule = (selector) => css.slice(css.lastIndexOf(`\n${selector} {`) + 1).split('}')[0];

test('home controls are solid pills over the blurred glass footer', () => {
  const shared = rule('.round-action,\n.search-pill');
  // The fill is a shared custom property so the search morph can paint the
  // identical pill surface on the page's ::before.
  assert.match(shared, /background: var\(--search-pill-fill\)/);
  assert.match(css, /--search-pill-fill: linear-gradient\(180deg, #fefefe/);
  assert.match(shared, /border: none/);
  assert.match(shared, /box-shadow: var\(--search-pill-shadow\)/);
  assert.match(css, /--search-pill-shadow: 0 4px 30px rgba\(0, 0, 0, 0\.3\)/);
  assert.match(rule('.round-action'), /border-radius: 1000px/);
  assert.match(rule('.search-pill'), /border-radius: 1000px/);
});

test('bottom edge is a plain white fade like Wheels, not a frosted rectangle', () => {
  const fade = rule('.home-bottom-glass::before');
  // One white gradient layer, extending above the bar so rows dissolve out.
  assert.match(fade, /inset: -40px 0 0/);
  assert.match(fade, /background: linear-gradient\(\s*to bottom/);
  assert.match(fade, /rgba\(255, 255, 255, 0\)/);
  assert.match(fade, /#fff 85%/);
  assert.match(fade, /pointer-events: none/);
  // No blur/desaturate layers — they turned row text into a murky slab.
  assert.doesNotMatch(css, /home-bottom-glass-blur/);
  const glassBlock = css.slice(css.indexOf('.home-bottom-glass {'), css.indexOf('.home-actions'));
  assert.doesNotMatch(glassBlock, /backdrop-filter|mask-image/);
  assert.ok(Number(rule('.home-bottom-glass').match(/z-index: (\d+)/)[1]) > Number(rule('.nearby-sheet').match(/z-index: (\d+)/)[1]));
  assert.ok(Number(css.match(/\.home-actions \{[^}]*z-index: (\d+)/)[1]) > Number(rule('.home-bottom-glass').match(/z-index: (\d+)/)[1]));
});

test('glass is an app-relative footer fade, pointer-transparent, above the sheet', () => {
  const glass = rule('.home-bottom-glass');
  assert.match(glass, /position: fixed/);
  for (const side of ['left', 'right', 'bottom']) assert.match(glass, new RegExp(`${side}: 0;`));
  assert.match(rule('.home-overlay'), /--home-glass-height: 104px/);
  assert.match(glass, /height: calc\(var\(--home-glass-height\) \+ max\(env\(safe-area-inset-bottom/);
  assert.match(glass, /pointer-events: none/);
  // During the spring reveal it fades in — never rises as a lagging slab.
  assert.match(rule('body.spring-back .home-bottom-glass'), /home-glass-fade/);
  const app = readFileSync(`${__dirname}/../src/ui/app.rs`, 'utf8');
  assert.match(app, /div \{ class: "home-bottom-glass", aria_hidden: "true" \}\s+div \{ class: "home-actions"/);
});

test('nearby rows extend under glass with end clearance inside the scroller', () => {
  const sheet = rule('.nearby-sheet');
  assert.match(sheet, /top: var\(--home-sheet-top\)/);
  assert.match(sheet, /padding: 0;/);
  assert.doesNotMatch(sheet, /mask-image/);
  assert.doesNotMatch(css, /\.home-overlay \.nearby-sheet\s*\{/);
  const list = rule('.nearby-list');
  assert.match(list, /flex-direction: column/);
  assert.match(list, /padding-bottom: calc\(max\(env\(safe-area-inset-bottom, 0px\), var\(--sab, 0px\)\) \+ var\(--home-glass-height\)\)/);
  assert.match(list, /scroll-padding-bottom: calc/);
  // The overlay is the scroller — the list itself flows inside it.
  assert.match(rule('.home-overlay'), /overflow-y: auto/);
  assert.match(rule('.home-page,\n.home-overlay,\n.home-actions'), /background: transparent/);
});
