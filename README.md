# Fernruf

## Download · 0.8.6 RC

| Platform | Download | Release notes |
| --- | --- | --- |
| macOS 13+ · ARM64 | [DMG](https://github.com/dimadr/Fernruf/releases/download/v0.8.6-rc/Fernruf_0.8.6_aarch64.dmg) | [Notes](https://github.com/dimadr/Fernruf/releases/tag/v0.8.6-rc) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.8.6-rc/SHA256SUMS) |
| Windows 11 · x64 | [Installer EXE](https://github.com/dimadr/Fernruf/releases/download/v0.8.6-rc-windows/Fernruf_0.8.6_x64-setup.exe) · [Portable ZIP](https://github.com/dimadr/Fernruf/releases/download/v0.8.6-rc-windows/Fernruf_0.8.6_x64-portable.zip) | [Notes](https://github.com/dimadr/Fernruf/releases/tag/v0.8.6-rc-windows) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.8.6-rc-windows/SHA256SUMS.release) |

Free · FSAL-1.0 · Pre-release

<sub>macOS: ad-hoc signed, not notarized. Windows: unsigned.</sub>

**Your servers. Your keys. Your infrastructure.**

A lightweight, local-first SSH client and server management application for system administrators, developers and self-hosting enthusiasts.

SSH terminals, live server metrics, historical charts and a dual-pane SFTP file manager in a single desktop application. Built around system OpenSSH, not a proprietary connection service.

[Русский](README.ru.md) · [简体中文](README.zh-CN.md) · [Security](SECURITY.md) · [Encrypted synchronization](SYNC.md) · [Changelog](CHANGELOG.md) · [Releases](https://github.com/dimadr/Fernruf/releases)

![Version](https://img.shields.io/badge/version-0.8.6%20RC-477a68)
![Status](https://img.shields.io/badge/status-pre--release-777777)
![Platform](https://img.shields.io/badge/macOS%20ARM64%20%7C%20Windows%20x64-555555)
![SSH](https://img.shields.io/badge/SSH-OpenSSH-477a68)

> **v0.8.6 RC** — Apple Silicon (ARM64), macOS 13 or later. [Changes and native acceptance results](CHANGELOG.md).

## Screenshot

![Fernruf dashboard on macOS](https://raw.githubusercontent.com/dimadr/fernruf-site/main/assets/dashboard.webp)

## Why Fernruf?

- **Local first.** Manage servers directly from your computer, without deploying a management gateway.
- **Your existing SSH setup.** Fernruf builds the server list from literal aliases in `~/.ssh/config` and its supported Include files on startup. Favorites and groups follow those aliases. A new SSH or SFTP connection uses the current OpenSSH configuration, configured identities and host trust files.
- **No mandatory account or vendor cloud.** Optional synchronization uses your own SFTP storage.
- **No application telemetry.** No developer-operated analytics or synchronization service is part of the application design.
- **Free by design.** The project aims to provide its core functions without subscriptions or paid feature gates.
- **Small desktop footprint.** Rust and Tauri use the operating system's webview rather than shipping an entire Chromium runtime.

## Features

| Component | Capabilities |
| --- | --- |
| Hosts | Discover aliases from OpenSSH configuration; connection status; encrypted key unlocking through the local SSH agent |
| Terminal | Interactive SSH sessions using a real pseudo-terminal (PTY) and xterm.js; port forwardings from the user's SSH config are honored, while background probes and SFTP disable them; closing a tab never blocks the window and leaves other sessions running |
| Workspaces | Up to four terminal windows per workspace, three in a row above the active one; any server from the sidebar can be dropped onto the work area to open a session; the sidebar lists the open sessions of all workspaces, and dragging one moves it to another workspace without reconnecting |
| Local terminal | `+ Terminal` opens the user's login shell without a server; local and SSH tabs share one strip and the App Lock behaviour |
| Dashboard | Automatic monitoring of supported remote systems, including CPU, memory and disk usage; selecting a server in the left panel opens it on the right, before and after unlocking App Lock |
| Groups | Nested groups with create, rename, delete and drag-and-drop; deleting a group keeps its servers and SSH configuration; the structure is restored between launches |
| Favourites and search | Favourites section in the left panel; search by alias, address, user and group without changing the source data |
| SSH tabs | Up to 12 independent sessions; switching tabs and navigating never ends them; each tab keeps its own scrollback; connection state, renaming, close confirmation; SSH port forwarding from the user's config is kept and busy local ports are reported |
| History | Local SQLite storage and historical metrics charts |
| SFTP | Dual-pane local/remote browser; sorting, hidden files, multi-selection, drag and drop, file and directory transfers, progress, speed, cancellation, rename, creation and deletion |
| Safety | Transfer overwrite and deletion confirmations, staged publication of transferred files, and strict SSH host-key verification with explicit fingerprint confirmation for unknown hosts and rejection of changed keys |
| Window | Start size fits four server cards (2×2); the user's window size is restored between launches and capped to the screen work area with scaling applied |
| Synchronization | Optional encrypted SFTP synchronization of host aliases, group metadata and selected settings; conflict handling and explicit deletion records |
| Backup | Explicit encrypted `.fernbackup` export and import of profiles, settings and workspace layouts, with preview and support for restoring SSH configuration and keys from earlier archives |
| App Lock | Optional six-digit PIN and Touch ID; automatic lock at startup, after macOS screen lock, on sleep/wake and after 1–30 minutes of inactivity; manual lock from the sidebar or `Cmd+L`; escalating delays after failed attempts; backend-enforced lock state |
| Appearance | Light and dark themes, Russian, English, German and Simplified Chinese interface, and a custom interface colour with readable text contrast and reset to defaults |
| New SSH host | Dialog for a new `~/.ssh/config` entry: alias, hostname, user, port, SSH agent, an existing key, a new Ed25519 key from the system `ssh-keygen` or password authentication; config preview, backup before appending and a connection test |
| Work area | The terminal fills the work area while monitoring is hidden; with active monitoring a splitter sets the proportion, which is remembered between launches; maximize, restore and collapse |

Monitoring depends on the commands available on the remote host. SFTP has documented implementation limits; symbolic links are not copied as ordinary files.

### Changes in 0.8.6 RC

- Safer SFTP rename on supported OpenSSH servers, improved interrupted transfer recovery, backup and synchronization reliability, App Lock and SSH process cleanup, and macOS packaging checks.
- AST-01, AST-10 and R-02 passed native acceptance on macOS 27.3 using an isolated test APP with the release's unchanged product code. All 16 Astra findings are closed according to the completed acceptance. See the [changelog](CHANGELOG.md).

### Changes in 0.8.5

- Recovery for interrupted historical SSH restores and SFTP uploads.
- Safer SSH configuration publication and retention of the ten latest Fernruf-created configuration backups.
- App Lock retry delays persist across restarts.
- Workspace, synchronization and translation fixes; updated dependencies.
- Minimum macOS 13.0; Apple Silicon build verified. See the [changelog](CHANGELOG.md).

### Changes in 0.8.3

- **Password authentication.** The New SSH host dialog has a fourth choice. The entry in `~/.ssh/config` allows only `password` and `keyboard-interactive`; OpenSSH asks for the password in the SSH terminal when you connect. Fernruf has no field for it: the password is not stored in the SSH config or the local database, written to logs or terminal history, included in synchronization or backups, or passed in process arguments or environment variables. Strict host-key checking and the fingerprint confirmation stay as they are.
- **Background operations and passwords.** Monitoring and SFTP run without a terminal and cannot enter a password. Such a server shows "Password required" and is not polled; the SFTP panel says that it does not work with a password. Background commands never wait for one. Key and SSH agent entries work as before.
- **SSH errors.** A server that could not be reached was reported as a host key that could not be verified, in a line at the bottom of the sidebar that could not be closed. Errors are now told apart by the words of OpenSSH: connection timeout, connection refused, network unreachable, DNS failure, authentication failure, unknown server key, changed server key and other SSH errors. An error opens in a dialog with a description in the interface language and the technical text, and it can be closed. Host-key checking is not relaxed.
- **Brand icon.** Fernruf has its own application icon.

### Changes in 0.7.1

- **Terminal stability.** Closing a tab, including one with unread output, no longer blocks the window: the session is terminated on a background thread, pending output is drained and the child process is stopped without grace delays. Input to a shell that stopped reading times out instead of hanging. Other tabs, including a second session to the same server, keep running; a busy local forwarding port is reported without blocking. The close confirmation is rendered inside the application shell, so it is readable in both themes.
- **Local terminal.** `+ Terminal` next to `+ SSH` opens the login shell of the current user. App Lock stops local and SSH terminal processes and preserves their workspace layout.
- **Work area.** Resizing refits xterm.js and the PTY; the connection itself is not touched.
- **New SSH host.** The optional passphrase of a new key is passed to `ssh-keygen` through a pseudo-terminal and never appears in process arguments, environment variables, logs or synchronization data. Existing keys, an existing alias and a symlinked config are never overwritten; the host key of an unknown server is accepted only after confirmation. Nothing is changed on the remote server.
- **Interface languages.** The language is chosen in Settings, applies immediately and is stored on this device. Terminal output, server names and file names are never translated.
- **Sidebar colour.** Any colour by picker or HEX; text shades are derived from the colour to keep a contrast of at least 4.5.
- **Preparation for 0.8.** Terminal panes and the work area are separate components; splitting will reuse the terminal slot of the work area.

## Security and ownership

Fernruf uses the system OpenSSH executable and its trust model. SSH connection parameters remain under the user's control through OpenSSH configuration; the application does not silently trust unknown host keys or require changing remote sshd configuration.

**Password authentication uses the system OpenSSH only.** For an entry created with the password choice, `ssh` itself asks for the password in the terminal. The application never receives the password and asks for none: no field, command argument, environment variable, log line, synchronization payload or backup holds it. Monitoring and SFTP cannot authenticate such an entry and say so; they do not store a password to be able to.

Optional synchronization uses **Argon2id** for key derivation and **XChaCha20-Poly1305** authenticated encryption. The server stores an encrypted settings container; it can observe metadata such as file size and update times.

**SSH private keys, public keys, passwords, key passphrases, SSH configuration, known_hosts, terminal contents and monitoring history are excluded from automatic synchronization.**

An encrypted `.fernbackup` holds profiles, settings and workspace layouts. Applying an imported layout requires confirmation and leaves restored tabs waiting for manual launch. Earlier archives can still restore SSH configuration and keys, with preview, overwrite confirmation, staged writes, a restore journal and rollback. Import and export use native file dialogs and remember the last directory.

Synchronization is disabled by default. Choose a configured SSH alias for the SFTP destination. OpenSSH supplies the address, port and user on each connection. Disabling it does not remove local SSH, monitoring or SFTP functionality. Local databases are not encrypted by the sync passphrase.

App Lock is optional and stored only on this Mac. The Keychain holds a random salt and an Argon2id verifier, never the PIN itself; Touch ID is evaluated through macOS LocalAuthentication. The Rust backend owns the lock state and rejects sensitive commands while locked, including terminal input, new SFTP operations, key unlocking, synchronization and backup. Locking clears cached synchronization and backup secrets, clears terminal buffers, and stops Fernruf’s terminal processes and their SSH port forwards. Workspaces and layouts remain available for manual terminal launch after unlocking. SFTP transfers already in progress continue. If Keychain cannot be read, App Lock stays locked and offers a retry. The PIN verifier is excluded from synchronization and from `.fernbackup` archives. A forgotten PIN cannot be recovered from the application; remove the `com.dimadr.sshmanager.applock` item in Keychain Access to disable the lock.

Read the full [security model](SECURITY.md) and [synchronization specification](SYNC.md) before enabling synchronization. Keep independent backups. Targeted regression checks have passed; full regression and cross-version macOS testing have not been completed.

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
- Shared UI — shadcn-svelte Button and Dialog components with semantic colour tokens. Dialogs render inside the application shell. `TerminalArea` manages the split between monitoring and terminals.
- OpenSSH — connection transport and host verification.
- SQLite — local settings and monitoring history.
- RustCrypto — authenticated synchronization containers.

## Installation and development

The macOS package requires macOS 13 or later on Apple Silicon. The v0.8.6 RC DMG is available for download. The APP is ad-hoc signed, not notarized, and Gatekeeper may block its first launch. Intel Mac and Linux packages are not provided in this release.

**SFTP replacement:** the existing remote file must be no larger than 32 MiB, and its name is temporarily unavailable during publication. Interrupted transfers can be recovered on the originating Mac using the retained recovery journal and Keychain key. See [SECURITY.md](SECURITY.md) for prerequisites and recovery instructions.

To build from source, install Rust, Node.js/npm, OpenSSH and the [Tauri platform prerequisites](https://v2.tauri.app/start/prerequisites/). On macOS, install the Xcode command-line tools.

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

The packaging script signs the APP with the configured identity or an ad-hoc signature. It checks the APP signature before packaging and after mounting, and checks the disk image with `hdiutil verify`.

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
| 0.7.2 | Shared Button and Dialog components, app-wide colour, sidebar fixes and SSH tab fingerprint confirmation | Completed |
| 0.8.0 | Workspaces with up to four terminal windows, open sessions listed in the sidebar and moved between workspaces by drag-and-drop | Completed |
| 0.8.2 | Security hardening across App Lock, SSH host-key confirmation, synchronization and backups | Completed |
| 0.8.3 | Password authentication through system OpenSSH, classification and dialog for SSH errors, brand icon | Completed |
| 0.8.4 | Current SSH profile resolution, FR-013 fix, safer SFTP file replacement | Completed |
| 0.8.5 RC | Transactional SSH file restoration, interrupted SFTP transfer recovery, security hardening, FSAL-1.0, first public macOS ARM64 release | Published |
| **0.8.6 RC** | SFTP rename safety, backup and sync reliability, App Lock hardening, SSH process lifecycle fixes, macOS packaging verification | **Published** |
| **0.8.6 RC · Windows** | Windows 11 x64, portable ZIP and NSIS installer; native Windows acceptance | **Published (pre-release)** |
| 0.9 | Cross-platform support for macOS, Windows and Linux, GitHub Actions | In progress |
| 1.0 | Independent security audit, stabilization and first stable cross-platform release | Planned |

Offline backup/import is a separate, explicit operation; it does not change the automatic synchronization exclusion of SSH keys and credentials.

## Support and feedback

Fernruf is provided free of charge, AS IS. Individual technical support is not offered. Use [Issues](https://github.com/dimadr/Fernruf/issues/new/choose) for reproducible bugs and concrete feature requests. The maintainer reviews submissions at their discretion; replies, fixes and delivery dates are not guaranteed. Read [SECURITY.md](SECURITY.md) before reporting vulnerabilities. Do not publish credentials or private configuration.

## License and project status

Fernruf is free, source-available software under the [Fernruf Source Available License 1.0 (FSAL-1.0)](LICENSE) ([Russian translation](LICENSE.ru.md)). Personal and commercial use, internal modifications and free redistribution of unmodified copies are permitted. Sale, redistribution of modified versions and reuse of Fernruf code in other products require prior written authorization from the copyright holder. Voluntary contributions are welcome and confer no additional rights. The software is provided AS IS.

Fernruf is pre-release software. Keep independent backups and evaluate it before using it with critical infrastructure.

Third-party dependency license inventory: [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md).

Project website: [Fernruf](https://dimadr.github.io/fernruf-site/).

Maintainer: [dimadr](https://github.com/dimadr).
