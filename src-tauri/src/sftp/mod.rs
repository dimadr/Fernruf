mod filesystem;
mod rename;
#[cfg(all(test, unix))]
mod tests;
#[cfg(all(test, windows))]
mod tests_windows;
mod transfer;
mod upload;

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
    Recover { name: String },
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
    warning: Option<String>,
}
impl Request {
    async fn execute(self, remote: Option<&Remote>, job: &mut Job) -> Result<Option<Listing>> {
        job.check()?;
        let source = Directory::root(self.side, self.path.as_deref(), remote).await?;
        match self.action {
            Action::List => {
                let mut entries = source.entries().await?;
                let warning = match &source {
                    Directory::Remote { path, server } => upload::finalize(server, path, job)
                        .await
                        .err()
                        .map(|e| e.to_string()),
                    #[cfg(windows)]
                    Directory::Local { .. } => {
                        let (changed, warning) = source.local_recover(&entries)?;
                        if changed {
                            entries = source.entries().await?;
                        }
                        warning
                    }
                    #[cfg(not(windows))]
                    Directory::Local { .. } => None,
                };
                return Ok(Some(Listing {
                    path: source.path().into(),
                    entries,
                    warning,
                }));
            }
            Action::Recover { name } => {
                let Directory::Remote { path, server } = &source else {
                    return Err("Recovery requires a remote directory".into());
                };
                upload::recover(server, path, &name, job).await?;
            }
            Action::Mkdir { name } => source.mkdir(&name).await?,
            Action::Rename { name, to } => {
                check_name(&name)?;
                check_name(&to)?;
                if name != to {
                    let source_kind = source.stat(&name).await?.ok_or("Источник исчез")?.kind;
                    if let Directory::Remote { server, .. } = &source {
                        if let Some(dest) = source.stat(&to).await? {
                            if source_kind != Kind::File || dest.kind != Kind::File {
                                return Err("Замена допускается только для обычных файлов".into());
                            }
                            rename::replace(server, &source, &name, &to, job).await?;
                        } else {
                            job.check()?;
                            source.rename(&name, &to, false).await?;
                        }
                        return Ok(None);
                    }
                    #[cfg(windows)]
                    let pinned = if matches!(source, Directory::Local { .. }) {
                        match source.stat(&to).await? {
                            Some(entry) if entry.kind == Kind::File => {
                                source.local_stamp(&to)?
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };
                    let replace = job.replace(&source, &to).await?.is_some();
                    if replace && source_kind != Kind::File {
                        return Err("Заменить файл можно только обычным файлом".into());
                    }
                    job.check()?;
                    #[cfg(windows)]
                    if replace {
                        if let (Directory::Local { .. }, Some(pin)) = (&source, pinned) {
                            source.local_rename_checked(&name, &to, &pin)?;
                            return Ok(None);
                        }
                        return Err("Назначение изменилось. Выберите свободное имя.".into());
                    }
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

pub(crate) fn subsystem_command(host: &str, evaluate: bool) -> Result<Command> {
    if !crate::ssh_runner::valid_alias(host) {
        return Err("Invalid SSH alias".into());
    }
    let mut c = Command::new(crate::platform::openssh::program("ssh"));
    if evaluate { c.arg("-G"); }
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
        "IdentitiesOnly=yes",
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
        #[cfg(unix)]
        c.process_group(0);
        #[cfg(windows)]
        c.creation_flags(0x0800_0000);
        let mut p = c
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
    let cooperative = matches!(req.action, Action::Recover { .. } | Action::Rename { .. })
        || req.side == Side::Local && matches!(req.action, Action::Copy { .. });
    let work = async {
        let server = if let Some(w) = &wire {
            let v = tokio::time::timeout(Duration::from_secs(20), w.init()).await??;
            if v.version != 3 {
                return Err("Сервер не поддерживает SFTP v3".into());
            }
            Some(Remote {
                wire: w.clone(),
                checked_rename: ["hardlink@openssh.com", "posix-rename@openssh.com"]
                    .iter()
                    .all(|ext| v.extensions.get(*ext).is_some_and(|version| version == "1")),
                copy_data: v.extensions.get("copy-data").is_some_and(|version| version == "1"),
            })
        } else {
            None
        };
        req.execute(server.as_ref(), job).await
    };
    // Upload cancellation is cooperative: never drop a future between capturing
    // an existing destination and restoring or publishing its directory entry.
    let result = if cooperative { work.await } else { match select(Box::pin(stop.changed()), Box::pin(work)).await {
        Either::Left(_) => Err("Операция отменена".into()),
        Either::Right((result, _)) => result,
    } };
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
    app: tauri::AppHandle,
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
    let data_dir = crate::platform::paths::data_dir(&app);
    let runtime = tokio::runtime::Handle::current();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let _access = crate::backup::transaction::access()?;
        runtime
            .block_on(async move {
                let command = if request.side == Side::Remote
                    || matches!(request.action, Action::Copy { .. })
                {
                    crate::ssh_config::require_configured(&host)?;
                    Some(subsystem_command(&host, false)?)
                } else {
                    None
                };
                let notification = stop.clone();
                let mut job = Job {
                    host,
                    data_dir: data_dir?,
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
