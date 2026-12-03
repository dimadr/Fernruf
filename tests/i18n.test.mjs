import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { backendSources, backendTemplates, messages } from '../src/lib/i18n/messages.ts';
import { matchBackend } from '../src/lib/i18n/backend.ts';
import { lockTimeouts, timeoutForm } from '../src/lib/app-lock.ts';

const sources = new URL('../src-tauri/src/', import.meta.url);
const files = readdirSync(sources).filter(name => name.endsWith('.rs'));
const escape = text => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
// String literals of the backend outside its tests.
const literals = files.flatMap(name => {
  const lines = readFileSync(new URL(name, sources), 'utf8').split('\n');
  const tests = lines.findIndex(line => /^\s*#\[cfg\((all\()?test/.test(line));
  return lines.slice(0, tests < 0 ? lines.length : tests)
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

test('translations never embed a workstation path or an account', () => {
  for (const [key, values] of Object.entries(messages)) {
    for (const value of values) {
      assert.ok(!/\/Users\/|\/home\/[a-z]|@[a-z0-9.-]+\.[a-z]{2,}/i.test(value), `${key}: ${value}`);
    }
  }
});

test('the catalogue only maps backend messages that Rust really produces', () => {
  for (const key of new Set(Object.values(backendSources))) {
    assert.ok(key.startsWith('backend.'));
    const russian = messages[key][0];
    // Templates with {detail} are covered by backendTemplates below.
    if (russian.includes('{detail}')) continue;
    assert.ok(literals.some(([, literal]) => matches(literal, russian)), `${key}: ${russian}`);
  }
  for (const [template, key] of backendTemplates) {
    assert.ok(literals.some(([, literal]) => literal === template), `${key}: ${template}`);
  }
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
  assert.deepEqual(matchBackend('/Users/a/.ssh/config: символическая ссылка'),
    { key: 'backend.bEntrySymlink', params: { detail: '/Users/a/.ssh/config', detail2: undefined } });
  // The more specific rollback report wins over the plain write failure.
  const two = matchBackend('Нет прав. Откат неполный: /tmp/x');
  assert.equal(two.key, 'backend.bRollbackIncomplete');
  assert.deepEqual([two.params.detail, two.params.detail2], ['Нет прав', '/tmp/x']);
  assert.deepEqual(matchBackend('Touch ID недоступен'), { key: 'backend.touchMissing', params: {} });
  assert.deepEqual(matchBackend('Touch ID недоступен: LAError -128'),
    { key: 'backend.touchUnavailable', params: { detail: 'LAError -128', detail2: undefined } });
  // OpenSSH and system errors pass through untouched.
  assert.equal(matchBackend('ssh: connect to host example.com port 22: Operation timed out'), null);
  assert.equal(matchBackend('Не удалось записать'), null);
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
