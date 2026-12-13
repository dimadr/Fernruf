//! Windows local directory backend.
//!
//! Win32 has no `openat` family, so the local side is built from two native
//! guarantees:
//!
//! - a directory handle is opened without `FILE_SHARE_DELETE` and kept for the
//!   lifetime of [`Directory`], pinning every ancestor name. Child paths are
//!   built from that pinned name, so a junction or directory rename cannot
//!   redirect the operation;
//! - every child is opened with `FILE_FLAG_OPEN_REPARSE_POINT` and rejected
//!   when it is a reparse point, so a file symlink, directory symlink or
//!   junction is never followed.
//!
//! Overwriting a local file uses a private staging directory: the confirmed
//! destination is moved there whole, its identity is compared with the preview,
//! and only then is the temporary file published with a no-replace move. The
//! no-replace move is one kernel operation, so a racing creator can never be
//! silently overwritten. If the confirmed file changed, it is put back and the
//! copy aborts — the Windows counterpart of the macOS exchange path.

use super::{absolute, child_path, utf8_path, DIR_LIMIT, Entry, Kind, Remote};
use crate::platform::windows::file;
use crate::sftp::{Result, Side, check_name};
use russh_sftp::{
    client::error::Error,
    protocol::{FileAttributes, Packet, StatusCode},
};
use std::{
    fs::{self, File},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct LocalStamp {
    device: u64,
    index: u64,
    size: u64,
    modified: (i64, i64),
}

impl LocalStamp {
    fn from_file(file: &File) -> Result<Self> {
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err("Ожидался обычный файл".into());
        }
        let (device, index) = file::file_identity(file)?;
        let d = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|d| (d.as_secs() as i64, d.subsec_nanos() as i64))
            .unwrap_or_default();
        Ok(Self {
            device,
            index,
            size: metadata.len(),
            modified: d,
        })
    }
}

#[derive(Clone)]
pub enum Directory {
    Local {
        path: String,
        native: PathBuf,
        _handle: Arc<File>,
    },
    Remote {
        path: String,
        server: Remote,
    },
}

