import { appendTab, closeTab, emptyTabs, needsConfirmation, openTab, TAB_MAX,
  type Tab, type TabKind, type Tabs } from './terminal-tabs.ts';
import { activateWindow, addTabWindow, canAddWindow, clearClosedTabs, closePane, closeWindow, getPane, listPanes,
  MAX_WINDOWS, readPaneLayout, rowWindows, selectedPane, showTabInPanes, singlePane,
  type PaneLayout, type PaneNode } from './terminal-panes.ts';

// Workspace order and selection are separate from the globally unique tab IDs.
// The pane tree references tab IDs without owning the terminal sessions.
export type Workspace = { id: number; name: string | null; tabs: Tabs; panes: PaneLayout };
export type Workspaces = {
  items: Workspace[];
  activeId: number;
  nextWorkspaceId: number;
  nextTabId: number;
};

export const workspacesKey = 'fernruf.workspaces';
export const workspaceNameMax = 64;

const emptyWorkspace = (id: number, name: string | null = null): Workspace => ({
  id, name, tabs: emptyTabs(), panes: singlePane()
});
export const defaultWorkspaces = (): Workspaces => ({
  items: [emptyWorkspace(1)], activeId: 1, nextWorkspaceId: 2, nextTabId: 1
});

export const getWorkspace = (state: Workspaces, id: number): Workspace | undefined =>
  state.items.find(workspace => workspace.id === id);

export function findWorkspaceTab(state: Workspaces, id: number): { workspace: Workspace; tab: Tab } | undefined {
  const workspace = state.items.find(item => item.tabs.byId[id] !== undefined);
  if (workspace) return { workspace, tab: workspace.tabs.byId[id] };
}

// Drop unavailable saved SSH tabs while preserving running sessions and local shells.
// The system SSH config stays the source of truth: a tab is hidden only when it is idle
// or already exited and its alias disappeared from an otherwise successful import.
export function configuredWorkspaceTabs(state: Workspaces, aliases: readonly string[]): Workspaces {
  const available = new Set(aliases);
  let visible = state;
  for (const workspace of state.items) {
    for (const id of workspace.tabs.order) {
      const tab = workspace.tabs.byId[id];
      if (tab.kind === 'ssh' && (tab.state === 'idle' || tab.state === 'exited') && !available.has(tab.host)) {
        visible = updateWorkspaceTabs(visible, workspace.id, tabs => closeTab(tabs, id));
      }
    }
  }
  return visible;
}

export function mountedWorkspaceTabs(state: Workspaces): Tab[] {
  return state.items.flatMap(({ tabs }) => tabs.order.map(id => tabs.byId[id]))
    .filter(tab => tab.state !== 'idle')
    .sort((a, b) => a.id - b.id);
}

// A stopped PTY becomes a saved tab. Keep pane IDs, ratios, selection and ownership.
export function stopWorkspaceTerminals(state: Workspaces): Workspaces {
  return {
    ...state,
    items: state.items.map(workspace => {
      const { tabs } = workspace;
      if (tabs.order.every(id => tabs.byId[id].state === 'idle')) return workspace;
      const byId = { ...tabs.byId };
      for (const id of tabs.order) {
        const tab = byId[id];
        if (tab.state !== 'idle') {
          byId[id] = { ...tab, state: 'idle', exitCode: null, forwardingWarning: null };
        }
      }
      return { ...workspace, tabs: { ...tabs, byId } };
    })
  };
}

export const workspaceTabCount = (state: Workspaces): number =>
  state.items.reduce((count, item) => count + item.tabs.order.length, 0);

function replaceWorkspace(state: Workspaces, workspace: Workspace, tabs: Tabs, panes: PaneLayout): Workspaces {
  const active = selectedPane(panes).tabId;
  const next = { ...workspace, tabs: tabs.active === active ? tabs : { ...tabs, active }, panes };
  return { ...state, items: state.items.map(item => item === workspace ? next : item) };
}

export function updateWorkspacePanes(state: Workspaces, id: number, update: (panes: PaneLayout) => PaneLayout): Workspaces {
  const workspace = getWorkspace(state, id);
  if (!workspace) return state;
  const panes = update(workspace.panes);
  return panes === workspace.panes ? state : replaceWorkspace(state, workspace, workspace.tabs, panes);
}

export function updateWorkspaceTabs(state: Workspaces, id: number, update: (tabs: Tabs) => Tabs): Workspaces {
  const workspace = getWorkspace(state, id);
  if (!workspace) return state;
  const tabs = update(workspace.tabs);
  if (tabs === workspace.tabs) return state;
  // A closed tab leaves an empty window only for a moment: the layout is packed right after.
  let panes = clearClosedTabs(workspace.panes, tabs.order);
  // Selecting another tab brings it to the active window by swapping, never by replacing.
  // A tab that is not shown yet (one just moved here) waits for its own window.
  if (tabs.active !== workspace.tabs.active && tabs.active !== null) panes = showTerminal(panes, tabs.active);
  panes = packEmptyWindow(panes);
  return replaceWorkspace(state, workspace, tabs, panes);
}

