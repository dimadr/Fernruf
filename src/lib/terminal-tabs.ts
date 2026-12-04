// Модель вкладок SSH. Чистые функции: каждая вкладка — независимая сессия,
// переключение вкладок ничего не разрывает. Буфер каждой вкладки живёт в памяти
// терминального компонента, пока вкладка открыта.

export type TabState = 'idle' | 'connecting' | 'connected' | 'exited';
// `ssh` подключается к серверу по алиасу, `local` открывает системную оболочку.
export type TabKind = 'ssh' | 'local';

export type Tab = {
  id: number;
  // Для SSH — алиас сервера, для локального терминала — имя оболочки.
  host: string;
  kind: TabKind;
  // Пользовательское имя; по умолчанию — алиас сервера.
  title: string;
  customTitle: string | null;
  state: TabState;
  exitCode: number | null;
  // Ошибки локальных портов из SSH config (пробросы), если они есть.
  forwardingWarning: string | null;
};

export type Tabs = { order: number[]; byId: Record<number, Tab>; active: number | null; nextId: number };

export const TAB_MAX = 12;

export function emptyTabs(): Tabs {
  return { order: [], byId: {}, active: null, nextId: 1 };
}

export function openTab(tabs: Tabs, host: string, options: { id?: number; kind?: TabKind; forwardingWarning?: string | null } = {}): Tabs | null {
  if (tabs.order.length >= TAB_MAX) return null;
  const id = options.id ?? tabs.nextId;
  if (tabs.byId[id] !== undefined) return null;
  const tab: Tab = {
    id, host, kind: options.kind ?? 'ssh', title: host, customTitle: null, state: 'connecting', exitCode: null,
    forwardingWarning: options.forwardingWarning ?? null
  };
  return appendTab(tabs, tab);
}

// Moving a tab keeps its identity and runtime state. The caller owns global IDs.
export function appendTab(tabs: Tabs, tab: Tab): Tabs {
  const { id } = tab;
  return {
    order: [...tabs.order, id],
    byId: { ...tabs.byId, [id]: tab },
    active: id,
    nextId: Math.max(tabs.nextId, id + 1)
  };
}

export function activateTab(tabs: Tabs, id: number): Tabs {
  if (tabs.byId[id] === undefined || tabs.active === id) return tabs;
  return { ...tabs, active: id };
}

export function renameTab(tabs: Tabs, id: number, title: string): Tabs {
  const tab = tabs.byId[id];
  if (!tab) return tabs;
  const trimmed = title.trim().slice(0, 64);
  const customTitle = trimmed && trimmed !== tab.host ? trimmed : null;
  return { ...tabs, byId: { ...tabs.byId, [id]: { ...tab, customTitle, title: customTitle ?? tab.host } } };
}

export function setTabState(tabs: Tabs, id: number, state: TabState, exitCode: number | null = null): Tabs {
  const tab = tabs.byId[id];
  if (!tab) return tabs;
  return { ...tabs, byId: { ...tabs.byId, [id]: { ...tab, state, exitCode } } };
}

// Закрытие: активной становится соседняя вкладка (правая, иначе левая).
export function closeTab(tabs: Tabs, id: number): Tabs {
  const tab = tabs.byId[id];
  if (!tab) return tabs;
  const index = tabs.order.indexOf(id);
  const order = tabs.order.filter(x => x !== id);
  const byId = { ...tabs.byId };
  delete byId[id];
  let active = tabs.active;
  if (active === id) active = order[Math.min(index, order.length - 1)] ?? null;
  return { order, byId, active, nextId: tabs.nextId };
}

// Закрытие завершённых вкладок — их можно убирать без подтверждения.
export function closeExited(tabs: Tabs): Tabs {
  let result = tabs;
  for (const id of tabs.order) if (tabs.byId[id].state === 'exited') result = closeTab(result, id);
  return result;
}

export const activeTab = (tabs: Tabs): Tab | null => (tabs.active === null ? null : tabs.byId[tabs.active] ?? null);

export const needsConfirmation = (tab: Tab): boolean => tab.state === 'connecting' || tab.state === 'connected';

// Заголовок вкладки: пользовательское имя или алиас; для локальной оболочки
// имя задаёт интерфейс, поэтому возвращается null.
export const customTitle = (tab: Tab): string | null =>
  tab.customTitle ?? (tab.kind === 'local' ? null : tab.host);
