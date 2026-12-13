//! Targeted Windows tests for the local SFTP side. Remote transport is the
//! same `russh-sftp` code on both platforms; these tests cover the native
//! primitives that differ: reparse rejection, private temporary files and the
//! confirmed-destination replacement.

use super::filesystem::Directory;
use super::transfer::{Job, Update};
use super::{Action, Request, perform};
use super::*;
use std::{
    fs,
    future::Future,
    io::Write,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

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

/// The round-trip test drives the same `ssh.exe` subsystem command as the
/// application. It needs a local alias `fernruf-test` that authenticates to the
/// native OpenSSH server, so it is opt-in on the stand.
fn server() -> tokio::process::Command {
    subsystem_command("fernruf-test", false).unwrap()
}

fn harness(data_dir: PathBuf) -> (Job, watch::Sender<bool>) {
    let (stop, receiver) = watch::channel(false);
    let (answers, replies) = mpsc::channel(1);
    let job = Job {
        host: "windows-local".into(),
        data_dir,
        stop: receiver,
        answers: replies,
        partial: None,
        visited: 0,
        ticket: 0,
        last_update: Instant::now() - Duration::from_secs(2),
        notify: Box::new(move |update| {
            if let Update::Overwrite { ticket, .. } = update {
                answers.try_send((ticket, true))?;
            }
            Ok(())
        }),
    };
    (job, stop)
}

async fn step<T>(
    label: &str,
    future: impl Future<Output = super::Result<T>>,
) -> super::Result<T> {
    future.await.map_err(|error| format!("{label}: {error}").into())
}

fn request(side: Side, path: &str, action: Action) -> Request {
    Request {
        side,
        path: Some(path.into()),
        action,
    }
}

#[test]
#[ignore = "requires the local fernruf-test SFTP alias"]
fn real_sftp_server_round_trip_overwrite_and_delete() {
    check(async {
        let temp = Temp::new();
        let (a, b, c) = (temp.0.join("a"), temp.0.join("b"), temp.0.join("c"));
        for path in [&a, &b, &c, &temp.0.join("journal")] {
            fs::create_dir(path)?;
        }
        // Win32 names cannot contain the control characters and trailing
        // spaces that the Unix test deliberately uses; the rest still covers
        // spaces, Cyrillic, brackets and shell metacharacters.
        let dir = " -папка [x]";
        let name = "ü ' $ ; # (1).txt";
        fs::create_dir(a.join(dir))?;
        let data: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
        fs::write(a.join(dir).join(name), &data)?;

        let (local_a, local_c) = (
            a.to_str().unwrap().to_string(),
            c.to_str().unwrap().to_string(),
        );
        // `canonicalize` returns an extended-length path on Windows. The SFTP
        // server expects a normal drive path, not the `\\?\` namespace.
        let remote_b = b
            .to_str()
            .unwrap()
            .trim_start_matches(r"\\?\")
            .replace('\\', "/");
        let (mut job, _stop) = harness(temp.0.join("journal"));

        step("copy out", perform(
            Some(server()),
            request(
                Side::Local,
                &local_a,
                Action::Copy {
                    names: vec![dir.into()],
                    destination: remote_b.clone(),
                },
            ),
            &mut job,
        ))
        .await?;

        let remote_dir = format!("{remote_b}/{dir}");
        let listing = step("list", perform(
            Some(server()),
            request(Side::Remote, &remote_dir, Action::List),
            &mut job,
        ))
        .await?
        .unwrap();
        let entry = listing
            .entries
            .iter()
            .find(|entry| entry.name == name)
            .expect("copied file is listed");
        assert_eq!(entry.size, Some(data.len() as u64));

        step("copy back", perform(
            Some(server()),
            request(
                Side::Remote,
                &remote_dir,
                Action::Copy {
                    names: vec![name.into()],
                    destination: local_c.clone(),
                },
            ),
            &mut job,
        ))
        .await?;
        assert_eq!(fs::read(c.join(name))?, data);

        // Remote overwrite goes through the recovery journal and
        // `posix-rename`; the journal directory must be empty afterwards.
        fs::write(a.join(dir).join(name), b"changed")?;
        step("overwrite out", perform(
            Some(server()),
            request(
                Side::Local,
                &local_a,
                Action::Copy {
                    names: vec![dir.into()],
                    destination: remote_b.clone(),
                },
            ),
            &mut job,
        ))
        .await?;
        step("overwrite back", perform(
            Some(server()),
            request(
                Side::Remote,
                &remote_dir,
                Action::Copy {
                    names: vec![name.into()],
                    destination: local_c,
                },
            ),
            &mut job,
        ))
        .await?;
        assert_eq!(fs::read(c.join(name))?, b"changed");
        let journal = temp.0.join("journal").join("sftp-recovery");
        if journal.exists() {
            assert_eq!(
                fs::read_dir(&journal)?.count(),
                0,
                "retired journals must not leave files behind"
            );
        }

        step("delete", perform(
            Some(server()),
            request(
                Side::Remote,
                &remote_b,
                Action::Delete {
                    names: vec![dir.into()],
                    confirmed: true,
                },
            ),
            &mut job,
        ))
        .await?;
        assert!(!b.join(dir).exists());
        Ok(())
    })
}


#[test]
#[ignore = "requires the local fernruf-test SFTP alias"]
fn ssh_alias_handshake() {
    check(async {
        use russh_sftp::client::RawSftpSession;
        use std::process::Stdio;
        let mut command = server();
        command.creation_flags(0x0800_0000);
        let mut child = command
            .kill_on_drop(true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let pipes = tokio::io::join(
            child.stdout.take().unwrap(),
            child.stdin.take().unwrap(),
        );
        let wire = RawSftpSession::new(pipes);
        let version = tokio::time::timeout(Duration::from_secs(5), wire.init())
            .await
            .map_err(|_| "init timeout")??;
        assert_eq!(version.version, 3);
        let real = tokio::time::timeout(Duration::from_secs(5), wire.realpath("C:/"))
            .await
            .map_err(|_| "realpath timeout")??;
        let name = real.files[0].filename.clone().into_string().unwrap();
        assert!(name.starts_with("/C:/"), "unexpected realpath: {name}");
        let attrs = tokio::time::timeout(Duration::from_secs(5), wire.lstat("C:/"))
            .await
            .map_err(|_| "lstat timeout")??;
        assert!(attrs.attrs.is_dir());
        let _ = child.kill().await;
        Ok(())
    })
}

#[test]
fn sftp_client_speaks_to_a_duplex_server() {
    check(async {
        use russh_sftp::client::RawSftpSession;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (client, mut server) = tokio::io::duplex(1024);
        let wire = RawSftpSession::new(client);
        let reply = async {
            let mut header = [0u8; 4];
            server.read_exact(&mut header).await?;
            let size = u32::from_be_bytes(header) as usize;
            let mut body = vec![0u8; size];
            server.read_exact(&mut body).await?;
            assert_eq!(body[0], 1, "INIT");
            server
                .write_all(&[0, 0, 0, 5, 2, 0, 0, 0, 3])
                .await?;
            Ok::<_, std::io::Error>(())
        };
        let (version, reply) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(5), wire.init()),
            reply
        );
        reply?;
        let version = version.map_err(|_| "duplex init timeout")??;
        assert_eq!(version.version, 3);
        Ok(())
    })
}

#[test]
#[ignore = "requires the local fernruf-test SFTP alias"]
fn ssh_alias_sync_pipe() {
    use std::{
        io::{Read, Write},
        process::{Command, Stdio},
        sync::mpsc,
        time::Duration,
    };
    let mut child = Command::new(crate::platform::openssh::program("ssh"))
        .args(["-vvv", "-T", "-s", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "--", "fernruf-test", "sftp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    std::thread::sleep(Duration::from_secs(2));
    stdin
        .write_all(&[0, 0, 0, 5, 1, 0, 0, 0, 3])
        .unwrap();
    stdin.flush().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut header = [0u8; 4];
        sender.send(stdout.read_exact(&mut header).map(|_| header)).ok();
    });
    match receiver.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(header)) => assert_eq!(header, [0, 0, 0, 40]),
        Ok(Err(error)) => {
            let status = child.wait().unwrap();
            panic!("sync init failed: {error}, ssh exit {status}");
        }
        Err(_) => {
            let _ = child.kill();
            panic!("sync init timeout");
        }
    }
}

#[test]
#[ignore = "requires the local fernruf-test SFTP alias"]
fn ssh_forwards_piped_stdin() {
    use std::{
        io::{Read, Write},
        process::{Command, Stdio},
        sync::mpsc,
        time::Duration,
    };
    let mut child = Command::new(crate::platform::openssh::program("ssh"))
        .args(["-T", "-o", "BatchMode=yes", "-o", "StrictHostKeyChecking=yes", "fernruf-test", "sort"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"hello\n").unwrap();
    drop(stdin);
    let mut stdout = child.stdout.take().unwrap();
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut text = String::new();
        sender.send(stdout.read_to_string(&mut text).map(|_| text)).ok();
    });
    match receiver.recv_timeout(Duration::from_secs(8)) {
        Ok(Ok(text)) => assert_eq!(text, "hello\r\n"),
        Ok(Err(error)) => panic!("stdin relay failed: {error}"),
        Err(_) => {
            let _ = child.kill();
            panic!("stdin relay timeout");
        }
    }
}
