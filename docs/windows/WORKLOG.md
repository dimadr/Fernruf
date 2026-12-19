# Fernruf Windows Stage 0–1 — полный журнал работ

Дата работы: 2026-12-07 — 2026-12-19
Последнее обновление: 2026-12-19 (UTC+3)
Ветка: `windows-foundation`
База: `1f0db3b` (0.8.2); поверх — merge upstream `v0.8.5` (`fe9c5ac`)
Коммиты Stage 0: `00d1f69`, `cf7a22d`
Worktree: `/Volumes/WORK1/Development/Windows`
Windows-клон: `D:\Development\Fernruf`
NTFS temp/DACL: `E:\Development\Fernruf\tmp` (по разрешению владельца)
Нативный стенд: `ssh 102`, Windows 11 Pro `10.0.26300` x64, пользователь
`dimadr`, компьютер `DMITRY`, русская локаль.

Этот файл — единый журнал: что делали, какие были ошибки, как их нашли,
что именно исправлено, какие тесты прошли, что осталось непроверенным и
какие ограничения соблюдались. Он дополняет `HANDOFF.md` и `BUILD.md`, но
хранит больше исторического контекста.

---

## 0. Кратко

Stage 0 lab `lab/conpty-job` доведён до нативного зелёного состояния на
Windows 11 x64:

- 9/9 unit-тестов;
- 8/8 integration-тестов;
- `cargo fmt --all -- --check` — чисто;
- `cargo clippy --locked --all-targets -- -D warnings` — чисто;
- smoke-run: `strategy=AttributeJobList`, `in_job=true`,
  `degraded=false`, `active_processes=0`, `errors=[]`;
- HANDLE не растут: `before=103 after=103` на шести сессиях.

Продукт портируется: Stage 1.1 (SecureFs, system OpenSSH paths) и Stage 1.2
(ConPTY + Job Object) завершены и проверены нативно; актуальный статус и
открытые блокеры — в разделе «Stage 1 — Current Status». Push, tag,
release и GitHub Actions не выполнялись.

---

## Stage 1 — Current Status

Обновлено 2026-12-15. Ветка включает upstream 0.8.5 (`91e2deb`) и
Windows SFTP/восстановление (§19, §25). Sync и App Lock портированы
(`02c8e09`); полный Rust-набор в обычном интерактивном сеансе — 132 passed,
0 failed, 2 ignored. Регрессия SSH 0.8.5 (`LockFileEx`) исправлена в
`49410ca`; GUI подтвердил подключение — §22. FR-011/FR-012 сняты на
реальном `ssh.exe` — §26.
Ветка: `windows-foundation`. macOS-ветка не изменяется.

| Этап | Статус | Результат |
| --- | --- | --- |
| 1.1 `local::private_file` + `window_geometry` | завершён | Windows-safe `SecureFs`: private DACL, отказ от reparse/hardlink, атомарная замена `window.json`; нативные тесты зелёные |
| 1.2 `terminal.rs` / ConPTY + Job | завершён | `platform/windows/conpty`: ConPTY + управляемый Job Object, bounded close, `degraded`; `terminal.rs` разделён по `cfg`; `portable-pty` остался только Unix-веткой; 55/55 native |
| 1.3 Портирование модулей | завершён | Windows SFTP 5 passed + 1 ignored, `backup::` 20/20, `host_setup`/`workspace_snapshot`/`sync` портированы; восстановление backup после аварии остаётся отдельным пунктом |
| 1.4 `applock` | завершён 14.12 | Windows Credential Manager; при повышенном токене `CRED_PERSIST_LOCAL_MACHINE` возвращает `0x80070520`, приложение работает per-user |
| 1.5 FR-011/FR-012 | завершён 15.12 | ConPTY-тест пароля (без эха, resize) и матрица слов Windows OpenSSH на реальном `ssh.exe` 9.5p2, см. §26 |
| 1.6 Tauri/WebView2/NSIS | в работе | portable `Fernruf.exe` и NSIS `Fernruf_0.8.5_x64-setup.exe` собраны (§27); установка/удаление не проверялись — per-user NSIS пишет в профиль на `C:`, нужно разрешение владельца |

### Выполнено

- Stage 0 закрыт на `71db8cd`; Stage 1 разрешён.
- `platform/windows/file.rs`: создание файла с protected DACL только для
  текущего пользователя, `FILE_FLAG_OPEN_REPARSE_POINT`, отказ от reparse
  point, каталога и hard link, проверка владельца, восстановление DACL и
  повторная проверка, `write_atomic` через приватный временный файл и
  `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`.
- `local::private_file` и `local::write_private_atomic` делегируют в
  `platform/windows/file.rs`; `window_geometry::write` пишет атомарно.
- `local::open` создаёт главный файл БД с приватным DACL и проверяет
  `-wal`/`-shm`/`-journal` после включения WAL.
- `win_error` сохраняет `ErrorKind::NotFound`, поэтому отсутствующий sidecar
  не считается ошибкой, а реальный отказ DACL — считается.
- `platform/openssh.rs`: абсолютный путь к системному OpenSSH
  (`%SystemRoot%\System32\OpenSSH\*.exe` на Windows, `/usr/bin/*` на Unix),
  без поиска по пользовательскому `PATH`; подключён в `ssh_config`,
  `ssh_runner`, `auth`, `terminal`.
- `platform/paths.rs`: домашний каталог OpenSSH — `USERPROFILE` на Windows,
  `HOME` на Unix; `ssh_aliases` больше не требует `HOME` в Windows.
- `auth::ssh_unlock` и `ssh_unlock_keys` на Windows возвращают явную ошибку
  «ssh-agent недоступен», не пытаясь запустить Unix askpass.

#### Stage 1.2 — ConPTY и Job Object

- Перенесены проверенные в `lab/conpty-job` примитивы в продуктовый
  `src-tauri/src/platform/windows/conpty/`: `mod.rs`, `session.rs`,
  `job.rs`, `io.rs`, `handles.rs`, `cmdline.rs` и `tests.rs`.
- `ConPty::spawn`: проверка размера, создание Job до процесса, два
  синхронных `CreatePipe`, `CreatePseudoConsole`, `CreateProcessW` с
  `EXTENDED_STARTUPINFO_PRESENT`; ConPTY-концы труб закрываются сразу после
  создания процесса, как требует Microsoft.
- Основной путь вложения — `PROC_THREAD_ATTRIBUTE_JOB_LIST`; резервный
  `SuspendedAssign` разрешён только при реальной неподдержке атрибута:
  `CREATE_SUSPENDED` → `AssignProcessToJobObject` → `IsProcessInJob` →
  `ResumeThread`. При любой ошибке назначения процесс завершается до
  `ResumeThread`, а не продолжает работу вне Job.
- Job Object: `KILL_ON_JOB_CLOSE` остаётся страховкой, явный
  `TerminateJobObject` — основной путь завершения дерева; completion port
  считает новые/завершённые/аномальные процессы, но authoritative-состояние
  берётся из `QueryInformationJobObject`.
- `shutdown` ограничен дедлайном: завершение Job, ожидание пустого дерева,
  закрытие pseudoconsole, остановка writer и чтение reader. Если корневой
  процесс уже вышел и Job пуст, принудительное завершение не выполняется —
  это сохраняет естественный exit code. Любой невыполненный шаг даёт
  `degraded=true` и `errors`, а не бесконечное ожидание.
- `ClosePseudoConsole` выполняется на отдельном потоке с дедлайном; reader и
  writer имеют собственные потоки, `CancelSynchronousIo` и bounded join.
  Читатель складывает данные в неограниченный канал, который pump постоянно
  осушает, поэтому закрытие не может заклинить на полной трубе.
- `terminal.rs` разделён по `cfg`:
  - Windows `Session` хранит `Arc<ConPty>`; `signal` вызывает
    `TerminateJobObject`, `resize` — `ResizePseudoConsole`;
  - `pump_windows` опрашивает handle процесса, потому что выходной канал
    ConPTY остаётся открытым после выхода shell; перед выходом даётся
    короткий grace-период на последние байты, затем отправляется `Exit`;
  - `start_windows`, `spawn_windows` и Windows-ветки `terminal_open`/
    `terminal_write`/`terminal_resize` подключены к продукту;
  - локальный shell выбирается как PowerShell 7 из `ProgramFiles`, затем
    Windows PowerShell 5.1, затем `cmd.exe`; SSH идёт через системный
    OpenSSH из `System32`, cwd — `USERPROFILE`, `TERM=xterm-256color`;
  - macOS-ветка `portable-pty` не менялась; зависимость `portable-pty`
    перенесена в `cfg(unix)`.
- Новые нативные тесты `platform/windows/conpty/tests.rs`: вывод и exit code
  `cmd.exe`, чистое закрытие (`degraded=false`), резервный
  `SuspendedAssign`, запись/`resize`/выход, завершение дерева из `cmd.exe` и
  `ping`.
- Stage 1.2 закоммичен: `4f5f2a9`
  (`feat(windows): run terminals on ConPTY with a managed Job`).
  Windows-клон `D:\Development\Fernruf` переведён на этот коммит
  fast-forward; bundle `D:\Development\fernruf-windows-foundation.bundle`
  обновлён, старая копия сохранена в
  `D:\Development\tmp\fernruf-windows-foundation.bundle.20261209.bak`.


### Stage 1.3 — прогресс (backup и host_setup закоммичены)

