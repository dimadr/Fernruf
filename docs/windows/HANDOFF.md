# HANDOFF — Windows Stage 0 (foundation + PoC)

Дата: 2026-12-07
Ветка: `windows-foundation`
База: `1f0db3b` (0.8.2)
Worktree: `/Volumes/WORK1/Development/Windows`
Исходный worktree: `/Volumes/WORK1/Development/projects/ssh-manager` — не изменялся; там остаётся незакоммиченная работа GLM-5.4 по 0.8.3 (FR-011/FR-012).

Статус: код PoC написан и проверен кросс-компиляцией под
`x86_64-pc-windows-msvc`; нативной Windows-машины на этом рабочем месте нет,
поэтому runtime-тесты не выполнялись. Локальный commit в ветку; push, merge,
tag, release и GitHub Actions не выполнялись.

## 1. Цель этапа

Начать практическую Windows-версию Fernruf с изолированного worktree, не
затрагивая macOS-ветку 0.8.3:

- определить границы платформенных адаптеров;
- доказать ConPTY + Job Object на реальном коде;
- подготовить OpenSSH-обнаружение и проверку агента;
- записать фактический результат, а не предполагаемый.

PoC не является продуктовой интеграцией и не меняет Cargo-манифесты продукта.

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

## 3. Реализованные гарантии PoC

- **Job до первой инструкции.** Предпочтительный путь:
  `STARTUPINFOEXW` + `PROC_THREAD_ATTRIBUTE_JOB_LIST`, `bInheritHandles=false`.
  После `CreateProcessW` вызывается `IsProcessInJob`; при отрицательном
  результате процесс завершается.
- **Разрешённый fallback.** `CREATE_SUSPENDED` → `AssignProcessToJobObject` →
  повторная `IsProcessInJob` → `ResumeThread`. Любая ошибка до resume
  завершает процесс; resume не выполняется.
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

## 4. Файлы

| Путь | Назначение |
| --- | --- |
| `lab/conpty-job/Cargo.toml` | отдельный crate; `windows 0.101` только для Windows |
| `lab/conpty-job/src/win/session.rs` | ConPTY, Job-атрибут, fallback, close report |
| `lab/conpty-job/src/win/job.rs` | Job, IOCP, accounting, bounded worker |
| `lab/conpty-job/src/win/io.rs` | reader/writer threads, cancellation |
| `lab/conpty-job/src/win/handles.rs` | RAII HANDLE и attribute list |
| `lab/conpty-job/src/win/mod.rs` | ошибки, системный каталог, выбор shell |
| `lab/conpty-job/src/cmdline.rs` | Windows quoting, unit-тесты |
| `lab/conpty-job/src/main.rs` | интерактивный smoke-run |
| `lab/conpty-job/src/bin/breakaway_child.rs` | helper для breakaway-теста |
| `lab/conpty-job/tests/poc.rs` | 7 Windows integration-тестов |
| `scripts/windows/openssh-probe.ps1` | read-only диагностика OpenSSH |
| `docs/windows/openssh.md` | доверие, пути, агент, FR-011/FR-012 |
| `docs/windows/BUILD.md` | нативная сборка и запуск |
| `docs/windows/ci/windows-foundation.yml` | неактивный manual-only шаблон |
| `src-tauri/src/platform/mod.rs` | границы PtySystem/ProcessTree + карта подсистем |
| `src-tauri/src/platform/windows/mod.rs` | маркер Windows-адаптеров |
| `src-tauri/src/platform/macos/mod.rs` | маркер: macOS остаётся эталоном |

## 5. Что фактически проверено

macOS arm64, без Windows runtime:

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
  -> OK (скелет компилируется как отдельный модуль; не продуктовая интеграция)

cargo check --target x86_64-pc-windows-msvc --lib
  (src-tauri, продукт)
  -> failed в libsqlite3-sys: bundled SQLite компилируется clang'ом
     с --target=x86_64-pc-windows-msvc, macOS SDK не содержит
     Windows-заголовков; ошибка "stdlib.h file not found".
     Это остановка в C build script до проверки Rust-кода продукта.

cargo clippy --target x86_64-pc-windows-msvc
  -> не запускался: 'cargo-clippy' не установлен для
     stable-aarch64-apple-darwin.
```

Отдельно, по чтению кода: `src-tauri/src/host_error.rs` компилируется на всех
платформах и импортирует `crate::host_setup::connection_failure`, а
`host_setup` — `#[cfg(unix)]`. На нативной Windows-сборке это даст `E0432`,
пока общие helpers FR-011/FR-012 не вынесены в platform-neutral модуль. Это
вывод из кода, не результат нативного запуска.

## 6. Что не проверено (требует Windows 11 x64)

Все runtime-свойства Win32:

- `CreatePseudoConsole` / `ResizePseudoConsole` / `ClosePseudoConsole`;
- фактическое поведение `ClosePseudoConsole` на конкретной сборке Windows 11
  (включая 24H2) и достаточность дренажа;
- `PROC_THREAD_ATTRIBUTE_JOB_LIST` на целевой сборке и сохранность `lpValue`
  до удаления attribute list;
