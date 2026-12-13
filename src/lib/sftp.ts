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
// The local side uses native separators on Windows, the remote side always
// uses `/`. Only a drive path or a UNC path is a Windows path; a remote Unix
// path always starts with `/`, even when a filename contains a backslash.
function separator(path: string) {
  if (/^[A-Za-z]:[\\/]/.test(path) || path.startsWith('\\\\')) {
    return path.lastIndexOf('\\') >= path.lastIndexOf('/') ? '\\' : '/';
  }
  return '/';
}
export function parent(path: string) {
  const sep = separator(path);
  if (path === sep) return sep;
  if (/^[A-Za-z]:$/.test(path)) return path + sep;
  if (sep === '\\' && /^\\\\[^\\]+\\[^\\]+$/.test(path)) return path;
  const cut = path.lastIndexOf(sep);
  if (cut < 0) return path;
  if (cut === 0) return sep;
  const up = path.slice(0, cut);
  return /^[A-Za-z]:$/.test(up) ? up + sep : up;
}
export function join(path: string, name: string) {
  const sep = separator(path);
  return path.replace(/[\\/]+$/, '') + sep + name;
}
// Подписи единиц можно передать на языке интерфейса; по умолчанию — русские.
export function bytes(n: number | null, units: readonly string[] = ['Б','КиБ','МиБ','ГиБ','ТиБ']) {
  if (n === null) return '—';
  const unit = Math.min(4, Math.floor(Math.log(Math.max(1,n)) / Math.log(1024)));
  return (n / 1024 ** unit).toLocaleString(undefined, { maximumFractionDigits: unit ? 1 : 0 }) + ' ' + units[unit];
}
