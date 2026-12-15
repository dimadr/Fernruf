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
//! destination stays in its parent under a unique sibling name,
//! and only then is the temporary file published with a no-replace move. The
//! no-replace move is one kernel operation, so a racing creator can never be
//! silently overwritten. If the confirmed file changed, it is put back and the
//! copy aborts — the Windows counterpart of the macOS exchange path.

use super::{absolute, child_path, utf8_path, DIR_LIMIT, Entry, Kind, Remote};
use crate::platform::windows::file;
use crate::sftp::{Result, Side, check_name};
use russh_sftp::{
    client::error::Error,
    protocol::{FileAttributes, StatusCode},
};
use std::{
    fs::{self, File},
    io::Write,
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::UNIX_EPOCH,
};
use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct LocalStamp {
    device: u64,
    index: u64,
    size: u64,
    modified: (i64, i64),
    /// Self-relative owner/group/DACL captured for replacement targets.
    #[serde(default)]
    security: Vec<u8>,
}

/// The on-disk plan of an interrupted local replacement.
///
/// It is written into the private staging directory before the confirmed
/// destination is moved, so a restart can tell an interrupted preparation (no
/// `original` yet) from a displaced file that must be restored. `parent` is the
/// identity of the directory the slot belongs to: a slot carried into another
/// directory by a rename is never applied there.
#[derive(serde::Serialize, serde::Deserialize)]
struct LocalPlan {
    // Older versions moved the destination inside the journal directory.
    #[serde(default)]
    sibling: bool,
    parent: (u64, u64),
    name: String,
    original: LocalStamp,
    incoming: LocalStamp,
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
            security: file::file_security(file)?,
        })
    }

    fn same_content(&self, other: &Self) -> bool {
        self.device == other.device
            && self.index == other.index
            && self.size == other.size
            && self.modified == other.modified
    }
}

fn slot_cleanup(slot: &Path, handle: File, lock: File, record: &Path) {
    drop(lock);
    let _ = fs::remove_file(slot.join("lock"));
    let _ = fs::remove_file(record);
    drop(handle);
    let _ = fs::remove_dir(slot);
}

fn lock_slot(slot: &Path) -> std::io::Result<File> {
    let lock = file::private_file(&slot.join("lock"), true)?;
    file::lock_exclusive_nonblock(lock)
}

fn matches_plan(file: &File, expected: &LocalStamp) -> Result<bool> {
    let actual = LocalStamp::from_file(file)?;
    // Legacy plans did not carry security descriptors. Never write an
    // ACL from the plan onto the displaced object.
    Ok(actual.same_content(expected)
        && (expected.security.is_empty() || actual.security == expected.security))
}

// Keep the original in its own directory so the move never changes
// inherited ACEs. The name is derived from the validated UUID, not JSON.
fn original_path(slot: &Path, sibling: bool) -> PathBuf {
    if sibling { slot.with_extension("original") } else { slot.join("original") }
}

