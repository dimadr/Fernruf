// Группы серверов (с вложенностью) и избранное. Чистые функции без DOM:
// регрессионные тесты гоняются в node. Удаление группы ничего не удаляет —
// серверы и дочерние группы поднимаются на уровень выше.

export type Group = { id: string; name: string; parentId: string | null };
export type Organisation = {
  groups: Group[];
  // алиас сервера → id группы
  members: Record<string, string>;
  favourites: string[];
};

export type TreeNode = { group: Group; children: TreeNode[]; servers: string[] };

export const organisationKey = 'dashboard.organisation.v1';
export const NAME_MAX = 128;
export const SYNC_RECORD_MAX = 4096;
export const GROUP_MAX = SYNC_RECORD_MAX;

export function checkRecordCount(count: number) {
  if (count > SYNC_RECORD_MAX) throw Error('sync_record_limit');
}

export function checkOrganisationSize(org: Organisation) {
  const aliases = new Set([...Object.keys(org.members), ...org.favourites]);
  checkRecordCount(org.groups.length + aliases.size + org.favourites.length);
}
export const aliasPattern = /^[a-zA-Z0-9_.][a-zA-Z0-9_.-]*$/;
export const validAlias = (value: unknown): value is string =>
  typeof value === 'string' && aliasPattern.test(value);

export function emptyOrganisation(): Organisation {
  return { groups: [], members: {}, favourites: [] };
}

export const newGroupId = (): string => crypto.randomUUID();

function validName(name: unknown): name is string {
  return typeof name === 'string' && name.trim().length > 0 && name.trim().length <= NAME_MAX;
}

// Группа `id` находится внутри `ancestor` (или совпадает с ним).
export function isDescendant(groups: readonly Group[], id: string, ancestor: string | null): boolean {
  const seen = new Set<string>();
  for (let cursor = ancestor; cursor !== null && !seen.has(cursor); ) {
    if (cursor === id) return true;
    seen.add(cursor);
    cursor = groups.find(g => g.id === cursor)?.parentId ?? null;
  }
  return false;
}

export function depthOf(groups: readonly Group[], id: string): number {
  let depth = 0;
  const seen = new Set<string>();
  for (let cursor: string | null = id; cursor !== null && !seen.has(cursor); depth++) {
    seen.add(cursor);
    cursor = groups.find(g => g.id === cursor)?.parentId ?? null;
  }
  return depth - 1;
}

// Жёсткая проверка при чтении: сироты, циклы, дубликаты и мусор отбрасываются,
// чтобы повреждённые данные не ломали приложение.
export function readOrganisation(raw: string | null): Organisation {
  const result = emptyOrganisation();
  let data: unknown;
  try { data = JSON.parse(raw ?? '{}'); } catch { return result; }
  if (!data || typeof data !== 'object') return result;
  const source = data as Partial<Record<keyof Organisation, unknown>>;
  const ids = new Set<string>();
  if (Array.isArray(source.groups)) {
    for (const item of source.groups) {
      if (!item || typeof item !== 'object') continue;
      const { id, name, parentId } = item as Record<string, unknown>;
      if (typeof id !== 'string' || !id || ids.has(id) || !validName(name)) continue;
      ids.add(id);
      result.groups.push({ id, name: name.trim(), parentId: typeof parentId === 'string' && parentId ? parentId : null });
    }
    checkRecordCount(result.groups.length);
    // Родителя, которого нет, считаем корнем.
    for (const group of result.groups) if (group.parentId !== null && !ids.has(group.parentId)) group.parentId = null;
    const byId = new Map(result.groups.map(g => [g.id, g]));
    const checked = new Set<string>();
    for (const group of result.groups) {
      const path = new Set<string>();
      let node: Group | undefined = group;
      while (node && !checked.has(node.id)) {
        if (path.has(node.id)) { node.parentId = null; break; }
        path.add(node.id);
        node = node.parentId ? byId.get(node.parentId) : undefined;
      }
      for (const id of path) checked.add(id);
    }
  }
  if (source.members && typeof source.members === 'object' && !Array.isArray(source.members)) {
    for (const [alias, groupId] of Object.entries(source.members)) {
      if (validAlias(alias) && typeof groupId === 'string' && ids.has(groupId)) result.members[alias] = groupId;
    }
  }
  if (Array.isArray(source.favourites)) {
    result.favourites = [...new Set(source.favourites.filter(validAlias))];
  }
  checkOrganisationSize(result);
  return result;
}

function withGroups(org: Organisation, groups: Group[]): Organisation | null {
  // Родитель всегда существует; группа не может быть внутри самой себя.
  for (const g of groups) {
    if (g.parentId === null) continue;
    if (!groups.some(p => p.id === g.parentId) || isDescendant(groups, g.id, g.parentId)) return null;
  }
  return { ...org, groups };
}

