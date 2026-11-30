import { test } from 'node:test';
import assert from 'node:assert/strict';
import { setImmediate } from 'node:timers/promises';
import { DashboardMonitor, failure, intervals, readPreferences, readSample } from '../src/lib/monitor.ts';

function scheduler(t, poll, onError = assert.fail) {
  t.mock.timers.enable({ apis: ['setTimeout', 'Date'], now: 1000 });
  const monitor = new DashboardMonitor(poll, onError, Date.now);
  t.after(() => monitor.stop());
  return monitor;
}

test('preferences are opt-in, validated and survive a storage round trip', () => {
  const defaults = { interval: 30, enabled: [], manual: [], locked: [] };
  for (const raw of [null, 'null', 'bad json', '{"interval":5}']) assert.deepEqual(readPreferences(raw), defaults);
  for (const interval of intervals) {
    const prefs = { interval, enabled: ['sample-a'], manual: ['sample-b'], locked: ['sample-a'] };
    assert.deepEqual(readPreferences(JSON.stringify(prefs)), prefs);
  }
  assert.deepEqual(readPreferences('{"enabled":["sample","sample",false,"-option"]}').enabled, ['sample']);
});

test('four shared slots, manual priority, no duplicate or disabled queued polls', async t => {
  const calls = [], release = new Map();
  function start(host) {
    calls.push(host);
    return new Promise(resolve => release.set(host, resolve));
  }
  const monitor = scheduler(t, start);
  monitor.configure(['a','b','c','d','e','f','g'], 15);
  monitor.request('a', () => start('duplicate'));
  monitor.request('m', () => start('manual'));
  monitor.configure(['a','b','c','d','f','g'], 15);
  t.mock.timers.tick(30000);
  assert.deepEqual(calls, ['a','b','c','d']);
  release.get('a')(); await setImmediate();
  release.get('b')(); await setImmediate();
  assert.deepEqual(calls, ['a','b','c','d','manual','f']);
  monitor.stop();
  for (const resolve of release.values()) resolve();
  await setImmediate();
  t.mock.timers.tick(120000);
  monitor.request('z', () => start('late'));
  assert.equal(calls.length, 6);
});

test('new hosts poll immediately, each interval applies from the actual start', async t => {
  const calls = [];
  const monitor = scheduler(t, async h => { calls.push(h); });
  monitor.configure(['a'], 30);
  await setImmediate();
  t.mock.timers.tick(10000);
  monitor.configure(['a','b'], 30);
  await setImmediate();
  monitor.configure(['a','b'], 15);
  t.mock.timers.tick(5000); await setImmediate();
  assert.deepEqual(calls, ['a','b','a']);
  monitor.configure(['b'], 15);
  t.mock.timers.tick(10000); await setImmediate();
  assert.deepEqual(calls, ['a','b','a','b']);
  monitor.configure([], 60);
  t.mock.timers.tick(120000);
  assert.equal(calls.length, 4);
});

test('Locked suspends retries; unlock and immediate metrics share a slot', async t => {
  const calls = [];
  let denied = true;
  async function poll(host) {
    calls.push('poll');
    if (denied) throw { state: 'locked', message: 'denied' };
  }
  const monitor = scheduler(t, poll, (host, error) => {
    assert.equal(error.state, 'locked');
    monitor.configure([], 30);
  });
  monitor.configure(['a'], 30);
  await setImmediate();
  t.mock.timers.tick(120000);
  assert.deepEqual(calls, ['poll']);
  monitor.request('a', async () => {
    calls.push('unlock');
    denied = false;
    monitor.configure(['a'], 30);
    await poll('a');
  });
  await setImmediate();
  assert.deepEqual(calls, ['poll','unlock','poll']);
  t.mock.timers.tick(30000); await setImmediate();
  assert.deepEqual(calls, ['poll','unlock','poll','poll']);
});

test('errors preserve the last successful sample and its original timestamp', () => {
  const previous = {state: 'ok', busy: true, metrics: {cpu: 25}, updated: 12345};
  for (const code of ['offline','locked','unknown','invalid']) {
    const next = failure(previous, { state: code, message: 'sample error' });
    assert.equal(next.state, code === 'invalid' ? 'unknown' : code);
    assert.equal(next.metrics, previous.metrics);
    assert.equal(next.updated, previous.updated);
    assert.equal(next.busy, false);
  }
});

test('a restored sample carries measurements and time, never a live connection status', () => {
  const metrics = { hostname: 'sample', os: 'Synthetic', cpu: 24, ram: 15, disk: 50, uptime: 120, load: '1' };
  const sample = { metrics, updated: 12345 };
  assert.deepEqual(readSample(JSON.stringify({ ...sample, state: 'ok' })), sample);
  for (const raw of [null, 'bad', '{}', '{"updated":12345}', JSON.stringify({ metrics, updated: 'bad' })]) {
    assert.equal(readSample(raw), undefined);
  }
});
