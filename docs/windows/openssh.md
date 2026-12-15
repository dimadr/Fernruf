# Windows OpenSSH adapter

Status: design and probe plan, plus a native read-only probe on Windows 11 x64
(build 26300). The probe confirmed the system binary, version, signature, PATH,
`.ssh` layout and the disabled agent. Runtime FR-011/FR-012 checks were
confirmed on 2026-12-15 with `OpenSSH_for_Windows_9.5p2` (see the matrix and
`WORKLOG.md` §26); the remaining product-adapter statements keep their status
next to them.

Scope: the Windows port of Fernruf's OpenSSH integration. FR-011 (password
authentication) and FR-012 (SSH error classification) are being implemented for
macOS 0.8.3 by another branch; this document does not change or duplicate that
work. It records only what the Windows adapter must preserve.

## 1. Resolve, do not search

`CreateProcessW` with a bare image name searches the current directory and
`PATH`. A terminal or an imported SSH config must never be able to choose the
binary that Fernruf runs. The adapter therefore:

- resolves the executable itself and passes an absolute path as
  `lpApplicationName`;
- never launches `ssh`, `ssh-add`, `ssh-keygen`, `where.exe` or `plink` by bare
  name;
- rejects a resolved path that is relative, inside the current directory or
  reachable only through a reparse point that changes after validation;
- re-checks the file identity (volume serial number plus file ID) immediately
  before every spawn, and after an explicit configuration change;
- resolves `ssh-add.exe`, `ssh-keygen.exe` and `ssh-keyscan.exe` from the same
  installation as `ssh.exe`; mixing a trusted `ssh.exe` with an untrusted
  helper is not allowed.

### Discovery order

1. `GetSystemDirectoryW()` + `\OpenSSH\ssh.exe` (normally
   `C:\Windows\System32\OpenSSH\ssh.exe`). This is the default and the only
   automatically trusted location.
2. If the system client is absent, enumerate `PATH` entries inside the process
   and canonicalize each candidate. Reject empty entries, relative entries and
   the current directory; require an absolute, existing file.
3. A user-configured absolute override is accepted only under an explicit trust
   policy. The minimum policy is a valid Authenticode signature from the
   expected publisher; a custom build needs an explicit owner decision and a
   recorded exception. An override never inherits the automatic trust of the
   system path.
4. If no supported client exists, show installation instructions. Do not fall
   back to PuTTY/plink, Git for Windows, MSYS2 or Cygwin: their command-line
   semantics and agent transports differ, and FR-011/FR-012 depend on OpenSSH's
   own prompts and error words.

`ssh -V` is a capability probe, not authenticity proof. Run it only after the
trust check, with a bounded timeout; it writes to stderr on Windows.

### ProxyJump and ProxyCommand

The selected OpenSSH build may resolve a ProxyJump child `ssh` through `PATH`.
**Unconfirmed:** whether the Windows OpenSSH version on the target machine
searches `PATH`, its own directory, or the parent executable's directory for the
hop. Test with a fake `ssh.exe` earlier in `PATH` and in the current directory.
If the child is resolved through `PATH`, pass a controlled child environment
whose `PATH` starts with the validated OpenSSH directory, and keep the Job
Object boundary around the whole tree. Do not rewrite a user's `ProxyCommand`
metacharacters; it is a user-configured command and OpenSSH must interpret it.

## 2. Trust and file identity

The system path is not enough: a local attacker who can replace files in
`System32` already has administrator rights, but a user-writable override is a
different boundary.

- Validate the candidate with `WinVerifyTrust` (or an equivalent Authenticode
  check) and require `Valid` plus the expected publisher for the system
  installation.
- Record the signer subject, certificate thumbprint and SHA-256 of the binary in
  diagnostics, not as a substitute for signature validation.
- Signature verification of a catalog-signed file can differ from an
  embedded-signature check. **Unconfirmed:** which form the Windows OpenSSH
  package uses on the target build; the probe reports what
  `Get-AuthenticodeSignature` sees.
- If validation fails, fail closed with an actionable message. Do not execute
  the binary to find out what it is.

`scripts/windows/openssh-probe.ps1` collects the current resolution, signature,
version and hashes. It is read-only and does not run an untrusted candidate
version probe.

