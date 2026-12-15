//! Windows side of the restore gate and the private directory API used by the
//! SFTP recovery journal.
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
//! The journal exchange itself is Unix-only; Windows restore import stays
//! staged with a version recheck before commit. The private lock is the lease
//! of every SSH operation: shared for them, exclusive for a restore.

use super::home;
use crate::platform::windows::file;
use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

pub(crate) struct Access {
    _lock: File,
}

/// How long an operation waits for an exclusive holder, such as a restore that
/// is publishing files, before it is told to try again.
const GATE_WAIT: Duration = Duration::from_secs(5);

/// Reported instead of a system error while another holder keeps the gate.
pub(crate) const BUSY: &str =
    "Fernruf восстанавливает SSH config из резервной копии. Повторите попытку.";

pub(crate) fn access() -> Result<Access, String> {
    access_at(&home()?, GATE_WAIT)
}

/// The lease of one Fernruf operation, the counterpart of the Unix `LOCK_SH`
/// on the restore root. It is shared on purpose. An operation takes it nested:
/// `ssh_host_test` holds it while each of its probes takes it again, and
/// `run_in` holds it while its command does. The probes of the dashboard also
/// run next to a connection the user starts. An exclusive lock, which a
/// restore takes to publish files, excludes every lease.
pub(crate) fn access_at(home: &Path, wait: Duration) -> Result<Access, String> {
    let root = home.join(".fernruf-restore-v1");
    match file::create_private_dir(&root) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.to_string()),
    }
    let lock = file::private_file(&root.join("access"), true).map_err(|e| e.to_string())?;
    let lock = file::lock_shared(lock, wait).map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            BUSY.to_owned()
        } else {
            error.to_string()
        }
    })?;
    Ok(Access { _lock: lock })
}

pub(crate) fn pending() -> Result<bool, String> {
    Ok(false)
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
    pub(crate) fn home(path: &Path) -> io::Result<Self> {
        Ok(Self {
            path: path.to_path_buf(),
            handle: file::open_directory(path)?,
            lock: Mutex::new(None),
        })
    }

    fn child(&self, name: &str) -> io::Result<PathBuf> {
        if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
            return Err(io::Error::other("Invalid restore component"));
        }
        Ok(self.path.join(name))
    }

    pub(crate) fn dir(&self, name: &str) -> io::Result<Self> {
        let path = self.child(name)?;
        Ok(Self {
            handle: file::open_directory(&path)?,
            path,
            lock: Mutex::new(None),
        })
    }

    pub(crate) fn mkdir(&self, name: &str) -> io::Result<()> {
        file::create_private_dir(&self.child(name)?)
    }

    pub(crate) fn ensure(&self, name: &str) -> io::Result<Self> {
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

    pub(crate) fn private(&self) -> io::Result<()> {
        file::verify_private_dir(&self.handle)
    }

    /// Takes the journal's exclusive byte-range lock.
    ///
    /// Win32 cannot `flock` a directory handle, so the lock lives in a private
    /// `lock` file inside the directory. The directory handle still pins the
    /// name, and `retire` removes the lock file before the directory itself.
    pub(crate) fn lock(&self, exclusive: bool) -> io::Result<()> {
        if !exclusive {
            return Err(io::Error::other("Shared directory locks are unsupported"));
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
    pub(crate) fn id(&self) -> io::Result<(u64, u64)> {
        file::file_identity(&self.handle)
    }

    /// Proves that the displaced private file has no open handles left.
    ///
    /// Darwin asks the kernel with `AT_NODELETEBUSY`; Win32 answers the same
    /// question with an empty share mode. [`file::probe_exclusive`] opens the
    /// private file and closes it again; any other handle makes the open fail
    /// with a sharing violation, reported as [`io::ErrorKind::WouldBlock`].
    /// [`Self::file`] has already re-verified the private DACL and one link.
    pub(crate) fn quiesce(&self, slot: &str) -> io::Result<()> {
        drop(self.file(slot)?);
        file::probe_exclusive(&self.child(slot)?)
    }

    /// Moves a private file to another pinned directory without replacing a
    /// public entry. The existence check and the directory-entry move are one
    /// kernel operation (`MoveFileExW` without `MOVEFILE_REPLACE_EXISTING`).
    pub(crate) fn move_entry(&self, from: &str, dest: &Self, to: &str) -> io::Result<()> {
        let from = self.child(from)?;
        let to = dest.child(to)?;
        let metadata = fs::symlink_metadata(&from)?;
        if !metadata.is_file() || file::is_reparse_point(&from)? {
            return Err(io::Error::other("Restore requires a regular file"));
        }
        match fs::symlink_metadata(&to) {
            Ok(_) => return Err(io::Error::from(io::ErrorKind::AlreadyExists)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        file::replace_exclusive(&from, &to)
    }

    pub(crate) fn file(&self, name: &str) -> io::Result<File> {
        let file = file::private_file(&self.child(name)?, false)?;
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("Restore requires a regular file"));
        }
        Ok(file)
    }

    pub(crate) fn write(&self, name: &str, bytes: &[u8], _mode: u32) -> io::Result<()> {
        let mut file = file::private_file_new(&self.child(name)?)?;
        file.write_all(bytes)?;
        file.sync_all()
    }

    pub(crate) fn replace_private(&self, from: &str, to: &str) -> io::Result<()> {
        let from = self.child(from)?;
        let to = self.child(to)?;
        match file::is_reparse_point(&to) {
            Ok(true) => return Err(io::Error::other("Restore destination is a reparse point")),
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        file::replace_file(&from, &to)
    }

    pub(crate) fn publish(&self, from: &str, to: &str) -> io::Result<()> {
        let from = self.child(from)?;
        let to = self.child(to)?;
        match fs::symlink_metadata(&from) {
            Ok(metadata) if metadata.is_dir() => {}
            _ => return Err(io::Error::other("Restore journal is missing")),
        }
        if file::is_reparse_point(&from)? {
            return Err(io::Error::other("Restore journal is a reparse point"));
        }
        file::replace_exclusive(&from, &to)
    }

    pub(crate) fn discard(&self, name: &str, dir: bool) -> io::Result<()> {
        let path = self.child(name)?;
        match fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if file::is_reparse_point(&path)? {
                    return Err(io::Error::other("Refusing to discard a reparse point"));
                }
                if metadata.is_dir() != dir {
                    return Err(io::Error::other("Restore entry has an unexpected type"));
                }
                if dir {
                    fs::remove_dir(&path)
                } else {
                    fs::remove_file(&path)
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// Windows restores are staged and rolled back inside one call, so no journal
/// survives a restart. The command still exists for the shared settings UI and
/// only verifies that the private change lock can be taken.
#[tauri::command]
pub(crate) async fn backup_reconcile(app: tauri::AppHandle) -> Result<(), String> {
    use tauri::Manager;
    let lock = app.state::<crate::applock::AppLock>();
    lock.with_unlocked_epoch(|_| Ok(()))?;
    access().map(|_| ())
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
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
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
