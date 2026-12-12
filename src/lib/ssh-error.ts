// Ошибки подключения к серверу. Rust присылает код `ssh.<причина>` (или `tofu_unverified`,
// когда проверка ключа не прошла по неустановленной причине) и текст OpenSSH. Причина
// даёт локализованное описание, текст остаётся техническими подробностями. Чистый
// модуль без реактивности — проверяется тестами в node.

export const sshErrorKinds = ['timeout', 'refused', 'unreachable', 'dns', 'auth', 'hostkey', 'changed', 'unverified', 'other'] as const;

export type SshErrorKind = (typeof sshErrorKinds)[number];

export type SshError = { kind: SshErrorKind; detail: string };

/** Причина по коду ошибки; `null` — ошибка не является ошибкой подключения. */
export function sshErrorKind(code: unknown): SshErrorKind | null {
  if (code === 'tofu_unverified') return 'unverified';
  if (typeof code !== 'string' || !code.startsWith('ssh.')) return null;
  const kind = code.slice(4);
  return (sshErrorKinds as readonly string[]).includes(kind) ? (kind as SshErrorKind) : null;
}

export function sshError(error: unknown): SshError | null {
  if (!error || typeof error !== 'object' || !('code' in error)) return null;
  const kind = sshErrorKind(error.code);
  if (!kind) return null;
  const detail = 'detail' in error && typeof error.detail === 'string' ? error.detail : '';
  return { kind, detail };
}

/** Описание и технические подробности одной строкой — там, где текст выводится как есть. */
export function sshErrorText(kind: SshErrorKind, detail: string, describe: (kind: SshErrorKind) => string): string {
  return detail ? `${describe(kind)} ${detail}` : describe(kind);
}
