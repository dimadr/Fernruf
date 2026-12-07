//! Windows-only implementation of the Fernruf terminal containment PoC.

pub(crate) use crate::cmdline;

mod handles;
mod io;
mod job;
mod session;

pub use job::JobSnapshot;
pub use session::{CloseReport, Session, SessionConfig, ShellCommand, SpawnStrategy};

use std::ffi::OsString;
use std::fmt;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessHandleCount};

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
    pub(crate) fn windows(context: &'static str, source: windows::core::Error) -> Self {
        Self::Windows { context, source }
    }

    pub(crate) fn io(context: &'static str, source: std::io::Error) -> Self {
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

/// Returns the handle count of the current process, used by the leak test.
pub fn process_handle_count() -> Result<u32> {
    let mut count = 0u32;
    unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) }
        .map_err(|e| Error::windows("GetProcessHandleCount", e))?;
    Ok(count)
}

/// Resolves the system directory through `GetSystemDirectoryW`, not through an
/// inherited environment variable.
pub fn system_directory() -> Result<PathBuf> {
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

/// Shell order from the architecture: PowerShell 7, Windows PowerShell 5.1,
/// then `cmd.exe`. No profile is forced; PowerShell only gets `-NoLogo`.
pub fn detect_shell() -> Result<ShellCommand> {
    let system = system_directory()?;

    if let Some(program_files) = std::env::var_os("ProgramFiles") {
        let pwsh = PathBuf::from(program_files)
            .join("PowerShell")
            .join("7")
            .join("pwsh.exe");
        if pwsh.is_file() {
            return Ok(ShellCommand {
                application: pwsh,
                arguments: vec!["-NoLogo".to_string()],
            });
        }
    }

    let powershell = system
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    if powershell.is_file() {
        return Ok(ShellCommand {
            application: powershell,
            arguments: vec!["-NoLogo".to_string()],
        });
    }

    let cmd = system.join("cmd.exe");
    if cmd.is_file() {
        return Ok(ShellCommand {
            application: cmd,
            arguments: Vec::new(),
        });
    }

    Err(Error::Message(format!(
        "no supported shell found under {}",
        system.display()
    )))
}
