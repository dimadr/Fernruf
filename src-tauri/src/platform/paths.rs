//! Platform-specific user paths.
//!
//! OpenSSH on Windows reads `%USERPROFILE%\.ssh`; on macOS it reads
//! `$HOME/.ssh`. Resolving the wrong variable would silently show an empty
//! host list or read a config from a different account, so every feature uses
//! this helper instead of assuming `HOME`.

use std::path::PathBuf;

/// The current user's home directory as OpenSSH sees it.
pub fn home_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    let name = "USERPROFILE";
    #[cfg(not(windows))]
    let name = "HOME";

    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| format!("{name} not set"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn home_dir_is_absolute() {
        let home = super::home_dir().unwrap();
        assert!(home.is_absolute(), "{}", home.display());
    }
}
