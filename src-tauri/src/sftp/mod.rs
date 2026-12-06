mod filesystem;
#[cfg(test)]
mod tests;
mod transfer;

use filesystem::{Directory, Entry, Kind, Remote};
use futures_util::future::{Either, select};
use russh_sftp::client::RawSftpSession;
use serde::{Deserialize, Serialize};
use std::{
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{State, ipc::Channel};
use tokio::{
    io::AsyncReadExt,
    process::Command,
    sync::{Semaphore, mpsc, watch},
};
use transfer::{Job, Update};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
fn check_name(s: &str) -> Result<()> {
    if s.is_empty() || s == "." || s == ".." || s.contains(['/', '\0']) || s.len() > 1024 {
        return Err("Некорректное имя объекта".into());
    }
    Ok(())
}
#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Side {
    Local,
    Remote,
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Action {
    List,
    Mkdir {
        name: String,
    },
    Rename {
        name: String,
        to: String,
    },
    Delete {
        names: Vec<String>,
        confirmed: bool,
    },
    Copy {
        names: Vec<String>,
        destination: String,
    },
}
#[derive(Deserialize)]
pub struct Request {
    side: Side,
    path: Option<String>,
    action: Action,
}
#[derive(Serialize)]
pub struct Listing {
    path: String,
    entries: Vec<Entry>,
}
impl Request {
    async fn execute(self, remote: Option<&Remote>, job: &mut Job) -> Result<Option<Listing>> {
        job.check()?;
        let source = Directory::root(self.side, self.path.as_deref(), remote).await?;
        match self.action {
            Action::List => {
                return Ok(Some(Listing {
                    path: source.path().into(),
                    entries: source.entries().await?,
                }));
            }
            Action::Mkdir { name } => source.mkdir(&name).await?,
            Action::Rename { name, to } => {
                check_name(&name)?;
                check_name(&to)?;
                if name != to {
                    let source_kind = source.stat(&name).await?.ok_or("Источник исчез")?.kind;
                    let replace = job.replace(&source, &to).await?;
                    if replace && source_kind != Kind::File {
                        return Err("Заменить файл можно только обычным файлом".into());
                    }
                    job.check()?;
                    source.rename(&name, &to, replace).await?;
                }
            }
            Action::Delete { names, confirmed } => {
                if !confirmed {
                    return Err("Требуется подтверждение удаления".into());
                }
                validate_selection(&names)?;
                for name in names {
                    job.delete(&source, &name, 0).await?;
                }
            }
            Action::Copy { names, destination } => {
                validate_selection(&names)?;
                let target = if self.side == Side::Local {
                    Side::Remote
                } else {
                    Side::Local
                };
                let dest = Directory::root(target, Some(&destination), remote).await?;
                for name in names {
                    job.copy(&source, &dest, &name, 0).await?;
                }
            }
        }
        Ok(None)
    }
}
fn validate_selection(names: &[String]) -> Result<()> {
    if names.is_empty() || names.len() > filesystem::DIR_LIMIT {
        return Err("Некорректное выделение".into());
    }
    for name in names {
        check_name(name)?
    }
    Ok(())
}

fn ssh(host: &str) -> Result<Command> {
    if !crate::ssh_runner::valid_alias(host) {
        return Err("Некорректный SSH-алиас".into());
    }
    subsystem_command(host, 22, None)
}

// Sync connects to a user-supplied host rather than an alias. Options are passed as separate
// arguments and `--` terminates option parsing, so no field is ever interpreted as a flag.
pub(crate) fn subsystem_command(host: &str, port: u16, user: Option<&str>) -> Result<Command> {
    let valid_host = !host.is_empty()
        && host.len() <= 255
        && !host.starts_with('-')
        && host.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'[' | b']' | b'%')
        });
    let valid_user = user.is_none_or(|user| {
        !user.is_empty()
            && user.len() <= 64
            && !user.starts_with('-')
            && user
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    });
    if !valid_host || !valid_user || port == 0 {
        return Err("Некорректные параметры SFTP-сервера".into());
    }
    let mut c = Command::new("/usr/bin/ssh");
    c.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "RemoteCommand=none",
        "-o",
        "RequestTTY=no",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ForwardX11=no",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "ControlMaster=no",
        "-o",
        "ControlPath=none",
        "-o",
        "ForkAfterAuthentication=no",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=2",
    ]);
    if user.is_some() || port != 22 {
        c.arg("-p").arg(port.to_string());
    }
    if let Some(user) = user {
        c.arg("-l").arg(user);
    }
    c.args(["-s", "--", host, "sftp"]);
    Ok(c)
}
async fn perform(command: Option<Command>, req: Request, job: &mut Job) -> Result<Option<Listing>> {
    let mut stop = job.stop.clone();
    job.check()?;
    let mut child = None;
    let mut stderr_task = None;
    let mut wire = None;
    if let Some(mut c) = command {
        let mut p = c
            .process_group(0)
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let mut stderr = p.stderr.take().unwrap();
        stderr_task = Some(tokio::spawn(async move {
            let mut first = Vec::new();
            let _ = (&mut stderr).take(4096).read_to_end(&mut first).await;
            let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
            first
        }));
        let pipes = tokio::io::join(p.stdout.take().unwrap(), p.stdin.take().unwrap());
        wire = Some(Arc::new(RawSftpSession::new(pipes)));
        child = Some(p);
    }
    let work = async {
        let server = if let Some(w) = &wire {
            let v = tokio::time::timeout(Duration::from_secs(20), w.init()).await??;
            if v.version != 3 {
                return Err("Сервер не поддерживает SFTP v3".into());
            }
            Some(Remote {
                wire: w.clone(),
                replace: v
                    .extensions
                    .get("posix-rename@openssh.com")
                    .is_some_and(|v| v == "1"),
            })
        } else {
            None
        };
        req.execute(server.as_ref(), job).await
    };
    let result = match select(Box::pin(stop.changed()), Box::pin(work)).await {
        Either::Left(_) => Err("Операция отменена".into()),
        Either::Right((result, _)) => result,
    };
    if let Some((dir, name)) = job.partial.take() {
        let _ = tokio::time::timeout(Duration::from_secs(1), dir.remove(&name, false)).await;
    }
    drop(wire);
    if let Some(mut p) = child {
        crate::process_group::kill_owned(p.id());
        let _ = p.start_kill();
        p.wait().await?;
    }
    if let Some(mut t) = stderr_task {
        match tokio::time::timeout(Duration::from_millis(250), &mut t).await {
            Ok(Ok(bytes)) if result.is_err() && !*stop.borrow() && !bytes.is_empty() => {
                let detail = String::from_utf8_lossy(&bytes);
                return Err(format!("{} · {}", result.err().unwrap(), detail.trim()).into());
            }
            Err(_) => t.abort(),
            _ => {}
        }
    }
    result
}

