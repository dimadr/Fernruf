//! Historical SSH-file imports. All public namespace changes are no-clobber moves
//! or exchanges with a private name. Never unlink or overwrite a public inode by name.
mod fs;
#[cfg(target_os = "linux")]
pub(crate) use fs::RETAINED;
pub(crate) use fs::Dir;
mod journal;
use self::fs::{Result, Stamp, capture, capture_file, error, optional, stamp};
use self::journal::{Entry, HEAD, Journal, Key, State};
use super::{FileVersion, MAX_PLAIN, TargetVersions};
use sha2::{Digest, Sha256};
use std::path::Path;
use uuid::Uuid;

const ROOT: &str = ".fernruf-restore-v1";

#[cfg(target_os = "linux")]
pub(crate) fn init_linux_signals() -> std::result::Result<(), String> {
    fs::ensure_sigio_handler().map_err(|e| e.to_string())
}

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
fn probe(home: &Dir, path: &str) -> Result<(Option<FileVersion>, Option<String>)> {
    use nix::libc::{ELOOP, ENOTDIR};
    let (parent, name) = match optional(home.parent(path, false)) {
        Ok(Some(pair)) => pair,
        Ok(None) => return Ok((None, None)),
        Err(e) if matches!(e.raw_os_error(), Some(ELOOP | ENOTDIR)) => {
            return Ok((
                None,
                Some("Символическая ссылка или недопустимый каталог в пути".into()),
            ));
        }
        Err(e) => return Err(e),
    };
    match optional(parent.file(&name)) {
        Ok(Some(file)) => Ok((Some(FileVersion::from(&file.metadata()?)), None)),
        Ok(None) => Ok((None, None)),
        Err(e) if e.raw_os_error() == Some(ELOOP) => {
            Ok((None, Some("Целевой файл — символическая ссылка".into())))
        }
        Err(e) => Ok((None, Some(e.to_string()))),
    }
}
pub(super) fn preview_target(
    home: &Path,
    path: &str,
) -> std::result::Result<(Option<FileVersion>, Option<String>), String> {
    Dir::home(home)
        .and_then(|dir| probe(&dir, path))
        .map_err(|e| e.to_string())
}
fn store(home: &Dir) -> Result<Dir> {
    let dir = home.ensure(ROOT)?;
    dir.private()?;
    Ok(dir)
}
fn matches(expected: &Option<Stamp>, actual: &Option<Stamp>) -> bool {
    match (expected, actual) {
        (Some(a), Some(b)) => a.matches(b),
        (None, None) => true,
        _ => false,
    }
}
fn require(ok: bool, message: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(error(message)) }
}
fn target(home: &Dir, e: &Entry) -> Result<(Dir, String)> {
    let (parent, name) = home.parent(&e.path, false)?;
    require(
        Some(parent.id()?) == e.parent,
        "Restore destination directory changed",
    )?;
    Ok((parent, name))
}
fn stage_file(i: usize) -> String {
    format!("file-{i}")
}
fn inspect(home: &Dir, stage: &Dir, e: &Entry, i: usize) -> Result<(Option<Stamp>, Option<Stamp>)> {
    let (dir, name) = target(home, e)?;
    Ok((stamp(&dir, &name)?, stamp(stage, &stage_file(i))?))
}

