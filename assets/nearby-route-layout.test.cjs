const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { test } = require('node:test');

const css = readFileSync(`${__dirname}/main.css`, 'utf8');
const rule = selector => css.split(`${selector} {`)[1].split('}')[0];

test('nearby rows stack number, destination and stop like Wheels', () => {
  // Wheels rows are a vertical stack: route number on its own line, then
  // destination and stop name left-aligned underneath — not a two-column
  // number + description split.
  assert.match(rule('.nearby-row'), /flex-direction: column;/);
  assert.match(rule('.nearby-page'), /flex-direction: column;/);
  assert.match(rule('.nearby-eta'), /position: absolute;/);
  assert.match(rule('.nearby-eta'), /right: 0;/);
  assert.match(rule('.nearby-route-number'), /white-space: nowrap;/);
  assert.doesNotMatch(rule('.nearby-route-number'), /overflow:\s*hidden|text-overflow:\s*ellipsis/);
  assert.match(rule('.nearby-description'), /min-width: 0;/);
});

test('nearby ETA digits flip individually like Wheels split-flap', () => {
  assert.match(rule('.eta-digit'), /animation: eta-digit-flip/);
  assert.match(css, /@keyframes eta-digit-flip/);
  assert.match(css, /rotateX\(-90deg\)/);
});

test('desktop nearby pager drags scroll pages without activating the row click', () => {
  const app = readFileSync(`${__dirname}/../src/ui/app.rs`, 'utf8');
  assert.match(app, /__hkNearbyPagerBound/);
  assert.match(app, /closest\?\.\("\.nearby-row"\)/);
  assert.match(app, /querySelector\?\.\("\.nearby-pager"\)/);
  assert.match(app, /el\.style\.scrollSnapType = "none"/);
  assert.match(app, /if \(moved\) el\.dataset\.dragged = "1"/);
  assert.match(app, /event\.stopPropagation\(\);/);
  assert.match(app, /document\.addEventListener\("dragstart"/);
});
