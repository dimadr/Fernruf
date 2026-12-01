// This receipt lives beside Dashboard preferences. It describes the SQLite view
// last applied to this WebView and is never sent to the server.
export type View = { manual: string[]; enabled: string[]; interval: number; theme: 'light' | 'dark' };
export type Choice = 'local' | 'saved';

export function readView(value: unknown): View | undefined {
  if (!value || typeof value !== 'object') return;
  const v = value as View;
  if (!Array.isArray(v.manual) || !Array.isArray(v.enabled) ||
      ![v.manual, v.enabled].every(a => a.every(n => typeof n === 'string')) ||
      ![15, 30, 60, 120].includes(v.interval) || !['light', 'dark'].includes(v.theme)) return;
  return v;
}

function mergeSet(base: string[], local: string[], saved: string[]): string[] {
  const before = new Set(base), here = new Set(local);
  return [...new Set([...saved.filter(n => !before.has(n) || here.has(n)), ...local.filter(n => !before.has(n))])];
}

export function replay(base: View | undefined, local: View, saved: View, choice?: Choice): View | undefined {
  if (!base) return saved;
  const result = { ...saved, manual: mergeSet(base.manual, local.manual, saved.manual),
    enabled: mergeSet(base.enabled, local.enabled, saved.enabled) };
  for (const key of ['interval', 'theme'] as const) {
    if (local[key] === base[key] || local[key] === saved[key]) continue;
    if (saved[key] !== base[key]) {
      if (!choice) return;
      if (choice === 'saved') continue;
    }
    if (key === 'theme') result.theme = local.theme;
    else result.interval = local.interval;
  }
  return result;
}
