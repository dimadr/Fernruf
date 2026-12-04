use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read, Write},
    sync::{
        Arc, Condvar, Mutex, RwLock,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};
use tauri::{State, ipc::Channel};

/// Independent terminal sessions open at once (one per tab).
pub const MAX_SESSIONS: usize = 12;
const FRAME: usize = 8192;
/// A closing session keeps reading its PTY at most this long while the process exits.
const DRAIN_LIMIT: Duration = Duration::from_secs(10);
/// Input the shell has not accepted within this time is dropped with an error.
const INPUT_STALL: Duration = Duration::from_secs(5);

type Process = Box<dyn Child + Send + Sync>;
#[cfg(unix)]
type Reader = File;
#[cfg(not(unix))]
type Reader = Box<dyn Read + Send>;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Ssh,
    /// The user's login shell on this Mac, without a connection to any server.
    Local,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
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
    fn closed(&self) -> bool {
        self.state.lock().is_ok_and(|s| s.closed)
    }
}

struct Session {
    // `MasterPty` is `Send` but not `Sync`; the mutex keeps `Session` shareable
    // between the threads Tauri manages state on. Resize is short and rare.
    master: Mutex<Box<dyn MasterPty + Send>>,
    // A duplicate of the PTY master. Unlike portable-pty's writer it sends no EOF
    // when dropped: that write could block the thread closing the session.
    writer: Arc<tokio::sync::Mutex<Writer>>,
    child: Arc<Mutex<Option<Process>>>,
    flow: Arc<Flow>,
    finished: Arc<AtomicBool>,
}

impl Session {
    /// Stops the process with signals only, so it is safe to call from any thread.
    fn signal(&self) {
        self.flow.close();
        if let Ok(slot) = self.child.lock() {
            if let Some(child) = slot.as_ref() {
                crate::process_group::kill_owned(child.process_id());
            }
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.signal();
        // The leader is reaped on its own thread: whoever drops the session, including
        // the UI thread, never waits for a process to exit.
        if let Ok(mut slot) = self.child.lock() {
            if let Some(child) = slot.take() {
                let orphan = Arc::new(Mutex::new(Some(child)));
                let mine = orphan.clone();
                let reaper = std::thread::Builder::new()
                    .name("terminal-reap".into())
                    .spawn(move || {
                        if let Some(mut child) = mine.lock().ok().and_then(|mut slot| slot.take()) {
                            let _ = child.wait();
                        }
                    });
                if reaper.is_err() {
                    // No thread could be started: this is the only place that may wait.
                    if let Some(mut child) = orphan.lock().ok().and_then(|mut slot| slot.take()) {
                        stop(&mut child);
                    }
                }
            }
        }
    }
}

/// Kills the whole process group and waits for its leader. Blocking: only a reaper thread calls it.
fn stop(child: &mut Process) -> u32 {
    crate::process_group::kill_owned(child.process_id());
    child.wait().map_or(255, |status| status.exit_code())
}

/// Copies of the master used for reading and for input.
fn handles(master: &dyn MasterPty) -> Result<(Reader, Writer), String> {
    #[cfg(unix)]
    {
        use std::os::fd::{AsRawFd, BorrowedFd};
        let raw = master.as_raw_fd().ok_or("Missing PTY descriptor")?;
        // SAFETY: the master is open while its descriptor is duplicated.
        let (read, write) = unsafe {
            (
                BorrowedFd::borrow_raw(raw).try_clone_to_owned(),
                BorrowedFd::borrow_raw(raw).try_clone_to_owned(),
            )
        };
        let (read, write) = (read.map_err(|e| e.to_string())?, write.map_err(|e| e.to_string())?);
        let read = File::from(read);
        // Non-blocking is a flag of the whole PTY: neither a stalled read nor a
        // stalled input write can pin a thread any more.
        // `std` has no stable setter for this flag.
        // SAFETY: `read` is an open descriptor of the PTY.
        let nonblocking = unsafe {
            let flags = nix::libc::fcntl(read.as_raw_fd(), nix::libc::F_GETFL);
            flags >= 0
                && nix::libc::fcntl(read.as_raw_fd(), nix::libc::F_SETFL, flags | nix::libc::O_NONBLOCK) >= 0
        };
        if !nonblocking {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok((read, Writer::NonBlocking(File::from(write))))
    }
    #[cfg(not(unix))]
    {
        let read = master.try_clone_reader().map_err(|e| e.to_string())?;
        let write = master.take_writer().map_err(|e| e.to_string())?;
        Ok((read, Writer::Blocking(write)))
    }
}

/// Input side of the PTY. On unix the descriptor is non-blocking, so a shell that
/// stops reading cannot pin the thread that writes to it.
enum Writer {
    #[cfg(unix)]
    NonBlocking(File),
    #[cfg_attr(unix, allow(dead_code))]
    Blocking(Box<dyn Write + Send>),
}
impl Write for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::NonBlocking(file) => file.write(data),
            Self::Blocking(inner) => inner.write(data),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::NonBlocking(file) => file.flush(),
            Self::Blocking(inner) => inner.flush(),
        }
    }
}

