const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { test } = require('node:test');

const css = readFileSync(`${__dirname}/main.css`, 'utf8');
const rule = selector => css.split(`${selector} {`)[1].split('}')[0];

test('nearby rows stack number, destination and stop beside a non-overlapping ETA column', () => {
  // Wheels rows stack route number above destination and stop name on the
  // left while reserving an auto-sized ETA column on the right so long
  // destinations and wide arrival labels ("Now") never overlap or clip.
  assert.match(rule('.nearby-row'), /flex-direction: column;/);
  assert.match(rule('.nearby-page'), /display: grid;/);
  assert.match(rule('.nearby-page'), /grid-template-columns: minmax\(0, 1fr\) auto;/);
  assert.match(rule('.nearby-page'), /flex: 0 0 100%;/);
  assert.match(rule('.nearby-eta'), /grid-column: 2;/);
  assert.match(rule('.nearby-eta'), /grid-row: 1 \/ -1;/);
  assert.match(rule('.nearby-eta.live .nearby-eta-wrap'), /padding-inline: 16px;/);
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
