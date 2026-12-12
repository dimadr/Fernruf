import { clampRatio } from './terminal-layout.ts';
import { TAB_MAX } from './terminal-tabs.ts';

export type SplitAxis = 'x' | 'y';
export type Pane = { kind: 'pane'; id: number; tabId: number | null };
export type Split = { kind: 'split'; id: number; axis: SplitAxis; ratio: number; first: PaneNode; second: PaneNode };
export type PaneNode = Pane | Split;
export type PaneLayout = { root: PaneNode; active: number; maximized: boolean; nextId: number };

export const MAX_PANES = TAB_MAX;
const pane = (id: number, tabId: number | null = null): Pane => ({ kind: 'pane', id, tabId });
export const singlePane = (tabId: number | null = null): PaneLayout => ({
  root: pane(1, tabId), active: 1, maximized: false, nextId: 2
});

export function listPanes(node: PaneNode): Pane[] {
  return node.kind === 'pane' ? [node] : [...listPanes(node.first), ...listPanes(node.second)];
}

export const getPane = (layout: PaneLayout, id: number): Pane | undefined =>
  listPanes(layout.root).find(item => item.id === id);

export const selectedPane = (layout: PaneLayout): Pane =>
  getPane(layout, layout.active) ?? listPanes(layout.root)[0];

function updateNode(node: PaneNode, id: number, update: (node: PaneNode) => PaneNode): PaneNode {
  if (node.id === id) return update(node);
  if (node.kind === 'pane') return node;
  const first = updateNode(node.first, id, update);
  const second = updateNode(node.second, id, update);
  return first === node.first && second === node.second ? node : { ...node, first, second };
}

function withTab(layout: PaneLayout, id: number, tabId: number | null): PaneLayout {
  const root = updateNode(layout.root, id, node =>
    node.kind === 'pane' && node.tabId !== tabId ? { ...node, tabId } : node);
  return root === layout.root ? layout : { ...layout, root };
}

export function selectPane(layout: PaneLayout, id: number): PaneLayout {
  return id === layout.active || !getPane(layout, id) ? layout : { ...layout, active: id };
}

export function showTabInPanes(layout: PaneLayout, tabId: number): PaneLayout {
  const existing = listPanes(layout.root).find(item => item.tabId === tabId);
  return existing ? selectPane(layout, existing.id) : withTab(layout, layout.active, tabId);
}

// ---- Four terminal windows -----------------------------------------------------
// A workspace shows up to four terminals: inactive ones in one row on top, the active
// one below taking the full width. The layout stays the same split tree that is saved
// and synced; only its shape is now fixed.
//   split y 0.5
//   ├─ split x … ─ windows of the top row (0..3)
//   └─ pane — the active terminal
// Older workspaces may hold any other tree (arbitrary splits, the active area on top).
// They are never rebuilt automatically: every operation below leaves such a tree alone,
// and the limit applies to additions only.

export const MAX_WINDOWS = 4;

// The bottom window, when it is the active one. Null for a legacy tree.
function fixedBottom(layout: PaneLayout): Pane | null {
  const { root } = layout;
  if (root.kind === 'pane') return layout.active === root.id ? root : null;
  return root.axis === 'y' && root.second.kind === 'pane' && layout.active === root.second.id
    ? root.second : null;
}

// The active terminal's window: the bottom one of the fixed shape, or the only window.
export function activeWindow(layout: PaneLayout): Pane {
  return fixedBottom(layout) ?? selectedPane(layout);
}

// Top-row windows from left to right. Empty for a single window or for a legacy tree.
export function rowWindows(layout: PaneLayout): Pane[] {
  const { root } = layout;
  if (root.kind !== 'split' || fixedBottom(layout) === null) return [];
  const walk = (node: PaneNode): Pane[] => node.kind === 'pane' ? [node] : [...walk(node.first), ...walk(node.second)];
  return walk(root.first);
}

const split = (id: number, axis: SplitAxis, ratio: number, first: PaneNode, second: PaneNode): Split =>
  ({ kind: 'split', id, axis, ratio, first, second });

function buildFixed(row: Pane[], active: Pane, nextId: number, maximized: boolean): PaneLayout {
  const top = (items: Pane[]): PaneNode => {
    if (items.length === 1) return items[0];
    // Equal shares stay inside the 0.15..0.85 range the backend accepts.
    const [head, ...tail] = items;
    return split(nextId++, 'x', 1 / items.length, head, top(tail));
  };
  if (!row.length) return { root: active, active: active.id, maximized: false, nextId };
  return { root: split(nextId++, 'y', 0.5, top(row), active), active: active.id, maximized, nextId };
}

