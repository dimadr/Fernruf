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
    '--accent', '--destructive', '--danger', '--danger-foreground', '--danger-border', '--border', '--input', '--ring', '--track']) {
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

test('both themes set color-scheme and the shared controls define contrast states', () => {
  assert.match(block(':root'), /color-scheme:\s*light/);
  assert.match(block('.dark'), /color-scheme:\s*dark/);
  assert.match(block(':root'), /--select-chevron\s*:/);
  assert.match(block('.dark'), /--select-chevron\s*:/);
  assert.match(app, /:where\(select\)\s*\{[^}]*appearance:\s*none/);
  assert.match(app, /:where\(select\)\s*\{[^}]*padding-right:\s*30px/);
  assert.match(app, /:where\(select option\)\s*\{[^}]*var\(--text\)/);
  assert.match(app, /select:focus-visible/);
  assert.match(app, /select:disabled/);
  assert.match(app, /\.fr-fingerprint code\s*\{[^}]*overflow-wrap:\s*normal/);
});

test('all shared button skins have a surface and define hover, focus and disabled states', () => {
  const skins = [
    'fr-btn-page', 'fr-btn-workspace', 'fr-btn-dialog', 'fr-btn-settings',
    'fr-btn-applock', 'fr-btn-history', 'fr-btn-sftp', 'fr-btn-tab-new', 'fr-btn-sidebar-form'
  ];
  const surface = app.match(/(?:^|\n)\.fr-btn-page, \.fr-btn-workspace, \.fr-btn-dialog[\s\S]*?\{([^}]*)\}/);
  assert.ok(surface, 'shared button surface rule');
  for (const name of skins) assert.ok(surface[0].includes('.' + name), `${name} missing from shared surface`);
  assert.match(surface[1], /border:\s*1px solid var\(--border\)/);
  assert.match(surface[1], /background:\s*var\(--secondary\)/);
  assert.match(surface[1], /color:\s*var\(--foreground\)/);
  for (const name of skins) {
    assert.ok(app.includes('.' + name + ':hover:not(:disabled)'), `${name} hover state`);
    assert.ok(app.includes('.' + name + ':disabled'), `${name} disabled state`);
    assert.ok(app.includes('.' + name + ':focus-visible'), `${name} focus state`);
  }
});

test('the unified danger modifier is distinguishable and contrast-safe in both themes', () => {
  const token = (theme, name) => {
    const match = theme.match(new RegExp(name.replace(/[-]/g, '\\-') + ':\\s*([^;]+);'));
    assert.ok(match, `${name} token`);
    return match[1].trim();
  };
  const parseHex = value => {
    assert.match(value, /^#[0-9a-f]{6}$/i, `static colour expected, got ${value}`);
    return [1, 3, 5].map(index => parseInt(value.slice(index, index + 2), 16));
  };
  const luminance = rgb => {
    const linear = rgb.map(channel => {
      const value = channel / 255;
      return value <= 0.04045 ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4;
    });
    return 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
  };
  const contrast = (a, b) => {
    const [high, low] = [luminance(a), luminance(b)].sort((x, y) => y - x);
    return (high + 0.05) / (low + 0.05);
  };
  const mixed = (appearance, base, weight) => base.map((channel, index) =>
    channel * (1 - weight) + appearance[index] * weight);
  for (const [theme, foreground, secondaryBase] of [
    [block(':root'), '#242424', [0xec, 0xec, 0xec]],
    [block('.dark'), '#e6e6e6', [0x2b, 0x2b, 0x2b]]
  ]) {
    const danger = parseHex(token(theme, '--danger'));
    const dangerForeground = parseHex(token(theme, '--danger-foreground'));
    const dangerBorder = parseHex(token(theme, '--danger-border'));
    assert.ok(contrast(danger, dangerForeground) >= 4.5, 'danger button text contrast');
    assert.ok(contrast(danger, dangerBorder) >= 1.5, 'danger border is visible');
    const normalForeground = parseHex(foreground);
    for (const appearance of [[0, 0, 0], [255, 255, 255]]) {
      assert.ok(contrast(mixed(appearance, secondaryBase, 0.18), normalForeground) >= 4.5,
        'normal button text contrast with custom accent');
    }
    assert.ok(!/var\(|color-mix|appearance-color/.test(token(theme, '--danger')));
  }
  const dangerRule = app.slice(app.lastIndexOf('.fr-btn-danger,'));
  assert.match(dangerRule, /background:\s*var\(--danger\)/);
  assert.match(dangerRule, /color:\s*var\(--danger-foreground\)/);
  assert.match(dangerRule, /border-color:\s*var\(--danger-border\)/);
  assert.ok(app.indexOf('.fr-btn-danger,') > app.indexOf('.fr-btn-primary,'), 'danger must override primary');
  assert.ok(app.indexOf('.fr-btn-danger,') > app.indexOf('.fr-btn-workspace.active'), 'danger must override active');
  assert.ok(!app.includes('.fr-btn-sftp.danger'));
  const page = readFileSync(new URL('src/routes/+page.svelte', root), 'utf8');
  const workspaces = readFileSync(new URL('src/lib/WorkspaceBar.svelte', root), 'utf8');
  const sftp = readFileSync(new URL('src/lib/SftpPanel.svelte', root), 'utf8');
  const settings = readFileSync(new URL('src/lib/SettingsPanel.svelte', root), 'utf8');
  assert.ok(page.includes('class="fr-btn fr-btn-page fr-btn-danger" onclick={() => void confirmDeleteServer()}'));
  assert.ok(page.includes('class="fr-btn fr-btn-page fr-btn-danger" onclick={() => confirmClose(pending.id)}'));
  assert.ok(workspaces.includes('class="fr-btn-workspace fr-btn-danger" onclick={deleteSelected}'));
  assert.ok(sftp.includes("{ 'fr-btn-danger': edit.type==='delete' }"));
  assert.ok(sftp.includes('class="fr-btn-sftp fr-btn-danger" onclick={()=>answer(true)}'));
  assert.ok(settings.includes("overwriteConfig || overwriteKeys ? 'fr-btn-danger' : 'fr-btn-primary'"));
});

test('every design-system Button opts out of utility classes', () => {
  for (const path of globSync('src/**/*.svelte', { cwd: root })
    .filter(path => !path.includes('components/ui') && path !== 'src/lib/ui/Dialog.svelte')) {
    const text = readFileSync(new URL(path, root), 'utf8');
    const buttons = (text.match(/<Button\b/g) ?? []).length;
    const unstyled = (text.match(/variant="unstyled"/g) ?? []).length;
    assert.equal(unstyled, buttons, `${path}: Button without variant="unstyled"`);
  }
  const page = readFileSync(new URL('src/routes/+page.svelte', root), 'utf8');
  assert.ok(!/^\s*button, input, select\s*\{/m.test(page), 'page keeps private control styles');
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