// Bring an already shown tab to the active window: on the fixed shape its window and the
// active one swap their tabs, so no mounted session is replaced. Tabs that are not shown
// (in a legacy tree) and already active windows are left alone.
function showTerminal(layout: PaneLayout, tabId: number): PaneLayout {
  const row = rowWindows(layout);
  const chosen = row.find(item => item.tabId === tabId);
  return chosen ? activateWindow(layout, chosen.id) : layout;
}

// A window whose tab was closed must not stay as an empty placeholder: the row shrinks.
// The only window of an empty workspace stays, and legacy trees are left as they were.
function packEmptyWindow(layout: PaneLayout): PaneLayout {
  const panes = listPanes(layout.root);
  if (panes.length <= 1) return layout;
  let next = layout;
  // Close from right to left so that windows closed earlier do not shift the rest.
  for (const { id, tabId } of [...panes].reverse()) {
    if (tabId === null) next = closeWindow(next, id) ?? next;
  }
  return next;
}

export function activateWorkspace(state: Workspaces, id: number): Workspaces {
  return id === state.activeId || !getWorkspace(state, id) ? state : { ...state, activeId: id };
}

const normalizeName = (name: string): string => name.trim().slice(0, workspaceNameMax);

export function createWorkspace(state: Workspaces, name: string): Workspaces {
  const clean = normalizeName(name);
  if (!clean) return state;
  const id = state.nextWorkspaceId;
  return { ...state, items: [...state.items, emptyWorkspace(id, clean)], activeId: id, nextWorkspaceId: id + 1 };
}

export function renameWorkspace(state: Workspaces, id: number, name: string): Workspaces {
  const clean = normalizeName(name);
  const workspace = getWorkspace(state, id);
  if (!clean || !workspace || workspace.name === clean) return state;
  return { ...state, items: state.items.map(item => item === workspace ? { ...item, name: clean } : item) };
}

export const workspaceHasSessions = ({ tabs }: Workspace): boolean =>
  tabs.order.some(id => needsConfirmation(tabs.byId[id]));

export function deleteWorkspace(state: Workspaces, id: number, confirmed = false): Workspaces {
  const index = state.items.findIndex(item => item.id === id);
  if (index < 0 || (!confirmed && workspaceHasSessions(state.items[index]))) return state;
  const items = state.items.filter(item => item.id !== id);
  if (!items.length) {
    const activeId = state.nextWorkspaceId;
    return { ...state, items: [emptyWorkspace(activeId)], activeId, nextWorkspaceId: activeId + 1 };
  }
  const activeId = id === state.activeId ? items[Math.min(index, items.length - 1)].id : state.activeId;
  return { ...state, items, activeId };
}

export function openWorkspaceTab(state: Workspaces, workspaceId: number, host: string, kind: TabKind): Workspaces {
  // Match the existing Rust session limit across all workspaces.
  if (workspaceTabCount(state) >= TAB_MAX) return state;
  const workspace = getWorkspace(state, workspaceId);
  // At most four terminals per workspace, and a legacy tree is never rebuilt by an addition.
  if (!workspace || !canAddWindow(workspace.panes)) return state;
  const id = state.nextTabId;
  const tabs = openTab(workspace.tabs, host, { id, kind });
  if (!tabs) return state;
  // The new terminal gets a window of its own and becomes the active one.
  const next = replaceWorkspace(state, workspace, tabs, addTabWindow(workspace.panes, id));
  return { ...next, nextTabId: id + 1 };
}

export function startRestoredTab(state: Workspaces, id: number, host: string): Workspaces {
  const found = findWorkspaceTab(state, id);
  if (!found || found.tab.state !== 'idle') return state;
  const tab: Tab = { ...found.tab, host, title: found.tab.customTitle ?? host, state: 'connecting' };
  return updateWorkspaceTabs(state, found.workspace.id, tabs => ({
    ...tabs, byId: { ...tabs.byId, [id]: tab }
  }));
}

export function moveWorkspaceTab(state: Workspaces, id: number, destination: number): Workspaces {
  const found = findWorkspaceTab(state, id);
  const target = getWorkspace(state, destination);
  // A session belongs to one workspace; a full or legacy destination refuses it untouched.
  if (!found || found.workspace.id === destination || !target || !canAddWindow(target.panes)) return state;
  const withoutTab = updateWorkspaceTabs(state, found.workspace.id, tabs => closeTab(tabs, id));
  const moved = updateWorkspaceTabs(withoutTab, destination, tabs => appendTab(tabs, found.tab));
  return updateWorkspacePanes(moved, destination, layout => addTabWindow(layout, id));
}

