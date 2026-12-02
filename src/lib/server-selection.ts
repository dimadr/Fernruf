// Состояние правой панели: какой сервер выбран и что для него открыто.
// Чистые функции, без DOM — регрессионные тесты Issue #3 гоняются в node.
export type View = 'dashboard' | 'terminal' | 'history' | 'sftp';

export type Panel = {
  selected: string;
  settings: boolean;
  terminal: boolean;
  history: boolean;
  sftp: string;
  // SSH-сессия, открытая в терминале. Живёт, пока терминал не закрыт явно;
  // навигация по серверам её не разрывает (Issue #3).
  session: string;
};

export const emptyPanel = (): Panel => ({ selected: '', settings: false, terminal: false, history: false, sftp: '', session: '' });

// Клик по серверу в левой панели или на его карточке: выбранный сервер и правая
// панель меняются всегда. Настройки, история и SFTP другого сервера закрываются —
// иначе клик выглядит как «ничего не изменилось».
// Исключение — терминал: за ним стоит живая SSH-сессия. Навигация по серверам
// её не разрывает: панель остаётся в режиме терминала, а `session` по-прежнему
// указывает на сервер с сессией. `selected` при этом меняется — правая панель
// показывает, какой сервер выбран и какой открыт в терминале.
export function selectServer(panel: Panel, host: string, known: readonly string[], view: View = 'dashboard'): Panel {
  if (!known.includes(host)) return panel;
  if (view === 'terminal') {
    // Явное открытие терминала другого сервера — единственный путь сменить сессию.
    return { selected: host, settings: false, terminal: true, history: false, sftp: '', session: host };
  }
  if (panel.terminal && view === 'dashboard') {
    return { ...panel, selected: host, settings: false, history: false };
  }
  return { selected: host, settings: false, terminal: false, history: view === 'history', sftp: view === 'sftp' ? host : '', session: '' };
}

// Тот же сервер, другой режим — терминал, история или SFTP открываются для выбранного.
export function openView(panel: Panel, view: View): Panel {
  if (!panel.selected) return panel;
  return selectServer(panel, panel.selected, [panel.selected], view);
}

export function closeView(panel: Panel): Panel {
  return { ...panel, settings: false, terminal: false, history: false, sftp: '', session: '' };
}

export function openSettings(panel: Panel): Panel {
  return { ...panel, settings: true, terminal: false, history: false, sftp: '', session: '' };
}

// Сервер, чья SSH-сессия открыта в терминале (пусто, если терминал закрыт).
export const terminalHost = (panel: Panel): string => (panel.terminal ? panel.session : '');

// Клик повторно по уже выбранному серверу не должен ничего ломать.
export function isSameSelection(a: Panel, b: Panel): boolean {
  return a.selected === b.selected && a.settings === b.settings && a.terminal === b.terminal
    && a.history === b.history && a.sftp === b.sftp && a.session === b.session;
}