- `backup.rs` портирован на Windows:
  - `home()` использует `platform::paths::home_dir()` (`USERPROFILE`);
  - `open_nofollow` → `platform::windows::file::open_readonly_nofollow`
    (reparse/каталог отклоняются, приватный DACL не требуется — архив может
    лежать в обычном каталоге пользователя);
  - `create_temp` на Windows → `private_file_new` (`CREATE_NEW` + protected
    DACL), так что staged-файл нельзя подменить существующим;
  - `replace_temp`: на Windows перед `MoveFileExW(REPLACE_EXISTING |
    WRITE_THROUGH)` цель перепроверяется `open_readonly_nofollow`
    (reparse point отклоняется), на Unix остался `fs::rename`;
  - `ensure_parent` на Windows: `is_reparse_point` (учитывает junction, в
    отличие от `std` `is_symlink`) + `create_private_dir`;
  - `output_path` на Windows не канонизирует (без `\\?\`-префикса в UI);
  - режим-проверки тестов оставлены Unix, на Windows файлы перепроверяются
    через `private_file`; symlink-тест работает через
    `std::os::windows::fs::symlink_file/symlink_dir`.
- **Найден и исправлен реальный дефект безопасности:** приватный DACL
  каталога без ACE-флагов наследования делал всех детей (включая файлы
  `ssh-keygen`) недоступными — `SetSecurityInfo` распространяет наследуемые
  ACE на существующих детей, а без флагов дети получают пустой DACL.
  Теперь каталоги получают ACE c `OBJECT_INHERIT | CONTAINER_INHERIT`
  (`AclStorage::private_for(user, inherit)`), файлы — без флагов;
  `dacl_is_private` для каталогов требует флаги наследования.
- `lifecycle`/`applock`: ревокация/дренаж/очистка `backup::Backup` больше не
  Unix-only; в `lib.rs` команды backup зарегистрированы на Windows; временный
  `#[cfg(windows)] mod sync { crypto; model }` шим до портирования `sync`.
- Нативные проверки Windows (NTFS `TEMP`): `backup::tests` — **17 passed,
  0 failed** (после фикса наследования; до него 14/17, 3 падали с access
  denied). Полный прогон `--lib` не запускался (отклонён), сделан только
  `backup::`; полный suite — первый пункт следующей сессии.
- Логи: `.build/s13-backup-tests3.txt`, `.build/s13-check7.txt`,
  `.build/s13-dirchild.txt` (репродукция дефекта наследования).

#### Stage 1.3 — host_setup и trust capture

- `host_setup.rs` портирован на Windows (коммит `507ab15`):
  - `home()` → `platform::paths::home_dir()` (`USERPROFILE`);
  - `.ssh` создаётся/проверяется через `is_reparse_point` и
    `create_private_dir` (protected DACL, отказ от junction/symlink);
  - чтение `config`: `open_readonly_nofollow`, `file_identity` (volume serial
    + 64-bit file index вместо `dev/ino`), reparse point отклоняется;
  - `write_config_file` → `private_file_new`; публикация — `replace_file`
    (`MoveFileExW(REPLACE_EXISTING | WRITE_THROUGH)`) после повторной
    проверки снимка; guard-файл блокируется `LockFileEx`
    (`LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY`);
  - `answer_prompts` на Windows использует продуктный ConPTY + Job с тем же
    протоколом ответов на passphrase; `ssh-keygen`/`ssh-add` берутся только
    из `platform::openssh::program`;
  - `agent_available()` на Windows возвращает `false` (ssh-agent отключён);
  - имя пользователя — `USERNAME`.
- `host_setup/tofu.rs`:
  - все вызовы `ssh`/`ssh-keygen` идут через `program()`;
  - `GlobalKnownHostsFile` использует `NUL` вместо `/dev/null`;
  - временный capture-каталог создаётся `create_private_dir`;
  - `known_hosts` открывается через `private_file`/`private_file_new`
    (reparse/hardlink/owner/DACL проверяются SecureFs) и блокируется
    `LockFileEx`.
- `host_setup` включён на Windows: `mod host_setup` без `cfg(unix)`,
  команды `ssh_keys`, `ssh_key_generate`, `ssh_public_key`,
  `ssh_host_preview/save/test/accept/remove` зарегистрированы на обеих
  платформах (коммит `1734958`). До этого порт существовал, но не
  компилировался в Windows-сборке — проверка это выявила.
- `platform/windows/file.rs`: добавлены `file_identity` и
  `lock_exclusive_nonblock`.
- Тесты `host_setup` и `tofu` остаются Unix-only: они используют
  POSIX-инструменты (`/usr/bin/nc`, `/bin/cat`, shell-скрипты, `id -un`) и
  проверки mode/uid.
- Добавлен Windows-набор `#[cfg(all(test, windows))] mod windows_tests`:
  - `save_remove_and_backup_work_on_windows` — сохранение/повтор/удаление
    конфига, backup, проверка файла через `private_file` (проходит);
  - `ssh_dir_rejects_a_junction` — `.ssh`-junction отклоняется (проходит);
  - `keygen_receives_the_passphrase_over_conpty` — реальный `ssh-keygen`
    через продуктный ConPTY: ключ создаётся с паролем, `ssh-keygen -y -P`
    подтверждает ключевой материал, неверный пароль отклоняется.
- **Найден реальный дефект ConPTY-пути:** Windows `ssh-keygen` печатает
  приглашение как `...passphrase):\x1b[1C...`, без пробела после двоеточия
  (ConPTY заменяет его cursor-forward). Старое условие `ends_with(": ")`
  никогда не срабатывало, и генерация ключа висела до 30-секундного
  таймаута. Теперь распознаётся `": "`, `":"` в конце чанка и `":\x1b"`
  (коммиты `dc6e866`, `c5603da`). `ssh-keygen -y` на Windows также печатает
  комментарий, поэтому тест сравнивает первые два поля ключа (`4dd5c61`).
- На Windows пройдены `cargo check --locked --lib` и полный
  `cargo test --locked --lib`: **83 passed, 0 failed** (74.25 s), лог
  `D:\Development\Fernruf\.build\s13-lib-tests5.txt`, в том числе
  `host_setup::windows_tests` 3/3: сохранение/удаление конфига с backup,
  отказ от `.ssh`-junction, генерация ключа с passphrase через ConPTY и
  проверка ключевого материала.
  Важно: тесты нужно запускать с NTFS-темпом
  (`TEMP=TMP=C:\Users\dimadr\AppData\Local\Temp`); на exFAT
  (`D:\Development\tmp`) SecureFs корректно отказывает с
  `DACL is not private`, и 14 тестов падают. Это не дефект кода, а среда
  прогона.

#### Stage 1.6 — release-сборка и проверка запуска

- Release-сборка Windows:
  `cargo build --release --locked --features tauri/custom-protocol`
  (полная сборка 13m55s, инкрементальная — 2m42s). Без фичи
  `custom-protocol` `tauri-build` определяет `cfg(dev)`, и бинарник
  пытается открыть `http://localhost:1420`, показывая пустой экран:
  `frontendDist` встроенного фронтенда не используется. Правильный
  продуктовый путь — Tauri CLI (`npm run tauri build`), который передаёт
  эту фичу автоматически; при прямой сборке её нужно указывать явно.
- Запуск из SSH-сессии (session 0) падает до создания окна:
  `Failed to setup app: ... WebView2 error: WindowsError(Error { code:
  HRESULT(0x80070578), message: "Недопустимый дескриптор окна." })`.
  Это ограничение окружения: у SSH-сервиса нет интерактивного рабочего
  стола. Запуск через Task Scheduler с `/it` в сессии пользователя
  (session 2) открывает окно; фронтенд загружается из встроенных ассетов.
- Проверено нативно: окно `Fernruf`, список хостов из SSH-конфига (17),
  карточки, Dashboard; снимок `.build/fernruf-screen4.png`.
- Portable-копия: `D:\Development\Fernruf.exe` (7 982 592 bytes) —
  самостоятельный exe, запуск именно из `D:\Development` проверен.
  WebView2 Runtime на стенде присутствует. NSIS-инсталлятор пока не
  собран: нужен Tauri CLI и `tauri build --bundles nsis`.
- **Версия:** upstream `main` — `e0cb904` «Release Fernruf 0.8.4 with safe
  SFTP upload replacement»; `windows-foundation` ответвлён от `1f0db3b`
  (0.8.2) и не содержит `258b6ab` (0.8.3) и `e0cb904` (0.8.4). Эти коммиты
  меняют `host_setup`, `backup`, `sftp`, `sync`, `ssh_config` и фронтенд,
  поэтому номер версии не подменяется: сначала нужна интеграция 0.8.4,
  затем портирование SFTP уже на актуальной базе.
- По указанию владельца на каждом шаге запускаются 3 нативных теста
  модуля; полный suite — только перед сборкой/релизом.

##### Исправление падения по кнопке SSH

- Сообщение владельца: при запуске `Fernruf.exe` мелькнули 7–8 окон, после
  нажатия кнопки в окне приложение упало.
- Журнал событий Windows: два падения `Fernruf.exe` 0.8.2
  (`C:\Users\dimadr\Videos\Fernruf.exe`) 10.12 в 21:43 с
  `0xC0000409` (Rust `panic=abort`), смещение `0x3f36b5`; WER-дампы
  `Fernruf.exe.2804.dmp` и `Fernruf.exe.4860.dmp` сохранены.
- В дампе найдена строка паники:
  `state() called before manage() for
  ssh_manager_lib::host_setup::tofu::Confirmations`.
  Причина: в `1734958` команды `host_setup` включили на Windows, но
  `app.manage(host_setup::Confirmations::default())` в `lib.rs` остался под
  `#[cfg(unix)]`. Кнопка SSH вызывает `ssh_host_test`, тот берёт
  `State<Confirmations>` — Tauri паникует, `panic=abort` завершает процесс.
- Исправление (`73b80c9`):
  - `Confirmations` регистрируется на обеих платформах;
  - `ssh_runner::spawn_piped` на Windows ставит `CREATE_NO_WINDOW`
    (`0x0800_0000`), поэтому дочерние `ssh.exe` больше не создают видимые
    консольные окна (те самые «мелькнувшие» окна).
- exe пересобран с `--features tauri/custom-protocol` и обновлён в
  `D:\Development\Fernruf.exe` (7 984 128 байт, 11.12 10:23).
- `host_setup::windows_tests` — 3/3 (лог `s16-crashfix-tests.txt`).
- **Не закрыто:** интерактивная проверка нажатия кнопки. Стенд
  перезагрузился в 08:30 и стоит на экране входа; интерактивной сессии нет,
  поэтому Task Scheduler с `/it` не запускает приложение. Повторить после
  входа пользователя в сессию.

##### Дефекты интерактивного теста и повторная сборка (11.12.2026)

После входа в сессию владелец проверил exe и сообщил о четырёх дефектах:
не добавляются 3-е/4-е окно; сервер из sidebar не перетаскивается в
workspace; список SSH-хостов не обновляется; остаются консольные окна.

В рабочем дереве:

- `terminal-panes.ts`: legacy-дерево конвертируется в фиксированную форму
  при первом добавлении окна; активная сессия остаётся снизу, остальные
  переходят в ряд. При числе сессий больше четырёх операция отказывается,
  чтобы ничего не потерять. `canAddWindow` для legacy считает сессии.
- `+page.svelte`: список серверов формируется только из SSH-конфига;
  убраны ручное добавление alias и слияние `prefs.manual`; добавлено
  `importServers(true)` на `focus`; `configuredWorkspaceTabs` скрывает
  сохранённую SSH-вкладку, если alias исчез из конфига.
- `ssh_config.rs` + `platform/windows/mod.rs`: `ssh -G` получает
  `CREATE_NO_WINDOW` через `platform::windows::no_window`.
- Тесты: JS `workspaces` + `split-terminals` + `drag-payload` — **25/25**;
  Windows `ssh_config::tests` — **6/6**; `svelte-check` — **0 ошибок**.
- Release-сборка: `cargo build --release --locked --features
  tauri/custom-protocol` из `src-tauri`, **успешно** за 5m 43s.
- Portable exe: `D:\Development\Fernruf.exe`, 7 982 080 байт, 11.12 15:21;
  предыдущая сборка — `D:\Development\Fernruf.exe.20261211-1023.bak`.

Код исправлений закоммичен: `e35cd25` (7 файлов); этот журнал — отдельный
docs-коммит.

##### Интерактивная проверка дефектов (12.12.2026)

Стенд: сессия 1, portable `D:\Development\Fernruf.exe` (11.12 15:21). Для
точного управления использовался WebView2 CDP (`--remote-debugging-port=9222`):
состояние читалось из `localStorage` (`fernruf.workspaces`), действия
выполнялись DOM-событиями, запуск и фокус — scheduled tasks в сессии 1.

- **Legacy-раскладка.** Во временный workspace внедрено произвольное
  x-дерево из двух панелей (две локальные вкладки). «+ Terminal» добавил
  третью вкладку и преобразовал дерево в фиксированную форму: сверху ряд
  из прежних сессий, снизу новая активная. Потерь сессий нет.
- **3-е и 4-е окно.** В обычном workspace «+ Terminal» довёл число окон до
  четырёх (2 → 3 → 4 вкладки); пятое добавление отклонено, осталось
  четыре. Дерево — фиксированная форма, вкладки не потеряны.
- **DnD сервера.** В legacy-workspace отправлен payload
  `application/x-fernruf-server` с реальным alias `178`; `dragover` и
  `drop` приняты, появилась третья вкладка (32), сообщения о лимите нет.
  Drop проходит `canAddWindow` и запускает проверку хоста; состояние
  восстановлено.
- **Список по фокусу.** В `%USERPROFILE%\.ssh\config` временно добавлен
  `Host zz-focus-probe`; после переключения фокуса на пробное окно и
  обратно хост появился в sidebar без перезапуска. Конфиг восстановлен
  побайтно (SHA-256 `F6A8…A171`), повторный фокус убрал хост из списка.
- **Консольные окна.** Watcher на `SetWinEventHook` в сессии 1 фиксировал
  появление окон `ConsoleWindowClass`/`CASCADIA_HOSTING_WINDOW_CLASS`.
  36 синхронных `ssh -G` из приложения (`ssh_host_details`, 3 раунда ×
  12 хостов) не дали ни одного окна. Парный контроль: GUI-exe без
  `CREATE_NO_WINDOW` при запуске `ssh -G` создал окно Windows Terminal в
  то же время; с `CreateNoWindow` — ни одного. Механизм исправления
  подтверждён.
- **JS-тесты на стенде.** `node --test tests/workspaces.test.mjs
  tests/split-terminals.test.mjs tests/drag-payload.test.mjs` — **25/25**
  (0.56 s), дополнительно к прогону на macOS.

### Нативные тесты

Ниже — срез Stage 1.2. Актуальный полный прогон Windows — **83/83** (см.
раздел Stage 1.3 выше).

12.12.2026 suite повторён с `TEMP`/`TMP` на NTFS
(`E:\Development\Fernruf\tmp`), чтобы DACL-тесты не скипались: **83/83**
за 69.33 s. Отдельно `platform::windows::file::tests -- --nocapture` —
**6/6**, без сообщений «skipping … filesystem does not store DACLs»;
видны реальные чтения `std read: Ok("old"/"new")`, `secure read: "new"`.
Том `E:` подтверждает «Preserves & Enforces ACL's».

Windows 11 Pro `10.0.26300`, Rust `1.100.1`, ветка `windows-foundation`,
финальная проверка после переноса коммита:

- `cargo check --locked --lib` — успешно.
- `cargo test --locked --lib` — **55 passed, 0 failed** (31.57 s).
- `platform::windows::conpty::cmdline::tests` — 7/7: кавычки, пробелы,
  обратные слэши, пустой аргумент, командная строка.
- `platform::windows::conpty::tests` — 4/4:
  - `cmd_output_exit_and_clean_close` — вывод `cmd.exe`, exit code 0,
    `tree_empty=true`, `active_processes=0`, pseudoconsole/reader/writer
    закрыты, `degraded=false`;
  - `suspended_fallback_also_runs_in_a_job` — тот же результат через
    `SuspendedAssign`;
  - `write_resize_and_exit` — ввод, два `resize`, `exit` 0,
    `degraded=false`;
  - `closing_terminates_the_whole_job` — в Job было не меньше двух процессов,
    после `TerminateJobObject` `active_processes=0`, `tree_empty=true`,
    `degraded=false`.
- `platform::windows::file::tests` — 4/4 на NTFS: создание/переоткрытие/
  атомарная замена, отказ каталогу, hard link и symlink.
- На exFAT (`D:`) ACL-тесты корректно пропускаются с сообщением
  `filesystem does not store DACLs`; продакшен в этом случае fail-closed.
- `platform::openssh::tests` — 4/4, включая `windows_ssh_binary_reports_a_version`
  (`OpenSSH_for_Windows_9.5p2`).
- `ssh_config::tests` — 6/6; сравнение с реальным `ssh -G` оставлено
  Unix-only: Windows OpenSSH отклоняет конфиг во `%TEMP%` из-за постороннего
  ACE в унаследованном ACL. **Это не исправление:** нативный `ssh -G`-тест с
  корректным private DACL остаётся незакрытой задачей Stage 1.
- `cargo clippy --locked --lib` — успешно; 16 старых предупреждений в
  `applock`, `auth`, `host_error`, `ssh_config`, `ssh_runner` и
  `terminal_open`, новых предупреждений в `conpty` нет.
- macOS-ветка после изменения `terminal.rs`: `cargo check --locked --lib`
  успешно; `cargo test --locked --lib` — **131 passed, 0 failed, 3 ignored**
  (40.57 s), в том числе `terminal::tests` 13/13. Это подтверждает, что
  Unix-путь `portable-pty` не сломан.

Форматирование всего продуктового дерева не запускалось: `cargo fmt --all`
даёт диффы в старых файлах, не относящихся к Stage 1. Новые файлы `conpty`
отформатированы; в `terminal.rs` сохранён исходный стиль неизменённых
участков.

### Оставшиеся блокеры

- **Открытая задача Stage 1:** вернуть нативный Windows-тест `ssh -G` на
  конфиге с корректным private DACL (не `%TEMP%` с чужим ACE). Unix-only
  сравнение не закрывает этот пункт; сейчас проверен только резолвер
  `System32\OpenSSH\ssh.exe` через `ssh -V`.
- Sync на Windows пока включает только `crypto` и `model`. Нужны проверка
  SQLite и файлов WAL/SHM на NTFS, подключение команд и тесты восстановления.
- Для backup остаются окно между проверкой версии и заменой, безопасный
  откат и журнал восстановления после аварии (§20).
- `applock.rs` — Windows stub без Credential Manager/Hello.
- NSIS-инсталлятор не собран; portable exe проверен.
- FR-011/FR-012 не проверены в runtime на Windows.
- `ssh-agent` остаётся `Stopped`/`Disabled`; включение не запрашивалось.

### Следующий шаг

- Проверить portable 0.8.5 на Windows в изолированном профиле.
- Продолжить §20, затем App Lock, ssh-agent и FR-011/FR-012.
- На модуль — 3–4 целевых теста. Полные наборы — перед финальной сборкой.
  Для NSIS проверить установку и удаление без изменения пользовательских данных.

---

## 1. Задача и ограничения

Цель Stage 0:

- начать Windows-версию Fernruf в отдельном worktree, не затрагивая
  macOS-ветку 0.8.3;
- определить границы платформенных адаптеров;
- доказать ConPTY + Job Object на реальном коде;
- подготовить OpenSSH-обнаружение и проверку агента;
- записать фактический результат, включая ошибки и ограничения.

Ограничения, которые соблюдались:

- Windows доступен только через существующий `ssh 102`; SSH-конфиг, ключи,
  WireGuard и firewall не менялись.
- Устанавливать инструменты, SDK, кэши, temp и build outputs только на `D:`.
  На `C:` ничего не устанавливалось.
- Не удалять, не перемещать и не перезаписывать чужие данные и программы.
  Удалялись только task-created temp/build artifacts.
- Не делать mass cleanup и рекурсивное удаление вне проекта.
- Не менять macOS-окружение и ветку `main`.
- Не делать push, merge, tag, release без разрешения.
- Stage 1 не начинать.
- Не передавать секреты (ключи, пароли, токены) моделям и сторонним сервисам.
- Репортить реальные результаты, включая провалы.

---

## 2. Стенд и доступ

`ssh 102` до Windows-машины работал. При каждом подключении OpenSSH печатал
предупреждение о post-quantum KEX; это не менялось и не подавлялось.

Что было на машине до начала работ:

- Windows 11 Pro, build `26300`, x64;
- пользователь `dimadr`, компьютер `DMITRY`;
- русская локаль UI;
- Git for Windows: `C:\Program Files\Git\cmd\git.exe`;
- Node.js;
- Visual Studio 18 Community `18.10.1`;
- MSVC toolsets `14.44`, `14.51`, `14.52`;
- Windows SDK `10.0.26100.0`;
- Rust/cargo/rustup отсутствовали;
- `D:\Development` и `D:\Development\Fernruf` отсутствовали.

`D:` — exFAT. Это важно: нет hardlink и нет ownership metadata, поэтому
Git требует `safe.directory` per command, а rustup не может ставить туда
инструменты.

---

## 3. Подготовка `D:`

### 3.1. Каталоги

Созданы только task-created каталоги:

```text
D:\Development
D:\Development\tools
D:\Development\tmp
D:\Development\Fernruf
```

### 3.2. Почему не rustup

`rustup-init.exe` был скачан и проверен по hash, но установка на exFAT
упала:

```text
could not create link ... rust-analyzer.exe: Неверная функция (os error 1)
```

Причина — rustup пытается создавать hardlink, а exFAT их не поддерживает.
После неудачи остался неиспользуемый task-created файл
`D:\Development\tools\cargo\bin\rustup.exe`; он не использовался.

### 3.3. Standalone Rust

Установлен standalone Rust `1.100.1` в:

```text
D:\Development\tools\rust
```

Проверка:

```text
rustc 1.100.1 (20ddd0171 2026-11-25)
binary: rustc
commit-hash: 20ddd01716a87c0fcf06ae4752d85a4abc15bcdf
commit-date: 2026-11-25
host: x86_64-pc-windows-msvc
release: 1.100.1
LLVM version: 23.1.5

cargo 1.100.1 (3acc79c0c 2026-11-05)
```

Рабочее окружение для всех команд:

```bat
set PATH=D:\Development\tools\rust\bin;%PATH%
set CARGO_HOME=D:\Development\tools\cargo-home
set TEMP=D:\Development\tmp
set TMP=D:\Development\tmp
```

### 3.4. exFAT и Cargo registry

При `cargo fetch`/`cargo check` Cargo не смог распаковать `hex v0.4.3`:

```text
failed to set mtime for ...\.cargo_vcs_info.json
Параметр задан неверно. (os error 87)
```

В архиве был файл с mtime `1970-01-01`; exFAT такой timestamp не принимает.
Это не ошибка crate и не ошибка Rust.

Обход: заранее скачать `.crate`-файлы из `Cargo.lock` и распаковать их
`tar.exe -xmf` (флаг `-m` не восстанавливает mtime), затем записать
Cargo-служебный `.cargo-ok` с содержимым `{"v":1}`. На стенде для этого
использовался локальный helper:

```text
D:\Development\tools\cargo-prep.ps1
```

Он не входит в репозиторий и является локальным обходом exFAT, а не
поддерживаемым API Cargo. На NTFS `CARGO_HOME` эта проблема не возникает.

### 3.5. Git на exFAT

Из-за отсутствия ownership metadata Git может считать каталог «dubious
ownership». Использовался per-command exception, без глобального изменения
конфига:

```bat
git -c safe.directory=D:/Development/Fernruf status
```

---

## 4. Перенос ветки на Windows

Ветка `windows-foundation` была собрана в bundle на macOS:

```text
/Volumes/WORK1/Development/Windows/.build/fernruf-windows-foundation.bundle
```

Bundle передан на Windows и клонирован в `D:\Development\Fernruf`.
`origin` — локальный bundle, не GitHub. После Stage 0 обновления bundle
пересоздавался, Windows-клон переводился на новый commit.

Проверено:

- HEAD `00d1f69`, затем `cf7a22d`;
- рабочее дерево чистое (кроме ignored build artifacts);
- продуктовая macOS-ветка не менялась.

---

## 5. Нативные тесты: путь от 2/8 до 8/8

Первый нативный прогон integration-тестов дал **2/8**. Дальше ошибки
разбирались по одной.

### 5.1. `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE`

Симптом: дочерний процесс завершался с кодом `0xC0000142`
(`STATUS_DLL_INIT_FAILED`).

Причина: для `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` параметр `lpValue` должен
быть **самим значением `HPCON`**, а не указателем на boxed-копию. В коде
передавался указатель на копию, и дочерний процесс не мог инициализировать
DLL.

Исправление:

```rust
// lpValue is the HPCON handle value itself.
let hpc_value = hpc.0 as *const c_void;
UpdateProcThreadAttribute(
    list,
    0,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
    Some(hpc_value),
    size_of::<HPCON>(),
    None,
    None,
);
```

Для `PROC_THREAD_ATTRIBUTE_JOB_LIST` форма другая: `lpValue` — указатель на
массив job-handle. Boxed-массив хранится в `AttributeList` до
`DeleteProcThreadAttributeList`.

После этого исправления integration-тесты дошли до 6/8.

### 5.2. Pipe-концы и `CreateProcessW`

Исходно pseudoconsole-side pipe-концы (`input_read`, `output_write`)
закрывались до `CreateProcessW`. Это ломало attach дочернего процесса к
ConPTY.

Исправление: закрывать их **после** успешного `CreateProcessW`, когда
pseudoconsole уже передал дочернему процесса свои концы. Комментарий в коде
фиксирует порядок.

### 5.3. `STARTF_USESTDHANDLES` с невалидными handle

Чтобы дочерний процесс не унаследовал перенаправленные stdio handles
родителя (логгера/демона), в `STARTUPINFOEXW` добавлено:

```rust
startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
```

Это не заменяет ConPTY, а не даёт child унаследовать чужие handles.
`bInheritHandles=false` в `CreateProcessW` сохраняется.

### 5.4. Локализованный `mode con`

Тесты проверяли размер консоли через `mode con` и искали `Columns:`/`120`.
На русской Windows это ненадёжно: вывод локализован, строки могут
разбиваться.

Добавлен отдельный helper:

```text
lab/conpty-job/src/bin/console_size.rs
```

Он вызывает `GetConsoleScreenBufferInfo` и печатает стабильный маркер:

```text
CONSOLE_SIZE buffer=... window=... CONSOLE_SIZE_END
```

Тесты ищут `120x40` в этом выводе, не завися от языка Windows.

### 5.5. Потеря данных в `read_until`

`read_until` сначала искал маркер, делал `truncate(position + needle.len())`
и возвращал результат. Если в том же chunk после маркера уже пришли байты
следующей строки, они **терялись**. На resize-тестах это проявлялось так:
маркер `console_size` находился, а хвост `buffer=... window=...` пропадал.

Исправление: в `Session` добавлен `pending: RefCell<Vec<u8>>`.

- `read_until` начинает с `pending`;
- при нахождении маркера хвост после маркера остаётся в `pending`;
- при timeout/disconnect накопленные байты тоже сохраняются в `pending`;
- `read_available` сначала отдаёт `pending`;
- `close` учитывает `pending.len()` в `drained_bytes`;
- добавлены два unit-теста на `take_through_marker`.

Это не косметика: без pending-буфера следующий `read_until` мог не увидеть
начало строки, и тест падал по реальной причине.

### 5.6. Clippy

После нативных прогонов `cargo clippy -- -D warnings` нашёл
`collapsible_if` в `cancel_thread` (`src/win/io.rs`). Исправлено на
`if let ... && let ...`, поведение не менялось.

### 5.7. Аудит fail-closed путей Job

При отдельном аудите пяти рисков найден ещё один дефект:

- если `IsProcessInJob` возвращала **ошибку** (а не `false`), в путях
  `AttributeJobList` и `SuspendedAssign` управление возвращалось через `?`
  без `TerminateProcess`;
- fallback не проверял, что `ResumeThread` снял именно одну приостановку
  (`previous == 1`).

Исправление:

```rust
fn process_in_job_or_terminate(process: HANDLE, job: HANDLE) -> Result<bool> {
    match process_in_job(process, job) {
        Ok(attached) => Ok(attached),
        Err(error) => {
            unsafe {
                let _ = TerminateProcess(process, 1);
            }
            Err(error)
        }
    }
}
```

и в fallback:

```rust
let previous = unsafe { ResumeThread(thread.get()) };
if previous == u32::MAX {
    // terminate, return ResumeThread error
}
if previous != 1 {
    // terminate: 0 means the child may have run before assignment,
    // >1 means it is still suspended
}
```

Атомарный путь через `PROC_THREAD_ATTRIBUTE_JOB_LIST`, `KILL_ON_JOB_CLOSE` и
bounded-close при этом не переписывались.

---

## 6. Финальные нативные результаты

### 6.1. Lab

Команды:

```bat
cd /d D:\Development\Fernruf\lab\conpty-job
set PATH=D:\Development\tools\rust\bin;%PATH%
set CARGO_HOME=D:\Development\tools\cargo-home
set TEMP=D:\Development\tmp
set TMP=D:\Development\tmp
cargo test --locked -- --nocapture --test-threads=1
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all -- --check
cargo run --locked --bin fernruf-conpty-poc
```

Результат:

```text
9 unit tests passed
8 integration tests passed, 0 failed
handle_count_is_stable_across_sessions: before=103 after=103
integration suite: finished in 4.06s

cargo clippy --locked --all-targets -- -D warnings  exit 0
cargo fmt --all -- --check                          exit 0
```

Тесты:

| Тест | Что доказывает |
| --- | --- |
| `interactive_roundtrip_and_resize` | двусторонний ConPTY I/O и resize; child видит `120x40` |
| `descendant_process_is_in_the_job` | дочерний процесс `cmd.exe` остаётся в Job |
| `leader_exit_does_not_orphan_descendant` | дерево переживает выход лидера и всё равно завершается |
| `breakaway_is_denied` | `CREATE_BREAKAWAY_FROM_JOB` получает `ERROR_ACCESS_DENIED (5)` |
| `suspended_fallback_attaches_before_resume` | fallback назначает Job до resume |
| `close_is_bounded_with_a_running_child` | teardown укладывается в deadline |
| `handle_count_is_stable_across_sessions` | нет монотонного роста HANDLE на шести сессиях |
| `resize_is_visible_to_the_child` | размер виден child, а не только host |

Целевой прогон 5/5:

```text
descendant_process_is_in_the_job                 ok
leader_exit_does_not_orphan_descendant           ok
breakaway_is_denied                              ok
suspended_fallback_attaches_before_resume        ok
close_is_bounded_with_a_running_child            ok
```

### 6.2. Smoke-run

```text
shell: C:\WINDOWS\system32\WindowsPowerShell\v1.0\powershell.exe ["-NoLogo"]
pid=8760 strategy=AttributeJobList in_job=true
POC_MAIN_OK
POC_RESIZED

CloseReport {
    job_terminate_ok: true,
    job_empty: true,
    active_processes: 0,
    pseudo_console_closed: true,
    reader_joined: true,
    writer_joined: true,
    drained_bytes: 107,
    elapsed: 10.8751ms,
    degraded: false,
    job: JobSnapshot {
        new_processes: 1,
        exit_processes: 0,
        abnormal_exits: 0,
        active_zero_messages: 0,
        last_message: 6,
    },
    errors: [],
}
```

`exit=259` (`STILL_ACTIVE`) для живого shell — ожидаемое состояние, не
ошибка. PID и точные миллисекунды меняются от запуска к запуску.

---

## 7. Нативная проверка продукта

Команда:

```bat
cd /d D:\Development\Fernruf\src-tauri
set PATH=D:\Development\tools\rust\bin;%PATH%
set CARGO_HOME=D:\Development\tools\cargo-home
set CARGO_TARGET_DIR=D:\Development\Fernruf\.build\product-target
set TEMP=D:\Development\tmp
set TMP=D:\Development\tmp
cargo check --locked --lib
```

Зависимости, включая bundled SQLite, собрались нативно с MSVC. Product crate
упал с двумя ошибками:

```text
error[E0425]: cannot find function `private_file` in module `local`
  --> src\window_geometry.rs:57:27
  --> src\window_geometry.rs:64:27
note: found an item that was configured out
  --> src\local.rs:75:8
   | #[cfg(unix)]
   | pub fn private_file(path: &Path, create: bool) -> std::io::Result<std::fs::File>
```

Два warning'а:

```text
warning: unused import: `fs::File`            src\terminal.rs:4
warning: variable does not need to be mutable src\terminal.rs:393
```

Важная поправка: ранее по чтению кода предполагалось, что первым упадёт
`host_error.rs` из-за `host_setup::connection_failure`. Нативный check это
не подтвердил: `host_error.rs` компилируется, а первая ошибка —
`window_geometry.rs` / `local::private_file`.

Прежняя кросс-ошибка `libsqlite3-sys` (`stdlib.h file not found`) была
проблемой macOS clang при cross-compile, а не нативного MSVC. Нативно
bundled SQLite собрался.

---

## 8. OpenSSH probe

Скрипт запущен read-only как обычный пользователь:

```bat
cd /d D:\Development\Fernruf
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\windows\openssh-probe.ps1 -OutputPath D:\Development\tmp\openssh-probe.txt
```

Время отчёта: `2026-12-07T20:38:26+03:00`.

Основные факты:

| Параметр | Значение |
| --- | --- |
| `ssh.exe` | `C:\WINDOWS\System32\OpenSSH\ssh.exe`, 1 256 448 bytes |
| Версия | `OpenSSH_for_Windows_9.5p2, LibreSSL 3.8.2` |
| Product version | `OpenSSH_9.5p2 for Windows` |
| File version | `9.5.6.4` |
| SHA-256 | `98D447730047F5DF91373E852D057928A921C3D1E89938700AB656BA84B19DC8` |
| Authenticode | `Valid` |
| Signer | `CN=Microsoft Windows, O=Microsoft Corporation, L=Redmond, S=Washington, C=US` |
| Signer thumbprint | `667BBA1E1F478221AA65DE4F75187A751B03A453` |
| PATH | только `C:\WINDOWS\System32\OpenSSH\ssh.exe`; CWD-shadow отсутствует |
| `ssh-keygen.exe` | 861 184 bytes, 9.5p2, Valid, Microsoft |
| `ssh-add.exe` | 599 040 bytes, 9.5p2, Valid, Microsoft |
| `ssh-agent.exe` | 548 864 bytes, 9.5p2, Valid, Microsoft |
| Служба `ssh-agent` | `Stopped`, start type `Disabled` |
| Процесс агента | отсутствует |
| Named pipe | `openssh-ssh-agent` отсутствует |
| `SSH_AUTH_SOCK` | не задан (ожидаемо для Windows-агента) |
| `ssh-add -l` | `exit=2`, `Error connecting to agent: No such file or directory` |
| `.ssh` | `C:\Users\dimadr\.ssh`, owner `Dmitry\dimadr` |
| ACL `.ssh` | inherited FullControl: `NT AUTHORITY\СИСТЕМА`, `BUILTIN\Администраторы`, `Dmitry\dimadr` |
| Weak ACL | `none` для `.ssh`, `.ssh\config`, `.ssh\known_hosts` |
| `config` / `known_hosts` | 6 564 / 28 721 bytes, существуют |
| System-wide config | `C:\ProgramData\ssh\ssh_config` и `ssh_config.d` отсутствуют |
| `SSH_ASKPASS`, `DISPLAY`, `GIT_SSH`, `GIT_SSH_COMMAND` | не заданы |

Скрипт не читал приватные ключи, не печатал ключевой материал агента и не
менял службу, ACL, конфиг или переменные. Агент намеренно не включался.

В ходе проверки исправлено представление `ssh -V` и `ssh-add -l` в
PowerShell 5.1: native stderr больше не превращается в
`NativeCommandError`, версия и код выхода читаются как текст. Для этого
вызовы идут через `cmd.exe /d /c ... 2>&1`.

Что это значит для продукта:

- системный путь и подпись можно считать проверенными на этой машине;
- `ssh -V` пишет в stderr, его нужно читать как данные, а не как сбой
  PowerShell;
- агент выключен; Fernruf должен различать stopped/disabled/running/empty и
  не запускать службу сам;
- `.ssh` ACL выглядят приемлемо, но это не доказывает, что `ssh.exe` примет
  ключ; и это не отменяет явную DACL для файлов, которые создаёт Fernruf;
- FR-011/FR-012 runtime-сценарии ещё не проверены.

---

## 9. Аудит пяти рисков

### 9.1. Race между `CreateProcessW` и Job

Вердикт: **окна нет** в предпочтительном пути.

`PROC_THREAD_ATTRIBUTE_JOB_LIST` добавляется в attribute list до
`CreateProcessW`; ядро применяет Job до первой инструкции дочернего
процесса. `bInheritHandles=false`; массив job-handle и attribute list живут
до конца `CreateProcessW`. После создания вызывается `IsProcessInJob` для
проверки.

Нативно:

- `descendant_process_is_in_the_job` — `active >= 2`;
- `breakaway_is_denied` — `code=5`.

### 9.2. Fallback

Вердикт: **безопасен** после добавления проверки `previous == 1`.

`CREATE_SUSPENDED` → `AssignProcessToJobObject` → `IsProcessInJob` →
`ResumeThread`. Любая ошибка до resume завершает процесс; resume не
выполняется. `ResumeThread` должен вернуть previous suspend count `1`.

Нативно: `suspended_fallback_attaches_before_resume` проходит:
`strategy=SuspendedAssign`, `in_job=true`, shell отвечает только после
resume.

### 9.3. Завершение при ошибке назначения

Вердикт: **был пробел, исправлен**.

Завершают процесс:

- ошибка `AssignProcessToJobObject`;
- `IsProcessInJob == false`;
- ошибка `IsProcessInJob` (новый `process_in_job_or_terminate`);
- ошибка `ResumeThread`;
- `previous != 1`.

### 9.4. `KILL_ON_JOB_CLOSE` и дерево

Вердикт: **ок**.

`Job::new` выставляет `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Основной путь
завершения — `TerminateJobObject` + `wait_empty` по `ActiveProcesses`;
`Drop` повторно завершает Job. Breakaway-флаги не выставляются.

Нативно: `leader_exit_does_not_orphan_descendant`,
`descendant_process_is_in_the_job`, `breakaway_is_denied`; в `CloseReport`
`active_processes=0`.

Отдельный тест, который закрывает последний Job-handle без
`TerminateJobObject` и полагается только на `KILL_ON_JOB_CLOSE`, не
добавлялся: это потребовало бы обхода текущего API. Флаг выставлен и
является backstop, но основная гарантия дерева — явный
`TerminateJobObject`.

### 9.5. Зависание `ClosePseudoConsole`

Вердикт: **ок**.

`ClosePseudoConsole` выполняется на отдельном потоке с deadline. Reader
продолжает дренировать output. При timeout отчёт помечается `degraded`, а
вызывающая сторона не блокируется навсегда; `Inner::drop` использует
detached close.

Нативно: `close_is_bounded_with_a_running_child` проходит; smoke-run
`degraded=false`. Искусственное зависание `ClosePseudoConsole` не
инжектировалось — проверен нормальный путь и структурная bounded-схема.

---

## 10. Что изменено в коде

| Файл | Изменение |
| --- | --- |
| `lab/conpty-job/src/win/session.rs` | `HPCON` как значение атрибута; закрытие pipe после `CreateProcessW`; `STARTF_USESTDHANDLES`; pending-buffer в `read_until`; fail-closed проверка Job; `ResumeThread previous == 1` |
| `lab/conpty-job/src/win/io.rs` | clippy: `collapsible_if` без изменения поведения |
| `lab/conpty-job/tests/poc.rs` | `console_size` helper; отказ от локализованного `mode con` |
| `lab/conpty-job/src/bin/console_size.rs` | новый helper через `GetConsoleScreenBufferInfo` |
| `scripts/windows/openssh-probe.ps1` | `ssh -V`/`ssh-add -l` через `cmd.exe`, чтобы PowerShell 5.1 не делал error record из stderr |
| `docs/windows/HANDOFF.md` | нативные результаты, §5.6 аудит, блокеры |
| `docs/windows/BUILD.md` | нативная сборка, exFAT workaround, product check, troubleshooting |
| `docs/windows/openssh.md` | native findings probe |
| `.gitignore` | `/lab/conpty-job/target/` |

Временный `lab/conpty-job/tests/diag.rs` использовался для диагностики и
удалён; в коммит не входит.

---

## 11. Коммиты и состояние

```text
00d1f69 feat(windows): add ConPTY and Job Object foundation PoC
cf7a22d fix(windows): harden ConPTY job attachment and native validation
```

`cf7a22d` включает:

- исправления, найденные нативно;
- pending-buffer;
- locale-independent console helper;
- fail-closed аудит;
- документацию и probe.

Windows-клон `D:\Development\Fernruf` переведён на `cf7a22d`; рабочее дерево
чистое. `origin` — локальный bundle, не GitHub.

Push, merge, tag, release и GitHub Actions не выполнялись.

---

## 12. Что не проверено и что блокирует

### 12.1. Продуктовые блокеры

1. `window_geometry.rs` вызывает Unix-only `local::private_file`. Нужен
   Windows-безопасный файл: private DACL, отказ от reparse/симлинков,
   атомарная замена, либо платформенный адаптер.
2. `backup`, `host_setup`, `sftp`, `sync`, `workspace_snapshot` — под
   `#[cfg(unix)]`; на Windows их команды отсутствуют.
3. `terminal.rs` всё ещё на `portable-pty`; ConPTY/Job из lab не подключены
   к продукту.
4. `applock.rs` — заглушка `PlatformStore` вне macOS; Windows Credential
   Manager/Hello не реализованы.
5. Tauri/WebView2/NSIS, иконки, ресурсы и installer не проверялись.
6. OpenSSH-агент выключен; FR-011/FR-012 и key-agent сценарии не проверены.
7. Среда exFAT: rustup hardlink и Cargo mtime `os error 87`; нужен standalone
   Rust или NTFS.

### 12.2. Что не проверено в runtime

- FR-011: реальный password prompt в ConPTY, эхо, Backspace, resize.
- FR-012: матрица refused/timeout/DNS/auth/hostkey на Windows `ssh.exe`.
- `ssh -G` и фактическая приёмка всех аргументов 9.5p2.
- `ssh-add -c` / `-t`, running/empty agent, persistence после reboot/logon.
- ProxyJump/ProxyCommand hijack и quoting.
- `ssh -G`, `Include`/`Match`, CRLF в `known_hosts`.
- Приёмка приватного ключа с Windows ACL реальным `ssh.exe`.
- `ClosePseudoConsole` на других сборках Windows 11 (проверена 26300).
- Длительный soak (HANDLE-тест покрывает шесть сессий, не часы).
- Антивирус/медленная машина.
- Принудительный отказ `IsProcessInJob`/`ResumeThread` и искусственное
  зависание `ClosePseudoConsole` (см. ограничения аудита).

---

## 13. Следующие шаги (Stage 1, не начат)

1. Исправить `window_geometry.rs`/`local::private_file`: Windows-safe файл с
   private DACL и отказом от reparse; повторить native `cargo check --lib`.
2. Вынести общие FR-011/FR-012 helpers из `host_setup` в platform-neutral
   код; снять матрицу ошибок на реальном `ssh.exe`.
3. Заменить `portable-pty` в `terminal.rs` на `PtySystem`; подключить Job
   Object и bounded close; macOS оставить за адаптером.
4. Реализовать `Paths` (Known Folders), `OpenSsh` (resolver/trust/agent) и
   `SecureFs` (ACL/reparse/atomic replace) до портирования host setup/TOFU.
5. Проверить `ssh -G`, аргументы 9.5p2, ProxyJump/ProxyCommand, CRLF и
   `known_hosts`.
6. Собрать Tauri/WebView2/NSIS нативно; проверить иконки, ресурсы и installer.
7. Добавить fault-injection тесты для `IsProcessInJob`/`ResumeThread` и
   искусственного зависания `ClosePseudoConsole`, если это можно сделать без
   изменения публичного API.
8. Только после зелёных gate'ов добавлять CI-job для продукта.

---

## 14. Артефакты и логи

Локальные ignored-артефакты на macOS:

```text
/Volumes/WORK1/Development/Windows/.build/fernruf-windows-foundation.bundle
/Volumes/WORK1/Development/Windows/.build/lab-test.txt
/Volumes/WORK1/Development/Windows/.build/audit-tests.txt
/Volumes/WORK1/Development/Windows/.build/audit-targeted.txt
/Volumes/WORK1/Development/Windows/.build/audit-smoke.txt
/Volumes/WORK1/Development/Windows/.build/final-audit.txt
/Volumes/WORK1/Development/Windows/.build/smoke.txt
/Volumes/WORK1/Development/Windows/.build/openssh-probe.txt
/Volumes/WORK1/Development/Windows/.build/product-check.txt
```

На Windows:

```text
D:\Development\Fernruf
D:\Development\tools\rust
D:\Development\tools\cargo-home
D:\Development\tools\cargo-prep.ps1   (локальный helper, не в репозитории)
D:\Development\tmp
D:\Development\fernruf-windows-foundation.bundle
D:\Development\tools\cargo\bin\rustup.exe  (остаток неудачного rustup, не используется)
```

`D:\Development\Fernruf\target` и `.build\product-target` — task build
outputs. Они не являются исходниками и не входят в коммит.

---

## 15. Грабли и выводы

1. **`PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` — особый атрибут.** `lpValue` —
   сам `HPCON`, не указатель на копию. Ошибка проявляется как
   `0xC0000142`, а не как понятная ошибка ConPTY.
2. **`PROC_THREAD_ATTRIBUTE_JOB_LIST` — наоборот, указатель на массив
   handle.** Формы двух атрибутов нельзя путать.
3. **Pipe-концы ConPTY закрывать после `CreateProcessW`.** Иначе child
   может не подключиться к pseudoconsole.
4. **`CREATE_SUSPENDED` fallback безопасен только с проверкой.** Нужно
   убедиться, что процесс в Job, и что `ResumeThread` снял ровно одну
   приостановку.
5. **`IsProcessInJob` может вернуть ошибку, а не `false`.** Для fail-closed
   это тоже повод завершить child.
6. **`ClosePseudoConsole` нельзя вызывать без deadline на UI/close path.**
   Reader должен дренировать параллельно; timeout — это `degraded`, а не
   вечное ожидание.
7. **Локализованный `mode con` не годится для тестов.** Нужен Win32 API
   helper.
8. **`read_until` не должен терять хвост после маркера.** Иначе следующий
   read теряет начало строки; это реальный дефект, а не тестовая мелочь.
9. **exFAT ломает rustup и некоторые Cargo-распаковки.** Standalone Rust +
   `tar -xmf`/`.cargo-ok` — локальный workaround; NTFS лучше.
10. **PowerShell 5.1 превращает native stderr в error records.** `ssh -V` и
    `ssh-add -l` лучше вызывать через `cmd.exe` или читать stderr как
    данные.
11. **Нельзя включать `ssh-agent` ради теста.** Он выключен; это
    валидное состояние, которое продукт должен уметь показывать.
12. **Нельзя путать «продукт собрался» с «lab прошёл».** Lab доказывает
    примитивы; product check всё ещё падает на `private_file`.

---

## 16. Безопасность и соблюдение ограничений

- Секреты не добавлялись в код, тесты, логи или документы.
- OpenSSH probe не читает приватные ключи и не печатает ключевой материал
  агента.
- На `C:` ничего не устанавливалось; инструменты, кэши, temp и build outputs
  на `D:`. По разрешению владельца `E:` использован только как NTFS-temp
  для DACL-тестов (`E:\Development\Fernruf\tmp`); исходники остаются на
  `D:\Development\Fernruf`.
- SSH-конфиг, ключи, WireGuard и firewall не менялись.
- Служба `ssh-agent` не включалась и не перенастраивалась.
- Чужие данные не удалялись; удалялись только task-created temp/build
  artifacts (`tests/diag.rs`, временные тестовые каталоги).
- macOS-worktree `.../projects/ssh-manager` не менялся.
- Push, merge, tag, release и GitHub Actions не выполнялись.
- Stage 1 не начат.

---

## 17. Быстрая проверка после возврата к работе

```bat
cd /d D:\Development\Fernruf
git -c safe.directory=D:/Development/Fernruf status --short --branch
git -c safe.directory=D:/Development/Fernruf log --oneline -3

cd lab\conpty-job
set PATH=D:\Development\tools\rust\bin;%PATH%
set CARGO_HOME=D:\Development\tools\cargo-home
set TEMP=D:\Development\tmp
set TMP=D:\Development\tmp
cargo test --locked -- --nocapture --test-threads=1
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all -- --check
cargo run --locked --bin fernruf-conpty-poc
```

Для DACL-тестов продукта (не lab) temp обязан быть на NTFS:
`set TEMP=E:\Development\Fernruf\tmp` и `set TMP=%TEMP%` перед `cargo test`
из `src-tauri`; иначе ACL-тесты корректно скипаются на exFAT.

Ожидаемо: 9 unit, 8 integration, `degraded=false`, `active_processes=0`,
`errors=[]`, чистое рабочее дерево (кроме ignored `target/`).

---

## 18. Merge upstream 0.8.5 — 2026-12-12

Upstream `v0.8.5` (`fe9c5ac`) влит в `windows-foundation` merge-коммитом
`91e2deb` (родители: `07db6f5` и `fe9c5ac`). Merge выполнен через
`--no-commit --no-ff`; конфликты разрешены вручную, `main` и macOS-worktree
не трогались.

Что пришло из upstream:

- 0.8.3: коды ошибок SSH (`ssh-error.ts`), единая классификация отказов
  аутентификации, `require_configured` перед подключением;
- 0.8.4: безопасная загрузка SFTP (`sftp/upload.rs`), журнал транзакций
  восстановления (`backup/transaction.rs`, `fs.rs`, `journal.rs`);
- 0.8.5: лицензирование FSAL-1.0 (`LICENSE`, `LICENSE.ru.md`,
  `THIRD-PARTY-LICENSES.md`), `scripts/tauri.mjs`.

Решения при разрешении конфликтов:

- `serde_json = "1"` сохранён; `portable-pty` остался только в
  `cfg(unix)`-зависимостях.
- `backup::transaction` — Unix-only журнал. Для Windows добавлен
  `backup/transaction_windows.rs`: private lock `.fernruf-restore-v1/access`,
  `pending() = false`, команда `backup_reconcile` проверяет блокировку и
  завершается успешно. Windows-import по-прежнему использует staged
  `replace_temp` с откатом.
- Windows-import теперь снимает версии целей в `preview` и повторно
  проверяет их перед публикацией каждого файла (TOCTOU), как upstream
  journal: `FileVersion` по `file_identity` + размер + mtime/ctime.
- `host_setup`: Unix-ветка осталась upstream (staged keygen, journal
  exchange), Windows-ветка — HEAD (SecureFs keygen, `replace_file`);
  `public_key` и `rotate_config_backups` разделены по `cfg`.
- `ssh_config`: `ssh_aliases` возвращает `{aliases, revision}` и ходит через
  `transaction::access`; Windows-парсер Include нормализует `\` в `/`, чтобы
  native-пути не считались shell-escape. `ssh -G`-тест оставлен под
  `cfg(unix)`.
- `auth`: Windows-ветка сразу возвращает явную ошибку ssh-agent; Unix-ветка
  использует upstream `lock.guard` + `transaction::access`.
- Dashboard: сохранены upstream generation/revision и refresh по фокусу;
  список серверов остаётся строго из SSH-конфига (`ssh_aliases`), без
  `discoveredHosts`.
- `check_saved_entry` запускает `platform::openssh::program("ssh")`, а не
  `/usr/bin/ssh`; Unix-генерация ключей использует `program("ssh-keygen")`,
  чтобы совпадать с общей сигнатурой `answer_prompts(&Path)`.

Проверка:

- macOS: `cargo check --lib` — чисто (Unix-ветки компилируются).
- Windows, чистое применение патча к `07db6f5`:
  `cargo test --lib` — **89/89**;
  `node --test "tests/*.test.mjs"` — **117/117**;
  `npm run check` — **0 errors, 0 warnings**.
- DACL-тесты выполнялись с `TEMP`/`TMP` на NTFS
  (`E:\Development\Fernruf\tmp`).

Остаётся: `sftp` и `sync` в `lib.rs` всё ещё `cfg(unix)`; `applock` —
macOS-хранилище; FR-011/FR-012 и системный ssh-agent не проверены;
portable exe и NSIS не пересобирались после merge.

---

## 19. Stage 1.3 — SFTP на Windows — 2026-12-13

SFTP-панель портирована и больше не вырезается на Windows: основные
коммиты `b74b5c8` (порт) и `9d344df` (общие зависимости). `russh-sftp` и
tokio `macros` перенесены в общие зависимости; `portable-pty` и `nix`
остались Unix-only.

Что изменено:

- `sftp/filesystem.rs` разделён на общий слой (`Entry`, `Remote`,
  `absolute`, `child_path`) и backend'ы `filesystem/unix.rs` /
  `filesystem/windows.rs`.
- Windows local backend открывает каталоги с
  `FILE_SHARE_READ|FILE_SHARE_WRITE` (без delete), чтобы удерживать
  предков, и с `FILE_FLAG_OPEN_REPARSE_POINT`; дочерние объекты
  проверяются на reparse point. Перезапись идёт через private slot,
  повторную проверку `LocalStamp` (volume id/index/size/mtime) и
  no-replace `MoveFileExW`; если гонщик занял цель, исходный файл
  восстанавливается.
- Имена проверяются `local_name`: запрещены `<>:"\|?*`, управляющие
  символы, завершающие `.`/пробел, длина >255 UTF-16 units и
  зарезервированные device names. Удалённые POSIX-имена не ограничиваются.
- Ключ журнала SFTP хранится в Credential Manager:
  `com.dimadr.fernruf.sftp-upload/<uuid>`; тесты используют in-memory
  store.
- Блокировка `Dir` в журнале на Windows — byte-range lock в приватном
  файле `lock`; `retire` сначала вызывает `dir.unlock()`, затем удаляет
  файлы журнала и только после этого отпускает pinned handle каталога.
- `transfer.rs`: Windows stderr/kill handling, приватный temp, проверка
  `0600` через `verify_private`, `sync_all` перед снятием `file_stamp`,
  контекст операции в ошибках копирования.
- `platform/windows/file.rs`: `open_directory` теперь запрашивает
  `READ_CONTROL`. Без этого `GetSecurityInfo` на pinned handle падал с
  `os error 5`; это обнаружил прямой тест журнала, а не UI.

Проверка:

- Windows `cargo test --lib sftp::tests_windows` — **5 passed, 1 ignored**:
  native listing/file ops, overwrite с восстановлением при смене версии,
  отказ от reparse point, абсолютный путь `ssh.exe` для subsystem и
  duplex-handshake клиента. Ignored-тест требует локальный alias
  `fernruf-test` к Windows OpenSSH server.
- Windows `cargo test --lib backup::` — **20/20**, включая новый
  `private_journal_lifecycle_matches_the_sftp_recovery_flow` (private lock,
  вторая блокировка, `replace_private`, `unlock`/`retire`).
- JS `node --test tests/sftp.test.mjs` — **3/3** после separator-aware
  `parent()`/`join()` (drive root и UNC).
- macOS `cargo test --lib sftp` — **11/11** Unix-тестов после разделения
  backend'ов.
- Windows `cargo check --lib --tests` — только известные warnings
  (`host_setup` imports, `check_pending_restore`, App Lock constants,
  `transaction_windows::pending`).

Найденные ограничения:

1. **Session 0 не передаёт piped stdin в `ssh.exe`.** Тест `sort` через
   SSH в session 0 зависает, а запущенный через Task Scheduler в
   интерактивной session 1 возвращает `hello`. Приложение работает в
   session 1, поэтому e2e SFTP запускается так же. Это объясняло
   `copy out: Timeout`, а не дефект `sftp-server.exe`.
2. **Windows OpenSSH server не проходит gate `0600`.** Сервер сообщает
   синтетические Unix-права (`0666`/`0777`) для временного файла, поэтому
   клиент не может подтвердить приватность и обязан отказать. Тест
   `windows_openssh_server_is_rejected_by_the_private_file_gate` проверяет
   именно fail-closed; ослаблять проверку нельзя.
3. **`canonicalize` на Windows возвращает `\\?\`-путь.** Его нельзя
   отправлять SFTP-серверу: e2e-тест снимает префикс перед запросом.
4. **`GetSecurityInfo` требует `READ_CONTROL`.** Pinned directory handle
   без этого права не позволяет перепроверить DACL; исправлено в
   `open_directory`, покрыто тестом журнала.

Остаётся: `sync`, `applock`, FR-011/FR-012, полный suite, portable exe и
NSIS.

## 20. Sync и границы восстановления — 2026-12-13

В `7aa4488` согласованы типы `Store::operation` и `Service::operation`.
Сервис удерживает разрешение семафора и `OperationGuard`. На Unix guard
владеет `Flock`, на Windows предусмотрен файловый дескриптор с блокировкой
`LockFileEx`. В Windows-сборке `lib.rs` пока исключает хранилище и сервис.
Windows-ветка guard ещё не проверена компилятором и на NTFS.

На macOS три сценария Sync (блокировка при повторном открытии, повторяемое
восстановление и отмена операции) прошли в общем прогоне с временным
каталогом вне Git. При первом запуске с TMPDIR в worktree защита каталога
данных отвергла все три фикстуры. Проверку не ослабляли.

**Backup и TOCTOU.** По коду `commit_staged` повторно сравнивает
`FileVersion`, затем отдельно вызывает `replace_temp`. Между проверкой
и заменой возможна внешняя запись. При откате `rollback` не сверяет
версию уже опубликованного файла перед перезаписью или удалением.
Блокировка сериализует участников, которые её соблюдают. На Windows
`pending()` возвращает false, а `backup_reconcile` не восстанавливает
прерванный импорт. Журнал загрузки SFTP этот случай не покрывает.
Эквивалентность upstream не подтверждена. Нужны проверки изменений
перед заменой и откатом, аварийного выхода между публикациями и
повторного восстановления без потери внешних правок.

## 21. Portable 0.8.5 — 2026-12-13

Исходники `3809aa6`. При подготовке сборки Windows проверка i18n нашла
22 сообщения без перевода. Добавлены переводы SFTP и Credential Manager
для четырёх языков, распознавание `{name:?}` и проверки передачи параметров.
Список исключений теста не расширялся.

- На Mac в worktree Windows прошли 118/118 JS, Svelte без ошибок и
  предупреждений, статический фронтенд собран.
- macOS Rust — 153 passed, 1 failed, 4 ignored. Тест
  `release_deadline_leaves_a_lock_the_next_operation_can_recover`
  превысил внешний таймаут. Изолированный повтор прошёл без правок.
- На Windows в интерактивной сессии 96 passed, 1 failed, 1 ignored.
  В `refuses_symlinked_destinations` система отказала в создании тестовой
  ссылки (1314) до проверки импорта. Задача планировщика удалена.
- После восстановления SSH стенд обновлён до `3809aa6` через bundle.
  Обе проверки i18n прошли, svelte-check 0/0, фронтенд собран.
  Скрипт `D:\Development\Fernruf\.build\portable085\native085.cmd`
  повторяет проверку symlink на NTFS из SSH и при успехе запускает MSVC.
  Выходной файл — `.build\portable085\Fernruf.exe`. Старый
  `D:\Development\Fernruf.exe` — 0.8.2, его не заменять.
- Резервная кросс-сборка GNU на Mac остановилась при линковке из-за
  отсутствия gcc_eh и gcc. Готового EXE от неё нет.
- Повтор `backup::tests::refuses_symlinked_destinations` из SSH на NTFS
  прошёл (1/1, 7,62 с). Запущена нативная сборка release с
  `tauri/custom-protocol`. Готовность EXE и запуск пока не подтверждены.

## 22. Регрессия SSH 0.8.5 и изолированный профиль — 2026-12-13

Сообщение владельца: в portable 0.8.5 при подключении возникает
`LockFileEx (0x80070021 — ERROR_LOCK_VIOLATION)`, предыдущая версия
подключалась.

### Причина

Установлена по коду до первого запуска на стенде. Пропуск операций
`backup::transaction::access()` на Unix — разделяемый `LOCK_SH`:
`ssh_host_test` держит его, пока каждая его проба берёт его снова через
`ssh_runner::start`; `run_in` держит его, пока выполняется команда.
Windows-порт брал тот же пропуск как одну эксклюзивную неблокирующую
блокировку `LockFileEx`. Байтовая блокировка принадлежит описателю, поэтому
операция встречала собственную блокировку: подключение падало
детерминированно, до сети. Любые две пересекающиеся операции (мониторинг и
подключение, пробы разных хостов) конфликтовали так же. В 0.8.2 пропуска в
SSH ещё не было — он пришёл из upstream 0.8.4, поэтому та версия
подключалась.

### Исправление — `49410ca`

- `platform/windows/file.rs`: `lock_shared` — разделяемая блокировка всего
  файла с ограниченным ожиданием. `lock_exclusive_nonblock` сохранён для
  журнала SFTP, guard SSH config, `known_hosts` и guard Sync. Конфликт
  классифицируется как `ErrorKind::WouldBlock`.
- `backup/transaction_windows.rs`: `access()` — разделяемый пропуск, ожидание
  до 5 с; пока держатель не освободил — сообщение `backend.restoreBusy`
  (четыре языка) вместо кода Win32. Эксклюзив по-прежнему исключает все
  пропуска. SecureFs и TOFU не менялись.
- Тесты на стенде (MSVC, NTFS): `backup::transaction::tests` — **3/3**,
  включая новые `operation_lease_is_shared_by_nested_and_concurrent_operations`
  и `exclusive_holder_delays_the_lease_and_outlives_it_as_busy`. `tests/i18n.test.mjs`
  — 7/7. macOS `cargo check --lib` — чисто.

### Изолированный профиль — `5a07729`

Правило «C: — нулевой доступ» несовместимо с запуском в учётной записи:
база, состояние окна, журнал SFTP и данные WebView2 лежат в профиле на `C:`.
Добавлен `FERNRUF_DATA_DIR`: абсолютный путь становится корнем данных
приложения на Windows (каталог получает приватный DACL, неприватный
отклоняется). Домашний каталог OpenSSH следует `USERPROFILE`, как и раньше.
Без переменной ничего не меняется. Главное окно создаётся в `setup`
(`create: false`), чтобы папка WebView2 была известна до загрузки страницы.
Инструкция — `BUILD.md`, «Isolated profile».

### Сборка

`D:\Development\Fernruf\.build\glm\Fernruf.exe`, 13.12 17:14, из `5a07729`
(`cargo build --release --locked --offline --features tauri/custom-protocol`,
6m04s). Прежние exe не тронуты: `.build\portable085\Fernruf.exe` (0.8.5,
09:56) и `D:\Development\Fernruf.exe` (0.8.2). Полный набор тестов перед
сборкой не выполнялся.

### Проверка в интерфейсе — что установлено и что нет

Приложение запущено в сессии 1 из изолированного профиля
`E:\Development\Fernruf\glm` (профиль, данные и temp на `E:`), страница
читалась через отладчик WebView2 (`E:\Development\Fernruf\glm\drive.txt`).

Установлено:

- окно и страница загрузились из встроенного фронтенда; список серверов
  пришёл из `%USERPROFILE%\.ssh\config` изолированного профиля
  (`servers=["labloop ☆"]`);
- текста `LockFileEx`/`80070021` на странице нет; `ssh.exe` выполнялся, то
  есть путь `run_in` → `start`, который падал на вложенной блокировке, теперь
  проходит.

Не установлено:

- **успешное SSH-подключение не показано.** Терминал не открылся (`terminals: 0`),
  диалог ключа не появился, на странице одно сообщение: «Имя сервера не
  разрешается в IP-адрес.» для алиаса с `HostName 127.0.0.1`. Причина не
  установлена: стенд отключился в 17:17. Кандидаты — на loopback:22 нет
  слушателя и отказ классифицирован как `dns` (дефект классификации FR-012 на
  Windows), либо сбой пробы в изолированном профиле. Это открытый пункт.
- снимок экрана (`shot.png`) содержит только обои рабочего стола: окно не
  попало в кадр. Визуального подтверждения нет.

Грабли этого прогона: задача планировщика ссылалась на сценарий не в том
каталоге; `timeout` в session 0 не работает — ждать нужно
`powershell Start-Sleep`; фильтр `backup::transaction_windows` не находит
ни одного теста (модуль называется `backup::transaction`), поэтому код
возврата 0 при нуле тестов нельзя считать результатом.

### Правила и ограничения этого этапа

- Ничего не размещалось на `C:`: инструменты, сборка, кеш npm, temp, профиль
  и данные — на `D:` и `E:`. Журналы событий и `CrashDumps` не читались.
- Исполнялись только системные и ранее установленные программы: `cmd`,
  PowerShell, git, node, MSVC, `ssh.exe`.
- **Отклонение, о котором должен знать владелец:** для запуска в сессии 1
  регистрировалась временная задача планировщика `FernrufGlm`; планировщик
  хранит определение задачи на системном томе. Задача удалена, процессов не
  осталось.
- Реальный `%USERPROFILE%\.ssh` не менялся (в отличие от прогона 12.12).
- `main`, macOS-worktree, push и tag не трогались.

### Не сделано

- Подтверждение успешного подключения в интерфейсе и причина сообщения `dns`.
- Паритет с macOS 0.8.6 RC не начат: в macOS-репозитории 34 незакоммиченные
  записи (исправления ASTRA, `sftp/rename.rs`, `sync`, `applock`, `backup`).
  На Windows по-прежнему нет `sync` (только `crypto` и `model`), App Lock —
  заглушка, FR-011/FR-012 не проверены, восстановление backup после аварии
  не реализовано.
- Кросс-проверка типов Windows на Mac: `.build/w/xcheck.sh`
  (`x86_64-pc-windows-gnu`, без линковки).

## 23. Паритет с macOS 0.8.6 RC, партия 1 — 2026-12-14

Коммит `02c8e09`. Перенос представительной части незакоммиченной работы
macOS 0.8.6 RC (исправления ASTRA, `sftp/rename.rs`, `sync`, `applock`,
`backup`) на нативные Windows-адаптеры с сохранением семантики.

### Что включено

- **`sync` на Windows.** Модуль собран полностью, а не только `crypto` и
  `model`. Блокировка хранилища берётся нативной `LockFileEx`
  (`platform::windows::file::lock_exclusive_nonblock`) на отдельном guard-файле
  и снимается вместе с дескриптором. Перенос из macOS: `Endpoint.hostname`
  входит в ключ намерения блокировки (`sync.lock.v2`), добавлены точки
  отказов ASTRA и барьер допуска. Тесты `sync::tests::` на стенде проходят,
  включая `astra_alias_switch`, `astra_rotation_cleanup`,
  `astra_admission_barrier`, `durable_intent_survives_lock_request_failures_...`,
  `concurrent_edit_is_a_conflict_...`, `two_clients_publish_pull_and_never_store_plaintext`.
  Для тестового локального транспорта `valid_remote_path` принимает нативные
  абсолютные Windows-пути, production-путь по-прежнему требует POSIX-путь.
- **App Lock** использует Windows Credential Manager
  (`platform/windows/credentials.rs`, цель `com.dimadr.sshmanager.applock/pin`);
  `disable()` удаляет запись как единственный надёжный коммит и не выполняет
  компенсирующую запись, которая может отказать.
- **SFTP проверяемое переименование** (`sftp/rename.rs`): резервирование в
  приватном каталоге через `hardlink` + `posix-rename@openssh.com`, отказ,
  если расширений нет; область видимости `Remote` переведена на
  `checked_rename`. Журнал загрузки получил надгробие `completed-<id>`
  (`retire` + `finalize` + `finish_local`), а листинг — поле `warning`.
- **Backup:** превью можно отозвать по токену (`backup_discard_preview`),
  `ImportResult` сообщает `cleanup_pending`; сохранение резервной копии
  конфигурации при неоднозначной публикации (`host_setup`), подтверждения
  TOFU привязаны к документу панели (`ssh_runner::Document: Clone`).
- **Терминал:** аренда восстановления освобождается до того, как сессия
  объявляется завершённой (паритет macOS AST-08).

### Проверено на стенде (`ssh 102`)

- `cargo check --locked --lib --tests` — без ошибок.
- `sync::tests::` — целевые тесты зелёные (см. выше).
- `applock::tests::` — 13/13.
- `sftp::tests_windows::` — 5 passed, 1 ignored (нужен внешний
  Windows-OpenSSH-сервер).
- `host_setup::windows_tests::` — 3/3.
- `node --test tests/i18n.test.mjs` — 7/7; `tests/permissions.test.mjs` — 1/1.

### Замечания

- Тесты, требующие приватного DACL, запускаются с `TEMP`/`TMP` на `E:`
  (`.build\test-e.cmd`): на `D:` (exFAT) приватный DACL недостижим, и это
  ожидаемый отказ, а не дефект.
- Тесты Credential Manager требуют интерактивной сессии; в session 0
  `CredentialWrite` возвращает `0x80070520`, поэтому `applock::tests::`
  прогоняются в сессии пользователя.
- Остаётся не перенесённым: локальное восстановление SFTP
  (`transfer::recover_local`, `rename_checked` через `Dir::id/quiesce/publish`)
  — требует Windows-реализации `quiesce` и межкаталожного `publish`.

## 24. Релизная сборка паритетной партии — 2026-12-14

Скрипт `.build\build-release.cmd` (в репозитории): `npm run build`
(SvelteKit → `build/`), затем `cargo build --release --locked --features
tauri/custom-protocol` из `src-tauri`, затем копирование
`product-target\release\ssh-manager.exe` в `.build\glm\Fernruf.exe`.
Все переменные (`CARGO_HOME`, `CARGO_TARGET_DIR`, `TEMP`, `TMP`) указывают
на `D:`; ничего на `C:` не размещалось.

- Сборка: `release` за 11 м 46 с, 6 предупреждений (только неудаляемый на
  Windows код и неиспользуемые поля — не ошибки).
- Артефакт: `D:\Development\Fernruf\.build\glm\Fernruf.exe`, 14.12.2026
  12:51:34, 9 029 632 байта.
- Приёмка: `check-current.cmd --tests` без ошибок, целевые тесты `sync`,
  `applock`, `sftp::tests_windows`, `host_setup::windows_tests` зелёные,
  `node --test i18n/permissions` 7/7 и 1/1.

Уборка стенда: временная задача планировщика `FernrufGui` удалена, процесс
`Fernruf.exe` (PID 8960) остановлен, `tasklist` его не показывает. Скрипты
проверки `E:\Development\Fernruf\gui\drive*.mjs` оставлены для повторной
проверки GUI. Дальше: локальное восстановление SFTP, FR-011/FR-012, NSIS.


## 25. Локальное восстановление SFTP — 2026-12-15

Коммит `6e91066`. Закрыт последний крупный пробел SFTP-паритета с macOS
0.8.6 RC: прерванная локальная замена и проверяемое переименование
поверх существующего файла.

### Что добавлено

- `sftp/filesystem/windows.rs`: перед перемещением подтверждённой цели в
  приватный слот `.fernruf-sftp-<uuid>` пишется план `recovery.json`
  (идентичность родительского каталога, имя, отпечатки исходного и нового
  файла). Успех и штатный откат удаляют план вместе со слотом; аварийный
  откат оставляет его для следующего листинга.
- `Directory::local_recover`: при листинге сканирует только слоты с
  UUID-именем и проверяет их приватность и идентичность родителя. Слот без
  `original` — прерванная подготовка (только предупреждение). Если публичное
  имя уже несёт новый файл, замена считается опубликованной, а смещённая
  копия остаётся в слоте с `published.json`. Иначе исходный файл
  возвращается на место бесперемещающим `MoveFileExW`; при конфликте с
  другим писателем ничего не перезаписывается. `Listing.warning` доносит
  результат до панели, листинг перечитывается после восстановления.
- `Directory::local_rename_checked`: отпечаток цели снимается до
  подтверждения, цель целиком переносится в приватный слот, сверяется с
  отпечатком и только затем источник публикуется под именем цели
  бесперемещающим ходом. При несовпадении цель возвращается, источник
  остаётся на месте.
- `platform/windows/file.rs`: `probe_exclusive` открывает файл с пустым
  режимом совместного доступа и закрывает его. Успех доказывает, что других
  дескрипторов нет — нативный аналог `AT_NODELETEBUSY`. Конфликт
  отображается в `WouldBlock`.
- `backup/transaction_windows.rs`: `Dir::id` (серийный номер тома + индекс
  файла), `Dir::quiesce` (проба эксклюзивного открытия) и `Dir::move_entry`
  (межкаталожный перенос без замены).

### Проверено на стенде

- `sftp::filesystem::windows::tests::` — 2/2:
  восстановление смещённого файла с `restored.json` и проверка отпечатка
  цели при переименовании (успех и несовпадение с возвратом).
- `sftp::tests_windows::` — 5 passed, 1 ignored (внешний SFTP-сервер).
- `sync::tests::` — исправлены три платформенных теста: маркеры блокировки
  переводятся в нативный разделитель для локального транспорта, фикстура
  mtime открывает guard-файл на запись (Windows отвергает
  `FILE_WRITE_ATTRIBUTES` на read-only дескрипторе), тест с системным
  `sftp-server` оставлен только для Unix.

### Ограничения

- `quiesce` на Windows не создаёт hard-link свидетель, как Darwin: роль
  свидетеля выполняет проба пустого режима совместного доступа плюс уже
  проверенные `verify_private` (один жёсткий линк, приватный DACL).
- Полный набор тестов запускается в интерактивной сессии: тесты Credential
  Manager в session 0 возвращают `0x80070520`.

## 26. FR-011/FR-012 на реальном ssh.exe и полный прогон — 2026-12-15T11:05+03:00

Проверки выполнены на стенде `ssh 102` (Windows 11 Pro 10.0.26300,
`OpenSSH_for_Windows_9.5p2, LibreSSL 3.8.2`, локальный `sshd` на
`127.0.0.1:22`). Все временные файлы — на `E:`; системный sshd, его
конфигурация, служба агента и права не изменялись.

### FR-011: пароль в ConPTY

Добавлен opt-in тест
`platform::windows::conpty::tests::ssh_password_prompt_is_not_echoed_and_survives_resize`
(по умолчанию `#[ignore]`, чтобы не выполнять попытку входа на чужих
машинах). Тест запускает настоящий `ssh.exe` через `ConPty` с временным
конфигом на `E:`, `PreferredAuthentications password,keyboard-interactive`,
`PubkeyAuthentication no` и `NumberOfPasswordPrompts 1`.

