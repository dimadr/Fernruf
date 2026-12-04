// Цвет левой панели: проверка HEX, читаемый контраст текста и производные оттенки.
// Чистые функции без доступа к DOM, чтобы их можно было проверить тестами.

export const sidebarColorKey = 'fernruf.sidebarColor';

export type SidebarPalette = {
  background: string;
  text: string;
  muted: string;
  line: string;
  surface: string;
};

// `#abc`, `#aabbcc` или `aabbcc` → `#aabbcc`; иначе null.
export function normalizeHex(value: string | null | undefined): string | null {
  const text = (value ?? '').trim().replace(/^#/, '').toLowerCase();
  if (/^[0-9a-f]{3}$/.test(text)) {
    return '#' + [...text].map(char => char + char).join('');
  }
  return /^[0-9a-f]{6}$/.test(text) ? '#' + text : null;
}

function channels(hex: string): [number, number, number] {
  return [1, 3, 5].map(offset => parseInt(hex.slice(offset, offset + 2), 16)) as [number, number, number];
}

// Относительная яркость по WCAG.
export function luminance(hex: string): number {
  const [red, green, blue] = channels(hex).map(value => {
    const channel = value / 255;
    return channel <= 0.03928 ? channel / 12.92 : ((channel + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * red + 0.7152 * green + 0.0722 * blue;
}

export function contrast(a: string, b: string): number {
  const [light, dark] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (light + 0.05) / (dark + 0.05);
}

// Тёмный текст на светлом фоне и светлый на тёмном: контраст всегда выше 4.5.
export function readableText(hex: string): string {
  return contrast(hex, '#141414') >= contrast(hex, '#ffffff') ? '#141414' : '#ffffff';
}

// Смешивает цвет с белым (amount > 0) или с чёрным (amount < 0).
export function mix(hex: string, amount: number): string {
  const target = amount > 0 ? 255 : 0;
  const scale = Math.abs(amount);
  return (
    '#' +
    channels(hex)
      .map(value => Math.round(value + (target - value) * scale).toString(16).padStart(2, '0'))
      .join('')
  );
}

export function readSidebarColor(raw: string | null | undefined): string | null {
  return normalizeHex(raw);
}

// Основной текст: мягкий оттенок в сторону белого или чёрного. Для насыщенных средних
// цветов (синий #0070e0, бирюзовый #0080b0) он не набирает 4.5, тогда берётся чистый
// белый или чёрный: при любой яркости фона один из них проходит порог.
function textFor(hex: string, light: boolean): string {
  const soft = mix(hex, light ? -0.9 : 0.95);
  const candidates = light ? [soft, '#141414', '#000000'] : [soft, '#ffffff'];
  return candidates.find(shade => contrast(shade, hex) >= 4.5) ?? '#000000';
}

// Второстепенный текст: максимально близкий к фону оттенок с контрастом не ниже 4.5.
function mutedFor(hex: string, light: boolean): string {
  const steps = light ? [-0.4, -0.5, -0.6, -0.7, -0.8] : [0.45, 0.55, 0.65, 0.75, 0.85];
  return steps.map(amount => mix(hex, amount)).find(shade => contrast(shade, hex) >= 4.5) ?? textFor(hex, light);
}

// null — стандартный цвет панели темы.
export function sidebarPalette(color: string | null): SidebarPalette | null {
  const hex = normalizeHex(color);
  if (!hex) return null;
  const light = readableText(hex) === '#141414';
  return {
    background: hex,
    text: textFor(hex, light),
    muted: mutedFor(hex, light),
    line: mix(hex, light ? -0.22 : 0.22),
    surface: mix(hex, light ? -0.09 : 0.1)
  };
}

// Inline-стиль панели: семантические токены дизайн-системы. Старые имена интерфейса
// наследуются через алиасы из app.css, поэтому компоненты внутри панели следуют цвету.
export function sidebarStyle(color: string | null): string | undefined {
  const palette = sidebarPalette(color);
  if (!palette) return undefined;
  const values: [string, string][] = [
    ['--background', palette.background],
    ['--card', palette.background],
    ['--popover', palette.background],
    ['--foreground', palette.text],
    ['--card-foreground', palette.text],
    ['--popover-foreground', palette.text],
    ['--secondary', palette.surface],
    ['--accent', palette.surface],
    ['--muted', palette.surface],
    ['--muted-foreground', palette.muted],
    ['--border', palette.line],
    ['--input', palette.line]
  ];
  return values.map(([name, value]) => `${name}: ${value}`).join('; ');
}
