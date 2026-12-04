// Сохраняем ключ прежней настройки, чтобы применить существующий цвет ко всему приложению.
export const appearanceColorKey = 'fernruf.sidebarColor';

// `#abc`, `#aabbcc` или `aabbcc` → `#aabbcc`; иначе null.
export function normalizeHex(value: string | null | undefined): string | null {
  const text = (value ?? '').trim().replace(/^#/, '').toLowerCase();
  if (/^[0-9a-f]{3}$/.test(text)) {
    return '#' + [...text].map(char => char + char).join('');
  }
  return /^[0-9a-f]{6}$/.test(text) ? '#' + text : null;
}