Проверено:

- приглашение `password:` появляется в ConPTY;
- введённый неверный пароль не попадает в выходной буфер (эха нет);
- `resize(120, 40)` и `resize(80, 24)` при открытом приглашении не ломают
  сессию;
- после отказа `ssh` завершается с кодом `255`, Job закрывается без
  `degraded`.

Команда: `test-e.cmd platform::windows::conpty::tests::ssh_password_prompt_is_not_echoed_and_survives_resize -- --ignored --exact --test-threads=1`.
Результат: 1 passed, 0 failed (0.24 s). Backspace в этом тесте не
проверялся отдельно: он обрабатывается терминалом до `ssh`, а не
классификатором OpenSSH.

### FR-012: слова ошибок

Сняты ответы реального клиента (все временные known_hosts/конфиги на `E:`):

| Случай | Фактический текст Windows | Код |
| --- | --- | --- |
| Отказ, порт 1 | `banner exchange: Connection to UNKNOWN port -1: Connection refused` | `refused` |
| Таймаут, `10.255.255.1:22` | `ssh: connect to host 10.255.255.1 port 22: Connection timed out` | `timeout` |
| DNS, `.invalid` | `ssh: Could not resolve hostname no-such-host.invalid: <локальный текст>` | `dns` |
| Неверный ключ | `dimadr@127.0.0.1: Permission denied (publickey,password,keyboard-interactive).` | `auth` |
| Неизвестный ключ | `No ED25519 host key is known for 127.0.0.1 and you have requested strict checking.` + `Host key verification failed.` | `hostkey` |
| Изменившийся ключ | `WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!` + `Offending ED25519 key in E:\...\kh_changed:1` | `changed` |

