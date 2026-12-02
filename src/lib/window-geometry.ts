// Геометрия главного окна (Issue #3): стартовый размер под 2×2 карточек серверов,
// восстановление пользовательского размера и учёт экрана и масштабирования.
// Чистые функции — размер в логических пикселях (CSS px), как его принимает Tauri.

export type Size = { width: number; height: number };
export type WorkArea = Size & { x: number; y: number };
export type Placement = Size & { x: number; y: number };

// Ширина левой панели и внутренние отступы (совпадают с CSS в +page.svelte).
export const SIDEBAR = 220;
const MAIN_PADDING = 22;
const CARD_MIN = 290;      // minmax(min(290px, 100%), 1fr)
const CARD_GAP = 16;
const HEADER = 80;         // заголовок + отступ
const FOOTER = 40;
const CARD_HEIGHT = 300;   // карточка с метриками и деталями

export const MIN_WIDTH = SIDEBAR + MAIN_PADDING * 2 + CARD_MIN + 24;
export const MIN_HEIGHT = 420;
export const GEOMETRY_KEY = 'window.geometry.v1';

// Стартовый размер: минимум четыре карточки (2×2) без прокрутки.
export function defaultSize(): Size {
  return {
    width: SIDEBAR + MAIN_PADDING * 2 + CARD_MIN * 2 + CARD_GAP + 24,
    height: HEADER + CARD_HEIGHT * 2 + CARD_GAP + FOOTER + MAIN_PADDING * 2
  };
}

// Крупнее экрана окно быть не должно: учитываем рабочую область (без Dock/меню)
// и масштаб — Tauri принимает логические пиксели, поэтому делим физический размер
// на scaleFactor. Размер не меньше минимума и не больше рабочей области.
export function fitToWorkArea(size: Size, area: WorkArea, scaleFactor = 1): Size {
  const maxWidth = Math.floor(area.width / scaleFactor);
  const maxHeight = Math.floor(area.height / scaleFactor);
  return {
    width: clamp(Math.round(size.width), MIN_WIDTH, Math.max(MIN_WIDTH, maxWidth)),
    height: clamp(Math.round(size.height), MIN_HEIGHT, Math.max(MIN_HEIGHT, maxHeight))
  };
}

// Позиция по центру рабочей области, чтобы окно не оказалось за пределами экрана.
export function centered(size: Size, area: WorkArea): Placement {
  return {
    ...size,
    x: area.x + Math.max(0, Math.floor((area.width - size.width) / 2)),
    y: area.y + Math.max(0, Math.floor((area.height - size.height) / 2))
  };
}

// Восстановленный размер действителен, только если он был сохранён пользователем
// (числа в разумных пределах) — иначе берём стартовый.
export function readGeometry(raw: string | null): Partial<Placement> | null {
  if (!raw) return null;
  try {
    const value = JSON.parse(raw);
    const width = Number(value?.width);
    const height = Number(value?.height);
    const maxWidth = Number(value?.maxWidth) || Infinity;
    if (!Number.isFinite(width) || !Number.isFinite(height)) return null;
    if (width < MIN_WIDTH || height < MIN_HEIGHT) return null;
    if (width > maxWidth || height > 100000) return null;
    return { width: Math.round(width), height: Math.round(height) };
  } catch {
    return null;
  }
}

function clamp(value: number, min: number, max: number): number {
  return Math.min(Math.max(value, min), max);
}
