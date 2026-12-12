use std::io;
use std::process::{Output, Stdio};
use std::sync::LazyLock;
use std::time::Duration;

use futures_util::future::{Either, select, try_join};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout_at};

const STREAM_LIMIT: usize = 64 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(20);
const MAX_PROCESSES: usize = 4;
static SSH_SLOTS: Semaphore = Semaphore::const_new(MAX_PROCESSES);
static CLOSING: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::channel(false).0);

// A supervisor holds its permit through killing and reaping the child.
pub fn stop_requests(closing: bool) {
    revoke(&CLOSING, closing);
}

fn revoke(lifecycle: &watch::Sender<bool>, closing: bool) {
    lifecycle.send_if_modified(|closed| {
        if *closed {
            return false;
        }
        *closed = closing;
        true
    });
}

pub async fn drain() {
    let _all = SSH_SLOTS.acquire_many(MAX_PROCESSES as u32).await;
}

#[derive(Clone)]
pub struct Document(watch::Receiver<bool>);

#[cfg(test)]
pub(crate) fn isolated_document() -> (Document, impl Fn(bool)) {
    let (tx, rx) = watch::channel(false);
    (Document(rx), move |closing| revoke(&tx, closing))
}

pub(crate) fn claim(doc: &Document) -> Result<tokio::sync::SemaphorePermit<'static>, String> {
    let slot = SSH_SLOTS.try_acquire().map_err(|e| e.to_string())?;
    doc.check()?;
    Ok(slot)
}

impl Document {
    pub fn check(&self) -> Result<(), String> {
        if *self.0.borrow() || self.0.has_changed().unwrap_or(true) {
            return Err("Dashboard closed".into());
        }
        Ok(())
    }
}

pub fn document() -> Result<Document, String> {
    let document = Document(CLOSING.subscribe());
    document.check()?;
    Ok(document)
}

pub fn valid_alias(host: &str) -> bool {
    !host.is_empty()
        && !host.starts_with('-')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

fn command(host: &str, remote: &str) -> Command {
    let mut command = Command::new("/usr/bin/ssh");
    command.args([
        "-n",
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "LogLevel=VERBOSE",
        "-o",
        "RemoteCommand=none",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=2",
        "-o",
        "ForwardAgent=no",
        "-o",
        "ForwardX11=no",
        "-o",
        "PermitLocalCommand=no",
        "-o",
        "ClearAllForwardings=yes",
        "-o",
        "ControlPath=none",
        "-o",
        "IdentitiesOnly=yes",
        "-o",
        "ControlMaster=no",
        "-o",
        "ForkAfterAuthentication=no",
        host,
        remote,
    ]);
    command
}

pub async fn run_in(document: &Document, host: &str, remote: &str) -> Result<Output, String> {
    let _access = crate::backup::transaction::access()?;
    crate::ssh_config::require_configured(host)?;
    bounded_in(document, command(host, remote), TIME_LIMIT).await
}

pub async fn bounded(command: Command, timeout: Duration) -> Result<Output, String> {
    bounded_in(&document()?, command, timeout).await
}

pub async fn bounded_in(
    document: &Document,
    command: Command,
    timeout: Duration,
) -> Result<Output, String> {
    document.check()?;
    let result = start(command, &SSH_SLOTS, timeout, document.0.clone())
        .map_err(|e| e.to_string())?
        .await
        .map_err(|e| e.to_string())?;
    document.check()?;
    result.map_err(|e| e.to_string())
}

fn start(
    command: Command,
    slots: &'static Semaphore,
    timeout: Duration,
    stop: watch::Receiver<bool>,
) -> io::Result<JoinHandle<io::Result<Output>>> {
    if *stop.borrow() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "Dashboard closed",
        ));
    }
    let deadline = Instant::now() + timeout;
    let permit = slots.try_acquire().map_err(|_| {
        io::Error::new(
            io::ErrorKind::WouldBlock,
            "Too many concurrent SSH commands",
        )
    })?;
    #[cfg(not(test))]
    let access = crate::backup::transaction::access().map_err(io::Error::other)?;
    // Dropping the IPC caller leaves the supervisor running through cleanup.
    Ok(tokio::spawn(async move {
        #[cfg(not(test))]
        let _access = access;
        let _permit = permit;
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "SSH command timed out",
            ));
        }
        if stop.has_changed().unwrap_or(true) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "Dashboard closed",
            ));
        }
        let mut child = spawn_piped(command)?;
        supervise(&mut child, deadline, stop).await
    }))
}

fn spawn_piped(mut command: Command) -> io::Result<Child> {
    #[cfg(unix)]
    command.process_group(0);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
}

async fn read_stream(stream: impl AsyncRead + Unpin, name: &str) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    // One extra byte distinguishes a full, valid response from an overflow.
    stream
        .take(STREAM_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    if bytes.len() > STREAM_LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("SSH {name} exceeds 64 KiB"),
        ));
    }
    Ok(bytes)
}