Отличие от macOS: для закрытого локального порта Windows-клиент печатает
`banner exchange: Connection to UNKNOWN port -1`, а не
`connect to host ... port ...`; классификатор ищет `connection refused` и
поэтому код сохраняется. Локализованный хвост DNS-ошибки не влияет на
разбор: английский префикс `Could not resolve hostname` остаётся.

Добавлен тест
`host_setup::windows_tests::windows_openssh_error_words_are_classified` с
этими строками (включая путь known_hosts с обратными слэшами). Результат:
`host_setup::windows_tests::` — 4 passed, 0 failed.

### `ssh -G` и private DACL

Тест `host_setup::windows_tests::save_remove_and_backup_work_on_windows`
проходит через `save` → `replace_config_checked` → `check_saved_entry`,
то есть `ssh -G -F <staging>` читает staging-файл, созданный с приватным
DACL. Это закрывает native-проверку `ssh -G` с private DACL; отдельный
тест не нужен.

### Полный набор

Интерактивная задача планировщика без повышения прав. Первый прогон до
новых тестов: `130 passed; 0 failed; 1 ignored` (560 s). Итоговый прогон
после всех правок (§26): `132 passed; 0 failed; 2 ignored` (549 s).
Ignored: `windows_openssh_server_is_rejected_by_the_private_file_gate`
(нужен локальный alias `fernruf-test` к Windows OpenSSH server, которого
нет в пользовательском `~/.ssh/config`) и opt-in
`ssh_password_prompt_is_not_echoed_and_survives_resize` (не выполняется
на чужих машинах автоматически).

