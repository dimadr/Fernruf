use crate::host_setup::connection_failure;
use std::process::Output;

#[derive(serde::Serialize, Debug)]
pub struct HostError {
    state: &'static str,
    /// The cause in OpenSSH's own words, for the interface to name. `None` leaves it unsaid.
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<&'static str>,
    message: String,
}

impl From<String> for HostError {
    fn from(message: String) -> Self {
        Self {
            state: "unknown",
            reason: None,
            message,
        }
    }
}
impl From<&str> for HostError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

/// The state of a failed check and, when OpenSSH's words name it, why it failed.
fn classify(code: Option<i32>, stdout: &[u8], stderr: &str) -> (&'static str, Option<&'static str>) {
    // VERBOSE emits an authentication-success line before the remote channel opens.
    // A single client diagnostic is required for everything but host key refusals.
    let line = stderr.trim_end_matches(['\r', '\n']);
    if code != Some(255) || !stdout.is_empty() {
        return ("unknown", None);
    }
    // Printed by the client before any session exists, so no remote text can stand in for them.
    if line.contains(['\r', '\n']) {
        return match connection_failure(stderr) {
            Some("changed") => ("hostkey", Some("changed")),
            Some("hostkey") => ("hostkey", Some("hostkey")),
            _ => ("unknown", None),
        };
    }
    if line == "Host key verification failed." {
        return ("hostkey", Some("unverified"));
    }
    if let Some((peer, methods)) = line.split_once(": Permission denied (") {
        if peer
            .split_once('@')
            .is_some_and(|(u, h)| !u.is_empty() && !h.is_empty())
            && !peer.contains(char::is_whitespace)
            && methods
                .strip_suffix(").")
                .is_some_and(|m| m.split(',').any(|v| v == "publickey"))
        {
            return ("locked", None);
        }
    }
    if line.starts_with("ssh: Could not resolve hostname ") {
        return ("offline", Some("dns"));
    }
    if line.starts_with("ssh: connect to host ") && line.contains(" port ") {
        let reason = [
            (": Connection refused", "refused"),
            (": Connection timed out", "timeout"),
            (": Operation timed out", "timeout"),
            (": No route to host", "unreachable"),
            (": Network is unreachable", "unreachable"),
        ]
        .into_iter()
        .find(|(suffix, _)| line.ends_with(suffix))
        .map(|(_, reason)| reason);
        if let Some(reason) = reason {
            return ("offline", Some(reason));
        }
    }
    ("unknown", None)
}

pub fn check(output: &Output) -> Result<(), HostError> {
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let (state, reason) = classify(output.status.code(), &output.stdout, &stderr);
    Err(HostError {
        state,
        reason,
        message: stderr
            .lines()
            .last()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| output.status.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ambiguous_failures_stay_unknown() {
        let denial = "me@host: Permission denied (publickey).";
        assert_eq!(classify(Some(255), b"", denial), ("locked", None));
        assert_eq!(classify(Some(2), b"", denial), ("unknown", None));
        assert_eq!(classify(Some(255), b"__BEGIN__", denial), ("unknown", None));
        assert_eq!(
            classify(
                Some(255),
                b"",
                &format!("Authenticated to host using publickey.\n{denial}")
            ),
            ("unknown", None)
        );
        assert_eq!(
            classify(
                Some(255),
                b"",
                "ssh: connect to host a port 22: Connection refused"
            ),
            ("offline", Some("refused"))
        );
        // Output of the server is never read as a diagnosis of the connection.
        assert_eq!(
            classify(Some(255), b"", "upstream: Connection refused\nConnection closed"),
            ("unknown", None)
        );
    }

    // The words of OpenSSH 10.6 on macOS; Linux says "Connection timed out" and
    // "Network is unreachable", and both resolve nothing with "Name or service not known".
    #[test]
    fn a_failed_check_says_why_the_connection_was_not_made() {
        let why = |line: &str| classify(Some(255), b"", line).1;
        assert_eq!(why("ssh: connect to host db port 22: Operation timed out"), Some("timeout"));
        assert_eq!(why("ssh: connect to host db port 22: Connection timed out"), Some("timeout"));
        assert_eq!(why("ssh: connect to host db port 22: No route to host"), Some("unreachable"));
        assert_eq!(why("ssh: connect to host db port 22: Network is unreachable"), Some("unreachable"));
        assert_eq!(
            why("ssh: Could not resolve hostname db: nodename nor servname provided, or not known"),
            Some("dns")
        );
        assert_eq!(why("ssh: Could not resolve hostname db: Name or service not known"), Some("dns"));
        assert_eq!(why("ssh: connect to host db port 22: Operation timed out by remote"), None);
        // A host key that is not trusted is neither a server that is down nor an unknown state.
        let unknown = "No ED25519 host key is known for [db]:2299 and you have requested strict checking.\nHost key verification failed.";
        assert_eq!(classify(Some(255), b"", unknown), ("hostkey", Some("hostkey")));
        let changed = "@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\nOffending ED25519 key in /Users/a/.ssh/known_hosts:1\nHost key for [db]:2299 has changed and you have requested strict checking.\nHost key verification failed.";
        assert_eq!(classify(Some(255), b"", changed), ("hostkey", Some("changed")));
        assert_eq!(classify(Some(255), b"", "Host key verification failed."), ("hostkey", Some("unverified")));
        assert_eq!(classify(Some(255), b"", "kex_exchange_identification: read: Connection reset by peer"), ("unknown", None));
    }
}
