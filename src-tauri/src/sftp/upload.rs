//! SFTP v3 cannot copy an inode's ACL, or atomically compare permissions at rename.
//! Keep the confirmed destination's inode and edit it under a private name instead.
use super::transfer::{Job, Update};
use super::{
    Result,
    filesystem::{Entry, Remote, child_path},
};
use crate::backup::transaction::Dir;
use crate::sync::crypto;
use russh_sftp::{
    client::{RawSftpSession, error::Error},
    protocol::{FileAttributes, OpenFlags, Packet, SftpHandle, StatusCode},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Read;
use zeroize::Zeroizing;

const BLOCK: usize = 32768;
const SERVICE: &str = "com.dimadr.fernruf.sftp-upload";
// Bound the rollback snapshot. New files can still be streamed at arbitrary size.
pub(super) const MAX_ORIGINAL: u64 = 32 * 1024 * 1024;

#[cfg(all(target_os = "macos", not(test)))]
fn keep_key(id: &str, key: &[u8]) -> Result<()> {
    use security_framework::os::macos::keychain::SecKeychain;
    SecKeychain::default()?.add_generic_password(SERVICE, id, key)?;
    Ok(())
}
#[cfg(all(target_os = "macos", not(test)))]
fn forget_key(id: &str) -> Result<()> {
    security_framework::passwords::delete_generic_password(SERVICE, id)?;
    Ok(())
}
#[cfg(test)]
fn keys() -> &'static std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>> {
    static KEYS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>> =
        std::sync::OnceLock::new();
    KEYS.get_or_init(Default::default)
}
#[cfg(test)]
fn keep_key(id: &str, key: &[u8]) -> Result<()> {
    keys().lock().unwrap().insert(id.into(), key.into());
    Ok(())
}
#[cfg(test)]
fn load_key(id: &str) -> Result<Zeroizing<Vec<u8>>> {
    Ok(Zeroizing::new(
        keys()
            .lock()
            .unwrap()
            .get(id)
            .ok_or("Unknown recovery key")?
            .clone(),
    ))
}
#[cfg(all(target_os = "macos", not(test)))]
fn load_key(id: &str) -> Result<Zeroizing<Vec<u8>>> {
    Ok(Zeroizing::new(
        security_framework::passwords::get_generic_password(SERVICE, id)?,
    ))
}
#[cfg(all(windows, not(test)))]
fn keep_key(id: &str, key: &[u8]) -> Result<()> {
    crate::platform::windows::credentials::store(&format!("{SERVICE}/{id}"), key)?;
    Ok(())
}
#[cfg(all(windows, not(test)))]
fn load_key(id: &str) -> Result<Zeroizing<Vec<u8>>> {
    crate::platform::windows::credentials::load(&format!("{SERVICE}/{id}"))?
        .ok_or_else(|| "Ключ восстановления SFTP не найден".into())
}
#[cfg(all(windows, not(test)))]
fn forget_key(id: &str) -> Result<()> {
    crate::platform::windows::credentials::delete(&format!("{SERVICE}/{id}"))?;
    Ok(())
}
#[cfg(all(not(target_os = "macos"), not(windows), not(test)))]
fn load_key(_: &str) -> Result<Zeroizing<Vec<u8>>> {
    Err("Recovery requires a platform secret store".into())
}

#[cfg(test)]
fn forget_key(id: &str) -> Result<()> {
    keys().lock().unwrap().remove(id);
    Ok(())
}
#[cfg(all(not(target_os = "macos"), not(windows), not(test)))]
fn keep_key(_: &str, _: &[u8]) -> Result<()> {
    Err("Недоступно защищённое хранилище ключа отката".into())
}
#[cfg(all(not(target_os = "macos"), not(windows), not(test)))]
fn forget_key(_: &str) -> Result<()> {
    Ok(())
}

async fn sync_file(s: &RawSftpSession, handle: &SftpHandle) -> Result<()> {
    let data = russh_sftp::ser::to_bytes(handle)?;
    match s.extended("fsync@openssh.com", data.to_vec()).await? {
        Packet::Status(status) if status.status_code == StatusCode::Ok => Ok(()),
        Packet::Status(status) => Err(Error::Status(status).into()),
        _ => Err("Некорректный ответ FSYNC".into()),
    }
}

