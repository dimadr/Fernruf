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

pub mod conpty;
pub mod file;
