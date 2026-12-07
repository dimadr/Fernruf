//! Native Windows integration tests for the Fernruf ConPTY + Job PoC.
//!
//! These tests are compiled only for Windows. They are intentionally
//! serialized: the handle-leak test would otherwise observe sessions created by
//! other tests.

#![cfg(windows)]

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use fernruf_conpty_poc::cmdline::append_arg;
use fernruf_conpty_poc::{
    Session, SessionConfig, ShellCommand, SpawnStrategy, process_handle_count, system_directory,
};

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn cmd() -> PathBuf {
    system_directory()
        .expect("GetSystemDirectoryW")
        .join("cmd.exe")
}

fn shell(arguments: &[&str]) -> ShellCommand {
    ShellCommand {
        application: cmd(),
        arguments: arguments.iter().map(|arg| (*arg).to_string()).collect(),
    }
}

fn config(arguments: &[&str], strategy: SpawnStrategy) -> SessionConfig {
    SessionConfig {
        shell: shell(arguments),
        cols: 100,
        rows: 30,
        cwd: None,
        strategy,
    }
}

fn interactive(strategy: SpawnStrategy) -> SessionConfig {
    config(&["/d", "/q", "/k"], strategy)
}

fn one_shot(command: &str, strategy: SpawnStrategy) -> SessionConfig {
    config(&["/d", "/q", "/c", command], strategy)
}

fn assert_clean(report: &fernruf_conpty_poc::CloseReport, context: &str) {
    assert!(!report.degraded, "{context}: degraded close\n{report:#?}");
    assert!(report.job_empty, "{context}: job not empty\n{report:#?}");
    assert_eq!(
        report.active_processes, 0,
        "{context}: active processes remain\n{report:#?}"
    );
}

#[test]
fn interactive_roundtrip_and_resize() {
    let _guard = serial();
    let session = Session::spawn(&interactive(SpawnStrategy::AttributeJobList))
        .expect("spawn interactive cmd");
    assert!(session.process_is_in_job().expect("IsProcessInJob"));

    // `cmd /q` suppresses command echo, and `ver` output is not present in
    // the typed line, so this proves the shell executed the command instead of
    // matching ConPTY's echo of the input.
    session.write(b"ver\r\n").expect("write ver");
    let output = session
        .read_until(b"Microsoft Windows", Duration::from_secs(20))
        .expect("read ver output");
    assert!(String::from_utf8_lossy(&output).contains("Microsoft Windows"));

    session.resize(120, 40).expect("ResizePseudoConsole");
    session.write(b"mode con\r\n").expect("write mode con");
    let _ = session
        .read_until(b"Columns:", Duration::from_secs(10))
        .expect("read mode con");
    let output = session
        .read_until(b"120", Duration::from_secs(10))
        .expect("child did not observe 120 columns");
    assert!(String::from_utf8_lossy(&output).contains("120"));

    session.write(b"exit\r\n").expect("write exit");
    let report = session.close(Duration::from_secs(5));
    assert_clean(&report, "interactive roundtrip");
}

#[test]
fn descendant_process_is_in_the_job() {
    let _guard = serial();
    let session = Session::spawn(&interactive(SpawnStrategy::AttributeJobList))
        .expect("spawn interactive cmd");

    session
        .write(b"start /b ping -n 60 127.0.0.1 >nul\r\n")
        .expect("start descendant");
    std::thread::sleep(Duration::from_secs(1));

    let active = session.active_processes().expect("query active processes");
    assert!(
        active >= 2,
        "expected cmd.exe and its child in the job, found {active}"
    );

    session.terminate().expect("TerminateJobObject");
    session
        .wait_empty(Duration::from_secs(10))
        .expect("descendant tree did not empty");

    let report = session.close(Duration::from_secs(3));
    assert_clean(&report, "descendant process");
}

#[test]
fn leader_exit_does_not_orphan_descendant() {
    let _guard = serial();
    let session = Session::spawn(&one_shot(
        "start /b ping -n 60 127.0.0.1 >nul & exit",
        SpawnStrategy::AttributeJobList,
    ))
    .expect("spawn one-shot cmd with descendant");

    std::thread::sleep(Duration::from_secs(2));
    let active = session.active_processes().expect("query active processes");
    assert!(
        active >= 1,
        "leader exited and no descendant remained in the job; \
         this would make leader-only termination unsafe (active={active})"
    );

    session.terminate().expect("TerminateJobObject");
    session
        .wait_empty(Duration::from_secs(10))
        .expect("descendant tree did not empty");
    let report = session.close(Duration::from_secs(3));
    assert_clean(&report, "leader exit");
}

