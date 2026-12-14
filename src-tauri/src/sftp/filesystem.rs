//! Local/remote directory abstraction.
//!
//! Remote operations always use `/` as the separator because they run on the
//! SFTP server. The local side is implemented per platform: [`unix`] keeps the
//! descriptor-relative `openat` model, [`windows`] pins directories with native
//! handles and rejects reparse points.

use super::Result;
use russh_sftp::{client::RawSftpSession, protocol::FileAttributes};
use serde::Serialize;
use std::sync::Arc;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(unix)]
pub use unix::Directory;
#[cfg(windows)]
pub use windows::Directory;

pub const DIR_LIMIT: usize = 4096;

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    Directory,
    Link,
    Other,
}

#[derive(Serialize)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    pub size: Option<u64>,
    pub mode: Option<u32>,
    pub(super) modified: Option<i64>,
}
impl Entry {
    fn new(name: String, size: Option<u64>, mode: Option<u32>, modified: Option<i64>) -> Self {
        let kind = match mode.unwrap_or(0) & 0o170000 {
            0o100000 => Kind::File,
            0o040000 => Kind::Directory,
            0o120000 => Kind::Link,
            _ => Kind::Other,
        };
        Self {
            name,
            kind,
            size,
            mode: mode.map(|m| m & 0o7777),
            modified,
        }
    }
    #[cfg(windows)]
    pub(super) fn named(
        name: String,
        kind: Kind,
        size: Option<u64>,
        modified: Option<i64>,
    ) -> Self {
        Self {
            name,
            kind,
            size,
            mode: None,
            modified,
        }
    }
    fn remote(name: String, attrs: FileAttributes) -> Self {
        Self::new(
            name,
            attrs.size,
            attrs.permissions,
            attrs.mtime.map(i64::from),
        )
    }
}

#[derive(Clone)]
pub struct Remote {
    pub checked_rename: bool,
    pub copy_data: bool,
    pub wire: Arc<RawSftpSession>,
}

pub(super) fn utf8_path(value: russh_sftp::protocol::SftpString) -> Result<String> {
    value
        .into_string()
        .map_err(|_| "Имя или путь SFTP не в UTF-8".into())
}
/// SFTP paths are always POSIX: they start with `/` even when the local side
/// runs on Windows. `std::path::Path::is_absolute` is not usable here because
/// Windows treats `/home` as a rooted-but-prefixless path.
fn absolute(path: &str) -> Result<()> {
    if path.len() > 16_384 || path.contains('\0') || !path.starts_with('/') {
        return Err("Некорректный абсолютный путь".into());
    }
    Ok(())
}
pub fn child_path(dir: &str, name: &str) -> String {
    format!("{}/{}", dir.trim_end_matches('/'), name)
}
