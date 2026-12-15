import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { test } from 'node:test';
import { backendSources, backendTemplates, messages } from '../src/lib/i18n/messages.ts';
import { matchBackend } from '../src/lib/i18n/backend.ts';
import { lockTimeouts, timeoutForm } from '../src/lib/app-lock.ts';

const sources = new URL('../src-tauri/src/', import.meta.url);
const files = readdirSync(sources, { recursive: true })
  .map(name => name.replaceAll('\\', '/'))
  .filter(name => name.endsWith('.rs') && name.split('/').at(-1) !== 'tests.rs');
const escape = text => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
// String literals of the backend outside its tests.
const literals = files.flatMap(name => {
  const lines = readFileSync(new URL(name, sources), 'utf8').split(/\r?\n/);
  // Test-only items use a top-level cfg and an unindented closing brace. A
  // multi-line function signature still belongs to the skipped item.
  let inTestItem = false;
  return lines.filter((line, index) => {
    if (inTestItem) {
      if (line === '}') inTestItem = false;
      return false;
    }
    if (!/^#\[cfg\((all\()?test/.test(line)) return true;
    const declaration = lines.slice(index + 1).find(line => !line.startsWith('#['));
    inTestItem = /^(pub(\([^)]*\))? )?(mod|fn|impl)\b/.test(declaration ?? '');
    return false;
  })
    .filter(line => !/^\s*\/\//.test(line))
    .flatMap(line => [...line.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map(match => [name, match[1]]));
});
const placeholders = text => [...new Set(text.match(/\{\w+\}/g) ?? [])].sort();
// `{}` and `{CONST}` of a Rust literal stand for any value.
const matches = (literal, text) => new RegExp('^' + escape(literal).replace(/\\\{\w*\\\}/g, '.+').replace(/\\\{\\\}/g, '.+') + '$').test(text);

test('every interface message exists in all four languages', () => {
  assert.ok(Object.keys(messages).length > 200);
  for (const [key, values] of Object.entries(messages)) {
    assert.equal(values.length, 4, key);
    values.forEach((value, index) => {
      assert.ok(typeof value === 'string' && value.trim().length > 0, `${key} [${index}]`);
    });
  }
});

test('all translations of a message use the same placeholders', () => {
  for (const [key, values] of Object.entries(messages)) {
    values.forEach((value, index) => {
      assert.deepEqual(placeholders(value), placeholders(values[0]), `${key} [${index}]`);
    });
  }
});

test('translations never embed a workstation path or an account', () => {
  for (const [key, values] of Object.entries(messages)) {
    for (const value of values) {
      assert.ok(!/\/Users\/|\/home\/[a-z]|@[a-z0-9.-]+\.[a-z]{2,}/i.test(value.replaceAll('hardlink@openssh.com', '')), `${key}: ${value}`);
    }
  }
});

test('the catalogue only maps backend messages that Rust really produces', () => {
  for (const key of new Set(Object.values(backendSources))) {
    assert.ok(key.startsWith('backend.'));
    const russian = messages[key][0];
    // Templates with {detail} are covered by backendTemplates below.
    if (russian.includes('{detail}')) continue;
    assert.ok(literals.some(([, literal]) => matches(literal, russian)), `${key}: ${russian}`);
  }
  for (const [template, key] of backendTemplates) {
    assert.ok(literals.some(([, literal]) => literal === template), `${key}: ${template}`);
  }
});

test('every Cyrillic message of the backend has a translation', () => {
  // The Keychain item description is the only text shown by the system, not by the app.
  const allowed = [
    'applock.rs: App Lock пока поддерживается только на macOS и Windows',
    'applock.rs: Данные App Lock в Credential Manager повреждены',
    'applock.rs: разблокировать Fernruf',
    'auth.rs: SSH Agent отключён для этого хоста',
    'backup/transaction_windows.rs: Fernruf выполняет операцию SSH. Повторите восстановление из резервной копии.',
    'platform/openssh.rs: GetSystemDirectoryW не вернул системный каталог',
    'platform/openssh.rs: Исполняемый файл OpenSSH {name} изменился после проверки',
    'platform/openssh.rs: Не удалось определить идентичность OpenSSH {name}: {error}',
    'platform/openssh.rs: Не удалось открыть OpenSSH {name}: {error}',
    'platform/openssh.rs: Не удалось получить данные подписи OpenSSH',
    'platform/openssh.rs: Не удалось получить сертификат подписанта OpenSSH',
    'platform/openssh.rs: Не удалось проверить каталог OpenSSH: {error}',
    'platform/openssh.rs: Не удалось прочитать имя подписанта OpenSSH',
    'platform/openssh.rs: Неожиданный издатель OpenSSH {name}: {display} / {organization}',
    'platform/openssh.rs: Неподдерживаемая программа OpenSSH: {name}',
    'platform/openssh.rs: Подпись OpenSSH {name} не прошла проверку ({}; {catalog})',
    'platform/openssh.rs: Путь OpenSSH {name} перенаправлен',
    'platform/openssh.rs: Системный OpenSSH {name} не найден: {error}',
    'platform/openssh.rs: Системный OpenSSH {name} не является обычным файлом',
    'platform/openssh.rs: Системный OpenSSH не найден: {error}',
    'platform/openssh.rs: Системный каталог OpenSSH перенаправлен или не является каталогом',
    'platform/openssh.rs: Системный каталог Windows не является абсолютным',
    'platform/openssh.rs: код WinVerifyTrust 0x{:08X}',
    'platform/openssh.rs: некорректная длина хэша каталога',
    'platform/openssh.rs: некорректное имя файла',
    'platform/openssh.rs: открытие файла: {error}',
    'platform/openssh.rs: файл не найден в системном каталоге подписей',
    'platform/paths.rs: {DATA_DIR_VAR}: не каталог',
    'platform/windows/file.rs: Небезопасный файл локальных данных: {reason}',
    'platform/windows/instance.rs: Не удалось создать межпроцессную блокировку App Lock: {error}',
    'platform/windows/instance.rs: Операция App Lock уже выполняется другим экземпляром',
    'sftp/filesystem/windows.rs: Владелец временного файла не совпадает с текущим пользователем',
    'sftp/filesystem/windows.rs: Владелец целевого файла не совпадает с текущим пользователем',
    'sftp/filesystem/windows.rs: Исходный файл ещё открыт: {error}',
    'sftp/filesystem/windows.rs: Исходный файл занят: {error}',
    'sftp/filesystem/windows.rs: Исходный файл изменился до очистки',
    'sftp/filesystem/windows.rs: Не удалось сохранить права целевого файла',
    'sftp/filesystem/windows.rs: Цель изменилась после подтверждения',
    'sftp/mod.rs: Замена допускается только для обычных файлов',
    'sftp/mod.rs: Назначение изменилось. Выберите свободное имя.',
    'sftp/rename.rs: {cause}. Проверьте {dst}. Прежний файл в {held}: {e}',
    'sftp/rename.rs: Для безопасной замены требуются расширения OpenSSH hardlink и posix-rename',
    'sftp/rename.rs: Конфликт имён резервирования',
    'sftp/rename.rs: Назначение изменилось',
    'sftp/rename.rs: Невозможно подтвердить приватность {dir}',
    'sftp/rename.rs: Переименовано. Прежний файл в {held}: {e}',
    'sftp/rename.rs: Переименовано. Проверьте {dir}: {e}',
    'sftp/rename.rs: После подтверждения назначение заменено другим файлом',
    'sftp/rename.rs: Проверьте {dst} и {held}: {e}',
    'sftp/rename.rs: Тип назначения изменился',
    'sftp/upload.rs: Восстановление SFTP не завершено. Проверьте назначение и хранилище ключей.',
    'sync/mod.rs: Нет имени SSH-сервера',
  ];
  const known = literal => Object.keys(backendSources).some(text => matches(literal, text))
    || backendTemplates.some(([template]) => template === literal);
  const missing = [...new Set(literals
    .filter(([, literal]) => /[А-Яа-яЁё]/.test(literal) && !known(literal))
    .map(([name, literal]) => `${name}: ${literal}`))];
  assert.deepEqual(missing.sort(), [...allowed].sort());
});

test('backend messages with parameters are recognised and keep their values', () => {
  assert.deepEqual(matchBackend('Приложение заблокировано'), { key: 'backend.locked', params: {} });
  assert.deepEqual(matchBackend('  No active terminal '), { key: 'backend.noTerminal', params: {} });
  assert.deepEqual(matchBackend('Неверный PIN. Следующая попытка через 5 с'),
    { key: 'backend.pinRetry', params: { detail: '5', detail2: undefined } });
  assert.deepEqual(matchBackend('Требуется подтверждение перезаписи: /tmp/config'),
    { key: 'backend.bOverwriteRequired', params: { detail: '/tmp/config', detail2: undefined } });
  assert.deepEqual(matchBackend('Нет прав. Изменения откатаны'),
    { key: 'backend.bRolledBack', params: { detail: 'Нет прав', detail2: undefined } });
  assert.deepEqual(matchBackend('Зарезервированное имя Windows: "CON"'),
    { key: 'backend.winReserved', params: { detail: '"CON"', detail2: undefined } });
  assert.deepEqual(matchBackend('Запись log.txt на смещении 512: disk full'),
    { key: 'backend.sftpWriteOffset', params: { detail: 'log.txt', detail2: '512', detail3: 'disk full' } });
  const recovery = matchBackend('Требуется проверка /tmp/sftp; ключ отката service/id: lost connection');
  assert.equal(recovery.key, 'backend.sftpUndoRequired');
  assert.deepEqual(recovery.params, { detail: '/tmp/sftp', detail2: 'service', detail3: 'id', detail4: 'lost connection' });
  assert.deepEqual(matchBackend('Touch ID недоступен'), { key: 'backend.touchMissing', params: {} });
  assert.deepEqual(matchBackend('Touch ID недоступен: LAError -128'),
    { key: 'backend.touchUnavailable', params: { detail: 'LAError -128', detail2: undefined } });
  // OpenSSH and system errors pass through untouched.
  assert.equal(matchBackend('ssh: connect to host example.com port 22: Operation timed out'), null);
  assert.equal(matchBackend('Не удалось записать'), null);
});

test('lock timeouts pick a plural form of the interface language', () => {
  assert.deepEqual(lockTimeouts.map(timeoutForm), [
    { key: 'applock.minute', n: 1 },
    { key: 'applock.minutesMany', n: 5 },
    { key: 'applock.minutesMany', n: 10 },
    { key: 'applock.minutesMany', n: 15 },
    { key: 'applock.minutesMany', n: 30 }
  ]);
  assert.deepEqual(timeoutForm(30), { key: 'applock.seconds', n: 30 });
  assert.deepEqual(timeoutForm(120), { key: 'applock.minutesFew', n: 2 });
  assert.deepEqual(timeoutForm(90), { key: 'applock.seconds', n: 90 });
});