Причины, по которым полный набор нельзя запускать с `RunLevel Highest`:

- `CredWriteW` с `CRED_PERSIST_LOCAL_MACHINE` в повышенном токене
  возвращает `0x80070520` (`ERROR_NO_SUCH_LOGON_SESSION`); с
  `CRED_PERSIST_SESSION` запись проходит. `cmdkey` в том же повышенном
  сеансе работает, но это не делает machine-persistent запись доступной
  через API. Приложение и установщик Tauri NSIS работают per-user без
  повышения; при запуске «от имени администратора» App Lock и ключ
  восстановления SFTP не сохранятся. Это ограничение нужно явно
  показывать в документации/при ошибке.
- Создание символических ссылок без developer mode/привилегии
  `SeCreateSymbolicLink` возвращает `1314`; тест
  `backup::tests::refuses_symlinked_destinations` теперь пропускается,
  если ссылку создать нельзя (как уже делал SFTP-тест).

Добавлен тест `platform::windows::file::tests::probe_exclusive_sees_another_open_handle`:
пустой режим совместного доступа даёт `WouldBlock`, пока файл удерживает
другой дескриптор, и успех после его закрытия; результат — 1 passed.
`probe_exclusive` теперь распознаёт sharing violation по Win32-коду из
`Error::code()`, потому что `win_error` сохраняет HRESULT, но не
`raw_os_error`.

