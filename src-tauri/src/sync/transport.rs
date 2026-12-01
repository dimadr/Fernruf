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

pub struct RemoteConfig<'a> {
    pub host: &'a str,
    pub port: u16,
    pub user: &'a str,
}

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

fn temp_path(path: &str) -> String {
    format!("{path}.tmp-{}", Uuid::new_v4())
}

pub fn valid_remote_path(path: &str) -> bool {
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
    stderr: JoinHandle<Vec<u8>>,
}

pub struct SftpRemote {
    connection: Option<Connection>,
    fsync: bool,
}

impl SftpRemote {
    pub async fn connect(config: &RemoteConfig<'_>) -> Result<Self, String> {
        if config.port == 0 {
            return Err("Некорректный порт SFTP".into());
        }
        let command = subsystem_command(config.host, config.port, Some(config.user))
            .map_err(|error| error.to_string())?;
        Self::spawn(command).await
    }

    async fn spawn(mut command: Command) -> Result<Self, String> {
        let mut child = command
            .process_group(0)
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
        let wire = Arc::new(RawSftpSession::new(pipes));
        let init = tokio::time::timeout(CONNECT_TIMEOUT, wire.init()).await;
        let version = match init {
            Ok(Ok(version)) => version,
            Ok(Err(error)) => {
                let detail = Self::reap(&mut child, stderr).await;
                return Err(with_detail(
                    "Не удалось установить SFTP-соединение",
                    &detail,
                    error.to_string(),
                ));
            }
            Err(_) => {
                let detail = Self::reap(&mut child, stderr).await;
                return Err(with_detail(
                    "Истекло время ожидания SFTP-соединения",
                    &detail,
                    String::new(),
                ));
            }
        };
        if version.version != 3 {
            let detail = Self::reap(&mut child, stderr).await;
            return Err(with_detail(
                "Сервер не поддерживает SFTP v3",
                &detail,
                String::new(),
            ));
        }
        let supports = |name| version.extensions.get(name).is_some_and(|v| v == "1");
        let replace = supports("posix-rename@openssh.com");
        if !replace {
            let detail = Self::reap(&mut child, stderr).await;
            return Err(with_detail(
                "SFTP-сервер не поддерживает атомарную замену файлов",
                &detail,
                String::new(),
            ));
        }
        Ok(Self {
            connection: Some(Connection {
                child,
                wire,
                stderr,
            }),
            fsync: supports("fsync@openssh.com"),
        })
    }

    #[cfg(test)]
    pub(crate) async fn spawn_for_test(command: Command) -> Result<Self, String> {
        Self::spawn(command).await
    }

    async fn reap(child: &mut Child, mut stderr: JoinHandle<Vec<u8>>) -> String {
        crate::process_group::kill_owned(child.id());
        let _ = child.start_kill();
        let _ = child.wait().await;
        match tokio::time::timeout(Duration::from_millis(500), &mut stderr).await {
            Ok(Ok(bytes)) => stderr_line(&bytes),
            _ => {
                stderr.abort();
                String::new()
            }
        }
    }

    fn connection(&self) -> Result<&Connection, String> {
        self.connection
            .as_ref()
            .ok_or_else(|| "SFTP-соединение закрыто".to_string())
    }