function maxNodeId(node: PaneNode): number {
  return node.kind === 'pane' ? node.id : Math.max(node.id, maxNodeId(node.first), maxNodeId(node.second));
}

// Older workspaces may still hold an arbitrary tree made by the former Split buttons.
// The first new terminal turns it into the fixed shape without losing a session: the
// currently selected terminal stays at the bottom, all others move to the row above.
// Returns null when the tree holds more terminals than the fixed shape can show, so
// such a workspace is left untouched instead of dropping a session.
function fixedShape(layout: PaneLayout): PaneLayout | null {
  if (fixedBottom(layout) !== null) return layout;
  const panes = listPanes(layout.root);
  const filled = panes.filter(item => item.tabId !== null);
  if (filled.length > MAX_WINDOWS) return null;
  const nextId = Math.max(layout.nextId, maxNodeId(layout.root) + 1);
  if (!filled.length) return { ...singlePane(), nextId };
  const bottom = filled.find(item => item.id === layout.active) ?? filled[0];
  const row = filled.filter(item => item !== bottom);
  return buildFixed(row, bottom, nextId, layout.maximized);
}

// Put a tab into a window of its own. An empty active window is used first; otherwise the
// tab gets a new window and becomes active, while the previously active terminal moves up
// to the row. Nothing that is already shown is replaced.
// A legacy tree is converted on the first addition; when it holds more terminals than
// MAX_WINDOWS, the layout is returned unchanged.
export function addTabWindow(layout: PaneLayout, tabId: number): PaneLayout {
  const base = fixedShape(layout);
  if (base === null) return layout;
  const bottom = fixedBottom(base);
  if (bottom === null) return layout;
  const panes = listPanes(base.root);
  if (bottom.tabId === null) return withTab(base, bottom.id, tabId);
  if (panes.length >= MAX_WINDOWS) return layout;
  if (panes.some(item => item.tabId === tabId)) return layout;
  if (base.root.kind === 'pane') {
    // First neighbour: the previous terminal keeps the top window, the new one is active below.
    const previous = { ...base.root, id: base.nextId };
    return buildFixed([previous], pane(base.nextId + 1, tabId), base.nextId + 2, false);
  }
  return buildFixed([...rowWindows(base), bottom], pane(base.nextId, tabId), base.nextId + 1, base.maximized);
}

// Make the terminal in `windowId` the active one. The chosen and the active window swap
// their tabs, so tab IDs — and with them the mounted sessions — are never touched.
export function activateWindow(layout: PaneLayout, windowId: number): PaneLayout {
  const bottom = fixedBottom(layout);
  const chosen = rowWindows(layout).find(item => item.id === windowId);
  if (!bottom || !chosen || chosen.tabId === null) return layout;
  const swapped = withTab(withTab(layout, bottom.id, chosen.tabId), chosen.id, bottom.tabId);
  return { ...swapped, active: bottom.id };
}

// Close a window of the fixed shape. The row takes the freed space back, so no empty
// placeholder remains; when the active terminal is closed, the right-hand neighbour in
// the row (or the leftmost one) becomes active below.
// Returns the unchanged layout for a legacy tree: it keeps `closePane` for that.
export function closeWindow(layout: PaneLayout, windowId: number): PaneLayout | null {
  const bottom = fixedBottom(layout);
  const target = bottom && getPane(layout, windowId);
  if (!bottom || !target) return null;
  if (target.id === bottom.id) {
    // The active terminal is closed: its right-hand neighbour (else the leftmost window)
    // comes down and becomes active. The row then holds the remaining windows.
    const [next, ...rest] = rowWindows(layout);
    if (!next) return singlePane();
    // `next` comes down; the closed tab itself is gone, so the row holds only `rest`.
    const tabs = rest.map(item => item.tabId).filter((id): id is number => id !== null);
    return buildFixed(tabs.map((tabId, index) => pane(layout.nextId + 1 + index, tabId)),
      pane(layout.nextId, next.tabId), layout.nextId + 1 + tabs.length, false);
  }
  // A window of the row is closed: the row shrinks, the active terminal stays where it is.
  const row = rowWindows(layout).filter(item => item.id !== windowId)
    .map(item => item.tabId).filter((id): id is number => id !== null);
  if (!row.length) return { ...layout, root: bottom, active: bottom.id, maximized: false };
  return buildFixed(row.map((tabId, index) => pane(layout.nextId + 1 + index, tabId)),
    { ...bottom, id: layout.nextId }, layout.nextId + 1 + row.length, false);
}