## 27. NSIS-установщик — 2026-12-15T11:56+03:00

Сборка: `.build/build-installer.cmd` (скрипт стенда; `.build/` в
`.gitignore`, в репозиторий не входит) —
`node scripts/tauri.mjs build --bundles nsis`. Все кэши и профили
сборки выведены на `D:`/`E:`: `CARGO_HOME`, `CARGO_TARGET_DIR`, `TEMP`,
`TMP`, `USERPROFILE`, `LOCALAPPDATA`, `APPDATA`, `npm_config_cache`.
Бандлер скачал NSIS 3.13 и `nsis_tauri_utils` 0.6.1 в кэш на `E:`;
`C:` в сборке не участвовал. `RUSTUP_HOME` не переопределяется: с
переопределением `cargo metadata` не находил toolchain.

Результат:

- `D:\Development\Fernruf\.build\product-target\release\bundle\nsis\Fernruf_0.8.5_x64-setup.exe`;
- размер 3 272 589 байт, SHA-256
  `C7322BB5FCB3810C8DEA9E12D339C159D9A8E94105A0AC080D536BEF89D19B9A`;
- `Get-AuthenticodeSignature` — `NotSigned` (сертификата подписи нет,
  как и у portable exe); для распространения потребуется подпись;
- `makensis` завершился успешно, Tauri напечатал `Finished 1 bundle`,
  скрипт — `INSTALLER_OK`.

Установка, запуск и удаление на стенде **не выполнялись**: NSIS-шаблон
Tauri ставит приложение per-user в `%LOCALAPPDATA%\Fernruf` и пишет
ярлыки/реестр в профиль на `C:`, а доступ к `C:` запрещён без отдельного
разрешения владельца. Проверка установщика ограничена успешной сборкой и
валидацией файла; для функциональной проверки нужно разрешение на
установку в профиль пользователя (или сборка с `installMode`, который
явно указывает каталог на `D:`/`E:`).

### Пересборка portable exe

После §26 и NSIS-сборки `.build/build-release.cmd` пересобрал
`D:\Development\Fernruf\.build\glm\Fernruf.exe` (финальный прогон:
`Finished release profile ... in 6m 25s`, `BUILD_OK`):

- размер 9 055 232 байта, 15.12.2026 10:03 (часы стенда);
- SHA-256 `CC4F0B863E9AF1C94C12167129E698391E8C95DA57634D66DAE800E4E5A604C5`;
- `Get-AuthenticodeSignature` — `NotSigned`; `Patched: False`.

Первый запуск скрипта через `Start-Process` оборвался после `vite build`
без записи в лог; повторный запуск из `cmd` прошёл полностью. Причина
обрыва не установлена (вероятно, процесс был завершён вместе с
родительской оболочкой до начала `cargo`); повторяемый результат получен.

## 28. Закрытие W01–W04, W12, W15 по финальному аудиту — 2026-12-15T14:54+03:00

База: `d96308a`; аудит `FERNRUF-WINDOWS-FINAL-AUDIT.md` (untracked, не
изменялся). Эталон — macOS 0.8.6 RC (`f1acc159`). Работа велась только на
`D:\Development`/`E:\Development`; `C:` не затрагивался, системные службы и
настройки не менялись. Полный suite не запускался (по условию задачи):
выполнены выборочные представительные тесты на стенде `ssh 102`.

### Статусы дефектов

| Дефект | Статус | Что сделано и чем подтверждено |
| --- | --- | --- |
| W01 | FIXED-VERIFIED | Windows-импорт переведён на устойчивый зашифрованный журнал в `~/.fernruf-restore-v1/journal`: состояния `Prepared/Applying/Committed/RollingBack/RolledBack/Conflict`, расшифрованные staging и зашифрованные `original-i` под приватной DACL, ключ — Credential Manager (`com.dimadr.fernruf.ssh-restore/journal-v1`; в тестах — фиксированный тестовый ключ). `pending()` читает head; `access()` при наличии head поднимает эксклюзив, восстанавливает журнал или отказывает в SSH при конфликте; `check_pending_restore` включён для Windows; `backup_reconcile` восстанавливает/разрешает конфликт по записанным штампам. Подтверждено двумя дочерними crash-тестами с реальным `abort()`: `killed_after_first_publication_rolls_back_on_restart`, `external_edit_after_crash_blocks_ssh_until_reconciled` (после удаления внешнего файла reconcile возвращает оригинал и снимает блокировку). |
| W02 | FIXED-VERIFIED | Restore/импорт берёт эксклюзивную аренду на том же `access`-файле (ожидание до 5 с, иначе `RESTORE_BUSY`), SSH-операции — разделяемую; журнал сериализован `lock`-файлом корня. Интеграционный тест настоящего `import` при удерживаемой `transaction::access_at` аренде: импорт не завершается и файл не меняется до освобождения аренды, затем успешно пишет. |
| W03 | FIXED-VERIFIED | Экспорт публикует архив через `MoveFileExW` без `MOVEFILE_REPLACE_EXISTING` (`publish_export`), тест `export_publication_never_replaces_a_file_created_later` проверяет сохранение внешнего файла. Импорт больше не использует `MOVEFILE_REPLACE_EXISTING`/`write_atomic`: существующий файл сначала смещается в приватный слот (без замены), проверяется `quiesce_any` (пустой share mode) и штампом; при несовпадении объект возвращается, если публичное имя свободно, иначе сохраняется конфликт. Откат сверяет текущий штамп публичного файла и при внешней правке не перезаписывает и не удаляет его, а уходит в `Conflict` с сохранением обеих сторон; новый файл при откате возвращается в приватный слот, а не удаляется по имени. Подтверждено crash-тестом с внешней правкой и существующим тестом `failed_commit_rolls_back_all_files_without_plaintext_backups` (сообщение «Изменения откатаны»). |
| W04 | FIXED-VERIFIED | Windows-публикация config использует `ReplaceFileW` с сохранением смещённого объекта в приватном recovery-слоте; после замены снимок смещённого объекта сверяется с `original`, проверяется `probe_exclusive`; при внешней правке/открытом писателе внешний файл возвращается в `config`, а Fernruf возвращает `config_changed` и не теряет данные. При невозможности вернуть файл путь слота остаётся в ошибке. Тест `config_external_edit_race_is_restored_and_reported` подменяет config между первичной проверкой и `ReplaceFileW`; существующий `save_remove_and_backup_work_on_windows` проходит. |
| W12 | FIXED-VERIFIED | `SecureFs` больше не вызывает `SetSecurityInfo`: существующие файлы и каталоги только проверяются (`DACL is not private` — отказ), приватная DACL применяется только при создании нового файла/каталога. `create_private_dir` создаёт новый каталог с приватной DACL, существующий только валидирует; `create_new_private_dir` добавлен для новых слотов. `ssh_dir` и `ensure_parent` не трогают существующий `.ssh`; TOFU/ключи/приватные данные по-прежнему создаются с защищённой DACL. Тест `existing_ssh_directory_keeps_its_acl` (DACL существующего `.ssh` остаётся непреобразованной) и прошедшие тесты `platform::windows::file::tests::*`, `sftp::filesystem::windows::tests::*`. |
| W15 | FIXED-VERIFIED | Windows `generate` больше не запускает `ssh-keygen` в конечном `.ssh/<name>` и не удаляет конечные имена при ошибке. Ключ генерируется в новом приватном `.ssh/.fernruf-key-<uuid>`, затем байты переписываются в новые приватные файлы `publish.key`/`publish.key.pub` и публикуются `MoveFileExW` без замены; удаляется только собственный staging-каталог. Ошибка публикации не удаляет уже опубликованный приватный ключ и не перезаписывает чужое имя. Подтверждено `keygen_receives_the_passphrase_over_conpty` (ключ и `.pub` проходят `private_file`, staging убран) и `keygen_never_removes_an_occupied_name`. |

### Выполненные проверки (не полный suite)

Команда: `cmd /c D:\Development\Fernruf\.build\test-e.cmd <фильтр> -- --test-threads=1`
(на стенде, `TEMP`/`TMP` на `E:`).

