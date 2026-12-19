//! Linux process-tree termination for a PTY session.
//!
//! portable-pty runs the shell as a session leader (setsid). The leader stays
//! unreaped while its session is swept, so its PID/SID and pidfd remain valid
//! anchors. Job-control children may live in other process groups of that SID;
//! they are found via /proc/<pid>/stat parsed strictly after the last `)` and
//! signalled through pidfds. Nothing here waits for the leader: the single
//! owner of `Child::wait` does that after this sweep.
use nix::libc;
use std::{
    fs,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    time::{Duration, Instant},
};

const PIDFD_SIGNAL_PROCESS_GROUP: libc::c_uint = 1 << 2;
const SWEEP_LIMIT: Duration = Duration::from_secs(5);

pub(crate) struct Anchor {
    pid: i32,
    pidfd: Option<OwnedFd>,
}

fn open_pidfd(pid: i32) -> Option<OwnedFd> {
    let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if raw < 0 {
        return None;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw as i32) };
    unsafe {
        libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
    }
    Some(fd)
}

impl Anchor {
    pub(crate) fn new(id: Option<u32>) -> Option<Self> {
        let pid = id.and_then(|n| i32::try_from(n).ok()).filter(|n| *n > 1)?;
        let pidfd = open_pidfd(pid);
        Some(Self { pid, pidfd })
    }

    fn valid_session(&self) -> bool {
        unsafe { libc::getsid(self.pid) == self.pid && libc::getsid(0) != self.pid }
    }

    fn send_group(&self, signal: i32) {
        if !self.valid_session() {
            return;
        }
        if let Some(fd) = &self.pidfd {
            let rc = unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    fd.as_raw_fd(),
                    signal,
                    std::ptr::null::<libc::siginfo_t>(),
                    PIDFD_SIGNAL_PROCESS_GROUP,
                )
            };
            if rc == 0 {
                return;
            }
        }
        // Fallback only if pidfd_open/send is unavailable. The leader is unreaped
        // by its owner, so its group id cannot be recycled here.
        if unsafe { libc::getpgid(self.pid) == self.pid } {
            unsafe {
                libc::kill(-self.pid, signal);
            }
        }
    }

    /// Immediate, lock-safe part: invalidate the leader's process group.
    pub(crate) fn signal_group(&self) {
        self.send_group(libc::SIGKILL);
    }

    fn leader_exited(&self) -> bool {
        match state_session(self.pid) {
            Ok((state, _)) => matches!(state, 'Z' | 'X'),
            Err(ProcError::Gone) => true,
            Err(ProcError::Incomplete) => false,
        }
    }

    fn signal_member(&self, pid: i32) {
        if pid <= 1 || pid == self.pid {
            return;
        }
        let Some(fd) = open_pidfd(pid) else {
            return;
        };
        // Re-read the session after opening the pidfd. pidfd_send_signal then
        // targets the pinned process, never a recycled numeric PID.
        if matches!(state_session(pid), Ok((state, sid)) if sid == self.pid && !matches!(state, 'Z' | 'X')) {
            let _ = unsafe {
                libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    fd.as_raw_fd(),
                    libc::SIGKILL,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                )
            };
        }
    }

    /// Sweep every live process in the fixed session, skipping the unreaped
    /// leader itself and zombies/dead entries. Two consecutive empty sweeps
    /// plus confirmed leader exit are required; an incomplete view never counts
    /// as empty.
    pub(crate) fn sweep_session(&self) -> bool {
        if !self.valid_session() {
            return false;
        }
        let deadline = Instant::now() + SWEEP_LIMIT;
        let mut empty = 0u32;
        while Instant::now() < deadline {
            let mut live = false;
            let mut incomplete = false;
            let entries = match fs::read_dir("/proc") {
                Ok(entries) => entries,
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
            };
            for entry in entries.flatten() {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                let Ok(pid) = name.parse::<i32>() else {
                    continue;
                };
                if pid <= 1 || pid == self.pid {
                    continue;
                }
                match state_session(pid) {
                    Ok((state, sid)) => {
                        if sid == self.pid && !matches!(state, 'Z' | 'X') {
                            self.signal_member(pid);
                            live = true;
                        }
                    }
                    Err(ProcError::Gone) => {}
                    Err(ProcError::Incomplete) => incomplete = true,
                }
            }
            let leader = self.leader_exited();
            if !live && !incomplete && leader {
                empty += 1;
                if empty >= 2 {
                    return true;
                }
            } else {
                empty = 0;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Immediate group kill followed by the bounded session sweep. Safe to call
    /// from the pump thread before draining the PTY; never calls wait().
    pub(crate) fn stop_jobs(&self) {
        self.send_group(libc::SIGKILL);
        if !self.sweep_session() {
            eprintln!("Fernruf terminal: session sweep did not confirm all jobs stopped");
        }
    }
}

enum ProcError {
    Gone,
    Incomplete,
}

/// Parse `/proc/<pid>/stat` strictly after the last `)`: comm may contain
/// spaces and parentheses. Fields: state, ppid, pgrp, session.
fn state_session(pid: i32) -> Result<(char, i32), ProcError> {
    let bytes = match fs::read(format!("/proc/{pid}/stat")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(ProcError::Gone),
        Err(_) => return Err(ProcError::Incomplete),
    };
    let end = bytes.iter().rposition(|&b| b == b')').ok_or(ProcError::Incomplete)?;
    let rest = std::str::from_utf8(&bytes[end + 1..]).map_err(|_| ProcError::Incomplete)?;
    let mut fields = rest.split_ascii_whitespace();
    let state = fields.next().and_then(|s| s.chars().next()).ok_or(ProcError::Incomplete)?;
    let _ppid = fields.next().ok_or(ProcError::Incomplete)?;
    let _pgrp = fields.next().ok_or(ProcError::Incomplete)?;
    let session = fields
        .next()
        .and_then(|s| s.parse::<i32>().ok())
        .ok_or(ProcError::Incomplete)?;
    Ok((state, session))
}

fn usable_shell(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let path = std::path::Path::new(path);
    if !path.is_absolute() {
        return false;
    }
    std::fs::metadata(path)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

fn passwd_shell() -> Option<String> {
    use std::ffi::CStr;
    let mut buf = vec![0 as libc::c_char; 16384];
    let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() || pwd.pw_shell.is_null() {
        return None;
    }
    let shell = unsafe { CStr::from_ptr(pwd.pw_shell) }.to_str().ok()?;
    Some(shell.to_owned())
}

/// Linux login shell order: valid $SHELL, valid passwd pw_shell, /bin/sh.
/// Never requires zsh.
pub(crate) fn login_shell() -> String {
    if let Ok(shell) = std::env::var("SHELL") {
        if usable_shell(&shell) {
            return shell;
        }
    }
    if let Some(shell) = passwd_shell() {
        if usable_shell(&shell) {
            return shell;
        }
    }
    "/bin/sh".to_string()
}
