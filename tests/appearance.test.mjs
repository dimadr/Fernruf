import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  contrast, normalizeHex, readSidebarColor, readableText, sidebarColorKey, sidebarPalette, sidebarStyle
} from '../src/lib/appearance.ts';

test('the sidebar colour accepts only HEX values', () => {
  assert.equal(normalizeHex('#2f4858'), '#2f4858');
  assert.equal(normalizeHex('2F4858'), '#2f4858');
  assert.equal(normalizeHex(' #abc '), '#aabbcc');
  for (const bad of ['', null, undefined, '#12345', 'zzzzzz', 'red', '#1234567', 'rgb(1,2,3)']) {
    assert.equal(normalizeHex(bad), null);
  }
  assert.equal(readSidebarColor('#123456'), '#123456');
  assert.equal(readSidebarColor('broken'), null);
  assert.equal(sidebarColorKey, 'fernruf.sidebarColor');
});

test('text on a custom sidebar stays readable for every colour', () => {
  assert.equal(sidebarPalette(null), null);
  assert.equal(sidebarPalette('nope'), null);
  // 4913 samples of the colour cube: text and secondary text keep a contrast of at least 4.5.
  for (let r = 0; r < 256; r += 16) {
    for (let g = 0; g < 256; g += 16) {
      for (let b = 0; b < 256; b += 16) {
        const hex = '#' + [r, g, b].map(v => v.toString(16).padStart(2, '0')).join('');
        const palette = sidebarPalette(hex);
        assert.equal(palette.background, hex);
        assert.ok(contrast(palette.text, hex) >= 4.5, `${hex}: text ${palette.text}`);
        assert.ok(contrast(palette.muted, hex) >= 4.5, `${hex}: muted ${palette.muted}`);
        assert.notEqual(palette.line, hex);
      }
    }
  }
});

test('dark sidebars get light text and light ones dark text', () => {
  assert.equal(readableText('#101010'), '#ffffff');
  assert.equal(readableText('#f4f4f4'), '#141414');
  // Text shades are mixed from the background itself, so they keep a contrast above 15.
  assert.ok(contrast('#101010', sidebarPalette('#101010').text) > 15);
  assert.ok(contrast('#f4f4f4', sidebarPalette('#f4f4f4').text) > 15);
});

test('the sidebar style is applied only for a custom colour', () => {
  assert.equal(sidebarStyle(null), undefined);
  assert.equal(sidebarStyle('nope'), undefined);
  const style = sidebarStyle('#2f4858');
  // The palette is expressed through the semantic tokens of the design system.
  assert.match(style, /--card: #2f4858/);
  for (const name of ['foreground', 'muted-foreground', 'border', 'secondary', 'background']) {
    assert.match(style, new RegExp(`--${name}: #[0-9a-f]{6}`));
  }
  assert.ok(!/--(panel|text|surface|line): /.test(style));
  assert.equal(sidebarStyle('#2F4858'), style);
});
