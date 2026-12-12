import assert from 'node:assert/strict';
import { test } from 'node:test';
import { activateTab, setTabState } from '../src/lib/terminal-tabs.ts';
import { paneGeometry } from '../src/lib/pane-geometry.ts';
import {
  activateWindow, activeWindow, canAddWindow, closeWindow, listPanes, resizeSplit, rowWindows,
  selectedPane, singlePane, splitSelectedPane, togglePaneMaximized
} from '../src/lib/terminal-panes.ts';
import {
  closeWorkspacePane, createWorkspace, defaultWorkspaces, findWorkspaceTab, getWorkspace, moveWorkspaceTab,
  openWorkspaceTab, readWorkspaces, updateWorkspaceTabs, writeWorkspaces
} from '../src/lib/workspaces.ts';

const shape = (layout) => [rowWindows(layout).map(pane => pane.tabId), activeWindow(layout).tabId];
const four = () => {
  let state = defaultWorkspaces();
  for (const host of ['a', 'b', 'c', 'd']) state = openWorkspaceTab(state, 1, host, 'ssh');
  return state;
};
// A workspace saved by an earlier build with a hand-made tree (the old Split buttons).
const legacyState = (layout, activeTabId, tabs) => readWorkspaces(JSON.stringify({
  version: 2, activeId: 1,
  items: [{ id: 1, name: null, activeTabId, tabs, panes: { root: layout.root, active: layout.active, maximized: layout.maximized } }]
}));
const mountedTabs = (state) => state.items.flatMap(({ tabs }) => tabs.order.map(id => tabs.byId[id]))
  .filter(tab => tab.state !== 'idle').map(tab => tab.id).sort((a, b) => a - b);