export function createGroup(org: Organisation, name: string, parentId: string | null = null): Organisation | null {
  const trimmed = name.trim();
  if (!validName(trimmed) || org.groups.length >= GROUP_MAX) return null;
  if (parentId !== null && !org.groups.some(g => g.id === parentId)) return null;
  return { ...org, groups: [...org.groups, { id: newGroupId(), name: trimmed, parentId }] };
}

export function renameGroup(org: Organisation, id: string, name: string): Organisation | null {
  const trimmed = name.trim();
  if (!validName(trimmed) || !org.groups.some(g => g.id === id)) return null;
  return { ...org, groups: org.groups.map(g => g.id === id ? { ...g, name: trimmed } : g) };
}

// Удаление группы не удаляет ни серверы, ни SSH-конфигурацию: серверы и дочерние
// группы поднимаются на уровень выше. Серверы без родителя становятся «Без группы».
export function deleteGroup(org: Organisation, id: string): Organisation {
  const target = org.groups.find(g => g.id === id);
  if (!target) return org;
  const lift = (parentId: string | null) => parentId === id ? target.parentId : parentId;
  const members: Record<string, string> = {};
  for (const [alias, group] of Object.entries(org.members)) {
    const next = group === id ? target.parentId : group;
    if (next !== null) members[alias] = next;
  }
  return {
    groups: org.groups.filter(g => g.id !== id).map(g => ({ ...g, parentId: lift(g.parentId) })),
    members,
    favourites: org.favourites
  };
}

// Перемещение группы под другого родителя (null = корень).
export function moveGroup(org: Organisation, id: string, parentId: string | null): Organisation | null {
  if (!org.groups.some(g => g.id === id)) return null;
  if (parentId !== null && !org.groups.some(g => g.id === parentId)) return null;
  return withGroups(org, org.groups.map(g => g.id === id ? { ...g, parentId } : g));
}

// Сервер в группу (null = «Без группы»). Алиас и группа должны существовать.
export function moveServer(org: Organisation, alias: string, groupId: string | null): Organisation {
  if (!validAlias(alias)) return org;
  if (groupId !== null && !org.groups.some(g => g.id === groupId)) return org;
  const members = { ...org.members };
  if (groupId === null) delete members[alias];
  else members[alias] = groupId;
  return { ...org, members };
}

// Forgets a server that no longer exists; its group membership and favourite mark go with it.
export function removeServer(org: Organisation, alias: string): Organisation {
  const members = { ...org.members };
  delete members[alias];
  return { ...org, members, favourites: org.favourites.filter(host => host !== alias) };
}

export function toggleFavourite(org: Organisation, alias: string): Organisation {
  if (!validAlias(alias)) return org;
  const favourites = org.favourites.includes(alias)
    ? org.favourites.filter(a => a !== alias)
    : [...org.favourites, alias];
  return { ...org, favourites };
}

export const isFavourite = (org: Organisation, alias: string): boolean => org.favourites.includes(alias);

export const groupIdOf = (org: Organisation, alias: string): string | null => org.members[alias] ?? null;

// Путь группы от корня: «Прод → API».
export function groupPath(groups: readonly Group[], id: string | null): string {
  const names: string[] = [];
  const seen = new Set<string>();
  for (let cursor = id; cursor !== null && !seen.has(cursor); ) {
    const group = groups.find(g => g.id === cursor);
    if (!group) break;
    names.unshift(group.name);
    seen.add(cursor);
    cursor = group.parentId;
  }
  return names.join(' → ');
}

function compare(a: string, b: string): number {
  return a.localeCompare(b, undefined, { numeric: true, sensitivity: 'base' });
}

// Вложенное дерево для левой панели. Серверы, чья группа исчезла, попадают в ungrouped.
export function tree(org: Organisation, servers: readonly string[]): { roots: TreeNode[]; ungrouped: string[] } {
  const nodes = new Map<string, TreeNode>(org.groups.map(group => [group.id, { group, children: [], servers: [] }]));
  const roots: TreeNode[] = [];
  for (const node of nodes.values()) {
    const parent = node.group.parentId ? nodes.get(node.group.parentId) : undefined;
    if (parent) parent.children.push(node);
    else roots.push(node);
  }
  const ungrouped: string[] = [];
  for (const alias of [...servers].sort(compare)) {
    const node = org.members[alias] ? nodes.get(org.members[alias]) : undefined;
    (node ? node.servers : ungrouped).push(alias);
  }
  const byName = (a: TreeNode, b: TreeNode) => compare(a.group.name, b.group.name);
  for (const node of nodes.values()) node.children.sort(byName);
  roots.sort(byName);
  return { roots, ungrouped };
}

// Все группы, в которые можно унести объект: нельзя поместить группу в саму себя или потомка.
export function dropTargets(org: Organisation, movingGroupId: string | null = null): Array<{ id: string; label: string }> {
  return org.groups
    .filter(g => g.id !== movingGroupId && !(movingGroupId && isDescendant(org.groups, movingGroupId, g.id)))
    .map(g => ({ id: g.id, label: groupPath(org.groups, g.id) }));
}
