use russh_sftp::{
    client::RawSftpSession,
    client::error::Error,
    protocol::{FileAttributes, OpenFlags, StatusCode},
};
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    task::JoinHandle,
};
use uuid::Uuid;

use crate::sftp::subsystem_command;

const MAX_CONTAINER: u64 = 8 * 1024 * 1024;
const CHUNK: usize = 32 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const LOCK_RETRY: Duration = Duration::from_millis(250);

#[derive(Default)]
pub struct RemoteInfo {
    pub container_size: Option<u64>,
}

fn parent(path: &str) -> Option<&str> {
    let (parent, name) = path.rsplit_once('/')?;
    if name.is_empty() {
        return None;
    }
    Some(if parent.is_empty() { "/" } else { parent })
}

fn lock_path(path: &str) -> String {
    format!("{path}.lock")
}

/// The test transport stores the remote lock namespace in a local directory.
/// Marker names use `/` because they are remote paths; the Windows filesystem
/// needs the native separator, and a verbatim `\\?\` path keeps the slash.
#[cfg(all(test, windows))]
fn local_path(path: &str) -> std::borrow::Cow<'_, str> {
    if path.contains('/') {
        path.replace('/', "\\").into()
    } else {
        path.into()
    }
}

#[cfg(all(test, not(windows)))]
fn local_path(path: &str) -> std::borrow::Cow<'_, str> {
    path.into()
}

// A single exclusive hardlink creates the lock with its complete owner marker.
struct RemoteLock {
    path: String,
    owner: String,
    acquire_stage: String,
    marker: String,
    retired: String,
    retired_marker: String,
    staged: String,
}
impl RemoteLock {
    fn new(container: &str, token: &str) -> Result<Self, String> {
        Uuid::parse_str(token).map_err(|_| "Повреждён идентификатор блокировки")?;
        let path = lock_path(container);
        let retired = format!("{path}.released-{token}");
        Ok(Self {
            owner: format!("fernruf-sync-lock:{token}"),
            acquire_stage: format!("{path}.owner-{token}"),
            marker: format!("{path}/{token}"),
            staged: format!("{container}.tmp-{token}"),
            retired_marker: format!("{retired}/{token}"),
            path,
            retired,
        })
    }
}

enum LockOwner {
    Absent,
    Current,
    Legacy,
    Other,
}

fn missing(error: &Error) -> bool {
    matches!(error, Error::Status(s) if s.status_code == StatusCode::NoSuchFile)
}

fn temp_path(path: &str) -> String {
    format!("{path}.tmp-{}", Uuid::new_v4())
}

pub fn valid_remote_path(path: &str) -> bool {
    // Sync tests use the local transport with native Windows paths; production
    // still requires an absolute POSIX path on the remote server.
    #[cfg(all(test, windows))]
    if std::path::Path::new(path).is_absolute()
        && (path.starts_with(r"\\?\")
            || (path.len() > 2 && path.as_bytes()[1] == b':'))
    {
        return true;
    }
    path.len() > 1
        && path.len() <= 4096
        && path.starts_with('/')
        && !path.ends_with('/')
        && !path.contains('\0')
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .filter(|part| !part.is_empty())
            .all(|part| part != "." && part != "..")
        && parent(path).is_some()
}

fn stderr_line(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes)
        .lines()
        .rev()
        .find(|line| !line.trim().is_empty())
        .map(|line| line.trim().chars().take(512).collect())
        .unwrap_or_default()
}

async fn collect_stderr(mut stderr: tokio::process::ChildStderr) -> Vec<u8> {
    let mut head = Vec::new();
    let _ = (&mut stderr).take(8192).read_to_end(&mut head).await;
    let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
    head
}

struct Connection {
    child: Child,
    wire: Arc<RawSftpSession>,
    stderr: Option<JoinHandle<Vec<u8>>>,
}

