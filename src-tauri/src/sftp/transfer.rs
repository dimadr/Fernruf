use super::{
    Result, check_name,
    filesystem::{Directory, Entry, Kind, Remote, child_path},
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
    pub host: String,
    pub data_dir: std::path::PathBuf,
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
    pub async fn replace(&mut self, target: &Directory, name: &str) -> Result<Option<Entry>> {
        let Some(existing) = target
            .stat(name)
            .await
            .map_err(|error| format!("Проверка назначения {name}: {error}"))?
        else {
            return Ok(None);
        };
        if existing.kind != Kind::File {
            return Err(format!("Назначение не является обычным файлом: {name}").into());
        }
        if matches!(target, Directory::Remote { .. })
            && existing.size.is_none_or(|size| size > super::upload::MAX_ORIGINAL)
        {
            return Err("Цель изменилась или превышает предел отката 32 МиБ".into());
        }
        self.confirm(target, name).await?;
        Ok(Some(existing))
    }
    pub async fn confirm(&mut self, target: &Directory, name: &str) -> Result<()> {
        self.check()?;
        self.ticket += 1;
        (self.notify)(Update::Overwrite {
            path: target.child(name),
            ticket: self.ticket,
        })?;
        while let Some((ticket, yes)) = tokio::select! {
            answer = self.answers.recv() => answer,
            _ = self.stop.changed() => return Err("Операция отменена".into()),
        } {
            if ticket == self.ticket {
                return if yes {
                    Ok(())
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
        let item = src
            .stat(name)
            .await
            .map_err(|error| format!("Проверка источника {name}: {error}"))?
            .ok_or("Источник исчез")?;
        match item.kind {
            Kind::Directory => {
                match dst
                    .stat(name)
                    .await
                    .map_err(|error| format!("Проверка назначения {name}: {error}"))?
                {
                    None => dst
                        .mkdir(name)
                        .await
                        .map_err(|error| format!("Создание каталога {name}: {error}"))?,
                    Some(e) if e.kind == Kind::Directory => {}
                    Some(_) => {
                        return Err(format!("Назначение не является каталогом: {name}").into());
                    }
                }
                let source = src.descend(name).await?;
                let dest = dst
                    .descend(name)
                    .await
                    .map_err(|error| format!("Вход в каталог {name}: {error}"))?;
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
        #[cfg(unix)]
        let local_original = match dst {
            Directory::Local { .. } if dst.stat(name).await?.is_some() => {
                let old = dst.local_file(name, false)?.metadata()?;
                Some(old)
            }
            _ => None,
        };
        #[cfg(windows)]
        let local_original = match dst {
            Directory::Local { .. } if dst.stat(name).await?.is_some() => dst.local_stamp(name)?,
            _ => None,
        };
        let confirmed = self.replace(dst, name).await?;
        let replace = confirmed.is_some();
        let mut input = Stream::open(src, name, OpenFlags::READ)
            .await
            .map_err(|error| format!("Открытие источника {name}: {error}"))?;
        let size = input.size().await?;
        if let (Directory::Remote { path, server }, Some(existing)) = (dst, confirmed.as_ref()) {
            if !server.copy_data {
                let Stream::Local(file) = input else { return Err("Expected local source".into()) };
                return super::upload::publish(server, path, name, super::upload::Source::Local(file),
                    size, existing, self).await;
            }
        }
        let random = crate::sync::crypto::random::<16>()?;
        let temp = format!(".omny-{:032x}.part", u128::from_ne_bytes(random));
        let mut flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        if replace && matches!(dst, Directory::Remote { .. }) { flags |= OpenFlags::READ; }
        let mut output = Stream::open(dst, &temp, flags)
            .await
            .map_err(|error| format!("Создание временного файла {name}: {error}"))?;
        self.partial = Some((dst.clone(), temp.clone()));
        output
            .ensure_private()
            .await
            .map_err(|error| format!("Проверка временного файла {name}: {error}"))?;
        if let (Directory::Remote { path, server }, Some(existing)) = (dst, confirmed.as_ref()) {
            // An unlinked staging handle survives long enough for copy-data,
            // but no uploaded bytes remain under a temporary name after a crash.
            if dst.remove(&temp, false).await.is_err() {
                output.close(false).await?;
                dst.remove(&temp, false).await?;
                self.partial = None;
                let Stream::Local(file) = input else { return Err("Expected local source".into()) };
                return super::upload::publish(server, path, name, super::upload::Source::Local(file),
                    size, existing, self).await;
            }
            self.partial = None;
        }
        use sha2::{Digest, Sha256};
        let mut digest = (replace && matches!(dst, Directory::Remote { .. })).then(Sha256::new);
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
            if let Some(hash) = &mut digest { hash.update(&buf[..n]); }
            output
                .write(done, &buf[..n])
                .await
                .map_err(|error| format!("Запись {name} на смещении {done}: {error}"))?;
            done += n as u64;
            if self.last_update.elapsed() >= Duration::from_millis(150) {
                (self.notify)(Update::Progress {
                    path: src.child(name),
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
        self.check()?;
        if let (Directory::Remote { path, server }, Some(existing), Stream::Remote(_, handle)) =
            (dst, confirmed.as_ref(), &output)
        {
            // Keep the exclusive staging handle through server-side copy. A
            // subsequent replacement of the temporary name cannot change the input.
            let hash = digest.expect("remote overwrite hashes its source").finalize().into();
            let source = super::upload::Source::Staged(handle, hash);
            super::upload::publish(server, path, name, source, size, existing, self).await?;
            output.close(false).await?;
            return Ok(());
        }
        #[cfg(windows)]
        let incoming = match &output {
            Stream::Local(file) => {
                // Windows may defer the last-write timestamp update until the
                // data is flushed; stamp the file after the flush.
                file.sync_all()?;
                Some(Directory::file_stamp(file)?)
            }
            _ => None,
        };
        #[cfg(unix)]
        let incoming = match &output {
            Stream::Local(file) => Some(file.metadata()?),
            _ => None,
        };
        output.close(true).await?;
        if replace {
            #[cfg(target_os = "macos")]
            if let (Directory::Local { fd, .. }, Some(old), Some(new)) = (dst, local_original, incoming) {
                self.partial = None;
                replace_local(fd, &temp, name, old, new)?;
            } else { return Err("Безопасная замена недоступна".into()); }
            #[cfg(windows)]
            if let (Some(old), Some(new)) = (local_original, incoming) {
                self.partial = None;
                dst.local_replace(&temp, name, &old, &new)?;
            } else { return Err("Безопасная замена недоступна".into()); }
            #[cfg(not(any(target_os = "macos", windows)))]
            return Err("Безопасная замена недоступна".into());
        } else {
            dst.rename(&temp, name, false)
                .await
                .map_err(|error| format!("Публикация {name}: {error}"))?;
        }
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
    async fn open(dir: &Directory, name: &str, flags: OpenFlags) -> Result<Self> {
        check_name(name)?;
        let create = flags.contains(OpenFlags::CREATE);
        match dir {
            Directory::Local { .. } => Ok(Self::Local(dir.local_file(name, create)?)),
            Directory::Remote { path, server } => {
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
    async fn ensure_private(&self) -> Result<()> {
        let mode = match self {
            Self::Local(file) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    let attrs = file.metadata()?;
                    if attrs.uid() != unsafe { nix::libc::geteuid() } {
                        return Err("Неожиданный владелец временного файла".into());
                    }
                    #[cfg(target_os = "macos")]
                    require_private_acl(file)?;
                    attrs.mode()
                }
                // `private_file_new` created the temporary file with a
                // protected current-user DACL; re-verify it on the open handle.
                #[cfg(windows)]
                {
                    crate::platform::windows::file::verify_private(file)?;
                    0o600
                }
            }
            Self::Remote(server, handle) => {
                let attrs = server.wire.fstat(handle).await?.attrs;
                if !attrs.is_regular() || attrs.uid.is_none() || attrs.gid.is_none() {
                    return Err("Сервер не подтвердил тип, владельца или группу временного файла".into());
                }
                attrs.permissions.ok_or("Сервер не подтвердил права временного файла")?
            }
        };
        if mode & 0o7777 != 0o600 { return Err("Временный файл требует права 0600".into()); }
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

#[cfg(target_os = "macos")]
fn require_private_acl(file: &std::fs::File) -> std::io::Result<()> {
    use std::{ffi::c_void, io, os::fd::AsRawFd};
    unsafe extern "C" {
        fn acl_get_fd_np(fd: i32, kind: u32) -> *mut c_void;
        fn acl_size(acl: *mut c_void) -> isize;
        fn acl_init(count: i32) -> *mut c_void;
        fn acl_free(acl: *mut c_void) -> i32;
    }
    const ACL_TYPE_EXTENDED: u32 = 0x100;
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if acl.is_null() {
        let cause = io::Error::last_os_error();
        // This is an open descriptor. ENOENT denotes the absent ACL property.
        return if cause.raw_os_error() == Some(nix::libc::ENOENT) { Ok(()) } else { Err(cause) };
    }
    // Darwin's external ACL has a fixed header plus one fixed-size entry per
    // ACE. Compare with an empty ACL; never strip inherited deny or allow ACEs.
    let actual = unsafe { acl_size(acl) };
    unsafe { acl_free(acl); }
    let empty = unsafe { acl_init(0) };
    if empty.is_null() { return Err(io::Error::last_os_error()); }
    let header = unsafe { acl_size(empty) };
    unsafe { acl_free(empty); }
    if header < 0 || actual != header {
        return Err(io::Error::other("Нельзя подтвердить приватность временного файла с ACL"));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn replace_local(parent: &std::fs::File, temp: &str, name: &str,
    confirmed: std::fs::Metadata, incoming: std::fs::Metadata) -> Result<()> {
    use crate::backup::transaction::Dir;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let root = Dir(parent.try_clone()?);
    let slot = format!(".fernruf-sftp-{}", uuid::Uuid::new_v4());
    root.mkdir(&slot)?;
    let private = root.dir(&slot)?;
    private.private()?;
    require_private_acl(&private.0)?;
    root.publish(temp, &private, "incoming", false)?;
    let operation = (|| -> Result<()> {
        root.publish(name, &private, "original", false)?;
        private.quiesce("original", "original-link")?;
        private.quiesce("incoming", "incoming-link")?;
        let original = private.file("original")?;
        let replacement = private.file("incoming")?;
        require_private_acl(&original)?;
        require_private_acl(&replacement)?;
        let old = original.metadata()?;
        let new = replacement.metadata()?;
        if (old.dev(), old.ino(), old.size(),old.mtime(),old.mtime_nsec()) !=
           (confirmed.dev(), confirmed.ino(),confirmed.size(),confirmed.mtime(),confirmed.mtime_nsec())
            || (new.dev(),new.ino()) != (incoming.dev(),incoming.ino())
            || (old.uid(),old.gid()) != (new.uid(),new.gid()) {
            return Err("Изменились файл, владелец или группа".into());
        }
        replacement.set_permissions(std::fs::Permissions::from_mode(old.mode() & 0o777))?;
        replacement.sync_all()?;
        private.publish("incoming",&root,name,false)?;
        Ok(())
    })();
    if let Err(e) = operation {
        if private.file("original").is_ok() {
            if let Err(recovery) = private.publish("original",&root,name,false) {
                return Err(format!("{e}. Исходный файл сохранён в {slot}/original: {recovery}").into());
            }
        }
        private.discard("incoming",false)?;
        private.discard("original-link",false)?;
        private.discard("incoming-link",false)?;
        root.discard(&slot,true)?;
        return Err(e);
    }
    private.discard("original",false)?;
    root.discard(&slot,true)?;
    Ok(())
}
