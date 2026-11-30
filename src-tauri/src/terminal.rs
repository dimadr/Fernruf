use portable_pty::{Child, CommandBuilder, MasterPty, PtySize, native_pty_system};
use std::io::{Read, Write};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU32, Ordering},
};
use tauri::{State, ipc::Channel};

type Process = Box<dyn Child + Send + Sync>;

#[derive(serde::Serialize, Clone)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalEvent {
    Output { data: Vec<u8> },
    Exit { code: u32 },
}

struct Session {
    id: u32,
    master: Box<dyn MasterPty + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    child: Arc<Mutex<Process>>,
    finished: Arc<AtomicBool>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
        }
    }
}

#[derive(Default)]
pub struct TerminalState {
    current: Mutex<Option<Session>>,
    next_id: AtomicU32,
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
    host: String,
    cols: u16,
    rows: u16,
    channel: Channel<TerminalEvent>,
) -> Result<u32, String> {
    if host.is_empty()
        || host.starts_with('-')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err("Invalid SSH alias".into());
    }

    let mut current = state.current.lock().map_err(|e| e.to_string())?;

    if current
        .as_ref()
        .is_some_and(|s| !s.finished.load(Ordering::Acquire))
    {
        return Err("Terminal already active".into());
    }

    current.take();

    let pair = native_pty_system()
        .openpty(size(cols, rows))
        .map_err(|e| e.to_string())?;

    let mut cmd = CommandBuilder::new("/usr/bin/ssh");

    for arg in [
        "-tt",
        "-o",
        "BatchMode=no",
        "-o",
        "AddKeysToAgent=1h",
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
        "ClearAllForwardings=yes",
        "-o",
        "ControlPath=none",
        "-o",
        "ControlMaster=no",
        "-o",
        "EscapeChar=none",
    ] {
        cmd.arg(arg);
    }

    cmd.arg(&host);
    cmd.env("TERM", "xterm-256color");

    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;

    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;

    let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;

    drop(pair.slave);

    let child = Arc::new(Mutex::new(child));
    let finished = Arc::new(AtomicBool::new(false));
    let worker_child = child.clone();
    let worker_finished = finished.clone();

    let id = state
        .next_id
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);

    *current = Some(Session {
        id,
        master: pair.master,
        writer: Arc::new(Mutex::new(writer)),
        child,
        finished,
    });

    std::thread::spawn(move || {
        let mut buffer = [0u8; 8192];

        loop {
            match reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    if channel
                        .send(TerminalEvent::Output {
                            data: buffer[..n].to_vec(),
                        })
                        .is_err()
                    {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }

        drop(reader);

        let code = match worker_child.lock() {
            Ok(mut child) => match child.try_wait() {
                Ok(Some(status)) => status.exit_code(),
                _ => {
                    let _ = child.kill();
                    child.wait().map(|s| s.exit_code()).unwrap_or(255)
                }
            },
            Err(_) => 255,
        };

        worker_finished.store(true, Ordering::Release);
        let _ = channel.send(TerminalEvent::Exit { code });
    });

    Ok(id)
}

#[tauri::command]
pub async fn terminal_write(
    state: State<'_, TerminalState>,
    id: u32,
    data: Vec<u8>,
) -> Result<(), String> {
    if data.len() > 65536 {
        return Err("Input too large".into());
    }

    let writer = {
        let current = state.current.lock().map_err(|e| e.to_string())?;

        current
            .as_ref()
            .filter(|s| s.id == id && !s.finished.load(Ordering::Acquire))
            .ok_or("No active terminal")?
            .writer
            .clone()
    };

    tauri::async_runtime::spawn_blocking(move || {
        let mut writer = writer.lock().map_err(|e| e.to_string())?;
        writer.write_all(&data).map_err(|e| e.to_string())?;
        writer.flush().map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn terminal_resize(
    state: State<'_, TerminalState>,
    id: u32,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    let current = state.current.lock().map_err(|e| e.to_string())?;

    current
        .as_ref()
        .filter(|s| s.id == id && !s.finished.load(Ordering::Acquire))
        .ok_or("No active terminal")?
        .master
        .resize(size(cols, rows))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn terminal_close(state: State<'_, TerminalState>, id: u32) -> Result<(), String> {
    let mut current = state.current.lock().map_err(|e| e.to_string())?;

    if current.as_ref().is_some_and(|s| s.id == id) {
        current.take();
    }

    Ok(())
}