/// Waits until the PTY has output. `false` when the session was closed or polling failed.
fn wait_output(reader: &mut Reader, flow: &Flow) -> bool {
    #[cfg(unix)]
    {
        use nix::poll::{PollFd, PollFlags, poll};
        use std::os::fd::AsFd;
        loop {
            if flow.closed() {
                return false;
            }
            let mut fds = [PollFd::new(reader.as_fd(), PollFlags::POLLIN)];
            match poll(&mut fds, 250u16) {
                Ok(0) | Err(nix::errno::Errno::EINTR) => continue,
                Ok(_) => return true,
                Err(_) => return false,
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (reader, flow);
        true
    }
}

/// Reads and discards until the slave side is gone.
fn drain(reader: &mut Reader, limit: Duration) {
    let deadline = Instant::now() + limit;
    let mut buffer = [0u8; FRAME];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => return,
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return;
                }
                #[cfg(unix)]
                {
                    use nix::poll::{PollFd, PollFlags, poll};
                    use std::os::fd::AsFd;
                    let mut fds = [PollFd::new(reader.as_fd(), PollFlags::POLLIN)];
                    // A hang-up also wakes the poll; the next read then reports EOF.
                    match poll(&mut fds, 250u16) {
                        Ok(_) | Err(nix::errno::Errno::EINTR) => {}
                        Err(_) => return,
                    }
                }
            }
            Err(_) => return,
        }
    }
}

/// Forwards PTY output to the WebView one acknowledged frame at a time and reaps the process.
fn pump(
    id: u32,
    mut reader: Reader,
    flow: Arc<Flow>,
    child: Arc<Mutex<Option<Process>>>,
    finished: Arc<AtomicBool>,
    channel: Channel<TerminalEvent>,
) {
    let mut buffer = [0u8; FRAME];
    // The PTY itself reported the end; otherwise the loop was ended by closing the session.
    let mut ended = false;
    while let Some(sequence) = flow.next() {
        if !wait_output(&mut reader, &flow) {
            break;
        }
        let frame = match reader.read(&mut buffer) {
            Ok(0) => {
                ended = true;
                break;
            }
            Ok(n) => Some(buffer[..n].to_vec()),
            Err(e) if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) => None,
            Err(_) => {
                ended = true;
                break;
            }
        };
        let Some(data) = frame else {
            flow.ack(sequence);
            continue;
        };
        if channel
            .send(TerminalEvent::Output {
                id,
                sequence,
                data,
            })
            .is_err()
        {
            ended = true;
            break;
        }
    }

    // macOS lets a process finish its exit only while its PTY is being read, so a
    // closed session keeps draining until the slave side is gone.
    if !ended && flow.closed() {
        drain(&mut reader, DRAIN_LIMIT);
    }
    drop(reader);

    let code = child
        .lock()
        .ok()
        .and_then(|mut slot| slot.take())
        .map_or(255, |mut child| stop(&mut child));

    finished.store(true, Ordering::Release);
    let _ = channel.send(TerminalEvent::Exit { code });
}