- `IsProcessInJob` при вложенных Job (если сам процесс уже в Job);
- `ResumeThread` и suspended-fallback;
- `CancelSynchronousIo` для блокирующих `ReadFile`/`WriteFile`;
- доставка сообщений Job через IOCP и `ActiveProcesses`;
- `start /b` и наследование Job потомками `cmd.exe`;
- код ошибки breakaway (`ERROR_ACCESS_DENIED`, 5);
- реальный рост/стабильность HANDLE;
- видимость resize для дочернего процесса;
- поведение тестов при антивирусе и на медленной машине.

Windows OpenSSH (подробно в `docs/windows/openssh.md`):

- версия и набор опций системного `ssh.exe` на целевой сборке;
- Authenticode/каталог-подпись и точная политика доверия;
- `ssh -G` на Windows;
- пути `.ssh\config` / `known_hosts` и CRLF;
- служба `ssh-agent`, pipe `\\.\pipe\openssh-ssh-agent`, коды `ssh-add -l`;
- поддержка `ssh-add -c` / `-t`;
- persistence ключей агента после reboot/logon;
- ACL приватных ключей и `StrictModes`;
- тексты ошибок для FR-012;
- поведение ProxyJump/ProxyCommand и защита от подмены `ssh.exe` в PATH/CWD;
- парольный prompt FR-011 в ConPTY (эхо, Backspace, resize).

## 7. Блокеры

1. **Нет нативной Windows 11 x64 машины/VM.** На рабочем месте нет Wine,
   QEMU/VMware/Parallels/UTM и Windows-хоста в `~/.ssh/config`. Без этого
   нельзя честно закрыть Stage 0 runtime-gate.
2. **Продукт не собирается кросс-компиляцией** из-за bundled SQLite и
   отсутствия MSVC C-заголовков на macOS. Нужна нативная MSVC-сборка.
3. **`host_error` / `host_setup`:** общий код FR-011/FR-012 под `cfg(unix)`;
   перед Windows-сборкой нужен platform-neutral слой.
4. **Unix-gated функциональность:** `backup`, `host_setup`, `sftp`, `sync`,
   `workspace_snapshot` отсутствуют на Windows; их команды исчезают.
5. **`terminal.rs` всё ещё на `portable-pty`.** Job Object и ConPTY из lab
   ещё не подключены к продукту.
6. **`applock.rs`:** вне macOS стоит заглушка `PlatformStore`; Windows
   Credential Manager/Hello не реализованы.
7. **Tauri/WebView2/NSIS** требуют нативной проверки; иконки и ресурсы не
   проверялись.

## 8. OpenSSH и FR-011/FR-012

- `docs/windows/openssh.md` фиксирует resolver, доверие, пути, агент,
  парольный сценарий и классификацию ошибок.
- `scripts/windows/openssh-probe.ps1` только читает: resolved `ssh.exe`,
  SHA-256, Authenticode, версию, PATH/CWD-кандидатов, службу и pipe агента,
  `.ssh`, ACL с SID-проверкой, `ssh-add -l`, связанные переменные.
- Скрипт не печатает содержимое приватных ключей и ключевой материал агента.
- FR-011 в 0.8.3: запись `PreferredAuthentications password,keyboard-interactive`
  и `PubkeyAuthentication no`; пароль вводится пользователем в PTY; приложение
  его не хранит и не передаёт. На Windows нужно проверить prompt в ConPTY.
- FR-012: классификатор опирается на английские слова OpenSSH и код 255;
  на Windows нужно снять реальную матрицу refused/timeout/DNS/auth/hostkey,
  включая CRLF и возможные Winsock-формулировки. Не угадывать причину.
- Работа GLM не дублируется: macOS-код FR-011/FR-012 не менялся; Windows-ветка
  только описывает адаптацию.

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
  поддерживается, поэтому путь фактически не должен срабатывать.
- Integration-тесты сериализованы мьютексом: иначе HANDLE-тест видит сессии
  соседних тестов.
- CI-шаблон лежит вне `.github/workflows` и имеет только
  `workflow_dispatch`; Actions не запускались.

## 11. Следующий этап (Stage 1)

1. Получить Windows 11 x64 (физическая машина или VM), записать build/revision.
2. Запустить `lab/conpty-job`: `cargo test -- --nocapture` и `cargo run`;
   сохранить полный `CloseReport` и результаты всех 8 integration-тестов.
3. Запустить `openssh-probe.ps1`, сохранить отчёт; определить версию OpenSSH,
   Authenticode-статус, ACL и состояние агента.
4. Снять матрицу FR-012 на реальном `ssh.exe`; проверить prompt FR-011 в ConPTY.
5. Вынести общие FR-011/FR-012 helpers из `host_setup` в platform-neutral код;
   после этого нативная Windows-сборка перестанет падать на `host_error`.
6. Заменить `portable-pty` в `terminal.rs` на `PtySystem`; подключить Job
   Object и bounded close; macOS оставить за адаптером.
7. Реализовать `Paths` (Known Folders), `OpenSsh` (resolver/trust/agent) и
   `SecureFs` (ACL/reparse/atomic replace) до portирования host setup/TOFU.
8. Только после зелёных gate'ов добавлять CI-job для продукта.

## 12. Правила и безопасность

- Секреты не добавлялись в код, тесты, логи или документы; probe не читает
  приватные ключи.
- Серверная инфраструктура не изменялась; SSH-конфиг и ключи не трогались.
- Исходный macOS-worktree не изменялся; сборки шли в
  `/Volumes/WORK1/Development/Windows/.build/` (в `.gitignore`).
- Push, merge, tag, release и GitHub Actions не выполнялись.
