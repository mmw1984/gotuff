const assert = require('node:assert/strict');
const { readdirSync, readFileSync } = require('node:fs');
const { test } = require('node:test');

const files = readdirSync(__dirname).filter((name) => name.endsWith('.svg')).sort();
// Map pin marker drawn taller than the square grid on purpose; the MTR exit
// badge and the onboarding gesture illustration are full-size artwork, not
// 24px glyphs.
const nonSquare = new Set(['bus-stop.svg', 'ExitMarker.svg', 'tutorial-swipe.svg']);

function parse(source) {
  const stack = [];
  const tags = [];
  const rest = source.replace(/<\?xml[^>]*\?>/, '').replace(/<!--[\s\S]*?-->/g, '');
  const token = /<(\/?)([a-zA-Z][\w:-]*)((?:\s+[\w:-]+\s*=\s*(?:"[^"]*"|'[^']*'))*)\s*(\/?)>|<|>/g;
  let match;
  let last = 0;
  while ((match = token.exec(rest))) {
    assert.match(rest.slice(last, match.index), /^[^<>]*$/);
    last = token.lastIndex;
    assert.ok(match[2], `stray "${match[0]}" at ${match.index}`);
    const [, closing, name, attrs, selfClosing] = match;
    if (closing) {
      assert.equal(stack.pop(), name, `mismatched </${name}>`);
    } else {
      const attributes = {};
      for (const [, key, value] of attrs.matchAll(/([\w:-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g)) {
        assert.ok(!(key in attributes), `duplicate attribute ${key}`);
        attributes[key] = value;
      }
      if (!stack.length) assert.equal(tags.length, 0, 'multiple root elements');
      tags.push({ name, attributes });
      if (!selfClosing) stack.push(name);
    }
  }
  assert.match(rest.slice(last), /^\s*$/);
  assert.equal(stack.length, 0, `unclosed <${stack.at(-1)}>`);
  return tags;
}

test('icon set is not empty', () => assert.ok(files.length >= 50, `${files.length} icons`));

for (const file of files) {
  test(`${file} is a well-formed 24x24 vector SVG`, () => {
    const source = readFileSync(`${__dirname}/${file}`, 'utf8');
    const tags = parse(source);
    const [root] = tags;
    assert.equal(root.name, 'svg');
    assert.equal(root.attributes.xmlns, 'http://www.w3.org/2000/svg');
    if (!nonSquare.has(file)) assert.equal(root.attributes.viewBox, '0 0 24 24');
    assert.ok(!tags.some((tag) => tag.name === 'image'), 'contains <image>');
    assert.doesNotMatch(source, /data:|base64|\.(png|jpe?g|gif|webp)\b/i);
  });
}
