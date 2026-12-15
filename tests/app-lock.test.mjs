import assert from 'node:assert/strict';
import { test } from 'node:test';
import { consumeLockShortcut, lockTimeouts, remainingDelay, staleLockStatus, timeoutLabel, validPin } from '../src/lib/app-lock.ts';
import { setTabState } from '../src/lib/terminal-tabs.ts';
import {
  createWorkspace, defaultWorkspaces, getWorkspace, mountedWorkspaceTabs, openWorkspaceTab,
  startRestoredTab, stopWorkspaceTerminals, updateWorkspaceTabs, workspaceSnapshot
} from '../src/lib/workspaces.ts';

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


test('quick unlock retains the epoch and ignores late lock and status responses', () => {
  const prior = { locked: false, lock_epoch: 0, error: null };
  const locked = { locked: true, lock_epoch: 1, error: null };
  const unlocked = { locked: false, lock_epoch: 1, error: null };
  assert.equal(staleLockStatus(prior, unlocked), false, 'unlock reveals a missed lock');
  assert.equal(staleLockStatus(locked, unlocked), false);
  assert.equal(staleLockStatus(unlocked, locked), true);
  assert.equal(staleLockStatus(unlocked, prior), true);
  assert.equal(staleLockStatus(unlocked, { locked: true, lock_epoch: 2, error: null }), false);
  assert.equal(staleLockStatus(locked, { ...locked, error: 'previous Keychain read failed' }), true);
});

test('locking clears mounts across workspaces and preserves the exact layout for manual launch', () => {
  let state = defaultWorkspaces();
  state = openWorkspaceTab(state, 1, 'fixture-a', 'ssh');
  state = openWorkspaceTab(state, 1, 'zsh', 'local');
  state = updateWorkspaceTabs(state, 1, tabs => setTabState(tabs, 1, 'connected'));
  state = createWorkspace(state, 'Other workspace');
  state = openWorkspaceTab(state, 2, 'fixture-b', 'ssh');
  state = openWorkspaceTab(state, 2, 'zsh', 'local');
  state = updateWorkspaceTabs(state, 2, tabs => setTabState(tabs, 3, 'exited', 7));
  assert.deepEqual(mountedWorkspaceTabs(state).map(tab => tab.id), [1, 2, 3, 4]);

  const stopped = stopWorkspaceTerminals(state);
  assert.deepEqual(mountedWorkspaceTabs(stopped), []);
  assert.deepEqual(workspaceSnapshot(stopped), workspaceSnapshot(state));
  assert.equal(getWorkspace(stopped, 2).tabs.byId[3].exitCode, null);

  // The same layout remains on unlock. Only the explicit Start action mounts a PTY.
  const restarted = startRestoredTab(stopped, 1, 'fixture-a');
  assert.deepEqual(mountedWorkspaceTabs(restarted).map(tab => tab.id), [1]);
  assert.deepEqual(workspaceSnapshot(restarted), workspaceSnapshot(stopped));
});

function shortcut(overrides, isMac = false) {
  const effects = [];
  const lock = consumeLockShortcut({
    code: 'KeyL', key: 'L', ctrlKey: true, shiftKey: true, metaKey: false, altKey: false,
    preventDefault: () => effects.push('prevent'),
    stopPropagation: () => effects.push('stop'),
    ...overrides
  }, isMac);
  return [lock, ...effects];
}

test('Windows App Lock reserves Ctrl+Shift+L and leaves Ctrl+L to the terminal', () => {
  assert.deepEqual(shortcut({}), [true, 'prevent', 'stop']);
  assert.deepEqual(shortcut({ key: 'Д' }), [true, 'prevent', 'stop']);
  assert.deepEqual(shortcut({ shiftKey: false, key: 'l' }), [false]);
  assert.deepEqual(shortcut({ repeat: true }), [false, 'prevent', 'stop']);
});

test('App Lock excludes modified input and retains the macOS shortcut', () => {
  for (const other of [{ altKey: true }, { metaKey: true }, { isComposing: true }, { code: 'KeyK', key: 'K' }]) {
    assert.deepEqual(shortcut(other), [false]);
  }
  assert.deepEqual(shortcut({}, true), [false]);
  assert.deepEqual(shortcut({ ctrlKey: false, shiftKey: false, metaKey: true }, true), [true, 'prevent', 'stop']);
});
