//! Cross-process guard for the shared Windows Credential Manager record.
//!
//! All instances of the same user share one App Lock credential even when
//! `FERNRUF_DATA_DIR` isolates their files. A named mutex serializes the
//! read/recheck/write portion of every credential operation for that target.

use std::{ffi::OsStr, os::windows::ffi::OsStrExt, time::Duration};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject},
    },
};

pub struct ScopeGuard {
    handle: HANDLE,
}
unsafe impl Send for ScopeGuard {}
unsafe impl Sync for ScopeGuard {}

impl Drop for ScopeGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.handle);
            let _ = CloseHandle(self.handle);
        }
    }
}

pub fn lock_scope(name: &str, wait: Duration) -> Result<ScopeGuard, String> {
    let wide: Vec<u16> = OsStr::new(name).encode_wide().chain(Some(0)).collect();
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }
        .map_err(|error| format!("Не удалось создать межпроцессную блокировку App Lock: {error}"))?;
    let millis = wait.as_millis().min(u32::MAX as u128) as u32;
    // WAIT_OBJECT_0 == 0, WAIT_ABANDONED == 0x80: an abandoned mutex is acquired
    // too, because the previous owner died and its record is re-read afterwards.
    let result = unsafe { WaitForSingleObject(handle, millis) };
    let acquired = result.0 == 0 || result.0 == 0x80;
    if !acquired {
        unsafe {
            let _ = CloseHandle(handle);
        }
        return Err("Операция App Lock уже выполняется другим экземпляром".into());
    }
    Ok(ScopeGuard { handle })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn scope_serializes_threads_and_recovers_after_release() {
        let name = format!("Local\\FernrufInstanceTest-{}", std::process::id());
        let first = lock_scope(&name, Duration::from_secs(1)).unwrap();
        let (tx, rx) = mpsc::channel();
        let worker_name = name.clone();
        let worker = std::thread::spawn(move || {
            let second = lock_scope(&worker_name, Duration::from_millis(120));
            tx.send(second.is_err()).unwrap();
            lock_scope(&worker_name, Duration::from_secs(2)).is_ok()
        });
        assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap());
        drop(first);
        assert!(worker.join().unwrap());
    }
}
