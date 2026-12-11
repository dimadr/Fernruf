use super::filesystem::child_path;
use super::*;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "omny-sftp-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
    fn dir(&self, name: &str) -> String {
        let path = self.0.join(name);
        fs::create_dir(&path).unwrap();
        path.to_str().unwrap().into()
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
        .unwrap();
}
fn server() -> Command {
    let path = [
        "/usr/libexec/sftp-server",
        "/usr/lib/openssh/sftp-server",
        "/usr/lib/ssh/sftp-server",
    ]
    .into_iter()
    .find(|p| Path::new(p).is_file())
    .expect("system OpenSSH sftp-server fixture");
    Command::new(path)
}
fn request(side: Side, path: &str, action: Action) -> Request {
    Request {
        side,
        path: Some(path.into()),
        action,
    }
}
fn copy(side: Side, source: &str, dest: &str, name: &str) -> Request {
    request(
        side,
        source,
        Action::Copy {
            names: vec![name.into()],
            destination: dest.into(),
        },
    )
}
struct Harness {
    job: Job,
    stop: watch::Sender<bool>,
    prompts: Arc<AtomicUsize>,
    ticks: Arc<AtomicUsize>,
}
impl Harness {
    fn new(yes: bool, cancel_at_progress: bool) -> Self {
        let (stop, rx) = watch::channel(false);
        let (a, answers) = mpsc::channel(1);
        let signal = stop.clone();
        let prompts = Arc::new(AtomicUsize::new(0));
        let ticks = Arc::new(AtomicUsize::new(0));
        let (questions, updates) = (prompts.clone(), ticks.clone());
        let job = Job {
            host: "lab.invalid".into(),
            data_dir: std::env::temp_dir(),
            stop: rx,
            answers,
            partial: None,
            visited: 0,
            ticket: 0,
            last_update: Instant::now() - Duration::from_secs(2),
            notify: Box::new(move |u| {
                match u {
                    Update::Overwrite { ticket, .. } => {
                        questions.fetch_add(1, Ordering::Relaxed);
                        a.try_send((ticket, yes))?;
                    }
                    Update::Progress { done, total, .. } => {
                        assert!(done <= total);
                        updates.fetch_add(1, Ordering::Relaxed);
                        if cancel_at_progress {
                            signal.send_replace(true);
                        }
                    }
                }
                Ok(())
            }),
        };
        Self {
            job,
            stop,
            prompts,
            ticks,
        }
    }
    async fn run(&mut self, req: Request) -> Result<Option<Listing>> {
        let remote = req.side == Side::Remote || matches!(req.action, Action::Copy { .. });
        perform(remote.then(server), req, &mut self.job).await
    }
}
#[test]
fn round_trip_tree_and_literal_names_with_system_openssh() {
    check(async {
        let temp = Temp::new();
        let (a, b, c) = (temp.dir("a"), temp.dir("b"), temp.dir("c"));
        let dir = " -папка [x] ";
        let name = "ü ' \" $ ; * ? # \\ \n.txt";
        let tree = Path::new(&a).join(dir);
        fs::create_dir(&tree)?;
        fs::create_dir(tree.join(".empty"))?;
        let data: Vec<u8> = (0..150_000).map(|i| (i % 251) as u8).collect();
        fs::write(tree.join(name), &data)?;
        let mut h = Harness::new(false, false);
        h.run(copy(Side::Local, &a, &b, dir)).await?;
        let ls = h
            .run(request(Side::Remote, &child_path(&b, dir), Action::List))
            .await?
            .unwrap();
        let item = ls.entries.iter().find(|e| e.name == name).unwrap();
        assert_eq!(item.size, Some(data.len() as u64));
        assert!(matches!(item.kind, Kind::File));
        h.run(copy(Side::Remote, &b, &c, dir)).await?;
        assert_eq!(fs::read(Path::new(&c).join(dir).join(name))?, data);
        assert!(Path::new(&c).join(dir).join(".empty").is_dir());
        assert_eq!(h.prompts.load(Ordering::Relaxed), 0);
        assert!(h.ticks.load(Ordering::Relaxed) > 0);
        Ok(())
    })
}
#[test]
fn overwrite_and_cancel_preserve_originals_both_directions() {
    use std::os::unix::fs::PermissionsExt;
    check(async {
        let temp = Temp::new();
        for side in [Side::Remote, Side::Local] {
            let a = temp.dir(if side == Side::Local {
                "upload"
            } else {
                "download"
            });
            let b = temp.dir(if side == Side::Local {
                "remote"
            } else {
                "local"
            });
            let data = vec![42u8; 2 * 1024 * 1024];
            fs::write(Path::new(&a).join("item"), &data)?;
            let dest = Path::new(&b).join("item");
            fs::write(&dest, b"original")?;
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o4754))?;
            for (consent, cancel) in [(false, false), (true, true), (true, false)] {
                let mut h = Harness::new(consent, cancel);
                let result = h.run(copy(side, &a, &b, "item")).await;
                assert_eq!(h.prompts.load(Ordering::Relaxed), 1);
                if consent && !cancel {
                    result?;
                    assert_eq!(fs::read(&dest)?, data);
                    assert_eq!(fs::metadata(&dest)?.permissions().mode() & 0o7777, 0o754);
                } else {
                    assert!(result.is_err());
                    assert_eq!(fs::read(&dest)?, b"original");
                }
                assert_eq!(fs::read_dir(&b)?.count(), 1, "partial file");
            }
        }
        Ok(())
    })
}
#[test]
fn edits_and_delete_confirmation_do_not_follow_links() {
    check(async {
        let temp = Temp::new();
        let outside = temp.dir("outside");
        fs::write(Path::new(&outside).join("keep"), b"keep")?;
        for side in [Side::Local, Side::Remote] {
            let root = temp.dir(if side == Side::Local { "a" } else { "b" });
            let mut h = Harness::new(false, false);
            h.run(request(
                side,
                &root,
                Action::Mkdir {
                    name: "folder".into(),
                },
            ))
            .await?;
            h.run(request(
                side,
                &root,
                Action::Rename {
                    name: "folder".into(),
                    to: "changed".into(),
                },
            ))
            .await?;
            let folder = Path::new(&root).join("changed");
            std::os::unix::fs::symlink(&outside, folder.join("link"))?;
            for confirmed in [false, true] {
                let r = h
                    .run(request(
                        side,
                        &root,
                        Action::Delete {
                            names: vec!["changed".into()],
                            confirmed,
                        },
                    ))
                    .await;
                assert_eq!(r.is_ok(), confirmed);
                assert_eq!(folder.exists(), !confirmed);
                assert!(Path::new(&outside).join("keep").is_file());
            }
        }
        Ok(())
    })
}
#[test]
fn rejects_cross_directory_names_links_and_unconfirmed_racing_destinations() {
    check(async {
        for name in ["", "..", ".", "a/b", "/etc", "a\0b"] {
            assert!(check_name(name).is_err());
        }
        assert!(subsystem_command("-oSomething", false).is_err());
        let temp = Temp::new();
        for side in [Side::Local, Side::Remote] {
            let src = temp.dir(if side == Side::Local {
                "src-a"
            } else {
                "src-b"
            });
            let dest = temp.dir(if side == Side::Local {
                "dst-a"
            } else {
                "dst-b"
            });
            fs::create_dir(Path::new(&src).join("tree"))?;
            let outside = temp.dir(if side == Side::Local {
                "out-a"
            } else {
                "out-b"
            });
            std::os::unix::fs::symlink(&outside, Path::new(&dest).join("tree"))?;
            let mut h = Harness::new(false, false);
            assert!(h.run(copy(side, &src, &dest, "tree")).await.is_err());
            let target = Path::new(&dest).join("file");
            let target_copy = target.clone();
            fs::write(Path::new(&src).join("file"), vec![7u8; 100_000])?;
            h.job.notify = Box::new(move |u| {
                if matches!(u, Update::Progress { .. }) && !target_copy.exists() {
                    fs::write(&target_copy, b"raced")?;
                }
                Ok(())
            });
            assert!(h.run(copy(side, &src, &dest, "file")).await.is_err());
            assert_eq!(fs::read(target)?, b"raced");
        }
        Ok(())
    })
}
#[test]
fn cancel_during_connect_reaps_owned_child() {
    check(async {
        let temp = Temp::new();
        let pid_path = temp.0.join("pid");
        let mut c = Command::new("/bin/sh");
        c.args(["-c", r#"echo $$ > "$1"; exec /bin/sleep 15"#, "fixture"])
            .arg(&pid_path);
        let mut h = Harness::new(false, false);
        let stop = h.stop.clone();
        let signal = async {
            for _ in 0..200 {
                if fs::read_to_string(&pid_path).is_ok_and(|s| !s.trim().is_empty()) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            stop.send_replace(true);
        };
        let (r, ()) = futures_util::future::join(
            perform(
                Some(c),
                request(Side::Remote, "/", Action::List),
                &mut h.job,
            ),
            signal,
        )
        .await;
        assert!(r.is_err());
        let pid = fs::read_to_string(pid_path)?.trim().parse::<i32>()?;
        assert_eq!(
            nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), None),
            Err(nix::errno::Errno::ESRCH)
        );
        Ok(())
    })
}

#[test]
fn remote_non_utf8_names_never_alias_displayed_files() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
    check(async {
        let temp = Temp::new();
        let root = temp.dir("remote");
        fs::write(Path::new(&root).join("replacement-�"), b"keep")?;
        // APFS rejects non-UTF-8 names. Exercise the protocol directly on every host.
        let raw = russh_sftp::protocol::SftpString::from(b"replacement-\xff");
        assert!(filesystem::utf8_path(raw).is_err());
        if fs::write(
            Path::new(&root).join(OsStr::from_bytes(b"replacement-\xff")),
            b"other",
        )
        .is_ok()
        {
            let mut h = Harness::new(false, false);
            assert!(
                h.run(request(Side::Remote, &root, Action::List))
                    .await
                    .is_err()
            );
        }
        assert_eq!(fs::read(Path::new(&root).join("replacement-�"))?, b"keep");
        Ok(())
    });
}