struct Active {
    op: u32,
    stop: watch::Sender<bool>,
    answer: mpsc::Sender<(u32, bool)>,
}
#[derive(Default)]
struct Panel {
    id: u32,
    host: Option<String>,
    active: Option<Active>,
    closing: bool,
}
impl Panel {
    fn reset(&mut self) {
        if let Some(a) = self.active.take() {
            a.stop.send_replace(true);
        }
        self.host = None;
    }
}
#[derive(Default)]
pub struct Manager(Mutex<Panel>);
// A replacement panel can open while its predecessor is reaping its SSH child.
static SLOTS: Semaphore = Semaphore::const_new(2);
impl Manager {
    pub fn invalidate(&self, closing: bool) {
        {
            let mut panel = self.0.lock().unwrap();
            panel.reset();
            panel.closing |= closing;
        }
    }

    pub async fn drain(&self) {
        let _drained = SLOTS.acquire_many(2).await;
    }
}
#[tauri::command]
pub fn sftp_open(
    host: String,
    state: State<'_, Manager>,
    lock: State<'_, crate::applock::AppLock>,
) -> std::result::Result<u32, String> {
    lock.guard(std::time::Instant::now())?;
    if !crate::ssh_runner::valid_alias(&host) {
        return Err("Некорректный SSH-алиас".into());
    }
    let mut panel = state.0.lock().unwrap();
    if panel.closing {
        return Err("Приложение закрывается".into());
    }
    panel.reset();
    panel.id = panel.id.wrapping_add(1);
    panel.host = Some(host);
    Ok(panel.id)
}
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Control {
    Close,
    Cancel { op: u32 },
    Answer { op: u32, ticket: u32, replace: bool },
}
#[tauri::command]
pub fn sftp_control(id: u32, control: Control, state: State<'_, Manager>) {
    let mut p = state.0.lock().unwrap();
    if p.id != id {
        return;
    }
    match control {
        Control::Close => p.reset(),
        Control::Cancel { op } => {
            if let Some(a) = p.active.as_ref().filter(|a| a.op == op) {
                a.stop.send_replace(true);
            }
        }
        Control::Answer {
            op,
            ticket,
            replace,
        } => {
            if let Some(a) = p.active.as_ref().filter(|a| a.op == op) {
                let _ = a.answer.try_send((ticket, replace));
            }
        }
    }
}
#[tauri::command]
pub async fn sftp_run(
    id: u32,
    op: u32,
    request: Request,
    updates: Channel<Update>,
    state: State<'_, Manager>,
    lock: State<'_, crate::applock::AppLock>,
) -> std::result::Result<Option<Listing>, String> {
    lock.guard(std::time::Instant::now())?;
    let (permit, host, stop, answers) = {
        let mut p = state.0.lock().unwrap();
        let host = p
            .host
            .clone()
            .filter(|_| p.id == id && !p.closing)
            .ok_or("Панель закрыта")?;
        if p.active.is_some() {
            return Err("Операция ещё выполняется".into());
        }
        let permit = SLOTS
            .try_acquire()
            .map_err(|_| "Дождитесь завершения предыдущей операции")?;
        let (tx, rx) = watch::channel(false);
        let (answer, answers) = mpsc::channel(1);
        p.active = Some(Active {
            op,
            stop: tx,
            answer,
        });
        (permit, host, rx, answers)
    };
    let runtime = tokio::runtime::Handle::current();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        runtime
            .block_on(async move {
                let command = if request.side == Side::Remote
                    || matches!(request.action, Action::Copy { .. })
                {
                    Some(ssh(&host)?)
                } else {
                    None
                };
                let notification = stop.clone();
                let mut job = Job {
                    stop,
                    answers,
                    notify: Box::new(move |u| {
                        if *notification.borrow() {
                            return Err("Операция отменена".into());
                        }
                        updates.send(u)?;
                        Ok(())
                    }),
                    partial: None,
                    visited: 0,
                    ticket: 0,
                    last_update: Instant::now() - Duration::from_secs(1),
                };
                perform(command, request, &mut job).await
            })
            .map_err(|e| e.to_string())
    })
    .await;
    let mut p = state.0.lock().unwrap();
    if p.id != id || !p.active.as_ref().is_some_and(|a| a.op == op) {
        return Err("Панель закрыта".into());
    }
    p.active = None;
    result.map_err(|e| e.to_string())?
}