async fn block(
    s: &RawSftpSession,
    handle: &SftpHandle,
    pos: u64,
    remaining: u64,
) -> Result<Zeroizing<Vec<u8>>> {
    let count = remaining.min(BLOCK as u64) as u32;
    let data = s.read(handle, pos, count).await?.data;
    if data.is_empty() || data.len() > count as usize {
        return Err("Неполный блок SFTP".into());
    }
    Ok(Zeroizing::new(data.to_vec()))
}

async fn contents(s: &RawSftpSession, h: &SftpHandle, size: u64) -> Result<Zeroizing<Vec<u8>>> {
    let mut out = Zeroizing::new(Vec::new());
    while (out.len() as u64) < size {
        let pos = out.len() as u64;
        out.extend_from_slice(&block(s, h, pos, size - pos).await?);
    }
    Ok(out)
}

async fn write_bytes(s: &RawSftpSession, h: &SftpHandle, bytes: &[u8]) -> Result<()> {
    for (i, piece) in bytes.chunks(BLOCK).enumerate() {
        s.write(h, (i * BLOCK) as u64, piece.to_vec()).await?;
    }
    Ok(())
}
async fn finish_size(s: &RawSftpSession, h: &SftpHandle, size: u64) -> Result<()> {
    s.fsetstat(
        h,
        FileAttributes {
            size: Some(size),
            ..Default::default()
        },
    )
    .await?;
    sync_file(s, h).await
}

async fn single_link(s: &RawSftpSession, dir: &str, name: &str) -> Result<()> {
    // OpenSSH's Unix long listing carries st_nlink. Other server formats fail closed.
    let handle = s.opendir(dir).await?.handle;
    let check = async {
        loop {
            let entries = s.readdir(&handle).await?.files;
            if entries.is_empty() {
                return Err("Нет данных о числе ссылок".into());
            }
            for entry in entries {
                if entry.filename.as_bytes() == name.as_bytes() {
                    let mut fields = entry.longname.split_ascii_whitespace();
                    if !fields.next().is_some_and(|mode| mode.starts_with('-'))
                        || fields.next() != Some("1")
                    {
                        return Err("Для замены требуется обычный файл с одной ссылкой".into());
                    }
                    return Ok(());
                }
            }
        }
    }
    .await;
    s.close(handle).await?;
    check
}

const PREFIX: &str = ".fernruf-upload-";
const LOCAL: &str = "sftp-recovery";

#[derive(Serialize, Deserialize)]
enum Phase {
    Capturing,
    Writing,
    Publishing { digest: [u8; 32], size: u64 },
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    host: String,
    parent: String,
    name: String,
    held: String,
    uid: u32,
    gid: u32,
    mode: u32,
    size: u64,
    mtime: Option<u32>,
    phase: Phase,
}

