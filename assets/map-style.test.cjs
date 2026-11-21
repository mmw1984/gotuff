const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const { runInNewContext } = require('node:vm');
const { test } = require('node:test');
const context = { window: {} };
runInNewContext(readFileSync(`${__dirname}/map-style.js`, 'utf8'), context);
const restyle = context.window.hkMapStyle;

test('restyles roads, water, buildings and bilingual labels without mutating input', () => {
  const input = { version: 8, layers: [
    { id: 'road_motorway', type: 'line', 'source-layer': 'transportation', paint: { 'line-color': 'orange' } },
    { id: 'water', type: 'fill', 'source-layer': 'water' },
    { id: 'building', type: 'fill', 'source-layer': 'building', maxzoom: 14 },
    { id: 'building-3d', type: 'fill-extrusion' },
    { id: 'highway-name-major', type: 'symbol', 'source-layer': 'transportation_name', layout: { 'text-field': '{name}' } },
  ] };
  const before = JSON.stringify(input);
  const output = restyle(input);
  assert.equal(JSON.stringify(input), before);
  assert.equal(output.layers[0].paint['line-color'], '#ffffff');
  assert.equal(output.layers[1].paint['fill-color'], '#a9d3ee');
  assert.equal(output.layers[2].maxzoom, undefined);
  assert.equal(output.layers[3].layout.visibility, 'none');
  assert.match(JSON.stringify(output.layers[4].layout['text-field']), /name:zh/);
  assert.match(JSON.stringify(output.layers[4].layout['text-field']), /upcase/);
});

test('accepts an empty style', () => {
  assert.equal(JSON.stringify(restyle({ version: 8, layers: [] })), '{"version":8,"layers":[]}');
});

test('rejects missing layers and non-JSON input', () => {
  assert.throws(() => restyle({}));
  assert.throws(() => restyle(undefined));
});
