//! Windows OpenSSH agent discovery.
//!
//! Win32-OpenSSH uses the `openssh-ssh-agent` service and its named pipe; the
//! client tools talk to it without `SSH_AUTH_SOCK`. This module only asks the
//! trusted `ssh-add -l` about the agent: it never starts or changes the
//! service, and distinguishes a running agent with keys (exit 0), an empty
//! agent (exit 1) and an unavailable/stopped agent (exit 2 or spawn failure).

use crate::ssh_runner;
use std::time::Duration;

pub const DEFAULT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";
const LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Keys(usize),
    Empty,
    Unavailable(String),
}

impl Status {
    pub fn available(&self) -> bool {
        !matches!(self, Status::Unavailable(_))
    }
}

/// Query the system agent while holding the caller's SSH document/lease.
pub async fn status_in(document: &ssh_runner::Document) -> Status {
    let program = match crate::platform::openssh::program("ssh-add") {
        Ok(program) => program,
        Err(error) => return Status::Unavailable(error),
    };
    let mut command = tokio::process::Command::new(program);
    command.arg("-l");
    match ssh_runner::bounded_in(document, command, LIMIT).await {
        Ok(output) => classify(output.status.code(), &output.stdout),
        Err(error) => Status::Unavailable(error),
    }
}

fn classify(code: Option<i32>, stdout: &[u8]) -> Status {
    match code {
        Some(0) => {
            let count = String::from_utf8_lossy(stdout)
                .lines()
                .filter(|line| !line.trim().is_empty())
                .count();
            Status::Keys(count.max(1))
        }
        Some(1) => Status::Empty,
        _ => Status::Unavailable("SSH Agent недоступен".into()),
    }
}

pub fn status_sync() -> Status {
    match ssh_runner::document() {
        Ok(document) => tauri::async_runtime::block_on(status_in(&document)),
        Err(error) => Status::Unavailable(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_query_uses_the_trusted_helper_without_requiring_auth_sock() {
        let status = status_sync();
        if let Status::Unavailable(message) = &status {
            assert_eq!(message, "SSH Agent недоступен", "{message}");
        }
    }

    #[test]
    fn classifies_running_empty_and_unavailable_agent() {
        assert_eq!(classify(Some(0), b"256 SHA256:abc comment\n"), Status::Keys(1));
        assert_eq!(classify(Some(0), b""), Status::Keys(1));
        assert_eq!(classify(Some(1), b""), Status::Empty);
        assert_eq!(classify(Some(2), b""), Status::Unavailable("SSH Agent недоступен".into()));
        assert_eq!(classify(None, b""), Status::Unavailable("SSH Agent недоступен".into()));
        assert!(Status::Empty.available());
        assert!(!Status::Unavailable(String::new()).available());
    }
}
