//! Windows desktop session and power notifications for App Lock.
//!
//! A hidden top-level window receives `WM_WTSSESSION_CHANGE` after
//! `WTSRegisterSessionNotification` (session locked/unlocked) and
//! `WM_POWERBROADCAST` (suspend/resume). The watcher waits on a condition
//! variable with a one-second timeout, so a lock or resume wakes it at once;
//! a wall-clock jump remains as an independent fallback.

use std::{
    mem::zeroed,
    sync::{
        atomic::{AtomicBool, AtomicIsize, Ordering},
        Condvar, Mutex,
    },
    thread,
    time::Duration,
};

use windows::Win32::{
    Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        RemoteDesktop::{WTSRegisterSessionNotification, WTSUnRegisterSessionNotification},
    },
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, RegisterClassW,
        TranslateMessage, MSG, WINDOW_EX_STYLE, WM_POWERBROADCAST, WM_WTSSESSION_CHANGE,
        WNDCLASSW, WS_OVERLAPPED, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
    },
};

// PBT_APMSUSPEND / PBT_APMRESUMEAUTOMATIC / PBT_APMRESUMESUSPEND.
const PBT_APMSUSPEND: usize = 4;
const PBT_APMRESUMEAUTOMATIC: usize = 18;
const PBT_APMRESUMESUSPEND: usize = 7;

static LOCKED: AtomicBool = AtomicBool::new(false);
static POWER: AtomicBool = AtomicBool::new(false);
static WAKE: Mutex<bool> = Mutex::new(false);
static WAKE_CV: Condvar = Condvar::new();
static STARTED: AtomicBool = AtomicBool::new(false);
static LOCK_EVENT: AtomicBool = AtomicBool::new(false);
static WINDOW: AtomicIsize = AtomicIsize::new(0);

fn signal() {
    if let Ok(mut wake) = WAKE.lock() {
        *wake = true;
        WAKE_CV.notify_all();
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_WTSSESSION_CHANGE {
        match wparam.0 as u32 {
            WTS_SESSION_LOCK => {
                LOCKED.store(true, Ordering::Release);
                LOCK_EVENT.store(true, Ordering::Release);
                signal();
            }
            WTS_SESSION_UNLOCK => {
                LOCKED.store(false, Ordering::Release);
                signal();
            }
            _ => {}
        }
    } else if message == WM_POWERBROADCAST
        && matches!(
            wparam.0,
            PBT_APMSUSPEND | PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND
        )
    {
        POWER.store(true, Ordering::Release);
        signal();
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

// Failed initialization or an ended message loop is retried by the
// watcher. Latch a lock request during any gap in coverage.
struct Listener;
impl Drop for Listener {
    fn drop(&mut self) {
        WINDOW.store(0, Ordering::Release);
        LOCK_EVENT.store(true, Ordering::Release);
        STARTED.store(false, Ordering::Release);
    }
}

pub fn spawn_listener() {
    if STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let guard = Listener;
    let _ = thread::Builder::new()
        .name("fernruf-session-events".into())
        .spawn(move || unsafe {
            let _guard = guard;
            let module = match GetModuleHandleW(None) {
                Ok(module) => module,
                Err(_) => return,
            };
            let instance = HINSTANCE(module.0);
            let class_name: Vec<u16> = "FernrufSessionEvents\0".encode_utf16().collect();
            let title: Vec<u16> = "Fernruf Session Events\0".encode_utf16().collect();
            let mut class: WNDCLASSW = zeroed();
            class.lpfnWndProc = Some(wndproc);
            class.hInstance = instance;
            class.lpszClassName = windows::core::PCWSTR(class_name.as_ptr());
            RegisterClassW(&class);
            let hwnd = match CreateWindowExW(
                WINDOW_EX_STYLE(0),
                windows::core::PCWSTR(class_name.as_ptr()),
                windows::core::PCWSTR(title.as_ptr()),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance),
                None,
            ) {
                Ok(hwnd) => hwnd,
                Err(_) => return,
            };
            if WTSRegisterSessionNotification(hwnd, 0).is_err() {
                let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
                return;
            }
            WINDOW.store(hwnd.0 as isize, Ordering::Release);
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let _ = WTSUnRegisterSessionNotification(hwnd);
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
        });
}

pub fn screen_locked() -> bool {
    LOCKED.load(Ordering::Acquire)
}

pub fn take_lock_event() -> bool {
    LOCK_EVENT.swap(false, Ordering::AcqRel)
}

pub fn take_power() -> bool {
    POWER.swap(false, Ordering::AcqRel)
}

/// Waits up to `timeout` for a session or power notification.
pub fn wait(timeout: Duration) {
    let wake = WAKE.lock().unwrap_or_else(|e| e.into_inner());
    let (mut wake, _) = WAKE_CV.wait_timeout_while(wake, timeout, |wake| !*wake)
        .unwrap_or_else(|e| e.into_inner());
    *wake = false;
    drop(wake);
    spawn_listener();
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::SendMessageW;

    #[test]
    fn session_and_power_messages_update_lock_state() {
        spawn_listener();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let handle = loop {
            let raw = WINDOW.load(Ordering::Acquire);
            if raw != 0 {
                break HWND(raw as *mut std::ffi::c_void);
            }
            assert!(std::time::Instant::now() < deadline, "session window not created");
            thread::sleep(Duration::from_millis(10));
        };
        LOCKED.store(false, Ordering::Release);
        POWER.store(false, Ordering::Release);
        unsafe {
            SendMessageW(
                handle,
                WM_WTSSESSION_CHANGE,
                Some(WPARAM(WTS_SESSION_LOCK as usize)),
                Some(LPARAM(0)),
            );
        }
        assert!(screen_locked());
        unsafe {
            SendMessageW(
                handle,
                WM_WTSSESSION_CHANGE,
                Some(WPARAM(WTS_SESSION_UNLOCK as usize)),
                Some(LPARAM(0)),
            );
        }
        assert!(!screen_locked());
        assert!(take_lock_event(), "unlock must not erase a pending lock");
        assert!(!take_lock_event());
        assert!(!take_power());
        unsafe {
            SendMessageW(
                handle,
                WM_POWERBROADCAST,
                Some(WPARAM(PBT_APMSUSPEND)),
                Some(LPARAM(0)),
            );
        }
        assert!(take_power());
        LOCKED.store(false, Ordering::Release);
    }
}