/// Writes everything or gives up when the PTY stops accepting input.
fn write_within(writer: &mut Writer, mut data: &[u8], limit: Duration) -> io::Result<()> {
    #[cfg(not(unix))]
    {
        let _ = limit;
        return writer.write_all(data);
    }
    #[cfg(unix)]
    {
        use nix::poll::{PollFd, PollFlags, poll};
        use std::os::fd::AsFd;
        let Writer::NonBlocking(file) = writer else {
            return writer.write_all(data);
        };
        let deadline = Instant::now() + limit;
        while !data.is_empty() {
            match file.write(data) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => data = &data[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    if Instant::now() >= deadline {
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "Terminal input stalled"));
                    }
                    let mut fds = [PollFd::new(file.as_fd(), PollFlags::POLLOUT)];
                    let _ = poll(&mut fds, 100u16);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// Every open tab owns one session; switching tabs never closes the others.
#[derive(Default)]
pub struct TerminalState {
    sessions: RwLock<HashMap<u32, Arc<Session>>>,
    next_id: AtomicU32,
    generation: AtomicU32,
}

impl TerminalState {
    // A poisoned lock must not leave every terminal unusable until restart.
    fn read(&self) -> std::sync::RwLockReadGuard<'_, HashMap<u32, Arc<Session>>> {
        self.sessions
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Closes every session. Never waits for a process, so the page-load and window
    /// handlers of the UI thread can call it.
    pub fn invalidate(&self) {
        let taken = self
            .sessions
            .write()
            .map(|mut sessions| std::mem::take(&mut *sessions))
            .unwrap_or_default();
        self.generation.fetch_add(1, Ordering::SeqCst);
        // Signals are cheap and reach every process even if the app exits first.
        for session in taken.values() {
            session.signal();
        }
        if !taken.is_empty() {
            let _ = std::thread::Builder::new()
                .name("terminal-close-all".into())
                .spawn(move || drop(taken));
        }
    }

    fn session(&self, id: u32) -> Result<Arc<Session>, String> {
        self.read()
            .get(&id)
            .cloned()
            .filter(|s| !s.finished.load(Ordering::Acquire))
            .ok_or_else(|| "No active terminal".to_string())
    }

    fn remove(&self, id: u32) -> Option<Arc<Session>> {
        self.sessions
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&id)
    }

    fn full(&self) -> bool {
        self.read().len() >= MAX_SESSIONS
    }

    /// Registers a started session. Finished ones are reaped here: their ids cannot be
    /// reused by accident, and dropping them never blocks.
    fn insert(&self, id: u32, session: Arc<Session>) -> Result<(), String> {
        let mut sessions = self
            .sessions
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let done: Vec<u32> = sessions
            .iter()
            .filter(|(_, s)| s.finished.load(Ordering::Acquire))
            .map(|(id, _)| *id)
            .collect();
        drop(
            done.into_iter()
                .filter_map(|id| sessions.remove(&id)),
        );
        if sessions.len() >= MAX_SESSIONS {
            return Err(format!(
                "Открыто слишком много сессий (максимум {MAX_SESSIONS})"
            ));
        }
        sessions.insert(id, session);
        Ok(())
    }
}

#[tauri::command]
pub fn terminal_generation(state: State<'_, TerminalState>) -> u32 {
    state.generation.load(Ordering::SeqCst)
}

#[tauri::command]
pub fn terminal_ack(state: State<'_, TerminalState>, id: u32, sequence: u64) -> Result<(), String> {
    if let Some(s) = state.read().get(&id) {
        s.flow.ack(sequence);
    }
    Ok(())
}

/// Name of the user's shell, shown on local tabs.
#[tauri::command]
pub fn terminal_shell(lock: State<'_, crate::applock::AppLock>) -> Result<String, String> {
    lock.guard(Instant::now())?;
    Ok(shell_name())
}

fn shell() -> String {
    std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string())
}

