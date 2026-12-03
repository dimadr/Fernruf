// Сопоставление готовых сообщений Rust с переводами: точное совпадение или шаблон
// с параметрами. Чистый модуль без реактивности — проверяется тестами в node.
import { backendSources, backendTemplates, type MessageKey } from './messages.ts';

export type BackendMatch = { key: MessageKey; params: Record<string, string> };

const escapeRegExp = (text: string): string => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
const templateRules = backendTemplates.map(([template, key]) => ({
  key,
  pattern: new RegExp('^' + template.split(/\{\w*\}/).map(escapeRegExp).join('(.+?)') + '$')
}));

export function matchBackend(text: string): BackendMatch | null {
  const trimmed = text.trim();
  const exact = backendSources[trimmed];
  if (exact) return { key: exact, params: {} };
  const rule = templateRules.find(candidate => candidate.pattern.test(trimmed));
  if (!rule) return null;
  const match = trimmed.match(rule.pattern)!;
  return { key: rule.key, params: { detail: match[1], detail2: match[2] } };
}
