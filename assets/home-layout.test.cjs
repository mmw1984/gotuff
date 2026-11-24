const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { test } = require('node:test');

const css = readFileSync(`${__dirname}/main.css`, 'utf8');
const rule = selector => {
  const body = css.split(`\n${selector} {`)[1]?.split('}')[0];
  assert.ok(body, `Missing ${selector}`);
  return body;
};

test('home chips ride 17px above the sheet edge', () => {
  assert.match(rule(':root'), /--home-sheet-top: 60\.5vh;/);
  assert.match(rule('.home-overlay'), /--home-chip-height: 42px;/);
  assert.match(rule('.home-overlay'), /--home-chip-sheet-gap: 17px;/);
  assert.match(rule('.mode-chip'), /height: var\(--home-chip-height\);/);
  assert.match(rule('.nearby-sheet'), /top: var\(--home-sheet-top\);/);
  // Chips are anchored in document space just above the sheet edge — they
  // ride up with it as the overlay scrolls, then leave with the edge.
  assert.match(rule('.mode-chips'), /position: absolute;/);
  assert.match(rule('.mode-chips'), /top: calc\(var\(--home-sheet-top\) - var\(--home-chip-height\) - var\(--home-chip-sheet-gap\)\);/);
});

test('B search reveals its sheet and rows together over the home card', () => {
  const opening = 'html[data-search-anim="b"] .search-screen.search-fresh';
  assert.match(rule(`${opening} .search-surface`), /animation: search-b-shell-rise /);
  assert.match(rule('@keyframes search-b-shell-rise'), /from\s*\{\s*opacity: 0;/);
  assert.doesNotMatch(css, /search-b-(?:head|results-in)\b/);
});

test('search pill geometry uses stationary boxes with synchronized masks', () => {
  const fresh = '.search-screen.search-fresh';
  const closing = '.search-screen.search-closing';
  assert.match(rule(`html:not([data-search-anim="b"]) ${fresh} .search-morph-pill-mask::before`), /animation: search-pill-fill-open /);
  assert.match(rule(`html:not([data-search-anim="b"]) ${closing} .search-morph-pill-mask::before`), /animation: search-pill-fill-close /);
  assert.match(rule(`${fresh} .search-morph-clip`), /search-content-open /);
  assert.match(rule(`${closing} .search-morph-clip`), /search-content-close /);
  for (const [state, phase] of [[fresh, 'open'], [closing, 'close']]) {
    const clip = rule(`html[data-search-anim="b"] ${state} .search-keypad-clip`);
    assert.match(clip, new RegExp(`animation: search-b-bubble-${phase} `));
    const mask = rule(`html[data-search-anim="b"] ${state} .search-morph-pill-mask::before`);
    assert.match(mask, new RegExp(`animation: search-b-bubble-${phase}-inset `));
  }
  assert.doesNotMatch(css, /@keyframes search-(?:pill-box-|b-pill-)/);
});

test('B search derives bubble height from the keypad rows before the first paint', () => {
  const search = 'html[data-search-anim="b"] .search-screen';
  assert.match(rule(search), /--search-kbd-h: calc\([\s\S]*4 \* max\(var\(--keypad-digit-height\), var\(--keypad-digit-min-height\)\)/);
  assert.match(rule(`${search}:has(.keypad-letters)`), /--search-kbd-letters: calc\(var\(--keypad-letter-height\) \+ var\(--keypad-letter-gap\)\);/);
  assert.match(rule('.keypad-digits button'), /height: var\(--keypad-digit-height\);/);
  assert.match(rule('.keypad-letters'), /min-height: var\(--keypad-letter-height\);/);
  assert.match(rule(`${search} .search-results`), /padding-bottom: calc\(var\(--search-kbd-h\) \+ var\(--search-bubble-bottom\)\);/);
});

test('A holds the opening mask and content at their first keyframe until ready', () => {
  const gate = 'html:not([data-search-anim="b"]) .search-screen.search-fresh:not([data-search-morph-ready])';
  assert.match(rule(gate), /--search-open-play-state: paused;/);
  for (const layer of ['html:not([data-search-anim="b"]) .search-screen.search-fresh .search-morph-pill-mask::before', '.search-screen.search-fresh .search-morph-clip']) {
    assert.match(rule(layer), /animation-play-state: var\(--search-open-play-state, running\);/);
  }
});

test('A closing gradient and inset edge track the shrinking pill bounds', () => {
  const closing = 'html:not([data-search-anim="b"]) .search-screen.search-closing';
  const fill = rule('.search-morph-pill-mask::before');
  assert.match(fill, /background: var\(--search-pill-fill\);/);
  assert.match(fill, /box-shadow: var\(--search-pill-shadow\);/);
  assert.match(rule(`${closing} .search-morph-pill-mask::before`), /search-pill-fill-close 460ms var\(--search-morph-curve\) both;/);
  assert.match(css, /@keyframes search-pill-fill-close\s*\{\s*from \{ inset: 0; border-radius: var\(--search-to-radius, 28px\); box-shadow: var\(--search-card-shadow\); \}\s*to \{ inset: var\(--search-pill-insets\); border-radius: var\(--search-from-radius, 36px\); box-shadow: var\(--search-pill-shadow\); \}/);
});

test('B carries the visible keypad inside the same clipped bubble in both directions', () => {
  const search = 'html[data-search-anim="b"] .search-screen';
  const morph = `${search}:is(.search-fresh, .search-closing)`;
  assert.match(rule(`${search}.search-fresh:has(.search-keypad-clip) .search-morph-pill`), /display: none;/);
  assert.match(rule(`${search}.search-closing:has(.search-keypad-clip) .search-morph-pill`), /z-index: 3;/);
  assert.match(rule(`${search}.search-closing .search-morph-pill-mask`), /background: transparent;/);
  assert.match(rule(`${morph} .search-keypad-fill`), /background: var\(--search-pill-fill\);/);
  assert.match(rule(`${search}.search-fresh .search-keypad-fill`), /animation: search-b-bubble-open-inset 460ms var\(--search-morph-curve\) both;/);
  assert.match(rule(`${search}.search-closing .search-keypad-fill`), /animation: search-b-bubble-close-inset 300ms var\(--search-morph-curve\) both;/);
  assert.match(rule(`${morph} .search-keypad-clip`), /will-change: clip-path;/);
  const opening = rule(`${search}.search-fresh .route-keypad`);
  const closing = rule(`${search}.search-closing .route-keypad`);
  assert.match(opening, /--search-keypad-from: var\(--search-label-x\), var\(--search-zero-to-pill-y\);/);
  assert.match(opening, /animation: search-b-keypad-travel 460ms var\(--search-morph-curve\) both;/);
  assert.match(closing, /--search-keypad-from: 0px, var\(--search-drag-delta, 0px\);/);
  assert.match(closing, /--search-keypad-to: var\(--search-label-x\), var\(--search-zero-to-pill-y\);/);
  assert.match(closing, /search-b-keypad-travel 300ms var\(--search-morph-curve\) both,/);
  assert.match(closing, /search-b-keypad-fade 300ms ease-out both;/);
  assert.match(rule(`${search}.search-fresh .search-keypad-clip`), /animation: search-b-bubble-open 460ms var\(--search-morph-curve\) both;/);
  assert.match(rule(`${search}.search-closing .search-keypad-clip`), /animation: search-b-bubble-close 300ms var\(--search-morph-curve\) both;/);
  assert.match(rule(`${search}.search-closing .search-surface`), /animation: search-b-shell-out 300ms ease-in-out both;/);
  // The surface fades in place — it must not slide down pretending to
  // be the home card; the only thing sliding is the real nearby sheet.
  assert.doesNotMatch(css, /@keyframes search-b-shell-out \{[\s\S]*?to \{\s*transform: translateY\(var\(--search-home-top/);
  // The card that lands is the real nearby sheet — it drops from the
  // raised edge back to its dock (search-b-home-drop), not held static.
  assert.match(
    rule(`${search.replace('search-screen', 'app-shell:has(.search-screen')}.search-closing) .nearby-sheet`),
    /animation: search-b-home-drop 300ms cubic-bezier\(0\.3, 0\.8, 0\.3, 1\) both;/,
  );
  // The pill caption is fully in by 30% — overlapping the keys' fade
  // (gone by 25%) so the bubble never shows as an empty capsule.
  assert.match(
    rule(`${search}.search-closing .search-morph-pill-label`),
    /animation: search-b-pill-label-close 300ms ease-out both;/,
  );
  assert.doesNotMatch(css, /search-b-kbd-keys-(?:in|out|return)/);
});

test('home sheet expands by scrolling, same model as the route sheet', () => {
  // The overlay is the scroll container; touches pass through except on the
  // sheet — identical to .route-detail on the route page.
  const overlay = rule('.home-overlay');
  assert.match(overlay, /overflow-y: auto;/);
  assert.match(overlay, /pointer-events: none;/);
  const sheet = rule('.nearby-sheet');
  assert.match(sheet, /position: absolute;/);
  assert.match(sheet, /min-height: 100vh;/);
  assert.match(sheet, /pointer-events: auto;/);
  // No snapping animation — position is scroll-driven.
  assert.doesNotMatch(sheet, /transition:/);
});
