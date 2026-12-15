//! Windows OpenSSH agent discovery.
//!
//! Pin one validated local pipe for both trusted ssh-add calls. The default
//! needs no inherited SSH_AUTH_SOCK. Probe only, never change the service.

use crate::ssh_runner;
use std::{ffi::OsStr, time::Duration};
use tokio::process::Command;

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

/// Capture once for discovery and addition. Never let a helper inherit a
/// different endpoint, including when a host explicitly selects the default.
pub(crate) struct AgentPipe(String);

impl AgentPipe {
    pub(crate) fn resolve(identity: Option<&str>) -> Result<Self, String> {
        Self::select(identity, std::env::var_os("SSH_AUTH_SOCK").as_deref())
    }

    fn select(identity: Option<&str>, inherited: Option<&OsStr>) -> Result<Self, String> {
        let invalid =
            "Для этого хоста настроен другой SSH Agent. Разблокируйте ключ в его интерфейсе.";
        let value = match identity {
            Some("SSH_AUTH_SOCK" | "$SSH_AUTH_SOCK") => inherited
                .and_then(OsStr::to_str)
                .ok_or("SSH Agent недоступен")?,
            Some(explicit) => explicit,
            None => match inherited {
                Some(raw) => raw.to_str().ok_or(invalid)?,
                None => DEFAULT_PIPE,
            },
        };
        // One local pipe name only. No UNC host, device alias, nested path,
        // stream suffix, dot segments, NUL or lossy Unicode conversion.
        const PREFIX: &str = r"\\.\pipe\";
        let valid_prefix = value
            .get(..PREFIX.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(PREFIX) || p.eq_ignore_ascii_case("//./pipe/"));
        if !valid_prefix || value.encode_utf16().count() > 256 {
            return Err(invalid.into());
        }
        let name = &value[PREFIX.len()..];
        if name.is_empty()
            || name.ends_with('.')
            || !name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(invalid.into());
        }
        Ok(Self(format!("{PREFIX}{name}")))
    }

    pub(crate) fn environment(&self) -> (String, String) {
        ("SSH_AUTH_SOCK".into(), self.0.clone())
    }

    pub(crate) fn command(&self) -> Result<Command, String> {
        let mut command = Command::new(crate::platform::openssh::program("ssh-add")?);
        command.env("SSH_AUTH_SOCK", &self.0);
        Ok(command)
    }

    pub(crate) async fn status_in(&self, document: &ssh_runner::Document) -> Status {
        let mut command = match self.command() {
            Ok(command) => command,
            Err(error) => return Status::Unavailable(error),
        };
        command.arg("-l");
        match ssh_runner::bounded_in(document, command, LIMIT).await {
            Ok(output) => classify(output.status.code(), &output.stdout),
            Err(error) => Status::Unavailable(error),
        }
    }

    pub(crate) fn status_sync(&self) -> Status {
        match ssh_runner::document() {
            Ok(document) => tauri::async_runtime::block_on(self.status_in(&document)),
            Err(error) => Status::Unavailable(error),
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_query_uses_the_trusted_helper_without_requiring_auth_sock() {
        let status = AgentPipe::select(None, None).unwrap().status_sync();
        if let Status::Unavailable(message) = &status {
            assert_eq!(message, "SSH Agent недоступен", "{message}");
        }
    }

    #[test]
    fn channel_is_pinned_for_probe_add_and_conpty() {
        let other = OsStr::new(r"\\.\pipe\my.agent-2");
        for (setting, env, expected) in [
            (None, None, DEFAULT_PIPE),
            (Some(DEFAULT_PIPE), Some(other), DEFAULT_PIPE),
            (None, Some(other), r"\\.\pipe\my.agent-2"),
            (Some("$SSH_AUTH_SOCK"), Some(other), r"\\.\pipe\my.agent-2"),
            (Some("//./PIPE/work_1"), Some(other), r"\\.\pipe\work_1"),
        ] {
            let channel = AgentPipe::select(setting, env).unwrap();
            for action in ["-l", "-c"] {
                let mut cmd = channel.command().unwrap();
                cmd.arg(action);
                assert!(cmd.as_std().get_envs().any(|(key, value)| {
                    key == "SSH_AUTH_SOCK" && value == Some(OsStr::new(expected))
                }));
            }
            assert_eq!(
                channel.environment(),
                ("SSH_AUTH_SOCK".into(), expected.into())
            );
        }
    }

    #[test]
    fn malformed_or_remote_pipe_never_falls_back() {
        for name in [
            "",
            "none",
            "/tmp/socket",
            r"D:\file",
            r"\\server\pipe\a",
            r"\\?\pipe\a",
            r"\\.\pipe\",
            r"\\.\pipe\..",
            r"\\.\pipe\x\y",
            r"\\.\pipe\agent:stream",
            "//./pipe/a/b",
            "//./pipe/a\0z",
            "//./pipe/name.",
        ] {
            assert!(AgentPipe::select(Some(name), None).is_err());
            assert!(AgentPipe::select(None, Some(OsStr::new(name))).is_err());
        }
        assert!(AgentPipe::select(Some("SSH_AUTH_SOCK"), None).is_err());
        assert!(AgentPipe::select(Some(&format!("//./pipe/{}", "a".repeat(248))), None).is_err());
    }

    #[test]
    fn classifies_running_empty_and_unavailable_agent() {
        assert_eq!(
            classify(Some(0), b"256 SHA256:abc comment\n"),
            Status::Keys(1)
        );
        assert_eq!(classify(Some(0), b""), Status::Keys(1));
        assert_eq!(classify(Some(1), b""), Status::Empty);
        assert_eq!(
            classify(Some(2), b""),
            Status::Unavailable("SSH Agent недоступен".into())
        );
        assert_eq!(
            classify(None, b""),
            Status::Unavailable("SSH Agent недоступен".into())
        );
        assert!(Status::Empty.available());
        assert!(!Status::Unavailable(String::new()).available());
    }
}