impl Connection {
    async fn reap(&mut self) -> String {
        crate::process_group::kill_owned(self.child.id());
        let _ = self.child.start_kill();
        let _ = self.child.wait().await;
        if let Some(task) = self.stderr.as_mut() {
            if let Ok(Ok(bytes)) = tokio::time::timeout(Duration::from_millis(500), task).await {
                self.stderr = None;
                return stderr_line(&bytes);
            }
        }
        String::new()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        // Also covers cancellation during SFTP negotiation or while reaping.
        crate::process_group::kill_owned(self.child.id());
        if let Some(stderr) = self.stderr.take() {
            stderr.abort();
        }
    }
}

pub struct SftpRemote {
    connection: Option<Connection>,
    fsync: bool,
    hardlink: bool,
}

impl SftpRemote {
    pub async fn connect(alias: &str) -> Result<Self, String> {
        crate::ssh_config::require_configured(alias)?;
        let command = subsystem_command(alias, false).map_err(|error| error.to_string())?;
        Self::spawn(command).await
    }

    async fn spawn(mut command: Command) -> Result<Self, String> {
        #[cfg(unix)]
        let command = command.process_group(0);
        let mut child = command
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Не удалось запустить OpenSSH: {e}"))?;
        let stderr = child.stderr.take().expect("piped stderr");
        let stderr = tokio::spawn(collect_stderr(stderr));
        let pipes = tokio::io::join(
            child.stdout.take().expect("piped stdout"),
            child.stdin.take().expect("piped stdin"),
        );
        let mut connection = Connection {
            child,
            wire: Arc::new(RawSftpSession::new(pipes)),
            stderr: Some(stderr),
        };
        let init = tokio::time::timeout(CONNECT_TIMEOUT, connection.wire.init()).await;
        let version = match init {
            Ok(Ok(version)) => version,
            Ok(Err(error)) => {
                let detail = connection.reap().await;
                return Err(with_detail(
                    "Не удалось установить SFTP-соединение",
                    &detail,
                    error.to_string(),
                ));
            }
            Err(_) => {
                let detail = connection.reap().await;
                return Err(with_detail(
                    "Истекло время ожидания SFTP-соединения",
                    &detail,
                    String::new(),
                ));
            }
        };
        if version.version != 3 {
            let detail = connection.reap().await;
            return Err(with_detail(
                "Сервер не поддерживает SFTP v3",
                &detail,
                String::new(),
            ));
        }
        let supports = |name| version.extensions.get(name).is_some_and(|v| v == "1");
        let replace = supports("posix-rename@openssh.com");
        if !replace {
            let detail = connection.reap().await;
            return Err(with_detail(
                "SFTP-сервер не поддерживает атомарную замену файлов",
                &detail,
                String::new(),
            ));
        }
        Ok(Self {
            connection: Some(connection),
            fsync: supports("fsync@openssh.com"),
            hardlink: supports("hardlink@openssh.com"),
        })
    }

    #[cfg(test)]
    pub(crate) async fn spawn_for_test(command: Command) -> Result<Self, String> {
        Self::spawn(command).await
    }

    fn connection(&self) -> Result<&Connection, String> {
        self.connection
            .as_ref()
            .ok_or_else(|| "SFTP-соединение закрыто".to_string())
    }

    pub async fn close(&mut self) -> Result<(), String> {
        if let Some(mut connection) = self.connection.take() {
            connection.reap().await;
        }
        Ok(())
    }

    async fn open(
        &self,
        path: &str,
        flags: OpenFlags,
        permissions: Option<u32>,
    ) -> Result<russh_sftp::protocol::SftpHandle, String> {
        Ok(self
            .connection()?
            .wire
            .open(
                path,
                flags,
                FileAttributes {
                    permissions,
                    ..Default::default()
                },
            )
            .await
            .map_err(|e| format!("SFTP OPEN: {e}"))?
            .handle)
    }

