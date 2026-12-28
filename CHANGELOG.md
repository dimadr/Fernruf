# Changelog

## 0.9.1 · 2026-12-28 (UTC+3)

- Server cards now stay 205 px tall. The six actions and CPU, RAM and disk bars line up across cards, even when metrics are unavailable.
- Auto sits beside the address and Unlock beside the lock status. Hover over Password required for details. Long names and messages scroll within the card.

## 0.9.0 Release · 2026-12-19 (UTC+3)

- Linux desktop release for Debian 13 and Ubuntu 26.04, built from the
  `linux-port` tree with security guarantees L01–L07 preserved.
- The native SSH restore warning at startup uses the saved language (RU, EN,
  DE or Simplified Chinese). SSH stays blocked while recovery is pending.
  If the interface does not supply a language within 15 seconds, the warning
  appears in English.
- Unified shared control styles for native inputs, selects and buttons. Native
  `<select>` controls now follow the active light or dark color scheme with
  readable foreground, chevron, option, hover, focus and disabled states.
- Restored full surface, border, hover, focus and disabled styling for `+ SSH`
  and `+ Terminal` and all shared button variants; long labels wrap instead of
  overflowing.
- Replaced macOS-only wording with platform-neutral text in all four languages,
  including the TOFU confirmation hint and App Lock error messages.
- Full SHA256 fingerprints wrap only between balanced character groups, keeping
  the exact value, alignment and copy/selection behavior at any window width.
- Localized the SFTP recovery-pending warning and remaining sentence-style
  restore diagnostics in RU, EN, DE and ZH-CN; regression checks now cover
  English-only backend messages, not just Cyrillic ones.
- Added a unified `.fr-btn-danger` modifier for destructive confirmations
  (delete host/workspace/SFTP entries, overwrite replacement, closing terminal
  confirmation, overwrite import) with fixed, accent-independent contrast in
  both themes.
- Reproducible Debian 13 AppImage packaging from pinned trixie/trixie-security
  snapshots, verified APT settings and signatures, locked package/runtime/base
  hashes, deterministic SquashFS options and fail-closed input validation.
- Backup recovery status (`backup_reconcile`) now passes through `backend()` so
  four-parameter `SSH remains blocked…` instructions are localized while
  preserving both file paths.
- Path-prefixed `Missing or invalid recovery identity…` errors now match a fixed
  suffix in backend localization, preserving exact paths including spaces and
  colons in RU, EN, DE and ZH-CN.
- Version 0.9.0 across the application, Debian package and AppImage metadata.

## 0.8.6 RC · 2026-12-12

- SFTP now checks the identity of the destination before replacing it during a rename on supported OpenSSH servers. Interrupted transfers retain recovery information.
- Backup distinguishes committed imports from pending cleanup and reports unconfirmed writes. Changing the archive clears the preview, selected files and overwrite approvals.
- Sync separates recovery records by effective SSH destination and invalidates stale passphrase operations.
- Updated App Lock, SSH confirmation handling and child process cleanup. Exited terminals release their session slots.
- macOS packaging checks the APP against its build receipt and source files.

### Native acceptance completed · 2026-12-12

- AST-01 — PASS: main and secondary WebView IPC access restrictions and App Lock.
- AST-10 — PASS: manual input, trusted system paste, native file picker, stale token rejection, consent reset and retry without a second panel import call.
- R-02 — PASS: WebView reload, TOFU token revocation and exit with an active SSH key generator via AppHandle.exit; process reaped without publishing generated files.

All 16 Astra findings are closed according to the completed acceptance. Native tests used an isolated test APP on macOS 27.3 with the unchanged product code at `f1acc1591959c3bf5d6a94e5d972593a993fdaa6`. Only the test harness changed after packaging. The maintainer confirmed the published DMG matches the local build SHA-256; no rebuild or asset replacement is required. The release remains an RC. Native acceptance does not constitute a full regression run on every supported macOS version.

## 0.8.5 · 2026-12-11

- Added recovery for interrupted SSH restores and SFTP uploads. SFTP maintains the destination inode and its access controls. During replacement the destination name is temporarily unavailable.
- Made SSH config publication preserve concurrent external edits and retained the ten most recent Fernruf config backups.
- Persisted App Lock retry delays across restarts and moved PIN verification and Keychain work outside the shared state lock.
- Fixed workspace and Sync edits, refreshed backend translations, and updated serde_json.
- Set macOS 13.0 as the minimum, remapped local build paths, and documented third-party licenses.

## 0.8.4 · 2026-12-10

### Security

