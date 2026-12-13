# Windows build and run

Status: the Stage 0 lab has run natively on Windows 11 x64 (build 26300)
through `ssh 102`: 9 unit tests, 8 integration tests, `cargo fmt` and
`cargo clippy -D warnings` pass, and the smoke run reports `degraded: false`.
The product now compiles natively; `backup`, `host_setup`, `workspace_snapshot`
and `sftp` are ported. `sync`, App Lock, FR-011/FR-012 and packaging remain.
Do not read a cross-target `cargo check` as runtime proof.

## 1. Native prerequisites

Tested configuration:

- Windows 11 Pro `10.0.26300`, x64, user `dimadr`, computer `DMITRY`, Russian
  UI. Run as the normal desktop user, not as Administrator.
- Visual Studio 18 Community `18.10.1` with the MSVC `14.44`, `14.51` and
  `14.52` toolsets and Windows SDK `10.0.26100.0` (preexisting; reused).
- Git for Windows at `C:\Program Files\Git\cmd\git.exe` and Node.js
  (preexisting; not needed by the lab).
- Rust `1.100.1` installed standalone at `D:\Development\tools\rust`;
  `rustc -Vv` reports `host: x86_64-pc-windows-msvc`.
- `D:` is exFAT. No component was installed on `C:`.

Use only `D:` for tools, caches, temp files and build outputs unless the owner
approves a `C:` installation:

```bat
set PATH=D:\Development\tools\rust\bin;%PATH%
set CARGO_HOME=D:\Development\tools\cargo-home
set TEMP=D:\Development\tmp
set TMP=D:\Development\tmp
```

### exFAT: rustup and Cargo registry workarounds

`rustup-init.exe` fails on exFAT when it tries to create hardlinks:

```text
could not create link ... rust-analyzer.exe: Неверная функция (os error 1)
```

Use the standalone Rust zip (as on this bench) or an NTFS volume. Do not switch
to the GNU target; the PoC requires MSVC.

Cargo can also fail while unpacking a crate whose archive has a 1970 timestamp:

```text
failed to set mtime for ...\.cargo_vcs_info.json
Параметр задан неверно. (os error 87)
```

`tar.exe` can extract the same archive with `-m` (do not restore mtimes). The
bench used a local helper, `D:\Development\tools\cargo-prep.ps1` (not committed),
which downloads every crates.io package from `Cargo.lock`, extracts it with
`tar.exe -xmf`, and writes Cargo's `.cargo-ok` file. This is a local workaround
for exFAT, not a supported Cargo interface; an NTFS `CARGO_HOME` avoids it.

### Git on exFAT

`D:` has no ownership metadata, so Git may reject the checkout as "dubious
ownership". Pass the exception per command; do not add a global Git exception:

```bat
git -c safe.directory=D:/Development/Fernruf status
```

## 2. Lab: ConPTY and Job Object

The lab is a standalone crate. It does not touch the product Cargo manifests.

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

Native result on build 26300:

```text
9 unit tests passed (7 command-line quoting + 2 pending-buffer)
8 integration tests passed, 0 failed
handle_count_is_stable_across_sessions: before=103 after=103
integration suite: finished in 4.10s

cargo clippy --locked --all-targets -- -D warnings  -> exit 0
cargo fmt --all -- --check                          -> exit 0
```

Expected smoke output:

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

`exit=259` (`STILL_ACTIVE`) for a live interactive shell is expected, not a
failure. The report distinguishes a missing Job member, a timed-out
`ClosePseudoConsole`, an unjoined reader/writer and a non-empty job.

The integration tests take a process-wide mutex because the HANDLE-leak test
would otherwise see sessions created by other tests. Do not run them in
parallel with a second copy of the suite.

| Test | What it proves |
| --- | --- |
| `interactive_roundtrip_and_resize` | Bidirectional ConPTY I/O and `ResizePseudoConsole`; the child observes `120x40` |
| `descendant_process_is_in_the_job` | A child started by `cmd.exe` is contained |
| `leader_exit_does_not_orphan_descendant` | The tree survives leader exit and is still terminated |
| `breakaway_is_denied` | A child asking for `CREATE_BREAKAWAY_FROM_JOB` gets `ERROR_ACCESS_DENIED` |
| `suspended_fallback_attaches_before_resume` | The fallback attaches a suspended child and only then resumes it |
| `close_is_bounded_with_a_running_child` | Teardown returns within the deadline with a running child |
| `handle_count_is_stable_across_sessions` | No monotonic HANDLE growth across six sessions |
| `resize_is_visible_to_the_child` | The child observes 120x40, not only the host |

`console_size.exe` is a small helper that calls `GetConsoleScreenBufferInfo`.
The tests do not parse localized `mode con` labels, so the Russian UI on this
bench cannot produce false positives.

The `read_until` implementation keeps bytes after the marker in a pending
buffer. A split channel chunk therefore cannot lose the beginning of the next
line; two unit tests cover the buffer, and the resize tests exercise it.

## 3. Product: current state

