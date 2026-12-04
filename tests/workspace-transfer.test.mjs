import test from 'node:test';
import assert from 'node:assert/strict';
import {
  createWorkspace, defaultWorkspaces, mountedWorkspaceTabs, openWorkspaceTab, readWorkspaces,
  updateWorkspacePanes, workspaceSnapshot
} from '../src/lib/workspaces.ts';
import { resizeSplit, splitSelectedPane } from '../src/lib/terminal-panes.ts';
import {
  decideWorkspaces, pendingWorkspaces, readWorkspaceTransfers, receiveBackupWorkspaces, receiveSyncedWorkspaces,
  syncWorkspaceInput, writeWorkspaceStorage
} from '../src/lib/workspace-transfer.ts';
import { readPreferences, restoreMonitoring } from '../src/lib/monitor.ts';

function localLayout() {
  let state = openWorkspaceTab(defaultWorkspaces(), 1, 'zsh', 'local');
  state = createWorkspace(state, 'Команда');
  state = openWorkspaceTab(state, 2, 'fixture-ssh-alias', 'ssh');
  state = updateWorkspacePanes(state, 2, panes => splitSelectedPane(splitSelectedPane(panes, 'x'), 'y'));
  return updateWorkspacePanes(state, 2, panes => resizeSplit(resizeSplit(panes, 3, 0.39), 5, 0.71));
}

test('encrypted transfer input is purely structural and legacy local storage still restores idle tabs', () => {
  const local = localLayout();
  Object.assign(local.items[1].tabs.byId[2], {
    state: 'connected', output: 'fixture-output', pid: 9876, password: 'fixture-password',
    exitCode: 17, forwardingWarning: 'fixture-warning'
  });
  local.items[1].panes.root.privateKey = 'fixture-key';
  const snapshot = workspaceSnapshot(local);
  assert.deepEqual(Object.keys(snapshot.items[1].tabs[0]), ['id', 'kind', 'host', 'customTitle']);
  const serialized = JSON.stringify(snapshot);
  assert.doesNotMatch(serialized, /fixture-output|fixture-password|fixture-warning|fixture-key|9876|connected/);
  const restored = readWorkspaces(serialized);
  assert.equal(mountedWorkspaceTabs(restored).length, 0);
  assert.deepEqual(workspaceSnapshot(restored), snapshot);
  assert.equal(snapshot.items[1].panes.root.second.ratio, 0.71);
});

test('workspace names remain readable by Rust after Unicode truncation', () => {
  const local = createWorkspace(defaultWorkspaces(), 'a'.repeat(63) + '😀');
  assert.equal(workspaceSnapshot(local).items[1].name, 'a'.repeat(63) + '\uFFFD');
  assert.equal(workspaceSnapshot(createWorkspace(local, '😀')).items[2].name, '😀');
});

test('both transfer paths preserve live tabs, including tabs in other workspaces', () => {
  const live = localLayout();
  live.items[0].tabs.byId[1].state = 'connected';
  live.items[1].tabs.byId[2].state = 'exited';
  const before = workspaceSnapshot(live);
  const incoming = workspaceSnapshot(createWorkspace(defaultWorkspaces(), 'Incoming'));
  for (const receive of [receiveSyncedWorkspaces, receiveBackupWorkspaces]) {
    const transfers = receive(before, {}, incoming);
    assert.deepEqual(pendingWorkspaces(transfers).snapshot, incoming);
    assert.equal(decideWorkspaces(live, transfers, true), undefined);
    const kept = decideWorkspaces(live, transfers, false);
    assert.equal(kept.workspaces, live);
    assert.equal(pendingWorkspaces(kept.transfers), undefined);
    assert.deepEqual(workspaceSnapshot(live), before);
  }
  assert.equal(mountedWorkspaceTabs(live).length, 2);
});

test('a pending layout survives restart and requires a decision before replacement', () => {
  const empty = defaultWorkspaces();
  const original = workspaceSnapshot(empty);
  assert.equal(syncWorkspaceInput(original, {}), undefined);
  const incoming = workspaceSnapshot(localLayout());
  const transfers = receiveSyncedWorkspaces(original, {}, incoming);
  const disk = writeWorkspaceStorage(empty, transfers);
  const reopened = readWorkspaces(disk);
  assert.deepEqual(workspaceSnapshot(reopened), original);
  const receipt = readWorkspaceTransfers(disk);
  const applied = decideWorkspaces(reopened, receipt, true);
  assert.equal(pendingWorkspaces(applied.transfers), undefined);
  assert.equal(mountedWorkspaceTabs(applied.workspaces).length, 0);
  assert.deepEqual(workspaceSnapshot(applied.workspaces), incoming);
  assert.equal(applied.workspaces.items[1].tabs.byId[2].host, 'fixture-ssh-alias');
  assert.equal(applied.workspaces.items[1].tabs.byId[2].state, 'idle');
});

test('a sync echo keeps edits made during exchange and an unchanged receipt is never reapplied', () => {
  const submitted = workspaceSnapshot(localLayout());
  const edited = workspaceSnapshot(createWorkspace(localLayout(), 'During sync'));
  const transfers = receiveSyncedWorkspaces(edited, {}, submitted, submitted);
  assert.equal(pendingWorkspaces(transfers), undefined);
  assert.equal(receiveSyncedWorkspaces(edited, transfers, submitted), transfers);
  assert.equal(receiveSyncedWorkspaces(edited, transfers), transfers);
  assert.equal(syncWorkspaceInput(edited, transfers), edited);
});

test('old archives leave layouts alone and imported poll preferences remain paused locally', () => {
  const before = workspaceSnapshot(localLayout());
  const transfers = {};
  assert.equal(receiveBackupWorkspaces(before, transfers, null), transfers);
  assert.deepEqual(restoreMonitoring(['existing', 'incoming'], new Set(['existing'])), ['incoming']);
  assert.deepEqual(restoreMonitoring(['existing'], new Set(['existing']), true), ['existing']);
  assert.deepEqual(readPreferences('{"paused":["incoming"]}').paused, ['incoming']);
});