    async fn write_all(
        &self,
        handle: &russh_sftp::protocol::SftpHandle,
        bytes: &[u8],
    ) -> Result<(), String> {
        let wire = &self.connection()?.wire;
        let mut offset = 0u64;
        for chunk in bytes.chunks(CHUNK) {
            wire.write(handle, offset, chunk.to_vec())
                .await
                .map_err(|e| format!("SFTP WRITE: {e}"))?;
            offset += chunk.len() as u64;
        }
        Ok(())
    }

    async fn remove_quiet(&self, path: &str) {
        if let Ok(connection) = self.connection() {
            let _ = connection.wire.remove(path.to_string()).await;
        }
    }

    async fn read_file(&self, path: &str, limit: u64) -> Result<Vec<u8>, String> {
        let wire = &self.connection()?.wire;
        let handle = self.open(path, OpenFlags::READ, None).await?;
        let mut data = Vec::new();
        let mut offset = 0u64;
        loop {
            match wire.read(&handle, offset, CHUNK as u32).await {
                Ok(packet) => {
                    if packet.data.is_empty() || packet.data.len() > CHUNK {
                        let _ = wire.close(&handle).await;
                        return Err("Некорректный блок SFTP".into());
                    }
                    offset += packet.data.len() as u64;
                    if offset > limit {
                        let _ = wire.close(&handle).await;
                        return Err("Файл синхронизации слишком велик".into());
                    }
                    data.extend_from_slice(&packet.data);
                }
                Err(Error::Status(status)) if status.status_code == StatusCode::Eof => break,
                Err(error) => {
                    let _ = wire.close(&handle).await;
                    return Err(format!("SFTP READ: {error}"));
                }
            }
        }
        let _ = wire.close(&handle).await;
        Ok(data)
    }
}

fn with_detail(prefix: &str, stderr: &str, detail: String) -> String {
    let detail = if stderr.is_empty() {
        detail
    } else {
        stderr.into()
    };
    if detail.is_empty() {
        prefix.into()
    } else {
        format!("{prefix}: {detail}")
    }
}

#[cfg(test)]
#[derive(PartialEq, Eq)]
pub(super) enum LockFault {
    BeforeAcquire,
    MarkerWrite,
    AcquireReply,
    ReleaseReply,
    LegacyRmdir,
}

#[cfg(test)]
pub struct LocalRemote {
    pub fail_read: bool,
    pub fault: Option<LockFault>,
    pub hold_read: Option<tokio::sync::oneshot::Sender<()>>,
    pub hold_release: bool,
    pub fail_write: bool,
    pub ops: Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
impl Default for LocalRemote {
    fn default() -> Self {
        Self {
            fail_read: false,
            fault: None,
            hold_read: None,
            hold_release: false,
            fail_write: false,
            ops: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }
}

#[cfg(test)]
impl LocalRemote {
    fn lock_step(&mut self, step: LockFault) -> Result<(), String> {
        if self.fault.as_ref() == Some(&step) {
            self.fault = None;
            return Err("Синтетический сбой блокировки".into());
        }
        Ok(())
    }

