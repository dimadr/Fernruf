# Fernruf

**Your servers. Your keys. Your infrastructure.**

A lightweight, local-first SSH client and server management application for system administrators, developers, and self-hosting enthusiasts.

[Русский](README.ru.md) · [Deutsch](README.de.md) · [简体中文](README.zh-CN.md) · [Security](SECURITY.md) · [Sync Spec](SYNC.md) · [Changelog](CHANGELOG.md) · [Website](https://dimadr.github.io/fernruf-site/)

SSH terminals, live server metrics, historical charts, and a dual-pane SFTP file manager in a single desktop application. Built around system **OpenSSH**, not a proprietary connection service. All core features are identical across **macOS**, **Windows**, and **Linux**.

## Downloads

| Platform | Package | Requirements | How to use & Checksums |
| --- | --- | --- | --- |
| **macOS** | [Fernruf_0.9.1_aarch64.dmg](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_aarch64.dmg) | macOS 13+ · Apple Silicon (ARM64) | Open the image and drag Fernruf to Applications · [Release notes](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS) |
| **Windows** | [Installer (.exe)](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_x64-setup.exe) · [Portable ZIP](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_x64-portable.zip) · [Standalone (`Fernruf.exe`)](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf.exe) | Windows 10/11 · x64 | Run the NSIS installer, extract the portable ZIP, or run `Fernruf.exe` · [Release notes](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS) |
| **Linux** | [AppImage](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_amd64.AppImage) · [DEB](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/Fernruf_0.9.1_amd64.deb) | Debian 13 / Ubuntu 26.04 Desktop · x86-64 | `chmod +x` + run AppImage, or `sudo apt install ./Fernruf_0.9.1_amd64.deb` · [Release notes](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1) · [SHA-256](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS) |

> [!NOTE]
> **Fernruf 0.9.1 Release** · macOS · Windows · Linux · [SHA256SUMS](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS).
> Fernruf uses system OpenSSH. The macOS app is ad-hoc signed and not notarized by Apple; Windows binaries are unsigned. **Linux testing note:** App Lock behaviour across suspend and resume still needs verification on physical x86-64 hardware.

### Verify your download

Download [SHA256SUMS](https://github.com/dimadr/Fernruf/releases/download/v0.9.1/SHA256SUMS) and compare the entry for your file with the local SHA-256 digest (run from the download directory and substitute your filename if needed):

- **macOS:** `shasum -a 256 Fernruf_0.9.1_aarch64.dmg`
- **Windows PowerShell:** `Get-FileHash -Algorithm SHA256 .\Fernruf_0.9.1_x64-setup.exe`
- **Linux:** `sha256sum Fernruf_0.9.1_amd64.AppImage`

## Screenshot

![Fernruf server dashboard showing nine compact cards](https://raw.githubusercontent.com/dimadr/fernruf-site/main/assets/dashboard.webp)

*English interface · AI-generated illustration with sample servers*

## Table of Contents

- [Why Fernruf?](#why-fernruf)
- [Features](#features)
- [Recent Release Highlights](#recent-release-highlights)
- [Security and Ownership](#security-and-ownership)
- [Architecture](#architecture)
- [How Fernruf Fits Among SSH Tools](#how-fernruf-fits-among-ssh-tools)
- [Installation and Development](#installation-and-development)
- [Roadmap](#roadmap)
- [Support and Feedback](#support-and-feedback)
- [License and Project Status](#license-and-project-status)

## Why Fernruf?

- **Local first.** Manage servers directly from your computer without deploying a management gateway.
- **Your existing SSH setup.** Fernruf builds the server list from literal aliases in `~/.ssh/config` and its supported `Include` files on startup. Favorites and groups follow those aliases. New SSH or SFTP connections use the current OpenSSH configuration, configured identities, and host trust files.
- **No mandatory account or vendor cloud.** Optional synchronization uses your own SFTP storage.
- **No application telemetry.** No developer-operated analytics or synchronization service is part of the application design.
- **Free by design.** Core functions are provided without subscriptions or paid feature gates.
- **Small desktop footprint.** Rust and Tauri use the operating system's webview rather than shipping a bundled Chromium runtime.

## Features

| Component | Capabilities |
| --- | --- |
| **Hosts** | Discover aliases from OpenSSH configuration; connection status; encrypted key unlocking through the local SSH agent. |
| **Terminal** | Interactive SSH sessions using a real pseudo-terminal (PTY) and `xterm.js`; port forwardings from the user's SSH config are honored, while background probes and SFTP disable them; closing a tab never blocks the window and leaves other sessions running. |
| **Workspaces** | Up to four terminal windows per workspace, three in a row above the active one; any server from the sidebar can be dropped onto the work area to open a session; the sidebar lists open sessions across all workspaces, and dragging one moves it without reconnecting. |
| **Local terminal** | `+ Terminal` opens the user's login shell without a server; local and SSH tabs share one strip and the App Lock behavior. |
| **Dashboard** | Automatic monitoring of supported remote systems, including CPU, memory, and disk usage; selecting a server in the left panel opens it on the right, before and after unlocking App Lock. |
| **Groups** | Nested groups with create, rename, delete, and drag-and-drop; deleting a group keeps its servers and SSH configuration; the structure is restored between launches. |
| **Favourites & search** | Favourites section in the left panel; search by alias, address, user, and group without changing the source data. |
| **SSH tabs** | Up to 12 independent sessions; switching tabs and navigating never ends them; each tab keeps its own scrollback; connection state, renaming, close confirmation; SSH port forwarding from the user's config is kept and busy local ports are reported. |
| **History** | Local SQLite storage and historical metrics charts. |
| **SFTP** | Dual-pane local/remote browser; sorting, hidden files, multi-selection, drag and drop, file and directory transfers, progress, speed, cancellation, rename, creation, and deletion. |
| **Safety** | Transfer overwrite and deletion confirmations, staged publication of transferred files, and strict SSH host-key verification with explicit fingerprint confirmation for unknown hosts and rejection of changed keys. |
| **Window** | Start size fits four server cards (2×2); the user's window size is restored between launches and capped to the screen work area with scaling applied. |
| **Synchronization** | Optional encrypted SFTP synchronization of host aliases, group metadata, and selected settings; conflict handling and explicit deletion records. |
| **Backup** | Explicit encrypted `.fernbackup` export and import of profiles, settings, and workspace layouts, with preview and support for restoring SSH configuration and keys from earlier archives. |
| **App Lock** | Optional six-digit PIN across all platforms (plus Touch ID on macOS); automatic lock at startup, on OS screen lock or sleep/wake, and after 1–30 minutes of inactivity; manual lock from the sidebar or `Cmd+L` / `Ctrl+L`; escalating delays after failed attempts; backend-enforced lock state. |
| **Appearance** | Light and dark themes, Russian, English, German, and Simplified Chinese interface, and a custom interface color with readable text contrast and reset to defaults. |
| **New SSH host** | Dialog for a new `~/.ssh/config` entry: alias, hostname, user, port, SSH agent, existing key, new Ed25519 key from system `ssh-keygen`, or password authentication; config preview, backup before appending, and connection test. |
| **Work area** | The terminal fills the work area while monitoring is hidden; with active monitoring a splitter sets the proportion, remembered between launches; maximize, restore, and collapse. |

> Monitoring depends on the commands available on the remote host. SFTP has documented implementation limits; symbolic links are not copied as ordinary files.

## Recent Release Highlights

### [v0.9.1](https://github.com/dimadr/Fernruf/releases/tag/v0.9.1)

Fernruf 0.9.1 keeps server cards 205 px tall on macOS, Windows and Linux. Buttons and CPU, RAM and disk bars stay aligned as metrics arrive.

Auto sits beside the server address and Unlock beside the lock status. Hover over Password required for details. Long names and messages scroll within the card.

### v0.9.0

- **Cross-platform parity.** Brings **macOS**, **Windows**, and **Linux** to the same `0.9.0` release number with the same core feature set across all three operating systems.
- **Linux desktop packages.** Official `AppImage` and `.deb` packages for Debian 13 and Ubuntu 26.04 (x86-64), with theme-matched controls, distinct destructive actions, and localized SSH recovery startup warnings (SSH stays blocked while recovery is pending).
- **German interface.** German translations aligned across macOS, Windows, and Linux with platform-specific prompts (macOS Keychain, Windows Credential Manager). Select **Deutsch** in Settings; Fernruf remembers your choice on this device.

### v0.8.6 RC

- Safer SFTP rename on supported OpenSSH servers, improved interrupted transfer recovery, backup and synchronization reliability, App Lock and SSH process cleanup, and macOS packaging checks.
- AST-01, AST-10, and R-02 passed native acceptance on macOS 27.3 using an isolated test APP with the release's unchanged product code. All 16 Astra findings are closed according to the completed acceptance. See the [changelog](CHANGELOG.md).

#### v0.8.5

- Recovery for interrupted historical SSH restores and SFTP uploads.
- Safer SSH configuration publication and retention of the ten latest Fernruf-created configuration backups.
- App Lock retry delays persist across restarts.
- Workspace, synchronization, and translation fixes; updated dependencies.
- Minimum macOS 13.0; Apple Silicon build verified. See the [changelog](CHANGELOG.md).

#### v0.8.3

- **Password authentication.** The New SSH host dialog includes a fourth choice allowing only `password` and `keyboard-interactive`; OpenSSH asks for the password in the SSH terminal when connecting. Fernruf never stores, logs, syncs, or passes passwords in process arguments or environment variables.
- **Background operations and passwords.** Monitoring and SFTP run without a terminal and cannot enter a password; such servers show "Password required" and are not polled. Key and SSH agent entries work as before.
- **SSH errors.** Distinguishes connection timeout, connection refused, network unreachable, DNS failure, authentication failure, unknown server key, changed server key, and other SSH errors in a dismissible dialog with localized explanation and technical text.
- **Brand icon.** Dedicated application icon introduced.

#### v0.7.1

- **Terminal stability.** Closing a tab terminates the session on a background thread, drains pending output, and stops child processes without grace delays or blocking the UI.
- **Local terminal.** `+ Terminal` next to `+ SSH` opens the login shell of the current user; App Lock stops local and SSH terminal processes and preserves their workspace layout.
- **Work area.** Resizing refits `xterm.js` and the PTY without dropping the connection.
- **New SSH host.** Optional passphrase passed to `ssh-keygen` via PTY only; existing keys, aliases, and symlinked configs are never overwritten.
- **Interface languages & sidebar color.** Immediate language switching stored locally; custom sidebar color keeping at least 4.5 contrast.
- **Preparation for 0.8.** Terminal panes and the work area refactored into separate components.

## Security and Ownership

Fernruf uses the system OpenSSH executable and its trust model. Connection parameters remain under the user's control through OpenSSH configuration; unknown host keys are never silently trusted, and no remote `sshd` changes are required.

- **Password authentication:** Handled exclusively by system OpenSSH inside the terminal. No field, command argument, environment variable, log line, synchronization payload, or backup holds the password. Monitoring and SFTP cannot authenticate such an entry and explicitly report it.
- **Encrypted synchronization:** Disabled by default. Uses **Argon2id** for key derivation and **XChaCha20-Poly1305** authenticated encryption over user-owned SFTP storage. The server stores an encrypted settings container and can observe metadata such as file size and update times.
- **Sync exclusions:** SSH private keys, public keys, passwords, key passphrases, SSH configuration, `known_hosts`, terminal contents, and monitoring history are excluded from automatic synchronization.
- **Backups:** Encrypted `.fernbackup` archives hold profiles, settings, and workspace layouts. Earlier archives can restore SSH configuration and keys with preview, overwrite confirmation, staged writes, a restore journal, and rollback. Import and export use native file dialogs and remember the last directory.
- **App Lock:** Optional and stored locally in the operating system's credential store (macOS Keychain, Windows Credential Manager, or Linux Secret Service). Holds a random salt and Argon2id verifier (never the PIN); Touch ID on macOS uses `LocalAuthentication`. The Rust backend owns the lock state and rejects sensitive commands while locked, clearing cached secrets and terminal buffers and terminating terminal processes and port forwards while leaving active SFTP transfers running. To reset a forgotten PIN, remove the `com.dimadr.sshmanager.applock` entry from your system credential store (e.g., Keychain Access on macOS).

> [!IMPORTANT]
> Read the full [security model](SECURITY.md) and [synchronization specification](SYNC.md) before enabling synchronization. Keep independent backups. Local databases are not encrypted by the sync passphrase.

## Architecture

```text
Desktop UI — SvelteKit / TypeScript / xterm.js
             |
      Tauri IPC boundary
             |
          Rust core
     /       |        \
  OpenSSH   SQLite    encrypted sync container
     |                  |
SSH / SFTP          user-owned SFTP storage
```

| Layer | Technology / Responsibility |
| --- | --- |
| **Runtime & backend** | Tauri 2 and Rust — desktop runtime, process lifecycle, and backend guards |
| **Interface & terminal** | SvelteKit, Svelte 5, TypeScript, `xterm.js`, and `portable-pty` |
| **UI & localization** | `shadcn-svelte` Button/Dialog with semantic color tokens; single catalogue (`src/lib/i18n/messages.ts`) in 4 languages |
| **Transport & trust** | System OpenSSH — connections and host-key verification |
| **Local storage** | SQLite — local settings and monitoring history |
| **Cryptography** | `RustCrypto` — authenticated synchronization containers (`Argon2id` + `XChaCha20-Poly1305`) |

## How Fernruf Fits Among SSH Tools

Public positioning summary based on linked official documentation as of `2026-12-01` (not a security ranking or a claim of feature superiority):

| Project | Main approach | Notable strengths |
| --- | --- | --- |
| [**Fernruf**](https://dimadr.github.io/fernruf-site/) | Local desktop application using system OpenSSH | Integrated monitoring/history and dual-pane SFTP; optional encrypted synchronization on user-owned storage |
| [Termius](https://www.termius.com/pricing) | Cross-platform SSH client with local and subscription-based features | Host organization, SSH/SFTP, cross-device synchronization on eligible plans |
| [Tabby](https://tabby.sh/about/features) | Extensible cross-platform terminal | SSH, local shells, serial connections, tabs, split panes, and plugins |
| [OmnySSH](https://github.com/timhartmann7/omnyssh) | Rust-based server manager with GUI and TUI | Live monitoring, SSH terminal, dual-pane SFTP, and administrative tools |
| [Termix](https://github.com/Termix-SSH/Termix) | Self-hosted, plugin-based server management platform | SSH, file management, metrics, remote desktop, and other management plugins |

## Installation and Development

### Platform Notes

All three platforms provide the same core Fernruf features and use the system OpenSSH client:

- **macOS:** Requires macOS 13+ on Apple Silicon (ARM64). Open `Fernruf_0.9.1_aarch64.dmg` and drag Fernruf to Applications. The app has an ad hoc signature and has not been notarized by Apple. Gatekeeper may warn on first launch.
- **Windows:** Requires Windows 10/11 x64. Use the NSIS installer (`Fernruf_0.9.1_x64-setup.exe`), extract the portable ZIP (`Fernruf_0.9.1_x64-portable.zip`), or run standalone `Fernruf.exe` (the same executable as in the ZIP). Windows binaries are unsigned; SmartScreen may warn on first launch. Windows sources live in the [`windows-foundation` branch](https://github.com/dimadr/Fernruf/tree/windows-foundation).
- **Linux:** Targets Debian 13 / Ubuntu 26.04 Desktop (x86-64). Install `Fernruf_0.9.1_amd64.deb` via `sudo apt install ./Fernruf_0.9.1_amd64.deb`, or run `chmod +x Fernruf_0.9.1_amd64.AppImage && ./Fernruf_0.9.1_amd64.AppImage`. App Lock behaviour across suspend and resume still needs verification on physical x86-64 hardware. Linux sources live in the [`linux-port` branch](https://github.com/dimadr/Fernruf/tree/linux-port).

> [!WARNING]
> **SFTP replacement limit:** The existing remote file must be no larger than `32 MiB`, and its name is temporarily unavailable during publication. Interrupted transfers can be recovered on the originating Mac using the retained recovery journal and Keychain key. See [SECURITY.md](SECURITY.md) for details.

### Building from Source

Prerequisites: Rust, Node.js/npm, OpenSSH, and [Tauri platform prerequisites](https://v2.tauri.app/start/prerequisites/). On macOS, install the Xcode command-line tools.

```sh
git clone https://github.com/dimadr/Fernruf.git
cd Fernruf
npm ci
npm run tauri dev
```

Package and verify a macOS disk image:

```sh
npm run tauri build -- --bundles app
npm run package:macos
```

Run frontend and backend checks:

```sh
npm run check
npm run build
cargo test --locked --manifest-path src-tauri/Cargo.toml
node --test tests/*.test.mjs
```

> The bundle identifier `com.dimadr.sshmanager` and the Cargo crate name are retained so existing local data and build configuration remain compatible.

## Roadmap

| Version | Milestone | Status |
| --- | --- | --- |
| `0.6.1` | Synchronization reliability and security fixes | Completed |
| `0.6.2` | Offline encrypted export/import; optional SSH keys; 20+ char passphrase; Fernruf rebranding | Completed |
| `0.6.3` | App Lock (6-digit PIN, Touch ID); auto/manual lock; backend guards; cache clearing | Completed |
| `0.7.0` | Nested host groups with drag-and-drop, favourites and search, independent SSH tabs | Completed |
| `0.7.1` | Terminal stability, local terminal tabs, resizable work area, New SSH host dialog, i18n, sidebar color | Completed |
| `0.7.2` | Shared Button/Dialog components, app-wide color, sidebar fixes, tab fingerprint confirmation | Completed |
| `0.8.0` | Workspaces with up to four terminal windows; drag-and-drop sessions between workspaces | Completed |
| `0.8.2` | Security hardening across App Lock, SSH host-key confirmation, sync, and backups | Completed |
| `0.8.3` | Password auth through system OpenSSH, SSH error classification dialog, brand icon | Completed |
| `0.8.4` | Current SSH profile resolution, FR-013 fix, safer SFTP file replacement | Completed |
| `0.8.5 RC` | Transactional SSH file restore, SFTP recovery, FSAL-1.0, first public macOS ARM64 release | Published |
| **`0.8.6 RC`** | SFTP rename safety, backup/sync reliability, App Lock & SSH lifecycle fixes (macOS ARM64, Windows x64) | Published |
| **`0.9.0`** | **macOS · Windows · Linux · Deutsch** (cross-platform feature & release parity) | **Released** |
| **`0.9.1`** | Compact server cards · macOS · Windows · Linux | **Released** |
| `1.0` | Independent security audit, stabilization, and first stable cross-platform release | Planned |

## Support and Feedback

Fernruf is provided free of charge, **AS IS**. Individual technical support is not offered. Use [GitHub Issues](https://github.com/dimadr/Fernruf/issues/new/choose) for reproducible bugs and concrete feature requests. Read [SECURITY.md](SECURITY.md) before reporting vulnerabilities and never publish credentials or private configuration.

## License and Project Status

Fernruf is free, source-available software under the [Fernruf Source Available License 1.0 (FSAL-1.0)](LICENSE) ([Russian translation](LICENSE.ru.md)). Personal and commercial use, internal modifications, and free redistribution of unmodified copies are permitted. Sale, redistribution of modified versions, and reuse of Fernruf code in other products require prior written authorization from the copyright holder.

Fernruf is pre-release software. Keep independent backups and evaluate it before using it with critical infrastructure.

- **Third-party licenses:** [THIRD-PARTY-LICENSES.md](THIRD-PARTY-LICENSES.md)
- **Website:** [dimadr.github.io/fernruf-site/](https://dimadr.github.io/fernruf-site/)
- **Maintainer:** [dimadr](https://github.com/dimadr)