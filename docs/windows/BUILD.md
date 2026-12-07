# Windows build and run

Status: the Stage 0 lab is written and cross-compiles; it has not been run on a
native Windows machine from this workstation. The product application is not
ported yet. Do not read a cross-target `cargo check` as runtime proof.

## 1. Native prerequisites

Target: Windows 11 x64, Rust MSVC.

- Windows 11 x64 (22H2 or newer; 24H2 recommended for the current
  `ClosePseudoConsole` behaviour).
- Visual Studio 2022 Build Tools with **Desktop development with C++**, the
  MSVC v143 toolset and a Windows 11 SDK.
- Rust stable with the MSVC host:
  `rustup default stable-x86_64-pc-windows-msvc`.
- PowerShell 5.1 or newer for `scripts/windows/openssh-probe.ps1`.
- Node.js 20 or newer and the WebView2 Evergreen runtime only for the product,
  not for the lab.

Check the toolchain in a normal PowerShell window:

```powershell
rustc -Vv
cargo -V
rustup target list --installed
```

`rustc -Vv` must report `host: x86_64-pc-windows-msvc`. If `link.exe` is not
found later, open **Developer PowerShell for VS 2022** or install the C++
workload; a GNU target is not supported by this PoC.

## 2. Lab: ConPTY and Job Object

The lab is a standalone crate. It does not touch the product Cargo manifests.

```powershell
cd lab\conpty-job
cargo test
cargo test -- --nocapture
cargo run
```

Expected:

- 7 unit tests pass (Windows command-line quoting, which also run on macOS).
- 8 integration tests pass. They create real `cmd.exe` sessions through ConPTY;
  no SSH server is needed.
- `cargo run` prints the resolved shell, PID, spawn strategy, `in_job=true`,
  `POC_MAIN_OK`, `POC_RESIZED`, and a `CloseReport` with `degraded: false`.

The integration tests take a process-wide mutex because the HANDLE-leak test
would otherwise see sessions created by other tests. Do not run them in
parallel with a second copy of the suite.

| Test | What it proves |
| --- | --- |
| `interactive_roundtrip_and_resize` | Bidirectional ConPTY I/O and `ResizePseudoConsole` |
| `descendant_process_is_in_the_job` | A child started by `cmd.exe` is contained |
| `leader_exit_does_not_orphan_descendant` | The tree survives leader exit and is still terminated |
| `breakaway_is_denied` | A child asking for `CREATE_BREAKAWAY_FROM_JOB` gets `ERROR_ACCESS_DENIED` |
| `suspended_fallback_attaches_before_resume` | The fallback attaches a suspended child and only then resumes it |
| `close_is_bounded_with_a_running_child` | Teardown returns within the deadline with a running child |
| `handle_count_is_stable_across_sessions` | No monotonic HANDLE growth across six sessions |
| `resize_is_visible_to_the_child` | The child observes 120x40, not only the host |

If a test fails, keep the full `CloseReport` from the panic output and the
Windows build number (`winver`). The report distinguishes a missing Job member,
a timed-out `ClosePseudoConsole`, an unjoined reader/writer and a non-empty job.

Run as a normal user. Administrator rights are not required and would change
the ACL and process environment under test.

## 3. Product: current state

Do **not** expect `npm run tauri build` to work yet. Stage 0 delivers the
primitives, not the port. The intended native commands, once Stage 1 lands, are:

```powershell
npm ci
npm run check
node --test tests/
npm run build

cd src-tauri
cargo test --lib
cd ..
npm run tauri build
```

Known Windows blockers in this branch (not exhaustive until a native build):

- The cross-target product check fails before Rust type-checking:
  `libsqlite3-sys` compiles bundled SQLite with the host clang targeting
  `x86_64-pc-windows-msvc`, and the macOS SDK has no Windows C headers
  (`stdlib.h` not found). A native MSVC build may pass this step; the failure
  is not evidence about the Rust code.