    fn touched(&self) {
        self.ops.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn info(&self, path: &str) -> RemoteInfo {
        let size = std::fs::metadata(path)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len());
        RemoteInfo {
            container_size: size,
        }
    }
}

pub enum Transport {
    Sftp(SftpRemote),
    #[cfg(test)]
    Local(LocalRemote),
}

impl Transport {
    pub async fn read(&mut self, path: &str) -> Result<Option<Vec<u8>>, String> {
        match self {
            Self::Sftp(remote) => {
                let wire = &remote.connection()?.wire;
                let attrs = match wire.lstat(path.to_string()).await {
                    Ok(attrs) => attrs.attrs,
                    Err(Error::Status(status)) if status.status_code == StatusCode::NoSuchFile => {
                        return Ok(None);
                    }
                    Err(error) => return Err(format!("SFTP STAT: {error}")),
                };
                if !attrs.is_regular() {
                    return Err("Путь синхронизации не является обычным файлом".into());
                }
                let size = attrs.size.unwrap_or(0);
                if size > MAX_CONTAINER {
                    return Err("Файл синхронизации слишком велик".into());
                }
                let bytes = remote.read_file(path, MAX_CONTAINER).await?;
                if attrs.size.is_some_and(|size| size != bytes.len() as u64) {
                    return Err("Размер контейнера изменился при чтении".into());
                }
                Ok(Some(bytes))
            }
            #[cfg(test)]
            Self::Local(remote) => {
                remote.touched();
                if let Some(entered) = remote.hold_read.take() {
                    let _ = entered.send(());
                    std::future::pending::<()>().await;
                }
                if remote.fail_read {
                    return Err("Сервер недоступен".into());
                }
                match std::fs::read(path) {
                    Ok(bytes) if bytes.len() as u64 > MAX_CONTAINER => {
                        Err("Файл синхронизации слишком велик".into())
                    }
                    Ok(bytes) => Ok(Some(bytes)),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                    Err(error) => Err(error.to_string()),
                }
            }
        }
    }

    pub async fn write_atomic(
        &mut self,
        path: &str,
        token: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        let temp = RemoteLock::new(path, token)?.staged;
        match self {
            Self::Sftp(remote) => {
                let handle = remote
                    .open(
                        &temp,
                        OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                        Some(0o600),
                    )
                    .await?;
                let result = async {
                    remote.write_all(&handle, bytes).await?;
                    if remote.fsync {
                        remote
                            .connection()?
                            .wire
                            .fsync(&handle)
                            .await
                            .map_err(|e| format!("SFTP FSYNC: {e}"))?;
                    }
                    remote
                        .connection()?
                        .wire
                        .close(&handle)
                        .await
                        .map_err(|e| format!("SFTP CLOSE: {e}"))?;
                    remote
                        .connection()?
                        .wire
                        .posix_rename(temp.clone(), path.to_string())
                        .await
                        .map_err(|e| format!("SFTP RENAME: {e}"))?;
                    Ok::<(), String>(())
                }
                .await;
                if result.is_err() {
                    remote.remove_quiet(&temp).await;
                }
                result
            }
            #[cfg(test)]
            Self::Local(remote) => {
                remote.touched();
                let result = (|| {
                    use std::io::Write;
                    let mut file = std::fs::OpenOptions::new()
                        .create_new(true)
                        .write(true)
                        .open(&temp)?;
                    file.write_all(bytes)?;
                    file.sync_all()?;
                    if remote.fail_write {
                        return Err(std::io::Error::other("соединение прервано"));
                    }
                    std::fs::rename(&temp, path)?;
                    Ok(())
                })();
                if result.is_err() {
                    let _ = std::fs::remove_file(&temp);
                }
                result.map_err(|e: std::io::Error| e.to_string())
            }
        }
    }

    pub async fn acquire_lock(
        &mut self,
        path: &str,
        token: &str,
        wait: Duration,
    ) -> Result<(), String> {
        let lock = RemoteLock::new(path, token)?;
        if matches!(self.owner(&lock).await?, LockOwner::Current) {
            return Ok(());
        }
        let deadline = tokio::time::Instant::now() + wait;
        self.prepare_lock(&lock).await?;
        loop {
            let created = match self {
                Self::Sftp(remote) => {
                    let wire = &remote.connection()?.wire;
                    match wire.hardlink(&lock.acquire_stage, &lock.path).await {
                        Ok(_) => true,
                        Err(Error::Status(s)) if s.status_code == StatusCode::Failure => false,
                        Err(e) => return Err(format!("SFTP LOCK: {e}")),
                    }
                }
                #[cfg(test)]
                Self::Local(remote) => {
                    remote.touched();
                    let created = match std::fs::hard_link(&lock.acquire_stage, &lock.path) {
                        Ok(()) => true,
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
                        Err(e) => return Err(e.to_string()),
                    };
                    if created {
                        remote.lock_step(LockFault::AcquireReply)?;
                    }
                    created
                }
            };
            match self.owner(&lock).await? {
                LockOwner::Current => return Ok(()),
                LockOwner::Other if !created => {}
                LockOwner::Absent if !created && tokio::time::Instant::now() < deadline => {}
                _ => return Err("Не удалось подтвердить создание блокировки SFTP".into()),
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(
                    "Каталог синхронизации занят. Проверьте владельца .lock (см. SYNC.md)".into(),
                );
            }
            tokio::time::sleep_until(deadline.min(tokio::time::Instant::now() + LOCK_RETRY)).await;
        }
    }

