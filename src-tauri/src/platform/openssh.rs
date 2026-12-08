//! Resolves the system OpenSSH tools.
//!
//! Fernruf must never execute an `ssh` found through a user-writable `PATH`
//! entry. On macOS the system tools live in `/usr/bin`; on Windows the OS
//! ships them in `%SystemRoot%\System32\OpenSSH`. Only those absolute paths
//! are returned, so a malicious executable earlier on `PATH` cannot
//! impersonate `ssh`, `ssh-add` or `ssh-keygen`.

use std::path::PathBuf;

/// Absolute path of an OpenSSH tool (`ssh`, `ssh-add`, `ssh-keygen`).
pub fn program(name: &str) -> PathBuf {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot")
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| "C:\\Windows".into());
        PathBuf::from(root)
            .join("System32")
            .join("OpenSSH")
            .join(format!("{name}.exe"))
    }
    #[cfg(not(windows))]
    {
        PathBuf::from(format!("/usr/bin/{name}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn always_resolves_an_absolute_program() {
        for name in ["ssh", "ssh-add", "ssh-keygen"] {
            let path = program(name);
            assert!(path.is_absolute(), "{}", path.display());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_uses_the_os_shipped_openssh_directory() {
        let path = program("ssh");
        assert!(path.ends_with("OpenSSH\\ssh.exe"), "{}", path.display());
    }

    #[cfg(windows)]
    #[test]
    fn windows_ssh_binary_reports_a_version() {
        let output = std::process::Command::new(program("ssh"))
            .arg("-V")
            .output()
            .unwrap();
        assert!(output.status.success());
        let version = String::from_utf8_lossy(&output.stderr);
        assert!(version.contains("OpenSSH"), "{version}");
    }
}
