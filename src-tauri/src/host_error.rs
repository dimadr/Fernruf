use std::process::Output;

#[derive(serde::Serialize, Debug)]
pub struct HostError {
    state: &'static str,
    message: String,
}

impl From<String> for HostError {
    fn from(message: String) -> Self {
        Self {
            state: "unknown",
            message,
        }
    }
}
impl From<&str> for HostError {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

fn classify(code: Option<i32>, stdout: &[u8], stderr: &str) -> &'static str {
    // VERBOSE emits an authentication-success line before the remote channel opens.
    // Require a single client diagnostic; banners, proxy diagnostics and remote errors are ambiguous.
    let line = stderr.trim_end_matches(['\r', '\n']);
    if code != Some(255) || !stdout.is_empty() || line.contains(['\r', '\n']) {
        return "unknown";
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
            return "locked";
        }
    }
    if line.starts_with("ssh: Could not resolve hostname ")
        || (line.starts_with("ssh: connect to host ")
            && line.contains(" port ")
            && [
                ": Connection refused",
                ": Connection timed out",
                ": Operation timed out",
                ": No route to host",
                ": Network is unreachable",
            ]
            .iter()
            .any(|s| line.ends_with(s)))
    {
        return "offline";
    }
    "unknown"
}

pub fn check(output: &Output) -> Result<(), HostError> {
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    Err(HostError {
        state: classify(output.status.code(), &output.stdout, &stderr),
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
        assert_eq!(classify(Some(255), b"", denial), "locked");
        assert_eq!(classify(Some(2), b"", denial), "unknown");
        assert_eq!(classify(Some(255), b"__BEGIN__", denial), "unknown");
        assert_eq!(
            classify(
                Some(255),
                b"",
                &format!("Authenticated to host using publickey.\n{denial}")
            ),
            "unknown"
        );
        assert_eq!(
            classify(
                Some(255),
                b"",
                "ssh: connect to host a port 22: Connection refused"
            ),
            "offline"
        );
        assert_eq!(
            classify(Some(255), b"", "Host key verification failed."),
            "unknown"
        );
    }
}
