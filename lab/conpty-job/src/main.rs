//! Interactive smoke test for the ConPTY + Job PoC.
//!
//! Run on Windows 11 x64:
//!   cargo run --bin fernruf-conpty-poc
//!
//! A successful run prints the shell, PID, spawn strategy, Job membership,
//! terminal output and a teardown report.

#[cfg(windows)]
fn main() {
    if let Err(error) = run() {
        eprintln!("POC FAILED: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This PoC is Windows-only; build it for x86_64-pc-windows-msvc.");
    std::process::exit(2);
}

#[cfg(windows)]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    use fernruf_conpty_poc::{Session, SessionConfig, SpawnStrategy};
    use std::time::Duration;

    let mut config = SessionConfig::for_default_shell()?;
    config.cols = 100;
    config.rows = 30;
    config.strategy = SpawnStrategy::Auto;

    println!(
        "shell: {} {:?}",
        config.shell.application.display(),
        config.shell.arguments
    );

    let session = Session::spawn(&config)?;
    println!(
        "pid={} strategy={:?} in_job={}",
        session.pid()?,
        session.strategy()?,
        session.process_is_in_job()?
    );

    session.write(b"echo POC_MAIN_OK\r\n")?;
    let output = session.read_until(b"POC_MAIN_OK", Duration::from_secs(15))?;
    println!("--- output ---\n{}", String::from_utf8_lossy(&output));

    session.resize(120, 40)?;
    session.write(b"echo POC_RESIZED\r\n")?;
    let output = session.read_until(b"POC_RESIZED", Duration::from_secs(10))?;
    println!("--- after resize ---\n{}", String::from_utf8_lossy(&output));

    session.write(b"exit\r\n")?;
    let report = session.close(Duration::from_secs(5));
    println!("--- close report ---\n{report:#?}");

    if report.degraded {
        return Err("teardown was degraded; see CloseReport".into());
    }
    Ok(())
}