struct Journal {
    root: Dir,
    dir: Dir,
    id: String,
    key: Zeroizing<Vec<u8>>,
}
impl Journal {
    fn root(job: &Job) -> Result<Dir> {
        let root = Dir::home(&job.data_dir)?.ensure(LOCAL)?;
        root.private()?;
        Ok(root)
    }
    fn create(job: &Job, receipt: &Receipt) -> Result<Self> {
        let root = Self::root(job)?;
        let id = uuid::Uuid::new_v4().to_string();
        root.mkdir(&id)?;
        let dir = root.dir(&id)?;
        dir.private()?;
        dir.lock(true)?;
        let key = Zeroizing::new(crypto::random::<{ crypto::KEY }>()?.to_vec());
        keep_key(&id, &key)?;
        let journal = Self { root, dir, id, key };
        journal.record(receipt)?;
        Ok(journal)
    }
    fn open(job: &Job, id: &str) -> Result<Self> {
        if uuid::Uuid::parse_str(id)?.to_string() != id {
            return Err("Invalid recovery ID".into());
        }
        let root = Self::root(job)?;
        let dir = root.dir(id)?;
        dir.private()?;
        dir.lock(true)?;
        let key = load_key(id)?;
        if key.len() != crypto::KEY {
            return Err("Invalid recovery key".into());
        }
        Ok(Self {
            root,
            dir,
            id: id.into(),
            key,
        })
    }
    fn save(&self, name: &str, data: &[u8]) -> Result<()> {
        let nonce = crypto::random::<{ crypto::NONCE }>()?;
        let aad = format!("Fernruf SFTP v2/{}/{name}", self.id);
        let mut sealed = nonce.to_vec();
        sealed.extend(crypto::encrypt(&self.key, &nonce, aad.as_bytes(), data)?);
        self.dir.discard("next", false)?;
        self.dir.write("next", &sealed, 0o600)?;
        self.dir.replace_private("next", name)?;
        Ok(())
    }
    fn read(&self, name: &str, limit: u64) -> Result<Zeroizing<Vec<u8>>> {
        let mut bytes = Vec::new();
        self.dir
            .file(name)?
            .take(limit + 41)
            .read_to_end(&mut bytes)?;
        if bytes.len() < 40 || bytes.len() as u64 > limit + 40 {
            return Err("Invalid recovery file".into());
        }
        let (nonce, body) = bytes.split_at(crypto::NONCE);
        let aad = format!("Fernruf SFTP v2/{}/{name}", self.id);
        Ok(crypto::decrypt(&self.key, nonce, aad.as_bytes(), body)?)
    }
    fn record(&self, receipt: &Receipt) -> Result<()> {
        self.save("receipt", &serde_json::to_vec(receipt)?)
    }
    fn retire(self) -> Result<()> {
        let Self { root, dir, id, key } = self;
        drop(key);
        // Record the verified outcome as an atomic tombstone before deleting
        // the receipt or the key. A stop after this rename is finished by the
        // `completed-<id>` branch of finalize without needing the receipt.
        let done = format!("completed-{id}");
        #[cfg(windows)]
        {
            // Windows keeps the lock file and directory undeletable while the
            // byte-range lock/directory handles are open; release both first.
            dir.unlock();
            drop(dir);
            root.publish(&id, &done)?;
        }
        #[cfg(not(windows))]
        {
            drop(dir);
            root.publish(&id, &root, &done, false)?;
        }
        finish_local(&root, &done, &id)
    }
}

pub(super) enum Source<'a> {
    Local(std::fs::File),
    Staged(&'a SftpHandle, [u8; 32]),
}