    async fn prepare_lock(&mut self, lock: &RemoteLock) -> Result<(), String> {
        if self.owner_file(&lock.acquire_stage, &lock.owner).await? {
            return Ok(());
        }
        // A failed write must not leave the authoritative staging name
        // occupied. No client can link this temporary file into the live lock.
        let temp = temp_path(&lock.acquire_stage);
        match self {
            Self::Sftp(remote) => {
                if !remote.hardlink {
                    return Err("SFTP-сервер не поддерживает hardlink@openssh.com для безопасной блокировки".into());
                }
                let handle = remote
                    .open(
                        &temp,
                        OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                        Some(0o600),
                    )
                    .await?;
                let wire = &remote.connection()?.wire;
                let result = async {
                    let written = remote.write_all(&handle, lock.owner.as_bytes()).await;
                    let closed = wire.close(handle).await;
                    written?;
                    closed.map_err(|e| e.to_string())?;
                    wire.rename(&temp, &lock.acquire_stage)
                        .await
                        .map_err(|e| e.to_string())?;
                    Ok::<(), String>(())
                }
                .await;
                if result.is_err() {
                    remote.remove_quiet(&temp).await;
                }
                result?;
            }
            #[cfg(test)]
            Self::Local(remote) => {
                use std::io::Write;
                remote.lock_step(LockFault::BeforeAcquire)?;
                let result = (|| {
                    let mut file = std::fs::File::create_new(&temp).map_err(|e| e.to_string())?;
                    remote.lock_step(LockFault::MarkerWrite)?;
                    file.write_all(lock.owner.as_bytes())
                        .map_err(|e| e.to_string())?;
                    std::fs::rename(&temp, &lock.acquire_stage).map_err(|e| e.to_string())
                })();
                if result.is_err() {
                    let _ = std::fs::remove_file(&temp);
                }
                result?;
            }
        }
        Ok(())
    }

    async fn owner_file(&self, path: &str, owner: &str) -> Result<bool, String> {
        #[cfg(test)]
        let path = &*local_path(path);
        let expected = owner.len() as u64;
        match self {
            Self::Sftp(remote) => {
                let wire = &remote.connection()?.wire;
                match wire.lstat(path).await {
                    Ok(a) if a.attrs.is_regular() && a.attrs.size == Some(expected) => {
                        Ok(remote.read_file(path, expected).await? == owner.as_bytes())
                    }
                    Ok(_) => Ok(false),
                    Err(e) if missing(&e) => Ok(false),
                    Err(e) => Err(e.to_string()),
                }
            }
            #[cfg(test)]
            Self::Local(_) => match std::fs::symlink_metadata(path) {
                Ok(a) if a.is_file() && a.len() == expected => std::fs::read(path)
                    .map(|bytes| bytes == owner.as_bytes())
                    .map_err(|e| e.to_string()),
                Ok(_) => Ok(false),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e.to_string()),
            },
        }
    }

