import assert from 'node:assert/strict';
import { test } from 'node:test';
import { defaultKeyName, draftErrors, draftValid, emptyDraft, toEntry } from '../src/lib/new-host.ts';

const draft = (patch = {}) => ({ ...emptyDraft('alice'), alias: 'web-1', hostname: 'web-1.example.com', ...patch });
const rejected = (patch, field) => assert.ok(field in draftErrors(draft(patch)), JSON.stringify(patch));

test('a new host draft starts from the current user and the SSH agent', () => {
  const empty = emptyDraft('alice');
  assert.equal(empty.user, 'alice');
  assert.equal(empty.port, 22);
  assert.equal(empty.keyMode, 'agent');
  assert.equal(empty.passphrase, '');
  assert.deepEqual(Object.keys(draftErrors(empty)).sort(), ['alias', 'hostname']);
  assert.equal(draftValid(empty), false);
  assert.equal(draftValid(draft()), true);
});

test('the key file name follows the alias and never looks like an OpenSSH default', () => {
  assert.equal(defaultKeyName('web-1'), 'id_ed25519_web-1');
  assert.equal(defaultKeyName(''), 'id_ed25519_fernruf');
  assert.equal(defaultKeyName('.hidden'), 'id_ed25519_hidden');
  assert.match(defaultKeyName('Мой сервер'), /^id_ed25519_+$/);
  assert.notEqual(defaultKeyName('Мой сервер'), defaultKeyName('db'))
  assert.ok(defaultKeyName('a'.repeat(100)).length <= 64);
  for (const alias of ['web', 'web-1', 'Мой сервер', '.hidden', '']) assert.ok(!/\.pub$/.test(defaultKeyName(alias)));
});

test('fields that OpenSSH would read differently are rejected before the backend is called', () => {
  for (const patch of [{ alias: '-lead' }, { alias: 'a b' }, { alias: 'a/b' }, { alias: 'a'.repeat(65) }, { alias: 'web.' }]) {
    rejected(patch, 'alias');
  }
  for (const patch of [{ hostname: '' }, { hostname: 'host;rm -rf' }, { hostname: 'a b' }, { hostname: 'a'.repeat(254) }]) {
    rejected(patch, 'hostname');
  }
  for (const port of [0, -1, 65536, 22.5, NaN, '22']) rejected({ port }, 'port');
  for (const user of ['-root', 'Root', 'a'.repeat(33), 'ro ot']) rejected({ user }, 'user');
  rejected({ keyMode: 'existing', key: '' }, 'key');
  rejected({ keyMode: 'new', newKeyName: '' }, 'newKeyName');
  rejected({ keyMode: 'new', newKeyName: '.ssh/hidden' }, 'newKeyName');
  rejected({ keyMode: 'new', newKeyName: 'id.pub' }, 'newKeyName');
  rejected({ keyMode: 'new', newKeyName: '-lead' }, 'newKeyName');
  // The user is optional: an empty field means the default login name.
  assert.equal(draftValid(draft({ user: '' })), true);
  assert.equal(draftValid(draft({ alias: 'a'.repeat(64), hostname: '10.0.0.1:22', port: 65535 })), true);
  assert.equal(draftValid(draft({ keyMode: 'new', newKeyName: 'id_ed25519_web-1' })), true);
});

test('the entry mirrors the block that will be saved to the SSH config', () => {
  assert.deepEqual(toEntry(draft()), { alias: 'web-1', hostname: 'web-1.example.com', user: 'alice', port: 22, identity: null, auth: 'keys' });
  assert.deepEqual(toEntry(draft({ port: 2222, user: ' bob ', keyMode: 'new', newKeyName: ' deploy ' })),
    { alias: 'web-1', hostname: 'web-1.example.com', user: 'bob', port: 2222, identity: '.ssh/deploy', auth: 'keys' });
  assert.equal(toEntry(draft({ keyMode: 'existing', key: '.ssh/id_ed25519_c' })).identity, '.ssh/id_ed25519_c');
  assert.equal(toEntry(draft({ user: '  ' })).user, null);
  // Ключи и агент после появления парольного режима дают ту же запись, что и раньше.
  assert.deepEqual([toEntry(draft({ keyMode: 'agent' })), toEntry(draft({ keyMode: 'new', newKeyName: 'deploy' }))].map(entry => entry.auth), ['keys', 'keys']);
});

test('the passphrase never enters the saved entry', () => {
  const entry = toEntry(draft({ keyMode: 'new', newKeyName: 'deploy', passphrase: 'correct horse', addToAgent: true }));
  assert.ok(!JSON.stringify(entry).includes('correct horse'));
  assert.deepEqual(Object.keys(entry).sort(), ['alias', 'auth', 'hostname', 'identity', 'port', 'user']);
});

// FR-011: the fourth way of the dialog. The password itself is typed into the terminal by
// the user, so the request that Rust receives has no field that could carry one.
test('a password entry names the method and no key', () => {
  const entry = toEntry(draft({ keyMode: 'password', key: '.ssh/id_ed25519_c', newKeyName: 'leftover', passphrase: 'typed-later' }));
  assert.deepEqual(entry, { alias: 'web-1', hostname: 'web-1.example.com', user: 'alice', port: 22, identity: null, auth: 'password' });
  // No field of any entry is a place for a password, whatever mode is chosen.
  for (const keyMode of ['agent', 'existing', 'new', 'password']) {
    assert.ok(!Object.keys(toEntry(draft({ keyMode, key: '.ssh/id_ed25519_c', newKeyName: 'k' }))).some(key => /pass|secret/i.test(key)), keyMode);
  }
  // A password entry needs no key: an empty key choice is not an error.
  assert.deepEqual(draftErrors(draft({ keyMode: 'password', key: '' })), {});
  assert.equal(draftValid(draft({ keyMode: 'password' })), true);
});