fn shell_name() -> String {
    std::path::Path::new(&shell())
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("shell")
        .to_string()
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

fn command(kind: Kind, host: &str) -> CommandBuilder {
    let mut cmd = CommandBuilder::new(match kind {
        Kind::Local => shell(),
        Kind::Ssh => "/usr/bin/ssh".to_string(),
    });
    match kind {
        // A login shell gives the same PATH and aliases as Terminal.app.
        Kind::Local => {
            cmd.arg("-l");
            if let Some(home) = std::env::var_os("HOME") {
                cmd.cwd(home);
            }
        }
        Kind::Ssh => {
            for arg in interactive_args() {
                cmd.arg(arg);
            }
            cmd.arg(host);
        }
    }
    cmd.env("TERM", "xterm-256color");
    cmd
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows: rows.clamp(1, 300),
        cols: cols.clamp(1, 500),
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// Takes ownership of a started process: opens the copies of the master, starts the
/// output thread and returns the session. A process that cannot be owned is stopped
/// here, so this blocks and must run on a worker thread.
fn start(
    id: u32,
    master: Box<dyn MasterPty + Send>,
    mut child: Process,
    channel: Channel<TerminalEvent>,
) -> Result<Arc<Session>, String> {
    let (reader, writer) = match handles(master.as_ref()) {
        Ok(handles) => handles,
        Err(error) => {
            stop(&mut child);
            return Err(error);
        }
    };

    let child = Arc::new(Mutex::new(Some(child)));
    let finished = Arc::new(AtomicBool::new(false));
    let flow = Arc::new(Flow::default());
    let session = Arc::new(Session {
        flow: flow.clone(),
        master: Mutex::new(master),
        writer: Arc::new(tokio::sync::Mutex::new(writer)),
        child: child.clone(),
        finished: finished.clone(),
    });

    let worker = std::thread::Builder::new()
        .name("terminal-output".into())
        .spawn(move || pump(id, reader, flow, child, finished, channel));
    if worker.is_err() {
        // Dropping the session stops its process without blocking.
        return Err("Cannot start the terminal output thread".to_string());
    }
    Ok(session)
}

/// Opens the PTY, starts the process and takes ownership of it. Blocking: call on a worker thread.
fn launch(
    id: u32,
    kind: Kind,
    host: &str,
    cols: u16,
    rows: u16,
    channel: Channel<TerminalEvent>,
) -> Result<Arc<Session>, String> {
    let pair = native_pty_system()
        .openpty(size(cols, rows))
        .map_err(|e| e.to_string())?;
    let child = pair
        .slave
        .spawn_command(command(kind, host))
        .map_err(|e| e.to_string())?;
    drop(pair.slave);
    start(id, pair.master, child, channel)
}

#[tauri::command]
pub async fn terminal_open(
    state: State<'_, TerminalState>,
    lock: State<'_, crate::applock::AppLock>,
    kind: Option<Kind>,
    host: String,
    generation: u32,
    cols: u16,
    rows: u16,
    channel: Channel<TerminalEvent>,
) -> Result<u32, String> {
    let kind = kind.unwrap_or_default();
    lock.guard(Instant::now())?;
    if kind == Kind::Ssh && !crate::ssh_runner::valid_alias(&host) {
        return Err("Invalid SSH alias".into());
    }
    if state.full() {
        return Err(format!(
            "Открыто слишком много сессий (максимум {MAX_SESSIONS})"
        ));
    }
    if generation != state.generation.load(Ordering::SeqCst) {
        return Err("WebView reloaded".into());
    }

    // Finished sessions are reaped so their ids cannot be reused by accident.
    let id = state
        .next_id
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);
    let session = tauri::async_runtime::spawn_blocking(move || {
        launch(id, kind, &host, cols, rows, channel)
    })
    .await
    .map_err(|e| e.to_string())??;
    if generation != state.generation.load(Ordering::SeqCst) {
        // Dropping stops the process that was just started.
        return Err("WebView reloaded".into());
    }
    state.insert(id, session)?;
    Ok(id)
}

#[tauri::command]
pub async fn terminal_write(
    state: State<'_, TerminalState>,
    lock: State<'_, crate::applock::AppLock>,
    id: u32,
    data: Vec<u8>,
) -> Result<(), String> {
    lock.guard(Instant::now())?;
    if data.len() > 65536 {
        return Err("Input too large".into());
    }

    let mut writer = state
        .session(id)?
        .writer
        .clone()
        .try_lock_owned()
        .map_err(|_| "Terminal input is busy".to_string())?;

    tauri::async_runtime::spawn_blocking(move || {
        write_within(&mut writer, &data, INPUT_STALL).map_err(|e| e.to_string())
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
    lock.guard(Instant::now())?;
    state
        .session(id)?
        .master
        .lock()
        .map_err(|e| e.to_string())?
        .resize(size(cols, rows))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn terminal_close(state: State<'_, TerminalState>, id: u32) -> Result<(), String> {
    let session = state.remove(id);
    // The session is torn down on a worker thread: the UI thread never waits for a process.
    let _ = tauri::async_runtime::spawn_blocking(move || drop(session)).await;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use nix::{sys::signal::killpg, unistd::Pid};
    use std::sync::mpsc;

    fn sh(script: &str) -> CommandBuilder {
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.arg("-c");
        cmd.arg(script);
        cmd
    }

    /// Fails the test instead of hanging when `work` does not finish in time.
    fn within<T: Send + 'static>(limit: Duration, work: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(work());
        });
        rx.recv_timeout(limit)
            .expect("the operation exceeded its time limit")
    }

    fn eventually(limit: Duration, mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            if condition() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        condition()
    }

    /// Everything the WebView would receive for one session.
    #[derive(Default)]
    struct Shared {
        output: Mutex<Vec<u8>>,
        exit: Mutex<Option<u32>>,
        // Set by `wire`: from then on every frame is acknowledged like the WebView does.
        flow: Mutex<Option<Arc<Flow>>>,
    }
    #[derive(Clone, Default)]
    struct View(Arc<Shared>);
    impl View {
        fn channel(&self) -> Channel<TerminalEvent> {
            let view = self.0.clone();
            Channel::new(move |body| {
                if let tauri::ipc::InvokeResponseBody::Json(json) = body {
                    match serde_json::from_str(&json) {
                        Ok(TerminalEvent::Output { sequence, data, .. }) => {
                            view.output.lock().unwrap().extend_from_slice(&data);
                            if let Some(flow) = view.flow.lock().unwrap().as_ref() {
                                flow.ack(sequence);
                            }
                        }
                        Ok(TerminalEvent::Exit { code }) => *view.exit.lock().unwrap() = Some(code),
                        Err(_) => {}
                    }
                }
                Ok(())
            })
        }
        fn wire(&self, flow: &Arc<Flow>) {
            // A frame sent before this call is acknowledged from here.
            let sent = flow.state.lock().unwrap().sent;
            flow.ack(sent);
            *self.0.flow.lock().unwrap() = Some(flow.clone());
        }
        fn text(&self) -> Vec<u8> {
            self.0.output.lock().unwrap().clone()
        }
        fn exit(&self) -> Option<u32> {
            *self.0.exit.lock().unwrap()
        }
    }

    fn open(state: &Arc<TerminalState>, cmd: CommandBuilder) -> (u32, Arc<Session>, View) {
        let pair = native_pty_system().openpty(size(80, 24)).unwrap();
        let child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let id = state.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let view = View::default();
        let session = start(id, pair.master, child, view.channel()).unwrap();
        state.insert(id, session.clone()).unwrap();
        (id, session, view)
    }

    fn pid(session: &Arc<Session>) -> Option<u32> {
        session
            .child
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|child| child.process_id())
    }

    fn alive(pid: u32) -> bool {
        killpg(Pid::from_raw(pid as i32), None).is_ok()
    }

    fn type_into(session: &Arc<Session>, data: &[u8], limit: Duration) -> io::Result<()> {
        let mutex = session.writer.clone();
        let mut writer = mutex.blocking_lock();
        write_within(&mut writer, data, limit)
    }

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
    fn document_reload_invalidates_generation() {
        let state = TerminalState::default();
        let generation = state.generation.load(Ordering::SeqCst);
        state.invalidate();
        assert_ne!(generation, state.generation.load(Ordering::SeqCst));
    }

    #[test]
    fn local_sessions_start_a_login_shell_of_the_current_user() {
        let cmd = command(Kind::Local, "");
        // `CommandBuilder` keeps the program as the first argument.
        let argv = cmd.get_argv();
        let login: std::ffi::OsString = "-l".into();
        assert!(
            std::path::Path::new(&argv[0]).is_absolute(),
            "{}",
            argv[0].to_string_lossy()
        );
        assert_eq!(&argv[1..], &[login][..]);
        if let Some(home) = std::env::var_os("HOME") {
            assert_eq!(cmd.get_cwd().map(std::ffi::OsString::from), Some(home));
        }
        assert!(
            command(Kind::Ssh, "web-1")
                .get_argv()
                .iter()
                .any(|arg| arg == "web-1")
        );
    }

    #[test]
    fn resizing_one_terminal_preserves_both_processes_and_the_other_pty_size() {
        let state = Arc::new(TerminalState::default());
        let report_size = "IFS= read -r line; stty size; IFS= read -r line";
        let (first_id, first, first_view) = open(&state, sh(report_size));
        let (second_id, second, second_view) = open(&state, sh(report_size));
        let first_pid = pid(&first).expect("first shell PID");
        let second_pid = pid(&second).expect("second shell PID");

        state
            .session(first_id)
            .unwrap()
            .master
            .lock()
            .unwrap()
            .resize(size(100, 33))
            .unwrap();

        for (session, view, expected) in [
            (&first, &first_view, b"33 100".as_slice()),
            (&second, &second_view, b"24 80".as_slice()),
        ] {
            view.wire(&session.flow);
            type_into(session, b"size\n", Duration::from_secs(2)).unwrap();
            assert!(eventually(Duration::from_secs(3), || view
                .text()
                .windows(expected.len())
                .any(|window| window == expected)));
        }
        assert_eq!(pid(&state.session(first_id).unwrap()), Some(first_pid));
        assert_eq!(pid(&state.session(second_id).unwrap()), Some(second_pid));
        state.invalidate();
    }

    // Regression: closing a tab used to kill and reap the process on the UI thread while
    // the reader had already stopped, which froze the window on macOS.
    #[test]
    fn closing_a_noisy_session_never_waits_and_leaves_the_other_alive() {
        // `yes` floods the PTY while nobody acknowledges the frames, so output is
        // always pending when the session is closed.
        let state = Arc::new(TerminalState::default());
        let (noisy, noisy_session, _) = open(&state, sh("exec yes"));
        let (quiet, quiet_session, view) = open(&state, sh("exec cat"));
        view.wire(&quiet_session.flow);
        // Only the state owns the noisy session, exactly like a closed tab.
        let noisy_pid = pid(&noisy_session).expect("process id");
        drop(noisy_session);

        let started = Instant::now();
        let closer = state.clone();
        let removed = within(Duration::from_secs(1), move || closer.remove(noisy));
        assert!(removed.is_some());
        within(Duration::from_millis(200), move || drop(removed));
        assert!(
            started.elapsed() < Duration::from_millis(200),
            "closing waited for the process: {:?}",
            started.elapsed()
        );

        // The reader keeps draining, so the killed process is reaped at once instead of
        // waiting for the kernel's timeout.
        assert!(
            eventually(Duration::from_secs(3), || !alive(noisy_pid)),
            "the closed process survived"
        );

        type_into(&quiet_session, b"still here\n", Duration::from_secs(2)).unwrap();
        assert!(
            eventually(Duration::from_secs(3), || {
                view.text()
                    .windows(b"still here".len())
                    .any(|window| window == b"still here")
            }),
            "the neighbouring session lost its terminal"
        );
        assert!(state.session(quiet).is_ok());
        assert!(state.session(noisy).is_err());
        state.invalidate();
    }

    #[test]
    fn input_a_stalled_shell_does_not_read_times_out_instead_of_hanging() {
        let state = Arc::new(TerminalState::default());
        let (_, session, _) = open(&state, sh("exec sleep 30"));
        // Lines fill the input queue of the cooked PTY; nobody reads them.
        let lines = "x\n".repeat(256 * 1024).into_bytes();
        let result = within(Duration::from_secs(3), {
            let session = session.clone();
            move || type_into(&session, &lines, Duration::from_millis(300))
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        // The writer is released again: the next attempt is refused the same way.
        assert!(type_into(&session, b"x\n", Duration::from_millis(100)).is_err());
        state.invalidate();
    }

    #[test]
    fn a_session_that_ends_by_itself_reports_its_exit_status() {
        let state = Arc::new(TerminalState::default());
        let (id, session, view) = open(&state, sh("printf done; sleep 0.2; exit 7"));
        view.wire(&session.flow);
        assert!(eventually(Duration::from_secs(5), || view.exit().is_some()), "no exit event");
        assert_eq!(view.exit(), Some(7));
        assert!(view.text().starts_with(b"done"));
        // Closing an exited tab only forgets it.
        let closer = state.clone();
        within(Duration::from_millis(500), move || closer.remove(id));
        assert!(state.session(id).is_err());
    }

    #[test]
    fn invalidate_stops_every_session_without_waiting() {
        let state = Arc::new(TerminalState::default());
        let sessions: Vec<_> = (0..3)
            .map(|_| open(&state, sh("exec sleep 30")))
            .map(|(_, session, _)| pid(&session).unwrap())
            .collect();
        let started = Instant::now();
        let closer = state.clone();
        within(Duration::from_secs(1), move || closer.invalidate());
        assert!(started.elapsed() < Duration::from_millis(200));
        assert!(
            eventually(Duration::from_secs(3), || sessions.iter().all(|&pid| !alive(pid))),
            "a process survived invalidate"
        );
        assert!(state.read().is_empty());
    }

    #[test]
    fn too_many_sessions_are_refused_without_stopping_the_running_ones() {
        let state = Arc::new(TerminalState::default());
        let (first, first_session, _) = open(&state, sh("exec sleep 30"));
        for _ in 1..MAX_SESSIONS {
            open(&state, sh("exec sleep 30"));
        }
        assert!(state.full());
        let pair = native_pty_system().openpty(size(80, 24)).unwrap();
        let child = pair.slave.spawn_command(sh("exec sleep 30")).unwrap();
        drop(pair.slave);
        let extra = start(999, pair.master, child, View::default().channel()).unwrap();
        let extra_pid = pid(&extra).unwrap();
        assert!(state.insert(999, extra).is_err());
        // The refused process is stopped and the running sessions are untouched.
        assert!(eventually(Duration::from_secs(3), || !alive(extra_pid)));
        assert!(state.read().len() == MAX_SESSIONS);
        assert!(pid(&state.session(first).unwrap()) == pid(&first_session));
        state.invalidate();
    }
}
