import assert from 'node:assert/strict';
import { test } from 'node:test';
import { activateTab, closeTab, renameTab, setTabState, TAB_MAX } from '../src/lib/terminal-tabs.ts';
import {
  activateWorkspace, configuredWorkspaceTabs, createWorkspace, defaultWorkspaces, deleteWorkspace, findWorkspaceTab, getWorkspace,
  mountedWorkspaceTabs, moveWorkspaceTab, openWorkspaceTab, readWorkspaces, renameWorkspace, startRestoredTab,
  updateWorkspaceTabs, workspaceHasSessions, workspaceTabCount, writeWorkspaces
} from '../src/lib/workspaces.ts';

test('workspaces keep their identity, order and independent tab selection', () => {
  let state = openWorkspaceTab(defaultWorkspaces(), 1, 'fixture-a', 'ssh');
  state = openWorkspaceTab(state, 1, 'zsh', 'local');
  state = updateWorkspaceTabs(state, 1, tabs => activateTab(tabs, 1));
  assert.equal(createWorkspace(state, '   '), state);
  state = createWorkspace(state, ' Project ');
  assert.equal(state.activeId, 2);
  state = openWorkspaceTab(state, 2, 'fixture-a', 'ssh');
  state = renameWorkspace(state, 2, ' Renamed ');
  assert.deepEqual(state.items.map(workspace => [workspace.id, workspace.name, workspace.tabs.active]),
    [[1, null, 1], [2, 'Renamed', 3]]);
  const mounted = mountedWorkspaceTabs(state);
  state = activateWorkspace(state, 1);
  assert.equal(state.activeId, 1);
  assert.deepEqual(mountedWorkspaceTabs(state), mounted);
  assert.equal(activateWorkspace(state, 99), state);
});

test('moving an SSH or local tab preserves its mounted ID, object and session state', () => {
  let state = openWorkspaceTab(defaultWorkspaces(), 1, 'fixture-a', 'ssh');
  state = openWorkspaceTab(state, 1, 'zsh', 'local');
  state = updateWorkspaceTabs(state, 1, tabs => setTabState(tabs, 1, 'connected'));
  state = createWorkspace(state, 'Destination');
  state = openWorkspaceTab(state, 2, 'fixture-b', 'ssh');
  const mounted = mountedWorkspaceTabs(state);
  state = moveWorkspaceTab(state, 2, 2);
  state = moveWorkspaceTab(state, 1, 2);
  assert.deepEqual(getWorkspace(state, 1).tabs.order, []);
  assert.deepEqual(getWorkspace(state, 2).tabs.order, [3, 2, 1]);
  assert.equal(getWorkspace(state, 2).tabs.active, 1);
  assert.equal(findWorkspaceTab(state, 1).tab, mounted[0]);
  assert.equal(findWorkspaceTab(state, 2).tab, mounted[1]);
  assert.deepEqual(mountedWorkspaceTabs(state), mounted);
  assert.equal(moveWorkspaceTab(state, 1, 99), state);
  state = activateWorkspace(state, 1);
  const owner = findWorkspaceTab(state, 1).workspace.id;
  state = updateWorkspaceTabs(state, owner, tabs => setTabState(tabs, 1, 'exited', 7));
  assert.equal(findWorkspaceTab(state, 1).tab.exitCode, 7);
});

test('deletion requires confirmation for live or connecting tabs and removes only those panes', () => {
  let state = openWorkspaceTab(defaultWorkspaces(), 1, 'zsh', 'local');
  state = createWorkspace(state, 'Other');
  state = openWorkspaceTab(state, 2, 'fixture-a', 'ssh');
  assert.equal(deleteWorkspace(state, 2), state);
  assert.equal(workspaceHasSessions(getWorkspace(state, 2)), true);
  state = deleteWorkspace(state, 2, true);
  assert.equal(state.activeId, 1);
  assert.deepEqual(mountedWorkspaceTabs(state).map(tab => tab.id), [1]);
  state = updateWorkspaceTabs(state, 1, tabs => setTabState(tabs, 1, 'exited'));
  state = deleteWorkspace(state, 1);
  assert.equal(state.activeId, 3);
  assert.deepEqual(state.items[0].tabs.order, []);
});

test('storage restores structure and titles with every session idle until explicitly opened', () => {
  let state = openWorkspaceTab(defaultWorkspaces(), 1, 'fixture-a', 'ssh');
  state = updateWorkspaceTabs(state, 1, tabs => renameTab(tabs, 1, 'Deploy'));
  state = openWorkspaceTab(state, 1, 'fixture-b', 'ssh');
  state = updateWorkspaceTabs(state, 1, tabs => activateTab(tabs, 1));
  state = createWorkspace(state, 'Local');
  state = openWorkspaceTab(state, 2, 'zsh', 'local');
  state = updateWorkspaceTabs(state, 2, tabs => setTabState(tabs, 3, 'exited', 17));
  const raw = writeWorkspaces(state);
  assert.deepEqual(Object.keys(JSON.parse(raw).items[1].tabs[0]), ['id', 'kind', 'host', 'customTitle']);
  const restored = readWorkspaces(raw);
  assert.equal(writeWorkspaces(restored), raw);
  assert.deepEqual(mountedWorkspaceTabs(restored), []);
  assert.equal(workspaceHasSessions(getWorkspace(restored, 2)), false);
  assert.equal(findWorkspaceTab(restored, 1).tab.title, 'Deploy');
  assert.equal(getWorkspace(restored, 1).tabs.active, 1);
  assert.equal(restored.activeId, 2);
  const started = startRestoredTab(restored, 3, 'fish');
  assert.deepEqual(mountedWorkspaceTabs(started).map(tab => [tab.id, tab.host, tab.state]), [[3, 'fish', 'connecting']]);
  assert.equal(startRestoredTab(started, 3, 'zsh'), started);
  assert.equal(openWorkspaceTab(started, 2, 'fixture-c', 'ssh').nextTabId, 5);
});

