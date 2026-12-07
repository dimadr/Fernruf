// Поиск серверов: по алиасу, адресу, имени пользователя и группе (включая
// родительские). Фильтрация только для отображения — исходные данные не меняются.

import { groupPath, type Organisation } from './organisation.ts';

export type HostDetails = { alias: string; hostname: string; port: number | null; user: string | null; password: boolean };

const normalise = (value: string): string => value.normalize('NFC').toLocaleLowerCase();

// Все слова запроса должны совпасть хотя бы с одним полем.
export function search(
  servers: readonly string[],
  details: ReadonlyMap<string, HostDetails> | Record<string, HostDetails>,
  org: Organisation,
  query: string
): string[] {
  const tokens = normalise(query.trim()).split(/\s+/).filter(Boolean);
  if (!tokens.length) return [...servers];
  const map = details instanceof Map ? details : new Map(Object.entries(details));
  const get = (alias: string): HostDetails | undefined => map.get(alias);
  return servers.filter(alias => {
    const d = get(alias);
    const fields = [
      normalise(alias),
      d ? normalise(d.hostname) : '',
      d?.user ? normalise(d.user) : '',
      normalise(groupPath(org.groups, org.members[alias] ?? null))
    ];
    return tokens.every(token => fields.some(field => field.includes(token)));
  });
}