test('legacy geometry: nested row and column splits allocate independent areas and resize by divider ID', () => {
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

test('each added terminal gets a window of its own: a row of three above the active one', () => {
  let state = defaultWorkspaces();
  state = openWorkspaceTab(state, 1, 'fixture-a', 'ssh');
  state = openWorkspaceTab(state, 1, 'zsh', 'local');
  state = openWorkspaceTab(state, 1, 'fixture-b', 'ssh');
  state = openWorkspaceTab(state, 1, 'fixture-c', 'ssh');
  // The regression: terminals used to replace the active window's content, one after another.
  const layout = getWorkspace(state, 1).panes;
  assert.deepEqual(shape(layout), [[1, 2, 3], 4]);
  assert.deepEqual(listPanes(layout.root).map(pane => pane.tabId), [1, 2, 3, 4], 'no terminal is hidden');
  const [first, second, third, active] = paneGeometry(layout, 1000, 600).panes.map(({ rectangle }) => rectangle);
  assert.ok(first.y === second.y && second.y === third.y, 'the row is on top');
  assert.ok(active.y >= third.y + third.height, 'the active window is below the row');
  assert.equal(active.width, 1000, 'the active window spans the full width');
  assert.ok(Math.abs(active.height - 300) <= 8, 'the active window takes about half the height');
  assert.equal(canAddWindow(layout), false);
  // The fifth terminal is refused and closes nothing.
  assert.equal(openWorkspaceTab(state, 1, 'fixture-d', 'ssh'), state);
  assert.deepEqual(listPanes(getWorkspace(state, 1).panes.root).map(pane => pane.tabId), [1, 2, 3, 4]);
});

test('selecting a terminal swaps it with the active one and never touches a session', () => {
  let state = four();
  state = updateWorkspaceTabs(state, 1, tabs => setTabState(tabs, 1, 'connected'));
  const mounted = mountedTabs(state);
  const layout = getWorkspace(state, 1).panes;
  const swapped = activateWindow(layout, rowWindows(layout)[0].id);
  assert.deepEqual(shape(swapped), [[4, 2, 3], 1]);
  assert.deepEqual(listPanes(swapped.root).map(pane => pane.tabId).sort(), [1, 2, 3, 4], 'no tab is hidden or duplicated');
  assert.equal(activateWindow(swapped, activeWindow(swapped).id), swapped, 'choosing the active terminal changes nothing');
  // The same through the tab strip, and a session keeps its state.
  state = updateWorkspaceTabs(state, 1, tabs => activateTab(tabs, 2));
  assert.deepEqual(shape(getWorkspace(state, 1).panes), [[1, 4, 3], 2],
    'the previously active terminal takes the chosen window\u2019s place in the row');
  assert.deepEqual(mountedTabs(state), mounted);
  assert.equal(mountedTabs(state)[0], mounted[0]);
});

test('closing a window leaves no empty placeholder', () => {
  let state = four();
  const layout = () => getWorkspace(state, 1).panes;
  assert.deepEqual(shape(layout()), [[1, 2, 3], 4]);
  assert.equal(closeWorkspacePane(state, 1, rowWindows(layout())[1].id), state, 'a live session asks first');
  state = closeWorkspacePane(state, 1, rowWindows(layout())[1].id, true);
  assert.deepEqual(shape(layout()), [[1, 3], 4], 'the row shrinks, the active terminal stays');
  state = closeWorkspacePane(state, 1, activeWindow(layout()).id, true);
  assert.deepEqual(shape(layout()), [[3], 1], 'the left neighbour comes down and becomes active');
  state = closeWorkspacePane(state, 1, rowWindows(layout())[0].id, true);
  assert.deepEqual(shape(layout()), [[], 1]);
  state = closeWorkspacePane(state, 1, activeWindow(layout()).id, true);
  assert.deepEqual(shape(layout()), [[], null], 'an empty workspace is one empty window');
  assert.equal(listPanes(layout().root).length, 1);
  assert.equal(canAddWindow(layout()), true);
});

test('a saved layout with a full row comes back with every session idle and its shape intact', () => {
  const restored = readWorkspaces(writeWorkspaces(four()));
  assert.deepEqual(shape(getWorkspace(restored, 1).panes), [[1, 2, 3], 4]);
  assert.deepEqual(shape(readWorkspaces(writeWorkspaces(restored)).items[0].panes), [[1, 2, 3], 4]);
  assert.deepEqual(mountedTabs(restored), []);
});

const pane = (id, tabId) => ({ kind: 'pane', id, tabId });

test('legacy: maximizing keeps the tree and closing removes only the confirmed session', () => {
  // Saved by an earlier build: a column split with a stacked pair on the right.
  // Tabs: 1 left, 2 and 3 stacked right; the upper right window is active.
  const layout = {
    root: { kind: 'split', id: 3, axis: 'x', ratio: 0.5, first: pane(1, 1),
      second: { kind: 'split', id: 4, axis: 'y', ratio: 0.5, first: pane(2, 2), second: pane(5, 3) } },
    active: 2, maximized: false, nextId: 6
  };
  let state = legacyState(layout, 2, [
    { id: 1, kind: 'ssh', host: 'fixture-a' }, { id: 2, kind: 'local', host: 'zsh' }, { id: 3, kind: 'ssh', host: 'fixture-b' }
  ]);
  const tree = getWorkspace(state, 1).panes;
  assert.deepEqual(listPanes(tree.root).map(item => item.tabId), [1, 2, 3], 'the tree is read as it was');
  const max = togglePaneMaximized(tree);
  assert.equal(max.root, tree.root);
  assert.deepEqual(paneGeometry(max, 1000, 700).panes.map(({ pane }) => pane.tabId), [2]);
  assert.deepEqual(togglePaneMaximized(max), tree);
  // A restored session is idle; once it runs, closing it asks first.
  const live = updateWorkspaceTabs(state, 1, tabs => setTabState(tabs, 2, 'connected'));
  assert.equal(closeWorkspacePane(live, 1, tree.active), live, 'a live session asks first');
  state = closeWorkspacePane(live, 1, tree.active, true);
  assert.deepEqual(listPanes(getWorkspace(state, 1).panes.root).map(item => item.tabId), [1, 3], 'the legacy close path still works');
});

test('legacy: proportions and selection survive saving, and nothing is rebuilt or started', () => {
  const layout = { root: { kind: 'split', id: 3, axis: 'x', ratio: 0.7, first: pane(1, 1), second: pane(2, 2) },
    active: 2, maximized: true, nextId: 4 };
  const state = legacyState(layout, 2, [
    { id: 1, kind: 'ssh', host: 'fixture-a' }, { id: 2, kind: 'local', host: 'zsh' }
  ]);
  const tree = getWorkspace(state, 1).panes;
  assert.deepEqual(tree, layout);
  assert.deepEqual(readWorkspaces(writeWorkspaces(state)).items[0].panes, layout);
  assert.equal(selectedPane(tree).tabId, 2);
  assert.deepEqual(mountedTabs(state), []);
  // The old tree keeps its own close path until the first addition converts it to the
  // fixed shape without losing a session.
  assert.equal(closeWindow(tree, tree.active), null);
  assert.equal(canAddWindow(tree), true);
  const added = openWorkspaceTab(state, 1, 'fixture-c', 'ssh');
  assert.notEqual(added, state);
  assert.deepEqual(shape(getWorkspace(added, 1).panes), [[1, 2], 3]);
  assert.deepEqual(listPanes(getWorkspace(added, 1).panes.root).map(item => item.tabId), [1, 2, 3]);
  assert.equal(findWorkspaceTab(added, 1).tab, findWorkspaceTab(state, 1).tab, 'the old terminal is the same object');
});

test('legacy: a tree with the active area on top is converted on the first addition', () => {
  let layout = splitSelectedPane(singlePane(1), 'y');
  // Same shape as "one in the row, one active below", but the TOP area is active.
  const topActive = { ...layout, active: layout.root.first.id };
  const state = legacyState(topActive, 1, [{ id: 1, kind: 'ssh', host: 'fixture-a' }]);
  const tree = getWorkspace(state, 1).panes;
  assert.deepEqual(shape(tree), [[], 1]);
  assert.equal(canAddWindow(tree), true);
  const added = openWorkspaceTab(state, 1, 'fixture-b', 'ssh');
  assert.deepEqual(shape(getWorkspace(added, 1).panes), [[1], 2]);
  assert.deepEqual(listPanes(getWorkspace(added, 1).panes.root).map(item => item.tabId), [1, 2]);
});

test('moving a session between workspaces keeps it mounted and makes it active there', () => {
  let state = four();
  state = createWorkspace(state, 'Other');
  state = openWorkspaceTab(state, 2, 'other-a', 'ssh');
  state = openWorkspaceTab(state, 2, 'other-b', 'ssh');
  state = updateWorkspaceTabs(state, 1, tabs => setTabState(tabs, 2, 'connected'));
  const mounted = mountedTabs(state);
  const session = getWorkspace(state, 1).tabs.byId[2];
  const moved = moveWorkspaceTab(state, 2, 2);
  assert.deepEqual(shape(getWorkspace(moved, 1).panes), [[1, 3], 4], 'the source keeps its other terminals');
  assert.deepEqual(shape(getWorkspace(moved, 2).panes), [[5, 6], 2], 'the moved terminal becomes the active one');
  assert.equal(getWorkspace(moved, 2).tabs.active, 2);
  assert.equal(getWorkspace(moved, 2).tabs.byId[2], session, 'the very same tab object: nothing is reconnected');
  assert.equal(getWorkspace(moved, 2).tabs.byId[2].state, 'connected');
  assert.equal(moved.items.filter(workspace => workspace.tabs.byId[2] !== undefined).length, 1, 'a session belongs to one workspace');
  assert.deepEqual(mountedTabs(moved), mounted);
  assert.equal(moved.nextTabId, state.nextTabId, 'a move consumes no tab ID');
  // A fourth terminal still fits; it goes to the active window, the previous one moves up.
  const fourth = moveWorkspaceTab(moved, 3, 2);
  assert.deepEqual(shape(getWorkspace(fourth, 2).panes), [[5, 6, 2], 3]);
  assert.equal(canAddWindow(getWorkspace(fourth, 2).panes), false);
  // The destination is full: the fifth is refused and the source stays exactly as it is.
  const refused = moveWorkspaceTab(fourth, 1, 2);
  assert.equal(refused, fourth, 'nothing changes');
  assert.deepEqual(shape(getWorkspace(refused, 1).panes), [[1], 4], 'the refused session stays where it was');
});

test('a move into a workspace that already holds four terminals is refused', () => {
  let state = defaultWorkspaces();
  state = openWorkspaceTab(state, 1, 'one', 'ssh');
  state = createWorkspace(state, 'Full');
  for (const host of ['a', 'b', 'c', 'd']) state = openWorkspaceTab(state, 2, host, 'ssh');
  const refused = moveWorkspaceTab(state, 1, 2);
  assert.equal(refused, state, 'nothing changes');
  assert.deepEqual(shape(getWorkspace(state, 1).panes), [[], 1]);
});

test('stage A workspaces migrate to one area with their earlier selected tab', () => {
  const restored = readWorkspaces(JSON.stringify({ version: 1, activeId: 1, items: [{
    id: 1, activeTabId: 7, tabs: [{ id: 7, kind: 'ssh', host: 'fixture-a' }]
  }] }));
  assert.deepEqual(restored.items[0].panes, singlePane(7));
  assert.deepEqual(mountedTabs(restored), []);
});
