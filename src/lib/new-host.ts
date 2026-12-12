// Модель диалога «Новый SSH Host»: черновик, проверка полей и преобразование в
// запрос к Rust. Чистые функции — правила повторяют проверку бэкенда, чтобы
// показать ошибку до вызова команды.

export type KeyMode = 'agent' | 'existing' | 'new' | 'password';

export type HostDraft = {
  alias: string;
  hostname: string;
  user: string;
  port: number;
  keyMode: KeyMode;
  // Выбранный существующий ключ в форме `.ssh/name`.
  key: string;
  newKeyName: string;
  comment: string;
  passphrase: string;
  addToAgent: boolean;
};

export type HostEntry = {
  alias: string;
  hostname: string;
  user: string | null;
  port: number;
  identity: string | null;
  // `password`: OpenSSH запрашивает пароль в терминале. Самого пароля в запросе нет и быть не может.
  auth: 'keys' | 'password';
};

export type DraftField = 'alias' | 'hostname' | 'port' | 'user' | 'key' | 'newKeyName';
export type DraftErrors = Partial<Record<DraftField, 'newhost.invalid'>>;

// Те же наборы символов, что и в host_setup.rs: ничего, что OpenSSH разобрал бы иначе.
const ALIAS = /^[A-Za-z0-9_.][A-Za-z0-9_.-]*$/;
const HOSTNAME = /^[A-Za-z0-9.:%_-]+$/;
const USER = /^[a-z_][a-z0-9_-]*$/;
const KEY_NAME = /^[A-Za-z0-9][A-Za-z0-9._-]*$/;

export const emptyDraft = (user = ''): HostDraft => ({
  alias: '', hostname: '', user, port: 22, keyMode: 'agent', key: '',
  newKeyName: '', comment: '', passphrase: '', addToAgent: true
});

export const validAlias = (value: string): boolean =>
  value.length <= 64 && ALIAS.test(value) && !value.endsWith('.');

export const validHostname = (value: string): boolean =>
  value.length <= 253 && HOSTNAME.test(value);

export const validPort = (value: number): boolean =>
  Number.isInteger(value) && value >= 1 && value <= 65535;

// Пользователь не обязателен: пустое поле означает имя пользователя по умолчанию.
export const validUser = (value: string): boolean => value === '' || (value.length <= 32 && USER.test(value));

export const validKeyName = (value: string): boolean =>
  value.length <= 64 && KEY_NAME.test(value) && !value.endsWith('.pub');

// Имя файла по умолчанию не пересекается с ключами, которые создаёт сам OpenSSH.
export function defaultKeyName(alias: string): string {
  const safe = alias.replace(/[^A-Za-z0-9._-]+/g, '_').replace(/^[.-]/, '').slice(0, 52);
  return safe ? `id_ed25519_${safe}` : 'id_ed25519_fernruf';
}

// Все ошибки — «проверьте поле»; ключ нужен интерфейсу, чтобы подсветить именно его.
export function draftErrors(draft: HostDraft): DraftErrors {
  const errors: DraftErrors = {};
  if (!validAlias(draft.alias)) errors.alias = 'newhost.invalid';
  if (!validHostname(draft.hostname)) errors.hostname = 'newhost.invalid';
  if (!validPort(draft.port)) errors.port = 'newhost.invalid';
  if (!validUser(draft.user)) errors.user = 'newhost.invalid';
  if (draft.keyMode === 'existing' && !draft.key) errors.key = 'newhost.invalid';
  if (draft.keyMode === 'new' && !validKeyName(draft.newKeyName)) errors.newKeyName = 'newhost.invalid';
  return errors;
}

export const draftValid = (draft: HostDraft): boolean => Object.keys(draftErrors(draft)).length === 0;

export function toEntry(draft: HostDraft): HostEntry {
  return {
    alias: draft.alias.trim(),
    hostname: draft.hostname.trim(),
    user: draft.user.trim() || null,
    port: draft.port,
    identity: draft.keyMode === 'agent' || draft.keyMode === 'password' ? null : draft.keyMode === 'existing' ? draft.key : `.ssh/${draft.newKeyName.trim()}`,
    auth: draft.keyMode === 'password' ? 'password' : 'keys'
  };
}