- `src-tauri/src/host_error.rs` is compiled on every platform but imports
  `crate::host_setup::connection_failure`; `host_setup` is `#[cfg(unix)]`.
  This is a code-inspection finding: a native Windows build would fail with
  `E0432` until FR-011/FR-012 helpers are split into platform-neutral code.
- `backup`, `host_setup`, `sftp`, `sync` and `workspace_snapshot` are
  `#[cfg(unix)]`; their commands disappear from the Windows build rather than
  being ported.
- `process_group.rs` is a no-op outside Unix; terminal termination currently
  relies on `portable-pty` and must move to the Job Object wrapper.
- `terminal.rs` still uses `portable-pty`; on Windows it must be replaced by the
  ConPTY `PtySystem` implementation proven in the lab.
- `applock.rs` has a non-macOS `PlatformStore` stub; its Windows credential and
  biometric behaviour is not implemented.
- `rusqlite` with the `bundled` feature needs the MSVC C toolchain and is only
  proven on macOS so far.
- The Tauri/WebView2 bundle, icons and NSIS packaging require a native run.
- `GlobalKnownHostsFile=/dev/null`, `/usr/bin/ssh` and `$HOME` assumptions are
  still present in Unix-gated code and in test fixtures.

## 4. What was actually run on this workstation

macOS arm64 host, no Windows runtime:

```text
cargo fmt --all -- --check                         OK
cargo test                                        7/7 passed
cargo check --target x86_64-pc-windows-msvc \
  --all-targets (lab/conpty-job)                   OK
rustc --edition 2024 --target x86_64-pc-windows-msvc \
  --emit metadata src-tauri/src/platform/mod.rs     OK
cargo check --target x86_64-pc-windows-msvc \
  --lib (src-tauri, product)                       failed in
  libsqlite3-sys: bundled SQLite needs MSVC C headers; the macOS clang has none
cargo clippy --target x86_64-pc-windows-msvc      not run:
  'cargo-clippy' is not installed for stable-aarch64-apple-darwin
```

The lab cross-target check uses the Windows `windows` crate metadata and the
Rust MSVC target, but no MSVC linker and no Windows kernel. It proves type and
borrow correctness only. The product check above stopped in a C build script,
before any Fernruf Rust code was type-checked; it says nothing about the Rust
product modules.

Builds were isolated from the macOS product worktree:

```bash
export CARGO_TARGET_DIR=/Volumes/WORK1/Development/Windows/.build/cargo-target
export TMPDIR=/Volumes/WORK1/Development/Windows/.build/tmp
```

On Windows use the default `target` directory; the isolation above is only for
the macOS cross-check.

## 5. Troubleshooting

- **`link.exe` not found** — install the VS 2022 C++ workload or use Developer
  PowerShell. Do not switch to a GNU target.
- **`CreatePseudoConsole`/`ResizePseudoConsole` unresolved** — the `windows`
  crate needs `Win32_System_Console`; the lab manifest already enables it.
- **`ClosePseudoConsole` blocks** — the output pipe is not being drained, or the
  Windows build predates the 24H2 change. The reader must drain independently
  and teardown must stay bounded. A degraded report is a finding, not a reason
  to remove the deadline.
- **Job not attached** — check `IsProcessInJob` after creation. Never resume a
  suspended child whose assignment failed; the lab terminates it instead.
- **A child escapes the job** — check that no code sets
  `JOB_OBJECT_LIMIT_BREAKAWAY_OK` or `JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK`.
  `start /b` is not a breakaway; `CREATE_BREAKAWAY_FROM_JOB` is the test.
- **Tests fail only when run together** — the suite is serialized on purpose;
  a second runner or a leftover session breaks the HANDLE baseline.
- **Antivirus slows process creation** — collect timings before changing
  deadlines; a slow machine is not a correctness failure.

## 6. CI template

`docs/windows/ci/windows-foundation.yml` is a manual-only GitHub Actions
template. It is not in `.github/workflows`, so it cannot run. To enable it,
review the change with the owner, move it to `.github/workflows/` and trigger it
with `workflow_dispatch`. Stage 0 does not authorize a push or an Actions run.