- SFTP uploads can replace an existing remote file after confirmation. The upload retains the destination inode, owner, group and ACL. Cancellation during staging leaves the original intact. The client keeps encrypted rollback data during publication.

## 0.8.3 · 2026-12-07

### Added

- **Password authentication (FR-011).** "New SSH host" offers a fourth choice: password authentication. The entry in `~/.ssh/config` sets `PreferredAuthentications password,keyboard-interactive` and `PubkeyAuthentication no`. OpenSSH itself asks for the password in the SSH terminal. Fernruf has no field for it: the password is never stored in the SSH config or the local database, written to logs or terminal history, included in synchronization or backups, or passed in process arguments or environment variables. Strict host-key checking and the fingerprint confirmation are unchanged. Monitoring and SFTP run without a terminal and cannot enter a password: such a server shows "Password required" and is not polled, and the SFTP panel says that it does not work with a password. The connection test reports whether the server offers password authentication; it never asks for the password. Entries with keys and the SSH agent work as before.
- Brand icon of the application.

### Fixed

- **SSH errors (FR-012).** A server that could not be reached was reported as "Could not verify the final SSH server key" and shown as a line at the bottom of the sidebar that could not be closed. Connection failures are now told apart by the words of OpenSSH: connection timeout, connection refused, network unreachable, DNS failure, authentication failure, unknown server key, changed server key and other SSH errors. Anything unrecognised keeps its text and is not given a guessed cause. The error opens in the application's dialog with a description in the interface language and the technical text, and it closes. Server cards name the cause of a failed background check. Host-key checking is not relaxed.
- Long messages in the sidebar wrap instead of breaking its layout.

### Changed

- The choice of keys in "New SSH host" is called "Authentication", because a password is now one of its options.

## 0.8.2 · 2026-12-06

### Security

- App Lock now stops Fernruf's terminal processes and their SSH port forwards on every lock path: manual, idle and the operating system's lock event. A PTY that is starting at the same moment is either stopped after registration or refused before a process is created. Visible and background terminal buffers are cleared, queued input and output are discarded, and xterm instances are unmounted; workspace layouts and tab IDs are preserved, and every tab waits for an explicit start after unlocking. In-flight SFTP transfers and the system SSH agent continue to operate.
- Keychain read errors now fail closed. The app stays locked and offers a retry; PIN, Touch ID, initial setup, update and disable are refused until a known record is read. A record that appears after the first read is not overwritten. Successful reads return to the normal PIN or Touch ID request, and Touch ID results are bound to the lock generation.
- SSH host-key confirmation is bound to a one-time backend token of up to 120 seconds. The token holds the profile, effective route, target host and port, key type, fingerprint and key; the WebView sends only the token, and the backend redeems it and rechecks the route and key before writing. A lock transition invalidates pending confirmations, and an existing changed key is rejected without touching `known_hosts`.
- The fingerprint shown for a new host is obtained by system OpenSSH over the effective route. Direct SSH, ProxyJump, ProxyCommand, HostKeyAlias and non-standard ports are covered, and the dialog shows the effective endpoint and SHA-256. A new key is checked in an isolated temporary trust store; the user's `known_hosts` is updated only after confirmation.
- Synchronization locking uses one atomic `hardlink@openssh.com` publication of `.lock`. Recovery verifies ownership, removes staging files belonging to the operation before release, and bounds release to three seconds; a lost response leaves a local intent for the next start. Servers must support `posix-rename@openssh.com` and `hardlink@openssh.com`.

### Changed

- New synchronization containers and passphrase rotation require at least 16 characters. Existing containers continue to open with their previous passphrase, and the minimum is not applied when reading them.
- SSH configuration updates use unique staging files with exclusive creation, preserve permissions and publish atomically. `known_hosts` additions take an exclusive lock, verify the preceding content and append without replacing existing entries; a hidden `~/.ssh/.fernruf-config.guard` file serializes Fernruf writers.
- Page load, window destruction and application exit revoke pending operations and stop owned SSH, SFTP and PTY child processes. Results from an old generation are discarded; a single worker holds exit until cleanup finishes, with synchronization release limited to three seconds and retried on the next launch if unconfirmed.
- Backup read, decryption, preview, export and import run on blocking workers outside the preview-cache mutex. A single owner serializes writes, a late result cannot republish a revoked preview, and rollback and retry after an import error are preserved.

### Fixed

- Terminal output and input queued before a lock can no longer reappear after unlocking; output from the revoked generation is not delivered.
- A backup preview that finishes decrypting after a lock or page change no longer becomes the current preview.
- Reopening an SSH configuration staging file no longer leaves the tail of a longer previous file in the configuration or its backup.
- A host-key confirmation that fails after the effective route or key changes writes nothing to `known_hosts`.