- `backup::transaction::` — 5 passed (2 crash-теста, 3 теста аренды/примитивов).
- `backup::tests::` (выборочно) — `encrypted_archive_round_trips_and_restores_permissions`, `failed_commit_rolls_back_all_files_without_plaintext_backups`, `refuses_overwrite_without_confirmation_and_preserves_existing_file`, `backup_preserves_existing_archive_and_confirms_preview_version`, `selective_import_writes_only_requested_files`, новые `export_publication_never_replaces_a_file_created_later`, `import_waits_for_an_active_ssh_lease` — все passed.
- `host_setup::windows_tests::` (выборочно) — `save_remove_and_backup_work_on_windows`, `keygen_receives_the_passphrase_over_conpty`, `ssh_dir_rejects_a_junction`, новые `config_external_edit_race_is_restored_and_reported`, `existing_ssh_directory_keeps_its_acl`, `keygen_never_removes_an_occupied_name` — все passed.
- `platform::windows::file::tests::` (выборочно) — 4 passed; `sftp::filesystem::windows::tests::` — 2 passed.
- Компиляция: `check-current.cmd --tests` — `Finished` без ошибок.

### Что осталось за рамками этого этапа

W05–W11, W13–W14, W16–W23 из `FERNRUF-WINDOWS-FINAL-AUDIT.md` не
входили в поручение и остаются OPEN (TOFU-дописывание known_hosts, ConPTY
alias/lease, relax generation, App Lock события/межпроцессная блокировка,
SFTP replace/ACL, upload cleanup, ConPTY bound, OpenSSH trust, Job
деревья, agent, paths root, UI-подсказки). Не закрывались и не
маскировались. Следующая точка продолжения — эти пункты по приоритету
аудита; W01–W04/W12/W15 закрыты в этом коммите.

## 29. Закрытие W05–W07, W19–W21 по финальному аудиту — 2026-12-15T15:17+03:00

База: `c25e065`. Эталон — macOS 0.8.6 RC (`f1acc159`). Работа велась на
стенде `ssh 102`, временные файлы и тесты — на `D:`/`E:`. Профиль и
системные настройки не изменялись, служба `ssh-agent` осталась
`Stopped/Disabled` (проверено после тестов). Системные бинарники OpenSSH
читались только для проверки подписи/запуска; записей на `C:` не было.
Полный suite не запускался; выполнены целевые тесты по модулям.

### Статусы дефектов

| Дефект | Статус | Что сделано и чем подтверждено |
| --- | --- | --- |
| W05 | FIXED-VERIFIED | Добавлен `private_file_rw` (открытие существующего приватного файла с `FILE_GENERIC_READ | FILE_GENERIC_WRITE`, без создания и без переписывания DACL). `tofu::open_destination` для существующего `known_hosts` использует его, для нового — `private_file_new`; сохранены проверки reparse, hard-link, владельца и приватной DACL. Тест `host_setup::tofu::windows_tests::appends_second_host_preserving_first_record`: первый хост записан, второй дописан, первая запись и перевод строки сохранены. |
| W06 | FIXED-VERIFIED | Ветка `terminal_open` для Windows теперь, как Unix-эталон, берёт `transaction::access()`, проверяет `ssh_config::require_configured(&host)` в backend и прикрепляет `Access` к `Session` (`restore_lease` есть на всех платформах); аренда удерживается до закрытия/завершения сессии. Тест `terminal::windows_tests::windows_session_holds_restore_lease_until_closed`: пока сессия жива, эксклюзивная блокировка `access` невозможна; после сигнала и закрытия освобождается. |
| W07 | FIXED-VERIFIED | Создание ConPTY и запуск дочернего процесса перенесены внутрь `open_windows_in_generation`, который под `launch_gate` и новым `admission` проверяет поколение, запускает процесс, создаёт сессию и регистрирует её. `revoke_document` и `invalidate` берут `admission` при смене поколения; `revoke_document` не ждёт чужих launch-замыканий (только фактическое создание/регистрацию Windows-процесса). Тест `revocation_serializes_with_windows_admission`: при отозванном поколении замыкание запуска не вызывается; `revoke_document` ждёт активный admitted-launch, затем увеличивает поколение. |
| W19 | FIXED-VERIFIED | `platform::openssh::program(name) -> Result<PathBuf,String>`: белый список `ssh/ssh-add/ssh-keygen`, системный каталог только через `GetSystemDirectoryW`, проверка абсолютности, обычного каталога/файла и отсутствия reparse-перенаправления, сверка canonical-родителя, проверка Authenticode через `WinVerifyTrust` (embedded, затем системный каталог через `CryptCATAdmin*` — именно так подписан системный OpenSSH), проверка издателя `Microsoft Windows` / `Microsoft Corporation` по сертификату подписанта, кэш идентичности (volume serial + file id) и её повторная сверка при каждом разрешении. Все вызовы `program()` обновлены на `Result`. Тесты: `platform::openssh::tests::{always_resolves_an_absolute_program,windows_rejects_unknown_tool_names,windows_uses_the_os_shipped_openssh_directory,windows_ssh_binary_reports_a_version}` — 4 passed (реальный системный OpenSSH прошёл проверку). |
| W20 | FIXED-VERIFIED | Новый `process_group::ProcessTree`: Windows запускает процесс с `CREATE_SUSPENDED | CREATE_NO_WINDOW`, создаёт Job Object с `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, назначает процесс до первого выполнения, возобновляет главный поток через Toolhelp (`ResumeThread`) и при завершении/сбое вызывает `TerminateJobObject`. Переведены фоновые запуски `ssh_runner`, `sftp::perform`, `sync::transport::Connection`; потомки ProxyJump/ProxyCommand наследуют Job. Тест `process_group::tests::job_object_owns_and_terminates_the_descendant_tree`: `cmd.exe` + дочерний `powershell` дают `active_processes >= 2`, после `terminate`/`wait` — 0. Косвенно проверено реальным `ssh -G` через `ssh_runner` в `save_remove_and_backup_work_on_windows`. |
| W21 | FIXED-UNVERIFIED | Добавлен `platform::windows::agent`: статус агента через доверенный `ssh-add -l` без `SSH_AUTH_SOCK` (`0` — ключи, `1` — пусто, `2`/сбой — недоступен), без запуска службы. `auth::plan` на Windows не требует `SSH_AUTH_SOCK`, проверяет `IdentityAgent`, доступность агента и собирает `IdentityFile`; `ssh_unlock_keys`/`ssh_unlock` больше не отказывают безусловно, для `ssh-add` используются ограничения `-c/-t` и Windows askpass-диалог (`CredUIPromptForCredentialsW` в main.rs при `SSH_MANAGER_LOCAL_ASKPASS=1`). `host_setup::generate` больше не требует `SSH_AUTH_SOCK` для `add_to_agent` (проверяет доступность агента). Проверено: сборка, `classifies_running_empty_and_unavailable_agent`, `status_query_uses_the_trusted_helper_without_requiring_auth_sock` (на стенде вернул «SSH Agent недоступен»), служба осталась `Stopped/Disabled`. Реальная разблокировка/добавление ключа в работающий агент не проверялись: служба отключена, включение запрещено. |

### Что осталось за рамками этого этапа

W08–W11, W13–W14, W16–W18, W22–W23 из
`FERNRUF-WINDOWS-FINAL-AUDIT.md` не входили в поручение и остаются OPEN.
Отдельно остаётся проверка W21 на стенде с разрешённым запуском службы
`ssh-agent` (или на машине с уже работающим агентом).

### Выполненные целевые тесты (не полный suite)

`test-e.cmd <фильтр> -- --exact --test-threads=1`:
- `platform::openssh::tests::{always_resolves_an_absolute_program,windows_rejects_unknown_tool_names,windows_uses_the_os_shipped_openssh_directory,windows_ssh_binary_reports_a_version}` — все passed;
- `platform::windows::agent::tests::` — 2 passed;
- `host_setup::tofu::windows_tests::appends_second_host_preserving_first_record` — passed;
- `host_setup::windows_tests::{keygen_receives_the_passphrase_over_conpty,save_remove_and_backup_work_on_windows}` — passed;
- `terminal::windows_tests::{revocation_serializes_with_windows_admission,windows_session_holds_restore_lease_until_closed}` — passed;
- `process_group::tests::job_object_owns_and_terminates_the_descendant_tree` — passed;
- `check-current.cmd --tests` — `Finished` без ошибок.

## 30. Закрытие W08–W11, W13–W14, W16–W18, W22–W23; полный прогон — 2026-12-15T16:03+03:00

База: `9f0b538`. Все временные файлы и тесты — на `D:`/`E:`, служебные
каталоги и настройки не менялись, `ssh-agent` остался `Stopped/Disabled`.
Полный Rust-набор запускался один финальный раз после всех исправлений.

### Что сделано

- **W08 (FIXED-VERIFIED).** `clear_sensitive_caches` в `applock.rs` теперь
  очищает кэш Sync на всех платформах (снят `cfg(unix)`), а не только в UI.
  `Secrets::clear` увеличивает поколение, поэтому завершившаяся операция со
  старым поколением не может снова запомнить фразу. Подтверждено
  `sync::tests::astra_admission_barrier` (очистка во время in-flight Sync).
- **W09 (FIXED-VERIFIED).** `lifecycle.rs` вызывает `sync::Service::invalidate`
  во всех платформах и включает `sync::Service::drain` в общий `join!`.
  Подтверждено `sync::tests::cancelled_sync_releases_or_leaves_recoverable_intent`
  и `astra_admission_barrier`, плюс полный набор.
- **W10 (FIXED-VERIFIED).** Добавлен `platform/windows/session.rs`: скрытое
  top-level окно регистрирует `WTSRegisterSessionNotification` и обрабатывает
  `WM_WTSSESSION_CHANGE` (lock/unlock) и `WM_POWERBROADCAST`
  (suspend/resume). Watcher просыпается по condvar, детектит системную
  блокировку, короткий сон/возобновление и сохраняет проверку скачка часов.
  Тест `platform::windows::session::tests::session_and_power_messages_update_lock_state`
  посылает реальные сообщения окну и проверяет состояния блокировки/питания;
  `lock_event` покрыт существующим тестом.
- **W11 (FIXED-VERIFIED).** Для Windows добавлен межпроцессный named mutex
  `Local\FernrufAppLock-pin-v1` (`platform/windows/instance.rs`), который
  берётся на каждую credential-операцию App Lock вместе с локальным mutex.
  После захвата `refresh_credentials` перечитывает общую запись Credential
  Manager и сверяет её с состоянием процесса; изменившаяся запись
  блокирует приложение и не перезаписывается старым снимком. Тесты:
  `platform::windows::instance::tests::scope_serializes_threads_and_recovers_after_release`,
  `applock::tests::stale_second_instance_rechecks_shared_record_before_writing`.
- **W13 (FIXED-VERIFIED).** `local_replace` и `local_rename_checked` берут
  эксклюзивную блокировку слота (`lock` внутри приватного слота), проверяют
  цель перед смещением, после смещения делают `probe_exclusive` (пустой
  share mode) и сверяют штамп, а удаление смещённого оригинала выполняют
  только после повторного `probe_exclusive` и проверки штампа. При занятом
  писателе оригинал возвращается, слот сохраняется/очищается безопасно.
  Тест `sftp::filesystem::windows::tests::replace_preserves_target_security_and_rejects_an_open_writer`.
- **W14 (FIXED-VERIFIED).** `LocalStamp` теперь хранит self-relative
  owner/group/DACL (`file::file_security`). Перед заменой проверяется
  владелец текущего пользователя у цели и временного файла; DACL цели
  переносится на временный файл через `SetFileSecurityW(DACL_SECURITY_INFORMATION)`
  (без запроса WRITE_OWNER) и проверяется до публикации. При неудаче
  оригинал возвращается без изменения политики; при восстановлении из
  слота DACL оригинала восстанавливается из плана. Тест
  `replace_preserves_target_security_and_rejects_an_open_writer` проверяет
  совпадение DACL после замены; `LocalPlan`/`recovery` сохраняет
  совместимость со старыми планами (`#[serde(default)]`).
- **W16 (FIXED-VERIFIED).** Windows `upload::Journal::retire` сначала
  освобождает lock/directory handle и атомарно переименовывает слот в
  `completed-<id>`, и только затем `finish_local` удаляет содержимое и ключ
  (как в macOS-эталоне). Остановка после tombstone завершается `finalize`
  без квитанции. Тест `sftp::upload::local_tests::retire_moves_to_completed_tombstone_before_cleaning`.
- **W17 (FIXED-VERIFIED).** `local_recover` берёт эксклюзивную блокировку
  слота; живая операция (занятый lock) пропускается без ложного
  восстановления и ошибки. После `restored.json`/`published.json` повторный
  List не ищет потерянный `recovery.json` и не выдаёт ошибку (для
  `published.json` остаётся предупреждение о сохранённой копии). Тест
  `sftp::filesystem::windows::tests::recovery_skips_live_slot_and_ignores_completed_plans_on_next_list`.
  Восстановление снова применяет DACL из плана (W14).
- **W18 (FIXED-VERIFIED).** `conpty::io::Reader` переведён на ограниченный
  `sync_channel` (64 чанка × 8 KiB ≈ 512 KiB) с `try_send` и паузой при
  заполнении; `begin_drain` при закрытии переключает reader в режим
  чтения-в-корзину, поэтому `ClosePseudoConsole` не блокируется на полной
  очереди. Тест `platform::windows::conpty::io::tests::bounded_queue_applies_backpressure_and_drain_releases_reader`
  пишет 2 MiB в pipe без потребителя, проверяет блокировку писателя и
  освобождение после drain.
- **W22 (FIXED-VERIFIED).** `paths::data_dir` для Windows валидирует
  `FERNRUF_DATA_DIR` один раз (абсолютность, каталог, отсутствие reparse,
  canonicalize) и сохраняет проверенный путь; `webview_dir()` возвращает
  только производное от него значение. `lib.rs::setup` при ошибке профиля
  возвращает ошибку до `main_window` (WebView не создаётся). Тест
  `platform::paths::tests::profile_root_must_be_an_absolute_directory`.
- **W23 (FIXED-VERIFIED).** `AppLockPanel.svelte` определяет платформу:
  на Windows не показываются Touch ID и macOS-тексты, добавлены ключи
  `applock.hintWindows`/`applock.note1Windows`; подсказка больше не обещает
  сохранение SSH-сессий (при блокировке PTY завершаются). `+page.svelte`
  принимает Cmd+L на macOS и Ctrl+L на Windows. Все JS-тесты (`node --test
  tests/*.test.mjs`, включая i18n) прошли.

### Полная таблица W01–W23

| Дефект | Статус | Примечание |
| --- | --- | --- |
| W01 | FIXED-VERIFIED | журнал восстановления Backup, crash-тесты (§28) |
| W02 | FIXED-VERIFIED | эксклюзивная аренда Restore, тест импорта (§28) |
| W03 | FIXED-VERIFIED | no-replace публикация/конфликт отката (§28) |
| W04 | FIXED-VERIFIED | ReplaceFileW + возврат внешней правки config (§28) |
| W05 | FIXED-VERIFIED | дописывание known_hosts, тест двух хостов (§29) |
| W06 | FIXED-VERIFIED | алиас и Restore lease терминала (§29) |
| W07 | FIXED-VERIFIED | admission/revocation при запуске ConPTY (§29) |
| W08 | FIXED-VERIFIED | очистка кэша Sync при App Lock (§30) |
| W09 | FIXED-VERIFIED | invalidate/drain Sync в lifecycle (§30) |
| W10 | FIXED-VERIFIED | WTS/power события App Lock (§30) |
| W11 | FIXED-VERIFIED | named mutex + повторная сверка Credential Manager (§30) |
| W12 | FIXED-VERIFIED | SecureFs не переписывает существующие ACL (§28) |
| W13 | FIXED-VERIFIED | quiesce/лок слота локального SFTP (§30) |
| W14 | FIXED-VERIFIED | сохранение owner/DACL при замене (§30) |
| W15 | FIXED-VERIFIED | приватная подготовка/публикация ключей (§28) |
| W16 | FIXED-VERIFIED | tombstone до очистки upload (§30) |
| W17 | FIXED-VERIFIED | блокировка слота и повторный List (§30) |
| W18 | FIXED-VERIFIED | ограниченный буфер ConPTY и drain (§30) |
| W19 | FIXED-VERIFIED | доверенный resolver, Authenticode (embedded/catalog) + издатель + идентичность (§29) |
| W20 | FIXED-VERIFIED | Job Object для фоновых SSH-деревьев (§29) |
| W21 | FIXED-UNVERIFIED | Windows Agent реализован; живая разблокировка не проверялась — служба `Stopped/Disabled`, включение запрещено (§29/§30) |
| W22 | FIXED-VERIFIED | один проверенный путь профиля до WebView (§30) |
| W23 | FIXED-VERIFIED | платформенные тексты/жесты и честная подсказка (§30) |

