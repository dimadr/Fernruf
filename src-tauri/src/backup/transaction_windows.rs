//! Windows side of the restore journal and the private directory API used by
//! the SFTP recovery journal.
//!
//! The Unix transaction journal uses `openat`/`renameat` with owned directory
//! descriptors. Windows has no descriptor-relative API in Win32, so the same
//! guarantees are expressed with native objects:
//!
//! - every directory handle is opened without `FILE_SHARE_DELETE`, which pins
//!   the name: while the handle is open the directory cannot be renamed or
//!   removed, so a path built from it cannot be redirected to another object;
//!   the journal's exclusive lock is a byte-range lock in a private `lock`
//!   file because Windows has no `flock` for directory handles;
//! - children are opened with `FILE_FLAG_OPEN_REPARSE_POINT` and rejected when
//!   they are reparse points, so a symlink or junction is never followed;
//! - private directories and files use a protected DACL for the current token
//!   user and are re-verified before use ([`file::verify_private`]);
//! - publication uses `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`, whose
//!   existence check and directory-entry move are a single kernel operation.
//!
//! The historical SSH-file import is a durable journal encrypted with a key
//! kept in the Windows Credential Manager. It is the direct counterpart of the
//! macOS journal: STATE transitions are written before any public change, the
//! displaced original is retained in the private slot until commit cleanup, and
//! recovery rolls an interrupted APPLYING transaction back or reports a
//! conflict without ever overwriting an external writer's file. The private
//! `access` lock is shared by SSH operations and taken exclusively by restore.

use super::{FileVersion, TargetVersions};
use crate::platform::windows::file;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs as std_fs,
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use zeroize::Zeroizing;

const ROOT: &str = ".fernruf-restore-v1";
const GATE_WAIT: Duration = Duration::from_secs(5);

type Result<T> = io::Result<T>;

fn error(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}

fn require(ok: bool, message: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(error(message))
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Stamp {
    version: FileVersion,
    digest: [u8; 32],
}

impl Stamp {
    // A move changes file change time (ctime); inode, size, mtime and content
    // must still match.
    fn matches(&self, other: &Self) -> bool {
        let mut version = other.version;
        version.changed = self.version.changed;
        self.version == version && self.digest == other.digest
    }
}

mod fs {
    pub(crate) type Result<T> = std::io::Result<T>;
    pub(crate) type Dir = super::Dir;
    pub(crate) type Stamp = super::Stamp;
    pub(crate) fn error(message: impl Into<String>) -> std::io::Error {
        super::error(message)
    }
}

#[path = "transaction/journal.rs"]
mod journal;

fn matches(expected: &Option<Stamp>, actual: &Option<Stamp>) -> bool {
    match (expected, actual) {
        (Some(a), Some(b)) => a.matches(b),
        (None, None) => true,
        _ => false,
    }
}

fn capture_file(file: &File) -> Result<(Stamp, Zeroizing<Vec<u8>>)> {
    if file::file_link_count(file)? != 1 {
        return Err(error("Unsupported restore target link count"));
    }
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > super::MAX_PLAIN as u64 {
        return Err(error("Unsupported restore target size"));
    }
    let before = super::version_of(file)?;
    let mut data = Zeroizing::new(Vec::new());
    file.take(super::MAX_PLAIN as u64 + 1)
        .read_to_end(&mut data)?;
    let after = super::version_of(file)?;
    if before != after || data.len() as u64 != before.size {
        return Err(error("Restore target changed while being read"));
    }
    let digest: [u8; 32] = Sha256::digest(&*data).into();
    Ok((Stamp { version: before, digest }, data))
}

fn optional_dir(parent: &Dir, name: &str) -> Result<Option<Dir>> {
    match parent.dir(name) {
        Ok(dir) => Ok(Some(dir)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn stage_file(i: usize) -> String {
    format!("file-{i}")
}

fn displaced_file(i: usize) -> String {
    format!("displaced-{i}")
}

/// A historical SSH-file import input. Private keys are always written with
/// the equivalent of mode `0600`.
pub(super) struct Input<'a> {
    pub(super) path: String,
    bytes: &'a [u8],
    mode: u32,
    overwrite: bool,
}
impl<'a> Input<'a> {
    pub(super) fn new(path: String, bytes: &'a [u8], mode: u32, overwrite: bool) -> Self {
        let mode = if std::str::from_utf8(bytes).is_ok_and(super::is_private_key) {
            0o600
        } else {
            mode
        };
        Self {
            path,
            bytes,
            mode,
            overwrite,
        }
    }
}

pub(crate) struct Access {
    _lock: File,
}

/// How long an operation waits for an exclusive holder, such as a restore that
/// is publishing files, before it is told to try again.
pub(crate) const BUSY: &str =
    "Fernruf восстанавливает SSH config из резервной копии. Повторите попытку.";

const RESTORE_BUSY: &str =
    "Fernruf выполняет операцию SSH. Повторите восстановление из резервной копии.";

fn root_at(home: &Path) -> Result<Dir> {
    let home_dir = Dir::home(home)?;
    let root = home_dir.ensure(ROOT)?;
    root.private()?;
    Ok(root)
}

fn open_access(root: &Dir) -> Result<File> {
    file::private_file(&root.child("access")?, true)
}

fn take_shared_access(home: &Path, wait: Duration) -> std::result::Result<(Dir, File), String> {
    let root = root_at(home).map_err(|error| error.to_string())?;
    let lock = open_access(&root).map_err(|error| error.to_string())?;
    let lock = file::lock_shared(lock, wait).map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            BUSY.to_owned()
        } else {
            error.to_string()
        }
    })?;
    Ok((root, lock))
}

fn take_exclusive_access(home: &Path, wait: Duration) -> std::result::Result<(Dir, File), String> {
    let root = root_at(home).map_err(|error| error.to_string())?;
    let lock = open_access(&root).map_err(|error| error.to_string())?;
    let lock = file::lock_exclusive(lock, wait).map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            RESTORE_BUSY.to_owned()
        } else {
            error.to_string()
        }
    })?;
    Ok((root, lock))
}

