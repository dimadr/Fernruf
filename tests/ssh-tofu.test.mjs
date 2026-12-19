import assert from 'node:assert/strict';
import { test } from 'node:test';
import { confirmationRequest, endpointLabel, fingerprintSegments } from '../src/lib/ssh-tofu.ts';

const observation = {
  token: 'fixture-token',
  hostname: '2001:db8::1',
  port: 2222,
  host_key_alias: 'trust-name',
  key: { kind: 'ssh-ed25519', fingerprint: 'SHA256:fixture' }
};

test('both TOFU entry points submit only the backend confirmation token', () => {
  assert.deepEqual(confirmationRequest(observation), { confirmation: { token: 'fixture-token' } });
});

test('the TOFU dialog identifies the effective hostname, port, and HostKeyAlias', () => {
  assert.equal(endpointLabel(observation), '[2001:db8::1]:2222 · HostKeyAlias trust-name');
  assert.equal(endpointLabel({ ...observation, hostname: 'example.invalid', host_key_alias: null }),
    'example.invalid:2222');
});

test('fingerprint segments preserve the exact value and avoid a one-character tail', () => {
  const fingerprints = [
    'SHA256:olRnV1zLxN8Azv9MijUt/tPR9VdXsWwtkGjDeu7v4',
    'SHA256:fixture',
    'MD5:aa:bb:cc:dd:ee:ff:00:11:22:33:44:55:66:77:88:99',
    'plain-fingerprint-without-prefix'
  ];
  for (const value of fingerprints) {
    const segments = fingerprintSegments(value);
    assert.equal(segments.join(''), value);
    assert.ok(segments.every(segment => segment.length > 0 && !/\s/.test(segment)), value);
    if (segments.length > 1) {
      assert.ok(segments.every(segment => segment.length >= 4), `${value}: ${JSON.stringify(segments)}`);
      assert.ok(Math.max(...segments.map(segment => segment.length)) <= 8, `${value}: ${JSON.stringify(segments)}`);
    }
  }
  assert.deepEqual(fingerprintSegments('SHA256:olRnV1zLxN8Azv9MijUt/tPR9VdXsWwtkGjDeu7v4').join(''),
    'SHA256:olRnV1zLxN8Azv9MijUt/tPR9VdXsWwtkGjDeu7v4');
  assert.deepEqual(fingerprintSegments(''), []);
});
