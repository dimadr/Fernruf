import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { backendSources, backendTemplates, messages } from '../src/lib/i18n/messages.ts';
import { matchBackend } from '../src/lib/i18n/backend.ts';
import { lockTimeouts, timeoutForm } from '../src/lib/app-lock.ts';

const sources = new URL('../src-tauri/src/', import.meta.url);
const files = readdirSync(sources, { recursive: true })
  .filter(name => name.endsWith('.rs') && name.split('/').at(-1) !== 'tests.rs');
const escape = text => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
// String literals of the backend outside its tests.
const literals = files.flatMap(name => {
  const lines = readFileSync(new URL(name, sources), 'utf8').split('\n');
  // Test-only blocks use a top-level cfg and an unindented closing brace.
  let inTestItem = false;
  return lines.filter((line, index) => {
    if (inTestItem) {
      if (line === '}') inTestItem = false;
      return false;
    }
    if (!/^#\[cfg\((all\()?test/.test(line)) return true;
    const declaration = lines.slice(index + 1).find(line => !line.startsWith('#['));
    inTestItem = declaration?.endsWith('{') ?? false;
    return false;
  })
    .filter(line => !/^\s*\/\//.test(line))
    .flatMap(line => [...line.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map(match => [name, match[1]]));
});
const placeholders = text => [...new Set(text.match(/\{\w+\}/g) ?? [])].sort();
// `{}` and `{CONST}` of a Rust literal stand for any value.
const matches = (literal, text) => new RegExp('^' + escape(literal).replace(/\\\{\w*\\\}/g, '.+').replace(/\\\{\\\}/g, '.+') + '$').test(text);

test('every interface message exists in all four languages', () => {
  assert.ok(Object.keys(messages).length > 200);
  for (const [key, values] of Object.entries(messages)) {
    assert.equal(values.length, 4, key);
    values.forEach((value, index) => {
      assert.ok(typeof value === 'string' && value.trim().length > 0, `${key} [${index}]`);
    });
  }
});

test('all translations of a message use the same placeholders', () => {
  for (const [key, values] of Object.entries(messages)) {
    values.forEach((value, index) => {
      assert.deepEqual(placeholders(value), placeholders(values[0]), `${key} [${index}]`);
    });
  }
});

test('translations keep braces balanced and contain no replacement characters', () => {
  for (const [key, values] of Object.entries(messages)) {
    for (const value of values) {
      assert.ok(!value.includes('\uFFFD') && !/Ã[\u0080-\u00BF]|Ð[\u0080-\u00BF]/.test(value), `${key}: ${value}`);
      assert.ok(!/[{}]/.test(value.replace(/\{\w+\}/g, '')), `${key}: ${value}`);
    }
  }
});

test('platform-neutral messages contain no macOS-only wording', () => {
  const neutral = [
    'tofu.hint', 'tofu.changedHint', 'applock.linuxHint', 'applock.linuxNote',
    'lock.retrySecretService', 'backend.lockDataDamaged'
  ];
  for (const key of neutral) {
    for (const value of messages[key]) {
      assert.ok(!/\bMac\b|macOS|Keychain|Touch ID|Cmd\+|⌘/.test(value), `${key}: ${value}`);
    }
  }
});

test('all four locale dictionaries carry the full key set including plurals', () => {
  for (const key of ['applock.minute', 'applock.minutesFew', 'applock.minutesMany', 'applock.seconds']) {
    for (const value of messages[key]) assert.ok(value.includes('{n}'), `${key}: ${value}`);
  }
  const keys = Object.keys(messages);
  assert.ok(keys.length > 250);
  for (let locale = 0; locale < 4; locale++) {
    const nonEmpty = keys.filter(key => messages[key][locale].trim().length > 0);
    assert.equal(nonEmpty.length, keys.length, `locale ${locale}`);
  }
});

test('translations never embed a workstation path or an account', () => {
  for (const [key, values] of Object.entries(messages)) {
    for (const value of values) {
      assert.ok(!/\/Users\/|\/home\/[a-z]|@[a-z0-9.-]+\.[a-z]{2,}/i.test(value.replaceAll('hardlink@openssh.com', '')), `${key}: ${value}`);
    }
  }
});

test('the catalogue only maps backend messages that Rust really produces', () => {
  for (const key of new Set(Object.values(backendSources))) {
    assert.ok(key.startsWith('backend.'));
    const values = messages[key];
    // Templates with {detail} are covered by backendTemplates below.
    if (values[0].includes('{detail}')) continue;
    assert.ok(literals.some(([, literal]) => values.some(value => matches(literal, value))), `${key}: ${values.join(' | ')}`);
  }
  for (const [template, key] of backendTemplates) {
    assert.ok(literals.some(([, literal]) => literal === template), `${key}: ${template}`);
  }
});

test('every sentence-like backend literal from Rust has a translation', () => {
  // OpenSSH's own diagnostic line is parsed by host_error.rs, never shown directly.
  const allowed = new Set(['host_error.rs: Host key verification failed.']);
  const known = literal => Object.keys(backendSources).some(text => matches(literal, text))
    || backendTemplates.some(([template]) => template === literal);
  const missing = [...new Set(literals
    .filter(([, literal]) => /^[A-Z][^\n]*[.!?]$/.test(literal)
      && literal.split(/\s+/).length >= 3 && !known(literal))
    .map(([name, literal]) => `${name}: ${literal}`))]
    .filter(entry => !allowed.has(entry));
  assert.deepEqual(missing, []);
});

test('every Cyrillic message of the backend has a translation', () => {
  // The Keychain item description is the only text shown by the system, not by the app.
  const allowed = ['applock.rs: разблокировать Fernruf'];
  const known = literal => Object.keys(backendSources).some(text => matches(literal, text))
    || backendTemplates.some(([template]) => template === literal);
  const missing = [...new Set(literals
    .filter(([, literal]) => /[А-Яа-яЁё]/.test(literal) && !known(literal))
    .map(([name, literal]) => `${name}: ${literal}`))];
  assert.deepEqual(missing, allowed);
});

test('backend messages with parameters are recognised and keep their values', () => {
  assert.deepEqual(matchBackend('Приложение заблокировано'), { key: 'backend.locked', params: {} });
  assert.deepEqual(matchBackend('  No active terminal '), { key: 'backend.noTerminal', params: {} });
  assert.deepEqual(matchBackend('Неверный PIN. Следующая попытка через 5 с'),
    { key: 'backend.pinRetry', params: { detail: '5', detail2: undefined } });
  assert.deepEqual(matchBackend('Требуется подтверждение перезаписи: /tmp/config'),
    { key: 'backend.bOverwriteRequired', params: { detail: '/tmp/config', detail2: undefined } });
  assert.deepEqual(matchBackend('Нет прав. Изменения откатаны'),
    { key: 'backend.bRolledBack', params: { detail: 'Нет прав', detail2: undefined } });
  const recovery = matchBackend('Требуется проверка /tmp/sftp; ключ отката service/id: lost connection');
  assert.equal(recovery.key, 'backend.sftpUndoRequired');
  assert.deepEqual(recovery.params, { detail: '/tmp/sftp', detail2: 'service', detail3: 'id', detail4: 'lost connection' });
  assert.deepEqual(matchBackend('Данные App Lock повреждены'), { key: 'backend.lockDataDamaged', params: {} });
  assert.deepEqual(matchBackend('App Lock data is damaged'), { key: 'backend.lockDataDamaged', params: {} });
  assert.deepEqual(matchBackend('SFTP recovery pending. Check the destination and secure storage.'),
    { key: 'backend.sftpRecoveryPending', params: {} });
  assert.deepEqual(matchBackend('Restore conflict (job-1): changed. Open Settings → Backup → Recover SSH files.'),
    { key: 'backend.restoreConflictSettings', params: { detail: 'job-1', detail2: 'changed' } });
  assert.deepEqual(matchBackend('Touch ID недоступен'), { key: 'backend.touchMissing', params: {} });
  assert.deepEqual(matchBackend('Touch ID недоступен: LAError -128'),
    { key: 'backend.touchUnavailable', params: { detail: 'LAError -128', detail2: undefined } });
  // OpenSSH and system errors pass through untouched.
  assert.equal(matchBackend('ssh: connect to host example.com port 22: Operation timed out'), null);
  assert.equal(matchBackend('Не удалось записать'), null);
});

test('the SFTP recovery-pending warning from Rust is translated in all four languages', () => {
  const literal = 'SFTP recovery pending. Check the destination and secure storage.';
  assert.ok(literals.some(([name, value]) => name === 'sftp/upload.rs' && value === literal));
  assert.deepEqual(matchBackend(literal), { key: 'backend.sftpRecoveryPending', params: {} });
  const translations = messages['backend.sftpRecoveryPending'];
  assert.deepEqual(translations, [
    'Восстановление SFTP не завершено. Проверьте назначение и защищённое хранилище.',
    literal,
    'Die SFTP-Wiederherstellung ist ausstehend. Prüfen Sie das Ziel und den geschützten Speicher.',
    'SFTP 恢复尚未完成。请检查目标位置和安全存储。'
  ]);
  assert.equal(new Set(translations).size, 4);
});

test('lock timeouts pick a plural form of the interface language', () => {
  assert.deepEqual(lockTimeouts.map(timeoutForm), [
    { key: 'applock.minute', n: 1 },
    { key: 'applock.minutesMany', n: 5 },
    { key: 'applock.minutesMany', n: 10 },
    { key: 'applock.minutesMany', n: 15 },
    { key: 'applock.minutesMany', n: 30 }
  ]);
  assert.deepEqual(timeoutForm(30), { key: 'applock.seconds', n: 30 });
  assert.deepEqual(timeoutForm(120), { key: 'applock.minutesFew', n: 2 });
  assert.deepEqual(timeoutForm(90), { key: 'applock.seconds', n: 90 });
});