export function closeWorkspacePane(state: Workspaces, workspaceId: number, paneId: number, confirmed = false): Workspaces {
  const workspace = getWorkspace(state, workspaceId);
  const pane = workspace && getPane(workspace.panes, paneId);
  if (!workspace || !pane) return state;
  const tabId = pane.tabId;
  if (tabId !== null && !confirmed && needsConfirmation(workspace.tabs.byId[tabId])) return state;
  const tabs = tabId === null ? workspace.tabs : closeTab(workspace.tabs, tabId);
  // On the fixed shape the window goes away and the row takes its space back.
  const packed = closeWindow(workspace.panes, paneId);
  if (packed !== null) return replaceWorkspace(state, workspace, tabs, packed);
  // Legacy tree: unchanged behaviour.
  let panes = closePane(workspace.panes, paneId);
  if (panes.root.kind === 'pane' && panes.root.tabId === null && tabs.order.length) {
    panes = showTabInPanes(panes, tabs.active ?? tabs.order[0]);
  }
  return replaceWorkspace(state, workspace, tabs, panes);
}

export type WorkspaceSnapshot = {
  version: 2;
  activeId: number;
  items: {
    id: number;
    name: string | null;
    activeTabId: number | null;
    panes: Pick<PaneLayout, 'root' | 'active' | 'maximized'>;
    tabs: Pick<Tab, 'id' | 'kind' | 'host' | 'customTitle'>[];
  }[];
};

function snapshotNode(node: PaneNode): PaneNode {
  const { kind, id } = node;
  if (kind === 'pane') return { kind, id, tabId: node.tabId };
  return {
    kind, id, axis: node.axis, ratio: node.ratio,
    first: snapshotNode(node.first), second: snapshotNode(node.second)
  };
}

// With the Unicode flag, the surrogate range matches only lone code units.
const wellFormed = (text: string) => text.replace(/[\uD800-\uDFFF]/gu, '\uFFFD');

export function workspaceSnapshot(state: Workspaces): WorkspaceSnapshot {
  return {
    version: 2,
    activeId: state.activeId,
    items: state.items.map(({ id, name, tabs, panes }) => ({
      id, name: name === null ? null : wellFormed(name), activeTabId: tabs.active,
      panes: { root: snapshotNode(panes.root), active: panes.active, maximized: panes.maximized },
      tabs: tabs.order.map(tabId => {
        const { id, kind, host, customTitle } = tabs.byId[tabId];
        return { id, kind, host: wellFormed(host), customTitle: customTitle === null ? null : wellFormed(customTitle) };
      })
    }))
  };
}

export const writeWorkspaces = (state: Workspaces): string => JSON.stringify(workspaceSnapshot(state));

const validId = (id: unknown): id is number =>
  typeof id === 'number' && Number.isSafeInteger(id) && id > 0 && id < Number.MAX_SAFE_INTEGER;

export function readWorkspaces(raw: string | null): Workspaces {
  if (!raw) return defaultWorkspaces();
  try {
    const saved = JSON.parse(raw);
    if ((saved?.version !== 1 && saved?.version !== 2) || !Array.isArray(saved.items)) return defaultWorkspaces();
    const items: Workspace[] = [];
    const workspaceIds = new Set<number>();
    const tabIds = new Set<number>();
    for (const item of saved.items) {
      if (!validId(item?.id) || workspaceIds.has(item.id)) continue;
      const workspace = emptyWorkspace(item.id, typeof item.name === 'string' ? normalizeName(item.name) || null : null);
      workspaceIds.add(workspace.id);
      items.push(workspace);
      if (!Array.isArray(item.tabs)) continue;
      for (const tab of item.tabs) {
        if (tabIds.size >= TAB_MAX) break;
        if (!validId(tab?.id) || tabIds.has(tab.id) || (tab.kind !== 'ssh' && tab.kind !== 'local')
          || typeof tab.host !== 'string' || !tab.host.trim()) continue;
        const { id, kind, host } = tab;
        const customTitle = typeof tab.customTitle === 'string' ? normalizeName(tab.customTitle) || null : null;
        tabIds.add(id);
        workspace.tabs = appendTab(workspace.tabs, {
          id, kind, host, customTitle, title: customTitle ?? host, state: 'idle', exitCode: null, forwardingWarning: null
        });
      }
      workspace.tabs.active = workspace.tabs.order.includes(item.activeTabId)
        ? item.activeTabId : workspace.tabs.order[0] ?? null;
      workspace.panes = readPaneLayout(saved.version === 2 ? item.panes : null, workspace.tabs.order, workspace.tabs.active);
      workspace.tabs.active = selectedPane(workspace.panes).tabId;
    }
    if (!items.length) return defaultWorkspaces();
    return {
      items, activeId: workspaceIds.has(saved.activeId) ? saved.activeId : items[0].id,
      nextWorkspaceId: items.reduce((next, item) => Math.max(next, item.id + 1), 1),
      nextTabId: 1 + Math.max(0, ...tabIds)
    };
  } catch {
    return defaultWorkspaces();
  }
}
