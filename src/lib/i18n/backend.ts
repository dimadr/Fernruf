// Сопоставление готовых сообщений Rust с переводами: точное совпадение или шаблон
// с параметрами. Чистый модуль без реактивности — проверяется тестами в node.
import { backendSources, backendTemplates, type MessageKey } from './messages.ts';

export type BackendMatch = { key: MessageKey; params: Record<string, string> };

const escapeRegExp = (text: string): string => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const templateRules = backendTemplates.map(([template, key]) => ({
  key,
  pattern: new RegExp('^' + template.split(/\{\w*\}/).map(escapeRegExp).join('(.+?)') + '$')
}));

// A failed private-recovery identity carries the file path as a prefix:
// `<path>: Missing or invalid recovery identity. Preserve the private file.`
// Match only this fixed suffix from the end so colons and spaces inside the
// path are kept byte-for-byte instead of splitting at the first colon.
const recoveryIdentitySuffix = ': Missing or invalid recovery identity. Preserve the private file.';

export function matchBackend(text: string): BackendMatch | null {
  if (text.endsWith(recoveryIdentitySuffix)) {
    const path = text.slice(0, -recoveryIdentitySuffix.length);
    if (path.length > 0 && path.trim().length > 0) {
      return { key: 'backend.restoreIdentityPath', params: { detail: path } };
    }
  }
  const trimmed = text.trim();
  const exact = backendSources[trimmed];
  if (exact) return { key: exact, params: {} };
  const rule = templateRules.find(candidate => candidate.pattern.test(trimmed));
  if (!rule) return null;
  const match = trimmed.match(rule.pattern)!;
  const params: Record<string, string> = { detail: match[1], detail2: match[2] };
  for (let index = 3; index < match.length; index++) params[`detail${index}`] = match[index];
  return { key: rule.key, params };
}