pub(super) async fn attrs(s: &RawSftpSession, path: &str) -> Result<Option<FileAttributes>> {
    match s.lstat(path).await {
        Ok(reply) => Ok(Some(reply.attrs)),
        Err(Error::Status(e)) if e.status_code == StatusCode::NoSuchFile => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn private_dir(a: &FileAttributes, owner: u32) -> Result<()> {
    if !a.is_dir() || a.uid != Some(owner) || a.permissions.map(|p| p & 0o7777) != Some(0o700) {
        return Err("Каталог замены не является приватным".into());
    }
    Ok(())
}

impl Receipt {
    fn identity(&self, a: &FileAttributes) -> Result<()> {
        let mode = a.permissions.ok_or("Нет сведений о правах")? & 0o7777;
        if !a.is_regular()
            || a.uid != Some(self.uid)
            || a.gid != Some(self.gid)
            || (mode != self.mode && mode != self.mode & 0o777)
        {
            return Err("Изменились файл, владелец или группа".into());
        }
        Ok(())
    }
}

// OpenSSH copy-data runs entirely on the server. Bound each request so
// cancellation is observed even when copying large files on slow storage.
async fn copy_staged(
    s: &RawSftpSession,
    input: &SftpHandle,
    h: &SftpHandle,
    size: u64,
    job: &Job,
    path: &str,
) -> Result<()> {
    let start = std::time::Instant::now();
    let mut pos = 0;
    while pos < size {
        job.check()?;
        let length = (size - pos).min(4 * 1024 * 1024);
        let data = russh_sftp::ser::to_bytes(&(input, pos, length, h, pos))?;
        match s.extended("copy-data", data.to_vec()).await? {
            Packet::Status(status) if status.status_code == StatusCode::Ok => (),
            Packet::Status(status) => return Err(Error::Status(status).into()),
            _ => return Err("Invalid SFTP copy-data response".into()),
        }
        pos += length;
        (job.notify)(Update::Progress {
            path: path.into(),
            done: pos,
            total: size,
            speed: (pos as f64 / start.elapsed().as_secs_f64().max(0.001)) as u64,
        })?;
    }
    Ok(())
}

pub(super) async fn publish(
    server: &Remote,
    parent: &str,
    name: &str,
    source: Source<'_>,
    size: u64,
    confirmed: &Entry,
    job: &Job,
) -> Result<()> {
    let s = &*server.wire;
    let target = child_path(parent, name);
    let initial = s.lstat(&target).await?.attrs;
    if !initial.is_regular()
        || initial.size != confirmed.size
        || initial.mtime.map(i64::from) != confirmed.modified
        || initial.size.is_none_or(|n| n > MAX_ORIGINAL)
    {
        return Err("Цель изменилась или превышает предел отката 32 МиБ".into());
    }
    let mut receipt = Receipt {
        host: job.host.clone(),
        parent: parent.into(),
        name: name.into(),
        held: format!("original-{}", uuid::Uuid::new_v4()),
        uid: initial.uid.ok_or("Неизвестный владелец")?,
        gid: initial.gid.ok_or("Unknown group")?,
        mode: initial.permissions.ok_or("Нет сведений о правах")? & 0o7777,
        size: initial.size.unwrap(),
        mtime: initial.mtime,
        phase: Phase::Capturing,
    };
    let journal = Journal::create(job, &receipt)?;
    let dir = child_path(parent, &format!("{PREFIX}{}", journal.id));
    let held = child_path(&dir, &receipt.held);
    if let Err(e) = s
        .mkdir(
            &dir,
            FileAttributes {
                permissions: Some(0o700),
                ..Default::default()
            },
        )
        .await
    {
        // No capture request has been sent yet, even if the mkdir reply was lost.
        journal.retire()?;
        return Err(e.into());
    }
    let result: Result<()> = async {
        private_dir(&s.lstat(&dir).await?.attrs, receipt.uid)?;
        job.check()?;
        s.rename(&target, &held).await?;
        let old = s.lstat(&held).await?.attrs;
        receipt.identity(&old)?;
        if old.size != initial.size
            || old.mtime != initial.mtime
            || old.permissions != initial.permissions
        {
            return Err("Целевой файл изменился".into());
        }
        single_link(s, &dir, &receipt.held).await?;
        let h = s
            .open(
                &held,
                OpenFlags::READ | OpenFlags::WRITE,
                FileAttributes::default(),
            )
            .await?
            .handle;
        let actual = s.fstat(&h).await?.attrs;
        receipt.identity(&actual)?;
        if actual.size != initial.size || actual.mtime != initial.mtime {
            return Err("Целевой файл изменился".into());
        }
        let original = contents(s, &h, receipt.size).await?;
        journal.save("original", &original)?;
        receipt.phase = Phase::Writing;
        journal.record(&receipt)?;
        job.check()?;
        if receipt.mode & 0o7000 != 0 {
            if receipt.mode & 0o1000 != 0 || original.is_empty() {
                return Err("Нельзя безопасно снять специальные биты".into());
            }
            s.write(&h, 0, vec![original[0]]).await?;
            if s.fstat(&h)
                .await?
                .attrs
                .permissions
                .is_none_or(|p| p & 0o7000 != 0)
            {
                return Err("Сервер сохранил специальные биты".into());
            }
        }
        let digest = match source {
            Source::Staged(input, digest) => {
                let actual = s.fstat(input).await?.attrs;
                if !actual.is_regular()
                    || actual.size != Some(size)
                    || actual.uid != Some(receipt.uid)
                {
                    return Err("Размер источника изменился".into());
                }
                copy_staged(s, input, &h, size, job, &target).await?;
                digest
            }
            Source::Local(mut file) => {
                let mut pos = 0;
                let mut hash = Sha256::new();
                let mut buf = Zeroizing::new(vec![0; BLOCK]);
                let start = std::time::Instant::now();
                let mut last_update = start;
                loop {
                    job.check()?;
                    let n = file.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    if n as u64 > size - pos {
                        return Err("Размер источника изменился".into());
                    }
                    hash.update(&buf[..n]);
                    s.write(&h, pos, buf[..n].to_vec()).await?;
                    pos += n as u64;
                    if pos == n as u64 || pos == size || last_update.elapsed().as_millis() > 150 {
                        last_update = std::time::Instant::now();
                        (job.notify)(Update::Progress {
                            path: target.clone(),
                            done: pos,
                            total: size,
                            speed: (pos as f64 / start.elapsed().as_secs_f64().max(0.001)) as u64,
                        })?;
                    }
                }
                if pos != size {
                    return Err("Размер источника изменился".into());
                }
                hash.finalize().into()
            }
        };
        finish_size(s, &h, size).await?;
        receipt.identity(&s.fstat(&h).await?.attrs)?;
        s.close(h).await?;
        job.check()?;
        receipt.phase = Phase::Publishing { digest, size };
        journal.record(&receipt)?;
        job.check()?;
        s.rename(&held, &target).await?;
        Ok(())
    }
    .await;
    if let Err(cause) = result {
        // Use the durable record, also when a reply or directory sync was lost.
        if let Err(e) = rollback(s, &dir, &journal).await {
            let id = &journal.id;
            let e = format!("{cause}. {e}");
            return Err(
                format!("Требуется проверка {dir}; ключ отката {SERVICE}/{id}: {e}").into(),
            );
        }
        journal.retire()?;
        return Err(cause);
    }
    s.rmdir(&dir).await?;
    journal.retire()
}

async fn verify_public(
    s: &RawSftpSession,
    path: &str,
    receipt: &Receipt,
    size: u64,
    digest: &[u8; 32],
) -> Result<()> {
    let a = s.lstat(path).await?.attrs;
    receipt.identity(&a)?;
    if a.size != Some(size) {
        return Err("Published file size changed".into());
    }
    let h = s
        .open(path, OpenFlags::READ, FileAttributes::default())
        .await?
        .handle;
    let mut hash = Sha256::new();
    let mut pos = 0;
    while pos < size {
        let data = block(s, &h, pos, size - pos).await?;
        pos += data.len() as u64;
        hash.update(&data[..]);
    }
    s.close(h).await?;
    if <[u8; 32]>::from(hash.finalize()) != *digest {
        return Err("Published file differs from the recovery record".into());
    }
    Ok(())
}

async fn rollback(s: &RawSftpSession, dir: &str, journal: &Journal) -> Result<()> {
    let mut receipt: Receipt = serde_json::from_slice(&journal.read("receipt", 65536)?)?;
    private_dir(&s.lstat(dir).await?.attrs, receipt.uid)?;
    let target = child_path(&receipt.parent, &receipt.name);
    let held = child_path(dir, &receipt.held);
    if attrs(s, &held).await?.is_some() {
        if attrs(s, &target).await?.is_some() {
            return Err(
                "Preserve the newly occupied destination separately before retrying".into(),
            );
        }
        if !matches!(receipt.phase, Phase::Capturing) {
            let original = journal.read("original", MAX_ORIGINAL)?;
            if original.len() as u64 != receipt.size {
                return Err("Invalid recovery length".into());
            }
            let old = s.lstat(&held).await?.attrs;
            receipt.identity(&old)?;
            single_link(s, dir, &receipt.held).await?;
            let h = s
                .open(
                    &held,
                    OpenFlags::READ | OpenFlags::WRITE,
                    FileAttributes::default(),
                )
                .await?
                .handle;
            let actual = s.fstat(&h).await?.attrs;
            receipt.identity(&actual)?;
            let intact = actual.size == Some(receipt.size)
                && contents(s, &h, receipt.size).await?[..] == original[..];
            if !intact {
                if actual.permissions.is_none_or(|p| p & 0o7000 != 0) {
                    return Err("Unsafe special permission bits during recovery".into());
                }
                write_bytes(s, &h, &original).await?;
                finish_size(s, &h, receipt.size).await?;
            }
            s.close(h).await?;
            receipt.phase = Phase::Publishing {
                size: receipt.size,
                digest: Sha256::digest(&*original).into(),
            };
            journal.record(&receipt)?;
        }
        // OpenSSH v3 ordinary rename is exclusive, including on a racing create.
        s.rename(&held, &target).await?;
    } else {
        match &receipt.phase {
            Phase::Publishing { size, digest } => {
                verify_public(s, &target, &receipt, *size, digest).await?
            }
            Phase::Capturing if attrs(s, &target).await?.is_some() => (),
            _ => return Err("Missing captured file. Recovery material retained".into()),
        }
    }
    s.rmdir(dir).await?;
    Ok(())
}

pub(super) async fn recover(server: &Remote, parent: &str, folder: &str, job: &Job) -> Result<()> {
    let id = folder
        .strip_prefix(PREFIX)
        .ok_or("Select a Fernruf recovery directory")?;
    let journal = Journal::open(job, id)?;
    let receipt: Receipt = serde_json::from_slice(&journal.read("receipt", 65536)?)?;
    if receipt.host != job.host || receipt.parent != parent {
        return Err("Recovery belongs to a different host or directory".into());
    }
    rollback(&server.wire, &child_path(parent, folder), &journal).await?;
    journal.retire()
}

fn finish_local(root: &Dir, slot: &str, id: &str) -> Result<()> {
    forget_key(id)?;
    let dir = root.dir(slot)?;
    dir.private()?;
    dir.lock(true)?;
    // The tombstone is ours; release the byte-range lock before removing it.
    dir.unlock();
    for name in ["next", "original", "receipt", "lock"] {
        dir.discard(name, false)?;
    }
    drop(dir);
    root.discard(slot, true)?;
    Ok(())
}

// Reconcile even if rmdir succeeded but the server acknowledgement never arrived.
// No server writes. A missing directory by itself is never proof of publication.
pub(super) async fn finalize(server: &Remote, parent: &str, job: &Job) -> Result<()> {
    let path = job.data_dir.join(LOCAL);
    let entries = match std::fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let root = Journal::root(job)?;
    let mut pending = false;
    for entry in entries {
        job.check()?;
        let name = entry?.file_name();
        let Some(slot) = name.to_str() else { continue };
        let id = slot.strip_prefix("completed-").unwrap_or(slot);
        if !uuid::Uuid::parse_str(id).is_ok_and(|value| value.to_string() == id) {
            continue;
        }
        let result: Result<()> = async {
            if id != slot {
                let dir = root.dir(slot)?;
                dir.private()?;
                dir.lock(true)?;
                dir.unlock();
                drop(dir);
                // Never retire a key if a live receipt of that ID still exists.
                match root.dir(id) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
                    _ => return Err("Conflicting SFTP receipts".into()),
                }
                return finish_local(&root, slot, id);
            }
            let journal = Journal::open(job, id)?;
            let receipt: Receipt = serde_json::from_slice(&journal.read("receipt", 65536)?)?;
            if receipt.host != job.host || receipt.parent != parent {
                return Ok(());
            }
            let wire = &server.wire;
            if attrs(wire, &child_path(parent, &format!("{PREFIX}{id}")))
                .await?
                .is_some()
            {
                return Ok(());
            }
            let Phase::Publishing { size, ref digest } = receipt.phase else {
                return Err("Missing transaction directory".into());
            };
            verify_public(
                wire,
                &child_path(parent, &receipt.name),
                &receipt,
                size,
                digest,
            )
            .await?;
            journal.retire()
        }
        .await;
        if result.is_err() {
            pending = true;
        }
    }
    if pending {
        return Err("Восстановление SFTP не завершено. Проверьте назначение и хранилище ключей.".into());
    }
    Ok(())
}

#[cfg(all(test, windows))]
mod local_tests {
    use super::*;

    #[test]
    fn retire_moves_to_completed_tombstone_before_cleaning() {
        let temp = std::env::temp_dir().join(format!(
            "fernruf-upload-retire-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&temp).unwrap();
        let root = Dir::home(&temp).unwrap().ensure(LOCAL).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        root.mkdir(&id).unwrap();
        let dir = root.dir(&id).unwrap();
        dir.private().unwrap();
        dir.lock(true).unwrap();
        dir.write("receipt", b"receipt", 0o600).unwrap();
        dir.write("original", b"original", 0o600).unwrap();
        keep_key(&id, &[7u8; crypto::KEY]).unwrap();
        let journal = Journal {
            root,
            dir,
            id: id.clone(),
            key: Zeroizing::new(vec![0u8; crypto::KEY]),
        };
        journal.retire().unwrap();
        assert!(journal_root_missing(&temp, &id));
        assert!(journal_root_missing(&temp, &format!("completed-{id}")));
        assert!(load_key(&id).is_err(), "key must be forgotten after tombstone");
        let _ = std::fs::remove_dir_all(&temp);
    }

    fn journal_root_missing(dir: &std::path::Path, name: &str) -> bool {
        let root = match Dir::home(dir).and_then(|home| home.dir(LOCAL)) {
            Ok(root) => root,
            Err(_) => return true,
        };
        matches!(root.dir(name), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
    }
}
