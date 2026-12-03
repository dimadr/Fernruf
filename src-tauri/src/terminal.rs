use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use tauri::{State, ipc::Channel};

/// Independent SSH sessions open at once (one per tab).
pub const MAX_SESSIONS: usize = 12;

type Process = Box<dyn Child + Send + Sync>;

#[derive(serde::Serialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalEvent {
    Output {
        id: u32,
        sequence: u64,
        data: Vec<u8>,
    },
    Exit {
        code: u32,
    },
}

// Stop-and-wait: a maximum of one 8 KiB frame is in IPC or xterm's write queue.
#[derive(Default)]
struct Flow {
    state: Mutex<FlowState>,
    ready: Condvar,
}
#[derive(Default)]
struct FlowState {
    acknowledged: u64,
    sent: u64,
    closed: bool,
}
impl Flow {
    fn next(&self) -> Option<u64> {
        let state = self.state.lock().ok()?;
        let mut state = self
            .ready
            .wait_while(state, |s| !s.closed && s.sent != s.acknowledged)
            .ok()?;
        if state.closed {
            return None;
        }
        state.sent += 1;
        Some(state.sent)
    }
    fn ack(&self, sequence: u64) {
        if let Ok(mut s) = self.state.lock() {
            if s.sent == sequence {
                s.acknowledged = sequence;
                self.ready.notify_one();
            }
        }
    }
    fn close(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.closed = true;
            self.ready.notify_all();
        }
    }
    #[cfg(unix)]
    fn closed(&self) -> bool {
        self.state.lock().map_or(true, |s| s.closed)
    }
}

struct Session {
    // `MasterPty` is `Send` but not `Sync`; the mutex keeps `Session` shareable
    // between the threads Tauri manages state on. Resize is short and rare.
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Arc<tokio::sync::Mutex<Box<dyn Write + Send>>>,
    child: Arc<Mutex<Option<Process>>>,
    flow: Arc<Flow>,
    finished: Arc<AtomicBool>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.flow.close();
        if let Ok(mut slot) = self.child.lock() {
            if let Some(mut child) = slot.take() {
                stop(&mut child);
            }
        }
    }
}

fn stop(child: &mut Process) -> u32 {
    crate::process_group::kill_owned(child.process_id());
    if let Ok(Some(status)) = child.try_wait() {
        return status.exit_code();
    }
    let _ = child.kill();
    child.wait().map_or(255, |s| s.exit_code())
}

/// Every open tab owns one session; switching tabs never closes the others.
#[derive(Default)]
pub struct TerminalState {
    sessions: Mutex<HashMap<u32, Arc<Session>>>,
    next_id: AtomicU32,
    generation: AtomicU32,
}

impl TerminalState {
    pub fn invalidate(&self) {
        if let Ok(mut sessions) = self.sessions.lock() {
            self.generation.fetch_add(1, Ordering::SeqCst);
            // Dropping a Session stops its SSH process group and may wait for it:
            // do that only after the lock is released, never while holding it.
            let taken = std::mem::take(&mut *sessions);
            drop(sessions);
            drop(taken);
        }
    }
    fn session(&self, id: u32) -> Result<Arc<Session>, String> {
        self.sessions
            .lock()
            .map_err(|e| e.to_string())?
            .get(&id)
            .cloned()
            .filter(|s| !s.finished.load(Ordering::Acquire))
            .ok_or_else(|| "No active terminal".to_string())
    }
}
#[tauri::command]
pub fn terminal_generation(state: State<'_, TerminalState>) -> u32 {
    state.generation.load(Ordering::SeqCst)
}

#[tauri::command]
pub fn terminal_ack(state: State<'_, TerminalState>, id: u32, sequence: u64) -> Result<(), String> {
    let sessions = state.sessions.lock().map_err(|e| e.to_string())?;
    if let Some(s) = sessions.get(&id) {
        s.flow.ack(sequence);
    }
    Ok(())
}

// Interactive sessions intentionally leave forwarding options from the user's SSH
// configuration active. Background probes, metrics and SFTP explicitly disable them.
fn interactive_args() -> &'static [&'static str] {
    &[
        "-tt",
        "-o",
        "BatchMode=no",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=2",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ForwardX11=no",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "ControlPath=none",
        "-o",
        "ControlMaster=no",
        "-o",
        "EscapeChar=none",
    ]
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows: rows.clamp(1, 300),
        cols: cols.clamp(1, 500),
        pixel_width: 0,
        pixel_height: 0,
    }
}

