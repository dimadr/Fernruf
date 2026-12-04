import assert from 'node:assert/strict';
import { test } from 'node:test';
import { paneGeometry } from '../src/lib/pane-geometry.ts';
import {
  getPane, listPanes, movePaneTab, resizeSplit, selectPane, selectedPane, singlePane,
  splitSelectedPane, togglePaneMaximized
} from '../src/lib/terminal-panes.ts';
import {
  activateWorkspace, closeWorkspacePane, createWorkspace, defaultWorkspaces, getWorkspace,
  mountedWorkspaceTabs, openWorkspaceTab, readWorkspaces, updateWorkspacePanes, writeWorkspaces
} from '../src/lib/workspaces.ts';

test('nested row and column splits allocate independent areas and resize by divider ID', () => {
  const row = splitSelectedPane(singlePane(5), 'x');
  let layout = splitSelectedPane(row, 'y');
  const right = row.active;
  const secondDivider = layout.root.second.id;
  const before = paneGeometry(layout, 1000, 620);
  assert.deepEqual(before.panes.map(({ pane, rectangle }) => [pane.id, rectangle]), [
    [1, { x: 0, y: 0, width: 496, height: 620 }],
    [right, { x: 504, y: 0, width: 496, height: 306 }],
    [layout.active, { x: 504, y: 314, width: 496, height: 306 }]
  ]);
  layout = resizeSplit(layout, secondDivider, 0.66);
  const resized = paneGeometry(layout, 1000, 620);
  assert.deepEqual(resized.panes[0], before.panes[0]);
  assert.equal(resized.panes[1].rectangle.height, 404);
  assert.equal(resized.panes[2].rectangle.height, 208);
  assert.equal(paneGeometry(layout, 100, 100).width, 448, 'narrow canvas scrolls instead of collapsing xterm');
  assert.equal(paneGeometry(layout, 100, 100).height, 296);
});

test('an occupied destination swaps occupants while the terminal pool remains the same', () => {
  let state = openWorkspaceTab(defaultWorkspaces(), 1, 'fixture-a', 'ssh');
  state = updateWorkspacePanes(state, 1, layout => splitSelectedPane(layout, 'x'));
  state = openWorkspaceTab(state, 1, 'zsh', 'local');
  const mounted = mountedWorkspaceTabs(state);
  const destination = getWorkspace(state, 1).panes.active;
  state = updateWorkspacePanes(state, 1, layout => movePaneTab(layout, 1, destination));
  const workspace = getWorkspace(state, 1);
  assert.deepEqual(listPanes(workspace.panes.root).map(pane => pane.tabId), [2, 1]);
  assert.equal(workspace.tabs.active, 1);
  assert.deepEqual(mountedWorkspaceTabs(state), mounted);
  assert.equal(mountedWorkspaceTabs(state)[0], mounted[0]);
  assert.equal(mountedWorkspaceTabs(state)[1], mounted[1]);
});

test('a pending connection fills its original pane without stealing focus', () => {
  let state = openWorkspaceTab(defaultWorkspaces(), 1, 'fixture-a', 'ssh');
  state = updateWorkspacePanes(state, 1, layout => splitSelectedPane(layout, 'x'));
  const destination = getWorkspace(state, 1).panes.active;
  state = updateWorkspacePanes(state, 1, layout => selectPane(layout, 1));
  state = openWorkspaceTab(state, 1, 'zsh', 'local', destination);
  assert.equal(getWorkspace(state, 1).tabs.active, 1);
  assert.equal(getPane(getWorkspace(state, 1).panes, destination).tabId, 2);
  const closed = closeWorkspacePane(state, 1, destination, true);
  assert.equal(openWorkspaceTab(closed, 1, 'zsh', 'local', destination), closed);
});

test('maximizing preserves the tree and closing a pane removes only its confirmed session', () => {
  let state = openWorkspaceTab(defaultWorkspaces(), 1, 'fixture-a', 'ssh');
  state = updateWorkspacePanes(state, 1, layout => splitSelectedPane(layout, 'x'));
  state = openWorkspaceTab(state, 1, 'zsh', 'local');
  state = updateWorkspacePanes(state, 1, layout => splitSelectedPane(layout, 'y'));
  state = openWorkspaceTab(state, 1, 'fixture-b', 'ssh');
  const layout = getWorkspace(state, 1).panes;
  const max = togglePaneMaximized(layout);
  assert.equal(max.root, layout.root);
  assert.deepEqual(paneGeometry(max, 1000, 700).panes.map(({ pane }) => pane.tabId), [3]);
  assert.deepEqual(togglePaneMaximized(max), layout);
  assert.equal(closeWorkspacePane(state, 1, layout.active), state);
  state = closeWorkspacePane(state, 1, layout.active, true);
  assert.deepEqual(mountedWorkspaceTabs(state).map(tab => tab.id), [1, 2]);
  assert.deepEqual(listPanes(getWorkspace(state, 1).panes.root).map(pane => pane.tabId), [1, 2]);
});

test('saved workspaces retain their own tree, proportions and selection with no mounted sessions', () => {
  let state = openWorkspaceTab(defaultWorkspaces(), 1, 'fixture-a', 'ssh');
  state = updateWorkspacePanes(state, 1, layout => splitSelectedPane(layout, 'x'));
  state = openWorkspaceTab(state, 1, 'zsh', 'local');
  state = updateWorkspacePanes(state, 1, layout => resizeSplit(layout, layout.root.id, 0.7));
  state = updateWorkspacePanes(state, 1, togglePaneMaximized);
  state = createWorkspace(state, 'Other');
  state = updateWorkspacePanes(state, 2, layout => splitSelectedPane(layout, 'y'));
  state = activateWorkspace(state, 1);
  const restored = readWorkspaces(writeWorkspaces(state));
  assert.equal(restored.activeId, 1);
  assert.deepEqual(restored.items.map(item => item.panes), state.items.map(item => item.panes));
  assert.equal(selectedPane(restored.items[0].panes).tabId, 2);
  assert.deepEqual(mountedWorkspaceTabs(restored), []);
});

test('stage A workspaces migrate to one area with their earlier selected tab', () => {
  const restored = readWorkspaces(JSON.stringify({ version: 1, activeId: 1, items: [{
    id: 1, activeTabId: 7, tabs: [{ id: 7, kind: 'ssh', host: 'fixture-a' }]
  }] }));
  assert.deepEqual(restored.items[0].panes, singlePane(7));
  assert.deepEqual(mountedWorkspaceTabs(restored), []);
});