#[test]
fn breakaway_is_denied() {
    let _guard = serial();
    let session = Session::spawn(&interactive(SpawnStrategy::AttributeJobList))
        .expect("spawn interactive cmd");

    let helper = env!("CARGO_BIN_EXE_breakaway_child");
    let mut line = String::new();
    append_arg(&mut line, helper);
    line.push_str("\r\n");
    session
        .write(line.as_bytes())
        .expect("launch breakaway helper");

    let output = session
        .read_until(b"code=5", Duration::from_secs(20))
        .expect("breakaway helper output");
    let text = String::from_utf8_lossy(&output);
    assert!(text.contains("BREAKAWAY_DENIED"), "unexpected: {text}");
    assert!(
        text.contains("code=5"),
        "expected ERROR_ACCESS_DENIED: {text}"
    );

    session.write(b"exit\r\n").expect("write exit");
    let report = session.close(Duration::from_secs(5));
    assert_clean(&report, "breakaway");
}

#[test]
fn suspended_fallback_attaches_before_resume() {
    let _guard = serial();
    let session = Session::spawn(&interactive(SpawnStrategy::SuspendedAssign))
        .expect("spawn with suspended fallback");
    assert_eq!(
        session.strategy().expect("strategy"),
        SpawnStrategy::SuspendedAssign
    );
    assert!(session.process_is_in_job().expect("IsProcessInJob"));

    session.write(b"ver\r\n").expect("write ver");
    let output = session
        .read_until(b"Microsoft Windows", Duration::from_secs(20))
        .expect("read ver output after resume");
    assert!(String::from_utf8_lossy(&output).contains("Microsoft Windows"));

    session.write(b"exit\r\n").expect("write exit");
    let report = session.close(Duration::from_secs(5));
    assert_clean(&report, "suspended fallback");
}

#[test]
fn close_is_bounded_with_a_running_child() {
    let _guard = serial();
    let session = Session::spawn(&interactive(SpawnStrategy::AttributeJobList))
        .expect("spawn interactive cmd");

    session
        .write(b"ping -n 60 127.0.0.1\r\n")
        .expect("start long-running command");
    std::thread::sleep(Duration::from_millis(300));

    let started = Instant::now();
    let report = session.close(Duration::from_secs(2));
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(8),
        "close exceeded its bound: {elapsed:?}\n{report:#?}"
    );
    assert_clean(&report, "bounded close");
}

#[test]
fn handle_count_is_stable_across_sessions() {
    let _guard = serial();

    // Warm up module loading and the ConPTY machinery.
    for _ in 0..2 {
        let session = Session::spawn(&one_shot("exit", SpawnStrategy::AttributeJobList))
            .expect("warmup spawn");
        let _ = session.close(Duration::from_secs(2));
    }

    let before = process_handle_count().expect("handle count before");
    for _ in 0..6 {
        let session =
            Session::spawn(&one_shot("exit", SpawnStrategy::AttributeJobList)).expect("spawn");
        let report = session.close(Duration::from_secs(2));
        assert_clean(&report, "handle leak cycle");
    }
    let after = process_handle_count().expect("handle count after");

    println!("handle count: before={before} after={after}");
    assert!(
        after <= before + 4,
        "possible handle leak: before={before} after={after} delta={}",
        after as i64 - before as i64
    );
}

#[test]
fn resize_is_visible_to_the_child() {
    let _guard = serial();
    let session = Session::spawn(&interactive(SpawnStrategy::AttributeJobList))
        .expect("spawn interactive cmd");

    session.resize(120, 40).expect("ResizePseudoConsole");
    session.write(b"mode con\r\n").expect("write mode con");

    // `mode con` reports the console sizes in the child, not just the HPCON
    // value kept by the host. The typed line contains neither "Columns" nor
    // "120", so the match cannot come from input echo.
    let _ = session
        .read_until(b"Columns:", Duration::from_secs(20))
        .expect("mode con did not report columns");
    let output = session
        .read_until(b"120", Duration::from_secs(10))
        .expect("child did not observe 120 columns");
    assert!(String::from_utf8_lossy(&output).contains("120"));

    session.write(b"exit\r\n").expect("write exit");
    let report = session.close(Duration::from_secs(5));
    assert_clean(&report, "resize probe");
}
