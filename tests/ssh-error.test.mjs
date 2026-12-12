import assert from 'node:assert/strict';
import { test } from 'node:test';
import { sshError, sshErrorKind, sshErrorKinds, sshErrorText } from '../src/lib/ssh-error.ts';
import { messages } from '../src/lib/i18n/messages.ts';
import { failure } from '../src/lib/monitor.ts';

// FR-012: a connection failure is named by its cause and never by a guess.
test('the cause of a connection error comes from the code Rust gives it', () => {
  assert.deepEqual(sshErrorKinds, ['timeout', 'refused', 'unreachable', 'dns', 'auth', 'hostkey', 'changed', 'unverified', 'other']);
  for (const kind of sshErrorKinds) assert.equal(sshErrorKind('ssh.' + kind), kind);
  assert.equal(sshErrorKind('tofu_unverified'), 'unverified');
  // Anything else is not a connection error: it keeps its own handling.
  for (const code of ['ssh.guess', 'ssh', 'ssh.', 'locked', 'internal', 'tofu_stale', undefined, null, 7, {}]) {
    assert.equal(sshErrorKind(code), null, String(code));
  }
  // The failure the user reported: a timeout, not a host key that could not be verified.
  assert.deepEqual(sshError({ code: 'ssh.timeout', detail: 'ssh: connect to host 10.0.0.1 port 2222: Operation timed out' }),
    { kind: 'timeout', detail: 'ssh: connect to host 10.0.0.1 port 2222: Operation timed out' });
  assert.deepEqual(sshError({ code: 'ssh.other' }), { kind: 'other', detail: '' });
  assert.deepEqual(sshError({ code: 'ssh.timeout', detail: 5 }), { kind: 'timeout', detail: '' });
  assert.equal(sshError({ state: 'offline', message: 'ssh: connect to host a port 22: Connection refused' }), null);
  assert.equal(sshError('ssh: connect to host a port 22: Connection refused'), null);
  assert.equal(sshError(null), null);
});

test('every cause has a description in each of the four languages', () => {
  const languages = ['ru', 'en', 'de', 'zh'];
  for (const kind of sshErrorKinds) {
    const text = messages['sshError.' + kind];
    assert.equal(text.length, 4, kind);
    // The description alone names the cause; the technical text is shown separately.
    for (const value of text) assert.ok(value.trim() && !value.includes('{'), kind);
  }
  assert.equal(messages['sshError.other'][1], 'OpenSSH reported an error that Fernruf does not classify. Details below.');
  assert.deepEqual(languages.map((_, index) => messages['sshError.timeout'][index] === messages['sshError.changed'][index]), [false, false, false, false]);
  for (const key of ['sshError.title', 'sshError.details', 'card.password', 'card.passwordHint', 'card.hostkey', 'sftp.password', 'newhost.keyPassword', 'newhost.passwordHint',
    'newhost.result.timeout', 'newhost.result.refused', 'newhost.result.dns', 'newhost.result.password', 'newhost.result.no_password', 'newhost.error.auth']) {
    assert.equal(messages[key].length, 4, key);
  }
});

test('a description and the technical text are joined only when there is text', () => {
  const describe = kind => kind.toUpperCase();
  assert.equal(sshErrorText('timeout', 'ssh: timed out', describe), 'TIMEOUT ssh: timed out');
  assert.equal(sshErrorText('timeout', '', describe), 'TIMEOUT');
});

test('a failed dashboard check keeps the cause the backend named', () => {
  const previous = { state: 'ok', busy: true, metrics: { cpu: 25 }, updated: 12345 };
  const timedOut = failure(previous, { state: 'offline', reason: 'timeout', message: 'ssh: connect to host db port 22: Operation timed out' });
  assert.equal(timedOut.state, 'offline');
  assert.equal(timedOut.reason, 'timeout');
  assert.equal(timedOut.message, 'ssh: connect to host db port 22: Operation timed out');
  assert.equal(timedOut.metrics, previous.metrics);
  const changed = failure(previous, { state: 'hostkey', reason: 'changed', message: 'Host key verification failed.' });
  assert.equal(changed.state, 'hostkey');
  assert.equal(changed.reason, 'changed');
  // A password-only entry is reported as such, not as a failed key.
  assert.equal(failure(previous, { state: 'password', message: 'x' }).state, 'password');
  // An unknown or missing cause is not invented.
  for (const reason of [undefined, 'guess', 5, null]) {
    const next = failure(previous, { state: 'offline', reason, message: 'ssh: connect to host a port 22: Connection refused' });
    assert.equal(next.reason, undefined, String(reason));
    assert.equal(next.state, 'offline');
  }
  assert.equal(failure(previous, { state: 'hostkeys', message: 'x' }).state, 'unknown');
  assert.equal(failure(previous, 'text').state, 'unknown');
});