#[test]
fn closing_panel_cancels_and_reaps_delayed_sftp_negotiation() {
    check(async {
        let temp = Temp::new();
        let marker = temp.0.join("pid");
        let (stop, receiver) = watch::channel(false);
        let (answer, answers) = mpsc::channel(1);
        let state = Manager(Mutex::new(Panel {
            host: Some("fixture".into()),
            active: Some(Active {
                op: 1,
                stop,
                answer,
            }),
            ..Panel::default()
        }));
        let permit = SLOTS.try_acquire().unwrap();
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            r#"printf "%s" "$$" > "$1"; exec /bin/sleep 30"#,
            "fixture",
        ]);
        command.arg(&marker);
        let request = request(Side::Remote, &temp.0.to_string_lossy(), Action::List);
        let worker = tokio::spawn(async move {
            let _permit = permit;
            let mut job = Job {
            host: "lab.invalid".into(),
            data_dir: std::env::temp_dir(),
                stop: receiver,
                answers,
                notify: Box::new(|_| panic!("cancelled operation reported progress")),
                partial: None,
                visited: 0,
                ticket: 0,
                last_update: Instant::now(),
            };
            perform(Some(command), request, &mut job).await
        });
        let pid = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Ok(text) = fs::read_to_string(&marker) {
                    if let Ok(pid) = text.parse::<i32>() {
                        break nix::unistd::Pid::from_raw(pid);
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        let started = Instant::now();
        state.invalidate(true);
        assert!(started.elapsed() < Duration::from_millis(150));
        assert!(state.0.lock().unwrap().closing);
        assert!(state.0.lock().unwrap().active.is_none());
        assert!(
            tokio::time::timeout(Duration::from_secs(2), worker)
                .await??
                .is_err()
        );
        assert!(nix::sys::signal::kill(pid, None).is_err());
        state.drain().await;
        Ok(())
    });
}

