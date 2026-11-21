const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { test } = require('node:test');

const css = readFileSync(`${__dirname}/main.css`, 'utf8');
const rule = selector => css.split(`${selector} {`)[1].split('}')[0];

test('nearby route column grows to show full route codes without clipping or wrapping', () => {
  assert.match(rule('.nearby-row'), /grid-template-columns: minmax\(92px, max-content\) minmax\(0, 1fr\) 60px;/);
  assert.match(rule('.nearby-route-number'), /white-space: nowrap;/);
  assert.doesNotMatch(rule('.nearby-route-number'), /overflow:\s*hidden|text-overflow:\s*ellipsis/);
  assert.match(rule('.nearby-description'), /min-width: 0;/);
});
