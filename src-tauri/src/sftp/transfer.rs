use super::{
    Result, check_name,
    filesystem::{Directory, Kind, Remote, child_path},
};
use russh_sftp::{
    client::error::Error,
    protocol::{FileAttributes, OpenFlags, SftpHandle, StatusCode},
};
use serde::Serialize;
use std::{
    io::{Read, Write},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

const CHUNK: usize = 32 * 1024;
#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Update {
    Progress {
        path: String,
        done: u64,
        total: u64,
        speed: u64,
    },
    Overwrite {
        path: String,
        ticket: u32,
    },
}
pub struct Job {
    pub stop: watch::Receiver<bool>,
    pub answers: mpsc::Receiver<(u32, bool)>,
    pub notify: Box<dyn Fn(Update) -> Result<()> + Send + Sync>,
    pub partial: Option<(Directory, String)>,
    pub visited: usize,
    pub ticket: u32,
    pub last_update: Instant,
}
impl Job {
    pub fn check(&self) -> Result<()> {
        if *self.stop.borrow() {
            Err("Операция отменена".into())
        } else {
            Ok(())
        }
    }
    pub fn visit(&mut self, depth: usize) -> Result<()> {
        self.check()?;
        self.visited += 1;
        if depth > 40 || self.visited > 32768 {
            return Err("Превышен лимит обхода каталогов".into());
        }
        Ok(())
    }
    pub async fn replace(&mut self, target: &Directory, name: &str) -> Result<bool> {
        let Some(existing) = target.stat(name).await? else {
            return Ok(false);
        };
        if existing.kind != Kind::File {
            return Err(format!("Назначение не является обычным файлом: {name}").into());
        }
        self.ticket += 1;
        (self.notify)(Update::Overwrite {
            path: child_path(target.path(), name),
            ticket: self.ticket,
        })?;
        while let Some((ticket, yes)) = self.answers.recv().await {
            if ticket == self.ticket {
                return if yes {
                    Ok(true)
                } else {
                    Err("Перезапись отменена".into())
                };
            }
        }
        Err("Панель закрыта".into())
    }
    pub async fn copy(
        &mut self,
        src: &Directory,
        dst: &Directory,
        name: &str,
        depth: usize,
    ) -> Result<()> {
        self.visit(depth)?;
        let item = src.stat(name).await?.ok_or("Источник исчез")?;
        match item.kind {
            Kind::Directory => {
                match dst.stat(name).await? {
                    None => dst.mkdir(name).await?,
                    Some(e) if e.kind == Kind::Directory => {}
                    Some(_) => {
                        return Err(format!("Назначение не является каталогом: {name}").into());
                    }
                }
                let source = src.descend(name).await?;
                let dest = dst.descend(name).await?;
                for entry in source.entries().await? {
                    Box::pin(self.copy(&source, &dest, &entry.name, depth + 1)).await?;
                }
            }
            Kind::File => self.copy_file(src, dst, name).await?,
            _ => {
                return Err(
                    format!("Копирование ссылок и специальных файлов недоступно: {name}").into(),
                );
            }
        }
        Ok(())
    }
    async fn copy_file(&mut self, src: &Directory, dst: &Directory, name: &str) -> Result<()> {
        let replace = self.replace(dst, name).await?;
        let mut input = Stream::open(src, name, false).await?;
        let size = input.size().await?;
        let mut random = [0u8; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
        let temp = format!(".omny-{:032x}.part", u128::from_ne_bytes(random));
        let mut output = Stream::open(dst, &temp, true).await?;
        self.partial = Some((dst.clone(), temp.clone()));
        let mut done = 0;
        let start = Instant::now();
        let mut buf = vec![0; CHUNK];
        loop {
            self.check()?;
            let n = input.read(done, &mut buf).await?;
            if n == 0 {
                break;
            }
            if n as u64 > size - done {
                return Err("Размер источника изменился".into());
            }
            output.write(done, &buf[..n]).await?;
            done += n as u64;
            if self.last_update.elapsed() >= Duration::from_millis(150) {
                (self.notify)(Update::Progress {
                    path: child_path(src.path(), name),
                    done,
                    total: size,
                    speed: (done as f64 / start.elapsed().as_secs_f64().max(0.001)) as u64,
                })?;
                self.last_update = Instant::now();
            }
        }
        if done != size {
            return Err("Неполная передача: размер источника изменился".into());
        }
        input.close(false).await?;
        output.close(true).await?;
        self.check()?;
        dst.rename(&temp, name, replace).await?;
        self.partial = None;
        Ok(())
    }
    pub async fn delete(&mut self, dir: &Directory, name: &str, depth: usize) -> Result<()> {
        self.visit(depth)?;
        check_name(name)?;
        let item = dir.stat(name).await?.ok_or("Объект исчез")?;
        if item.kind == Kind::Directory {
            let child = dir.descend(name).await?;
            for entry in child.entries().await? {
                Box::pin(self.delete(&child, &entry.name, depth + 1)).await?;
            }
        }
        self.check()?;
        dir.remove(name, item.kind == Kind::Directory).await
    }
}
enum Stream {
    Local(std::fs::File),
    Remote(Remote, SftpHandle),
}
impl Stream {
    async fn open(dir: &Directory, name: &str, create: bool) -> Result<Self> {
        check_name(name)?;
        match dir {
            Directory::Local { .. } => Ok(Self::Local(dir.local_file(name, create)?)),
            Directory::Remote { path, server } => {
                let flags = if create {
                    OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE
                } else {
                    OpenFlags::READ
                };
                let attrs = FileAttributes {
                    permissions: create.then_some(0o600),
                    ..Default::default()
                };
                let h = server
                    .wire
                    .open(child_path(path, name), flags, attrs)
                    .await?;
                Ok(Self::Remote(server.clone(), h.handle))
            }
        }
    }
    async fn size(&self) -> Result<u64> {
        match self {
            Self::Local(f) => Ok(f.metadata()?.len()),
            Self::Remote(s, h) => {
                let a = s.wire.fstat(h).await?.attrs;
                if !a.is_regular() {
                    return Err("Ожидался обычный удалённый файл".into());
                }
                a.size
                    .ok_or_else(|| "Сервер не сообщил размер файла".into())
            }
        }
    }
    async fn read(&mut self, offset: u64, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Local(f) => Ok(f.read(buf)?),
            Self::Remote(s, h) => match s.wire.read(&*h, offset, buf.len() as u32).await {
                Err(Error::Status(s)) if s.status_code == StatusCode::Eof => Ok(0),
                other => {
                    let bytes = other?.data;
                    if bytes.is_empty() || bytes.len() > buf.len() {
                        return Err("Некорректный блок SFTP".into());
                    }
                    buf[..bytes.len()].copy_from_slice(&bytes);
                    Ok(bytes.len())
                }
            },
        }
    }
    async fn write(&mut self, offset: u64, buf: &[u8]) -> Result<()> {
        match self {
            Self::Local(f) => f.write_all(buf)?,
            Self::Remote(s, h) => {
                s.wire.write(&*h, offset, buf.to_vec()).await?;
            }
        }
        Ok(())
    }
    async fn close(self, flush: bool) -> Result<()> {
        match self {
            Self::Local(f) if flush => f.sync_all()?,
            Self::Remote(s, h) => {
                s.wire.close(h).await?;
            }
            _ => {}
        }
        Ok(())
    }
}
