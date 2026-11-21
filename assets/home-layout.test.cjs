const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { test } = require('node:test');

const css = readFileSync(`${__dirname}/main.css`, 'utf8');
const rule = selector => {
  const body = css.split(`${selector} {`)[1]?.split('}')[0];
  assert.ok(body, `Missing ${selector}`);
  return body;
};

test('home chips float 17px above the sheet in both resting positions', () => {
  assert.match(rule('.home-overlay'), /--home-sheet-top: 57\.5vh;/);
  assert.match(rule('.home-overlay.sheet-expanded'), /--home-sheet-top: 17vh;/);
  assert.match(rule('.home-overlay'), /--home-chip-height: 42px;/);
  assert.match(rule('.home-overlay'), /--home-chip-sheet-gap: 17px;/);
  assert.match(rule('.mode-chip'), /height: var\(--home-chip-height\);/);
  assert.match(rule('.nearby-sheet'), /top: var\(--home-sheet-top\);/);
  assert.match(rule('.mode-chips'), /top: calc\(var\(--home-sheet-top\) - var\(--home-chip-height\) - var\(--home-chip-sheet-gap\)\);/);
  assert.doesNotMatch(rule('.home-overlay.sheet-expanded .mode-chips'), /\btop:/);
});

test('chips and sheet use the same motion to preserve the gap during snapping', () => {
  const transition = body => body.match(/transition: ([^;]+);/)[1];
  assert.equal(transition(rule('.mode-chips')), transition(rule('.nearby-sheet')));
});