// True while the workspace still accepts another terminal. An empty window can always be
// filled. A legacy tree is counted by its sessions, not by empty placeholder panes,
// because the first addition converts it to the fixed shape.
export const canAddWindow = (layout: PaneLayout): boolean => {
  const bottom = fixedBottom(layout);
  if (bottom !== null) return bottom.tabId === null || listPanes(layout.root).length < MAX_WINDOWS;
  return listPanes(layout.root).filter(item => item.tabId !== null).length < MAX_WINDOWS;
};

export function clearClosedTabs(layout: PaneLayout, ids: readonly number[]): PaneLayout {
  let next = layout;
  for (const { id, tabId } of listPanes(layout.root)) {
    if (tabId !== null && !ids.includes(tabId)) next = withTab(next, id, null);
  }
  return next;
}

export function splitSelectedPane(layout: PaneLayout, axis: SplitAxis): PaneLayout {
  if (listPanes(layout.root).length >= MAX_PANES) return layout;
  const active = layout.nextId;
  const root = updateNode(layout.root, layout.active, node => ({
    kind: 'split', id: active + 1, axis, ratio: 0.5, first: node, second: pane(active)
  }));
  return { root, active, maximized: false, nextId: active + 2 };
}

export function resizeSplit(layout: PaneLayout, id: number, ratio: number): PaneLayout {
  const value = clampRatio(ratio);
  const root = updateNode(layout.root, id, node =>
    node.kind === 'split' && node.ratio !== value ? { ...node, ratio: value } : node);
  return root === layout.root ? layout : { ...layout, root };
}

export function movePaneTab(layout: PaneLayout, tabId: number, targetId: number): PaneLayout {
  const panes = listPanes(layout.root);
  const source = panes.find(item => item.tabId === tabId);
  const target = panes.find(item => item.id === targetId);
  if (!source || !target || source === target) return layout;
  const swapped = withTab(withTab(layout, source.id, target.tabId), target.id, tabId);
  return selectPane(swapped, target.id);
}

function removePane(node: PaneNode, id: number): PaneNode | null {
  if (node.kind === 'pane') return node.id === id ? null : node;
  const first = removePane(node.first, id);
  const second = removePane(node.second, id);
  if (!first) return second;
  if (!second) return first;
  return first === node.first && second === node.second ? node : { ...node, first, second };
}

export function closePane(layout: PaneLayout, id: number): PaneLayout {
  const original = listPanes(layout.root);
  const index = original.findIndex(item => item.id === id);
  if (index < 0) return layout;
  const root = removePane(layout.root, id) ?? pane(id);
  const remaining = listPanes(root);
  const active = layout.active === id ? remaining[Math.min(index, remaining.length - 1)].id : layout.active;
  return { ...layout, root, active, maximized: layout.maximized && remaining.length > 1 };
}

export function togglePaneMaximized(layout: PaneLayout): PaneLayout {
  return layout.maximized || layout.root.kind === 'split'
    ? { ...layout, maximized: !layout.maximized } : layout;
}

export function readPaneLayout(raw: unknown, tabIds: readonly number[], activeTab: number | null): PaneLayout {
  if (!raw || typeof raw !== 'object') return singlePane(activeTab);
  const saved = raw as { root?: unknown; active?: unknown; maximized?: unknown };
  const nodeIds = new Set<number>();
  const claimedTabs = new Set<number>();
  function read(value: unknown): PaneNode | null {
    if (!value || typeof value !== 'object' || nodeIds.size >= 2 * MAX_PANES - 1) return null;
    const node = value as { id?: number; kind?: string; tabId?: number; axis?: string; ratio?: number; first?: unknown; second?: unknown };
    const { id } = node;
    if (typeof id !== 'number' || !Number.isSafeInteger(id) || id < 1 || id > 2 ** 31 || nodeIds.has(id)) return null;
    nodeIds.add(id);
    if (node.kind === 'pane') {
      const tabId = node.tabId;
      if (typeof tabId !== 'number' || !tabIds.includes(tabId) || claimedTabs.has(tabId)) return pane(id);
      claimedTabs.add(tabId);
      return pane(id, tabId);
    }
    if (node.kind !== 'split' || (node.axis !== 'x' && node.axis !== 'y')) return null;
    const first = read(node.first);
    const second = read(node.second);
    return first && second
      ? { kind: 'split', id, axis: node.axis, ratio: clampRatio(node.ratio ?? 0.5), first, second }
      : null;
  }
  const root = read(saved.root);
  if (!root) return singlePane(activeTab);
  const panes = listPanes(root);
  return {
    root, active: panes.find(item => item.id === saved.active)?.id ?? panes[0].id,
    maximized: saved.maximized === true && root.kind === 'split',
    nextId: 1 + Math.max(...nodeIds)
  };
}