## 0.8.0 · 2026-12-05

### Added

- Workspaces. Each workspace has its own terminals, their order and the selected one. A single list of terminal components keeps the PTY and xterm.js instance of every session when workspaces are switched, so SSH sessions and local processes keep running. Tab IDs are shared across workspaces, and the limit of 12 tabs applies to the whole application.
- Up to four terminal windows per workspace: the inactive ones in one row on top, the active one below taking the full width and about half of the height. Every added terminal — SSH, local terminal or a server from the sidebar — gets a window of its own. A fifth is refused with a message; nothing that is already open is closed or replaced.
- A sidebar section lists the open sessions of all workspaces, grouped by workspace. Dragging a session onto a workspace moves it there without reconnecting or restarting its process: it leaves the previous workspace and becomes active in the new one. A workspace that already holds four terminals refuses the move, and the session stays where it was. From 0.8.0 on this is no longer a requirement of the following releases: it stays as it is and is not checked further.
- Any server from the sidebar can be dropped onto the work area to open a new SSH session, with the same host key check as adding an SSH terminal.
- Workspaces, tabs, terminal windows and their layout are carried through encrypted synchronization and backups. The layout is stored as one sync record, and its conflicts are resolved by the existing three-way merge. The binary containers and encryption parameters are unchanged, and earlier sync containers are read. After the layout has been published, every device needs support for sync schema 2.
- New backups use schema 3 and contain the application data. SSH configuration and keys can still be restored from backups of schemas 1 and 2.
- Deleting an SSH server. The button on the server's card opens a confirmation naming the server. Only that server's `Host` block is removed from `~/.ssh/config`, and a copy of the file is saved first. A block shared by several servers, or defined twice, is left alone with a message. The item “Delete server” is also in the context menu of a server in the sidebar and in the list.

### Changed

- Selecting a terminal in the top row swaps it with the active window; the other windows keep their places.
- Closing a window leaves no empty placeholder: the remaining windows of the row take the freed space, and when the active terminal is closed, one of the remaining terminals becomes active.
- The layout is formed automatically; the Split side and Split stack buttons were removed. Workspaces saved by earlier development builds keep their split trees as they were. A tree with more than four areas accepts no new terminals until some are closed.
- A restored workspace starts with no running sessions: its tabs wait for an explicit start, and a saved SSH tab goes through the same host key check.
- Deleting a workspace ends its sessions after a confirmation; deleting the last one creates an empty default workspace.
- The monitoring area is shared by all workspaces and is managed separately from the terminal layout.
- A layout that differs from the synchronized one stays in the settings until an explicit decision, also after a restart. Replacing the layout is available after all running and finished tabs are closed by hand. Monitoring of servers that arrive through synchronization or import is paused until it is resumed by hand.
- App Lock clears the visible and background terminal buffers and discards input and output queued before locking. Locking does not end processes or connections. The further polish of App Lock is planned for 1.0.

### Fixed

- Selecting a top-row terminal by clicking into it now makes it the active one, like its heading does: the two windows swap their places. Before, the focus turned the layout into one the app no longer recognised: headings showed numbers, and switching by heading or tab and the packing of windows after closing stopped working.
- Drag and drop from the sidebar no longer depends on reading the drag's data while the drag is over a target: the browser lists the drag's type but hands out no data, so the targets — the work area and the workspace headings — take the drag that this page started.
- The work area of an empty workspace takes the first server. Its only section with the drop handlers was hidden, so there was nowhere to drop the server.
- After unlocking, each terminal says that the session goes on and sends its size again, so that a full-screen program repaints. The screen used to stay empty until new output arrived: App Lock clears the buffers, and nothing redrew them.
- The page receives the backend's lock event, so a lock started by the backend, for example after the timeout, is shown at once. The subscription had been rejected by the permissions since 0.6.3.


## 0.7.2 · 2026-12-04

### Changed

- Adopted the system font and shared shadcn-svelte Button and Dialog components across the main interface.
- Extended the custom colour to the workspace, sidebar, dialogs and controls in both light and dark themes. Existing colour preferences are retained, the default palette can be restored, and the terminal keeps its own colours.

### Fixed

- Restored the New SSH Host dialog in the sidebar. Add now shows its disabled state for an invalid alias, and Refresh list works while terminal tabs are open.
- SSH tabs show available SHA-256 fingerprints for an unknown host and require explicit acceptance before saving its key in `known_hosts`. A changed known key is rejected.
