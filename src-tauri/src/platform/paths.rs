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

/// Name of the variable that selects an isolated profile on Windows.
pub const DATA_DIR_VAR: &str = "FERNRUF_DATA_DIR";

/// The application's data directory: settings, history and window state.
///
/// Windows reads `FERNRUF_DATA_DIR` first. An absolute path there is the data
/// root of an isolated profile, which keeps a verification run or a portable
/// copy out of the account profile. The directory must hold the private DACL of
/// every Fernruf file; one that cannot be made private is refused.
pub fn data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    use tauri::Manager;
    #[cfg(windows)]
    if let Some(dir) = std::env::var_os(DATA_DIR_VAR) {
        let dir = PathBuf::from(dir);
        if !dir.is_absolute() {
            return Err(format!("{DATA_DIR_VAR} must be an absolute path"));
        }
        crate::platform::windows::file::create_private_dir(&dir)
            .map_err(|error| error.to_string())?;
        return Ok(dir);
    }
    app.path()
        .app_data_dir()
        .map_err(|error| error.to_string())
}

/// Windows: where the webview keeps its data in an isolated profile. Without
/// the variable the webview uses the account profile, as before.
#[cfg(windows)]
pub fn webview_dir() -> Option<PathBuf> {
    std::env::var_os(DATA_DIR_VAR).map(|dir| PathBuf::from(dir).join("webview"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn home_dir_is_absolute() {
        let home = super::home_dir().unwrap();
        assert!(home.is_absolute(), "{}", home.display());
    }
}
