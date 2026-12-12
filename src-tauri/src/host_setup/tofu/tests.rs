use super::*;
use std::net::{TcpListener, TcpStream};
use std::process::{Child, Command as Process, Stdio};
use std::thread;

fn keygen(path: &Path) -> PathBuf {
    let output = Process::new("/usr/bin/ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    path.with_extension("pub")
}

fn fingerprint(public: &Path) -> String {
    let output = Process::new("/usr/bin/ssh-keygen")
        .args(["-E", "sha256", "-l", "-f"])
        .arg(public)
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .into()
}

struct Server {
    child: Child,
    port: u16,
    public: PathBuf,
    error: PathBuf,
}

impl Server {
    fn new(dir: &Path, name: &str, authorized: &Path) -> Self {
        let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        let key = dir.join(format!("{name}-key"));
        let public = keygen(&key);
        let config = dir.join(format!("{name}-sshd"));
        let error = dir.join(format!("{name}-log"));
        fs::write(&config, format!(
            "ListenAddress 127.0.0.1\nPort {port}\nHostKey {}\nAuthorizedKeysFile {}\n             PidFile none\nStrictModes no\nUsePAM no\nPasswordAuthentication no\n             KbdInteractiveAuthentication no\nPermitRootLogin yes\nAllowTcpForwarding yes\n",
            key.display(), authorized.display()
        )).unwrap();
        drop(reservation);
        let executable =
            std::env::var_os("FERNRUF_TEST_SSHD").unwrap_or_else(|| "/usr/sbin/sshd".into());
        let child = Process::new(executable)
            .args(["-D", "-e", "-f"])
            .arg(config)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(File::create(&error).unwrap())
            .spawn()
            .unwrap();
        let mut server = Self {
            child,
            port,
            public,
            error,
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                return server;
            }
            if server.child.try_wait().unwrap().is_some() || Instant::now() >= deadline {
                panic!("local sshd: {}", fs::read_to_string(&server.error).unwrap());
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn known_line(&self) -> String {
        let text = fs::read_to_string(&self.public).unwrap();
        let key = text
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        format!("[127.0.0.1]:{} {key}\n", self.port)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Lab {
    ssh: OpenSsh,
    target: Server,
    alternate: Server,
    jump: Server,
    home: Capture,
    identity: PathBuf,
    user: String,
}

impl Lab {
    fn new() -> Self {
        let home = Capture::new().unwrap();
        let dir = &home.0;
        fs::create_dir(dir.join(".ssh")).unwrap();
        let identity = dir.join("client");
        let authorized = keygen(&identity);
        let target = Server::new(dir, "target", &authorized);
        let alternate = Server::new(dir, "alternate", &authorized);
        let jump = Server::new(dir, "jump", &authorized);
        let ssh = OpenSsh {
            document: ssh_runner::document().unwrap(),
            config: Some(dir.join("ssh-config")),
        };
        let user = Process::new("/usr/bin/id").arg("-un").output().unwrap();
        let user = String::from_utf8(user.stdout).unwrap().trim().to_owned();
        let lab = Self {
            ssh,
            target,
            alternate,
            jump,
            home,
            identity,
            user,
        };
        lab.configure(lab.target.port, "");
        fs::write(lab.store(), lab.jump.known_line()).unwrap();
        lab
    }

    fn store(&self) -> PathBuf {
        self.home.0.join(".ssh/known_hosts")
    }

    fn configure(&self, port: u16, extra: &str) {
        let prefix = format!(
            "Host *\n  User {}\n  IdentityFile {}\n  IdentityAgent none\n  IdentitiesOnly yes\n  GlobalKnownHostsFile /dev/null\n  UserKnownHostsFile {}\n  StrictHostKeyChecking yes\n",
            self.user,
            self.identity.display(),
            self.store().display()
        );
        let config = format!(
            "Host customport\n  HostName 127.0.0.1\n  Port {}\nHost direct proxycommand viajump hostkeyalias\n  HostName 127.0.0.1\n  Port {port}\n             Host jump\n  HostName 127.0.0.1\n  Port {}\n             Host proxycommand\n  ProxyCommand /usr/bin/nc %h %p\n             Host viajump\n  ProxyJump jump\n             Host hostkeyalias\n  HostKeyAlias fixture-trust-name\n  HashKnownHosts yes\n{extra}\n{prefix}",
            self.alternate.port, self.jump.port
        );
        fs::write(self.ssh.config.as_ref().unwrap(), config).unwrap();
    }

    fn unknown(&self, alias: &str) -> Candidate {
        match self.ssh.verify(&self.home.0, alias).unwrap() {
            Verified::Unknown(candidate) => candidate,
            other => panic!("expected an unknown test key for {alias}, got {other:?}"),
        }
    }
}

fn issue(store: &Confirmations, candidate: Candidate, epoch: u64, now: Instant) -> Uuid {
    store
        .report(Verified::Unknown(candidate), &ssh_runner::document().unwrap(), epoch, now)
        .unwrap()
        .confirmation
        .unwrap()
        .token
}

    // FR-012: a server that refuses the connection is reported as refused, not as a key
    // that could not be verified. The real client, and a loopback port nothing listens on.
    #[test]
    fn a_refused_connection_is_not_reported_as_an_unverified_key() {
        let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let home = Capture::new().unwrap();
        let config = home.0.join("ssh-config");
        fs::write(
            &config,
            format!("Host closed\n  HostName 127.0.0.1\n  Port {port}\n"),
        )
        .unwrap();
        let ssh = OpenSsh {
            document: ssh_runner::document().unwrap(),
            config: Some(config),
        };
        let failure = ssh.verify(&home.0, "closed").unwrap_err();
        assert_eq!(failure.code, "ssh.refused");
        assert_eq!(
            failure.detail,
            format!("ssh: connect to host 127.0.0.1 port {port}: Connection refused")
        );
    }

    // FR-011: the words of OpenSSH 10.6 for a lab server that allows keys and passwords.
    // The client lists the same methods for a key entry and for a password entry, so only
    // the entry itself says which one it is.
    #[test]
    fn a_password_entry_is_reported_as_waiting_for_a_password() {
        let refusal =
            "dimadr@127.0.0.1: Permission denied (publickey,password,keyboard-interactive).\n";
        let password = "host pw\npreferredauthentications password,keyboard-interactive\n";
        let keys = "host keys\npreferredauthentications gssapi-with-mic,hostbased,publickey,keyboard-interactive,password\n";
        assert_eq!(connection_status(password, refusal), "password");
        // The same refusal for an entry that uses keys stays a rejected key.
        assert_eq!(connection_status(keys, refusal), "auth");
        // A password entry against a server that offers no password.
        assert_eq!(connection_status(password, "deploy@db: Permission denied (publickey).\n"), "no_password");
        assert_eq!(connection_status(keys, "ssh: connect to host db port 22: Operation timed out"), "timeout");
        assert_eq!(connection_status(password, "ssh: connect to host db port 22: No route to host"), "unreachable");
        assert_eq!(connection_status(keys, "Host key verification failed."), "error");
    }

#[test]
#[ignore = "requires a loopback SSH daemon; set FERNRUF_TEST_SSHD when system sshd cannot run"]
fn uses_openssh_for_the_final_key_on_all_five_routes() {
    let lab = Lab::new();
    lab.configure(lab.target.port, "Host direct\n  CheckHostIP yes");
    for alias in [
        "direct",
        "viajump",
        "proxycommand",
        "hostkeyalias",
        "customport",
    ] {
        let candidate = lab.unknown(alias);
        let endpoint = if alias == "customport" {
            &lab.alternate
        } else {
            &lab.target
        };
        let expected = fingerprint(&endpoint.public);
        assert_eq!(candidate.route.hostname, "127.0.0.1");
        assert_eq!(candidate.route.port, endpoint.port);
        assert_eq!(candidate.key.public.kind, "ssh-ed25519");
        assert_eq!(candidate.key.public.fingerprint, expected, "{alias}");
        if alias == "hostkeyalias" {
            assert_eq!(candidate.route.lookup(), "fixture-trust-name");
            assert!(candidate.key.line.starts_with("|1|"));
        } else {
            assert_eq!(
                candidate.route.lookup(),
                format!("[127.0.0.1]:{}", endpoint.port)
            );
        }
        let now = Instant::now();
        let store = Confirmations::default();
        let token = issue(&store, candidate, 0, now);
        let pending = store.take(ConfirmationInput { token }, 0, now).unwrap();
        let checked = lab.ssh.recheck(&lab.home.0, &pending).unwrap();
        store.commit(&lab.home.0, pending, checked, 0, now).unwrap();
        let known = fs::read(lab.store()).unwrap();
        assert!(matches!(
            lab.ssh.verify(&lab.home.0, alias).unwrap(),
            Verified::Report(TestReport { status: "ok", .. })
        ));
        assert_eq!(fs::read(lab.store()).unwrap(), known);
        assert!(store.take(ConfirmationInput { token }, 0, now).is_err());
        fs::write(lab.store(), lab.jump.known_line()).unwrap();
    }
}

    // FR-013: for a port other than 22 OpenSSH accepts a key that is saved without the port
    // ("found matching key w/out port"). Verification follows it. A different key saved
    // without the port asks for the same confirmation as an unknown one.
    #[test]
    #[ignore = "requires a loopback SSH daemon; set FERNRUF_TEST_SSHD when system sshd cannot run"]
    fn a_key_saved_without_the_port_verifies_like_openssh() {
        let lab = Lab::new();
        let without_port = |public: &Path| {
            let text = fs::read_to_string(public).unwrap();
            let key = text.split_whitespace().take(2).collect::<Vec<_>>().join(" ");
            format!("127.0.0.1 {key}\n")
        };
        fs::write(lab.store(), without_port(&lab.alternate.public)).unwrap();
        let before = fs::read(lab.store()).unwrap();
        assert!(matches!(
            lab.ssh.verify(&lab.home.0, "direct").unwrap(),
            Verified::Unknown(_)
        ));
        assert_eq!(fs::read(lab.store()).unwrap(), before);
        fs::write(lab.store(), without_port(&lab.target.public)).unwrap();
        assert!(matches!(
            lab.ssh.verify(&lab.home.0, "direct").unwrap(),
            Verified::Report(TestReport { status: "ok", .. })
        ));
        assert_eq!(
            fs::read_to_string(lab.store()).unwrap(),
            without_port(&lab.target.public)
        );
    }

    #[test]
    #[ignore = "requires a loopback SSH daemon; set FERNRUF_TEST_SSHD when system sshd cannot run"]
    fn route_changes_and_known_key_changes_refuse_without_writing() {
    let lab = Lab::new();
    let baseline = fs::read(lab.store()).unwrap();
    let store = Confirmations::default();
    let now = Instant::now();

    let config = lab.ssh.config.as_ref().unwrap();
    let initial = fs::read_to_string(config).unwrap();
    fs::write(
        config,
        format!(
            "Match originalhost direct sessiontype none\n  Port {}\n{initial}",
            lab.alternate.port
        ),
    )
    .unwrap();
    let error = lab.ssh.verify(&lab.home.0, "direct").unwrap_err();
    assert_eq!(error.code, "tofu_route");
    assert_eq!(error.detail, "port");
    assert_eq!(fs::read(lab.store()).unwrap(), baseline);
    fs::write(config, &initial).unwrap();

    let candidate = lab.unknown("viajump");
    let token = issue(&store, candidate, 1, now);
    let pending = store.take(ConfirmationInput { token }, 1, now).unwrap();
    // Only the effective settings of the jump alias change.
    let changed = initial.replace(
        &format!("Host jump\n  HostName 127.0.0.1\n  Port {}", lab.jump.port),
        &format!(
            "Host jump\n  HostName 127.0.0.1\n  Port {}",
            lab.alternate.port
        ),
    );
    fs::write(config, changed).unwrap();
    assert_eq!(
        lab.ssh.route("viajump").unwrap().effective,
        pending.candidate.route.effective
    );
    assert!(lab.ssh.recheck(&lab.home.0, &pending).is_err());
    assert_eq!(fs::read(lab.store()).unwrap(), baseline);
    fs::write(config, initial).unwrap();

    let candidate = lab.unknown("direct");
    let token = issue(&store, candidate, 1, now);
    let pending = store.take(ConfirmationInput { token }, 1, now).unwrap();
    lab.configure(lab.alternate.port, "");
    assert!(lab.ssh.recheck(&lab.home.0, &pending).is_err());
    assert_eq!(fs::read(lab.store()).unwrap(), baseline);

    lab.configure(lab.target.port, "");
    let candidate = lab.unknown("direct");
    let token = issue(&store, candidate, 1, now);
    let pending = store.take(ConfirmationInput { token }, 1, now).unwrap();
    let checked = lab.ssh.recheck(&lab.home.0, &pending).unwrap();
    store.commit(&lab.home.0, pending, checked, 1, now).unwrap();
    let pinned = fs::read(lab.store()).unwrap();

    // Same effective host, port and trust name, with a different endpoint key.
    let config = lab.ssh.config.as_ref().unwrap();
    let text = fs::read_to_string(config).unwrap();
    let rewritten = text.replace("Host direct proxycommand", "Host proxycommand");
    let redirect = format!(
        "Host direct\n  HostName 127.0.0.1\n  Port {}\n  ProxyCommand /usr/bin/nc 127.0.0.1 {}\n",
        lab.target.port, lab.alternate.port
    );
    fs::write(config, format!("{redirect}{rewritten}")).unwrap();
    let Verified::Report(report) = lab.ssh.verify(&lab.home.0, "direct").unwrap() else {
        panic!("changed known key produced a confirmation");
    };
    assert_eq!(report.status, "changed");
    assert!(report.confirmation.is_none());
    assert_eq!(fs::read(lab.store()).unwrap(), pinned);
}

fn candidate(home: &Path) -> Candidate {
    Candidate {
        route: Route {
            alias: "fixture".into(),
            hostname: "target.invalid".into(),
            port: 2222,
            host_key_alias: Some("literal-alias".into()),
            effective: "fixture configuration".into(),
            hops: vec!["fixture jump".into()],
        },
        key: ObservedKey {
            public: HostKey {
                kind: "ssh-ed25519".into(),
                fingerprint: "SHA256:fixture".into(),
            },
            blob: "fixture".into(),
            line: "literal-alias ssh-ed25519 fixture".into(),
        },
        destination: home.join(".ssh/known_hosts"),
    }
}

#[test]
fn confirmation_appends_without_replacing_existing_known_hosts() {
    let home = Capture::new().unwrap();
    let candidate = candidate(&home.0);
    fs::create_dir(home.0.join(".ssh")).unwrap();
    let original = b"# existing content without final newline".to_vec();
    fs::write(&candidate.destination, &original).unwrap();
    let path = append(
        &home.0,
        &Checked {
            candidate,
            original: Some(original.clone()),
        },
    )
    .unwrap();
    let bytes = fs::read(path).unwrap();
    assert_eq!(&bytes[..original.len()], &original);
    assert_eq!(
        &bytes[original.len()..],
        b"\nliteral-alias ssh-ed25519 fixture\n"
    );
}

#[test]
fn ipc_accepts_only_the_token_and_refuses_expiry_replay_and_lock_generation_changes() {
    let home = Capture::new().unwrap();
    let confirmations = Confirmations::default();
    let now = Instant::now();
    for field in ["hostname", "fingerprint", "key", "port"] {
        let token = issue(&confirmations, candidate(&home.0), 0, now);
        let mut request = serde_json::json!({ "token": token });
        request[field] = serde_json::json!("fixture");
        assert!(serde_json::from_value::<ConfirmationInput>(request).is_err());
    }
    let token = issue(&confirmations, candidate(&home.0), 0, now);
    assert!(
        confirmations
            .take(ConfirmationInput { token }, 0, now + TTL)
            .is_err()
    );
    assert!(
        confirmations
            .take(ConfirmationInput { token }, 0, now)
            .is_err()
    );

    let token = issue(&confirmations, candidate(&home.0), 0, now);
    assert!(
        confirmations
            .take(ConfirmationInput { token }, 1, now)
            .is_err()
    );
    assert!(
        confirmations
            .take(ConfirmationInput { token }, 0, now)
            .is_err()
    );

    for (epoch, instant) in [(1, now), (0, now + TTL)] {
        let token = issue(&confirmations, candidate(&home.0), 0, now);
        let pending = confirmations
            .take(ConfirmationInput { token }, 0, now)
            .unwrap();
        let checked = Checked {
            candidate: candidate(&home.0),
            original: None,
        };
        assert!(
            confirmations
                .commit(&home.0, pending, checked, epoch, instant)
                .is_err()
        );
        assert!(!home.0.join(".ssh/known_hosts").exists());
    }
}

pub(crate) fn assert_lock_revocation(
    lock: &crate::applock::AppLock,
    transition: impl FnOnce(&dyn Fn()),
) {
    use super::super::unlocked;

    let home = Capture::new().unwrap();
    let store = Confirmations::default();
    let now = Instant::now();
    let token = unlocked(lock, |epoch| {
        Ok(issue(&store, candidate(&home.0), epoch, now))
    })
    .unwrap();
    let take = || {
        unlocked(lock, |epoch| {
            store.take(ConfirmationInput { token }, epoch, now)
        })
    };
    transition(&|| {
        assert_eq!(take().err().unwrap().code, "locked");
    });
    assert_eq!(take().err().unwrap().code, "tofu_stale");
    assert!(!home.0.join(".ssh/known_hosts").exists());
}

#[test]
#[ignore = "requires a loopback SSH daemon; set FERNRUF_TEST_SSHD when system sshd cannot run"]
fn different_key_is_refused_when_the_effective_route_is_unchanged() {
    let lab = Lab::new();
    let baseline = fs::read(lab.store()).unwrap();
    // Only the endpoint chosen by the local proxy changes, not its effective SSH option.
    let route_file = lab.home.0.join("fixture-port");
    fs::write(&route_file, lab.target.port.to_string()).unwrap();
    let proxy = lab.home.0.join("fixture-proxy");
    fs::write(
        &proxy,
        format!(
            "#!/bin/sh\nexec /usr/bin/nc 127.0.0.1 \"$(/bin/cat {})\"\n",
            route_file.display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&proxy, fs::Permissions::from_mode(0o700)).unwrap();
    let config = lab.ssh.config.as_ref().unwrap();
    let initial = fs::read_to_string(config).unwrap();
    fs::write(
        config,
        format!(
            "Host proxycommand\n  ProxyCommand {}\n{initial}",
            proxy.display()
        ),
    )
    .unwrap();
    let initial = lab.unknown("proxycommand");
    let confirmations = Confirmations::default();
    let now = Instant::now();
    let token = issue(&confirmations, initial, 0, now);
    let pending = confirmations
        .take(ConfirmationInput { token }, 0, now)
        .unwrap();

    fs::write(&route_file, lab.alternate.port.to_string()).unwrap();
    assert_eq!(
        lab.ssh.route("proxycommand").unwrap(),
        pending.candidate.route
    );
    assert!(lab.ssh.recheck(&lab.home.0, &pending).is_err());
    assert_eq!(fs::read(lab.store()).unwrap(), baseline);
}

#[test]
fn astra_tofu_io_gate() {
    use crate::applock::tests;
    use std::sync::{Arc, Barrier, mpsc};
    for source in 0..3 {
        let home = Capture::new().unwrap();
        let path = home.0.join(".ssh/known_hosts");
        fs::create_dir(home.0.join(".ssh")).unwrap();
        fs::write(&path, b"# original").unwrap();
        let store = Confirmations::default();
        let app = tests::app();
        let now = Instant::now();
        app.setup("123456", 60, false, now).unwrap();
        let token = issue(&store, candidate(&home.0), 0, now);
        let pending = store.take(ConfirmationInput { token }, 0, now).unwrap();
        let checked = || Checked {
            candidate: candidate(&home.0),
            original: Some(b"# original".to_vec()),
        };
        let gate = Arc::new(Barrier::new(2));
        let doc = crate::ssh_runner::document().unwrap();
        std::thread::scope(|s| {
            let io = s.spawn(|| {
                FILE_GATE.set(Some(gate.clone()));
                store.accept(&home.0, pending, checked(), &app, &doc)
            });
            gate.wait();
            assert!(append(&home.0, &checked()).is_err());
            let (tx, rx) = mpsc::channel();
            let app_ref = &app;
            s.spawn(move || {
                tests::lock(app_ref, source);
                tx.send(()).unwrap();
            });
            let revoked = rx.recv_timeout(Duration::from_secs(2)).is_ok();
            gate.wait();
            assert!(revoked, "lock waited for IO");
            assert!(io.join().unwrap().is_err());
        });
        assert_eq!(fs::read(path).unwrap(), b"# original");
    }
}

#[test]
fn astra_tofu_document() {
    let (doc, reload) = ssh_runner::isolated_document();
    let ssh = OpenSsh {
        config: Some("/dev/null".into()),
        document: doc.clone(),
    };
    let probe = || {
        let mut c = Command::new("/usr/bin/ssh");
        c.args(["-F", "/dev/null", "-G", "fixture.invalid"]);
        c
    };
    assert!(ssh.run(probe()).unwrap().status.success());
    let previous = Confirmations::default();
    let fixture = Capture::new().unwrap();
    let outstanding = previous.report(Verified::Unknown(candidate(&fixture.0)), &doc, 0, Instant::now())
        .unwrap().confirmation.unwrap().token;
    reload(false);
    assert!(previous.take(ConfirmationInput { token: outstanding }, 0, Instant::now()).is_err());
    assert!(ssh.run(probe()).is_err());
    let home = Capture::new().unwrap();
    let store = Confirmations::default();
    let now = Instant::now();
    let token = issue(&store, candidate(&home.0), 0, now);
    let pending = store.take(ConfirmationInput { token }, 0, now).unwrap();
    let checked = Checked {
        candidate: candidate(&home.0),
        original: None,
    };
    assert!(
        store
            .accept(
                &home.0,
                pending,
                checked,
                &crate::applock::tests::app(),
                &doc
            )
            .is_err()
    );
    assert!(!home.0.join(".ssh/known_hosts").exists());
    assert!(ssh_runner::document().unwrap().check().is_ok());
}

// Native example only. OpenSSH expands the empty fixture configuration offline.
#[allow(dead_code)]
pub(crate) fn webview_tofu(home: PathBuf) -> impl FnOnce() + Send {
    let doc = ssh_runner::document().unwrap();
    let ssh = OpenSsh {
        config: Some("/dev/null".into()),
        document: doc.clone(),
    };
    let probe = || {
        let mut cmd = ssh.command();
        cmd.args(["-G", "fixture.invalid"]);
        cmd
    };
    assert!(ssh.run(probe()).unwrap().status.success());
    let store = Confirmations::default();
    let token = store
        .report(Verified::Unknown(candidate(&home)), &doc, 0, Instant::now())
        .unwrap()
        .confirmation
        .unwrap()
        .token;
    move || {
        assert!(doc.check().is_err());
        assert!(
            store
                .take(ConfirmationInput { token }, 0, Instant::now())
                .is_err()
        );
        let mut cmd = ssh.command();
        cmd.args(["-G", "fixture.invalid"]);
        assert!(ssh.run(cmd).is_err());
        assert!(!home.join(".ssh/known_hosts").exists());
        let next = OpenSsh {
            config: Some("/dev/null".into()),
            document: ssh_runner::document().unwrap(),
        };
        let mut cmd = next.command();
        cmd.args(["-G", "fixture.invalid"]);
        assert!(next.run(cmd).unwrap().status.success());
    }
}

#[allow(dead_code)]
pub(crate) fn webview_generator(home: &Path) {
    let doc = ssh_runner::document().unwrap();
    let _slot = ssh_runner::claim(&doc).unwrap();
    // exec preserves the recorded PID. No answers, so keygen blocks in its PTY.
    let result = super::super::answer_prompts(
        &doc,
        "/bin/sh",
        &[
            "-c",
            r#"echo $$ > "$1/pid"; exec /usr/bin/ssh-keygen -q -t ed25519 -f "$1/disposable""#,
            "fixture",
            home.to_str().unwrap(),
        ],
        "",
        0,
    );
    assert!(doc.check().is_err() && result.is_err());
    let pid: i32 = fs::read_to_string(home.join("pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(pid > 1);
    assert_eq!(unsafe { nix::libc::kill(pid, 0) }, -1);
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(nix::libc::ESRCH)
    );
    fs::write(home.join("reaped"), b"ESRCH").unwrap();
}
