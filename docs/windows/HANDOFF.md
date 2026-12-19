# Fernruf Windows x64 · 0.9.0 Release

Версия 0.9.0, ветка `windows-foundation`. Исходники `6949fbd9bd69d15ad963544004ae54f6485bcc38` на базе Windows `9ad29d6` (0.8.6). Сохранены изменения немецкого перевода из `ff1e55b`. В диалогах TOFU и App Lock для DE используются формулировки Windows. Логика приложения и версии зависимостей сохранены.

Проверки, пути и контрольные суммы приведены в [WORKLOG.md, §39](WORKLOG.md). Сборка 0.8.6 сохранена отдельно. Без публикации.

## Архив · Windows Stage 1

## Windows 0.8.6 RC после W21, 15.12.2026

Эта запись заменяет прежнюю сводку. Ветка windows-foundation. Исходная база повторного аудита 739c238, предыдущие исправления e675f90, c07b7b5, 65a95a2 и 4f29ec7. См. [WORKLOG.md, §31–38](WORKLOG.md) и [openssh.md, §5](openssh.md#5-agent).

W21 исправлен в a95abb3. Для проверки и добавления ключа закрепляется один локальный канал. Некорректный адрес отвергается. Ограничения confirm и lifetime передаются без повтора с ослабленными условиями. Windows askpass очищает массивы UTF-16 и UTF-8 до завершения процесса, в том числе при отмене и ошибке.

Единственный полный прогон на a95abb3 до синхронизации версии — Windows Rust 166 прошли, 0 ошибок, 2 ignored. JS 120/120, svelte-check 0 ошибок и 0 предупреждений. В f845825 изменены только номер приложения и документация. Как в macOS f1acc159, номер версии 0.8.6, стадия RC.

Финальная локальная сборка из f84582589dffa97b9c9836b9234571c6c594df93. В .build/artifacts/0.8.6-RC-f845825/ лежат Fernruf.exe и Fernruf_0.8.6_x64-setup.exe. Размеры, SHA-256 и сравнение содержимого NSIS приведены в §38 WORKLOG. Оба файла без подписи. Сборку 0.8.5 из предыдущих записей не использовать для приёмки. Публикации не было.

Стенд ssh 102. Рабочие файлы только в D:\Development и E:\Development. Владелец разрешил неизбежное использование компонентов ОС при SSH и тестах. Не включать ssh-agent, не менять safe.directory, службы и системные настройки. Полный прогон Windows требует интерактивного сеанса для Credential Manager. Повторно без необходимости не запускать.

NOT RUN — работающий агент с лабораторным ключом, реальный диалог CredUI, поддержка нестандартного канала самим OpenSSH и исполнение confirm/lifetime агентом. Из предыдущей приёмки остаются Ctrl+Shift+L и Ctrl+L при фокусе в xterm, события WTS и сна, разные интерактивные Windows-сеансы. Установка и удаление NSIS не проверялись.

## Исторические записи до W21

Дата: 2026-12-07; обновлено: 2026-12-15
Ветка: `windows-foundation`
База: `1f0db3b` (0.8.2); поверх — merge upstream `v0.8.5` (`fe9c5ac`, коммит `91e2deb`)
Worktree: `/Volumes/WORK1/Development/Windows`
Исходный worktree: `/Volumes/WORK1/Development/projects/ssh-manager` — не изменялся; там остаётся незакоммиченная работа GLM-5.4 по 0.8.3 (FR-011/FR-012).
Нативный стенд: `ssh 102`, Windows 11 Pro `10.0.26300` x64, пользователь `dimadr`, компьютер `DMITRY`, русская локаль; рабочая копия `D:\Development\Fernruf`.
Подробный журнал работ, ошибок и проверок: `docs/windows/WORKLOG.md`.

Статус на 2026-12-15: Stage 0 lab закрыт (9/9 unit, 8/8 integration,
`degraded=false`). В Windows включены SecureFs, ConPTY/Job,
`backup`, `host_setup`, `workspace_snapshot`, `sftp` и `sync`; upstream 0.8.5
влит. Полный Rust-набор в обычном интерактивном сеансе — 132 passed,
0 failed, 2 ignored; FR-011/FR-012 проверены на реальном
`OpenSSH_for_Windows_9.5p2` (`WORKLOG.md` §26). NSIS собран (§27:
`Fernruf_0.8.5_x64-setup.exe`, 3 272 589 байт, без подписи); установка не
выполнялась, потому что per-user NSIS пишет в профиль на `C:` и нужно
отдельное разрешение. Portable exe пересобран 15.12 (§27: 9 055 232 байта,
SHA-256 `CC4F0B86…E5A604C5`, без подписи). По финальному аудиту
`FERNRUF-WINDOWS-FINAL-AUDIT.md` закрыты W01–W20 и W22–W23
(`WORKLOG.md` §28–§30): журнал восстановления Backup, аренда Restore,
безопасная публикация/откат и config, сохранение ACL, приватная
подготовка ключей, дописывание `known_hosts`, проверки алиаса/аренды и
запуска ConPTY, очистка кэша и lifecycle Sync, WTS/power-события и
межпроцессная блокировка App Lock, защита локального SFTP от открытого
писателя и сохранение DACL, порядок завершения upload, блокировка
слотов recovery, ограниченный буфер ConPTY, доверенный разрешатель и
подпись OpenSSH, Job Object для фоновых SSH-деревьев, единый проверенный
путь профиля и платформенные тексты App Lock. W21 остаётся
FIXED-UNVERIFIED: поддержка Windows SSH Agent реализована без запуска
службы, но живая разблокировка не проверялась — служба `ssh-agent` на
стенде `Stopped/Disabled`, включение запрещено. Полный Rust-набор:
154 passed, 0 failed, 2 ignored; JS-тесты: все прошли. Остаются внешний
SFTP E2E к Windows OpenSSH, проверка установщика и проверка W21 на
машине с работающим агентом. Актуальный статус и история —
`WORKLOG.md`, раздел «Stage 1 — Current Status», §18–30.

Добавлено 13.12, вечер: причина регрессии SSH 0.8.5 установлена и
исправлена (`49410ca`: пропуск операций стал разделяемым, как на Unix);
добавлен изолированный профиль `FERNRUF_DATA_DIR` (`5a07729`); собран
`.build\glm\Fernruf.exe`. GUI подтвердил успешное подключение
(`fernruf-test ☆` → `Terminal`, `terminals=1`, приглашение
`dimadr@DMITRY C:\Users\dimadr>`); грабли: Win32-OpenSSH берёт домашний
каталог из токена пользователя, а не из `USERPROFILE`/`HOME`.

Добавлено 14.12: коммит `02c8e09` — первая партия паритета с macOS 0.8.6 RC.
Включены `sync` на Windows (нативный `LockFileEx`-guard хранилища, endpoint
`hostname` в ключе блокировки, точки ASTRA и барьер допуска), App Lock через
Windows Credential Manager, проверяемое переименование SFTP и надгробие
журнала загрузки, отзыв превью backup, привязка подтверждений TOFU к
документу, освобождение аренды восстановления терминала. Проверено на стенде:
`sync::tests::` (включая ASTRA), `applock::tests::` 13/13,
`sftp::tests_windows` 5+1 ignored, `host_setup::windows_tests` 3/3,
`node --test` i18n 7/7 и permissions 1/1. Собрана релизная сборка:
`.build\glm\Fernruf.exe` (14.12.2026 12:51:34, 9 029 632 байта) скриптом
`.build\build-release.cmd`. Временная задача `FernrufGui` удалена, процесс
PID 8960 остановлен. Подробности — `WORKLOG.md`, §23–24.

Добавлено 15.12: коммит `06227e4` — FR-011/FR-012 подтверждены на реальном
`ssh.exe` 9.5p2: opt-in ConPTY-тест пароля (приглашение, отсутствие эха,
resize, код 255) и классификатор слов Windows OpenSSH (refused/timeout/DNS/
auth/hostkey/changed). Добавлен native-тест `probe_exclusive`; попутно
исправлена классификация sharing violation по Win32-коду. Полный набор
после правок — 132 passed, 0 failed, 2 ignored. Собран NSIS-установщик
(§27). Push, tag, release не выполнялись.
Push, tag, release не выполнялись; `main` и macOS-worktree не изменялись.

## 1. Цель этапа

Начать практическую Windows-версию Fernruf с изолированного worktree, не
затрагивая macOS-ветку 0.8.3:

- определить границы платформенных адаптеров;
- доказать ConPTY + Job Object на реальном коде;
- подготовить OpenSSH-обнаружение и проверку агента;
- записать фактический результат, а не предполагаемый.

PoC не является продуктовой интеграцией и не меняет Cargo-манифесты продукта.

## 1.1 Платформенный разрез после merge 0.8.5

- `backup.rs`: общий формат, предпросмотр и UI. Unix-ветка использует
  журнал `backup/transaction.rs`; Windows-ветка — staged-файлы,
  `replace_temp` и откат. Обе снимают `FileVersion` целей и повторно
  проверяют их перед публикацией (TOCTOU).
- `backup/transaction_windows.rs`: private lock
  `~/.fernruf-restore-v1/access`, `pending() = false`, no-op
  `backup_reconcile` для общей панели настроек.
- `host_setup.rs`: Unix — upstream staged keygen и journal exchange;
  Windows — SecureFs keygen, `replace_file` и приватные каталоги.
  `read_config`, `public_key`, `rotate_config_backups`, `preview` и
  `target_state` имеют отдельные `cfg`-реализации.
- `ssh_config.rs`: `ssh_aliases` возвращает `{aliases, revision}` и
  сериализует чтение через `transaction::access`; Windows нормализует
  обратные слэши в Include-путях. Проверка `ssh -G` в тесте — `cfg(unix)`.
- `terminal.rs`: Windows ConPTY/Job; Unix `portable-pty` и lease.
- `sftp`: общий транспорт и UI; `filesystem.rs` разделён на общий слой,
  Unix descriptor-relative backend и Windows native backend (pinned
  directory handles, `LocalStamp`, no-replace `MoveFileExW`, DACL/reparse
  checks). Ключ журнала — Credential Manager, блокировка журнала — lock
  file + byte-range lock, `retire` снимает lock до удаления файлов.
- `lib.rs`: `sync` остаётся `cfg(unix)`; `sftp` и backup-команды доступны
  на обеих платформах.

## 2. Что сделано

- Создан linked worktree `/Volumes/WORK1/Development/Windows` на новой ветке
  `windows-foundation` от `1f0db3b`; исходное дерево не тронуто.
- Установлен Rust target `x86_64-pc-windows-msvc`; сеть и crates.io работают.
- Создан отдельный lab-crate `lab/conpty-job` (не часть `src-tauri`).
- Реализованы ConPTY, Job Object, IOCP-учёт, синхронные pipe-потоки,
  отменяемое завершение, suspend-fallback и проверка утечек HANDLE.
- Добавлены Windows integration-тесты, включая breakaway и лидера с потомком.
- Добавлен read-only `scripts/windows/openssh-probe.ps1`.
- Добавлены `docs/windows/openssh.md`, `docs/windows/BUILD.md`,
  `docs/windows/ci/windows-foundation.yml` (неактивный шаблон).
- Добавлен скелет `src-tauri/src/platform/{mod.rs,windows/mod.rs,macos/mod.rs}`
  и одна строка `mod platform;` в `lib.rs`; поведение macOS не менялось.
- В `.gitignore` добавлен `/.build/`.
- Нативно на `ssh 102` проверены lab-тесты, `cargo fmt`, `cargo clippy`,
  smoke-run и read-only OpenSSH probe; результат ниже.
- Rust поставлен standalone в `D:\Development\tools\rust` (1.100.1), потому что
  rustup на exFAT падает на создании hardlink. `CARGO_HOME`, `TEMP` и `TMP`
  вынесены на `D:`; на `C:` ничего не устанавливалось.
- Исправлены дефекты, найденные только нативно:
  `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` теперь получает само значение `HPCON`;
  pipe-концы закрываются после `CreateProcessW`; child получает
  `STARTF_USESTDHANDLES` с невалидными std-handle; `read_until` сохраняет
  байты после маркера в `pending`; тесты размера консоли больше не зависят от
  локализованного `mode con`.
- `cargo check --locked --lib` для продукта запущен нативно с MSVC; зависимости,
  включая bundled SQLite, собрались, после чего product crate упал на
  `window_geometry.rs` (см. §5.3).

## 3. Реализованные гарантии PoC

- **Job до первой инструкции.** Предпочтительный путь:
  `STARTUPINFOEXW` + `PROC_THREAD_ATTRIBUTE_JOB_LIST`, `bInheritHandles=false`.
  После `CreateProcessW` вызывается `IsProcessInJob`; при `false` или ошибке
  запроса процесс завершается.
- **Разрешённый fallback.** `CREATE_SUSPENDED` → `AssignProcessToJobObject` →
  повторная `IsProcessInJob` → `ResumeThread`. Любая ошибка до resume
  завершает процесс; resume не выполняется. `ResumeThread` должен вернуть
  previous suspend count `1`; `0` или `>1` считаются нарушением и завершают
  процесс.
- **Breakaway запрещён.** Не выставляются
  `JOB_OBJECT_LIMIT_BREAKAWAY_OK` и
  `JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK`. Тест запускает helper, который
  просит `CREATE_BREAKAWAY_FROM_JOB`, и ожидает `ERROR_ACCESS_DENIED (5)`.
- **Дерево, а не PID.** `KILL_ON_JOB_CLOSE`; `TerminateJobObject`;
  `wait_empty` опрашивает `JOBOBJECT_BASIC_ACCOUNTING_INFORMATION.ActiveProcesses`,
  а не полагается только на сообщение `JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO`.
- **Учёт Job.** IOCP ассоциирован с Job; сообщения считаются как подсказки,
  `active_processes` всегда из `QueryInformationJobObject`.
- **Синхронный ConPTY.** Отдельные blocking reader/writer threads; для
  отмены хранится thread handle и вызывается `CancelSynchronousIo`, а не
  `TerminateThread`.
- **Ограниченное завершение.** `ClosePseudoConsole` выполняется на отдельном
  потоке с deadline; при превышении сессия помечается `degraded`, а не
  блокируется навсегда. Reader продолжает дренаж до EOF или deadline.
- **HANDLE RAII.** Все HANDLE в `OwnedHandle`; атрибутные значения живут до
  `DeleteProcThreadAttributeList`; тест сравнивает `GetProcessHandleCount`
  до и после шести сессий.

Нативно на Windows 11 `26300` подтверждено:

- `strategy=AttributeJobList`, `in_job=true`; fallback не потребовался;
- `descendant_process_is_in_the_job` и
  `leader_exit_does_not_orphan_descendant` проходят;
- breakaway helper получает `ERROR_ACCESS_DENIED (5)`;
- HANDLE не растут: `before=103 after=103` на шести сессиях;
- `ResizePseudoConsole(120, 40)` виден дочернему процессу как `120x40`
  (`console_size.exe`, `GetConsoleScreenBufferInfo`);
- teardown с живым child укладывается в deadline и даёт `degraded: false`;
- `read_until` не теряет байты после маркера (два unit-теста на pending-buffer).

## 4. Файлы

| Путь | Назначение |
| --- | --- |
| `lab/conpty-job/Cargo.toml` | отдельный crate; `windows 0.101` только для Windows |
| `lab/conpty-job/src/win/session.rs` | ConPTY, Job-атрибут, fallback, close report, pending-buffer |
| `lab/conpty-job/src/win/job.rs` | Job, IOCP, accounting, bounded worker |
| `lab/conpty-job/src/win/io.rs` | reader/writer threads, cancellation |
| `lab/conpty-job/src/win/handles.rs` | RAII HANDLE и attribute list |
| `lab/conpty-job/src/win/mod.rs` | ошибки, системный каталог, выбор shell |
| `lab/conpty-job/src/cmdline.rs` | Windows quoting, unit-тесты |
| `lab/conpty-job/src/main.rs` | интерактивный smoke-run |
| `lab/conpty-job/src/bin/breakaway_child.rs` | helper для breakaway-теста |
| `lab/conpty-job/src/bin/console_size.rs` | locale-independent размер консоли для тестов |
| `lab/conpty-job/tests/poc.rs` | 8 Windows integration-тестов |
| `scripts/windows/openssh-probe.ps1` | read-only диагностика OpenSSH |
| `docs/windows/openssh.md` | доверие, пути, агент, FR-011/FR-012, нативные findings |
| `docs/windows/BUILD.md` | нативная сборка и запуск |
| `docs/windows/ci/windows-foundation.yml` | неактивный manual-only шаблон |
| `src-tauri/src/platform/mod.rs` | границы PtySystem/ProcessTree + карта подсистем |
| `src-tauri/src/platform/windows/mod.rs` | маркер Windows-адаптеров |
| `src-tauri/src/platform/macos/mod.rs` | маркер: macOS остаётся эталоном |

Временный `lab/conpty-job/tests/diag.rs` использовался для диагностики и
удалён; в коммит он не входит.

## 5. Что фактически проверено

### 5.1 macOS arm64, кросс-проверка (ранее в этой ветке)

```text
cargo fmt --all -- --check
  -> OK

cargo test
  -> 7 unit tests passed (cmdline)
  -> integration tests: 0 on macOS (файл под #![cfg(windows)])

cargo check --target x86_64-pc-windows-msvc --all-targets
  (lab/conpty-job)
  -> OK

rustc --edition 2024 --target x86_64-pc-windows-msvc
  --crate-type lib --emit metadata src-tauri/src/platform/mod.rs
  -> OK (скелет компилируется как отдельный модуль)

cargo check --target x86_64-pc-windows-msvc --lib
  (src-tauri, продукт)
  -> failed в libsqlite3-sys: bundled SQLite компилируется clang'ом
     с --target=x86_64-pc-windows-msvc, macOS SDK не содержит
     Windows-заголовков; ошибка "stdlib.h file not found".
```

Эти строки фиксируют кросс-проверку, а не нативный runtime. Нативный запуск
ниже использует MSVC и реальный Windows.

### 5.2 Нативный lab: Windows 11 x64, build 26300

Окружение:

```text
rustc 1.100.1 (20ddd0171 2026-11-25)
host: x86_64-pc-windows-msvc
cargo 1.100.1 (3acc79c0c 2026-11-05)
```

Команды (в `cmd.exe` на `ssh 102`):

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
9 unit tests passed (7 cmdline + 2 pending-buffer)
8 integration tests passed, 0 failed
handle_count_is_stable_across_sessions: before=103 after=103
integration suite: finished in 4.10s

cargo clippy --locked --all-targets -- -D warnings  -> exit 0
cargo fmt --all -- --check                          -> exit 0
```

Smoke-run:

```text
shell: C:\WINDOWS\system32\WindowsPowerShell\v1.0\powershell.exe ["-NoLogo"]
pid=6208 strategy=AttributeJobList in_job=true
POC_MAIN_OK
POC_RESIZED

CloseReport {
    job_terminate_ok: true,
    job_empty: true,
    active_processes: 0,
    pseudo_console_closed: true,
    reader_joined: true,
    writer_joined: true,
    drained_bytes: 32,
    elapsed: 11.4882ms,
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

`exit=259` (`STILL_ACTIVE`) для живого shell — ожидаемое состояние; он не
означает ошибку. Полный вывод smoke-run сохранён в
`.build/smoke.txt` (локальный ignored-артефакт).

### 5.3 Нативный product check

```bat
cd /d D:\Development\Fernruf\src-tauri
set PATH=D:\Development\tools\rust\bin;%PATH%
set CARGO_HOME=D:\Development\tools\cargo-home
set CARGO_TARGET_DIR=D:\Development\Fernruf\.build\product-target
set TEMP=D:\Development\tmp
set TMP=D:\Development\tmp
cargo check --locked --lib
```

Зависимости, включая bundled SQLite, собрались нативно; check дошёл до
`ssh-manager` и завершился двумя ошибками:

```text
error[E0425]: cannot find function `private_file` in module `local`
  --> src\window_geometry.rs:57:27
  --> src\window_geometry.rs:64:27
note: found an item that was configured out
  --> src\local.rs:75:8
   | #[cfg(unix)]
   | pub fn private_file(path: &Path, create: bool) -> std::io::Result<std::fs::File>
```

Дополнительно два warning'а:

```text
warning: unused import: `fs::File`            src\terminal.rs:4
warning: variable does not need to be mutable src\terminal.rs:393
```

Ранее по чтению кода предполагалось, что первым упадёт `host_error.rs`
из-за `host_setup::connection_failure`. Нативный check это не подтвердил:
`host_error.rs` компилируется, а первая ошибка — `window_geometry.rs` /
`local::private_file`. Это фактическая поправка к предыдущему handoff.

`libsqlite3-sys` на нативном MSVC не был блокером; прежняя ошибка
`stdlib.h file not found` относилась к кросс-компиляции с macOS clang.
Tauri/WebView2/NSIS и фронтенд в этом check не участвовали.

### 5.4 OpenSSH probe

Скрипт запущен read-only как обычный пользователь:

```bat
cd /d D:\Development\Fernruf
powershell -NoProfile -ExecutionPolicy Bypass -File scripts\windows\openssh-probe.ps1 -OutputPath D:\Development\tmp\openssh-probe.txt
```

Время отчёта: `2026-12-07T20:38:26+03:00`. Факты:

| Параметр | Значение |
| --- | --- |
| `ssh.exe` | `C:\WINDOWS\System32\OpenSSH\ssh.exe`, 1 256 448 bytes |
| Версия | `OpenSSH_for_Windows_9.5p2, LibreSSL 3.8.2` |
| Product version | `OpenSSH_9.5p2 for Windows` |
| SHA-256 | `98D447730047F5DF91373E852D057928A921C3D1E89938700AB656BA84B19DC8` |
| Authenticode | `Valid`, signer `CN=Microsoft Windows, O=Microsoft Corporation` |
| Signer thumbprint | `667BBA1E1F478221AA65DE4F75187A751B03A453` |
| PATH | только `C:\WINDOWS\System32\OpenSSH\ssh.exe`; CWD-shadow нет |
| `ssh-keygen.exe`, `ssh-add.exe`, `ssh-agent.exe` | та же версия, `Valid`, Microsoft |
| Служба `ssh-agent` | `Stopped`, start type `Disabled` |
| Процесс агента / pipe | процессов нет; `openssh-ssh-agent` отсутствует |
| `SSH_AUTH_SOCK` | не задан (ожидаемо для Windows-агента) |
| `ssh-add -l` | `exit=2`, `Error connecting to agent: No such file or directory` |
| `.ssh` | `C:\Users\dimadr\.ssh`, owner `Dmitry\dimadr` |
| ACL `.ssh` | inherited FullControl: `NT AUTHORITY\СИСТЕМА`, `BUILTIN\Администраторы`, `Dmitry\dimadr` |
| Weak ACL | `none` для `.ssh`, `.ssh\config`, `.ssh\known_hosts` |
| `config` / `known_hosts` | 6 564 / 28 721 bytes, существуют |
| System-wide config | `C:\ProgramData\ssh\ssh_config` и `ssh_config.d` отсутствуют |
| `SSH_ASKPASS`, `DISPLAY`, `GIT_SSH`, `GIT_SSH_COMMAND` | не заданы |

Скрипт не читал приватные ключи и не менял службу, ACL, конфиг или
переменные. Агент намеренно не включался.

Нативный отчёт сохранён в `.build/openssh-probe.txt` (локальный ignored-
артефакт). В ходе проверки исправлено представление `ssh -V` и `ssh-add -l`
в PowerShell 5.1: native stderr больше не превращается в
`NativeCommandError`, версия и код выхода читаются как текст.

### 5.5 Что не запускалось

- FR-011: реальный password prompt в ConPTY, эхо, Backspace, resize.
- FR-012: матрица refused/timeout/DNS/auth/hostkey на Windows `ssh.exe`.
- `ssh -G` и фактическая приёмка всех аргументов на 9.5p2.
- `ssh-add -c` / `-t`, running/empty agent, persistence после reboot/logon.
- ProxyJump/ProxyCommand hijack и quoting.
- Tauri/WebView2/NSIS, иконки, installer, фронтенд.
- Антивирус/медленная машина и длительный soak (HANDLE-тест покрывает шесть
  сессий, не часы работы).

### 5.6 Аудит Job Object и ClosePseudoConsole

Проверены пять пунктов первичного аудита; код менялся только там, где
fail-closed путь был неполным.

| Риск | Реализация | Нативное подтверждение |
| --- | --- | --- |
| Race между `CreateProcessW` и назначением в Job | `PROC_THREAD_ATTRIBUTE_JOB_LIST` в attribute list, `bInheritHandles=false`; массив job-handle и attribute list живут до конца `CreateProcessW`. В этом пути пост-спавн назначения нет. | `descendant_process_is_in_the_job` видит `active >= 2`; `breakaway_is_denied` получает `code=5`. |
| Безопасность fallback | `CREATE_SUSPENDED` → `AssignProcessToJobObject` → `IsProcessInJob` → `ResumeThread`; при любой ошибке — `TerminateProcess`, resume не выполняется. | `suspended_fallback_attaches_before_resume` проходит: `strategy=SuspendedAssign`, `in_job=true`, shell отвечает только после resume. |
| Завершение при ошибке назначения | Ошибка `AssignProcessToJobObject`, `IsProcessInJob=false`, ошибка `IsProcessInJob`, ошибка `ResumeThread` и `previous != 1` завершают процесс. | Нормальные пути покрыты тестами; принудительная инъекция отказа Win32 не выполнялась. |
| `KILL_ON_JOB_CLOSE` и дерево | Флаг выставлен в `Job::new`; `TerminateJobObject` и `wait_empty` по `ActiveProcesses`; `Drop` повторно завершает Job. | `leader_exit_does_not_orphan_descendant`, `descendant_process_is_in_the_job`; `active_processes=0` в `CloseReport`. |
| Зависание `ClosePseudoConsole` | Закрытие на отдельном потоке с deadline; reader дренирует параллельно; по истечении deadline — `degraded`, а не блокировка. | `close_is_bounded_with_a_running_child`: close с живым child уложился в bound, отчёт чистый; smoke `degraded=false`. |

Найденный дефект: в пути `AttributeJobList` и fallback ошибка
`IsProcessInJob` (`Err`, а не `false`) возвращалась через `?` без
`TerminateProcess`; процесс мог остаться жив, а контейнер — недоказанным.
Добавлен `process_in_job_or_terminate`: при ошибке запроса child завершается,
затем возвращается ошибка. Дополнительно fallback теперь требует
`ResumeThread` previous count `1`; `0` означает, что child уже мог исполнять
код до назначения, `>1` — что он ещё приостановлен. Оба случая завершают
процесс.

Повторный нативный прогон после исправления:

```text
9/9 unit tests passed
8/8 integration tests passed
targeted 5/5 (descendant, leader exit, breakaway, fallback, bounded close)
cargo clippy --locked --all-targets -- -D warnings -> exit 0
cargo fmt --all -- --check -> exit 0
smoke CloseReport: degraded=false, active_processes=0, errors=[]
```

Ограничение: сбой `IsProcessInJob`/`ResumeThread` не инжектировался — для
этого пришлось бы менять публичный API или подменять Win32. Штатные пути
проверены нативно, аварийные пути завершают процесс по коду.

## 6. Что осталось непроверенным

Перечисленное выше — не «сделано по документации», а реальные пробелы:

- поведение `ClosePseudoConsole` под длительной нагрузкой и на других
  сборках Windows 11 (проверена только 26300);
- `IsProcessInJob` при вложенных Job, если сам Fernruf уже в Job;
- `CancelSynchronousIo` при подвисшем `ReadFile`/`WriteFile` (тесты
  завершения проходят, но не гарантируют все состояния драйвера);
- доставка Job-сообщений через IOCP под нагрузкой (проверены базовые
  `new_processes`/`exit_processes`);
- OpenSSH-сценарии FR-011/FR-012, агент и ключевые ACL на реальном `ssh.exe`;
- удалённый SFTP к Windows OpenSSH server: сервер сообщает синтетические
  `0666`/`0777`, поэтому клиент fail-closed не подтверждает `0600`;
- `sync`, `applock`, Tauri bundle и NSIS.

## 7. Блокеры

1. ~~`sync` всё ещё Unix-only.~~ Снято 14.12 (`02c8e09`): Windows-guard
   на `LockFileEx`, ASTRA-тесты зелёные.
2. ~~`applock.rs`: заглушка `PlatformStore`.~~ Снято 14.12: Windows
   Credential Manager, см. §23. Ограничение: в повышенном токене
   `CRED_PERSIST_LOCAL_MACHINE` возвращает `0x80070520`; приложение
   работает per-user без повышения.
3. **OpenSSH-агент выключен.** Служба `ssh-agent` — `Stopped`/`Disabled`.
   FR-011/FR-012 проверены 15.12, а key-agent сценарии (`ssh-add -c/-t`)
   нет. Включать службу без разрешения владельца нельзя.
4. **Windows OpenSSH как SFTP-сервер.** Синтетические Unix-права не
   позволяют подтвердить `0600`; клиент отказывает, это осознанный
   fail-closed. Внешний SFTP E2E к Windows OpenSSH не выполнен.
5. **NSIS.** Portable `Fernruf.exe` собран и проверен в GUI; установщик
   собирается 15.12, после сборки нужны установка, запуск и удаление на
   стенде.
6. **Среда сборки на exFAT.** `rustup` не работает из-за hardlink; нужен
   standalone Rust или NTFS-раздел. Cargo не распаковывает некоторые crates
   с mtime 1970 (`os error 87`); помогает предварительная распаковка
   `tar.exe -xmf` и `.cargo-ok`. Это ограничение стенда, не продукта.
7. **Символические ссылки без developer mode** не создаются (`1314`);
   соответствующие тесты пропускаются, а не падают.

## 8. OpenSSH и FR-011/FR-012

- Нативно подтверждено: системный `ssh.exe` — 9.5p2, подписан Microsoft,
  Authenticode `Valid`, PATH не подменён, CWD-shadow отсутствует.
- `.ssh` и его `config`/`known_hosts` не имеют weak ACE из проверяемого
  набора (`Everyone`, `BUILTIN\Users`, `Authenticated Users`, `INTERACTIVE`);
  владелец — `dimadr`. Это не отменяет требование явной DACL для файлов,
  которые создаёт Fernruf, и не доказывает, что `ssh.exe` примет ключ.
- Агент выключен: `ssh-add -l` возвращает 2, pipe отсутствует. Fernruf должен
  различать stopped/disabled/running/empty и не запускать службу сам.
- `ssh -V` пишет в stderr; на PowerShell 5.1 это error record. Probe теперь
  вызывает его через `cmd.exe` и сохраняет чистую строку. Продуктовый
  resolver должен читать stderr как данные, а не как сбой PowerShell.
- FR-011 в 0.8.3: запись `PreferredAuthentications password,keyboard-interactive`
  и `PubkeyAuthentication no`; пароль вводится пользователем в PTY; приложение
  его не хранит и не передаёт. На Windows подтверждено 15.12: приглашение
  появляется в ConPTY, ввод не эхом, resize не ломает сессию, отказ даёт код
  255 (`WORKLOG.md` §26). Backspace отдельно не проверялся.
- FR-012: классификатор опирается на английские слова OpenSSH и код 255.
  Матрица реального 9.5p2 снята 15.12 (refused/timeout/DNS/auth/hostkey/
  changed, CRLF, локальный DNS-хвост) и закреплена тестом
  `windows_openssh_error_words_are_classified`, см. §26.
- `ssh -G` с приватным staging-DACL подтверждён тестом
  `save_remove_and_backup_work_on_windows`. `Include`/`Match`,
  ProxyJump/ProxyCommand и `known_hosts` CRLF остаются непроверенными; см.
  `docs/windows/openssh.md`.
- Работа GLM не дублируется: macOS-код FR-011/FR-012 не менялся; Windows-ветка
  только описывает адаптацию и фиксирует probe.

## 9. Границы платформы

`src-tauri/src/platform/mod.rs` содержит только `std`-типы и два реально
проверяемых контракта: `PtySystem`/`PtySession` и
`ProcessTree`/`ManagedChild`. Остальные семь подсистем перечислены таблицей с
владельцами и будущими файлами: `SecureFs`, `SecretStore`, `Biometric`,
`SessionEvents`, `OpenSsh`, `LocalFs`, `Paths`.

`platform/windows/mod.rs` и `platform/macos/mod.rs` — маркеры: macOS-код не
переносился, Windows-реализация ждёт PoC-gate. В `lib.rs` добавлена одна
строка `mod platform;`; поведение приложения не изменилось.

## 10. Принятые решения и отклонения

- Lab вынесен в отдельный crate, чтобы не трогать Cargo-манифесты продукта до
  доказательства примитивов.
- HANDOFF положен в `docs/windows/HANDOFF.md`, а не в корень: корневой
  `HANDOFF.md` принадлежит текущему macOS-этапу 0.8.3.
- ConPTY-каналы синхронные; overlapped I/O для них не используется.
- `ClosePseudoConsole` ограничен deadline; при превышении — degraded report.
- `Auto` переходит на suspended-fallback только по
  `Error::UnsupportedAttribute`; прочие ошибки не маскируются. Коды 50/87/120
  считаются признаком неподдерживаемого атрибута; на Windows 11 атрибут
  поддерживается, поэтому путь фактически не срабатывает.
- Integration-тесты сериализованы мьютексом: иначе HANDLE-тест видит сессии
  соседних тестов.
- CI-шаблон лежит вне `.github/workflows` и имеет только
  `workflow_dispatch`; Actions не запускались.
- `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` получает `HPCON` как значение
  (`lpValue`), а `PROC_THREAD_ATTRIBUTE_JOB_LIST` — указатель на массив
  job-handle. Смешивать эти формы нельзя: первая ошибка давала дочернему
  процессу `0xC0000142` (`STATUS_DLL_INIT_FAILED`).
- Pipe-концы pseudoconsole закрываются после `CreateProcessW`; дочерний
  процесс получает `STARTF_USESTDHANDLES` с `INVALID_HANDLE_VALUE`, чтобы не
  унаследовать перенаправленные stdio родителя.
- Проверка Job после `CreateProcessW` fail-closed: `IsProcessInJob=false` и
  ошибка запроса завершают child; fallback требует `ResumeThread` previous
  suspend count `1`, иначе процесс завершается.
- `read_until` хранит хвост после маркера в `pending`; `read_available` и
  следующий `read_until` его видят, `close` учитывает его в `drained_bytes`.
- В тестах размер консоли читается `console_size.exe` через
  `GetConsoleScreenBufferInfo`, а не парсится локализованный `mode con`.
- На стенде используется standalone Rust 1.100.1 на `D:`; rustup отвергнут
  из-за exFAT hardlink. `CARGO_HOME`/`TEMP`/`TMP` также на `D:`.
- OpenSSH probe только читает; служба агента не включалась, ACL и конфиг не
  менялись.

## 11. Следующий этап

Актуальный статус Stage 1 ведётся в `WORKLOG.md`, раздел
«Stage 1 — Current Status». Stage 1.1 (SecureFs, system OpenSSH paths) и
Stage 1.2 (ConPTY + Job Object) и Stage 1.3 в части `backup`/`host_setup`/
`workspace_snapshot`/`sftp` закрыты; отдельная незакрытая задача —
native `ssh -G`-тест с корректным private DACL, а не исключение из
Windows-тестов.

1. ~~Исправить `window_geometry.rs`/`local::private_file`~~ — выполнено в
   Stage 1.1 (`18f12d0`).
2. ~~Заменить `portable-pty` в `terminal.rs` на ConPTY; подключить Job
   Object и bounded close~~ — выполнено в Stage 1.2 (`4f5f2a9`); macOS
   остался на `portable-pty`.
3. ~~Stage 1.3: портировать `backup`, `host_setup`, `workspace_snapshot` и
   `sftp`~~ — выполнено; `backup::` 20/20, SFTP 5 local + gate, см. §19.
4. ~~`sync` и `applock`~~ — выполнено 14.12 (`02c8e09`): `sync` собран на
   Windows с нативным guard-файлом и ASTRA-тестами, App Lock использует
   Credential Manager.
5. ~~Локальное восстановление SFTP~~ — выполнено 15.12 (`6e91066`):
   `recovery.json` в приватном слоте, `recover_local` при листинге,
   проверяемое переименование, `probe_exclusive` как аналог
   `AT_NODELETEBUSY`.
6. ~~Матрица FR-011/FR-012 на реальном `ssh.exe`~~ — выполнено 15.12:
   ConPTY-тест пароля (без эха, resize) и классификатор слов Windows
   OpenSSH, см. §26.
7. ~~native `ssh -G` с private DACL~~ — покрыто
   `host_setup::windows_tests::save_remove_and_backup_work_on_windows`
   (staging-файл с приватным DACL читается `ssh -G`).
8. Остаются: внешний SFTP E2E к Windows OpenSSH, NSIS и финальная
   пересборка exe.
8. Только после зелёных gate'ов добавлять CI-job для продукта.

## 12. Правила и безопасность

- Секреты не добавлялись в код, тесты, логи или документы; probe не читает
  приватные ключи и не печатает ключевой материал агента.
- На `C:` ничего не устанавливалось; инструменты, кэши, temp и build outputs
  размещены на `D:`.
- Серверная инфраструктура не изменялась; SSH-конфиг, ключи, WireGuard и
  firewall не трогались. Служба `ssh-agent` не включалась.
- Исходный macOS-worktree не изменялся; сборки шли в
  `/Volumes/WORK1/Development/Windows/.build/` (в `.gitignore`).
- Push, merge, tag, release и GitHub Actions не выполнялись.
