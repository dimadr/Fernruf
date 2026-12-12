// Переводы интерфейса: один реактивный язык на всё приложение. Переключение в
// настройках применяется сразу, сохраняется в localStorage и не требует перезапуска.
import { messages, type MessageKey } from './messages';
import { matchBackend } from './backend';
import { sshErrorKind, sshErrorText } from '../ssh-error';

export const locales = [
  { code: 'ru', key: 'appearance.ru' },
  { code: 'en', key: 'appearance.en' },
  { code: 'de', key: 'appearance.de' },
  { code: 'zh', key: 'appearance.zh' }
] as const;

export type Locale = (typeof locales)[number]['code'];

export const localeKey = 'fernruf.locale';

const isLocale = (value: unknown): value is Locale =>
  locales.some(locale => locale.code === value);

function detect(): Locale {
  try {
    const saved = localStorage.getItem(localeKey);
    if (isLocale(saved)) return saved;
  } catch {
    // Storage can be unavailable in restricted webviews.
  }
  const preferred = typeof navigator === 'undefined' ? [] : (navigator.languages ?? [navigator.language]);
  for (const language of preferred) {
    const tag = language.toLowerCase();
    const match = locales.find(locale => tag === locale.code || tag.startsWith(locale.code + '-'));
    if (match) return match.code;
  }
  return 'en';
}

let current = $state<Locale>(detect());

const htmlLang = (locale: Locale): string => (locale === 'zh' ? 'zh-CN' : locale);
// Сохранённый язык применяется к документу сразу при загрузке, а не только после переключения.
document.documentElement.lang = htmlLang(current);

export const getLocale = (): Locale => current;

export function setLocale(next: Locale): void {
  current = next;
  try {
    localStorage.setItem(localeKey, next);
  } catch {
    // Without storage the choice lasts until the app is closed.
  }
  document.documentElement.lang = htmlLang(next);
}

/** Текст по ключу на текущем языке; `{name}` заменяется параметрами. */
export function t(key: MessageKey, params?: Record<string, string | number>): string {
  const index = locales.findIndex(locale => locale.code === current);
  const text: string = messages[key][Math.max(0, index)] ?? messages[key][0];
  if (!params) return text;
  return text.replace(/\{(\w+)\}/g, (placeholder, name: string) =>
    params[name] === undefined ? placeholder : String(params[name])
  );
}

/** Готовый текст от Rust: известные сообщения переводятся, остальные проходят как есть. */
export function backend(text: string): string {
  const match = matchBackend(text);
  return match ? t(match.key, match.params) : text;
}

/** Ошибка команды нового подключения: объект с кодом переводится по словарю. */
export function failure(error: unknown): string {
  if (typeof error === 'object' && error !== null && 'code' in error) {
    const { code, detail } = error as { code: string; detail?: string };
    // Ошибка подключения: описание даёт её причина, текст OpenSSH остаётся подробностью.
    const cause = sshErrorKind(code);
    if (cause) return sshErrorText(cause, detail ?? '', kind => t(('sshError.' + kind) as MessageKey));
    const key = ('newhost.error.' + code) as MessageKey;
    const known = key in messages;
    return known ? t(key, { detail: backend(detail ?? '') }) : t('newhost.error.internal', { detail: backend(detail ?? code) });
  }
  return backend(String(error));
}