#[tauri::command]
pub fn terminal_open(
    state: State<'_, TerminalState>,
    lock: State<'_, crate::applock::AppLock>,
    host: String,
    generation: u32,
    cols: u16,
    rows: u16,
    channel: Channel<TerminalEvent>,
) -> Result<u32, String> {
    lock.guard(std::time::Instant::now())?;
    if !crate::ssh_runner::valid_alias(&host) {
        return Err("Invalid SSH alias".into());
    }

    let mut sessions = state.sessions.lock().map_err(|e| e.to_string())?;

    if generation != state.generation.load(Ordering::SeqCst) {
        return Err("WebView reloaded".into());
    }

    // Finished sessions are reaped so their ids cannot be reused by accident.
    // They are dropped after the lock: dropping may wait for a process to exit.
    let finished: Vec<_> = {
        let done: Vec<u32> = sessions
            .iter()
            .filter(|(_, s)| s.finished.load(Ordering::Acquire))
            .map(|(id, _)| *id)
            .collect();
        done.into_iter().filter_map(|id| sessions.remove(&id)).collect()
    };
    // Dropping may wait for the process to exit: do it after the lock is released.
    drop(finished);
    if sessions.len() >= MAX_SESSIONS {
        return Err(format!("Открыто слишком много сессий (максимум {MAX_SESSIONS})"));
    }

    let pair = native_pty_system()
        .openpty(size(cols, rows))
        .map_err(|e| e.to_string())?;

    let mut cmd = CommandBuilder::new("/usr/bin/ssh");

    for arg in interactive_args() {
        cmd.arg(arg);
    }

    cmd.arg(&host);
    cmd.env("TERM", "xterm-256color");

    #[cfg(unix)]
    let mut reader = {
        use std::os::fd::BorrowedFd;
        let raw = pair.master.as_raw_fd().ok_or("Missing PTY descriptor")?;
        // The master is live while we duplicate its descriptor.
        let fd = unsafe { BorrowedFd::borrow_raw(raw) }
            .try_clone_to_owned()
            .map_err(|e| e.to_string())?;
        std::fs::File::from(fd)
    };
    #[cfg(not(unix))]
    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;

    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;

    let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;

    drop(pair.slave);

    let child = Arc::new(Mutex::new(Some(child)));
    let finished = Arc::new(AtomicBool::new(false));
    let worker_child = child.clone();
    let worker_finished = finished.clone();

    let id = state
        .next_id
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);

    let flow = Arc::new(Flow::default());
    let session = Arc::new(Session {
        flow: flow.clone(),
        master: Mutex::new(pair.master),
        writer: Arc::new(tokio::sync::Mutex::new(writer)),
        child,
        finished,
    });
    sessions.insert(id, session);

    let worker = std::thread::Builder::new()
        .name("ssh-pty-output".into())
        .spawn(move || {
            let mut buffer = [0u8; 8192];

            'frames: while let Some(sequence) = flow.next() {
                #[cfg(unix)]
                loop {
                    use nix::poll::{PollFd, PollFlags, poll};
                    use std::os::fd::AsFd;
                    if flow.closed() {
                        break 'frames;
                    }
                    let mut fds = [PollFd::new(reader.as_fd(), PollFlags::POLLIN)];
                    match poll(&mut fds[..], 250u16) {
                        Ok(0) | Err(nix::errno::Errno::EINTR) => continue,
                        Ok(_) => break,
                        Err(_) => break 'frames,
                    }
                }
                match reader.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        if channel
                            .send(TerminalEvent::Output {
                                id,
                                sequence,
                                data: buffer[..n].to_vec(),
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {
                        flow.ack(sequence);
                        continue;
                    }
                    Err(_) => break,
                }
            }

            drop(reader);

            let code = worker_child
                .lock()
                .ok()
                .and_then(|mut slot| slot.take())
                .map_or(255, |mut child| match child.try_wait() {
                    Ok(Some(status)) => status.exit_code(),
                    _ => stop(&mut child),
                });

            worker_finished.store(true, Ordering::Release);
            let _ = channel.send(TerminalEvent::Exit { code });
        });

    if let Err(e) = worker {
        sessions.remove(&id);
        return Err(e.to_string());
    }
    Ok(id)
}

