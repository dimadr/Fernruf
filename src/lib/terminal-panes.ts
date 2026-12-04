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

// Opening in a background pane replaces its displayed tab while that tab stays in the workspace.
export const placeNewTab = (layout: PaneLayout, paneId: number, tabId: number): PaneLayout =>
  withTab(layout, paneId, tabId);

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
