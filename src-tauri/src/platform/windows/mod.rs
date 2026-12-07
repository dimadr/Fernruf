//! Windows adapters.
//!
//! The first concrete implementations live in `lab/conpty-job` and are not
//! moved here until the PoC gate passes on a real Windows 11 x64 machine:
//!
//! - `PtySystem` / `PtySession`: ConPTY with synchronous pipes and bounded close.
//! - `ProcessTree` / `ManagedChild`: Job Object with `KILL_ON_JOB_CLOSE` and an
//!   explicit I/O completion port for accounting.
//!
//! `SecureFs`, `SecretStore`, `Biometric`, `SessionEvents`, `OpenSsh`,
//! `LocalFs` and `Paths` stay in their current modules until their Windows
//! requirements are tested. This file is a marker, not a second implementation.
