//! Native ConPTY tests. They only run on Windows; `cargo test --lib` on the
//! bench executes them against the real console host.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::*;

fn cmd() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
        .join("System32")
        .join("cmd.exe")
}

fn request(arguments: &[&str]) -> SpawnRequest {
    SpawnRequest {
        program: cmd(),
        arguments: arguments.iter().map(|value| (*value).to_string()).collect(),
        cwd: Some(std::env::temp_dir()),
        environment: Vec::new(),
        cols: 80,
        rows: 24,
    }
}

fn wait_exit(pty: &ConPty, limit: Duration) -> u32 {
    let deadline = Instant::now() + limit;
    loop {
        if let Some(code) = pty.try_exit_code() {
            return code;
        }
        assert!(
            Instant::now() < deadline,
            "process did not exit in {limit:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn read_until(pty: &ConPty, needle: &str, limit: Duration) -> Vec<u8> {
    let deadline = Instant::now() + limit;
    let mut output = Vec::new();
    while Instant::now() < deadline {
        match pty.read(Duration::from_millis(100)) {
            ReadOutcome::Data(data) => {
                output.extend_from_slice(&data);
                if String::from_utf8_lossy(&output).contains(needle) {
                    return output;
                }
            }
            ReadOutcome::Timeout => {}
            ReadOutcome::Closed => break,
        }
    }
    panic!(
        "{needle:?} not found within {limit:?}; output: {:?}",
        String::from_utf8_lossy(&output)
    );
}

#[test]
fn cmd_output_exit_and_clean_close() {
    let pty = ConPty::spawn(&request(&["/c", "echo conpty-product"])).unwrap();
    assert_eq!(pty.strategy(), SpawnStrategy::AttributeJobList);
    assert!(pty.pid() > 0);

    let output = read_until(&pty, "conpty-product", Duration::from_secs(10));
    assert!(String::from_utf8_lossy(&output).contains("conpty-product"));
    assert_eq!(wait_exit(&pty, Duration::from_secs(5)), 0);

    let report = pty.shutdown(Duration::from_secs(5));
    assert_eq!(report.exit_code, Some(0), "{report:?}");
    assert!(report.tree_empty, "{report:?}");
    assert_eq!(report.active_processes, 0, "{report:?}");
    assert!(report.pseudo_console_closed, "{report:?}");
    assert!(report.reader_joined, "{report:?}");
    assert!(report.writer_joined, "{report:?}");
    assert!(!report.degraded, "{report:?}");
}

#[test]
fn suspended_fallback_also_runs_in_a_job() {
    let pty = ConPty::spawn_for_test(
        &request(&["/c", "echo suspended-path"]),
        SpawnStrategy::SuspendedAssign,
    )
    .unwrap();
    assert_eq!(pty.strategy(), SpawnStrategy::SuspendedAssign);

    read_until(&pty, "suspended-path", Duration::from_secs(10));
    assert_eq!(wait_exit(&pty, Duration::from_secs(5)), 0);
    let report = pty.shutdown(Duration::from_secs(5));
    assert_eq!(report.exit_code, Some(0), "{report:?}");
    assert_eq!(report.active_processes, 0, "{report:?}");
    assert!(!report.degraded, "{report:?}");
}

#[test]
fn write_resize_and_exit() {
    let pty = ConPty::spawn(&request(&["/q", "/k"])).unwrap();
    pty.write(b"echo MARK-WRITE\r\n", Duration::from_secs(5))
        .unwrap();
    read_until(&pty, "MARK-WRITE", Duration::from_secs(10));

    pty.resize(120, 40).unwrap();
    pty.resize(80, 24).unwrap();
    pty.write(b"exit\r\n", Duration::from_secs(5)).unwrap();
    assert_eq!(wait_exit(&pty, Duration::from_secs(5)), 0);

    let report = pty.shutdown(Duration::from_secs(5));
    assert_eq!(report.exit_code, Some(0), "{report:?}");
    assert!(!report.degraded, "{report:?}");
}

#[test]
fn closing_terminates_the_whole_job() {
    let pty = ConPty::spawn(&request(&["/c", "ping -n 60 127.0.0.1"])).unwrap();
    std::thread::sleep(Duration::from_millis(400));
    assert!(
        pty.active_processes() >= 2,
        "expected cmd.exe and its ping child, got {}",
        pty.active_processes()
    );

    pty.terminate();
    let report = pty.shutdown(Duration::from_secs(5));
    assert_eq!(report.active_processes, 0, "{report:?}");
    assert!(report.tree_empty, "{report:?}");
    assert!(report.pseudo_console_closed, "{report:?}");
    assert!(!report.degraded, "{report:?}");
}

/// FR-011 runtime check against the local Windows OpenSSH server.
///
/// The test proves that the real `ssh.exe` asks for a password through the
/// ConPTY, that the typed password is not echoed into the terminal buffer, and
/// that a resize while the prompt is open does not break the session. It uses
/// one deliberately wrong password, so the account must allow password
/// authentication and no lockout after a single failure.
#[test]
#[ignore = "requires the local Windows OpenSSH server with password authentication"]
fn ssh_password_prompt_is_not_echoed_and_survives_resize() {
    let temp = std::env::temp_dir().join(format!("fernruf-ssh-pw-{}", std::process::id()));
    std::fs::create_dir_all(&temp).unwrap();
    let user = std::env::var("USERNAME").unwrap();
    let config = temp.join("config");
    std::fs::write(
        &config,
        format!(
            "Host fr-pw\n    HostName 127.0.0.1\n    User {user}\n    Port 22\n    PreferredAuthentications password,keyboard-interactive\n    PubkeyAuthentication no\n    StrictHostKeyChecking no\n    UserKnownHostsFile {}\n    GlobalKnownHostsFile NUL\n    ConnectTimeout 5\n    NumberOfPasswordPrompts 1\n",
            temp.join("known_hosts").display()
        ),
    )
    .unwrap();
    let program = PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot"))
        .join("System32")
        .join("OpenSSH")
        .join("ssh.exe");
    let pty = ConPty::spawn(&SpawnRequest {
        program,
        arguments: vec![
            "-tt".into(),
            "-F".into(),
            config.to_string_lossy().into_owned(),
            "fr-pw".into(),
        ],
        cwd: Some(temp.clone()),
        environment: Vec::new(),
        cols: 80,
        rows: 24,
    })
    .unwrap();

    read_until(&pty, "password:", Duration::from_secs(15));
    pty.resize(120, 40).unwrap();
    pty.resize(80, 24).unwrap();
    let secret = "fernruf-wrong-password";
    pty.write(format!("{secret}\r").as_bytes(), Duration::from_secs(5))
        .unwrap();
    let output = read_until(&pty, "Permission denied", Duration::from_secs(20));
    assert!(
        !String::from_utf8_lossy(&output).contains(secret),
        "ssh echoed the password: {:?}",
        String::from_utf8_lossy(&output)
    );
    assert_eq!(wait_exit(&pty, Duration::from_secs(10)), 255);
    let report = pty.shutdown(Duration::from_secs(5));
    assert!(!report.degraded, "{report:?}");
    let _ = std::fs::remove_dir_all(&temp);
}