impl Journal {
    fn conflict(&mut self, root: &Dir, key: &Key, why: String) -> std::io::Error {
        self.state = State::Conflict;
        self.reason = Some(why.clone());
        if let Err(e) = self.save(root, key) {
            return error(format!(
                "Restore stopped: {why}. Could not save CONFLICT: {e}"
            ));
        }
        error(format!(
            "Restore conflict ({}): {why}. Journal and displaced files retained.",
            self.id
        ))
    }
    fn cleanup(&mut self, root: &Dir, key: &Key) -> Result<()> {
        if let Some(stage) = optional(root.dir(&self.id))? {
            stage.private()?;
            for i in 0..self.files.len() {
                let name = stage_file(i);
                // After a commit a displaced inode may still have an external open writer.
                // Recheck immediately before cleanup, and preserve unexpected contents.
                let expected = if self.state == State::Committed {
                    &self.files[i].original
                } else {
                    &self.files[i].incoming
                };
                #[cfg(target_os = "linux")]
                if let Some(stamp) = expected {
                    stage.restore_cleared_mode(&name, stamp.version.mode,
                        (stamp.version.device, stamp.version.inode))?;
                }
                if let Some(guard) = stage.quiesce_lock(&name, &format!("busy-{i}"))? {
                    let actual = capture_file(guard.file())?.0;
                    if !matches(expected, &Some(actual)) {
                        return Err(self.conflict(
                            root,
                            key,
                            format!("Unexpected private file for {}", self.files[i].path),
                        ));
                    }
                    #[cfg(target_os = "linux")]
                    let pending = guard.reserve(root, &self.files[i].path)?;
                    guard.retire(#[cfg(target_os = "linux")] pending)?;
                }
            }
            // Keep every encrypted original until all displaced inodes have been checked.
            for i in 0..self.files.len() {
                stage.discard(&format!("original-{i}"), false)?;
            }
            root.discard(&self.id, true)?;
        }
        root.discard("journal.next", false)?;
        root.discard(HEAD, false)
    }
    fn rollback_one(&self, home: &Dir, stage: &Dir, i: usize) -> Result<()> {
        let e = &self.files[i];
        let (dir, name) = target(home, e)?;
        let slot = stage_file(i);
        let (live, held) = inspect(home, stage, e, i)?;
        if matches(&e.original, &live) && matches(&e.incoming, &held) {
            // No publication, or a previous rollback reached the filesystem first.
            dir.sync()?;
            return stage.sync();
        }
        require(
            matches(&e.incoming, &live) && matches(&e.original, &held),
            "Public or displaced file differs from both recorded states",
        )?;
        if e.original.is_some() {
            stage.publish(&slot, &dir, &name, true)?;
        } else {
            // Capture first. If another writer won, the actual inode is recoverable.
            dir.publish(&name, stage, &slot, false)?;
        }
        let (live, held) = inspect(home, stage, e, i)?;
        if !matches(&e.incoming, &held) {
            // Return the captured external file if possible. Exchange retains any
            // object that appeared after inspection; no overwrite/unlink fallback.
            if live.is_none() {
                stage.publish(&slot, &dir, &name, false)?;
            } else if e.original.is_some() && matches(&e.original, &live) {
                stage.publish(&slot, &dir, &name, true)?;
            }
            return Err(error("An external writer raced with rollback"));
        }
        require(matches(&e.original, &live), "Restored destination changed")
    }
    fn recover(&mut self, home: &Dir, root: &Dir, key: &Key) -> Result<()> {
        match self.state {
            State::Conflict => {
                return Err(error(format!(
                    "Restore conflict ({}): {}. Open Settings → Backup → Recover SSH files.",
                    self.id,
                    self.reason.as_deref().unwrap_or("manual recovery required")
                )));
            }
            State::Committed | State::RolledBack => return self.cleanup(root, key),
            State::Prepared => {
                // Publication is forbidden until APPLYING is durable. Preparation
                // may have stopped mid-write; every slot here was privately created.
                if let Some(stage) = optional(root.dir(&self.id))? {
                    stage.private()?;
                    for i in 0..self.files.len() {
                        stage.discard(&format!("busy-{i}"), false)?;
                        stage.discard(&stage_file(i), false)?;
                    }
                }
            }
            State::Applying | State::RollingBack => {
                let stage = root.dir(&self.id)?;
                stage.private()?;
                // Authenticate recovery material before the first rollback mutation.
                for i in 0..self.files.len() {
                    self.check_snapshot(&stage, i, key)?;
                }
                self.state = State::RollingBack;
                self.save(root, key)?;
                while self.done != 0 || self.intent {
                    let i = if self.intent {
                        self.done
                    } else {
                        self.done - 1
                    };
                    if let Err(e) = self.rollback_one(home, &stage, i) {
                        return Err(self.conflict(
                            root,
                            key,
                            format!("{}: {e}", self.files[i].path),
                        ));
                    }
                    self.intent = false;
                    self.done = i;
                    self.save(root, key)?;
                }
            }
        }
        self.state = State::RolledBack;
        self.save(root, key)?;
        self.cleanup(root, key)
    }
}
// Explicit reconciliation. A conflict never enables SSH by itself. Keep both
// the encrypted journal and the private inodes for inspection, even on success.
fn reconcile(home: &Dir, root: &Dir, key: &Key) -> Result<()> {
    let journal = Journal::load(root, key)?;
    require(
        journal.state == State::Conflict,
        "Restore is not in conflict",
    )?;
    let stage = root.dir(&journal.id)?;
    stage.private()?;
    let live_stamp = |entry: &Entry| -> Result<Option<Stamp>> {
        let Some((parent, name)) = optional(home.parent(&entry.path, false))? else {
            require(
                entry.parent.is_none(),
                "Restore destination directory is missing",
            )?;
            return Ok(None);
        };
        require(
            entry.parent.is_none_or(|id| parent.id().ok() == Some(id)),
            "Restore destination directory changed",
        )?;
        stamp(&parent, &name)
    };
    let complete = |incoming: bool| -> Result<bool> {
        for entry in &journal.files {
            let expected = if incoming {
                &entry.incoming
            } else {
                &entry.original
            };
            if incoming && expected.is_none() || !matches(expected, &live_stamp(entry)?) {
                return Ok(false);
            }
        }
        Ok(true)
    };
    if !complete(true)? {
        for (i, entry) in journal.files.iter().enumerate().rev() {
            let live = live_stamp(entry)?;
            if matches(&entry.original, &live) {
                continue;
            }
            let (parent, name) = target(home, entry)?;
            let slot = stage_file(i);
            let held = stamp(&stage, &slot)?;
            if !matches(&entry.original, &held)
                || live.is_some() && !matches(&entry.incoming, &live)
            {
                return Err(error(format!(
                    "SSH remains blocked. Preserve external edits at {} separately. Restore the recorded original inode or leave its name free if the original is in {}/{}/{}. Then retry in Settings.",
                    entry.path, ROOT, journal.id, slot
                )));
            }
            if live.is_none() {
                stage.publish(&slot, &parent, &name, false)?;
            } else {
                journal.rollback_one(home, &stage, i)?;
            }
        }
        require(complete(false)?, "Original SSH files could not be verified")?;
    }
    root.publish(HEAD, root, &format!("resolved-{}", journal.id), false)
}

#[tauri::command]
pub(crate) async fn backup_reconcile(app: tauri::AppHandle) -> std::result::Result<(), String> {
    use tauri::Manager;
    tauri::async_runtime::spawn_blocking(move || {
        let lock = app.state::<crate::applock::AppLock>();
        let epoch = lock.with_unlocked_epoch(Ok)?;
        let path = super::home()?;
        let home = Dir::home(&path).map_err(|e| e.to_string())?;
        let Some(root) = optional(home.dir(ROOT)).map_err(|e| e.to_string())? else {
            return Ok(());
        };
        root.private()
            .and_then(|_| root.lock(true))
            .map_err(|e| e.to_string())?;
        if optional(root.file(HEAD))
            .map_err(|e| e.to_string())?
            .is_none()
        {
            return Ok(());
        }
        let key = journal::key(false).map_err(|e| e.to_string())?;
        let mut journal = Journal::load(&root, &key).map_err(|e| e.to_string())?;
        // The exclusive directory lease owns completion once admitted. Never
        // hold the App Lock mutex over hashing, journal writes or fsync.
        let authorize = || {
            lock.with_unlocked_epoch(|current| {
                if current != epoch {
                    return Err("Приложение заблокировано".into());
                }
                Ok(())
            })
        };
        authorize()?;
        if journal.state == State::Conflict {
            reconcile(&home, &root, &key)
        } else {
            journal.recover(&home, &root, &key)
        }
        .map_err(|e| e.to_string())?;
        authorize()
    })
    .await
    .map_err(|e| e.to_string())?
}
fn recover_locked(home: &Dir, root: &Dir) -> Result<()> {
    if optional(root.file(HEAD))?.is_some() {
        let key = journal::key(false)?;
        let mut j = Journal::load(root, &key)?;
        // A prior directory fsync may have failed after renaming this head.
        root.sync()?;
        j.recover(home, root, &key)?;
    } else {
        root.discard("journal.next", false)?;
    }
    Ok(())
}
// The shared lease spans an entire Fernruf operation; external writers never
// participate in this lock. The private root itself is stable and never removed.
pub(crate) struct Access {
    _dir: Dir,
}
pub(crate) fn access() -> std::result::Result<Access, String> {
    access_at(super::home()?)
}
pub(crate) fn access_at(home: std::path::PathBuf) -> std::result::Result<Access, String> {
    (|| -> Result<Access> {
        let home = Dir::home(&home)?;
        let root = store(&home)?;
        loop {
            root.lock(false)?;
            if optional(root.file(HEAD))?.is_none() {
                return Ok(Access { _dir: root });
            }
            root.lock(true)?;
            recover_locked(&home, &root)?;
        }
    })()
    .map_err(|e| e.to_string())
}
pub(crate) fn pending() -> std::result::Result<bool, String> {
    let path = super::home()?;
    (|| -> Result<bool> {
        let home = Dir::home(&path)?;
        let Some(root) = optional(home.dir(ROOT))? else {
            return Ok(false);
        };
        root.private()?;
        Ok(optional(root.file(HEAD))?.is_some())
    })()
    .map_err(|e| e.to_string())
}

pub(super) fn restore(
    home: &Path,
    files: &[Input<'_>],
    versions: Option<&TargetVersions>,
    mut stop: impl FnMut(usize) -> bool,
) -> std::result::Result<bool, String> {
    // Ok(true) means committed with recovery still pending. Never replay the import.
    (|| -> Result<bool> {
        let home = Dir::home(home)?;
        let root = store(&home)?;
        root.lock(true)?;
        recover_locked(&home, &root)?;
        let mut conflicts = Vec::new();
        for f in files {
            let (existing, blocked) = probe(&home, &f.path)?;
            if let Some(reason) = blocked {
                return Err(error(format!("{}: {reason}", f.path)));
            }
            if existing.is_some() && !f.overwrite {
                conflicts.push(f.path.as_str());
            }
        }
        if !conflicts.is_empty() {
            return Err(error(format!(
                "Требуется подтверждение перезаписи: {}",
                conflicts.join(", ")
            )));
        }
        let key = journal::key(true)?;
        let mut j = Journal {
            id: Uuid::new_v4().to_string(),
            state: State::Prepared,
            files: Vec::new(),
            done: 0,
            intent: false,
            reason: None,
        };
        let mut originals = Vec::new();
        let mut total = 0usize;
        for f in files {
            let parent = optional(home.parent(&f.path, false))?;
            let old = match &parent {
                Some((dir, name)) => optional(capture(dir, name))?,
                None => None,
            };
            let version = old.as_ref().map(|(s, _)| s.version);
            if let Some(preview) = versions {
                require(
                    preview.get(&f.path) == Some(&version),
                    "Целевой файл изменился после предпросмотра",
                )?;
            }
            require(
                f.overwrite || old.is_none(),
                "Требуется подтверждение перезаписи",
            )?;
            let (original, data) = old.unzip();
            total += data.as_ref().map_or(0, |v| v.len());
            require(
                total <= MAX_PLAIN,
                "Original files exceed restore journal limit",
            )?;
            originals.push(data);
            j.files.push(Entry {
                path: f.path.clone(),
                original,
                incoming: None,
                mode: f.mode,
                new_digest: Sha256::digest(f.bytes).into(),
                parent: parent.map(|(p, _)| p.id()).transpose()?,
            });
        }
        j.save(&root, &key)?;
        let apply = (|| -> Result<()> {
            if let Err(e) = root.mkdir(&j.id) {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    return Err(j.conflict(
                        &root,
                        &key,
                        "Restore staging name already exists".into(),
                    ));
                }
                return Err(e);
            }
            let stage = root.dir(&j.id)?;
            stage.private()?;
            for (i, (f, data)) in files.iter().zip(originals).enumerate() {
                if let Some(data) = data {
                    stage.write(
                        &format!("original-{i}"),
                        &journal::sealed(&key, &j.snapshot_aad(i), &data)?,
                        0o600,
                    )?;
                }
                let slot = stage_file(i);
                stage.write(&slot, f.bytes, f.mode)?;
                // Check kernel/filesystem support before any SSH target can change.
                if i == 0 {
                    stage.quiesce(&slot, &format!("busy-{i}"))?;
                }
                let incoming = capture(&stage, &slot)?.0;
                require(
                    incoming.digest == j.files[i].new_digest && incoming.version.mode == f.mode,
                    "Unexpected staged contents or mode",
                )?;
                j.files[i].incoming = Some(incoming);
            }
            j.state = State::Applying;
            j.save(&root, &key)?;
            for i in 0..files.len() {
                require(!stop(i), "Restore interrupted")?;
                let e = &mut j.files[i];
                let (dir, name) = home.parent(&e.path, true)?;
                let id = dir.id()?;
                require(
                    e.parent.is_none_or(|p| p == id),
                    "Restore destination directory changed",
                )?;
                e.parent = Some(id);
                let current = stamp(&dir, &name)?;
                require(
                    current == e.original,
                    "Целевой файл изменился после предпросмотра",
                )?;
                let exchange = e.original.is_some();
                j.intent = true;
                j.save(&root, &key)?;
                let slot = stage_file(i);
                stage.publish(&slot, &dir, &name, exchange)?;
                #[cfg(test)]
                if i == 1 {
                    crash_tests::cut("published");
                }
                let e = &j.files[i];
                let (live, held) = inspect(&home, &stage, e, i)?;
                if !matches(&e.original, &held) && exchange && matches(&e.incoming, &live) {
                    // Put back the actual displaced object, retaining both sides of any further race.
                    stage.publish(&slot, &dir, &name, true)?;
                    return Err(j.conflict(
                        &root,
                        &key,
                        format!("Concurrent replacement: {}", e.path),
                    ));
                }
                require(
                    matches(&e.original, &held) && matches(&e.incoming, &live),
                    "Concurrent publication",
                )?;
                j.done = i + 1;
                j.intent = false;
                j.save(&root, &key)?;
            }
            for (i, e) in j.files.iter().enumerate() {
                let (live, held) = inspect(&home, &stage, e, i)?;
                require(
                    matches(&e.incoming, &live) && matches(&e.original, &held),
                    "File changed before commit",
                )?;
            }
            require(!stop(files.len()), "Restore interrupted")?;
            j.state = State::Committed;
            j.save(&root, &key)
        })();
        if let Err(cause) = apply {
            // In-memory progress may be ahead of the durable head. A commit
            // rename may also have succeeded even if its directory sync failed.
            let mut disk = Journal::load(&root, &key)?;
            root.sync()?;
            let committed = disk.state == State::Committed;
            if committed {
                return Ok(disk.recover(&home, &root, &key).is_err());
            }
            disk.recover(&home, &root, &key)?;
            return Err(error(format!("{cause}. Изменения откатаны")));
        }
        #[cfg(test)]
        crash_tests::cut("committed");
        let cleanup = (|| -> Result<()> {
            #[cfg(test)]
            crate::astra_fault::check("committed")?;
            j.cleanup(&root, &key)
        })();
        if let Err(ref cause) = cleanup {
            eprintln!("Fernruf: restore committed, cleanup pending: {cause}");
        }
        Ok(cleanup.is_err())
    })()
    .map_err(|e| e.to_string())
}

#[cfg(test)]
mod crash_tests {
    use super::*;
    use std::{fs, os::unix::process::ExitStatusExt, process::Command};