Native probe result (2026-12-07): `C:\WINDOWS\System32\OpenSSH\ssh.exe`,
`OpenSSH_for_Windows_9.5p2`, SHA-256
`98D447730047F5DF91373E852D057928A921C3D1E89938700AB656BA84B19DC8`,
Authenticode `Valid`, signer `CN=Microsoft Windows, O=Microsoft Corporation`,
thumbprint `667BBA1E1F478221AA65DE4F75187A751B03A453`. The probe records the
`Get-AuthenticodeSignature` result; whether the package is catalog-signed or
embedded-signed is still not distinguished.

## 3. Version and capabilities

Windows OpenSSH is an optional feature whose version follows the Windows build.
Do not assume the upstream OpenSSH version or the macOS option set.

Native probe: `OpenSSH_for_Windows_9.5p2, LibreSSL 3.8.2`,
product version `OpenSSH_9.5p2 for Windows`. Argument acceptance and `ssh -G`
were not exercised.

- Parse `ssh -V` output (`OpenSSH_for_Windows_X.YpZ, LibreSSL ...`) into a
  capability record.
- The current interactive arguments (`BatchMode=no`,
  `StrictHostKeyChecking=yes`, `ControlMaster=no`, `ServerAliveInterval`,
  `ConnectTimeout`) and the background arguments (`BatchMode=yes`,
  `ControlMaster=no`) must be accepted by the detected build. **Unconfirmed:**
  exact acceptance per version; test each argument with the real binary.
- `ControlMaster=no` is already passed by the current code, so no multiplexing
  is required. Do not add `ControlMaster`/`ControlPersist` behaviour to Windows.
- `GlobalKnownHostsFile=/dev/null` is a Unix path and must be replaced with a
  protected empty file or an equivalent `-o` combination on Windows. The macOS
  tests use it; the product path must not.
- Reject unsupported security options instead of silently dropping them. If a
  required option is unavailable, the connection is not made.

## 4. Paths and configuration

Windows OpenSSH does not use the Unix `/etc/ssh` layout or Git Bash's `HOME`.

Native probe: profile `C:\Users\dimadr`, `.ssh` exists, `config` is 6 564 bytes,
`known_hosts` is 28 721 bytes, and the system-wide
`C:\ProgramData\ssh\ssh_config` is absent. `ssh -G` was not run.

- Resolve the canonical profile with
  `SHGetKnownFolderPath(FOLDERID_Profile)`. Do not trust an inherited
  `USERPROFILE` or `HOME` as the only source of truth. Pass the same canonical
  profile to child OpenSSH processes.
- Default directory: `<Profile>\.ssh`.
- Default config: `<Profile>\.ssh\config`.
- Default known hosts: `<Profile>\.ssh\known_hosts`.
- Accept CRLF and LF and preserve existing content when appending.
- Parse drive paths, UNC paths, forward and backslashes, quoted paths and
  spaces. Treat `\\?\`, `\\.\` and `\??\` from untrusted input as device or
  network access, not as harmless syntax.
- Normalize only for matching; pass native Windows paths to OpenSSH.
- `ssh -G` remains the source of effective options where the current macOS code
  uses it. **Unconfirmed:** whether Windows OpenSSH prints the same keys and
  value spelling; compare a fixture config on the target build.
- Keep the existing TOFU state machine, one-time token and 120-second TTL.
  Re-check the route and host key immediately before writing `known_hosts`.
- Serialize Fernruf writers with a sidecar lock file (for example
  `known_hosts.fernruf.lock` in the protected app `secure` directory), never
  with an exclusive byte-range lock on `known_hosts` itself. Re-read the target
  before appending and restore the original length on failure.

`Include` and `Match` limits, `%d/%h/%p/%r/%n` expansion and `${ENV}` handling
must be tested with Windows paths. Unsupported tokens are rejected, not guessed.

## 5. Agent

The Windows OpenSSH Authentication Agent uses the service `ssh-agent` and
the default named pipe `\\.\pipe\openssh-ssh-agent`.

### Endpoint selection (W21, a95abb3)

[AgentPipe](../../src-tauri/src/platform/windows/agent.rs) pins one endpoint
per operation. [Host unlock](../../src-tauri/src/auth.rs) reads the effective
IdentityAgent from the current host configuration.

- `none` disables the operation. An explicit local pipe wins over the
  inherited value. `SSH_AUTH_SOCK` and `$SSH_AUTH_SOCK` require that variable.
- With no directive, use the inherited value if present, otherwise the
  default. Reject an empty, malformed or non-Unicode value without retrying
  against another agent.
- Accept `\\.\pipe\name` and `//./pipe/name` with a case-insensitive
  prefix. Allow a single nonempty name of letters, numbers, dots, hyphens
  and underscores, with no trailing dot. Limit the entire path to 256 UTF-16
  code units. This validates the local address only, not the pipe owner.

