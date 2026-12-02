import assert from 'node:assert/strict';
import { test } from 'node:test';
import { lockTimeouts, remainingDelay, timeoutLabel, validPin } from '../src/lib/app-lock.ts';

test('the lock PIN is exactly six ASCII digits', () => {
  for (const value of ['123456', '000000', '987654']) assert.equal(validPin(value), true);
  for (const value of ['12345', '1234567', '12345a', ' 12345', '١٢٣٤٥٦', '']) {
    assert.equal(validPin(value), false);
  }
});

test('lock timeouts match the supported one-to-thirty minute choices', () => {
  assert.deepEqual(lockTimeouts, [60, 300, 600, 900, 1800]);
  assert.deepEqual(lockTimeouts.map(timeoutLabel), [
    '1 минута', '5 минут', '10 минут', '15 минут', '30 минут'
  ]);
});

test('the retry countdown never becomes negative', () => {
  assert.equal(remainingDelay(10, 0), 10);
  assert.equal(remainingDelay(10, 4.9), 6);
  assert.equal(remainingDelay(10, 10), 0);
  assert.equal(remainingDelay(10, 99), 0);
  assert.equal(remainingDelay(-5, 1), 0);
});
