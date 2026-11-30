// The caller owns the unreaped leader. Its PID cannot be recycled before wait().
#[cfg(unix)]
pub fn kill_owned(id: Option<u32>) {
    use nix::{
        sys::signal::{Signal, killpg},
        unistd::{Pid, getpgid, getpgrp},
    };
    if let Some(id) = id.and_then(|n| i32::try_from(n).ok()).filter(|n| *n > 1) {
        let leader = Pid::from_raw(id);
        if leader != getpgrp() && getpgid(Some(leader)) == Ok(leader) {
            let _ = killpg(leader, Signal::SIGKILL);
        }
    }
}
#[cfg(not(unix))]
pub fn kill_owned(_: Option<u32>) {}
