import type { Organisation } from './organisation';

// This receipt lives beside Dashboard preferences. It describes the SQLite view
// last applied to this WebView and is never sent to the server.
export type View = { receiptVersion?: 2; enabled: string[]; interval: number; theme: 'light' | 'dark'; organisation?: Organisation };
export type Choice = 'local' | 'saved';

export function readView(value: unknown): View | undefined {
  if (!value || typeof value !== 'object') return;
  const v = value as View;
  if (!Array.isArray(v.enabled) ||
      !v.enabled.every(n => typeof n === 'string') ||
      ![15, 30, 60, 120].includes(v.interval) || !['light', 'dark'].includes(v.theme)) return;
  const org = v.organisation;
  if (org && (!Array.isArray(org.groups) || !Array.isArray(org.favourites)
      || !org.members || typeof org.members !== 'object'
      || org.groups.some(g => !g || typeof g.id !== 'string' || typeof g.name !== 'string'))) {
    return { interval: v.interval, theme: v.theme, enabled: v.enabled };
  }
  return { interval: v.interval, theme: v.theme, enabled: v.enabled, ...(org ? { organisation: org } : {}),
    ...(v.receiptVersion === 2 && org ? {receiptVersion: 2 as const} : {}) };
}

export function needsSyncRecovery(savedToken: string | null, localToken: string | null, hasOrganisation: boolean) {
  return !!savedToken && (savedToken !== localToken || !hasOrganisation);
}

function mergeSet(base: string[], local: string[], saved: string[]): string[] {
  const before = new Set(base), here = new Set(local);
  return [...new Set([...saved.filter(n => !before.has(n) || here.has(n)), ...local.filter(n => !before.has(n))])];
}

function sameOrganisation(a?: Organisation, b?: Organisation): boolean {
  const snapshot = (org?: Organisation) => org && JSON.stringify({
    groups: org.groups.map(g => [g.id, g.name, g.parentId]).sort(),
    members: Object.entries(org.members).sort(),
    favourites: [...org.favourites].sort()
  });
  return snapshot(a) === snapshot(b);
}

export function replayOrganisation(
  base: Organisation | undefined, local: Organisation, saved: Organisation, choice?: Choice
): Organisation | undefined {
  if (sameOrganisation(local, saved) || sameOrganisation(base, local)) return saved;
  if (sameOrganisation(base, saved)) return local;
  // Legacy receipts could be issued with only the visible subset of favourites.
  // A local subset can be completed from SQLite. Divergent additions require a choice.
  if (!base && sameOrganisation({ ...local, favourites: [] }, { ...saved, favourites: [] })
      && local.favourites.every(alias => saved.favourites.includes(alias))) return saved;
  if (!base && !local.groups.length && !Object.keys(local.members).length && !local.favourites.length) {
    return saved;
  }
  // With conflicting trees (or an old receipt) keep both outcomes available
  // until the user chooses. Applying part of a tree could orphan groups.
  return choice === 'local' ? local : choice === 'saved' ? saved : undefined;
}

export function replay(base: View | undefined, local: View, saved: View, choice?: Choice): View | undefined {
  if (!base) return saved;
  const result = { ...saved,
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
