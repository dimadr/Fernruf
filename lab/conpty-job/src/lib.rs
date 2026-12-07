//! Fernruf Windows foundation PoC.
//!
//! The only purpose of this crate is to prove, on a real Windows 11 x64
//! machine, that a terminal session can be created with ConPTY and contained
//! by a Job Object from the first instruction of the child process.
//!
//! It is deliberately not part of the Fernruf Tauri crate yet.

pub mod cmdline;

#[cfg(windows)]
mod win;

#[cfg(windows)]
pub use win::{
    CloseReport, JobSnapshot, Session, SessionConfig, ShellCommand, SpawnStrategy, detect_shell,
    process_handle_count, system_directory,
};