The trusted `ssh-add -l` probe (5 s timeout) and add both receive the same
canonical SSH_AUTH_SOCK. This also applies to the optional new-key flow in
[host_setup.rs](../../src-tauri/src/host_setup.rs) via ConPTY. Exit codes
0 and 1 mean identities and empty agent respectively. Other results mean
unavailable. The probe does not diagnose the service state or change it.

[CredUI askpass](../../src-tauri/src/platform/windows/askpass.rs) requires
a pipe for stdout, requests no persistence and writes a single UTF-8 reply
directly with WriteFile. It wipes the user, password and reply arrays on
success, cancellation, invalid input and write failure before process exit.

### `confirm` and `lifetime`

Host unlock forwards `-c` and `-t` together when both are requested.
Unsupported policy values and failed additions return an error. Fernruf
never retries without a requested constraint. Automated checks cover argument
selection and simulated prompt results. Enforcement by a running agent,
custom pipe support in the installed OpenSSH client and a real CredUI
dialog require a separate interactive lab session with a disposable key.

### Persistence

**Unconfirmed:** whether keys added to the Windows agent survive reboot/logon,
where the service stores them, and whether Fernruf can remove only the keys it
added. This is an owner decision. Do not copy Unix-agent assumptions (for
example, "lock removes keys") to Windows.

## 6. Password authentication (FR-011)

The 0.8.3 entry generated by the macOS branch contains:

```text
PreferredAuthentications password,keyboard-interactive
PubkeyAuthentication no
```

Fernruf has no password field. OpenSSH asks in the terminal and the user types
the password there. The password is never stored, logged, put in process
arguments or environment variables, included in backups/sync, or sent through a
GUI bridge.

Windows-specific checks:

1. Spawn the resolved `ssh.exe` inside ConPTY with the same interactive
   arguments as macOS (no `BatchMode=yes`, `StrictHostKeyChecking=yes`,
   `ControlMaster=no`, bounded keepalives).
2. Confirm that the prompt appears in the ConPTY output, that Backspace/Enter
   work, that the password is not echoed, and that the terminal resize does not
   break the prompt. **Unconfirmed** until the lab run.
3. Ensure no `SSH_ASKPASS`/`DISPLAY`/GUI askpass path is active. The ConPTY
   child should see the console, not a detached askpass helper.
4. Keyboard-interactive one-time codes go through the same terminal. Confirm
   that the server's prompt text is not mistaken for an error by FR-012.
5. Background operations (metrics, probes, SFTP, Sync) use `BatchMode=yes` and
   cannot answer a password. A password-only host is reported as
   `password`/`no_password` and is not polled; the SFTP panel says it does not
   work with a password. This logic is shared with macOS; Windows only changes
   the executable and error words.

## 7. Error classification (FR-012)

The current classifier depends on OpenSSH's English words and exit code 255.
Windows OpenSSH is the same codebase with a Win32 port, but its socket errors
can come from Winsock and its paths are different.

Expected to match (verify each on the target build):

| Case | Expected text fragment | Reason code |
| --- | --- | --- |
| Refused | `connect to host ... port ...: Connection refused` | `refused` |
| Timeout | `Connection timed out` or `Operation timed out` | `timeout` |
| No route | `No route to host` | `unreachable` |
| Network unreachable | `Network is unreachable` | `unreachable` |
| DNS | `Could not resolve hostname ...` | `dns` |
| Auth | `<user>@<host>: Permission denied (...)` with `publickey` | `auth`/`locked` |
| Unknown key | `Host key verification failed.` | `hostkey`/`unverified` |
| Changed key | `REMOTE HOST IDENTIFICATION HAS CHANGED` | `hostkey`/`changed` |

