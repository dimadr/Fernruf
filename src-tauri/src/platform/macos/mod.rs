//! macOS adapters.
//!
//! The current implementation is the reference and is not moved by the Windows
//! branch. `terminal.rs` (via `portable-pty`), `process_group.rs` (process
//! groups), `applock.rs` (Keychain and LocalAuthentication), `local.rs` and the
//! Unix-gated feature modules keep their behaviour.
//!
//! This marker exists so that new platform-neutral code can name the boundary
//! without changing the macOS call sites.
