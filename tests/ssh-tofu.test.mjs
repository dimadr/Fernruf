import assert from 'node:assert/strict';
import { test } from 'node:test';
import { confirmationRequest, endpointLabel } from '../src/lib/ssh-tofu.ts';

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
