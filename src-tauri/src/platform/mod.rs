//! Platform adapter boundary.
//!
//! This module is the agreed landing zone for the Windows port. The concrete
//! Windows adapters live in [`windows`]; the macOS implementation stays in the
//! existing modules and is not moved before the port needs it.
//!
//! Only the two contracts that the Stage 0 PoC actually exercises are written
//! as traits below. The remaining subsystems are listed in the table so that
//! new Windows code has an owner and does not grow in feature modules.
//!
//! | Subsystem | Boundary | Current macOS owner | Windows plan |
//! | --- | --- | --- | --- |
//! | `PtySystem` | [`PtySystem`], [`PtySession`] | `terminal.rs` via `portable-pty` | `platform/windows/conpty`: ConPTY with a managed Job |
//! | `ProcessTree` | [`ProcessTree`], [`ManagedChild`] | `terminal.rs`, `process_group.rs` | `platform/windows/conpty`: Job Object, `KILL_ON_JOB_CLOSE` backstop, explicit tree termination |
//! | `SecureFs` | not extracted | `local.rs`, feature modules | `platform/windows/file.rs`: ACLs, reparse checks, atomic replace |
//! | `SecretStore` | not extracted | `applock.rs` (`PlatformStore`) | `platform/windows/credentials.rs`: Credential Manager or DPAPI |
//! | `Biometric` | not extracted | `applock.rs` (LocalAuthentication) | `platform/windows/hello.rs`: Windows Hello |
//! | `SessionEvents` | not extracted | `lifecycle.rs` | `platform/windows/session.rs`: session change and power notifications |
//! | `OpenSsh` | not extracted | `ssh_config.rs`, `ssh_runner.rs`, `host_setup.rs` | `platform/windows/openssh.rs`: resolver, trust, agent, capabilities |
//! | `LocalFs` | not extracted | `local.rs`, local SFTP paths | `platform/windows/localfs.rs`: native paths and file identity |
//! | `Paths` | not extracted | Tauri app-data plus `$HOME` assumptions | `platform/windows/paths.rs`: Known Folders, profile, app data |
//!
//! The traits are object safe and use only `std` types, so both platform
//! modules can compile before any Win32 dependency is added to the product.

#![allow(dead_code)]

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

pub type Result<T> = std::result::Result<T, PlatformError>;

#[derive(Debug)]
pub enum PlatformError {
    /// The operation is not implemented by this platform adapter.
    Unsupported(&'static str),
    /// The platform call failed. The message must not contain secrets.
    Failed(String),
    /// A bounded operation exceeded its deadline.
    Timeout(String),
}

impl fmt::Display for PlatformError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(what) => write!(f, "unsupported on this platform: {what}"),
            Self::Failed(message) => f.write_str(message),
            Self::Timeout(message) => write!(f, "timeout: {message}"),
        }
    }
}

impl std::error::Error for PlatformError {}

/// A terminal to start. `program` is always an absolute path; the adapter must
/// pass it as an explicit executable, not as a command line to search.
pub struct PtyRequest {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub cols: u16,
    pub rows: u16,
}

/// The result of closing a terminal session. Cleanup is bounded, so a report
/// can be degraded instead of blocking the caller forever.
#[derive(Clone, Debug, Default)]
pub struct CloseReport {
    pub tree_empty: bool,
    pub pseudo_console_closed: bool,
    pub reader_joined: bool,
    pub writer_joined: bool,
    pub drained_bytes: usize,
    pub degraded: bool,
    pub errors: Vec<String>,
}

/// Terminal backend. On Windows this is ConPTY; on macOS the existing
/// `portable-pty` implementation remains the reference.
pub trait PtySystem: Send + Sync {
    fn spawn(&self, request: &PtyRequest) -> Result<Box<dyn PtySession>>;
}

pub trait PtySession: Send {
    fn write(&self, data: &[u8]) -> Result<()>;
    fn resize(&self, cols: u16, rows: u16) -> Result<()>;
    /// Closes the session and reports what could be cleaned up within the
    /// deadline. Implementations must not wait forever on a pipe or a child.
    fn close(self: Box<Self>, drain: Duration) -> CloseReport;
}

/// How a child is attached to its process tree.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TreeAttach {
    /// Attach while creating the process, before any user code runs.
    AtCreation,
    /// Create suspended, attach, verify, then resume. Only allowed when the
    /// at-creation path is unavailable.
    Suspended,
}

pub struct ProcessRequest {
    pub program: PathBuf,
    pub arguments: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub attach: TreeAttach,
}

#[derive(Clone, Copy, Debug)]
pub struct ExitStatus {
    pub code: Option<u32>,
}

/// Process containment. On Windows this is a Job Object; termination must cover
/// descendants, not only the direct child.
pub trait ProcessTree: Send + Sync {
    fn spawn(&self, request: &ProcessRequest) -> Result<Box<dyn ManagedChild>>;
}

pub trait ManagedChild: Send {
    fn pid(&self) -> u32;
    fn wait(&self, timeout: Duration) -> Result<ExitStatus>;
    fn terminate_tree(&self) -> Result<()>;
}

pub mod openssh;
pub mod paths;

#[cfg(windows)]
pub mod windows;

#[cfg(target_os = "macos")]
pub mod macos;
