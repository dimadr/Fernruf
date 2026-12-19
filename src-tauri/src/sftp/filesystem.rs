use super::{Result, Side, check_name};
use nix::{
    dir::Dir as DirStream,
    errno::Errno,
    fcntl::{self, AtFlags, OFlag},
    sys::stat::{self, Mode},
    unistd::{self, UnlinkatFlags},
};
use russh_sftp::{
    client::{RawSftpSession, error::Error},
    protocol::{FileAttributes, StatusCode},
};
use serde::Serialize;
use std::{
    fs::File,
    os::fd::{AsRawFd, FromRawFd},
    path::Path,
    sync::Arc,
};

pub const DIR_LIMIT: usize = 4096;
const DIR_FLAGS: OFlag = OFlag::O_DIRECTORY
    .union(OFlag::O_NOFOLLOW)
    .union(OFlag::O_CLOEXEC);

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    File,
    Directory,
    Link,
    Other,
}

#[derive(Serialize)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    pub size: Option<u64>,
    pub mode: Option<u32>,
    pub(super) modified: Option<i64>,
}
impl Entry {
    fn new(name: String, size: Option<u64>, mode: Option<u32>, modified: Option<i64>) -> Self {
        let kind = match mode.unwrap_or(0) & 0o170000 {
            0o100000 => Kind::File,
            0o040000 => Kind::Directory,
            0o120000 => Kind::Link,
            _ => Kind::Other,
        };
        Self {
            name,
            kind,
            size,
            mode: mode.map(|m| m & 0o7777),
            modified,
        }
    }
    fn remote(name: String, attrs: FileAttributes) -> Self {
        Self::new(
            name,
            attrs.size,
            attrs.permissions,
            attrs.mtime.map(i64::from),
        )
    }
}

#[derive(Clone)]
pub struct Remote {
    pub checked_rename: bool,
    pub copy_data: bool,
    pub wire: Arc<RawSftpSession>,
}

#[derive(Clone)]
pub enum Directory {
    Local { path: String, fd: Arc<File> },
    Remote { path: String, server: Remote },
}
pub(super) fn utf8_path(value: russh_sftp::protocol::SftpString) -> Result<String> {
    value
        .into_string()
        .map_err(|_| "Имя или путь SFTP не в UTF-8".into())
}
fn absolute(path: &str) -> Result<()> {
    if !Path::new(path).is_absolute() || path.len() > 16_384 || path.contains('\0') {
        return Err("Некорректный абсолютный путь".into());
    }
    Ok(())
}
pub fn child_path(dir: &str, name: &str) -> String {
    format!("{}/{}", dir.trim_end_matches('/'), name)
}

fn open_at(fd: &File, name: &str, flags: OFlag) -> Result<File> {
    let owned = fcntl::openat(
        Some(fd.as_raw_fd()),
        name,
        flags | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW,
        Mode::from_bits_truncate(0o600),
    )?;
    // openat returned a new descriptor and ownership moves directly into File.
    Ok(unsafe { File::from_raw_fd(owned) })
}

