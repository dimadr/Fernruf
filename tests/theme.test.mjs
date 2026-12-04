import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { globSync } from 'node:fs';
import { test } from 'node:test';

const root = new URL('../', import.meta.url);
const app = readFileSync(new URL('src/app.css', root), 'utf8');
const sources = globSync('src/**/*.svelte', { cwd: root }).map(path => [path, readFileSync(new URL(path, root), 'utf8')]);
const block = selector => {
  const start = app.indexOf(selector + ' {');
  return app.slice(start, app.indexOf('}', start));
};
const declared = text => new Set([...text.matchAll(/(--[a-z0-9-]+)\s*:/g)].map(match => match[1]));
const used = text => new Set([...text.matchAll(/var\(\s*(--[a-z0-9-]+)/g)].map(match => match[1]));
// Names of the former private palette; --muted and --accent of the design system mean a
// background, so the interface refers to --muted-foreground and --ring directly.
const LEGACY = ['--bg', '--panel', '--surface', '--line', '--text', '--error', '--active', '--active-text'];
const SHARED = ['--muted', '--accent'];

test('light and dark themes define the same semantic tokens', () => {
  const light = declared(block(':root')); const dark = declared(block('.dark'));
  for (const name of ['--background', '--foreground', '--card', '--primary', '--primary-foreground', '--secondary', '--muted-foreground',
    '--accent', '--destructive', '--border', '--input', '--ring', '--track']) {
    assert.ok(light.has(name) && dark.has(name), name);
  }
  assert.ok(dark.size > 20);
});

test('theme variables live only in the design-system stylesheet', () => {
  // One source of truth: no component keeps a private copy of the palette.
  for (const [path, text] of sources) {
    for (const name of LEGACY) assert.ok(!declared(text).has(name), `${path} still declares ${name}`);
  }
  const aliases = declared(block('\t:root'));
  for (const name of LEGACY) assert.ok(aliases.has(name), `missing alias ${name}`);
  for (const name of SHARED) {
    // An alias would silently lose against the unlayered token of the same name.
    assert.ok(!aliases.has(name), `${name} must not be aliased`);
  }
  assert.ok(declared(block(':root')).has('--track') && declared(block('.dark')).has('--track'));
});

test('the interface does not read shared names with their former meaning', () => {
  for (const [path, text] of sources.filter(([path]) => !path.includes('components/ui'))) {
    assert.ok(!used(text).has('--muted') && !used(text).has('--accent'), `${path} reads --muted or --accent`);
  }
});

test('every variable used by the interface is defined', () => {
  const declaredAtRuntime = sources.flatMap(([, text]) =>
    [...text.matchAll(/\.setProperty\('(--[a-z0-9-]+)'/g)].map(match => match[1]));
  const defined = new Set([...declared(app), ...declaredAtRuntime]);
  for (const [, text] of sources) for (const name of declared(text)) defined.add(name);
  for (const [path, text] of sources) {
    for (const name of used(text)) {
      assert.ok(defined.has(name) || name.startsWith('--tw-') || name.startsWith('--bits-'), `${path} uses undefined ${name}`);
    }
  }
  for (const name of used(app)) assert.ok(defined.has(name), `app.css uses undefined ${name}`);
});