Status 2026-12-13: the Windows product compiles and passes its native suites.
Upstream 0.8.5 is merged (`91e2deb`). Stage 1.1-1.3 are done for SecureFs,
ConPTY/Job, `backup`, `host_setup`, `workspace_snapshot` and `sftp`; `sync`,
`applock`, FR-011/FR-012 and NSIS remain. The portable exe was last built
before the merge and must be rebuilt after the remaining stages.

Use only `D:` for the Windows checkout and build output, and NTFS only for the
DACL tests:

```bat
cd /d D:\Development\Fernruf
set PATH=D:\Development\tools\rust\bin;%PATH%
set CARGO_HOME=D:\Development\tools\cargo-home
set CARGO_TARGET_DIR=D:\Development\Fernruf\.build\product-target
set TEMP=E:\Development\Fernruf\tmp
set TMP=%TEMP%

npm ci
npm run check
node --test "tests/*.test.mjs"
npm run build

cd src-tauri
cargo test --lib
cd ..
npm run tauri build
```

`npm test` does not exist in this repository; use `node --test` directly.
Run the full Rust suite before any build. The DACL tests need `TEMP`/`TMP` on
NTFS; on exFAT they are skipped by design.

### SFTP tests

The local backend tests need no server and run in any session:

```bat
cd /d D:\Development\Fernruf\src-tauri
cargo test --lib sftp::tests_windows -- --test-threads=1
```

Expected: 5 passed, 1 ignored. The ignored
`windows_openssh_server_is_rejected_by_the_private_file_gate` test drives
`ssh.exe` and needs a local alias (for example `fernruf-test`) to a working
OpenSSH server. It must run in the interactive desktop session: session 0
does not forward piped stdin to `ssh.exe` (a plain `sort` over SSH also
hangs there), while Task Scheduler in session 1 works. This is a bench
limitation, not an SFTP-server failure. The test expects the copy to fail
closed because Windows OpenSSH reports a synthetic `0666`/`0777` mode for
the staging file, so the client cannot confirm the required `0600`.

The journal lifecycle is covered separately:

```bat
cargo test --lib backup::transaction::tests -- --test-threads=1
```

Verified after the SFTP port (targeted, 2026-12-13):

```text
cargo test --lib backup::           20 passed
cargo test --lib sftp::tests_windows
                                     5 passed, 1 ignored
node --test tests/sftp.test.mjs      3 passed
node --test "tests/*.test.mjs"     117 passed
npm run check                       0 errors, 0 warnings
macOS cargo test --lib sftp        11 passed
macOS cargo check --lib             clean
```

The ignored SFTP test needs a local `fernruf-test` alias to a Windows
OpenSSH server; it asserts that such a server is rejected by the `0600`
gate. The rest of the SFTP local backend runs without a server. Run the full
Rust suite before packaging.

### Isolated profile

A run in the account profile keeps the database, window state, the SFTP
journal and the webview data under `C:\Users\<account>\AppData`. An
isolated profile puts them on another volume. It needs NTFS: the data root
gets the private DACL and is refused without one.

```bat
set "USERPROFILE=E:\Development\Fernruf\glm\profile"
set "HOME=%USERPROFILE%"
set "FERNRUF_DATA_DIR=E:\Development\Fernruf\glm\data"
set "TEMP=E:\Development\Fernruf\tmp"
set "TMP=%TEMP%"
Fernruf.exe
```

`USERPROFILE` is the home of OpenSSH: put the test `config` and
`known_hosts` into `%USERPROFILE%\.ssh`. The webview keeps its data in
`%FERNRUF_DATA_DIR%\webview`. Without `FERNRUF_DATA_DIR` nothing changes.

The operation lease (`backup::transaction::access`) is shared on Windows as
on Unix. Its tests need NTFS:

```bat
cargo test --lib backup::transaction::tests -- --test-threads=1
```

Expected: 3 passed.

Current Windows blockers:

- `sync` is still `#[cfg(unix)]` in `lib.rs`; its commands are absent from
  the Windows build.
- `applock.rs` still uses the non-macOS `PlatformStore` stub; Windows
  Credential Manager/Hello is not implemented.
- FR-011/FR-012 and the system ssh-agent matrix are not run on Windows.
- Windows OpenSSH reports synthetic Unix modes, so a Fernruf client rejects
  it as an SFTP server at the private-temp gate. This is fail-closed, not a
  client defect; document it as a compatibility limit.
- The Tauri/WebView2 bundle, icons and NSIS packaging require a native run;
  the portable exe predates the merge.

## 4. What was actually run

Native Windows 11 x64, build 26300, via `ssh 102`:

```text
cargo test --locked -- --nocapture --test-threads=1
  -> 9 unit tests passed
  -> 8 integration tests passed, 0 failed
  -> handle count: before=103 after=103
  -> integration suite finished in 4.10s

cargo clippy --locked --all-targets -- -D warnings   -> exit 0
cargo fmt --all -- --check                           -> exit 0
cargo run --locked --bin fernruf-conpty-poc          -> degraded=false,
                                                        active_processes=0,
                                                        errors=[]

cargo check --locked --lib (src-tauri, product)
  -> 2 errors in window_geometry.rs; 2 warnings in terminal.rs
```