fn return_original(held: &File, target: &Path, expected: &LocalStamp) -> Result<()> {
    file::rename_held(held, target)?;
    if !matches_plan(held, expected)? {
        return Err("Restored file requires ACL verification".into());
    }
    Ok(())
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
                server
                    .wire
                    .rename(child_path(path, from), child_path(path, to))
                    .await?;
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
        self.publish_held(temp, name, confirmed, Some(incoming))
    }

    fn publish_held(
        &self,
        from: &str,
        name: &str,
        confirmed: &LocalStamp,
        download: Option<&LocalStamp>,
    ) -> Result<()> {
        let Self::Local { native, _handle, .. } = self else {
            return Err("Ожидался локальный каталог".into());
        };
        let target = native.join(local_name(name)?);
        let source = file::hold_file(&native.join(local_name(from)?), download.is_some())?;
        let mut incoming = LocalStamp::from_file(&source)?;
        if download.is_some_and(|stamp| stamp != &incoming) {
            return Err("Временный файл изменился до публикации".into());
        }
        let old = file::hold_file(&target, false)
            .map_err(|error| format!("Исходный файл занят: {error}"))?;
        if LocalStamp::from_file(&old)? != *confirmed {
            return Err("Целевой файл изменился после подтверждения".into());
        }
        if download.is_some() {
            if !file::file_owned_by_current_user(&old)? {
                return Err("Владелец целевого файла не совпадает с текущим пользователем".into());
            }
            if !file::file_owned_by_current_user(&source)? {
                return Err("Владелец временного файла не совпадает с текущим пользователем".into());
            }
            incoming.security.clone_from(&confirmed.security);
        }
        let slot = native.join(format!(".fernruf-sftp-{}", uuid::Uuid::new_v4()));
        file::create_new_private_dir(&slot)?;
        let slot_handle = file::open_directory(&slot)?;
        let slot_lock = lock_slot(&slot)?;
        let record = slot.join("recovery.json");
        let plan = LocalPlan {
            sibling: true,
            parent: file::file_identity(_handle)?,
            name: name.into(),
            original: confirmed.clone(),
            incoming,
        };
        write_plan(&record, &plan)?;
        let mut displaced = false;
        let mut staged = false;
        let result = (|| -> Result<()> {
            if download.is_some() {
                // A crash after DACL transfer cannot expose an unpublished
                // download under its old .part name.
                file::rename_held(&source, &slot.join("incoming"))?;
                staged = true;
                file::copy_dacl(&old, &source)?;
                if !matches_plan(&source, &plan.incoming)? {
                    return Err("Не удалось сохранить права целевого файла".into());
                }
            }
            if !matches_plan(&old, confirmed)? {
                return Err("Целевой файл изменился после подтверждения".into());
            }
            file::rename_held(&old, &original_path(&slot, true))?;
            displaced = true;
            if !matches_plan(&old, confirmed)? || !matches_plan(&source, &plan.incoming)? {
                return Err("Цель изменилась после подтверждения".into());
            }
            file::rename_held(&source, &target)?;
            Ok(())
        })();
        if let Err(cause) = result {
            let rolled_back = !displaced || return_original(&old, &target, confirmed).is_ok();
            let removed = !staged || file::delete_held(&source).is_ok();
            drop(source);
            drop(old);
            if !rolled_back || !removed {
                return Err(format!("{cause}. Recovery: {}", slot.display()).into());
            }
            slot_cleanup(&slot, slot_handle, slot_lock, &record);
            return Err(cause);
        }
        // No path reopen: verification, move and disposition are all
        // performed on the same exclusive handles, including for rename.
        if !matches_plan(&source, &plan.incoming)? || !matches_plan(&old, confirmed)? {
            return Err(format!("Publication conflict: {}", slot.display()).into());
        }
        file::delete_held(&old)
            .map_err(|error| format!("Recovery: {} ({error})", slot.display()))?;
        drop(old);
        slot_cleanup(&slot, slot_handle, slot_lock, &record);
        Ok(())
    }

    /// Reconciles private `.fernruf-sftp-<uuid>` slots left by a crash.
    ///
    /// The listing that found them is passed in so no extra directory read is
    /// needed. A slot without `original` was interrupted before anything was
    /// displaced and only produces a warning. Otherwise the plan decides:
    /// the public name already carries the incoming version means publication
    /// completed and the displaced copy stays available; any other state puts
    /// the confirmed original back under its name with a no-replace move.
    /// Returns whether the listing changed and the warnings to show.
    pub(crate) fn local_recover(&self, entries: &[Entry]) -> Result<(bool, Option<String>)> {
        let Self::Local { native, _handle, .. } = self else {
            return Ok((false, None));
        };
        let parent = file::file_identity(_handle)?;
        let mut warnings = Vec::new();
        let mut changed = false;
        for entry in entries {
            let slot = &entry.name;
            let Some(id) = slot.strip_prefix(".fernruf-sftp-") else {
                continue;
            };
            if entry.kind != Kind::Directory
                || !uuid::Uuid::parse_str(id).is_ok_and(|value| value.to_string() == id)
            {
                continue;
            }
            let dir = native.join(slot);
            let lock = match lock_slot(&dir) {
                Ok(lock) => lock,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => continue,
                Err(error) => {
                    warnings.push(format!("{slot}: {error}"));
                    continue;
                }
            };
            let result = (|| -> Result<()> {
                let handle = file::open_directory(&dir)?;
                file::verify_private_dir(&handle)?;
                let record = dir.join("recovery.json");
                if !record.try_exists()? {
                    if dir.join("published.json").is_file() {
                        warnings.push(format!("{slot} — previous copy retained"));
                    }
                    return Ok(());
                }
                let plan: LocalPlan = serde_json::from_slice(
                    &fs::read(&record).map_err(|e| format!("{slot}: {e}"))?,
                )?;
                local_name(&plan.name)?;
                if plan.parent != parent {
                    return Err("Recovery parent changed".into());
                }
                let incoming = dir.join("incoming");
                if incoming.try_exists()? {
                    let staged = file::hold_file(&incoming, false)?;
                    if !LocalStamp::from_file(&staged)?.same_content(&plan.incoming) {
                        return Err("Unexpected staged download".into());
                    }
                    file::delete_held(&staged)?;
                }
                let original = original_path(&dir, plan.sibling);
                let moved = match file::hold_file(&original, false) {
                    Ok(file) => file,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        let current = file::open_readonly_nofollow(&native.join(&plan.name))?;
                        if matches_plan(&current, &plan.original)? {
                            fs::rename(&record, dir.join("restored.json"))?;
                            return Ok(());
                        }
                        return Err("Missing recovery object".into());
                    }
                    Err(e) => return Err(e.into()),
                };
                if !matches_plan(&moved, &plan.original)? {
                    return Err("Displaced file or ACL changed".into());
                }
                let target = native.join(&plan.name);
                if let Ok(current) = file::open_readonly_nofollow(&target) {
                    if matches_plan(&current, &plan.incoming)? {
                        fs::rename(&record, dir.join("published.json"))?;
                        warnings.push(format!(
                            "{} — previous copy in {}",
                            plan.name, original.display()
                        ));
                        return Ok(());
                    }
                }
                return_original(&moved, &target, &plan.original)
                    .map_err(|e| format!("{} — original in {}: {e}", plan.name, original.display()))?;
                changed = true;
                fs::rename(&record, dir.join("restored.json"))?;
                warnings.push(format!("{} — restored, staging in {slot}", plan.name));
                Ok(())
            })();
            drop(lock);
            if let Err(error) = result {
                warnings.push(format!("{slot}: {error}"));
            }
        }
        Ok((changed, (!warnings.is_empty()).then(|| warnings.join("\n"))))
    }

    /// Renames `from` over `to` only if `to` is still the version the user saw.
    ///
    /// The pin is taken before the confirmation prompt. The confirmed
    /// destination stays pinned under a unique sibling name. Its identity is
    /// compared with the pin, and only then is the source published under the
    /// destination name with a no-replace move. On mismatch the original is
    /// put back, and the plan makes an interrupted run recoverable.
    pub(crate) fn local_rename_checked(
        &self,
        from: &str,
        to: &str,
        pin: &LocalStamp,
    ) -> Result<()> {
        self.publish_held(from, to, pin, None)
    }
}

