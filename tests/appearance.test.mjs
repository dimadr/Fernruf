import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { appearanceColorKey, normalizeHex } from '../src/lib/appearance.ts';

const css = readFileSync(new URL('../src/app.css', import.meta.url), 'utf8');
const page = readFileSync(new URL('../src/routes/+page.svelte', import.meta.url), 'utf8');
const theme = selector => {
  const block = css.split(`${selector} {`)[1].split('}')[0];
  return Object.fromEntries([...block.matchAll(/--([\w-]+):\s*([^;]+);/g)].map(([, name, value]) => [name, value]));
};

const rgb = hex => [1, 3, 5].map(offset => parseInt(hex.slice(offset, offset + 2), 16) / 255);
const luminance = channels => channels
  .map(channel => channel <= 0.04045 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4)
  .reduce((sum, channel, index) => sum + channel * [0.2126, 0.7152, 0.0722][index], 0);

function resolve(tokens, name, tint) {
  const value = tokens[name];
  if (/^#[0-9a-f]{6}$/.test(value)) return rgb(value);
  const alias = /^var\(--([\w-]+)\)$/.exec(value);
  if (alias) return resolve(tokens, alias[1], tint);
  const mix = /^color-mix\(in srgb, var\(--appearance-color, (#[0-9a-f]{6})\) (\d+)%, (#[0-9a-f]{6})\)$/.exec(value);
  assert.ok(mix, `unhandled colour token ${name} = ${value}`);
  const weight = Number(mix[2]) / 100;
  const custom = rgb(tint ?? mix[1]);
  return rgb(mix[3]).map((channel, index) => channel * (1 - weight) + custom[index] * weight);
}

test('the appearance colour normalizes existing preferences and resets at the document root', () => {
  assert.equal(appearanceColorKey, 'fernruf.sidebarColor');
  assert.equal(normalizeHex('2F4858'), '#2f4858');
  assert.equal(normalizeHex(' #abc '), '#aabbcc');
  for (const bad of ['', null, undefined, '#12345', 'zzzzzz', 'red', '#1234567', 'rgb(1,2,3)']) {
    assert.equal(normalizeHex(bad), null);
  }
  assert.match(page, /normalizeHex\(localStorage.getItem\(appearanceColorKey\)\)/);
  assert.match(page, /const root = document.documentElement.style/);
  assert.match(page, /root.setProperty\('--appearance-color', appearanceColor\)/);
  assert.match(page, /root.removeProperty\('--appearance-color'\)/);
  assert.match(page, /localStorage.removeItem\(appearanceColorKey\)/);
});

test('both themes tint the sidebar, workspace, cards, dialogs and controls', () => {
  for (const selector of [':root', '.dark']) {
    const tokens = theme(selector);
    const tint = '#2f4858';
    const surfaces = ['background', 'sidebar', 'card', 'popover', 'secondary', 'primary', 'track', 'border'];
    for (const name of surfaces) {
      assert.notDeepEqual(resolve(tokens, name, tint), resolve(tokens, name, null), `${selector} ${name}`);
    }
    const [background, sidebar, card, , secondary] = surfaces.map(name => resolve(tokens, name, tint));
    assert.equal(new Set([background, sidebar, card, secondary].map(String)).size, 4);
  }
});

test('both themes maintain 4.5:1 text contrast across the full tint range', () => {
  const surfaces = ['background', 'sidebar', 'card', 'popover', 'secondary', 'muted', 'accent'];
  for (const selector of [':root', '.dark']) {
    const tokens = theme(selector);
    const dark = selector === '.dark';
    const pairs = [
      ...surfaces.flatMap(surface => ['foreground', 'muted-foreground', 'ring', 'destructive', 'warning']
        .map(ink => [surface, ink])),
      ['card', 'card-foreground'], ['popover', 'popover-foreground'],
      ['secondary', 'secondary-foreground'], ['accent', 'accent-foreground'],
      ['primary', 'primary-foreground']
    ];
    // Every sRGB channel of a tinted surface lies between its black and white tint limits.
    // The text stays on the same side of both luminance limits, so the worst limit suffices.
    for (const tint of [null, '#000000', '#ffffff']) {
      for (const [surface, ink] of pairs) {
        const bg = luminance(resolve(tokens, surface, tint));
        const fg = luminance(resolve(tokens, ink, tint));
        const lightInk = surface === 'primary' ? !dark : dark;
        const ratio = lightInk ? (fg + 0.05) / (bg + 0.05) : (bg + 0.05) / (fg + 0.05);
        assert.ok(ratio >= 4.5, `${selector} ${tint}: ${ink} on ${surface} is ${ratio.toFixed(2)}:1`);
      }
    }
  }
});
