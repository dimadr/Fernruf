// Раскладка рабочей области, когда открыт терминал. Чистые функции: пропорции
// мониторинг/терминал, максимизация и видимость мониторинга хранятся в localStorage.
// Разделение терминалов в 0.8 будет использовать ту же область: слот мониторинга
// станет первым «соседом», а не отдельным видом.

export type TerminalSize = 'split' | 'full';

export type TerminalLayout = {
  // Доля высоты рабочей области под мониторинг (0..1).
  ratio: number;
  size: TerminalSize;
  // Панель мониторинга над терминалом: null — показывать, когда мониторинг активен;
  // true/false — пользователь включил или скрыл её вручную.
  monitor: boolean | null;
};

export const RATIO_MIN = 0.15;
export const RATIO_MAX = 0.85;
export const DEFAULT_RATIO = 0.5;
export const layoutKey = 'fernruf.terminalLayout';

export const defaultLayout = (): TerminalLayout => ({ ratio: DEFAULT_RATIO, size: 'split', monitor: null });

export function clampRatio(value: number): number {
  if (!Number.isFinite(value)) return DEFAULT_RATIO;
  return Math.min(RATIO_MAX, Math.max(RATIO_MIN, value));
}

export function readLayout(raw: string | null | undefined): TerminalLayout {
  const base = defaultLayout();
  if (!raw) return base;
  try {
    const saved = JSON.parse(raw);
    if (!saved || typeof saved !== 'object') return base;
    return {
      ratio: typeof saved.ratio === 'number' ? clampRatio(saved.ratio) : base.ratio,
      size: saved.size === 'full' ? 'full' : 'split',
      monitor: saved.monitor === true ? true : saved.monitor === false ? false : null
    };
  } catch {
    return base;
  }
}

export const writeLayout = (layout: TerminalLayout): string => JSON.stringify({ ...layout, ratio: clampRatio(layout.ratio) });

// Новая доля по перетаскиванию разделителя: `moved` — смещение по вертикали в пикселях.
export function ratioFromDrag(startRatio: number, moved: number, height: number): number {
  if (!(height > 0)) return clampRatio(startRatio);
  return clampRatio(startRatio + moved / height);
}

// Панель показана, когда терминал не развёрнут и мониторинг активен (или панель
// включили вручную); скрытый мониторинг отдаёт терминалу всю рабочую область.
export function monitorShown(layout: TerminalLayout, monitoringActive: boolean): boolean {
  if (layout.size !== 'split') return false;
  return layout.monitor === null ? monitoringActive : layout.monitor;
}

// Доля высоты терминала; null — терминал занимает всю рабочую область.
export function terminalShare(layout: TerminalLayout, monitoringActive: boolean): number | null {
  return monitorShown(layout, monitoringActive) ? 1 - layout.ratio : null;
}