fn journal_present(root: &Dir) -> Result<bool> {
    match root.file(journal::HEAD) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(crate) fn access_at(home: &Path, wait: Duration) -> std::result::Result<Access, String> {
    loop {
        let (root, shared) = take_shared_access(home, wait)?;
        if !journal_present(&root).map_err(|error| error.to_string())? {
            return Ok(Access { _lock: shared });
        }
        drop(shared);
        let (root, exclusive) = {
            let (root, lock) = take_exclusive_access(home, wait)?;
            (root, lock)
        };
        let home_dir = Dir::home(home).map_err(|error| error.to_string())?;
        let recovered = (|| -> Result<()> {
            root.lock(true)?;
            recover_locked(&home_dir, &root)
        })();
        drop(root);
        drop(exclusive);
        recovered.map_err(|error| error.to_string())?;
    }
}

pub(crate) fn access() -> std::result::Result<Access, String> {
    access_at(&super::home()?, GATE_WAIT)
}

pub(crate) fn pending() -> std::result::Result<bool, String> {
    let path = super::home()?;
    (|| -> Result<bool> {
        let home = Dir::home(&path)?;
        let Some(root) = optional_dir(&home, ROOT)? else {
            return Ok(false);
        };
        root.private()?;
        journal_present(&root)
    })()
    .map_err(|error| error.to_string())
}

/// A directory held open for the lifetime of the value. The handle carries no
/// data access: it anchors the name, and [`Self::lock`] can add a stricter
/// share-mode lock on top.
pub(crate) struct Dir {
    path: PathBuf,
    handle: File,
    lock: Mutex<Option<File>>,
}

impl Dir {
    pub(crate) fn home(path: &Path) -> Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            handle: file::open_directory(path)?,
            lock: Mutex::new(None),
        })
    }

    fn child(&self, name: &str) -> Result<PathBuf> {
        if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
            return Err(error("Invalid restore component"));
        }
        Ok(self.path.join(name))
    }

    pub(crate) fn dir(&self, name: &str) -> Result<Self> {
        let path = self.child(name)?;
        Ok(Self {
            handle: file::open_directory(&path)?,
            path,
            lock: Mutex::new(None),
        })
    }

    pub(crate) fn mkdir(&self, name: &str) -> Result<()> {
        file::create_new_private_dir(&self.child(name)?)
    }

    pub(crate) fn ensure(&self, name: &str) -> Result<Self> {
        let path = self.child(name)?;
        file::create_private_dir(&path)?;
        let dir = Self {
            handle: file::open_directory(&path)?,
            path,
            lock: Mutex::new(None),
        };
        dir.private()?;
        Ok(dir)
    }

    pub(crate) fn private(&self) -> Result<()> {
        file::verify_private_dir(&self.handle)
    }

    /// Takes the journal's exclusive byte-range lock.
    ///
    /// Win32 cannot `flock` a directory handle, so the lock lives in a private
    /// `lock` file inside the directory. The directory handle still pins the
    /// name, and `retire` removes the lock file before the directory itself.
    pub(crate) fn lock(&self, exclusive: bool) -> Result<()> {
        if !exclusive {
            return Err(error("Shared directory locks are unsupported"));
        }
        let mut slot = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if slot.is_some() {
            return Ok(());
        }
        let file = file::private_file(&self.path.join("lock"), true)?;
        *slot = Some(file::lock_exclusive_nonblock(file)?);
        Ok(())
    }

    /// Closes the journal lock handle so the lock file can be removed.
    pub(crate) fn unlock(&self) {
        let mut slot = self
            .lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        slot.take();
    }

    /// Identity of the pinned directory: volume serial number and file index,
    /// the Windows counterpart of `st_dev`/`st_ino` in the SFTP journal.
    pub(crate) fn id(&self) -> Result<(u64, u64)> {
        file::file_identity(&self.handle)
    }

    /// Durability is provided by `MOVEFILE_WRITE_THROUGH` and `sync_all` on
    /// each file write; Win32 has no portable directory fsync.
    pub(crate) fn sync(&self) -> Result<()> {
        Ok(())
    }

    pub(crate) fn parent(&self, path: &str, create: bool) -> Result<(Self, String)> {
        let relative = super::safe_relative(path).map_err(error)?;
        let parts: Vec<String> = relative
            .components()
            .map(|component| match component {
                std::path::Component::Normal(name) => {
                    name.to_str().map(str::to_owned).ok_or_else(|| error("Invalid restore path"))
                }
                _ => Err(error("Invalid restore path")),
            })
            .collect::<Result<_>>()?;
        let Some((name, parents)) = parts.split_last() else {
            return Err(error("Empty restore path"));
        };
        let mut current = Self {
            path: self.path.clone(),
            handle: self.handle.try_clone()?,
            lock: Mutex::new(None),
        };
        for parent in parents {
            let next = current.child(parent)?;
            if create {
                // Existing user directories (notably `.ssh`) are opened as-is;
                // only a missing directory gets a new private DACL.
                file::create_private_dir(&next)?;
            }
            let handle = file::open_directory(&next)?;
            current = Self {
                path: next,
                handle,
                lock: Mutex::new(None),
            };
        }
        Ok((current, name.to_owned()))
    }

    /// Proves that the displaced private file has no open handles left.
    ///
    /// Darwin asks the kernel with `AT_NODELETEBUSY`; Win32 answers the same
    /// question with an empty share mode. [`file::probe_exclusive`] opens the
    /// private file and closes it again; any other handle makes the open fail
    /// with a sharing violation, reported as [`io::ErrorKind::WouldBlock`].
    /// [`Self::file`] has already re-verified the private DACL and one link.
    pub(crate) fn quiesce(&self, slot: &str) -> Result<()> {
        drop(self.file(slot)?);
        file::probe_exclusive(&self.child(slot)?)
    }

    /// Like [`Self::quiesce`], for a displaced user file moved into the private
    /// slot: it may keep the owner's original DACL, so only the share-mode
    /// probe and the slot directory protection apply.
    pub(crate) fn quiesce_any(&self, slot: &str) -> Result<()> {
        file::probe_exclusive(&self.child(slot)?)
    }

    /// Moves a private file to another pinned directory without replacing a
    /// public entry. The existence check and the directory-entry move are one
    /// kernel operation (`MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`).
    pub(crate) fn move_entry(&self, from: &str, dest: &Self, to: &str) -> Result<()> {
        let from = self.child(from)?;
        let to = dest.child(to)?;
        let metadata = std_fs::symlink_metadata(&from)?;
        if !metadata.is_file() || file::is_reparse_point(&from)? {
            return Err(error("Restore requires a regular file"));
        }
        match std_fs::symlink_metadata(&to) {
            Ok(_) => return Err(io::Error::from(io::ErrorKind::AlreadyExists)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        file::replace_exclusive(&from, &to)
    }

    pub(crate) fn file(&self, name: &str) -> Result<File> {
        let file = file::private_file(&self.child(name)?, false)?;
        if !file.metadata()?.is_file() {
            return Err(error("Restore requires a regular file"));
        }
        Ok(file)
    }

    pub(crate) fn write(&self, name: &str, bytes: &[u8], _mode: u32) -> Result<()> {
        let mut file = file::private_file_new(&self.child(name)?)?;
        file.write_all(bytes)?;
        file.sync_all()
    }

    pub(crate) fn replace_private(&self, from: &str, to: &str) -> Result<()> {
        let from = self.child(from)?;
        let to = self.child(to)?;
        match file::is_reparse_point(&to) {
            Ok(true) => return Err(error("Restore destination is a reparse point")),
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        file::replace_file(&from, &to)
    }

    pub(crate) fn publish(&self, from: &str, to: &str) -> Result<()> {
        let from = self.child(from)?;
        let to = self.child(to)?;
        match std_fs::symlink_metadata(&from) {
            Ok(metadata) if metadata.is_dir() => {}
            _ => return Err(error("Restore journal is missing")),
        }
        if file::is_reparse_point(&from)? {
            return Err(error("Restore journal is a reparse point"));
        }
        file::replace_exclusive(&from, &to)
    }

    /// Captures digest and version of a regular file in this directory without
    /// requiring the file's own DACL to be private (displaced public files keep
    /// their owner's ACL inside the protected slot directory).
    fn capture_optional_full(&self, name: &str) -> Result<Option<(Stamp, Zeroizing<Vec<u8>>)>> {
        let path = self.child(name)?;
        let file = match file::open_readonly_nofollow(&path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        capture_file(&file).map(Some)
    }

    fn capture_optional(&self, name: &str) -> Result<Option<Stamp>> {
        Ok(self.capture_optional_full(name)?.map(|(stamp, _)| stamp))
    }

    pub(crate) fn discard(&self, name: &str, dir: bool) -> Result<()> {
        let path = self.child(name)?;
        match std_fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if file::is_reparse_point(&path)? {
                    return Err(error("Refusing to discard a reparse point"));
                }
                if metadata.is_dir() != dir {
                    return Err(error("Restore entry has an unexpected type"));
                }
                if dir {
                    std_fs::remove_dir(&path)
                } else {
                    std_fs::remove_file(&path)
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn save_journal(journal: &journal::Journal, root: &Dir, key: &journal::Key) -> Result<()> {
    journal.save(root, key)
}

fn conflict(
    journal: &mut journal::Journal,
    root: &Dir,
    key: &journal::Key,
    why: String,
) -> io::Error {
    journal.state = journal::State::Conflict;
    journal.reason = Some(why.clone());
    if let Err(failure) = journal.save(root, key) {
        return error(format!(
            "Restore stopped: {why}. Could not save CONFLICT: {failure}"
        ));
    }
    error(format!(
        "Restore conflict ({}): {why}. Journal and displaced files retained.",
        journal.id
    ))
}

fn conflict_error(journal: &journal::Journal) -> io::Error {
    error(format!(
        "Restore conflict ({}): {}. Journal and displaced files retained.",
        journal.id,
        journal
            .reason
            .as_deref()
            .unwrap_or("manual recovery required")
    ))
}

fn live_stamp(home: &Dir, relative: &str) -> Result<(Option<(Dir, String)>, Option<Stamp>)> {
    match home.parent(relative, false) {
        Ok((dir, name)) => {
            let stamp = dir.capture_optional(&name)?;
            Ok((Some((dir, name)), stamp))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok((None, None)),
        Err(error) => Err(error),
    }
}

fn rollback_one(
    entry: &journal::Entry,
    home: &Dir,
    stage: &Dir,
    i: usize,
) -> Result<()> {
    let slot = stage_file(i);
    let displaced = displaced_file(i);
    let incoming = entry
        .incoming
        .clone()
        .ok_or_else(|| error("Restore journal has no incoming stamp"))?;
    let (target, live) = live_stamp(home, &entry.path)?;
    if let (Some((dir, _)), Some(parent)) = (&target, entry.parent) {
        require(dir.id()? == parent, "Restore destination directory changed")?;
    }
    let held_incoming = stage.capture_optional(&slot)?;
    let held_displaced = stage.capture_optional(&displaced)?;
    if held_displaced.is_some() {
        stage.quiesce_any(&displaced)?;
    }

    if entry.original.is_none() {
        if matches(&None, &live)
            && matches(&Some(incoming.clone()), &held_incoming)
            && held_displaced.is_none()
        {
            return Ok(());
        }
        if matches(&Some(incoming.clone()), &live) {
            require(held_incoming.is_none(), "Restore slot is occupied")?;
            require(held_displaced.is_none(), "Unexpected displaced restore file")?;
            let (dir, name) = target.ok_or_else(|| error("Restore destination directory missing"))?;
            dir.move_entry(&name, stage, &slot)?;
            let moved = stage.capture_optional(&slot)?;
            require(
                matches(&Some(incoming), &moved),
                "Moved file differs from the recorded state",
            )?;
            return Ok(());
        }
        if live.is_none() && held_incoming.is_none() && held_displaced.is_none() {
            return Ok(());
        }
        return Err(error("Public or displaced file differs from both recorded states"));
    }

    let original = entry.original.clone().expect("checked original");
    if matches(&Some(original.clone()), &live)
        && (held_incoming.is_none() || matches(&Some(incoming.clone()), &held_incoming))
        && held_displaced.is_none()
    {
        // Reconcile can restore the old object after an editor removed the
        // incoming one. A crash here leaves both private names empty.
        return Ok(());
    }
    if matches(&None, &live)
        && matches(&Some(incoming.clone()), &held_incoming)
        && matches(&Some(original.clone()), &held_displaced)
    {
        // Stopped after moving the original into the private slot, before the
        // staged file reached the public name.
        let (dir, name) = target.ok_or_else(|| error("Restore destination directory missing"))?;
        stage.move_entry(&displaced, &dir, &name)?;
        let restored = dir.capture_optional(&name)?;
        require(
            matches(&Some(original), &restored),
            "Restored destination changed",
        )?;
        return Ok(());
    }
    if live.is_none()
        && held_incoming.is_none()
        && matches(&Some(original.clone()), &held_displaced)
    {
        // A published new file was removed externally; the original is safe
        // to put back while its public name is free.
        let (dir, name) = target.ok_or_else(|| error("Restore destination directory missing"))?;
        stage.move_entry(&displaced, &dir, &name)?;
        #[cfg(test)]
        if std::env::var_os("FERNRUF_TEST_RECUT").is_some() {
            std::process::abort();
        }
        let restored = dir.capture_optional(&name)?;
        require(
            matches(&Some(original), &restored),
            "Restored destination changed",
        )?;
        return Ok(());
    }
    if matches(&Some(incoming.clone()), &live)
        && held_incoming.is_none()
        && matches(&Some(original.clone()), &held_displaced)
    {
        // Fully published: move our file back to the private slot, then put
        // the displaced original back. No public name is deleted by name.
        let (dir, name) = target.ok_or_else(|| error("Restore destination directory missing"))?;
        dir.move_entry(&name, stage, &slot)?;
        stage.move_entry(&displaced, &dir, &name)?;
        let restored = dir.capture_optional(&name)?;
        require(
            matches(&Some(original), &restored),
            "Restored destination changed",
        )?;
        let held = stage.capture_optional(&slot)?;
        require(
            matches(&Some(incoming), &held),
            "Rolled back staging changed",
        )?;
        return Ok(());
    }
    Err(error(
        "Public or displaced file differs from both recorded states",
    ))
}

/// Validate and unlink the very same object. A missing slot is a
/// previously completed cleanup step, including after process death.
fn discard_recorded(stage: &Dir, name: &str, expected: &Option<Stamp>) -> Result<()> {
    let held = match file::hold_file(&stage.child(name)?, false) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let (actual, _) = capture_file(&held)?;
    require(matches(expected, &Some(actual)), "Restore cleanup object changed")?;
    file::delete_held(&held)
}

fn cleanup_journal(
    journal: &journal::Journal,
    root: &Dir,
) -> Result<()> {
    // Cleanup must never turn a durable commit into a rollback. A failure
    // leaves HEAD in its terminal state and blocks access until retried.
    let committed = match journal.state {
        journal::State::Committed => true,
        journal::State::RolledBack => false,
        _ => return Err(error("Restore cleanup before final decision")),
    };
    if let Some(stage) = optional_dir(root, &journal.id)? {
        stage.private()?;
        for (i, entry) in journal.files.iter().enumerate() {
            let (absent, discard, expected) = if committed {
                (stage_file(i), displaced_file(i), &entry.original)
            } else {
                (displaced_file(i), stage_file(i), &entry.incoming)
            };
            require(stage.capture_optional(&absent)?.is_none(),
                &format!("Unexpected restore object {}/{absent}", journal.id))?;
            discard_recorded(&stage, &discard, expected).map_err(|e| {
                error(format!("Restore cleanup pending {}/{discard}: {e}", journal.id))
            })?;
        }
        // Keep every encrypted original until all displaced inodes have been checked.
        for i in 0..journal.files.len() {
            stage.discard(&format!("original-{i}"), false)?;
        }
        drop(stage);
        root.discard(&journal.id, true)?;
    }
    root.discard("journal.next", false)?;
    root.discard(journal::HEAD, false)
}

fn recover_journal(
    journal: &mut journal::Journal,
    home: &Dir,
    root: &Dir,
    key: &journal::Key,
) -> Result<()> {
    match journal.state {
        journal::State::Conflict => return Err(conflict_error(journal)),
        journal::State::Committed | journal::State::RolledBack => {
            cleanup_journal(journal, root)?;
            return Ok(());
        }
        journal::State::Prepared => {
            if let Some(stage) = optional_dir(root, &journal.id)? {
                stage.private()?;
                for i in 0..journal.files.len() {
                    for name in [
                        stage_file(i),
                        displaced_file(i),
                        format!("original-{i}"),
                        format!("busy-{i}"),
                    ] {
                        stage.discard(&name, false)?;
                    }
                }
                drop(stage);
                root.discard(&journal.id, true)?;
            }
            journal.state = journal::State::RolledBack;
            save_journal(journal, root, key)?;
            cleanup_journal(journal, root)?;
            return Ok(());
        }
        journal::State::Applying | journal::State::RollingBack => {}
    }
    let stage = root.dir(&journal.id)?;
    stage.private()?;
    // Authenticate recovery material before the first rollback mutation.
    for i in 0..journal.files.len() {
        journal.check_snapshot(&stage, i, key)?;
    }
    journal.state = journal::State::RollingBack;
    save_journal(journal, root, key)?;
    // Never roll back an unattempted path, even if an editor changed it.
    let attempted = journal.done + usize::from(journal.intent);
    for i in (0..attempted).rev() {
        if let Err(error) = rollback_one(&journal.files[i], home, &stage, i) {
            let why = format!("{}: {error}", journal.files[i].path);
            return Err(conflict(journal, root, key, why));
        }
        journal.done = i;
        journal.intent = false;
        save_journal(journal, root, key)?;
    }
    journal.state = journal::State::RolledBack;
    save_journal(journal, root, key)?;
    drop(stage);
    cleanup_journal(journal, root)
}

fn reconcile(home: &Dir, root: &Dir, key: &journal::Key) -> Result<()> {
    let mut journal = journal::Journal::load(root, key)?;
    require(
        journal.state == journal::State::Conflict,
        "Restore is not in conflict",
    )?;
    let stage = optional_dir(root, &journal.id)?
        .ok_or_else(|| error("Restore journal staging is missing"))?;
    stage.private()?;
    for i in 0..journal.files.len() {
        journal.check_snapshot(&stage, i, key)?;
    }
    journal.state = journal::State::RollingBack;
    save_journal(&journal, root, key)?;
    // Never roll back an unattempted path, even if an editor changed it.
    let attempted = journal.done + usize::from(journal.intent);
    for i in (0..attempted).rev() {
        if let Err(error) = rollback_one(&journal.files[i], home, &stage, i) {
            let why = format!("{}: {error}", journal.files[i].path);
            return Err(conflict(&mut journal, root, key, why));
        }
        journal.done = i;
        journal.intent = false;
        save_journal(&journal, root, key)?;
    }
    journal.state = journal::State::RolledBack;
    save_journal(&journal, root, key)?;
    drop(stage);
    cleanup_journal(&journal, root)
}

fn recover_locked(home: &Dir, root: &Dir) -> Result<()> {
    root.lock(true)?;
    if journal_present(root)? {
        let key = journal::key(false)?;
        let mut journal = journal::Journal::load(root, &key)?;
        root.sync()?;
        recover_journal(&mut journal, home, root, &key)?;
    } else {
        root.discard("journal.next", false)?;
    }
    Ok(())
}

#[cfg(test)]
mod crash_tests {
    use super::*;
    use std::process::Command;

    pub(super) fn cut(point: &str) {
        if std::env::var("FERNRUF_TEST_RESTORE_CUT").as_deref() == Ok(point) {
            std::process::abort();
        }
    }

    fn scenario(name: &str, point: &str, conflict_after_crash: bool) {
        if let Some(path) = std::env::var_os("FERNRUF_TEST_RESTORE_CHILD") {
            let path = Path::new(&path);
            if std::env::var_os("FERNRUF_TEST_RESTORE_CUT").is_some() {
                let files = [
                    Input::new(".ssh/a".into(), b"new-a", 0o600, true),
                    Input::new(".ssh/b".into(), b"new-b", 0o600, true),
                ];
                let _ = restore(path, &files, None, |_| false);
                panic!("child reached the end without stopping");
            }
            if std::env::var_os("FERNRUF_TEST_RESUME").is_some() {
                let _access = access_at(path, Duration::ZERO).unwrap();
                assert!(!journal_present(&root_at(path).unwrap()).unwrap());
                return;
            }
            if conflict_after_crash {
                let error = restore(
                    path,
                    &[Input::new(".ssh/a".into(), b"never", 0o600, true)],
                    None,
                    |_| false,
                )
                .expect_err("external edit must stay a conflict");
                assert!(error.contains("Restore conflict"), "{error}");
                assert_eq!(std::fs::read(path.join(".ssh/a")).unwrap(), b"external");
                assert_eq!(std::fs::read(path.join(".ssh/b")).unwrap(), b"old-b");
                let home = Dir::home(path).unwrap();
                let root = home.dir(ROOT).unwrap();
                assert!(journal_present(&root).unwrap());
                assert!(access_at(path, Duration::ZERO).is_err());
                // Restoring the external file to its recorded path resolves the
                // conflict: the original must then come back from the slot.
                std::fs::rename(path.join(".ssh/a"), path.join("external")).unwrap();
                {
                    let (_access_root, _lease) =
                        take_exclusive_access(path, Duration::ZERO).unwrap();
                    let home = Dir::home(path).unwrap();
                    let root = home.dir(ROOT).unwrap();
                    root.private().unwrap();
                    root.lock(true).unwrap();
                    let key = journal::key(false).unwrap();
                    reconcile(&home, &root, &key).unwrap();
                    assert!(!journal_present(&root).unwrap());
                }
                assert_eq!(std::fs::read(path.join(".ssh/a")).unwrap(), b"old-a");
                assert_eq!(std::fs::read(path.join("external")).unwrap(), b"external");
                return;
            }
            let _lease = take_exclusive_access(path, Duration::ZERO).unwrap();
            let home = Dir::home(path).unwrap();
            let root = home.dir(ROOT).unwrap();
            root.private().unwrap();
            root.lock(true).unwrap();
            recover_locked(&home, &root).unwrap();
            assert_eq!(std::fs::read(path.join(".ssh/a")).unwrap(), b"old-a");
            assert_eq!(std::fs::read(path.join(".ssh/b")).unwrap(), b"old-b");
            let root = home.dir(ROOT).unwrap();
            assert!(!journal_present(&root).unwrap());
            return;
        }
        let path = std::env::temp_dir().join(format!("fernruf-win-restore-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(path.join(".ssh")).unwrap();
        for name in ["a", "b"] {
            std::fs::write(path.join(".ssh").join(name), format!("old-{name}")).unwrap();
        }
        let exe = std::env::current_exe().unwrap();
        let full = format!("backup::transaction::crash_tests::{name}");
        let child = || {
            let mut cmd = Command::new(&exe);
            cmd.args(["--exact", &full, "--nocapture"])
                .env("FERNRUF_TEST_RESTORE_CHILD", &path);
            cmd
        };
        let killed = child()
            .env("FERNRUF_TEST_RESTORE_CUT", point)
            .output()
            .unwrap();
        assert!(!killed.status.success(), "{killed:?}");
        if conflict_after_crash {
            std::fs::write(path.join(".ssh/a"), b"external").unwrap();
        }
        let restarted = if conflict_after_crash {
            let interrupted = child().env("FERNRUF_TEST_RECUT", "1").output().unwrap();
            assert!(!interrupted.status.success());
            assert_eq!(std::fs::read(path.join(".ssh/a")).unwrap(), b"old-a");
            assert!(path.join(ROOT).join(journal::HEAD).exists());
            child().env("FERNRUF_TEST_RESUME", "1").output().unwrap()
        } else {
            child().output().unwrap()
        };
        assert!(
            restarted.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&restarted.stdout),
            String::from_utf8_lossy(&restarted.stderr)
        );
        if conflict_after_crash {
            assert_eq!(std::fs::read(path.join(".ssh/a")).unwrap(), b"old-a");
            assert_eq!(std::fs::read(path.join("external")).unwrap(), b"external");
            assert_eq!(std::fs::read(path.join(".ssh/b")).unwrap(), b"old-b");
        } else {
            assert_eq!(std::fs::read(path.join(".ssh/a")).unwrap(), b"old-a");
            assert_eq!(std::fs::read(path.join(".ssh/b")).unwrap(), b"old-b");
        }
        let _ = std::fs::remove_dir_all(&path);
    }

    #[test]
    fn committed_cleanup_conflict_never_rolls_back() {
        let home = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        for name in ["a", "b"] {
            std::fs::write(home.join(".ssh").join(name), b"old").unwrap();
        }
        let files = [
            Input::new(".ssh/a".into(), b"one", 0o600, true),
            Input::new(".ssh/b".into(), b"two", 0o600, true),
        ];
        let root = root_at(&home).unwrap();
        let pending = restore(&home, &files, None, |count| {
            if count == 2 {
                let j = journal::Journal::load(&root, &journal::key(false).unwrap()).unwrap();
                std::fs::write(home.join(ROOT).join(j.id).join(displaced_file(1)), b"editor").unwrap();
            }
            false
        }).unwrap();
        assert!(pending);
        let j = journal::Journal::load(&root, &journal::key(false).unwrap()).unwrap();
        assert!(j.state == journal::State::Committed);
        let slot = home.join(ROOT).join(j.id);
        assert!(!slot.join(displaced_file(0)).exists());
        assert!(access_at(&home, Duration::ZERO).is_err());
        std::fs::rename(slot.join(displaced_file(1)), home.join("saved")).unwrap();
        drop(access_at(&home, Duration::ZERO).unwrap());
        assert_eq!(std::fs::read(home.join("saved")).unwrap(), b"editor");
        assert_eq!(std::fs::read(home.join(".ssh/a")).unwrap(), b"one");
        assert_eq!(std::fs::read(home.join(".ssh/b")).unwrap(), b"two");
        drop(root);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn killed_after_first_publication_rolls_back_on_restart() {
        scenario("killed_after_first_publication_rolls_back_on_restart", "published", false);
    }

    #[test]
    fn external_edit_after_crash_blocks_ssh_until_reconciled() {
        scenario(
            "external_edit_after_crash_blocks_ssh_until_reconciled",
            "published",
            true,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    struct Home(PathBuf);
    impl Home {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "omny-journal-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|value| value.as_nanos())
                    .unwrap_or(0)
            ));
            std_fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = std_fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn operation_lease_is_shared_by_nested_and_concurrent_operations() {
        // The regression of 0.8.5: the lease was exclusive, so a nested or
        // parallel operation met its own lock as ERROR_LOCK_VIOLATION.
        let home = Home::new();
        let outer = access_at(&home.0, Duration::ZERO).unwrap();
        let inner = access_at(&home.0, Duration::ZERO).unwrap();
        let workers: Vec<_> = (0..4)
            .map(|_| {
                let path = home.0.clone();
                std::thread::spawn(move || access_at(&path, Duration::ZERO).map(|_| ()))
            })
            .collect();
        for worker in workers {
            worker.join().unwrap().unwrap();
        }
        drop((outer, inner));
        assert!(access_at(&home.0, Duration::ZERO).is_ok());
    }

    #[test]
    fn exclusive_holder_delays_the_lease_and_outlives_it_as_busy() {
        let home = Home::new();
        access_at(&home.0, Duration::ZERO).unwrap();
        let restore = home.0.join(".fernruf-restore-v1/access");
        let restore = file::lock_exclusive_nonblock(file::private_file(&restore, true).unwrap())
            .unwrap();
        assert!(matches!(
            access_at(&home.0, Duration::ZERO),
            Err(ref detail) if detail == BUSY
        ));

        let path = home.0.clone();
        let waiting = std::thread::spawn(move || {
            access_at(&path, Duration::from_secs(5)).map(|_| ())
        });
        std::thread::sleep(Duration::from_millis(200));
        assert!(!waiting.is_finished(), "the lease waits for a running restore");
        drop(restore);
        waiting.join().unwrap().unwrap();
        assert!(access_at(&home.0, Duration::ZERO).is_ok());
    }

    #[test]
    fn private_journal_lifecycle_matches_the_sftp_recovery_flow() {
        let home = Home::new();
        let root = Dir::home(&home.0).unwrap().ensure("sftp-recovery").unwrap();
        root.private().unwrap();
        let id = "00000000-0000-4000-8000-000000000000";
        root.mkdir(id).unwrap();
        let dir = root.dir(id).unwrap();
        dir.private().unwrap();
        dir.lock(true).unwrap();

        // A second journal instance cannot take the same exclusive lock.
        let contender = root.dir(id).unwrap();
        assert!(contender.lock(true).is_err());
        drop(contender);

        dir.write("next", b"receipt", 0o600).unwrap();
        dir.replace_private("next", "receipt").unwrap();
        let mut stored = Vec::new();
        dir.file("receipt").unwrap().read_to_end(&mut stored).unwrap();
        assert_eq!(stored, b"receipt");

        // `Journal::retire` releases the byte-range lock before deleting the
        // lock file; the directory can only be removed after both are gone.
        dir.unlock();
        for name in ["next", "receipt", "lock"] {
            dir.discard(name, false).unwrap();
        }
        assert!(dir.file("lock").is_err());
        drop(dir);
        root.discard(id, true).unwrap();
        assert!(!home.0.join("sftp-recovery").join(id).exists());
    }
}

/// Historical SSH-file import. The journal is durable and recovered under the
/// same exclusive access lease as restore itself.
pub(crate) fn restore(
    home: &Path,
    files: &[Input<'_>],
    versions: Option<&TargetVersions>,
    mut stop: impl FnMut(usize) -> bool,
) -> std::result::Result<bool, String> {
    (|| -> Result<bool> {
        let home_dir = Dir::home(home)?;
        let root = root_at(home)?;
        let lease = open_access(&root)?;
        let _lease = file::lock_exclusive(lease, GATE_WAIT).map_err(|failure| {
            if failure.kind() == io::ErrorKind::WouldBlock {
                error(RESTORE_BUSY)
            } else {
                failure
            }
        })?;
        root.lock(true)?;
        recover_locked(&home_dir, &root)?;

        let mut conflicts = Vec::new();
        let mut captured: BTreeMap<String, (Option<Stamp>, Option<Zeroizing<Vec<u8>>>)> =
            BTreeMap::new();
        for f in files {
            let (version, blocked) =
                super::target_state(home, &f.path).map_err(error)?;
            if let Some(reason) = blocked {
                return Err(error(format!("{}: {reason}", f.path)));
            }
            if let Some(preview) = versions {
                require(
                    preview.get(&f.path) == Some(&version),
                    "Целевой файл изменился после предпросмотра",
                )?;
            }
            if version.is_some() && !f.overwrite {
                conflicts.push(f.path.as_str());
            }
            let (parent_id, old) = match home_dir.parent(&f.path, false) {
                Ok((dir, name)) => {
                    let id = dir.id()?;
                    let captured_old = dir.capture_optional_full(&name)?;
                    match (&captured_old, &version) {
                        (Some((stamp, _)), Some(file_version)) => require(
                            stamp.version == *file_version,
                            "Целевой файл изменился после предпросмотра",
                        )?,
                        (None, None) => {}
                        _ => return Err(error("Целевой файл изменился после предпросмотра")),
                    }
                    (Some(id), captured_old)
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => (None, None),
                Err(error) => return Err(error),
            };
            let (stamp, data) = match old {
                Some((stamp, data)) => (Some(stamp), Some(data)),
                None => (None, None),
            };
            captured.insert(f.path.clone(), (stamp, data));
            let _ = parent_id;
        }
        if !conflicts.is_empty() {
            return Err(error(format!(
                "Требуется подтверждение перезаписи: {}",
                conflicts.join(", ")
            )));
        }

        let key = journal::key(true)?;
        let mut journal = journal::Journal {
            id: uuid::Uuid::new_v4().to_string(),
            state: journal::State::Prepared,
            files: Vec::new(),
            done: 0,
            intent: false,
            reason: None,
        };
        let mut originals = Vec::new();
        let mut total = 0usize;
        for f in files {
            let (stamp, data) = captured.remove(&f.path).unwrap_or((None, None));
            total += data.as_ref().map_or(0, |bytes| bytes.len());
            require(
                total <= super::MAX_PLAIN,
                "Original files exceed restore journal limit",
            )?;
            let parent = match home_dir.parent(&f.path, false) {
                Ok((dir, _)) => Some(dir.id()?),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            };
            originals.push(data);
            journal.files.push(journal::Entry {
                path: f.path.clone(),
                original: stamp,
                incoming: None,
                mode: f.mode,
                new_digest: Sha256::digest(f.bytes).into(),
                parent,
            });
        }
        save_journal(&journal, &root, &key)?;

        let apply = (|| -> Result<()> {
            if let Err(error) = root.mkdir(&journal.id) {
                if error.kind() == io::ErrorKind::AlreadyExists {
                    return Err(conflict(
                        &mut journal,
                        &root,
                        &key,
                        "Restore staging name already exists".into(),
                    ));
                }
                return Err(error);
            }
            let stage = root.dir(&journal.id)?;
            stage.private()?;
            for (i, (f, data)) in files.iter().zip(originals).enumerate() {
                if let Some(data) = data {
                    stage.write(
                        &format!("original-{i}"),
                        &journal::sealed(&key, &journal.snapshot_aad(i), &data)?,
                        0o600,
                    )?;
                }
                let slot = stage_file(i);
                stage.write(&slot, f.bytes, f.mode)?;
                let incoming = stage
                    .capture_optional(&slot)?
                    .ok_or_else(|| error("Restore staging file is missing"))?;
                require(
                    incoming.digest == journal.files[i].new_digest,
                    "Unexpected staged contents",
                )?;
                journal.files[i].incoming = Some(incoming);
            }
            journal.state = journal::State::Applying;
            save_journal(&journal, &root, &key)?;

            for i in 0..files.len() {
                require(!stop(i), "Restore interrupted")?;
                let path = journal.files[i].path.clone();
                let original = journal.files[i].original.clone();
                let incoming = journal
                    .files[i]
                    .incoming
                    .clone()
                    .ok_or_else(|| error("Restore journal has no incoming stamp"))?;
                let (dir, name) = home_dir.parent(&path, true)?;
                let id = dir.id()?;
                require(
                    journal.files[i].parent.is_none_or(|parent| parent == id),
                    "Restore destination directory changed",
                )?;
                if journal.files[i].parent.is_none() {
                    journal.files[i].parent = Some(id);
                }
                let current = dir.capture_optional(&name)?;
                require(
                    current == original,
                    "Целевой файл изменился после предпросмотра",
                )?;
                journal.intent = true;
                save_journal(&journal, &root, &key)?;

                let slot = stage_file(i);
                let displaced = displaced_file(i);
                if original.is_some() {
                    dir.move_entry(&name, &stage, &displaced).map_err(|failure| {
                        error(format!("Concurrent replacement: {path}: {failure}"))
                    })?;
                    let idle_and_same = stage
                        .quiesce_any(&displaced)
                        .and_then(|_| stage.capture_optional(&displaced))
                        .map(|held| matches(&original, &held));
                    if !matches!(idle_and_same, Ok(true)) {
                        // Put the displaced object back only if the public name
                        // is still free; otherwise conflict preserves both.
                        let public_free = dir.capture_optional(&name)?.is_none();
                        if public_free {
                            let _ = stage.move_entry(&displaced, &dir, &name);
                        }
                        return Err(error(format!("Concurrent replacement: {path}")));
                    }
                    stage
                        .move_entry(&slot, &dir, &name)
                        .map_err(|failure| {
                            error(format!("Concurrent publication: {path}: {failure}"))
                        })?;
                } else {
                    stage
                        .move_entry(&slot, &dir, &name)
                        .map_err(|failure| {
                            error(format!("Concurrent publication: {path}: {failure}"))
                        })?;
                }
                #[cfg(test)]
                if i == 0 {
                    crash_tests::cut("published");
                }

                let live = dir.capture_optional(&name)?;
                let held = if original.is_some() {
                    stage.capture_optional(&displaced)?
                } else {
                    None
                };
                require(
                    stage.capture_optional(&slot)?.is_none(),
                    "Restore staging slot was not consumed",
                )?;
                require(
                    matches(&Some(incoming), &live),
                    "Concurrent publication",
                )?;
                require(
                    matches(&original, &held),
                    "Concurrent replacement",
                )?;
                journal.done = i + 1;
                journal.intent = false;
                save_journal(&journal, &root, &key)?;
            }
            for i in 0..files.len() {
                let entry = &journal.files[i];
                let (_, live) = live_stamp(&home_dir, &entry.path)?;
                require(
                    matches(&entry.incoming, &live),
                    "File changed before commit",
                )?;
                let held = stage.capture_optional(&displaced_file(i))?;
                if entry.original.is_some() {
                    require(
                        matches(&entry.original, &held),
                        "File changed before commit",
                    )?;
                } else {
                    require(held.is_none(), "Unexpected restore slot")?;
                }
            }
            require(!stop(files.len()), "Restore interrupted")?;
            journal.state = journal::State::Committed;
            save_journal(&journal, &root, &key)
        })();

        if let Err(cause) = apply {
            let mut disk = journal::Journal::load(&root, &key)?;
            root.sync()?;
            if disk.state == journal::State::Committed {
                let cleanup = cleanup_journal(&disk, &root);
                if let Err(error) = cleanup {
                    eprintln!("Fernruf: restore committed, cleanup pending: {error}");
                    return Ok(true);
                }
                return Ok(false);
            }
            if disk.state != journal::State::Conflict {
                if let Err(recovery) = recover_journal(&mut disk, &home_dir, &root, &key) {
                    return Err(error(format!("{cause}. {recovery}")));
                }
                return Err(error(format!("{cause}. Изменения откатаны")));
            }
            return Err(error(format!("{cause}. {}", conflict_error(&disk))));
        }
        #[cfg(test)]
        crash_tests::cut("committed");
        match cleanup_journal(&journal, &root) {
            Ok(()) => Ok(false),
            Err(error) => {
                eprintln!("Fernruf: restore committed, cleanup pending: {error}");
                Ok(true)
            }
        }
    })()
    .map_err(|error| error.to_string())
}

/// Explicit reconciliation. A conflict never enables SSH by itself. Keep both
/// the encrypted journal and the private inodes until every rollback step has
/// verified its recorded stamps.
#[tauri::command]
pub(crate) async fn backup_reconcile(app: tauri::AppHandle) -> std::result::Result<(), String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let lock = app.state::<crate::applock::AppLock>();
        let epoch = lock
            .with_unlocked_epoch(Ok)
            .map_err(|error: String| error)?;
        let path = super::home()?;
        let home = Dir::home(&path).map_err(|error| error.to_string())?;
        let Some(root) = optional_dir(&home, ROOT).map_err(|error| error.to_string())? else {
            return Ok(());
        };
        root.private().map_err(|error| error.to_string())?;
        let lease = open_access(&root).map_err(|error| error.to_string())?;
        let _lease = file::lock_exclusive(lease, GATE_WAIT).map_err(|error| {
            if error.kind() == io::ErrorKind::WouldBlock {
                RESTORE_BUSY.to_owned()
            } else {
                error.to_string()
            }
        })?;
        root.lock(true).map_err(|error| error.to_string())?;
        if !journal_present(&root).map_err(|error| error.to_string())? {
            return Ok(());
        }
        let key = journal::key(false).map_err(|error| error.to_string())?;
        let mut journal = journal::Journal::load(&root, &key)
            .map_err(|error| error.to_string())?;
        let authorize = || -> std::result::Result<(), String> {
            lock.with_unlocked_epoch(|current| {
                if current != epoch {
                    return Err("Приложение заблокировано".into());
                }
                Ok(())
            })
        };
        authorize()?;
        if journal.state == journal::State::Conflict {
            reconcile(&home, &root, &key).map_err(|error| error.to_string())?;
        } else {
            recover_journal(&mut journal, &home, &root, &key)
                .map_err(|error| error.to_string())?;
        }
        authorize()?;
        Ok(())
    })
    .await
    .map_err(|error| error.to_string())?
}
