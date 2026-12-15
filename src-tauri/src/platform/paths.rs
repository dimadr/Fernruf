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
/// copy out of the account profile. The root is validated once, canonicalized
/// and stored; every consumer (including the WebView data directory) uses that
/// same checked path.
#[cfg(windows)]
static WEBVIEW_DIR: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

#[cfg(windows)]
fn validate_data_dir(dir: PathBuf) -> Result<PathBuf, String> {
    if !dir.is_absolute() {
        return Err(format!("{DATA_DIR_VAR} must be an absolute path"));
    }
    crate::platform::windows::file::create_private_dir(&dir)
        .map_err(|error| format!("{DATA_DIR_VAR}: {error}"))?;
    let canonical = dir
        .canonicalize()
        .map_err(|error| format!("{DATA_DIR_VAR}: {error}"))?;
    if !canonical.is_dir() {
        return Err(format!("{DATA_DIR_VAR}: не каталог"));
    }
    Ok(canonical)
}

pub fn data_dir(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    use tauri::Manager;
    #[cfg(windows)]
    {
        if let Some(dir) = std::env::var_os(DATA_DIR_VAR) {
            let dir = validate_data_dir(PathBuf::from(dir))?;
            let _ = WEBVIEW_DIR.set(Some(dir.join("webview")));
            return Ok(dir);
        }
        let dir = app
            .path()
            .app_data_dir()
            .map_err(|error| error.to_string())?;
        let _ = WEBVIEW_DIR.set(None);
        return Ok(dir);
    }
    #[cfg(not(windows))]
    {
        app.path()
            .app_data_dir()
            .map_err(|error| error.to_string())
    }
}

/// Windows: where the webview keeps its data in an isolated profile. It is
/// derived only from the root validated by [`data_dir`], never from another
/// environment read.
#[cfg(windows)]
pub fn webview_dir() -> Option<PathBuf> {
    WEBVIEW_DIR.get().cloned().flatten()
}

#[cfg(test)]
mod tests {
    #[test]
    fn home_dir_is_absolute() {
        let home = super::home_dir().unwrap();
        assert!(home.is_absolute(), "{}", home.display());
    }

    #[cfg(windows)]
    #[test]
    fn profile_root_must_be_an_absolute_directory() {
        assert!(super::validate_data_dir(std::path::PathBuf::from(r"relative\data")).is_err());
        let dir = std::env::temp_dir().join(format!(
            "fernruf-profile-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let validated = super::validate_data_dir(dir.clone()).unwrap();
        assert!(validated.is_absolute());
        assert!(validated.is_dir());
        let _ = std::fs::remove_dir_all(dir);
    }
}