async fn supervise(
    child: &mut Child,
    deadline: Instant,
    mut stop: watch::Receiver<bool>,
) -> io::Result<Output> {
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let capture = async {
        let (stdout, stderr) =
            try_join(read_stream(stdout, "stdout"), read_stream(stderr, "stderr")).await?;
        Ok(Output {
            status: child.wait().await?,
            stdout,
            stderr,
        })
    };
    let error = match select(
        Box::pin(timeout_at(deadline, capture)),
        Box::pin(stop.changed()),
    )
    .await
    {
        Either::Left((Ok(Ok(output)), _)) => return Ok(output),
        Either::Left((Ok(Err(error)), _)) => error,
        Either::Left((Err(_), _)) => {
            io::Error::new(io::ErrorKind::TimedOut, "SSH command timed out")
        }
        Either::Right(_) => io::Error::new(io::ErrorKind::Interrupted, "Dashboard closed"),
    };

    // The pipes have been dropped, including if a helper inherited their write ends.
    crate::process_group::kill_owned(child.id());
    let kill = child.start_kill();
    child
        .wait()
        .await
        .map_err(|e| io::Error::other(format!("{error}; reaping SSH failed: {e}")))?;
    kill.map_err(|e| io::Error::other(format!("{error}; killing SSH failed: {e}")))?;
    Err(error)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::future::Future;

    fn check(test: impl Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(test);
    }

    fn shell(script: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", script]);
        command
    }

    async fn output(script: &str, timeout: Duration) -> io::Result<Output> {
        let mut child = spawn_piped(shell(script)).unwrap();
        let result = supervise(&mut child, Instant::now() + timeout, CLOSING.subscribe()).await;
        assert!(child.id().is_none(), "supervisor returned before reap");
        result
    }

    #[test]
    fn background_commands_never_apply_port_forwardings() {
        let command = command("sample-host", "true");
        let args: Vec<_> = command
            .as_std()
            .get_args()
            .map(|arg| arg.to_str().unwrap())
            .collect();
        assert!(
            args.windows(2)
                .any(|pair| pair == ["-o", "ClearAllForwardings=yes"])
        );
        assert!(args.ends_with(&["sample-host", "true"]));
    }

    #[test]
    fn captures_both_full_streams_and_status() {
        check(async {
            let result = output(
                "dd if=/dev/zero bs=65536 count=1 >&2 2>/dev/null; dd if=/dev/zero bs=65536 count=1 2>/dev/null; exit 17",
                TIME_LIMIT,
            ).await.unwrap();
            assert_eq!(result.status.code(), Some(17));
            assert_eq!(result.stdout, vec![0; STREAM_LIMIT]);
            assert_eq!(result.stderr, vec![0; STREAM_LIMIT]);
        });
    }

    async fn check_overflow(script: &str, stream: &str) {
        let err = output(script, Duration::from_secs(3)).await.unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains(stream));
    }

    #[test]
    fn kills_and_reaps_on_stdout_overflow() {
        check(check_overflow(
            "dd if=/dev/zero bs=65537 count=1 2>/dev/null; exec sleep 10",
            "stdout",
        ));
    }

    #[test]
    fn kills_and_reaps_on_stderr_overflow() {
        check(check_overflow(
            "dd if=/dev/zero bs=65537 count=1 >&2 2>/dev/null; exec sleep 10",
            "stderr",
        ));
    }

    #[test]
    fn deadline_covers_reads_and_process_exit() {
        check(async {
            for script in ["exec sleep 10", "exec >&- 2>&-; exec sleep 10"] {
                let started = Instant::now();
                let err = output(script, Duration::from_millis(100))
                    .await
                    .unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::TimedOut);
                assert!(started.elapsed() < Duration::from_secs(3));
            }
        });
    }

    #[test]
    fn reloading_revokes_old_response_but_allows_the_replacement_document() {
        let (lifecycle, old) = watch::channel(false);
        let old = Document(old);
        assert!(old.check().is_ok());
        revoke(&lifecycle, false);
        assert!(old.check().is_err());
        let replacement = Document(lifecycle.subscribe());
        assert!(replacement.check().is_ok());
        revoke(&lifecycle, true);
        assert!(replacement.check().is_err());
        assert!(Document(lifecycle.subscribe()).check().is_err());
    }

    #[test]
    fn closing_dashboard_interrupts_and_reaps_inflight_poll() {
        check(async {
            let (signal, receiver) = watch::channel(false);
            let mut child = spawn_piped(shell("exec sleep 10")).unwrap();
            let deadline = Instant::now() + TIME_LIMIT;
            let (result, ()) =
                futures_util::future::join(supervise(&mut child, deadline, receiver), async {
                    tokio::task::yield_now().await;
                    signal.send_replace(true);
                })
                .await;
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
            assert!(child.id().is_none());
            assert!(Instant::now() < deadline);
        });
    }

    #[test]
    fn owned_group_cleanup_closes_helper_pipes() {
        check(async {
            let mut child = spawn_piped(shell("sleep 5 & printf x; wait")).unwrap();
            let mut out = child.stdout.take().unwrap();
            out.read_exact(&mut [0; 1]).await.unwrap();
            crate::process_group::kill_owned(child.id());
            child.wait().await.unwrap();
            tokio::time::timeout(Duration::from_secs(1), out.read_to_end(&mut Vec::new()))
                .await
                .unwrap()
                .unwrap();
        });
    }

    #[test]
    fn fifth_command_is_rejected_and_slots_are_reusable() {
        static SLOTS: Semaphore = Semaphore::const_new(4);
        check(async {
            let mut running = Vec::new();
            for _ in 0..4 {
                running
                    .push(start(shell("exit 0"), &SLOTS, TIME_LIMIT, CLOSING.subscribe()).unwrap());
            }
            assert_eq!(
                start(shell("exit 0"), &SLOTS, TIME_LIMIT, CLOSING.subscribe())
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::WouldBlock
            );
            for task in running {
                assert!(task.await.unwrap().unwrap().status.success());
            }
            assert!(
                start(shell("exit 0"), &SLOTS, TIME_LIMIT, CLOSING.subscribe())
                    .unwrap()
                    .await
                    .unwrap()
                    .unwrap()
                    .status
                    .success()
            );
        });
    }
}