test('four terminals per workspace, twelve sessions in all, and a move consumes no slot', () => {
  let state = createWorkspace(defaultWorkspaces(), 'Other');
  state = createWorkspace(state, 'Third');
  // Four terminals fit in each of the three workspaces: twelve sessions, the global limit.
  for (const workspace of [1, 2, 3]) {
    for (let i = 0; i < 4; i++) state = openWorkspaceTab(state, workspace, 'zsh', 'local');
  }
  assert.equal(workspaceTabCount(state), 12);
  // Every workspace is full, so nothing can be added anywhere.
  for (const workspace of [1, 2, 3]) assert.equal(openWorkspaceTab(state, workspace, 'fixture-limit', 'ssh'), state);
  // A move into a full workspace is refused; a freed place can be taken by an existing session.
  assert.equal(moveWorkspaceTab(state, 1, 2), state);
  state = updateWorkspaceTabs(state, 2, tabs => closeTab(tabs, 5));
  const moved = moveWorkspaceTab(state, 1, 2);
  assert.notEqual(moved, state);
  assert.equal(workspaceTabCount(moved), 11, 'a move consumes no slot');
  assert.equal(findWorkspaceTab(moved, 1).workspace.id, 2);
  // Workspace 1 now has a free window: a new terminal fits there, and nowhere else.
  const added = openWorkspaceTab(moved, 1, 'fixture-limit', 'ssh');
  assert.equal(findWorkspaceTab(added, 13).workspace.id, 1);
  assert.equal(workspaceTabCount(added), 12);
  assert.equal(openWorkspaceTab(added, 2, 'fixture-limit', 'ssh'), added);
});

test('a saved SSH tab leaves the workspace when its alias disappears from the config', () => {
  let state = openWorkspaceTab(defaultWorkspaces(), 1, 'gone', 'ssh');
  state = openWorkspaceTab(state, 1, 'live', 'ssh');
  state = openWorkspaceTab(state, 1, 'exited', 'ssh');
  state = openWorkspaceTab(state, 1, 'zsh', 'local');
  // Saved tabs come back idle; a tab that is still connecting is never pulled away.
  state = updateWorkspaceTabs(state, 1, tabs => setTabState(tabs, 1, 'idle'));
  state = updateWorkspaceTabs(state, 1, tabs => setTabState(tabs, 2, 'connected'));
  state = updateWorkspaceTabs(state, 1, tabs => setTabState(tabs, 3, 'exited', 1));
  state = updateWorkspaceTabs(state, 1, tabs => setTabState(tabs, 4, 'idle'));
  const next = configuredWorkspaceTabs(state, ['live']);
  assert.notEqual(next, state);
  assert.deepEqual(getWorkspace(next, 1).tabs.order, [2, 4], 'a running session and a local shell stay');
  assert.equal(getWorkspace(next, 1).tabs.byId[2].state, 'connected');
  assert.deepEqual(mountedWorkspaceTabs(next).map(tab => tab.id), [2]);
  assert.equal(configuredWorkspaceTabs(next, ['live', 'zsh']), next, 'nothing to hide means the same state');
});

test('invalid saved structures fall back or skip corrupt records and duplicate IDs', () => {
  assert.deepEqual(readWorkspaces('{'), defaultWorkspaces());
  assert.deepEqual(readWorkspaces('{"version":2,"items":[]}'), defaultWorkspaces());
  const tab = { id: 2, kind: 'ssh', host: 'fixture-a' };
  const restored = readWorkspaces(JSON.stringify({ version: 1, activeId: 99, items: [
    { id: 1, tabs: [tab, tab, { id: 3, kind: 'bad', host: 'bad' }] },
    { id: 1, tabs: [] }, null, { id: 2, tabs: [tab] }
  ] }));
  assert.equal(restored.activeId, 1);
  assert.deepEqual(restored.items.map(item => item.tabs.order), [[2], []]);
  assert.deepEqual(mountedWorkspaceTabs(restored), []);
});

test('restoring a workspace shows only configured SSH aliases and keeps local terminals', () => {
  let state = defaultWorkspaces();
  for (const [host, kind] of [['old','ssh'], ['current','ssh'], ['zsh','local']]) {
    state = openWorkspaceTab(state, 1, host, kind);
  }
  assert.equal(configuredWorkspaceTabs(state, ['current']), state);
  const restored = readWorkspaces(writeWorkspaces(state));
  const {tabs} = configuredWorkspaceTabs(restored, ['current']).items[0];
  assert.deepEqual(tabs.order.map(id => tabs.byId[id].host), ['current', 'zsh']);
});
