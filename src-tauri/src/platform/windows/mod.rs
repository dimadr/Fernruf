//! Windows adapters.
//!
//! - [`conpty`]: ConPTY backend with a managed Job Object, synchronous pipe
//!   workers and bounded close. The primitives were proven in
//!   `lab/conpty-job` on Windows 11 x64.
//! - [`file`]: `SecureFs` with a private DACL, reparse/hard-link rejection and
//!   atomic replacement.
//!
//! `SecretStore`, `Biometric`, `SessionEvents`, `OpenSsh`, `LocalFs` and
//! `Paths` stay in their current modules until their Windows requirements are
//! tested.

pub mod agent;
pub mod askpass;
pub mod conpty;
pub mod credentials;
pub mod file;
pub mod instance;
pub mod session;

/// A GUI process owns no console. Without `CREATE_NO_WINDOW`, every synchronous
/// helper that does not inherit one allocates a fresh console and flashes a
/// window in front of the app. Async helpers get the same flag in
/// `ssh_runner::spawn_piped`; synchronous ones call this.
pub(crate) fn no_window(command: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x0800_0000);
}
