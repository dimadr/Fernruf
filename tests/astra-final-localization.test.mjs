import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
import { test } from 'node:test';
import { matchBackend } from '../src/lib/i18n/backend.ts';
import { emptyDraft, toEntry } from '../src/lib/new-host.ts';
import { messages } from '../src/lib/i18n/messages.ts';

const root = new URL('../', import.meta.url);
const locales = ['ru', 'en', 'de', 'zh'];

// Minimal browser globals for the real i18n module evaluated in node.
const storage = new Map();
Object.defineProperty(globalThis, 'localStorage', {
  value: {
    getItem: key => storage.get(key) ?? null,
    setItem: (key, value) => { storage.set(key, String(value)); }
  },
  configurable: true
});
Object.defineProperty(globalThis, 'document', {
  value: { documentElement: { lang: '' } },
  configurable: true
});
Object.defineProperty(globalThis, 'navigator', {
  value: { languages: ['en'] },
  configurable: true
});

async function loadRealI18n() {
  const source = readFileSync(new URL('src/lib/i18n/index.svelte.ts', root), 'utf8');
  let code = stripTypeScriptTypes(source);
  code = code
    .replace("from './messages'", `from '${new URL('src/lib/i18n/messages.ts', root).href}'`)
    .replace("from './backend'", `from '${new URL('src/lib/i18n/backend.ts', root).href}'`)
    .replace("from '../ssh-error'", `from '${new URL('src/lib/ssh-error.ts', root).href}'`);
  const temp = new URL(`.svelte-kit/tmp/i18n-real-${process.pid}.mjs`, root);
  mkdirSync(new URL('.svelte-kit/tmp/', root), { recursive: true });
  writeFileSync(temp, `const $state = (value) => value;\n${code}`);
  return import(`${temp.href}?v=${Date.now()}`);
}

