export type Side = 'local' | 'remote';
export type Entry = {
  name: string; kind: 'directory' | 'file' | 'link' | 'other';
  size: number | null; mode: number | null; modified: number | null;
};
export type Sort = keyof Entry;
export const kinds = { directory: 'Папка', file: 'Файл', link: 'Ссылка', other: 'Прочее' };
export function ordered(entries: Entry[], hidden: boolean, key: Sort, descending: boolean) {
  return entries.filter(e => hidden || !e.name.startsWith('.')).sort((a,b) => {
    if ((a.kind === 'directory') !== (b.kind === 'directory')) return a.kind === 'directory' ? -1 : 1;
    const left = a[key], right = b[key];
    const cmp = typeof left === 'string' && typeof right === 'string'
      ? left.localeCompare(right, undefined, { numeric: true }) : Number(left ?? -1) - Number(right ?? -1);
    return (cmp || a.name.localeCompare(b.name)) * (descending ? -1 : 1);
  });
}
export function parent(path: string) { return path.slice(0, path.lastIndexOf('/')) || '/'; }
export function join(path: string, name: string) { return (path === '/' ? '' : path) + '/' + name; }
// Подписи единиц можно передать на языке интерфейса; по умолчанию — русские.
export function bytes(n: number | null, units: readonly string[] = ['Б','КиБ','МиБ','ГиБ','ТиБ']) {
  if (n === null) return '—';
  const unit = Math.min(4, Math.floor(Math.log(Math.max(1,n)) / Math.log(1024)));
  return (n / 1024 ** unit).toLocaleString(undefined, { maximumFractionDigits: unit ? 1 : 0 }) + ' ' + units[unit];
}