fn display_path(path: &Path) -> Result<String> {
    let text = path
        .to_str()
        .ok_or("Путь не в UTF-8")?;
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return Ok(format!(r"\\{rest}"));
    }
    Ok(text.strip_prefix(r"\\?\").unwrap_or(text).to_string())
}

/// Validates a single remote-provided name for use as a local Win32 path
/// component. `check_name` only knows the protocol rules (no `/`); Win32 adds
/// alternate data streams (`:`), wildcards, backslash subpaths, device names
/// and trailing dots/spaces. Without this check a server-supplied name could
/// address a different object than the file being copied.
fn local_name(name: &str) -> Result<&str> {
    check_name(name)?;
    if name
        .chars()
        .any(|c| c < ' ' || matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*'))
        || name.ends_with(['.', ' '])
        || name.encode_utf16().count() > 255
    {
        return Err(format!("Имя недопустимо для Windows: {name:?}").into());
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    ) {
        return Err(format!("Зарезервированное имя Windows: {name:?}").into());
    }
    Ok(name)
}

fn modified(metadata: &fs::Metadata) -> Option<i64> {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
}

fn reparse(metadata: &fs::Metadata) -> bool {
    metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

fn entry(name: &str, metadata: &fs::Metadata) -> Entry {
    let kind = if reparse(metadata) {
        Kind::Link
    } else if metadata.is_dir() {
        Kind::Directory
    } else if metadata.is_file() {
        Kind::File
    } else {
        Kind::Other
    };
    Entry::named(
        name.into(),
        kind,
        matches!(kind, Kind::File).then(|| metadata.len()),
        modified(metadata),
    )
}

impl Directory {
    pub async fn root(side: Side, path: Option<&str>, remote: Option<&Remote>) -> Result<Self> {
        match side {
            Side::Local => {
                let p = match path {
                    Some(p) if Path::new(p).is_absolute() => PathBuf::from(p),
                    Some(_) => return Err("Некорректный абсолютный путь".into()),
                    None => std::env::home_dir().ok_or("Домашний каталог недоступен")?,
                };
                // `canonicalize` returns an extended-length path and resolves
                // every reparse point in the user-supplied prefix.
                let canonical = fs::canonicalize(p)?;
                let handle = file::open_directory(&canonical)?;
                Ok(Self::Local {
                    path: display_path(&canonical)?,
                    native: canonical,
                    _handle: Arc::new(handle),
                })
            }
            Side::Remote => {
                let server = remote.ok_or("Нет SFTP-соединения")?.clone();
                let mut names = server.wire.realpath(path.unwrap_or(".")).await?.files;
                if names.len() != 1 {
                    return Err("Некорректный ответ REALPATH".into());
                }
                let path = utf8_path(names.pop().unwrap().filename)?;
                absolute(&path)?;
                Ok(Self::Remote { path, server })
            }
        }
    }
    pub fn path(&self) -> &str {
        match self {
            Self::Local { path, .. } | Self::Remote { path, .. } => path,
        }
    }
    pub fn child(&self, name: &str) -> String {
        match self {
            Self::Local { path, .. } => {
                format!("{}\\{}", path.trim_end_matches(['\\', '/']), name)
            }
            Self::Remote { path, .. } => child_path(path, name),
        }
    }
    fn native(&self, name: &str) -> Result<PathBuf> {
        local_name(name)?;
        match self {
            Self::Local { native, .. } => Ok(native.join(name)),
            Self::Remote { .. } => Err("Ожидался локальный каталог".into()),
        }
    }
    pub fn local_file(&self, name: &str, create: bool) -> Result<File> {
        let path = self.native(name)?;
        if create {
            // A protected DACL for the current user matches the macOS 0600
            // temporary file and rejects reparse points and hard links.
            Ok(file::private_file_new(&path)?)
        } else {
            Ok(file::open_readonly_nofollow(&path)?)
        }
    }
    pub(crate) fn local_stamp(&self, name: &str) -> Result<Option<LocalStamp>> {
        let path = self.native(name)?;
        match file::open_readonly_nofollow(&path) {
            Ok(file) => Ok(Some(LocalStamp::from_file(&file)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
    pub(crate) fn file_stamp(file: &File) -> Result<LocalStamp> {
        LocalStamp::from_file(file)
    }
    pub async fn descend(&self, name: &str) -> Result<Self> {
        check_name(name)?;
        let path = self.child(name);
        match self {
            Self::Local { native, .. } => {
                local_name(name)?;
                let native = native.join(name);
                let handle = file::open_directory(&native)?;
                Ok(Self::Local {
                    path,
                    native,
                    _handle: Arc::new(handle),
                })
            }
            Self::Remote { server, .. } => {
                if self
                    .stat(name)
                    .await?
                    .is_none_or(|e| e.kind != Kind::Directory)
                {
                    return Err("Ожидался каталог".into());
                }
                Ok(Self::Remote {
                    server: server.clone(),
                    path,
                })
            }
        }
    }
    pub async fn stat(&self, name: &str) -> Result<Option<Entry>> {
        check_name(name)?;
        match self {
            Self::Local { native, .. } => {
                local_name(name)?;
                let path = native.join(name);
                match fs::symlink_metadata(&path) {
                    Ok(metadata) => Ok(Some(entry(name, &metadata))),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(error) => Err(error.into()),
                }
            }
            Self::Remote { path, server } => {
                match server.wire.lstat(child_path(path, name)).await {
                    Ok(a) => Ok(Some(Entry::remote(name.into(), a.attrs))),
                    Err(Error::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(None),
                    Err(e) => Err(e.into()),
                }
            }
        }
    }
    pub async fn entries(&self) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        match self {
            Self::Local { native, .. } => {
                let mut names = Vec::new();
                for item in fs::read_dir(native)? {
                    let item = item?;
                    let name = item
                        .file_name()
                        .into_string()
                        .map_err(|_| "Имя не в UTF-8")?;
                    if name == "." || name == ".." {
                        continue;
                    }
                    if local_name(&name).is_err() {
                        // Names that Win32 cannot address (for example a name
                        // created through `\\?\`) cannot be opened safely;
                        // listing the rest of the directory is more useful.
                        continue;
                    }
                    if names.len() == DIR_LIMIT {
                        return Err("Слишком много объектов в каталоге".into());
                    }
                    names.push(name);
                }
                for name in names {
                    if let Some(entry) = self.stat(&name).await? {
                        out.push(entry)
                    }
                }
            }
            Self::Remote { path, server } => {
                let handle = server.wire.opendir(path.as_str()).await?.handle;
                let mut received = 0;
                let mut seen = std::collections::HashSet::new();
                loop {
                    let page = match server.wire.readdir(&handle).await {
                        Err(Error::Status(s)) if s.status_code == StatusCode::Eof => break,
                        other => other?,
                    };
                    if page.files.is_empty() {
                        return Err("Пустой ответ READDIR".into());
                    }
                    received += page.files.len();
                    if received > DIR_LIMIT + 2 {
                        return Err("Слишком много объектов в каталоге".into());
                    }
                    for entry in page.files {
                        let name = utf8_path(entry.filename)?;
                        if name == "." || name == ".." {
                            continue;
                        }
                        check_name(&name)?;
                        if !seen.insert(name.clone()) {
                            return Err("Повторяющееся имя в ответе SFTP".into());
                        }
                        if out.len() == DIR_LIMIT {
                            return Err("Слишком много объектов в каталоге".into());
                        }
                        out.push(Entry::remote(name, entry.attrs));
                    }
                }
                server.wire.close(handle).await?;
            }
        }
        Ok(out)
    }
    pub async fn mkdir(&self, name: &str) -> Result<()> {
        check_name(name)?;
        match self {
            Self::Local { native, .. } => {
                local_name(name)?;
                fs::create_dir(native.join(name))?;
            }
            Self::Remote { path, server } => {
                server
                    .wire
                    .mkdir(
                        child_path(path, name),
                        FileAttributes {
                            permissions: Some(0o700),
                            ..Default::default()
                        },
                    )
                    .await?;
            }
        }
        Ok(())
    }
    pub async fn remove(&self, name: &str, dir: bool) -> Result<()> {
        check_name(name)?;
        match self {
            Self::Local { native, .. } => {
                local_name(name)?;
                let path = native.join(name);
                let metadata = match fs::symlink_metadata(&path) {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(error) => return Err(error.into()),
                };
                // Removing a symlink or junction removes the directory entry
                // itself; `remove_dir` never follows a reparse point.
                if reparse(&metadata) {
                    if metadata.is_dir() {
                        fs::remove_dir(&path)?;
                    } else {
                        fs::remove_file(&path)?;
                    }
                } else if metadata.is_dir() != dir {
                    return Err("Тип объекта изменился".into());
                } else if dir {
                    fs::remove_dir(&path)?;
                } else {
                    fs::remove_file(&path)?;
                }
            }
            Self::Remote { path, server } => {
                let p = child_path(path, name);
                if dir {
                    server.wire.rmdir(p).await?;
                } else {
                    server.wire.remove(p).await?;
                }
            }
        }
        Ok(())
    }
    pub async fn rename(&self, from: &str, to: &str, replace: bool) -> Result<()> {
        check_name(from)?;
        check_name(to)?;
        match self {
            Self::Local { native, .. } => {
                local_name(from)?;
                local_name(to)?;
                let from = native.join(from);
                let to = native.join(to);
                if replace {
                    file::replace_file(&from, &to)?;
                } else {
                    file::replace_exclusive(&from, &to)?;
                }
            }
            Self::Remote { path, server } => {
                let from = child_path(path, from);
                let to = child_path(path, to);
                if replace {
                    if !server.replace {
                        return Err("Сервер не поддерживает атомарную замену".into());
                    }
                    let data = russh_sftp::ser::to_bytes(&(from, to))?;
                    match server
                        .wire
                        .extended("posix-rename@openssh.com", data.to_vec())
                        .await?
                    {
                        Packet::Status(s) if s.status_code == StatusCode::Ok => {}
                        Packet::Status(s) => return Err(Error::Status(s).into()),
                        _ => return Err("Некорректный ответ на переименование".into()),
                    }
                } else {
                    server.wire.rename(from, to).await?;
                }
            }
        }
        Ok(())
    }

    /// Replaces `name` with the completed temporary file only if the
    /// destination is still the version the user confirmed.
    pub(crate) fn local_replace(
        &self,
        temp: &str,
        name: &str,
        confirmed: &LocalStamp,
        incoming: &LocalStamp,
    ) -> Result<()> {
        let Self::Local { native, .. } = self else {
            return Err("Ожидался локальный каталог".into());
        };
        local_name(name)?;
        local_name(temp)?;
        let target = native.join(name);
        let temporary = native.join(temp);

        let current = file::open_readonly_nofollow(&temporary)?;
        if LocalStamp::from_file(&current)? != *incoming {
            return Err("Временный файл изменился до публикации".into());
        }
        drop(current);

        let slot_name = format!(".fernruf-sftp-{}", uuid::Uuid::new_v4());
        let slot = native.join(&slot_name);
        file::create_private_dir(&slot)?;
        let slot_handle = file::open_directory(&slot)?;
        let original = slot.join("original");

        // Move the confirmed destination into the private slot. A failure
        // here leaves the destination untouched.
        if let Err(error) = file::replace_exclusive(&target, &original) {
            drop(slot_handle);
            let _ = fs::remove_dir(&slot);
            return Err(error.into());
        }

        let verified = (|| -> Result<()> {
            let moved = file::open_readonly_nofollow(&original)?;
            let actual = LocalStamp::from_file(&moved)?;
            drop(moved);
            if actual != *confirmed {
                return Err("Целевой файл изменился после подтверждения".into());
            }
            // The no-replace move is atomic: if another process recreated the
            // destination, this fails and the original below is preserved.
            file::replace_exclusive(&temporary, &target)?;
            Ok(())
        })();

        if let Err(cause) = verified {
            // Try to return the original. If the destination is occupied, the
            // original stays in the private slot and the message names it.
            match file::replace_exclusive(&original, &target) {
                Ok(()) => {
                    drop(slot_handle);
                    let _ = fs::remove_dir(&slot);
                    return Err(cause);
                }
                Err(restore) => {
                    return Err(format!(
                        "{cause}. Исходный файл сохранён в {}: {restore}",
                        slot.display()
                    )
                    .into());
                }
            }
        }

        drop(slot_handle);
        fs::remove_file(&original)?;
        fs::remove_dir(&slot)?;
        Ok(())
    }
}