Risks:

- Winsock may say `No connection could be made because the target machine
  actively refused it` instead of `Connection refused` in some paths.
- Windows DNS errors may say `No such host is known` or a localized message.
- Output uses CRLF; the classifier already trims `\r\n`.
- The client may print a Windows path in the changed-key warning; do not parse
  the path, only the reason words.
- A localized Windows error string would break English matching. OpenSSH
  normally formats its own `connect to host` line, but this is **unconfirmed**.

Do not guess a cause for unrecognized text. Keep the existing `ssh.other`
behaviour and show the technical text.

## 8. File permissions and SecureFs

`StrictModes` is primarily a server-side check in Windows OpenSSH.
**Unconfirmed:** whether the Windows client refuses a private key with a weak
ACL. Do not assume that it does.

- Fernruf creates new private keys, config files and the database with an
  explicit protected DACL: current user, SYSTEM and Administrators only as
  justified; no `Everyone`, `BUILTIN\Users` or `Authenticated Users`.
- Do not apply a blanket DACL to the entire pre-existing `.ssh` tree. Inspect
  each file that Fernruf creates or rewrites.
- Test the created key with the real Windows `ssh.exe` and with `sshd`
  `StrictModes` where applicable.
- The app data root is `%LOCALAPPDATA%\com.dimadr.sshmanager`; the private
  `secure\` directory is a sibling. Never apply the private DACL to the WebView2
  User Data Folder: WebView2 manages that tree and may reset permissions.
- `known_hosts` and config are integrity-sensitive but not secret; still keep
  them owner-controlled and reject reparse-point redirection.

## 9. Verification matrix

Run on a native Windows 11 x64 machine; cross-compilation proves only that the
code parses and type-checks.

| # | Check | Method | Status |
| --- | --- | --- | --- |
| 1 | System `ssh.exe` resolved through `GetSystemDirectoryW` | probe script + resolver test | confirmed: `platform::openssh::tests::windows_uses_the_os_shipped_openssh_directory` |
| 2 | Fake `ssh.exe` in current directory and earlier in `PATH` is not executed | lab harness | partially confirmed: resolver uses only `GetSystemDirectoryW` + absolute allowlist; a live fake-PATH harness was not run |
| 3 | Authenticode and version recorded; trust failure is rejected before execution | probe + test build | confirmed: `WinVerifyTrust` (embedded/catalog) + publisher + file identity every resolution; `windows_ssh_binary_reports_a_version`; tampered-file test not run |
| 4 | `ssh -G` parses the same fixture on Windows | fixture config | confirmed: `save_remove_and_backup_work_on_windows` runs `ssh -G -F <private staging>` |
| 5 | `.ssh\config` and `known_hosts` use the canonical profile, CRLF preserved | fixture | unconfirmed |
| 6 | Consistent local agent selection, no auto-start | Windows tests | default and custom selections, invalid paths and exit codes covered. Running agent and real CredUI not exercised |
| 7 | Requested confirm and lifetime constraints survive unlock | policy test + manual lab | argument handling covered. Agent enforcement not exercised |
| 8 | Password prompt appears in ConPTY, input works, password not echoed | lab SSH server | confirmed: `ssh_password_prompt_is_not_echoed_and_survives_resize` (opt-in, local sshd; resize checked, Backspace not separately) |
| 9 | FR-012 classification for refused/timeout/DNS/auth/host-key cases | fixture server | confirmed: real client matrix + `windows_openssh_error_words_are_classified` |
| 10 | ProxyJump child cannot be hijacked from `PATH` | fake `ssh.exe` | unconfirmed |
| 11 | ProxyCommand metacharacters and spaces survive quoting | fixture config | unconfirmed |
| 12 | Private key ACL is accepted by Windows OpenSSH | real `ssh.exe` | unconfirmed |

## 10. Probe output

Run as the normal user:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\windows\openssh-probe.ps1
```

The report contains paths, usernames, file hashes, certificate subjects and
`ssh-add -l` fingerprints/comments. It contains no private key or agent key
material. Review it before attaching it to an issue or handoff.