### Финальный полный прогон

Задача `FernrufFullTest` (`LogonType Interactive`, `RunLevel Limited`),
`test-e.cmd -- --test-threads=1`, лог `E:\Development\Fernruf\fulltest.log`:

`test result: ok. 154 passed; 0 failed; 2 ignored; finished in 592.50s`

Ignored — opt-in тест пароля ConPTY против локального sshd и внешний
SFTP-тест с alias `fernruf-test`. Дополнительно на стенде запущены все
JS-тесты `tests/*.test.mjs` — `NODE_TESTS_OK`.

Целевые тесты новых исправлений до финального прогона (все passed):
`applock::tests::stale_second_instance_rechecks_shared_record_before_writing`,
`platform::windows::instance::tests::*`,
`platform::windows::session::tests::session_and_power_messages_update_lock_state`,
`sftp::filesystem::windows::tests::*` (4),
`sftp::tests_windows::local_overwrite_keeps_the_confirmed_version_or_restores_it`,
`sftp::upload::local_tests::retire_moves_to_completed_tombstone_before_cleaning`,
`platform::windows::conpty::io::tests::*`,
`platform::paths::tests::profile_root_must_be_an_absolute_directory`,
`sync::tests::cancelled_sync_releases_or_leaves_recoverable_intent`,
`sync::tests::astra_admission_barrier`.

## 31. Повторный аудит Windows — Backup и SSH config

N01, W01, W03, W04. Ошибки ReplaceFileW сохраняют recovery и staging, второй обмен удаляет только проверенный собственный снимок. Сравнение и удаление выполняются через один эксклюзивный handle. Повторный откат принимает уже возвращённый оригинал, обходит только начатые шаги. Ошибка очистки сохраняет Committed/RolledBack и блокирует SSH до успешного повтора, не запускает обратную транзакцию.

Стенд ssh 102, 6/6 PASS. Backup — обрыв после первой публикации, повторный обрыв при reconcile, конфликт очистки после commit. Config — внешняя правка, ошибка 1177 с перенесённым оригиналом (инъекция ошибки), вторая правка при возврате. Старые неоднозначные конфликты без доказанного состояния автоматически не разрешаются.

## 32. SFTP и SQLite

W13, W14, N04. Сравнение, перемещение и удаление выполняются по эксклюзивным дескрипторам. Оригинал временно получает уникальное имя в том же каталоге, сохраняет ACL. Скачивание получает DACL из живого объекта под контролем дескриптора. Восстановление сверяет политику, не назначает права из JSON. Старый формат слота читается, несовпадение дескриптора требует ручной проверки. N05. WAL/SHM создаются с приватной DACL до SQLite, существующие файлы только проверяются. Убраны две устаревшие строки исключений i18n.

ssh 102. Сначала 4 сбоя SFTP при смене каталога, контрольный прогон выявил смену флага защиты DACL. После сохранения родительского каталога 4/4 PASS — открытый писатель и ACL, подмена назначения rename, recovery со сверкой ACL, скачивание с конкурентной правкой. SQLite 2/2 PASS — чужой WAL, повторное открытие и retention. JS 1/1 PASS — список диагностик backend.

## 33. App Lock и точка остановки

W10, W11, N02. Глобальный mutex с областью по SID пользователя при запуске и операциях PIN. Фоновая сверка раз в секунду, повторное чтение под замками. Изменение записи отзывает поколение, терминалы и кэши, уведомляет UI. Событие lock сохраняется при быстром unlock, ошибки регистрации вызывают повтор и запрос блокировки.

Стенд ssh 102. После исправления ошибки компиляции LowerHex прошли 4/4 — конкурирующий дочерний процесс, устаревшая запись и отзыв epoch, задержка PIN после запуска, синтетические WTS и power. NOT RUN — разные интерактивные Windows-сеансы, реальная блокировка и сон. Нативная GUI-приёмка не заявляется. По просьбе владельца пауза перед блоком 4. Далее W19, W20, N03, W23, затем статический W21. Подробности в начале HANDOFF.md.

## 34. Повторный аудит Windows — блок 4

База 65a95a2. Перед изменениями сверены хеши исходников Rust с D:\Development\Fernruf. На стенд передана дельта Rust, интерфейс проверен в основном worktree.

- W19. Непосредственно перед spawn и CreateProcessW заново проверяются путь, ID и подпись OpenSSH. Открытые дескрипторы закрепляют каталог и файл на время запуска.
- W20. Windows ssh -G для деталей и предупреждений о пробросе использует ssh_runner, исходный Document, срок ожидания и Job Object. После проверки подписи повторяется допуск, между алиасами проверяется отзыв. После выхода лидера wait завершает оставшихся потомков и до 2 с ждёт пустого Job.
- N03. После shutdown ConPTY освобождает аренду под тем же mutex, что и attach_lease. Вкладка с завершившейся сессией может оставаться открытой.
- W23. Ctrl+Shift+L перехватывается в capture до xterm при настроенном App Lock. Ctrl+L остаётся терминалу. На macOS сохранён Cmd+L. Обновлены четыре перевода.

ssh 102, recheck-4.log — 7/7 PASS. Проверены альтернативный путь OpenSSH, завершение дерева и выход лидера, недопустимый алиас, отзыв документа и ssh -G -F none без соединения, явное закрытие и естественный выход с живой вкладкой. JS 4/4 PASS — два сценария клавиатуры и две проверки i18n. Прямой svelte-check без окружения не загрузил Vite. В окружении WORK1 npm run check прошёл, Svelte 0 ошибок и 0 предупреждений. Vite и SvelteKit отдельно предупреждают о JSON-импорте и config.alias. Реальный GUI с фокусом xterm — NOT RUN.

## 35. Блок 5 — W21, статическая проверка агента

**PARTIAL** по коду на 4f29ec7. Нативный агент и CredUI — **NOT RUN**, приёмка владельцем. В этом блоке код не менялся. Службы, ключи и записи агента не затрагивались.

- [auth.rs, строки 81–165](../../src-tauri/src/auth.rs#L81-L165) проверяет текущий алиас, получает конфигурацию через ssh -G, учитывает AddKeysToAgent и IdentityAgent, фильтрует доступные IdentityFile. [Строки 169–238](../../src-tauri/src/auth.rs#L169-L238) проверяют App Lock, берут аренду Restore и повторно подтверждают принадлежность ключа плану. Для confirm и срока передаются -c и -t, повторной попытки без ограничений нет. После добавления вызывается probe. Эффективность ограничений в Windows по исходникам Fernruf не установить.
- **Расхождение каналов.** [agent.rs, строки 29–53](../../src-tauri/src/platform/windows/agent.rs#L29-L53) запускает ssh-add -l с таймаутом 5 с, наследуя SSH_AUTH_SOCK. В [auth.rs, строки 222–227](../../src-tauri/src/auth.rs#L222-L227) при отсутствии явного выбора переменной она удаляется перед добавлением. Если у родителя она задана, успешный опрос не подтверждает доступность выбранного канала. В ветке явного SSH_AUTH_SOCK проверка в строках 107–114 пропускает любой абсолютный путь. Это шире требования [openssh.md §5](openssh.md#L152-L185) о проверенных именованных каналах. Причины недоступности службы не различаются. При создании ключа действует отдельный путь через [host_setup.rs](../../src-tauri/src/host_setup.rs#L583-L594) и ConPTY.
- **Буфер ввода.** [main.rs, строки 21–59](../../src-tauri/src/main.rs#L21-L59) использует CredUI с DO_NOT_PERSIST. После успешного ввода очищается буфер UTF-16. Копия String для stdout явно не очищается, а на ветке отказа выполняется exit до очистки. Утечка данных на диск не установлена.
- Для владельца остаётся проверка в интерактивном сеансе с уже работающим агентом и лабораторным ключом. Проверить совпадение канала опроса и добавления, отмену CredUI, применение confirm и lifetime. GUI-проверка Ctrl+L и Ctrl+Shift+L в терминале также остаётся отдельной.

## 36. W21 — единый канал агента и очистка CredUI

Исправлено по результатам §35 на базе c8c7dc8. В [agent.rs](../../src-tauri/src/platform/windows/agent.rs) AgentPipe выбирает локальный канал один раз для опроса и добавления. Явный IdentityAgent имеет приоритет. Значения SSH_AUTH_SOCK и $SSH_AUTH_SOCK требуют заданной переменной. Без явного выбора используется проверенная переменная либо стандартный канал, если переменной нет. Некорректное значение отвергается. В [auth.rs](../../src-tauri/src/auth.rs) сохранены запрет none, -c и -t без повтора с ослабленными условиями. В [host_setup.rs](../../src-tauri/src/host_setup.rs) добавление нового ключа через ConPTY получает тот же канал, что и опрос.

[askpass.rs](../../src-tauri/src/platform/windows/askpass.rs) кодирует ответ в выделенный заранее массив, пишет непосредственно в канал через WriteFile. Массивы имени, пароля UTF-16 и ответа UTF-8 обнуляются до выхода, включая отмену, ошибку кодирования и отказ записи. Дополнительная очистка в Drop. Строковых копий пароля в обработчике нет.

На ssh 102 четыре точечных теста прошли, журнал .build/recheck-21.log. Проверены выбор канала и окружение обеих команд и ConPTY, отказ для недопустимых путей, очистка буферов при синтетическом вводе и ошибках, разбор ограничений. Службу не включали. Живой агент, интерактивная CredUI и фактическое исполнение ограничений агентом — NOT RUN.

## 37. Регрессия W21 и синхронизация с macOS 0.8.6 RC

Полный прогон на ssh 102 выполнен один раз для a95abb36c3b458e3f678163d4c982aba04dc9e82 до изменения номера версии. Штатная интерактивная задача FernrufFullTest, cargo test --locked --lib -- --test-threads=1. Прошли 166, ошибок 0, пропущены 2, время 609,61 с. Лог E:\Development\Fernruf\fulltest.log. Оба ignored требуют внешних условий — локального sshd с паролем для ConPTY и лабораторного алиаса fernruf-test для SFTP. JS на том же стенде 120/120, npm run check — Svelte 0 ошибок и 0 предупреждений. Отдельно SvelteKit сообщает об устаревшем config.alias.

По дополнительному указанию владельца первая сборка 0.8.5 считается промежуточной. В [эталоне macOS f1acc159](https://github.com/dimadr/Fernruf/blob/f1acc1591959c3bf5d6a94e5d972593a993fdaa6/CHANGELOG.md#L3) RC обозначает стадию, версия артефактов 0.8.6. Сверены package.json, package-lock.json, src-tauri/Cargo.toml, Cargo.lock и tauri.conf.json. Изменены только шесть значений версии приложения. Название Fernruf, идентификатор com.dimadr.sshmanager, описание и автор совпадали. Версии зависимостей сохранены. Обновлён [openssh.md, §5](openssh.md#5-agent).

## 38. Windows 0.8.6 RC — финальные локальные артефакты

Единый коммит сборки `f84582589dffa97b9c9836b9234571c6c594df93`, ветка windows-foundation. На ssh 102 до сборки сверены хеши 174 отслеживаемых файлов. Единственное расхождение — src-tauri/src/host_setup/tofu/tests.rs, исключённый на Windows условием cfg(all(test, unix)). Существующую копию этого теста на стенде не перезаписывали.

Один вызов `node scripts/tauri.mjs build --bundles nsis --config D:\Development\Fernruf\.build\w21-086-tools.json -- --locked` с +crt-static. Настройка bundle.useLocalToolsDir=true оставляет кэш инструментов в каталоге сборки на D. Node 24.14.0, Tauri CLI 2.13.0, NSIS 3.13, nsis_tauri_utils 0.6.1. Лог .build/w21-086-package.log. Компиляция и makensis завершились успешно. Все 13 предупреждений Rust находятся в файлах вне изменений W21.

| Артефакт | FileVersion / ProductVersion | Байт | SHA-256 |
| --- | --- | ---: | --- |
| Fernruf.exe | 0.8.6 / 0.8.6 | 9 228 800 | `317dfafd032d4be21305a05b9de2cbdae47ee8b5a224f54ea3c928637fa88482` |
| Fernruf_0.8.6_x64-setup.exe | 0.8.6 / 0.8.6 | 3 331 811 | `cdc73da0498e2c037a753bee1fb5afb82b8e6053ff1dfcb3f40f2893939a3d88` |

- Каталог на Windows `D:\Development\Fernruf\.build\artifacts\0.8.6-RC-f845825\`. Локальные копии и SHA256SUMS в `.build/artifacts/0.8.6-RC-f845825/` относительно корня Windows worktree. Размеры и SHA-256 совпали на обеих машинах.
- Имя продукта Fernruf, BUNDLEID com.dimadr.sshmanager. Portable — копия ssh-manager.exe из release. NSIS использует тот же MAINBINARYSRCPATH. Оболочка установщика x86, приложение x64. После распаковки LZMA без запуска из 9 228 800 байт исполняемого файла различаются только три байта маркера Tauri BUNDLE_TYPE_VAR (UNK в Portable и NSS в NSIS). SHA-256 встроенного EXE `301ffb797468d182a53ff7b96c0ddb651b30be1bcd93b6363e39b08c5e0156c3`.
- Таблицы встроенной подписи PE пусты. Установка, удаление и GUI-приёмка — NOT RUN. Службу ssh-agent не включали. Push, tag и публикация не выполнялись.

## 39. Windows x64 · 0.9.0 Release · 2026-12-19T09:45:11+03:00

- База Windows 0.8.6 — `9ad29d6`. Немецкая локализация — `ff1e55b` и `6949fbd9bd69d15ad963544004ae54f6485bcc38`. Последний коммит содержит исходники сборки. Версии зависимостей сохранены.
- Четыре проверки на WORK1 прошли. Проверены полнота 742 ключей, параметры переводов, подстановка параметров в сообщениях Rust, переключение и сохранение Deutsch. С Linux `5a61830` совпадает 711 немецких строк. Сохранены 26 отдельных ключей и 5 особых формулировок для App Lock и Диспетчера учётных данных Windows.
- Стенд 102. Сборочный архив передан через SCP после прерывания потока SSH. SHA-256 архива `dee7e8b43a8f17f453370c8d8d8e99756bc84966ab44170b4bf253c78f99925f`. Исполняемые файлы получены одним вызовом Tauri с `--bundles nsis`, `--locked`, `+crt-static` и конфигурацией инструментов из §38. Node 24.14.0, Cargo 1.100.1, автономный режим Cargo. Тексты 13 предупреждений Rust совпадают с 0.8.6.
- Место хранения на 102 — `D:\Development\Fernruf\.build\release-090-6949fbd\artifacts`. На WORK1 — `/Volumes/WORK1/Development/releases/0.9.0/Windows/`. Контрольные суммы сверены между системами.
- Версия PE обоих файлов 0.9.0. В ZIP находится один `Fernruf.exe` x64, совпадающий с Portable. Оболочка NSIS x86 содержит приложение x64. После распаковки LZMA обнаружены только три отличающихся байта маркера Tauri (`UNK` и `NSS`). SHA-256 встроенного файла `2f3f2a80dd1824f1de49c896868c2e271bfd4dbdff7e32835786fc24641618f3`.
- Подписание Windows, установка, удаление, GUI-приёмка и полная регрессия не выполнялись. Публикации не было.

| Файл | Байт | SHA-256 |
| --- | ---: | --- |
| `Fernruf.exe` | 9228800 | `8af4fafe7be5911c0c7ebdcfdb988630ceb4416af52beb3e6a932262347b0874` |
| `Fernruf_0.9.0_x64-portable.zip` | 4263813 | `570797533d85fe236ee8195cd64d0abd3fa273dc231837f0f4e4f4afdd11240f` |
| `Fernruf_0.9.0_x64-setup.exe` | 3331471 | `250696572a9f5f075b1ea025c99a3a4df7f5320a60253674cf1091e42c1436e4` |