const i18n = await loadRealI18n();
const settingsSource = readFileSync(new URL('src/lib/SettingsPanel.svelte', root), 'utf8');
const newHostSource = readFileSync(new URL('src/lib/NewHostDialog.svelte', root), 'utf8');
const recoverSource = settingsSource.match(/  async function recoverSshFiles\(\) \{[\s\S]*?\n  \}/)?.[0];
assert.ok(recoverSource, 'recoverSshFiles handler');
const runSource = newHostSource.match(/  async function run(?:<[^>]*>)?\([^\n]*\{[\s\S]*?\n  \}/)?.[0];
const saveSource = newHostSource.match(/  async function save\(\) \{[\s\S]*?\n  \}/)?.[0];
assert.ok(runSource && saveSource, 'NewHostDialog handlers');

function settingsHarness(reject) {
  const code = stripTypeScriptTypes(recoverSource);
  const factory = new Function('invoke', 'backend', 't', `
    let backupBusy = false, recoveryStatus = '';
    ${code}
    return { recoverSshFiles, state: () => ({ backupBusy, recoveryStatus }) };
  `);
  const calls = [];
  const app = factory(
    async command => { calls.push(command); throw reject; },
    text => i18n.backend(text),
    (key, params) => i18n.t(key, params)
  );
  return { app, calls };
}

function newHostHarness(reject) {
  const code = stripTypeScriptTypes(`${runSource}\n${saveSource}`);
  const factory = new Function('invoke', 'failure', 't', 'toEntry', 'draft', 'onSaved', `
    let busy = false, error = '', message = '', confirming = 'save', saved = null, savedAlias = '';
    ${code}
    return { run, save, state: () => ({ error, busy, confirming }) };
  `);
  const calls = [];
  const draft = { ...emptyDraft('alice'), alias: 'web-1', hostname: 'web-1.example.com' };
  const app = factory(
    async (command, args) => { calls.push([command, args]); throw reject; },
    error => i18n.failure(error),
    (key, params) => i18n.t(key, params),
    toEntry,
    draft,
    () => {}
  );
  return { app, calls };
}

test('A09-01a: real SettingsPanel recovery handler localizes four-parameter refusal in all languages', async () => {
  const outside = '/home/analyst/My SSH/config';
  const rootDir = '.fernruf-restore-v1';
  const journalId = '11111111-2222-4333-8444-555555555555';
  const slot = 'file-0';
  const recoveryPath = `${rootDir}/${journalId}/${slot}`;
  const raw = `SSH remains blocked. Preserve external edits at ${outside} separately. Restore the recorded original inode or leave its name free if the original is in ${recoveryPath}. Then retry in Settings.`;
  const instructions = {
    ru: 'Сохраните внешние изменения',
    en: 'Preserve external edits',
    de: 'Bewahren Sie externe Änderungen',
    zh: '请单独保存'
  };
  assert.match(settingsSource, /\{#if recoveryStatus\}<p role="status">\{recoveryStatus\}<\/p>\{\/if\}/);
  assert.deepEqual(matchBackend(raw), {
    key: 'backend.restoreBlocked',
    params: { detail: outside, detail2: rootDir, detail3: journalId, detail4: slot }
  });
  for (const locale of locales) {
    i18n.setLocale(locale);
    const { app, calls } = settingsHarness(raw);
    await app.recoverSshFiles();
    const { recoveryStatus, backupBusy } = app.state();
    const expected = i18n.t('backend.restoreBlocked', {
      detail: outside, detail2: rootDir, detail3: journalId, detail4: slot
    });
    assert.equal(backupBusy, false, locale);
    assert.deepEqual(calls, ['backup_reconcile'], locale);
    assert.equal(recoveryStatus, expected, locale);
    assert.ok(recoveryStatus.includes(outside), `${locale} preserves outside path`);
    assert.ok(recoveryStatus.includes(recoveryPath), `${locale} preserves recovery path`);
    assert.ok(recoveryStatus.includes(instructions[locale]), `${locale} keeps user-data instruction`);
    if (locale !== 'en') assert.notEqual(recoveryStatus, raw, locale);
  }
});

test('A09-01b: fixed recovery identity suffix keeps exact paths and all translations', () => {
  const suffix = ': Missing or invalid recovery identity. Preserve the private file.';
  const bare = 'Missing or invalid recovery identity. Preserve the private file.';
  assert.deepEqual(matchBackend(bare), { key: 'backend.restoreIdentity', params: {} });
  const paths = [
    '/home/user/.ssh/.fernruf-config-recovery-123',
    '/home/user/My Config/.ssh/.fernruf-config-recovery-456',
    '/tmp/My Disk: archive/.ssh/.fernruf-config-recovery-789'
  ];
  const instructions = {
    ru: 'Сохраните приватный файл',
    en: 'Preserve the private file',
    de: 'Bewahren Sie die private Datei auf',
    zh: '请保留该私有文件'
  };
  for (const path of paths) {
    const raw = `${path}${suffix}`;
    assert.deepEqual(matchBackend(raw), { key: 'backend.restoreIdentityPath', params: { detail: path } });
    for (const locale of locales) {
      i18n.setLocale(locale);
      const displayed = i18n.backend(raw);
      const expected = i18n.t('backend.restoreIdentityPath', { detail: path });
      assert.equal(displayed, expected, `${locale}: ${path}`);
      assert.ok(displayed.includes(path), `${locale} preserves exact path ${path}`);
      assert.ok(displayed.includes(instructions[locale]), `${locale} preserves instruction`);
    }
  }
  assert.equal(matchBackend('/tmp/x: Some unrelated failure'), null);
  assert.equal(matchBackend('prefix Missing or invalid recovery identity. Preserve the private file.'), null);
  assert.equal(matchBackend('Missing or invalid recovery identity. Preserve the private file. extra'), null);
  assert.equal(new Set(messages['backend.restoreIdentityPath']).size, 4);
  for (const value of messages['backend.restoreIdentityPath']) assert.ok(value.includes('{detail}'));
});

test('A09-01b: real NewHostDialog save displays localized recovery identity error with four parameters/path variants', async () => {
  const suffix = ': Missing or invalid recovery identity. Preserve the private file.';
  const cases = [
    { detail: 'Missing or invalid recovery identity. Preserve the private file.', path: null },
    { detail: `/home/user/.ssh/.fernruf-config-recovery-123${suffix}`, path: '/home/user/.ssh/.fernruf-config-recovery-123' },
    { detail: `/home/user/My Config/.ssh/.fernruf-config-recovery-456${suffix}`, path: '/home/user/My Config/.ssh/.fernruf-config-recovery-456' },
    { detail: `/tmp/My Disk: archive/.ssh/.fernruf-config-recovery-789${suffix}`, path: '/tmp/My Disk: archive/.ssh/.fernruf-config-recovery-789' }
  ];
  const unknown = '/tmp/My Disk: archive: Some unrelated failure';
  const instructions = {
    ru: 'Сохраните приватный файл',
    en: 'Preserve the private file',
    de: 'Bewahren Sie die private Datei auf',
    zh: '请保留该私有文件'
  };
  assert.match(newHostSource, /\{#if error\}<p class="bad" role="alert">\{error\}<\/p>\{\/if\}/);
  for (const locale of locales) {
    for (const item of cases) {
      i18n.setLocale(locale);
      const rejection = { code: 'config_write', detail: item.detail };
      const { app, calls } = newHostHarness(rejection);
      await app.save();
      const { error, busy, confirming } = app.state();
      const expectedDetail = i18n.backend(item.detail);
      const expected = i18n.t('newhost.error.config_write', { detail: expectedDetail });
      assert.equal(busy, false, `${locale} busy`);
      assert.equal(confirming, null, `${locale} confirming`);
      assert.equal(calls.length, 1, `${locale} one ipc call`);
      assert.equal(calls[0][0], 'ssh_host_save', `${locale} command`);
      assert.equal(error, expected, `${locale}: ${item.detail}`);
      if (item.path) {
        assert.ok(error.includes(item.path), `${locale} preserves exact path ${item.path}`);
        assert.ok(error.includes(instructions[locale]), `${locale} localized instruction`);
        if (locale !== 'en') assert.ok(!error.includes('Missing or invalid recovery identity'), locale);
      } else {
        assert.ok(error.includes(instructions[locale]), `${locale} bare instruction`);
      }
    }
    i18n.setLocale(locale);
    const { app } = newHostHarness({ code: 'config_write', detail: unknown });
    await app.save();
    const displayed = app.state().error;
    assert.equal(displayed, i18n.t('newhost.error.config_write', { detail: unknown }), `${locale} unknown`);
    assert.ok(displayed.includes(unknown), `${locale} unknown detail preserved`);
    assert.ok(!displayed.includes(instructions[locale]), `${locale} unknown not misclassified`);
  }
});
