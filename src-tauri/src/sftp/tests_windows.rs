//! Targeted Windows tests for the local SFTP side. Remote transport is the
//! same `russh-sftp` code on both platforms; these tests cover the native
//! primitives that differ: reparse rejection, private temporary files and the
//! confirmed-destination replacement.

use super::filesystem::Directory;
use super::*;
use std::{
    fs,
    future::Future,
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "omny-sftp-win-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn check(test: impl Future<Output = Result<()>>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(test)
        .unwrap()
}
fn local(temp: &Temp) -> String {
    temp.0.to_str().unwrap().into()
}

#[test]
fn local_listing_and_file_operations_use_native_paths() {
    check(async {
        let temp = Temp::new();
        fs::create_dir(temp.0.join("folder"))?;
        fs::write(temp.0.join("data.txt"), b"abc")?;
        let path = local(&temp);
        let root = Directory::root(Side::Local, Some(&path), None).await?;
        let listing = root.entries().await?;
        let file = listing.iter().find(|entry| entry.name == "data.txt").unwrap();
        assert!(matches!(file.kind, Kind::File));
        assert_eq!(file.size, Some(3));
        let folder = listing.iter().find(|entry| entry.name == "folder").unwrap();
        assert!(matches!(folder.kind, Kind::Directory));

        root.mkdir("created").await?;
        let created = root.descend("created").await?;
        assert!(created.entries().await?.is_empty());

        root.rename("data.txt", "renamed.txt", false).await?;
        assert!(!temp.0.join("data.txt").exists());
        assert_eq!(fs::read(temp.0.join("renamed.txt"))?, b"abc");
        root.remove("renamed.txt", false).await?;
        assert!(!temp.0.join("renamed.txt").exists());

        let mut file = root.local_file("private.bin", true)?;
        file.write_all(b"secret")?;
        file.sync_all()?;
        drop(file);
        let opened = root.local_file("private.bin", false)?;
        assert_eq!(opened.metadata()?.len(), 6);
        root.remove("private.bin", false).await?;
        Ok(())
    })
}

#[test]
fn local_overwrite_keeps_the_confirmed_version_or_restores_it() {
    check(async {
        let temp = Temp::new();
        let path = local(&temp);
        let root = Directory::root(Side::Local, Some(&path), None).await?;
        fs::write(temp.0.join("item"), b"old")?;
        let confirmed = root.local_stamp("item")?.unwrap();
        let mut output = root.local_file(".part", true)?;
        output.write_all(b"new")?;
        output.sync_all()?;
        let incoming = Directory::file_stamp(&output)?;
        drop(output);
        root.local_replace(".part", "item", &confirmed, &incoming)?;
        assert_eq!(fs::read(temp.0.join("item"))?, b"new");
        assert!(!temp.0.join(".part").exists());
        assert_eq!(
            fs::read_dir(&temp.0)?
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(".fernruf-sftp-"))
                .count(),
            0,
            "replacement slot must be removed"
        );

        // The destination changes after the preview. The copy must fail and the
        // changed destination must remain in place.
        fs::write(temp.0.join("item"), b"old")?;
        let confirmed = root.local_stamp("item")?.unwrap();
        fs::write(temp.0.join("item"), b"changed by another writer")?;
        let mut output = root.local_file(".part", true)?;
        output.write_all(b"new")?;
        output.sync_all()?;
        let incoming = Directory::file_stamp(&output)?;
        drop(output);
        let result = root.local_replace(".part", "item", &confirmed, &incoming);
        assert!(result.is_err());
        assert_eq!(
            fs::read(temp.0.join("item"))?,
            b"changed by another writer"
        );
        Ok(())
    })
}

#[test]
fn local_side_never_follows_a_reparse_point() {
    check(async {
        let temp = Temp::new();
        let outside = temp.0.join("outside");
        fs::write(&outside, b"keep")?;
        let link = temp.0.join("link");
        if std::os::windows::fs::symlink_file(&outside, &link).is_err() {
            // Creating symlinks needs developer mode or SeCreateSymbolicLink.
            return Ok(());
        }
        let path = local(&temp);
        let root = Directory::root(Side::Local, Some(&path), None).await?;
        assert!(matches!(
            root.stat("link").await?.unwrap().kind,
            Kind::Link
        ));
        assert!(root.local_file("link", false).is_err());
        root.remove("link", false).await?;
        assert!(!link.exists());
        assert_eq!(fs::read(&outside)?, b"keep");
        Ok(())
    })
}

#[test]
fn subsystem_uses_the_absolute_windows_openssh_client() {
    let path = crate::platform::openssh::program("ssh");
    assert!(path.is_absolute());
    assert!(path.ends_with("OpenSSH\\ssh.exe"));
    let command = subsystem_command("sample-host", false).unwrap();
    let command = command.as_std();
    assert_eq!(command.get_program(), path.as_os_str());
    let args: Vec<_> = command
        .get_args()
        .map(|arg| arg.to_str().unwrap())
        .collect();
    assert!(args.ends_with(&["-s", "--", "sample-host", "sftp"]));
    for option in [
        "BatchMode=yes",
        "StrictHostKeyChecking=yes",
        "ForwardAgent=no",
        "PermitLocalCommand=no",
        "ClearAllForwardings=yes",
    ] {
        assert!(args.windows(2).any(|pair| pair == ["-o", option]));
    }
    assert_eq!(command.get_envs().count(), 0, "keep the agent environment");
    assert!(subsystem_command("-oProxyCommand=x", false).is_err());
}
