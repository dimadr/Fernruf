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
        let Some(existing) = target.stat(name).await? else {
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

    pub(super) async fn confirm(&mut self, target: &Directory, name: &str) -> Result<()> {
        self.check()?;
        self.ticket += 1;
        (self.notify)(Update::Overwrite {
            path: child_path(target.path(), name),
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
        let local_original = match dst {
            Directory::Local { .. } if dst.stat(name).await?.is_some() => {
                let old = dst.local_file(name, false)?.metadata()?;
                Some(old)
            }
            _ => None,
        };
        let confirmed = self.replace(dst, name).await?;
        let replace = confirmed.is_some();
        let mut input = Stream::open(src, name, OpenFlags::READ).await?;
        let size = input.size().await?;
        if let (Directory::Remote { path, server }, Some(existing)) = (dst, confirmed.as_ref()) {
            if !server.copy_data {
                let Stream::Local(file) = input else { return Err("Expected local source".into()) };
                return super::upload::publish(server, path, name, super::upload::Source::Local(file),
                    size, existing, self).await;
            }
        }
        let mut random = [0u8; 16];
        std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
        let temp = format!(".omny-{:032x}.part", u128::from_ne_bytes(random));
        let mut flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
        if replace && matches!(dst, Directory::Remote { .. }) { flags |= OpenFlags::READ; }
        let mut output = Stream::open(dst, &temp, flags).await?;
        self.partial = Some((dst.clone(), temp.clone()));
        output.ensure_private().await?;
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
        let incoming = match &output {
            Stream::Local(file) => Some(file.metadata()?),
            _ => None,
        };
        output.close(true).await?;
        if replace {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if let (Directory::Local { fd, .. }, Some(old), Some(new)) = (dst, local_original, incoming) {
                self.partial = None;
                replace_local(fd, &temp, name, old, new)?;
            } else { return Err("Безопасная замена недоступна".into()); }
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            return Err("Безопасная замена недоступна".into());
        } else {
            dst.rename(&temp, name).await?;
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
                use std::os::unix::fs::MetadataExt;
                let attrs = file.metadata()?;
                if attrs.uid() != unsafe { nix::libc::geteuid() } {
                    return Err("Неожиданный владелец временного файла".into());
                }
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                require_private_acl(file)?;
                attrs.mode()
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

#[cfg(target_os = "linux")]
fn require_private_acl(file: &std::fs::File) -> std::io::Result<()> {
    use std::{ffi::CString, io, os::fd::AsRawFd};
    let fd = file.as_raw_fd();
    let is_dir = file.metadata()?.is_dir();
    let access = CString::new("system.posix_acl_access").unwrap();
    let default = CString::new("system.posix_acl_default").unwrap();
    let names: Vec<&CString> = if is_dir { vec![&access, &default] } else { vec![&access] };
    for name in names {
        let size = unsafe { nix::libc::fgetxattr(fd, name.as_ptr(), std::ptr::null_mut(), 0) };
        if size >= 0 {
            if size == 0 { continue; }
            return Err(io::Error::other("Нельзя подтвердить приватность временного файла с ACL"));
        }
        let cause = io::Error::last_os_error();
        match cause.raw_os_error() {
            Some(nix::libc::ENODATA) => {}
            Some(nix::libc::EOPNOTSUPP) => {
                return Err(io::Error::other("Файловая система не подтверждает отсутствие ACL"));
            }
            _ => return Err(cause),
        }
    }
    Ok(())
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

#[cfg(any(target_os = "macos", target_os = "linux"))]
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
    record_local(&root, &private, name, &confirmed, &incoming)?;
    #[cfg(test)]
    super::tests::cut("before-incoming");
    root.publish(temp, &private, "incoming", false)?;
    #[cfg(test)]
    super::tests::cut("after-incoming");
    let mut original_guard = None;
    let operation = (|| -> Result<()> {
        #[cfg(test)]
        super::tests::cut("before-original");
        root.publish(name, &private, "original", false)?;
        #[cfg(test)]
        super::tests::cut("after-original");
        let original = private.quiesce_lock("original", "original-link")?
            .ok_or("Исходный файл исчез")?;
        require_private_acl(original.file())?;
        {
            let replacement = private.quiesce_lock("incoming", "incoming-link")?
                .ok_or("Временный файл исчез")?;
            require_private_acl(replacement.file())?;
            let old = original.file().metadata()?;
            let new = replacement.file().metadata()?;
            if (old.dev(), old.ino(), old.size(), old.mtime(), old.mtime_nsec()) !=
               (confirmed.dev(), confirmed.ino(), confirmed.size(), confirmed.mtime(), confirmed.mtime_nsec())
                || (new.dev(), new.ino()) != (incoming.dev(), incoming.ino())
                || (old.uid(), old.gid()) != (new.uid(), new.gid()) {
                return Err("Изменились файл, владелец или группа".into());
            }
            replacement.file().set_permissions(std::fs::Permissions::from_mode(old.mode() & 0o777))?;
            replacement.file().sync_all()?;
        }
        #[cfg(test)]
        super::tests::cut("before-publish");
        #[cfg(test)]
        if matches!(
            std::env::var("ASTRA_CUT").as_deref(),
            Ok("before-undo" | "after-undo")
        ) {
            return Err("injected abort before publication".into());
        }
        #[cfg(target_os = "linux")]
        let pending = original.reserve(&root, name)?;
        private.publish("incoming",&root,name,false)?;
        #[cfg(test)] super::tests::cut("after-publish");
        #[cfg(target_os = "linux")]
        { original_guard = Some((original,pending)); }
        #[cfg(not(target_os = "linux"))]
        { original_guard = Some(original); }
        Ok(())
    })();
    if let Err(e) = operation {
        drop(original_guard);
        if private.file("original").is_ok() {
            #[cfg(test)] super::tests::cut("before-undo");
            if let Err(recovery) = private.publish("original",&root,name,false) {
                return Err(format!("{e}. Исходный файл сохранён в {slot}/original: {recovery}").into());
            }
            #[cfg(test)]
            super::tests::cut("after-undo");
        }
        private.discard("incoming",false)?;
        private.discard("original-link",false)?;
        private.discard("incoming-link",false)?;
        private.discard("recovery.json",false)?;
        root.discard(&slot,true)?;
        return Err(e);
    }
    if let Some(guard) = original_guard {
        #[cfg(target_os = "linux")]
        let (guard,pending) = guard;
        if let Err(e) = guard.retire(#[cfg(target_os = "linux")] pending) {
            return Err(format!("{e}. Исходный файл сохранён в {slot}/original").into());
        }
    }
    private.discard("recovery.json",false)?;
    root.discard(&slot,true)?;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
use crate::backup::transaction::Dir as LocalDir;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(Serialize, serde::Deserialize)]
struct LocalPlan {
    parent: (u64, u64),
    name: String,
    original: (u64, u64),
    incoming: (u64, u64),
    #[serde(default)]
    original_mode: Option<u32>,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn identity(meta: &std::fs::Metadata) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt;
    (meta.dev(), meta.ino())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn record_local(
    root: &LocalDir,
    stage: &LocalDir,
    name: &str,
    old: &std::fs::Metadata,
    new: &std::fs::Metadata,
) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    stage.lock(true)?;
    let plan = LocalPlan {
        parent: root.id()?,
        name: name.into(),
        original: identity(old),
        incoming: identity(new),
        original_mode: Some(old.mode() & 0o7777),
    };
    stage.write("recovery.json", &serde_json::to_vec(&plan)?, 0o600)?;
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn recover_local(
    parent: &std::fs::File,
    entries: &[Entry],
) -> Result<(bool, Option<String>)> {
    let root = LocalDir(parent.try_clone()?);
    let mut warnings = Vec::new();
    let mut changed = false;
    for entry in entries {
        let slot = &entry.name;
        let Some(id) = slot.strip_prefix(".fernruf-sftp-") else {
            continue;
        };
        if entry.kind != Kind::Directory
            || !uuid::Uuid::parse_str(id).is_ok_and(|v| v.to_string() == id)
        {
            continue;
        }
        let result = (|| -> Result<()> {
            let stage = root.dir(slot)?;
            stage.private()?;
            require_private_acl(&stage.0)?;
            stage.lock(true)?;
            let plan: LocalPlan = serde_json::from_reader(stage.file("recovery.json")?.take(8192))?;
            check_name(&plan.name)?;
            if plan.parent != root.id()? {
                return Err("Recovery parent changed".into());
            }
            #[cfg(target_os = "linux")]
            if let Some(mode) = plan.original_mode {
                stage.restore_cleared_mode("original", mode & 0o777, plan.original)?;
            }
            let original = match stage.file("original") {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    // No public entry is missing due to this operation.
                    warnings.push(format!("{} — {slot} (interrupted preparation)", plan.name));
                    return Ok(());
                }
                Err(e) => return Err(e.into()),
            };
            if identity(&original.metadata()?) != plan.original {
                return Err(format!("{}: displaced file changed", plan.name).into());
            }
            drop(original);
            // Never replace another writer, including a writer racing this recovery.
            if let Ok(file) = root.file(&plan.name) {
                if identity(&file.metadata()?) == plan.incoming {
                    stage.replace_private("recovery.json", "published.json")?;
                    warnings.push(format!("{} — previous copy in {slot}/original", plan.name));
                    return Ok(());
                }
            }
            stage
                .publish("original", &root, &plan.name, false)
                .map_err(|e| format!("{} — original in {slot}/original: {e}", plan.name))?;
            changed = true;
            stage.replace_private("recovery.json", "restored.json")?;
            warnings.push(format!("{} — restored, staging in {slot}", plan.name));
            Ok(())
        })();
        if let Err(e) = result {
            warnings.push(format!("{slot}: {e}"));
        }
    }
    Ok((changed, (!warnings.is_empty()).then(|| warnings.join("\n"))))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) struct Pin {
    file: std::fs::File,
    version: LocalVersion,
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[derive(PartialEq)]
struct LocalVersion {
    id: (u64,u64),
    size: u64,
    modified: (i64,i64),
    permissions: (u32,u32,u32),
    digest: [u8;32],
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn version(file:&std::fs::File)->Result<LocalVersion> {
    use sha2::{Digest,Sha256};
    use std::os::unix::fs::{FileExt,MetadataExt};
    let meta=file.metadata()?;
    require_private_acl(file)?;
    let mut hash=Sha256::new();
    let mut buf=zeroize::Zeroizing::new([0u8; 32768]);
    let mut offset=0;
    while offset<meta.len() {
        let n=file.read_at(&mut buf[..],offset)?;
        if n==0 {return Err("Destination changed during read".into())}
        hash.update(&buf[..n]);
        offset+=n as u64;
    }
    let end=file.metadata()?;
    if offset!=end.len() || (meta.ctime(),meta.ctime_nsec())!=(end.ctime(),end.ctime_nsec()) {
        return Err("Destination changed during read".into())
    }
    Ok(LocalVersion{id:identity(&meta),size:offset,modified:(meta.mtime(),meta.mtime_nsec()),
        permissions:(meta.uid(),meta.gid(),meta.mode()),digest:hash.finalize().into()})
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn pin_destination(file:std::fs::File)->Result<Pin>{
    Ok(Pin{version:version(&file)?,file})
}

// Pin B before the prompt. After capture, compare the actual displaced inode
// while the pin still prevents inode reuse. Both publication and undo are exclusive.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn rename_checked(
    parent: &std::fs::File,
    from: &str,
    to: &str,
    pin: Pin,
) -> Result<()> {
    let root = LocalDir(parent.try_clone()?);
    let old = pin.file.metadata()?;
    let new = root.file(from)?.metadata()?;
    let slot = format!(".fernruf-sftp-{}", uuid::Uuid::new_v4());
    root.mkdir(&slot)?;
    let stage = root.dir(&slot)?;
    stage.private()?;
    require_private_acl(&stage.0)?;
    record_local(&root, &stage, to, &old, &new)?;
    root.publish(to, &stage, "original", false)?;
    let result = (|| -> Result<()> {
        if identity(&stage.file("original")?.metadata()?) != identity(&old) {
            return Err("Цель изменилась после подтверждения".into());
        }
        drop(pin.file);
        let guard = stage.quiesce_lock("original", "original-link")?
            .ok_or("Цель исчезла после подтверждения")?;
        if version(guard.file())? != pin.version {
            return Err("Цель изменилась после подтверждения".into());
        }
        #[cfg(target_os = "linux")]
        let pending = guard.reserve(&root, to)?;
        root.publish(from, &root, to, false)?;
        guard.retire(#[cfg(target_os = "linux")] pending)?;
        Ok(())
    })();
    if let Err(ref e) = result {
        stage
            .publish("original", &root, to, false)
            .map_err(|undo| format!("{e}. {to} — {slot}/original: {undo}"))?;
        stage.discard("original-link", false)?;
    }
    stage.discard("recovery.json", false)?;
    root.discard(&slot, true)?;
    result
}
