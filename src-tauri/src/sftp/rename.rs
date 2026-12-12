//! Use the same-inode rule of POSIX rename only on private, disposable links.
//! Every move to a public name is the ordinary, no-clobber SFTP v3 rename.
use super::{
    Result,
    filesystem::{Directory, Remote, child_path},
    transfer::Job,
    upload::attrs,
};
use russh_sftp::{client::RawSftpSession, protocol::FileAttributes};
use uuid::Uuid;

#[cfg(test)]
thread_local! {
    pub(super) static BEFORE_PUBLISH: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

async fn clean(s: &RawSftpSession, dir: &str, pin: &str, witness: &str) -> Result<()> {
    for name in [pin, witness] {
        if attrs(s, name).await?.is_some() {
            s.remove(name).await?;
        }
    }
    s.rmdir(dir).await?;
    Ok(())
}

pub(super) async fn replace(
    server: &Remote,
    directory: &Directory,
    from: &str,
    to: &str,
    job: &mut Job,
) -> Result<()> {
    if !server.checked_rename {
        return Err(
            "Для безопасной замены требуются расширения OpenSSH hardlink и posix-rename".into(),
        );
    }
    let s = &*server.wire;
    let parent = directory.path();
    let src = child_path(parent, from);
    let dst = child_path(parent, to);
    let id = Uuid::new_v4();
    let dir = child_path(parent, &format!(".fernruf-rename-{id}"));
    // The displaced file retains its basename if the connection is lost.
    let held = child_path(&dir, to);
    let pin = child_path(&dir, &format!(".pin-{id}"));
    let witness = child_path(&dir, &format!(".witness-{id}"));
    if held == pin || held == witness {
        return Err("Конфликт имён резервирования".into());
    }
    s.mkdir(
        &dir,
        FileAttributes {
            permissions: Some(0o700),
            ..Default::default()
        },
    )
    .await?;
    let private = s.lstat(&dir).await?.attrs;
    if !private.is_dir() || private.permissions.is_none_or(|m| m & 0o7777 != 0o700) {
        return Err(format!("Невозможно подтвердить приватность {dir}").into());
    }

    let consent: Result<()> = async {
        s.hardlink(&dst, &pin).await?;
        let pinned = s.lstat(&pin).await?.attrs;
        if !pinned.is_regular() {
            return Err("Назначение изменилось".into());
        }
        job.confirm(directory, to).await?;
        job.check()
    }
    .await;
    if let Err(cause) = consent {
        clean(s, &dir, &pin, &witness)
            .await
            .map_err(|e| format!("{cause}. {dir}: {e}"))?;
        return Err(cause);
    }

    if let Err(e) = s.rename(&dst, &held).await {
        // A missing reply does not prove that the server left dst untouched.
        return Err(format!("Проверьте {dst} и {held}: {e}").into());
    }
    let publish: Result<()> = async {
        if !s.lstat(&held).await?.attrs.is_regular() {
            return Err("Тип назначения изменился".into());
        }
        s.hardlink(&held, &witness).await?;
        // rename(pin,witness) is a no-op iff both entries refer to one file.
        // On mismatch pin vanishes. The captured object is still safe at held.
        s.posix_rename(&pin, &witness).await?;
        if !attrs(s, &pin).await?.is_some_and(|a| a.is_regular()) {
            return Err("После подтверждения назначение заменено другим файлом".into());
        }
        #[cfg(test)]
        if let Some(hook) = BEFORE_PUBLISH.take() {
            hook();
        }
        job.check()?;
        s.rename(&src, &dst).await?;
        Ok(())
    }
    .await;

    match publish {
        Ok(()) => {
            s.remove(&held)
                .await
                .map_err(|e| format!("Переименовано. Прежний файл в {held}: {e}"))?;
            clean(s, &dir, &pin, &witness)
                .await
                .map_err(|e| format!("Переименовано. Проверьте {dir}: {e}"))?;
            Ok(())
        }
        Err(cause) => {
            // Do not unlink anything if another client now owns the public name
            // or if the outcome of publishing src is indeterminate.
            s.rename(&held, &dst)
                .await
                .map_err(|e| format!("{cause}. Проверьте {dst}. Прежний файл в {held}: {e}"))?;
            clean(s, &dir, &pin, &witness)
                .await
                .map_err(|e| format!("{cause}. {dir}: {e}"))?;
            Err(cause)
        }
    }
}