fn write_plan(path: &Path, plan: &LocalPlan) -> Result<()> {
    let mut record = file::private_file_new(path)?;
    record.write_all(&serde_json::to_vec(plan)?)?;
    record.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static SEQ: std::sync::atomic::AtomicUsize =
                std::sync::atomic::AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "omny-local-recovery-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path.canonicalize().unwrap())
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn recovery_restores_a_displaced_file_and_keeps_the_plan() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let temp = Temp::new();
            fs::write(temp.0.join("item"), b"old").unwrap();
            let root = Directory::root(Side::Local, Some(temp.0.to_str().unwrap()), None)
                .await
                .unwrap();
            let Directory::Local { native, _handle, .. } = &root else {
                panic!("expected a local directory");
            };
            let slot = native.join(format!(".fernruf-sftp-{}", uuid::Uuid::new_v4()));
            file::create_private_dir(&slot).unwrap();
            let original = file::open_readonly_nofollow(&native.join("item")).unwrap();
            let old = LocalStamp::from_file(&original).unwrap();
            drop(original);
            write_plan(
                &slot.join("recovery.json"),
                &LocalPlan {
                    sibling: true,
                    parent: file::file_identity(_handle).unwrap(),
                    name: "item".into(),
                    original: old.clone(),
                    incoming: LocalStamp {
                        device: old.device,
                        index: old.index,
                        size: 0,
                        modified: (0, 0),
                        security: old.security.clone(),
                    },
                },
            )
            .unwrap();
            file::replace_exclusive(&native.join("item"), &original_path(&slot, true)).unwrap();

            let entries = root.entries().await.unwrap();
            let (changed, warning) = root.local_recover(&entries).unwrap();
            assert!(changed);
            assert!(warning.unwrap().contains("restored"));
            assert_eq!(fs::read(native.join("item")).unwrap(), b"old");
            assert_eq!(root.local_stamp("item").unwrap().unwrap().security, old.security);
            assert!(slot.join("restored.json").is_file());
            assert!(!slot.join("recovery.json").exists());
        });
    }

    #[test]
    fn checked_rename_verifies_the_pinned_destination() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let temp = Temp::new();
            fs::write(temp.0.join("src"), b"new").unwrap();
            fs::write(temp.0.join("dst"), b"old").unwrap();
            let root = Directory::root(Side::Local, Some(temp.0.to_str().unwrap()), None)
                .await
                .unwrap();
            let pin = root.local_stamp("dst").unwrap().unwrap();
            root.local_rename_checked("src", "dst", &pin).unwrap();
            assert!(!temp.0.join("src").exists());
            assert_eq!(fs::read(temp.0.join("dst")).unwrap(), b"new");

            fs::write(temp.0.join("src2"), b"new2").unwrap();
            fs::write(temp.0.join("dst2"), b"old2").unwrap();
            let pin = root.local_stamp("dst2").unwrap().unwrap();
            fs::write(temp.0.join("dst2"), b"third").unwrap();
            assert!(root.local_rename_checked("src2", "dst2", &pin).is_err());
            assert!(temp.0.join("src2").exists());
            assert_eq!(fs::read(temp.0.join("dst2")).unwrap(), b"third");
        });
    }

    #[test]
    fn replace_preserves_target_security_and_rejects_an_open_writer() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let temp = Temp::new();
            fs::write(temp.0.join("dst"), b"old").unwrap();
            fs::write(temp.0.join("incoming"), b"new").unwrap();
            let root = Directory::root(Side::Local, Some(temp.0.to_str().unwrap()), None)
                .await
                .unwrap();
            let old = root.local_stamp("dst").unwrap().unwrap();
            let new = root.local_stamp("incoming").unwrap().unwrap();
            root.local_replace("incoming", "dst", &old, &new).unwrap();
            assert_eq!(fs::read(temp.0.join("dst")).unwrap(), b"new");
            let after = root.local_stamp("dst").unwrap().unwrap();
            assert_eq!(after.security, old.security, "target ACL must be preserved");

            // A writer holding the confirmed target with delete sharing makes
            // the replacement abort and put the original back untouched.
            fs::write(temp.0.join("dst2"), b"old2").unwrap();
            fs::write(temp.0.join("incoming2"), b"new2").unwrap();
            let old2 = root.local_stamp("dst2").unwrap().unwrap();
            let new2 = root.local_stamp("incoming2").unwrap().unwrap();
            let held = fs::OpenOptions::new().write(true).open(temp.0.join("dst2")).unwrap();
            let error = root.local_replace("incoming2", "dst2", &old2, &new2).unwrap_err();
            assert!(error.to_string().contains("занят"), "{error}");
            drop(held);
            assert_eq!(fs::read(temp.0.join("dst2")).unwrap(), b"old2");
            assert_eq!(fs::read(temp.0.join("incoming2")).unwrap(), b"new2");
        });
    }

    #[test]
    fn recovery_skips_live_slot_and_ignores_completed_plans_on_next_list() {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let temp = Temp::new();
            fs::write(temp.0.join("item"), b"old").unwrap();
            let root = Directory::root(Side::Local, Some(temp.0.to_str().unwrap()), None)
                .await
                .unwrap();
            let Directory::Local { native, _handle, .. } = &root else {
                panic!("expected local directory");
            };
            let slot = native.join(format!(".fernruf-sftp-{}", uuid::Uuid::new_v4()));
            file::create_private_dir(&slot).unwrap();
            let old_file = file::open_readonly_nofollow(&native.join("item")).unwrap();
            let old = LocalStamp::from_file(&old_file).unwrap();
            drop(old_file);
            write_plan(
                &slot.join("recovery.json"),
                &LocalPlan {
                    sibling: true,
                    parent: file::file_identity(_handle).unwrap(),
                    name: "item".into(),
                    original: old.clone(),
                    incoming: LocalStamp {
                        size: 0,
                        ..old.clone()
                    },
                },
            )
            .unwrap();
            file::replace_exclusive(&native.join("item"), &original_path(&slot, true)).unwrap();
            let live = lock_slot(&slot).unwrap();
            let entries = root.entries().await.unwrap();
            let (changed, warning) = root.local_recover(&entries).unwrap();
            assert!(!changed, "live slot must be skipped");
            assert!(warning.is_none(), "{warning:?}");
            assert!(!native.join("item").exists());
            drop(live);
            let (changed, warning) = root.local_recover(&entries).unwrap();
            assert!(changed);
            assert!(warning.unwrap().contains("restored"));
            assert_eq!(fs::read(native.join("item")).unwrap(), b"old");
            let entries = root.entries().await.unwrap();
            let (changed, warning) = root.local_recover(&entries).unwrap();
            assert!(!changed);
            assert!(warning.is_none(), "completed slot must not report an error: {warning:?}");
        });
    }
}