impl Directory {
    pub async fn root(side: Side, path: Option<&str>, remote: Option<&Remote>) -> Result<Self> {
        if let Some(p) = path {
            absolute(p)?;
        }
        match side {
            Side::Local => {
                let p = match path {
                    Some(p) => p.into(),
                    None => std::env::home_dir().ok_or("Домашний каталог недоступен")?,
                };
                let canonical = std::fs::canonicalize(p)?;
                let fd = std::fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(DIR_FLAGS.bits())
                    .open(&canonical)?;
                Ok(Self::Local {
                    path: canonical
                        .into_os_string()
                        .into_string()
                        .map_err(|_| "Путь не в UTF-8")?,
                    fd: Arc::new(fd),
                })
            }
            Side::Remote => {
                let server = remote.ok_or("Нет SFTP-соединения")?.clone();
                let mut names = server.wire.realpath(path.unwrap_or(".")).await?.files;
                if names.len() != 1 {
                    return Err("Некорректный ответ REALPATH".into());
                }
                let path = utf8_path(names.pop().unwrap().filename)?;
                absolute(&path)?;
                Ok(Self::Remote { path, server })
            }
        }
    }
    pub fn path(&self) -> &str {
        match self {
            Self::Local { path, .. } | Self::Remote { path, .. } => path,
        }
    }
    pub fn local_file(&self, name: &str, create: bool) -> Result<File> {
        let Self::Local { fd, .. } = self else {
            return Err("Ожидался локальный каталог".into());
        };
        let flags = if create {
            OFlag::O_WRONLY | OFlag::O_CREAT | OFlag::O_EXCL
        } else {
            OFlag::O_RDONLY | OFlag::O_NONBLOCK
        };
        let f = open_at(fd, name, flags)?;
        if !f.metadata()?.is_file() {
            return Err("Ожидался обычный файл".into());
        }
        Ok(f)
    }
    pub async fn descend(&self, name: &str) -> Result<Self> {
        check_name(name)?;
        let path = child_path(self.path(), name);
        match self {
            Self::Local { fd, .. } => Ok(Self::Local {
                fd: Arc::new(open_at(fd, name, DIR_FLAGS)?),
                path,
            }),
            Self::Remote { server, .. } => {
                if self
                    .stat(name)
                    .await?
                    .is_none_or(|e| e.kind != Kind::Directory)
                {
                    return Err("Ожидался каталог".into());
                }
                Ok(Self::Remote {
                    server: server.clone(),
                    path,
                })
            }
        }
    }
    pub async fn stat(&self, name: &str) -> Result<Option<Entry>> {
        check_name(name)?;
        match self {
            Self::Local { fd, .. } => {
                match stat::fstatat(Some(fd.as_raw_fd()), name, AtFlags::AT_SYMLINK_NOFOLLOW) {
                    Ok(s) => Ok(Some(Entry::new(
                        name.into(),
                        s.st_size.try_into().ok(),
                        Some(s.st_mode.into()),
                        Some(s.st_mtime),
                    ))),
                    Err(Errno::ENOENT) => Ok(None),
                    Err(e) => Err(e.into()),
                }
            }
            Self::Remote { path, server } => {
                match server.wire.lstat(child_path(path, name)).await {
                    Ok(a) => Ok(Some(Entry::remote(name.into(), a.attrs))),
                    Err(Error::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(None),
                    Err(e) => Err(e.into()),
                }
            }
        }
    }
    async fn entries_with_skipped(&self, tolerant: bool) -> Result<(Vec<Entry>, usize)> {
        let mut out = Vec::new();
        let mut skipped = 0usize;
        match self {
            Self::Local { fd, .. } => {
                let mut dir =
                    DirStream::openat(Some(fd.as_raw_fd()), ".", DIR_FLAGS, Mode::empty())?;
                // Do not keep a libc directory iterator borrowed across an await.
                let mut names = Vec::new();
                for entry in dir.iter() {
                    let entry = entry?;
                    let os_name = entry.file_name();
                    let name = match os_name.to_str() {
                        Ok(name) => name,
                        Err(_) => {
                            if tolerant {
                                skipped += 1;
                                continue;
                            }
                            return Err(std::io::Error::from(std::io::ErrorKind::InvalidData).into());
                        }
                    };
                    if name == "." || name == ".." {
                        continue;
                    }
                    check_name(name)?;
                    if names.len() == DIR_LIMIT {
                        return Err("Слишком много объектов в каталоге".into());
                    }
                    names.push(name.to_owned());
                }
                for name in names {
                    if let Some(entry) = self.stat(&name).await? {
                        out.push(entry)
                    }
                }
            }
            Self::Remote { path, server } => {
                let handle = server.wire.opendir(path.as_str()).await?.handle;
                let mut received = 0;
                let mut seen = std::collections::HashSet::new();
                loop {
                    let page = match server.wire.readdir(&handle).await {
                        Err(Error::Status(s)) if s.status_code == StatusCode::Eof => break,
                        other => other?,
                    };
                    if page.files.is_empty() {
                        return Err("Пустой ответ READDIR".into());
                    }
                    received += page.files.len();
                    if received > DIR_LIMIT + 2 {
                        return Err("Слишком много объектов в каталоге".into());
                    }
                    for entry in page.files {
                        let name = match utf8_path(entry.filename) {
                            Ok(name) => name,
                            Err(_) if tolerant => {
                                skipped += 1;
                                continue;
                            }
                            Err(e) => return Err(e),
                        };
                        if name == "." || name == ".." {
                            continue;
                        }
                        check_name(&name)?;
                        if !seen.insert(name.clone()) {
                            return Err("Повторяющееся имя в ответе SFTP".into());
                        }
                        if out.len() == DIR_LIMIT {
                            return Err("Слишком много объектов в каталоге".into());
                        }
                        out.push(Entry::remote(name, entry.attrs));
                    }
                }
                server.wire.close(handle).await?;
            }
        }
        Ok((out, skipped))
    }
    pub async fn entries(&self) -> Result<Vec<Entry>> {
        Ok(self.entries_with_skipped(false).await?.0)
    }
    pub async fn entries_display(&self) -> Result<(Vec<Entry>, usize)> {
        self.entries_with_skipped(true).await
    }
    pub async fn mkdir(&self, name: &str) -> Result<()> {
        check_name(name)?;
        match self {
            Self::Local { fd, .. } => {
                stat::mkdirat(Some(fd.as_raw_fd()), name, Mode::from_bits_truncate(0o700))?
            }
            Self::Remote { path, server } => {
                server
                    .wire
                    .mkdir(
                        child_path(path, name),
                        FileAttributes {
                            permissions: Some(0o700),
                            ..Default::default()
                        },
                    )
                    .await?;
            }
        }
        Ok(())
    }
    pub async fn remove(&self, name: &str, dir: bool) -> Result<()> {
        check_name(name)?;
        match self {
            Self::Local { fd, .. } => unistd::unlinkat(
                Some(fd.as_raw_fd()),
                name,
                if dir {
                    UnlinkatFlags::RemoveDir
                } else {
                    UnlinkatFlags::NoRemoveDir
                },
            )?,
            Self::Remote { path, server } => {
                let p = child_path(path, name);
                if dir {
                    server.wire.rmdir(p).await?;
                } else {
                    server.wire.remove(p).await?;
                }
            }
        }
        Ok(())
    }
    pub async fn rename(&self, from: &str, to: &str) -> Result<()> {
        check_name(from)?;
        check_name(to)?;
        match self {
            Self::Local { fd, .. } => {
                crate::local::rename_exclusive(fd.as_raw_fd(), from.as_ref(), to.as_ref())?
            }
            Self::Remote { path, server } => {
                server
                    .wire
                    .rename(child_path(path, from), child_path(path, to))
                    .await?;
            }
        }
        Ok(())
    }
}
use std::os::unix::fs::OpenOptionsExt;
