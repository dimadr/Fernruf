//! Windows side of the restore gate. The journaled exchange itself is Unix-only;
//! on Windows the private restore root still serializes SSH operations across
//! instances and keeps the same on-disk name so a future journal can reuse it.
use super::home;
use crate::platform::windows::file;
use std::fs::File;

pub(crate) struct Access {
    _lock: File,
}

pub(crate) fn access() -> Result<Access, String> {
    let root = home()?.join(".fernruf-restore-v1");
    match file::create_private_dir(&root) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.to_string()),
    }
    let lock = file::private_file(&root.join("access"), true).map_err(|e| e.to_string())?;
    let lock = file::lock_exclusive_nonblock(lock).map_err(|e| e.to_string())?;
    Ok(Access { _lock: lock })
}

pub(crate) fn pending() -> Result<bool, String> {
    Ok(false)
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