#[tauri::command]
pub async fn terminal_write(
    state: State<'_, TerminalState>,
    lock: State<'_, crate::applock::AppLock>,
    id: u32,
    data: Vec<u8>,
) -> Result<(), String> {
    lock.guard(std::time::Instant::now())?;
    if data.len() > 65536 {
        return Err("Input too large".into());
    }

    let mut writer = state
        .session(id)?
        .writer
        .clone()
        .try_lock_owned()
        .map_err(|_| "Terminal input is busy")?;

    tauri::async_runtime::spawn_blocking(move || {
        writer.write_all(&data).map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn terminal_resize(
    state: State<'_, TerminalState>,
    lock: State<'_, crate::applock::AppLock>,
    id: u32,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    lock.guard(std::time::Instant::now())?;
    state
        .session(id)?
        .master
        .lock()
        .map_err(|e| e.to_string())?
        .resize(size(cols, rows))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn terminal_close(state: State<'_, TerminalState>, id: u32) -> Result<(), String> {
    let session = {
        let mut sessions = state.sessions.lock().map_err(|e| e.to_string())?;
        sessions.remove(&id)
    };
    // Dropping the Session kills its process group and wakes the output thread.
    // This can wait for the process, so it happens after the lock is released.
    drop(session);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ack_only_releases_current_frame_and_close_wakes_reader() {
        let flow = Arc::new(Flow::default());
        assert_eq!(flow.next(), Some(1));
        flow.ack(2);
        assert_eq!(flow.state.lock().unwrap().acknowledged, 0);
        let reader = flow.clone();
        let worker = std::thread::spawn(move || reader.next());
        flow.ack(1);
        assert_eq!(worker.join().unwrap(), Some(2));
        flow.ack(1);
        let reader = flow.clone();
        let worker = std::thread::spawn(move || reader.next());
        flow.close();
        assert_eq!(worker.join().unwrap(), None);
    }
    #[test]
    fn interactive_session_keeps_forwardings_from_ssh_config() {
        let args = interactive_args();
        assert!(!args.contains(&"ClearAllForwardings=yes"));
        assert!(!args.iter().any(|arg| arg.starts_with("LocalForward=")));
        assert!(!args.iter().any(|arg| arg.starts_with("RemoteForward=")));
        assert!(args.contains(&"-tt"));
        assert!(args.contains(&"BatchMode=no"));
    }
    #[test]
    fn many_sessions_coexist_and_are_closed_by_id() {
        // Two sessions at once: the second is not refused, closing one leaves the other
        // alive, and invalidate closes everything. A short-lived shell stands in for ssh.
        let state = std::sync::Arc::new(TerminalState::default());
        let open = |state: &TerminalState| {
            let pair = native_pty_system().openpty(size(80, 24)).unwrap();
            let mut cmd = CommandBuilder::new("/bin/sh");
            cmd.arg("-c");
            cmd.arg("sleep 30");
            let child = pair.slave.spawn_command(cmd).unwrap();
            drop(pair.slave);
            let finished = Arc::new(AtomicBool::new(false));
            let id = state.next_id.fetch_add(1, Ordering::Relaxed) + 1;
            let writer = pair.master.take_writer().unwrap();
            let session = Arc::new(Session {
                flow: Arc::new(Flow::default()),
                master: Mutex::new(pair.master),
                writer: Arc::new(tokio::sync::Mutex::new(writer)),
                child: Arc::new(Mutex::new(Some(child))),
                finished,
            });
            state.sessions.lock().unwrap().insert(id, session);
            id
        };
        let a = open(&state);
        let b = open(&state);
        assert_ne!(a, b);
        assert!(state.session(a).is_ok());
        assert!(state.session(b).is_ok(), "a second session is allowed");
        // Closing by id removes only that session; the drop stops just that process.
        let started = std::time::Instant::now();
        let removed = state.sessions.lock().unwrap().remove(&a);
        drop(removed);
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "close must not hang");
        assert!(state.session(a).is_err());
        assert!(state.session(b).is_ok(), "the other session survives");
        state.invalidate();
        assert!(state.session(b).is_err(), "invalidate closes everything");
        assert!(state.sessions.lock().unwrap().is_empty());
    }

    #[test]
    fn document_reload_invalidates_generation() {
        let state = TerminalState::default();
        let generation = state.generation.load(Ordering::SeqCst);
        state.invalidate();
        assert_ne!(generation, state.generation.load(Ordering::SeqCst));
    }
}