    pub(super) fn cut(point: &str) {
        if std::env::var("FERNRUF_TEST_RESTORE_CUT").as_deref() == Ok(point) {
            unsafe {
                nix::libc::raise(nix::libc::SIGKILL);
            }
            panic!("SIGKILL failed");
        }
    }

    fn scenario(name: &str, point: &str, conflict: bool) {
        if let Some(path) = std::env::var_os("FERNRUF_TEST_RESTORE_CHILD") {
            let path = Path::new(&path);
            if let Some(qpoint) = std::env::var_os("FERNRUF_TEST_QUIESCE_CUT") {
                let _ = qpoint;
                let files =
                    ["a", "b"].map(|n| Input::new(format!(".ssh/{n}"), b"new", 0o600, true));
                restore(path, &files, None, |_| false).unwrap();
                panic!("process reached end without crash");
            }
            if std::env::var_os("FERNRUF_TEST_RESTORE_CUT").is_some() {
                let files =
                    ["a", "b"].map(|n| Input::new(format!(".ssh/{n}"), b"new", 0o600, true));
                restore(path, &files, None, |_| false).unwrap();
                panic!("process reached end without crash");
            }
            let home = Dir::home(path).unwrap();
            let root = store(&home).unwrap();
            root.lock(true).unwrap();
            if conflict {
                fs::write(path.join("editor"), b"external").unwrap();
                fs::rename(path.join("editor"), path.join(".ssh/b")).unwrap();
                assert!(recover_locked(&home, &root).is_err());
                let key = journal::key(false).unwrap();
                assert!(reconcile(&home, &root, &key).is_err());
                assert!(root.file(HEAD).is_ok());
                assert_eq!(fs::read(path.join(".ssh/b")).unwrap(), b"external");
                fs::rename(path.join(".ssh/b"), path.join("saved-external")).unwrap();
                reconcile(&home, &root, &key).unwrap();
                assert_eq!(fs::read(path.join("saved-external")).unwrap(), b"external");
            } else {
                recover_locked(&home, &root).unwrap();
            }
            assert!(optional(root.file(HEAD)).unwrap().is_none());
            return;
        }
        let path = std::env::temp_dir().join(format!("fernruf-crash-{}", Uuid::new_v4()));
        fs::create_dir_all(path.join(".ssh")).unwrap();
        for n in ["a", "b"] {
            fs::write(path.join(".ssh").join(n), b"old").unwrap();
        }
        let child = || {
            let mut cmd = Command::new(std::env::current_exe().unwrap());
            cmd.args([
                "--exact",
                &format!("backup::transaction::crash_tests::{name}"),
            ])
            .env("FERNRUF_TEST_RESTORE_CHILD", &path);
            cmd
        };
        let killed = child()
            .env("FERNRUF_TEST_RESTORE_CUT", point)
            .output()
            .unwrap();
        assert_eq!(
            killed.status.signal(),
            Some(nix::libc::SIGKILL),
            "{killed:?}"
        );
        let restarted = child().output().unwrap();
        assert!(restarted.status.success(), "{restarted:?}");
        for n in ["a", "b"] {
            assert_eq!(
                fs::read(path.join(".ssh").join(n)).unwrap(),
                if point == "committed" { b"new" } else { b"old" }
            );
        }
        fs::remove_dir_all(path).unwrap();
    }
    #[test]
    fn killed_in_cleanup_quiesce() {
        if let Some(path) = std::env::var_os("FERNRUF_TEST_RESTORE_CHILD") {
            if std::env::var_os("FERNRUF_TEST_QUIESCE_CUT").is_some() {
                let path = Path::new(&path);
                let files =
                    ["a", "b"].map(|n| Input::new(format!(".ssh/{n}"), b"new", 0o600, true));
                restore(path, &files, None, |_| false).unwrap();
                panic!("process reached end without crash");
            }
            let home = Dir::home(Path::new(&path)).unwrap();
            let root = store(&home).unwrap();
            root.lock(true).unwrap();
            recover_locked(&home, &root).unwrap();
            assert!(optional(root.file(HEAD)).unwrap().is_none());
            return;
        }
        for point in ["before-fchmod", "after-fchmod", "before-unlink", "after-unlink", "after-sync"] {
            let path = std::env::temp_dir().join(format!("fernruf-qcrash-{}", Uuid::new_v4()));
            fs::create_dir_all(path.join(".ssh")).unwrap();
            for n in ["a", "b"] {
                fs::write(path.join(".ssh").join(n), b"old").unwrap();
                fs::set_permissions(path.join(".ssh").join(n), std::os::unix::fs::PermissionsExt::from_mode(0o640)).unwrap();
            }
            let child = || {
                let mut cmd = Command::new(std::env::current_exe().unwrap());
                cmd.args([
                    "--exact",
                    "backup::transaction::crash_tests::killed_in_cleanup_quiesce",
                ]);
                cmd
            };
            let killed = child()
                .env("FERNRUF_TEST_RESTORE_CHILD", &path)
                .env("FERNRUF_TEST_QUIESCE_CUT", point)
                .output()
                .unwrap();
            assert_eq!(killed.status.signal(), Some(nix::libc::SIGKILL), "{point}: {killed:?}");
            let restarted = child()
                .env("FERNRUF_TEST_RESTORE_CHILD", &path)
                .output()
                .unwrap();
            assert!(restarted.status.success(), "{point}: {restarted:?}");
            for n in ["a", "b"] {
                assert_eq!(fs::read(path.join(".ssh").join(n)).unwrap(), b"new", "{point}");
            }
            let root = path.join(".fernruf-restore-v1");
            if root.exists() {
                #[cfg(not(target_os = "linux"))]
                assert_eq!(fs::read_dir(&root).unwrap().count(), 0, "{point}: leftover recovery files");
                #[cfg(target_os = "linux")]
                {
                    use std::os::unix::fs::{MetadataExt,PermissionsExt};
                    assert_eq!(fs::read_dir(&root).unwrap().count(), 1, "{point}: unexpected files");
                    let mut targets = Vec::new();
                    for entry in fs::read_dir(root.join(".fernruf-retained")).unwrap() {
                        let slot = entry.unwrap().path();
                        let receipt: serde_json::Value = serde_json::from_slice(
                            &fs::read(slot.join("manifest.json")).unwrap()).unwrap();
                        let original = slot.join("original");
                        if !original.exists() {
                            // SIGKILL before the atomic move can leave only a reservation.
                            assert!(matches!(point,"before-fchmod"|"after-fchmod"|"before-unlink"));
                            assert_eq!(fs::read_dir(slot).unwrap().count(),1);
                            continue;
                        }
                        let meta = fs::metadata(&original).unwrap();
                        assert_eq!(meta.ino(),receipt["inode"].as_u64().unwrap());
                        assert_eq!(meta.mode() & 0o7777,0);
                        assert_eq!(meta.nlink(),1);
                        fs::set_permissions(&original,fs::Permissions::from_mode(0o600)).unwrap();
                        assert_eq!(fs::read(original).unwrap(),b"old");
                        targets.push(receipt["target"].as_str().unwrap().to_owned());
                    }
                    targets.sort();
                    assert_eq!(targets,[".ssh/a",".ssh/b"],"{point}");
                }
            }
            fs::remove_dir_all(path).unwrap();
        }
    }
    #[test]
    fn killed_after_exchange() {
        scenario("killed_after_exchange", "published", false);
    }
    #[test]
    fn killed_after_commit() {
        scenario("killed_after_commit", "committed", false);
    }
    #[test]
    fn conflicting_editor_after_crash() {
        scenario("conflicting_editor_after_crash", "published", true);
    }
}

#[cfg(test)]
pub(crate) fn terminal_restore_fixture(home: &Path) -> std::result::Result<bool, String> {
    restore(
        home,
        &[Input::new(
            ".ssh/config".into(),
            b"Host isolated",
            0o600,
            true,
        )],
        None,
        |_| false,
    )
}

#[cfg(test)]
#[allow(dead_code)] // called only by the standalone WebView test binary
pub(crate) fn ipc_fixture(home: &Path) -> Result<()> {
    let home = Dir::home(home)?;
    let root = store(&home)?;
    let ssh = home.ensure(".ssh")?;
    ssh.write("config", b"Host fixture.invalid", 0o600)?;
    let stamp = capture(&ssh, "config")?.0;
    let id = Uuid::new_v4().to_string();
    root.mkdir(&id)?;
    let file = Entry {
        path: ".ssh/config".into(),
        new_digest: stamp.digest,
        original: None,
        incoming: Some(stamp),
        mode: 0o600,
        parent: Some(ssh.id()?),
    };
    let journal = Journal {
        id,
        state: State::Conflict,
        files: vec![file],
        done: 1,
        intent: false,
        reason: Some("fixture".into()),
    };
    journal.save(&root, &journal::key(true)?)
}