The lab was also cross-checked earlier on macOS arm64:

```text
cargo fmt --all -- --check                         OK
cargo test                                        7/7 passed (macOS)
cargo check --target x86_64-pc-windows-msvc \
  --all-targets (lab/conpty-job)                   OK
rustc --edition 2024 --target x86_64-pc-windows-msvc \
  --emit metadata src-tauri/src/platform/mod.rs     OK
cargo check --target x86_64-pc-windows-msvc \
  --lib (src-tauri, product)                       failed in
  libsqlite3-sys: bundled SQLite needs MSVC C headers; the macOS clang has none
```

The native run is authoritative for runtime behaviour. The cross-check proves
type and borrow correctness only.

Builds were isolated from the macOS product worktree:

```bash
export CARGO_TARGET_DIR=/Volumes/WORK1/Development/Windows/.build/cargo-target
export TMPDIR=/Volumes/WORK1/Development/Windows/.build/tmp
```

On Windows, use `target` for the lab and `.build\product-target` for the
product check; both are task build outputs on `D:`.

The read-only OpenSSH probe was also run natively; see
`docs/windows/HANDOFF.md` §5.4 and `docs/windows/openssh.md`. It recorded
OpenSSH 9.5p2, a valid Microsoft signature, the system-only PATH resolution,
the stopped/disabled agent and no weak ACLs on `.ssh`.

## 5. Troubleshooting

- **`link.exe` not found** — install the VS C++ workload or use Developer
  PowerShell. Do not switch to a GNU target.
- **`CreatePseudoConsole`/`ResizePseudoConsole` unresolved** — the `windows`
  crate needs `Win32_System_Console`; the lab manifest already enables it.
- **`ClosePseudoConsole` blocks** — the output pipe is not being drained, or the
  Windows build predates the 24H2 change. The reader must drain independently
  and teardown must stay bounded. The lab runs `ClosePseudoConsole` on its own
  thread and reports `degraded` instead of hanging. A degraded report is a
  finding, not a reason to remove the deadline.
- **Job not attached** — check `IsProcessInJob` after creation. Never resume a
  suspended child whose assignment failed. A failed `IsProcessInJob` query also
  terminates the child; a query error cannot be treated as "maybe attached".
- **Fallback resumed too early** — `ResumeThread` must return previous suspend
  count `1`. A count of `0` means the child was already running before the Job
  assignment; a count above `1` means it is still suspended. Both are rejected
  and the child is terminated.
- **A child escapes the job** — check that no code sets
  `JOB_OBJECT_LIMIT_BREAKAWAY_OK` or `JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK`.
  `start /b` is not a breakaway; `CREATE_BREAKAWAY_FROM_JOB` is the test.
- **Tests fail only when run together** — the suite is serialized on purpose;
  a second runner or a leftover session breaks the HANDLE baseline.
- **`mode con` is localized** — do not parse its labels. Use `console_size.exe`
  and `GetConsoleScreenBufferInfo`.
- **Output after a marker disappears** — `read_until` must retain the bytes
  following the marker in a pending buffer; otherwise a split channel chunk
  loses the next command's output.
- **Cargo fails with `os error 87` on exFAT** — a crate archive contains a 1970
  mtime that exFAT rejects. Pre-extract with `tar.exe -xmf` or use NTFS; see
  §1.
- **rustup fails with `os error 1` on exFAT** — hardlink creation is not
  supported. Use standalone Rust or NTFS; see §1.
- **`ssh -V` looks like a PowerShell error** — PowerShell 5.1 turns native
  stderr into error records. The probe routes `ssh -V` and `ssh-add -l` through
  `cmd.exe`; a product resolver must read stderr as data, not as a PowerShell
  failure.
- **`ssh-add -l` exits 2** — on this bench the agent service is stopped and
  disabled. That is a valid state to report, not a reason to start the service.
- **`GetSecurityInfo` fails with access denied on a pinned directory** — the
  handle was opened without `READ_CONTROL`. `open_directory` requests it now;
  do not drop the DACL recheck on the same handle.
- **`ssh.exe` hangs only under an SSH-launched test** — session 0 does not
  forward piped stdin. Run SFTP e2e through Task Scheduler in interactive
  session 1, where the product also runs.
- **SFTP rejects a Windows OpenSSH server with `Временный файл требует права
  0600`** — the server reports synthetic Unix permissions. Keep the
  fail-closed gate; use a server that exposes real POSIX modes for SFTP.
- **Antivirus slows process creation** — collect timings before changing
  deadlines; a slow machine is not a correctness failure.

## 6. CI template

`docs/windows/ci/windows-foundation.yml` is a manual-only GitHub Actions
template. It is not in `.github/workflows`, so it cannot run. To enable it,
review the change with the owner, move it to `.github/workflows/` and trigger it
with `workflow_dispatch`. Stage 0 does not authorize a push or an Actions run.
