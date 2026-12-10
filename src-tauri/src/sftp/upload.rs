//! SFTP v3 cannot copy an inode's ACL, or atomically compare permissions at rename.
//! Keep the confirmed destination's inode and edit it under a private name instead.
use super::{
    Result,
    filesystem::{Entry, Remote, child_path},
};
use crate::sync::crypto;
use russh_sftp::{
    client::{RawSftpSession, error::Error},
    protocol::{FileAttributes, OpenFlags, Packet, SftpHandle, StatusCode},
};
use zeroize::Zeroizing;

const BLOCK: usize = 32768;
const SERVICE: &str = "com.dimadr.fernruf.sftp-upload";
// Bound the rollback snapshot. New files can still be streamed at arbitrary size.
const MAX_ORIGINAL: u64 = 32 * 1024 * 1024;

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
fn keep_key(_: &str, _: &[u8]) -> Result<()> {
    Ok(())
}
#[cfg(test)]
fn forget_key(_: &str) -> Result<()> {
    Ok(())
}
#[cfg(all(not(target_os = "macos"), not(test)))]
fn keep_key(_: &str, _: &[u8]) -> Result<()> {
    Err("Недоступно защищённое хранилище ключа отката".into())
}
#[cfg(all(not(target_os = "macos"), not(test)))]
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

pub(super) async fn publish(
    server: &Remote,
    parent: &str,
    name: &str,
    temp: &str,
    confirmed: &Entry,
) -> Result<()> {
    let s = &*server.wire;
    let target = child_path(parent, name);
    let incoming = s
        .open(
            child_path(parent, temp),
            OpenFlags::READ,
            FileAttributes::default(),
        )
        .await?
        .handle;
    let staged = s.fstat(&incoming).await?.attrs;
    let size = staged.size.ok_or("Неизвестный размер загрузки")?;
    let owner = staged.uid.ok_or("Неизвестный владелец")?;
    let id = uuid::Uuid::new_v4().to_string();
    let dir = child_path(parent, &format!(".fernruf-upload-{id}"));
    let held = child_path(&dir, name);
    let undo = child_path(&dir, if name == "undo" { "undo-1" } else { "undo" });
    let key = Zeroizing::new(crypto::random::<{ crypto::KEY }>()?);
    keep_key(&id, &key[..])?;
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
        forget_key(&id)?;
        return Err(e.into());
    }
    let mut captured = false;
    let mut changed = false;
    let mut undo_created = false;
    let mut original = Zeroizing::new(Vec::new());
    let mut destination = None;
    let result: Result<()> = async {
        let d = s.lstat(&dir).await?.attrs;
        if !d.is_dir() || d.uid != Some(owner) || d.permissions.map(|p| p & 0o7777) != Some(0o700) {
            return Err("Каталог замены не является приватным".into());
        }
        // OpenSSH's ordinary RENAME is exclusive. Never use posix-rename here.
        s.rename(&target, &held).await?;
        captured = true;
        let old = s.lstat(&held).await?.attrs;
        if !old.is_regular()
            || old.uid != Some(owner)
            || old.gid.is_none()
            || old.size != confirmed.size
            || old.mtime.map(i64::from) != confirmed.modified
            || old.size.is_none_or(|n| n > MAX_ORIGINAL)
        {
            return Err("Цель изменилась или превышает предел отката 32 МиБ".into());
        }
        single_link(s, &dir, name).await?;
        let handle = s
            .open(
                &held,
                OpenFlags::READ | OpenFlags::WRITE,
                FileAttributes::default(),
            )
            .await?
            .handle;
        destination = Some(handle);
        let h = destination.as_ref().unwrap();
        let actual = s.fstat(h).await?.attrs;
        if !actual.is_regular()
            || actual.uid != old.uid
            || actual.gid != old.gid
            || actual.size != old.size
            || actual.mtime != old.mtime
        {
            return Err("Целевой файл изменился".into());
        }
        original = contents(s, h, old.size.unwrap()).await?;
        let nonce = crypto::random::<{ crypto::NONCE }>()?;
        let ciphertext = crypto::encrypt(&key[..], &nonce, id.as_bytes(), &original)?;
        let backup = s
            .open(
                &undo,
                OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE,
                FileAttributes {
                    permissions: Some(0o600),
                    ..Default::default()
                },
            )
            .await?
            .handle;
        undo_created = true;
        let mut envelope = nonce.to_vec();
        envelope.extend(ciphertext);
        write_bytes(s, &backup, &envelope).await?;
        sync_file(s, &backup).await?;
        s.close(backup).await?;
        // Never set the mode from a snapshot. On Unix an unprivileged data
        // write drops set-id bits in the kernel. Probe with unchanged data.
        if actual.permissions.ok_or("Нет сведений о правах")? & 0o7000 != 0 {
            if actual.permissions.unwrap() & 0o1000 != 0 || original.is_empty() {
                return Err("Нельзя безопасно снять специальные биты".into());
            }
            s.write(h, 0, vec![original[0]]).await?;
            if s.fstat(h)
                .await?
                .attrs
                .permissions
                .is_none_or(|p| p & 0o7000 != 0)
            {
                return Err("Сервер сохранил специальные биты".into());
            }
        }
        changed = true;
        let mut pos = 0;
        while pos < size {
            let data = block(s, &incoming, pos, size - pos).await?;
            s.write(h, pos, data.to_vec()).await?;
            pos += data.len() as u64;
        }
        finish_size(s, h, size).await?;
        s.rename(&held, &target).await?;
        captured = false;
        Ok(())
    }
    .await;
    let recovery: Result<()> = async {
        if result.is_err() && captured {
            if changed {
                let h = destination.as_ref().ok_or("Нет дескриптора отката")?;
                write_bytes(s, h, &original).await?;
                finish_size(s, h, original.len() as u64).await?;
            }
            s.rename(&held, &target).await?;
        }
        if let Some(h) = destination {
            s.close(h).await?;
        }
        s.close(incoming).await?;
        if undo_created {
            s.remove(&undo).await?;
        }
        s.rmdir(&dir).await?;
        forget_key(&id)?;
        Ok(())
    }
    .await;
    if let Err(e) = recovery {
        return Err(format!("Требуется проверка {dir}; ключ отката {SERVICE}/{id}: {e}").into());
    }
    result
}
