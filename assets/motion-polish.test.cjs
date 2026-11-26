const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { test } = require('node:test');

const css = readFileSync(`${__dirname}/main.css`, 'utf8');
const app = readFileSync(`${__dirname}/../src/ui/app.rs`, 'utf8');

test('press feedback uses one control scale and one large-row scale', () => {
  const blocks = [...css.matchAll(/([^{}]+:active[^{}]*)\{([^{}]*scale\([^)]+\)[^{}]*)\}/g)];
  assert.ok(blocks.length >= 10, 'expected pressed controls to scale');

  for (const [, selectors, body] of blocks) {
    const scale = body.match(/scale\(([^)]+)\)/)?.[1];
    if (selectors.includes('row') || selectors.includes('card-main') || selectors.includes('favourite-card')) {
      assert.equal(scale, '0.985', `${selectors} should keep the large-row press scale`);
    } else {
      assert.equal(scale, '0.96', `${selectors} should use the control press scale`);
    }
  }
});

test('compositing hints never name layout-only inset', () => {
  assert.doesNotMatch(css, /will-change:\s*inset\b/);
});

test('walk navigation progress animates on the compositor', () => {
  const rule = css.split('\n.walk-nav-progress::before {')[1]?.split('}')[0];
  assert.ok(rule, 'missing walk progress rule');
  assert.match(rule, /width: 100%;/);
  assert.match(rule, /transform: scaleX\(var\(--progress, 0\)\);/);
  assert.match(rule, /transition: transform 200ms linear;/);
  assert.doesNotMatch(rule, /transition: width/);
  assert.match(app, /style: "--progress: \{progress:\.4\}",/);
});
