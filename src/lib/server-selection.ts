// Состояние правой панели: какой сервер выбран и что для него открыто.
// Терминальные вкладки сюда не входят: они живут отдельно (terminal-tabs.ts), и
// навигация между серверами, Dashboard, SFTP и настройками их не касается.
// Чистые функции, без DOM — регрессионные тесты Issue #3 гоняются в node.
export type View = 'dashboard' | 'terminal' | 'history' | 'sftp';

export type Panel = {
  selected: string;
  settings: boolean;
  // Показан ли вид терминала (полоска вкладок + активная вкладка). Сами вкладки — отдельно.
  terminal: boolean;
  history: boolean;
  sftp: string;
};

export const emptyPanel = (): Panel => ({ selected: '', settings: false, terminal: false, history: false, sftp: '' });

// Клик по серверу в левой панели или на его карточке: выбранный сервер и правая
// панель меняются всегда. Настройки, история и SFTP другого сервера закрываются —
// иначе клик выглядит как «ничего не изменилось». Вид терминала сохраняется:
// за ним стоят живые SSH-сессии, которые навигация не разрывает.
export function selectServer(panel: Panel, host: string, known: readonly string[], view: View = 'dashboard'): Panel {
  if (!known.includes(host)) return panel;
  if (view === 'terminal') return { selected: host, settings: false, terminal: true, history: false, sftp: '' };
  // A plain click only changes the selection; SFTP and history are explicit views.
  if (panel.terminal && view === 'dashboard') return { ...panel, selected: host, settings: false, history: false };
  return { selected: host, settings: false, terminal: false, history: view === 'history', sftp: view === 'sftp' ? host : '' };
}

// Тот же сервер, другой режим — терминал, история или SFTP открываются для выбранного.
export function openView(panel: Panel, view: View): Panel {
  if (!panel.selected) return panel;
  return selectServer(panel, panel.selected, [panel.selected], view);
}

// Явный возврат к Dashboard. Открытые SSH-вкладки остаются жить в фоне.
export function closeView(panel: Panel): Panel {
  return { ...panel, settings: false, terminal: false, history: false, sftp: '' };
}

export function openSettings(panel: Panel): Panel {
  return { ...panel, settings: true, terminal: false, history: false, sftp: '' };
}

// Клик повторно по уже выбранному серверу не должен ничего ломать.
export function isSameSelection(a: Panel, b: Panel): boolean {
  return a.selected === b.selected && a.settings === b.settings && a.terminal === b.terminal
    && a.history === b.history && a.sftp === b.sftp;
}