    async fn owner(&self, lock: &RemoteLock) -> Result<LockOwner, String> {
        let directory = match self {
            Self::Sftp(remote) => {
                let wire = &remote.connection()?.wire;
                match wire.lstat(&lock.path).await {
                    Ok(a) => a.attrs.is_dir(),
                    Err(e) if missing(&e) => return Ok(LockOwner::Absent),
                    Err(e) => return Err(e.to_string()),
                }
            }
            #[cfg(test)]
            Self::Local(_) => match std::fs::symlink_metadata(&lock.path) {
                Ok(a) => a.is_dir(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LockOwner::Absent),
                Err(e) => return Err(e.to_string()),
            },
        };
        if directory {
            if self.regular_marker(&lock.marker).await? {
                return Ok(LockOwner::Legacy);
            }
        } else if self.owner_file(&lock.path, &lock.owner).await? {
            return Ok(LockOwner::Current);
        }
        Ok(LockOwner::Other)
    }

    async fn unlink(&self, path: &str) -> Result<(), String> {
        match self {
            Self::Sftp(remote) => match remote.connection()?.wire.remove(path).await {
                Ok(_) => Ok(()),
                Err(e) if missing(&e) => Ok(()),
                Err(e) => Err(e.to_string()),
            },
            #[cfg(test)]
            Self::Local(_) => match std::fs::remove_file(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            },
        }
    }

