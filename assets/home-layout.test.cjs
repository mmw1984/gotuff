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
  assert.match(rule('.home-overlay'), /--home-sheet-top: 60\.5vh;/);
  assert.match(rule('.home-overlay'), /--home-chip-height: 42px;/);
  assert.match(rule('.home-overlay'), /--home-chip-sheet-gap: 17px;/);
  assert.match(rule('.mode-chip'), /height: var\(--home-chip-height\);/);
  assert.match(rule('.nearby-sheet'), /top: var\(--home-sheet-top\);/);
  // Chips are anchored in document space just above the sheet edge — they
  // ride up with it as the overlay scrolls, then leave with the edge.
  assert.match(rule('.mode-chips'), /position: absolute;/);
  assert.match(rule('.mode-chips'), /top: calc\(var\(--home-sheet-top\) - var\(--home-chip-height\) - var\(--home-chip-sheet-gap\)\);/);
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