    pub async fn close(&mut self) -> Result<(), String> {
        if let Some(mut connection) = self.connection.take() {
            drop(connection.wire);
            Self::reap(&mut connection.child, connection.stderr).await;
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

impl Drop for SftpRemote {
    fn drop(&mut self) {
        if let Some(connection) = self.connection.take() {
            crate::process_group::kill_owned(connection.child.id());
        }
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
pub struct LocalRemote {
    pub fail_read: bool,
    pub fail_write: bool,
    pub ops: Arc<std::sync::atomic::AtomicUsize>,
}

#[cfg(test)]
impl Default for LocalRemote {
    fn default() -> Self {
        Self {
            fail_read: false,
            fail_write: false,
            ops: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        }
    }
}

#[cfg(test)]
impl LocalRemote {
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

    pub async fn write_atomic(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
        match self {
            Self::Sftp(remote) => {
                let temp = temp_path(path);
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
                let temp = temp_path(path);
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
        let lock = lock_path(path);
        let marker = format!("{lock}/{token}");
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            match self {
                Self::Sftp(remote) => {
                    let wire = &remote.connection()?.wire;
                    match wire
                        .mkdir(
                            &lock,
                            FileAttributes {
                                permissions: Some(0o700),
                                ..Default::default()
                            },
                        )
                        .await
                    {
                        Ok(_) => {
                            let handle = match remote
                                .open(
                                    &marker,
                                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                                    Some(0o600),
                                )
                                .await
                            {
                                Ok(handle) => handle,
                                Err(e) => {
                                    let _ = wire.rmdir(&lock).await;
                                    return Err(e);
                                }
                            };
                            if let Err(e) = wire.close(handle).await {
                                let _ = wire.remove(&marker).await;
                                let _ = wire.rmdir(&lock).await;
                                return Err(format!("SFTP CLOSE LOCK: {e}"));
                            }
                            return Ok(());
                        }
                        Err(Error::Status(s)) if s.status_code == StatusCode::Failure => {
                            // v3 uses FAILURE for EEXIST and for filesystem errors.
                            if let Err(e) = wire.lstat(&lock).await {
                                return Err(format!("Не удалось получить блокировку SFTP: {e}"));
                            }
                        }
                        Err(e) => return Err(format!("SFTP LOCK: {e}")),
                    }
                }
                #[cfg(test)]
                Self::Local(remote) => {
                    remote.touched();
                    match std::fs::create_dir(&lock) {
                        Ok(()) => {
                            if let Err(e) = std::fs::File::create_new(&marker) {
                                let _ = std::fs::remove_dir(&lock);
                                return Err(e.to_string());
                            }
                            return Ok(());
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(e.to_string()),
                    }
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return Err("Каталог синхронизации занят. После сбоя проверьте владельца .lock (см. SYNC.md)".into());
            }
            tokio::time::sleep_until(deadline.min(tokio::time::Instant::now() + LOCK_RETRY)).await;
        }
    }

    // Only the device which durably recorded this random marker can recover
    // its previous operation. Its local process lock is held throughout recovery.
    pub async fn recover_lock(&mut self, path: &str, token: &str) -> Result<(), String> {
        if uuid::Uuid::parse_str(token).is_err() {
            return Err("Повреждён идентификатор блокировки".into());
        }
        let marker = format!("{}/{token}", lock_path(path));
        let present = match self {
            Self::Sftp(remote) => {
                let wire = &remote.connection()?.wire;
                match wire.lstat(lock_path(path)).await {
                    Ok(a) if a.attrs.is_dir() => match wire.lstat(&marker).await {
                        Ok(a) => a.attrs.is_regular(),
                        Err(Error::Status(s)) if s.status_code == StatusCode::NoSuchFile => false,
                        Err(e) => return Err(e.to_string()),
                    },
                    Ok(_) => false,
                    Err(Error::Status(s)) if s.status_code == StatusCode::NoSuchFile => false,
                    Err(e) => return Err(e.to_string()),
                }
            }
            #[cfg(test)]
            Self::Local(_) => std::path::Path::new(&marker).is_file(),
        };
        if present {
            self.release_lock(path, token).await?;
        }
        Ok(())
    }

    pub async fn release_lock(&mut self, path: &str, token: &str) -> Result<(), String> {
        let lock = lock_path(path);
        let marker = format!("{lock}/{token}");
        match self {
            Self::Sftp(remote) => {
                let wire = &remote.connection()?.wire;
                wire.remove(&marker)
                    .await
                    .map_err(|e| format!("SFTP UNLOCK: {e}"))?;
                wire.rmdir(&lock)
                    .await
                    .map_err(|e| format!("SFTP UNLOCK: {e}"))?;
            }
            #[cfg(test)]
            Self::Local(_) => {
                std::fs::remove_file(marker).map_err(|e| e.to_string())?;
                std::fs::remove_dir(lock).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub async fn test(&mut self, path: &str) -> Result<RemoteInfo, String> {
        match self {
            Self::Sftp(remote) => {
                let wire = &remote.connection()?.wire;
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