    async fn regular_marker(&self, path: &str) -> Result<bool, String> {
        #[cfg(test)]
        let path = &*local_path(path);
        match self {
            Self::Sftp(remote) => match remote.connection()?.wire.lstat(path).await {
                Ok(a) => Ok(a.attrs.is_regular()),
                Err(e) if missing(&e) => Ok(false),
                Err(e) => Err(e.to_string()),
            },
            #[cfg(test)]
            Self::Local(_) => match std::fs::symlink_metadata(path) {
                Ok(a) => Ok(a.is_file()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(e) => Err(e.to_string()),
            },
        }
    }

    // Only the device which durably recorded this random marker can recover
    // its previous operation. Its local process lock is held throughout recovery.
    pub async fn owns_recovery(&self, path: &str, token: &str) -> Result<bool, String> {
        let lock = RemoteLock::new(path, token)?;
        Ok(matches!(
            self.owner(&lock).await?,
            LockOwner::Current | LockOwner::Legacy
        ) || self.owner_file(&lock.acquire_stage, &lock.owner).await?
            || self.retired_marker(&lock).await?)
    }

    pub async fn recover_lock(&mut self, path: &str, token: &str) -> Result<(), String> {
        self.release_lock(path, token).await
    }

    pub async fn release_lock(&mut self, path: &str, token: &str) -> Result<(), String> {
        let lock = RemoteLock::new(path, token)?;
        #[cfg(test)]
        if let Self::Local(remote) = self {
            if std::mem::take(&mut remote.hold_release) {
                std::future::pending::<()>().await;
            }
        }
        // A pending hardlink can either win before this unlink or fail after
        // it. Inspect the live lock only once that acquire has been fenced.
        if self.owner_file(&lock.acquire_stage, &lock.owner).await? {
            self.unlink(&lock.acquire_stage).await?;
        }
        match self.owner(&lock).await? {
            LockOwner::Current => {
                // Fence an interrupted publish. The rename either already
                // published the complete container, or cannot run after unlink.
                self.unlink(&lock.staged).await?;
                self.unlink(&lock.path).await?;
                #[cfg(test)]
                if let Self::Local(remote) = self {
                    remote.lock_step(LockFault::ReleaseReply)?;
                }
            }
            LockOwner::Legacy => {
                // Relocate the directory while it still contains the ownership
                // proof. Any subsequent cleanup is outside the lock namespace.
                match self {
                    Self::Sftp(remote) => {
                        remote
                            .connection()?
                            .wire
                            .rename(&lock.path, &lock.retired)
                            .await
                            .map_err(|e| format!("SFTP UNLOCK: {e}"))?;
                    }
                    #[cfg(test)]
                    Self::Local(_) => {
                        std::fs::rename(&lock.path, &lock.retired).map_err(|e| e.to_string())?
                    }
                }
            }
            LockOwner::Other | LockOwner::Absent => {}
        }
        if self.retired_marker(&lock).await? {
            match self {
                Self::Sftp(remote) => {
                    let wire = &remote.connection()?.wire;
                    wire.remove(&lock.retired_marker)
                        .await
                        .map_err(|e| e.to_string())?;
                    wire.rmdir(&lock.retired).await.map_err(|e| e.to_string())?;
                }
                #[cfg(test)]
                Self::Local(remote) => {
                    std::fs::remove_file(&*local_path(&lock.retired_marker))
                        .map_err(|e| e.to_string())?;
                    remote.lock_step(LockFault::LegacyRmdir)?;
                    std::fs::remove_dir(&lock.retired).map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(())
    }

    async fn retired_marker(&self, lock: &RemoteLock) -> Result<bool, String> {
        let directory = match self {
            Self::Sftp(remote) => match remote.connection()?.wire.lstat(&lock.retired).await {
                Ok(a) => a.attrs.is_dir(),
                Err(e) if missing(&e) => false,
                Err(e) => return Err(e.to_string()),
            },
            #[cfg(test)]
            Self::Local(_) => match std::fs::symlink_metadata(&lock.retired) {
                Ok(a) => a.is_dir(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => return Err(e.to_string()),
            },
        };
        if !directory {
            return Ok(false);
        }
        self.regular_marker(&lock.retired_marker).await
    }

    pub async fn test(&mut self, path: &str) -> Result<RemoteInfo, String> {
        match self {
            Self::Sftp(remote) => {
                let wire = &remote.connection()?.wire;
                if !remote.hardlink {
                    return Err("SFTP-сервер не поддерживает hardlink@openssh.com для безопасной блокировки".into());
                }
                let parent = parent(path).ok_or("Некорректный удалённый путь")?;
                match wire.stat(parent.to_string()).await {
                    Ok(attrs) if attrs.attrs.is_dir() => {}
                    Ok(_) => return Err("Родительский каталог не является каталогом".into()),
                    Err(Error::Status(status)) if status.status_code == StatusCode::NoSuchFile => {
                        return Err("Удалённый каталог не существует".into());
                    }
                    Err(error) => return Err(format!("SFTP STAT: {error}")),
                }
                let probe = temp_path(path);
                let file = remote
                    .open(
                        &probe,
                        OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                        Some(0o600),
                    )
                    .await
                    .map_err(|e| format!("Нет доступа на запись: {e}"))?;
                let written = remote.write_all(&file, b"ssh-manager-test").await;
                let closed = wire.close(&file).await;
                let removed = wire.remove(probe).await;
                written?;
                closed.map_err(|e| e.to_string())?;
                removed.map_err(|e| e.to_string())?;
                let info = match wire.lstat(path.to_string()).await {
                    Ok(attrs) if attrs.attrs.is_regular() => RemoteInfo {
                        container_size: attrs.attrs.size,
                    },
                    Ok(_) => return Err("Путь синхронизации не является файлом".into()),
                    Err(Error::Status(status)) if status.status_code == StatusCode::NoSuchFile => {
                        RemoteInfo::default()
                    }
                    Err(error) => return Err(format!("SFTP STAT: {error}")),
                };
                Ok(info)
            }
            #[cfg(test)]
            Self::Local(remote) => {
                remote.touched();
                let parent = parent(path).ok_or("Некорректный удалённый путь")?;
                if !std::path::Path::new(parent).is_dir() {
                    return Err("Удалённый каталог не существует".into());
                }
                let probe = std::path::PathBuf::from(temp_path(path));
                std::fs::write(&probe, b"ssh-manager-test").map_err(|e| e.to_string())?;
                std::fs::remove_file(&probe).map_err(|e| e.to_string())?;
                Ok(remote.info(path))
            }
        }
    }

    pub async fn close(&mut self) -> Result<(), String> {
        match self {
            Self::Sftp(remote) => remote.close().await,
            #[cfg(test)]
            Self::Local(_) => Ok(()),
        }
    }
}
