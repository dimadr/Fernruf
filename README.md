# Fernruf

**Your servers. Your keys. Your infrastructure.**

A lightweight, local-first SSH client and server management application for system administrators, developers and self-hosting enthusiasts.

SSH terminals, live server metrics, historical charts and a dual-pane SFTP file manager in a single desktop application. Built around system OpenSSH, not a proprietary connection service.

[Русский](README.ru.md) · [Security](SECURITY.md) · [Encrypted synchronization](SYNC.md) · [Releases](https://github.com/dimadr/Fernruf/releases)

![Version](https://img.shields.io/badge/version-0.7.1-477a68)
![Status](https://img.shields.io/badge/status-pre--release-777777)
![Platform](https://img.shields.io/badge/macOS-Apple%20Silicon-555555)
![SSH](https://img.shields.io/badge/SSH-OpenSSH-477a68)

> **Development status:** v0.7.1 is the current development milestone. The application, bundle and user interface are now branded Fernruf. The bundle identifier and local data location remain unchanged for compatibility with existing installations. Linux release packaging and the final security audit are pending.

## Why Fernruf?

- **Local first.** Manage servers directly from your computer, without deploying a management gateway.
- **Your existing SSH setup.** Reuse OpenSSH aliases, configuration, keys and agent. No separate proprietary credential vault is required.
- **No mandatory account or vendor cloud.** Optional synchronization uses your own SFTP storage.
- **No application telemetry.** No developer-operated analytics or synchronization service is part of the application design.
- **Free by design.** The project aims to provide its core functions without subscriptions or paid feature gates.
- **Small desktop footprint.** Rust and Tauri use the operating system's webview rather than shipping an entire Chromium runtime.

## Available in v0.7.1

| Component | Capabilities |
| --- | --- |
| Hosts | Discover aliases from OpenSSH configuration; connection status; encrypted key unlocking through the local SSH agent |
| Terminal | Interactive SSH sessions using a real pseudo-terminal (PTY) and xterm.js; port forwardings from the user's SSH config are honored, while background probes and SFTP disable them; closing a tab never blocks the window and leaves other sessions running |
| Local terminal | `+ Terminal` opens the user's login shell without a server; local and SSH tabs share one strip and the App Lock behaviour |
| Dashboard | Automatic monitoring of supported remote systems, including CPU, memory and disk usage; selecting a server in the left panel opens it on the right, before and after unlocking App Lock |
| Groups | Nested groups with create, rename, delete and drag-and-drop; deleting a group keeps its servers and SSH configuration; the structure is restored between launches |
| Favourites and search | Favourites section in the left panel; search by alias, address, user and group without changing the source data |
| SSH tabs | Up to 12 independent sessions; switching tabs and navigating never ends them; each tab keeps its own scrollback; connection state, renaming, close confirmation; SSH port forwarding from the user's config is kept and busy local ports are reported |
| History | Local SQLite storage and historical metrics charts |
| SFTP | Dual-pane local/remote browser; sorting, hidden files, multi-selection, drag and drop, file and directory transfers, progress, speed, cancellation, rename, creation and deletion |
| Safety | Transfer overwrite and deletion confirmations; staged publication of transferred files; strict SSH host-key verification |
| Window | Start size fits four server cards (2×2); the user's window size is restored between launches and capped to the screen work area with scaling applied |
| Synchronization | Optional encrypted SFTP synchronization of host aliases, group metadata and selected settings; conflict handling and explicit deletion records |
| Backup | Explicit encrypted `.fernbackup` export and import of profiles, settings, SSH config and selected keys, with native file dialogs, remembered last directory, preview, preflight validation, staged writes, a restore journal and rollback on error |
| App Lock | Optional six-digit PIN and Touch ID; automatic lock at startup, after macOS screen lock, on sleep/wake and after 1–30 minutes of inactivity; manual lock from the sidebar or `Cmd+L`; escalating delays after failed attempts; backend-enforced lock state |
| Appearance | Light and dark themes; Russian, English, German and Simplified Chinese interface; custom sidebar colour with readable text contrast |
| New SSH host | Dialog for a new `~/.ssh/config` entry: alias, hostname, user, port, SSH agent, an existing key or a new Ed25519 key from the system `ssh-keygen`; config preview, backup before appending and a connection test |
| Work area | The terminal fills the work area while monitoring is hidden; with active monitoring a splitter sets the proportion, which is remembered between launches; maximize, restore and collapse |

Monitoring depends on the commands available on the remote host. SFTP has documented implementation limits; symbolic links are not copied as ordinary files. Terminal splitting and workspaces are planned for 0.8.

### Changes in 0.7.1

- **Terminal stability.** Closing a tab, including one with unread output, no longer blocks the window: the session is terminated on a background thread, pending output is drained and the child process is stopped without grace delays. Input to a shell that stopped reading times out instead of hanging. Other tabs, including a second session to the same server, keep running; a busy local forwarding port is reported without blocking. The close confirmation is rendered inside the application shell, so it is readable in both themes.
- **Local terminal.** `+ Terminal` next to `+ SSH` opens the login shell of the current user. While App Lock is locked, local terminals block input and discard output like SSH sessions.
- **Work area.** Resizing refits xterm.js and the PTY; the connection itself is not touched.
- **New SSH host.** The optional passphrase of a new key is passed to `ssh-keygen` through a pseudo-terminal and never appears in process arguments, environment variables, logs or synchronization data. Existing keys, an existing alias and a symlinked config are never overwritten; the host key of an unknown server is accepted only after confirmation. Nothing is changed on the remote server.
- **Interface languages.** The language is chosen in Settings, applies immediately and is stored on this device. Terminal output, server names and file names are never translated.
- **Sidebar colour.** Any colour by picker or HEX; text shades are derived from the colour to keep a contrast of at least 4.5.
- **Preparation for 0.8.** Terminal panes and the work area are separate components; splitting will reuse the terminal slot of the work area.

## Security and ownership

Fernruf uses the system OpenSSH executable and its trust model. SSH connection parameters remain under the user's control through OpenSSH configuration; the application does not silently trust unknown host keys or require changing remote sshd configuration.

Optional synchronization uses **Argon2id** for key derivation and **XChaCha20-Poly1305** authenticated encryption. The server stores an encrypted settings container; it can observe metadata such as file size and update times.

**SSH private keys, public keys, passwords, key passphrases, SSH configuration, known_hosts, terminal contents and monitoring history are excluded from automatic synchronization.**

Offline backup is a separate explicit operation. A `.fernbackup` archive uses Argon2id and XChaCha20-Poly1305, may contain SSH config and explicitly selected private keys, and never includes keys unless they are selected. Import shows a preview, requires a separate confirmation before overwriting existing files, rejects unsafe paths and symbolic links, and restores private keys with owner-only permissions. Import and export use native file dialogs and pass selected paths unchanged, so spaces, Unicode, long components and external-volume paths work without manual path parsing. The last used directory is remembered for later backup operations. The selected files are preflighted and staged before any destination is replaced; a restore journal tracks the operation and failures trigger rollback. Existing private keys are held only in memory for rollback, so no unencrypted backup copies of keys are written. No unencrypted temporary archive is produced.

Synchronization is disabled by default. A user-provided SFTP server is only required when this feature is enabled. Disabling it does not remove local SSH, monitoring or SFTP functionality. Local databases are not encrypted by the sync passphrase.

App Lock is optional and stored only on this Mac. The Keychain holds a random salt and an Argon2id verifier, never the PIN itself; Touch ID is evaluated through macOS LocalAuthentication. The Rust backend owns the lock state and rejects sensitive commands while locked, including terminal input, new SFTP operations, key unlocking, synchronization and backup. Locking clears cached synchronization and backup secrets but deliberately leaves active SSH sessions, port forwards and in-flight transfers running; the terminal buffer is cleared and new output is discarded until unlock. The PIN verifier is excluded from synchronization and from `.fernbackup` archives. A forgotten PIN cannot be recovered from the application; remove the `com.dimadr.sshmanager.applock` item in Keychain Access to disable the lock.

Read the full [security model](SECURITY.md) and [synchronization specification](SYNC.md) before enabling synchronization. Keep independent backups. The application is still under development and has not completed its final independent audit.

## How Fernruf fits among SSH tools

Different products solve different problems. This comparison describes their public positioning, not a security ranking or a claim of feature superiority.

| Project | Main approach | Notable strengths |
| --- | --- | --- |
| **Fernruf** | Local desktop application using system OpenSSH | Integrated monitoring/history and dual-pane SFTP; optional encrypted synchronization on user-owned storage |
| [Termius](https://www.termius.com/pricing) | Cross-platform SSH client with local and subscription-based features | Host organization, SSH/SFTP, cross-device synchronization on eligible plans |
| [Tabby](https://tabby.sh/about/features) | Extensible cross-platform terminal | SSH, local shells, serial connections, tabs, split panes and plugins |
| [OmnySSH](https://github.com/timhartmann7/omnyssh) | Rust-based server manager with GUI and TUI | Live monitoring, SSH terminal, dual-pane SFTP and administrative tools |
| [Termix](https://github.com/Termix-SSH/Termix) | Self-hosted, plugin-based server management platform | SSH, file management, metrics, remote desktop and other management plugins |

Fernruf focuses on a simple combination: existing OpenSSH infrastructure, direct desktop access, local history and optional self-hosted synchronization, without a required central account.

Competitor descriptions are based on their linked official documentation as of 2026-12-01; features and plans may change.

## Architecture

    Desktop UI — SvelteKit / TypeScript / xterm.js
                 |
          Tauri IPC boundary
                 |
              Rust core
         /       |        \
      OpenSSH   SQLite    encrypted sync container
         |                  |
    SSH / SFTP          user-owned SFTP storage

- Tauri 2 and Rust — desktop runtime, process lifecycle and backend.
- SvelteKit, Svelte 5 and TypeScript — interface.
- xterm.js and portable-pty — interactive terminal.
- Interface strings — one catalogue (`src/lib/i18n/messages.ts`) with a key per text and four languages; messages from the backend are mapped by exact text or by template.
- Shared UI — one `Dialog` component rendered inside the application shell; `TerminalArea` owns the split between monitoring and terminals, `TerminalPane` knows nothing about tabs or layout. The component layer planned for 0.7.2 builds on these files.
- OpenSSH — connection transport and host verification.
- SQLite — local settings and monitoring history.
- RustCrypto — authenticated synchronization containers.

## Installation and development

The current tested development target is macOS on Apple Silicon. A local DMG is produced with an ad-hoc signature whose integrity is verified before packaging and after extraction; public Developer ID signing, notarization and installation validation are not yet established. Linux packaging is planned for 0.9.

To build from source, install Rust, Node.js/npm, OpenSSH and the [Tauri platform prerequisites](https://v2.tauri.app/start/prerequisites/). On macOS, install the Xcode command-line tools. Use an account with repository access while the project is private.

~~~sh
git clone https://github.com/dimadr/Fernruf.git
cd Fernruf
npm ci
npm run tauri dev
~~~

Build and verify a macOS disk image:

~~~sh
npm run tauri build -- --bundles app
npm run package:macos
~~~

The packaging script ad-hoc signs the APP when no Developer ID identity is configured, verifies the code signature with `codesign --verify --deep --strict`, creates the DMG with `hdiutil`, then mounts it and verifies the extracted APP signature again. It does not disable Gatekeeper or require Finder automation.

Check the frontend and backend:

~~~sh
npm run check
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
node --test tests/*.test.mjs
~~~

The bundle identifier `com.dimadr.sshmanager` and the Cargo crate name are retained so existing local data and build configuration remain compatible. Build output paths depend on your Cargo target directory.

## Roadmap

| Version | Milestone | Status |
| --- | --- | --- |
| 0.6.1 | Synchronization reliability and security fixes | Completed |
| 0.6.2 | Offline encrypted export/import; optional explicitly selected SSH keys; passphrase of at least 20 characters; Fernruf rebranding | Completed |
| 0.6.3 | App Lock with six-digit PIN and Touch ID; automatic and manual locking; backend-enforced command guards; sensitive cache clearing | Completed |
| 0.7.0 | Nested host groups with drag-and-drop, favourites and search, independent SSH tabs, groups and favourites in synchronization and backups | Completed |
| 0.7.1 | Terminal stability, local terminal tabs, resizable work area, New SSH host dialog, interface languages, sidebar colour | Completed |
| 0.7.2 | Unified component layer (shadcn-svelte) on top of the shared dialogs, styles and translations | Planned |
| 0.8 | Workspaces and parallel terminals | Planned |
| 0.9 | macOS and Linux packages; GitHub Actions | Planned |
| 1.0 | Final independent security audit and release readiness | Planned |

Offline backup/import is a separate, explicit operation; it does not change the automatic synchronization exclusion of SSH keys and credentials.

## License and project status

The project is intended to be free and open source. The package metadata currently declares MIT, but a standalone license text has not yet been committed. The maintainer will finalize the distribution terms before the public release.

Fernruf is pre-release software. Keep independent backups and evaluate it before using it with critical infrastructure.

Maintainer: [dimadr](https://github.com/dimadr).
