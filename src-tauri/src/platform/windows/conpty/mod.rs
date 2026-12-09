//! ConPTY terminal backend with Job Object containment.
//!
//! The primitives were proven in `lab/conpty-job` on Windows 11 x64 and are
//! moved here unchanged where possible:
//!
//! - the child is attached to a managed Job before its first instruction
//!   (`PROC_THREAD_ATTRIBUTE_JOB_LIST`, or the suspended fallback);
//! - `KILL_ON_JOB_CLOSE` stays a backstop, while `TerminateJobObject` is the
//!   primary tree-termination path;
//! - ConPTY pipes are synchronous and served by dedicated reader/writer
//!   threads, so close never waits forever on a blocked pipe;
//! - `ClosePseudoConsole` runs with a deadline and reports `degraded` instead
//!   of blocking the caller.

pub(crate) mod cmdline;
mod handles;
mod io;
mod job;
mod session;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use session::SpawnStrategy;
pub use session::{ConPty, ReadOutcome, SpawnRequest};

use std::ffi::OsString;
use std::fmt;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Windows {
        context: &'static str,
        source: windows::core::Error,
    },
    Io {
        context: &'static str,
        source: std::io::Error,
    },
    Message(String),
    Timeout(String),
    /// The preferred Job-at-creation attribute is not supported by this
    /// Windows build. Only this error permits the suspended fallback.
    UnsupportedAttribute(String),
}

impl Error {
    fn windows(context: &'static str, source: windows::core::Error) -> Self {
        Self::Windows { context, source }
    }

    fn io(context: &'static str, source: std::io::Error) -> Self {
        Self::Io { context, source }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Windows { context, source } => write!(f, "{context}: {source}"),
            Self::Io { context, source } => write!(f, "{context}: {source}"),
            Self::Message(message) => f.write_str(message),
            Self::Timeout(message) => write!(f, "timeout: {message}"),
            Self::UnsupportedAttribute(message) => {
                write!(f, "unsupported process attribute: {message}")
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Windows { source, .. } => Some(source),
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Resolves the system directory through `GetSystemDirectoryW`, not through an
/// inherited environment variable.
fn system_directory() -> Result<PathBuf> {
    let mut buffer = vec![0u16; 260];
    loop {
        let length = unsafe { GetSystemDirectoryW(Some(&mut buffer)) } as usize;
        if length == 0 {
            return Err(Error::windows(
                "GetSystemDirectoryW",
                windows::core::Error::from_thread(),
            ));
        }
        if length < buffer.len() {
            buffer.truncate(length);
            return Ok(PathBuf::from(OsString::from_wide(&buffer)));
        }
        buffer.resize(length, 0);
    }
}

/// Local shell order: PowerShell 7, Windows PowerShell 5.1, then `cmd.exe`.
/// `pwsh` is only accepted from `ProgramFiles`, never from `PATH`.
pub fn default_shell() -> Result<(PathBuf, Vec<String>)> {
    let system = system_directory()?;

    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        let pwsh = PathBuf::from(program_files)
            .join("PowerShell")
            .join("7")
            .join("pwsh.exe");
        if pwsh.is_file() {
            return Ok((pwsh, vec!["-NoLogo".to_string()]));
        }
    }

    let powershell = system
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if powershell.is_file() {
        return Ok((powershell, vec!["-NoLogo".to_string()]));
    }

    let cmd = system.join("cmd.exe");
    if cmd.is_file() {
        return Ok((cmd, Vec::new()));
    }

    Err(Error::Message(format!(
        "no supported shell found under {}",
        system.display()
    )))
}

/// Local shell name shown on a tab without starting the shell.
pub fn default_shell_name() -> String {
    default_shell()
        .ok()
        .and_then(|(path, _)| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "shell".to_string())
}

/// Handle count of the current process, used by the leak test.
#[cfg(test)]
fn process_handle_count() -> Result<u32> {
    let mut count = 0u32;
    unsafe {
        windows::Win32::System::Threading::GetProcessHandleCount(
            windows::Win32::System::Threading::GetCurrentProcess(),
            &mut count,
        )
    }
    .map_err(|e| Error::windows("GetProcessHandleCount", e))?;
    Ok(count)
}