#[test]
fn transport_requests_only_the_subsystem_with_agent_and_host_key_checks() {
    let cmd = subsystem_command("sample-host", false).unwrap();
    let command = cmd.as_std();
    assert_eq!(command.get_program(), "/usr/bin/ssh");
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
    assert!(
        command.get_envs().next().is_none(),
        "keep the existing agent environment"
    );
}

// A real local sftp-server is killed only after the private destination inode
// has received new bytes. The retry uses a fresh process and a fresh Job.
#[test]
fn disconnected_upload_recovers_original_on_new_session() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    check(async {
        let temp = Temp::new();
        let data = temp.dir("app-data");
        let a = temp.dir("source");
        let b = temp.dir("destination");
        let dest = Path::new(&b).join("item");
        fs::write(Path::new(&a).join("item"), vec![42; 6 * 1024 * 1024])?;
        fs::write(&dest, b"preserve these bytes")?;
        fs::set_permissions(&dest, fs::Permissions::from_mode(0o640))?;
        #[cfg(target_os = "macos")]
        {
            assert!(std::process::Command::new("/bin/chmod")
                .args(["+a", "everyone allow readattr"]).arg(&dest).status()?.success());
        }
        let acl = |p: &Path| -> Result<Vec<String>> {
            #[cfg(target_os = "macos")]
            {
                let listing = std::process::Command::new("/bin/ls").arg("-led").arg(p).output()?;
                assert!(listing.status.success());
                return Ok(String::from_utf8(listing.stdout)?.lines().skip(1).map(str::to_owned).collect());
            }
            #[cfg(not(target_os = "macos"))]
            { let _ = p; Ok(Vec::new()) }
        };
        let original_acl = acl(&dest)?;
        #[cfg(target_os = "macos")]
        assert!(!original_acl.is_empty());
        let meta = fs::metadata(&dest)?;
        let mut job = Harness::new(true, false);
        job.job.data_dir = PathBuf::from(&data);
        let pidfile = temp.0.join("server.pid");
        let mut command = Command::new("/bin/sh");
        command.args(["-c", r#"echo $$ > "$1"; exec "$2""#, "fixture"])
            .arg(&pidfile).arg(server().as_std().get_program());
        let notify = job.job.notify;
        let public = dest.clone();
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = killed.clone();
        job.job.notify = Box::new(move |update| {
            if matches!(update, Update::Progress { .. }) && !public.exists()
                && !flag.swap(true, Ordering::SeqCst) {
                let pid: i32 = fs::read_to_string(&pidfile)?.trim().parse()?;
                nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid), nix::sys::signal::Signal::SIGKILL)?;
            }
            notify(update)
        });
        assert!(perform(Some(command), copy(Side::Local, &a, &b, "item"), &mut job.job).await.is_err());
        assert!(killed.load(Ordering::SeqCst));
        let folder = fs::read_dir(&b)?.filter_map(|e| e.ok()?.file_name().into_string().ok())
            .find(|name| name.starts_with(".fernruf-upload-")).unwrap();
        let mut retry = Harness::new(true, false);
        retry.job.data_dir = data.into();
        let recover = || request(Side::Remote, &b, Action::Recover { name: folder.clone() });
        fs::write(&dest, b"independent new file")?;
        assert!(retry.run(recover()).await.is_err());
        assert_eq!(fs::read(&dest)?, b"independent new file");
        fs::rename(&dest, temp.0.join("external"))?;
        retry.run(recover()).await?;
        assert_eq!(fs::read(&dest)?, b"preserve these bytes");
        let after = fs::metadata(&dest)?;
        assert_eq!((after.ino(), after.uid(), after.gid(), after.mode()), (meta.ino(), meta.uid(), meta.gid(), meta.mode()));
        assert_eq!(acl(&dest)?, original_acl);
        Ok(())
    });
}

#[test]
fn cancel_during_destination_write_rolls_back() {
    check(async {
        let temp = Temp::new();
        let a = temp.dir("source");
        let b = temp.dir("destination");
        fs::write(Path::new(&a).join("item"), vec![67; 6 * 1024 * 1024])?;
        let target = Path::new(&b).join("item");
        fs::write(&target, b"original")?;
        let mut harness = Harness::new(true, false);
        harness.job.data_dir = temp.0.clone();
        let notify = harness.job.notify;
        let stop = harness.stop.clone();
        let path = target.clone();
        harness.job.notify = Box::new(move |u| {
            if matches!(u, Update::Progress { .. }) && !path.exists() {
                stop.send_replace(true);
            }
            notify(u)
        });
        let result = harness.run(copy(Side::Local, &a, &b, "item")).await;
        assert!(result.is_err() && *harness.stop.borrow());
        assert_eq!(fs::read(target)?, b"original");
        assert_eq!(fs::read_dir(b)?.count(), 1);
        Ok(())
    });
}
