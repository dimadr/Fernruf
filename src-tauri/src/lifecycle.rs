use std::sync::atomic::{AtomicU8, Ordering};
use tauri::{AppHandle, Manager};

#[derive(Default)]
pub struct Lifecycle(AtomicU8);

const EXIT_RUNNING: u8 = 1;
const EXIT_READY: u8 = 2;

impl Lifecycle {
    fn start_exit(&self) -> bool {
        self.0
            .compare_exchange(0, EXIT_RUNNING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    fn ready_to_exit(&self) -> bool {
        self.0.load(Ordering::Acquire) == EXIT_READY
    }

    async fn finish_after(&self, cleanup: impl Future<Output = ()>) {
        cleanup.await;
        self.0.store(EXIT_READY, Ordering::Release);
    }
}

// Callback work is limited to revocation and scheduling. None of the state
// locks below are held during filesystem, network or process work.
fn revoke(app: &AppHandle, closing: bool) {
    crate::ssh_runner::stop_requests(closing);
    app.state::<crate::sftp::Manager>().invalidate(closing);
    #[cfg(unix)]
    app.state::<crate::sync::Service>().invalidate(closing);
    app.state::<crate::backup::Backup>().invalidate(closing);
    app.state::<crate::terminal::TerminalState>()
        .revoke_document(closing);
}

pub fn document_ended(app: &AppHandle, closing: bool) {
    revoke(app, closing);
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<crate::terminal::TerminalState>()
            .retire_documents();
    });
}

async fn drain(app: &AppHandle) {
    let terminal_app = app.clone();
    let terminal = tauri::async_runtime::spawn_blocking(move || {
        terminal_app
            .state::<crate::terminal::TerminalState>()
            .drain_documents();
    });
    let _ = terminal.await;
    #[cfg(unix)]
    tokio::join!(
        crate::ssh_runner::drain(),
        app.state::<crate::sftp::Manager>().inner().drain(),
        app.state::<crate::sync::Service>().inner().drain(),
        app.state::<crate::backup::Backup>().inner().drain(),
    );
    #[cfg(not(unix))]
    tokio::join!(
        crate::ssh_runner::drain(),
        app.state::<crate::sftp::Manager>().inner().drain(),
        app.state::<crate::backup::Backup>().inner().drain(),
    );
}

pub fn run_event(app: &AppHandle, event: tauri::RunEvent) {
    match event {
        tauri::RunEvent::ExitRequested { api, code, .. } => {
            let state = app.state::<Lifecycle>();
            if state.ready_to_exit() {
                return;
            }
            api.prevent_exit();
            if state.start_exit() {
                revoke(app, true);
                let app = app.clone();
                // This worker owns graceful exit. The runtime cannot exit
                // normally while it is draining. Sync bounds remote release
                // and retains its durable intent on failure. Local commits
                // and child reaping complete before resuming the exit.
                tauri::async_runtime::spawn(async move {
                    app.state::<Lifecycle>()
                        .inner()
                        .finish_after(drain(&app))
                        .await;
                    app.exit(code.unwrap_or(0));
                });
            }
        }
        tauri::RunEvent::Exit => {
            // No synchronous cleanup at the final, non-preventable event.
            // Normal exits reach it after the worker has drained.
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, time::Duration};

    #[test]
    fn exit_remains_pending_until_the_single_cleanup_owner_finishes() {
        tauri::async_runtime::block_on(async {
            let state = Arc::new(Lifecycle::default());
            assert!(state.start_exit());
            assert!(!state.start_exit());
            let (finished, pending) = tokio::sync::oneshot::channel();
            let worker = state.clone();
            let mut cleanup = tokio::spawn(async move {
                worker
                    .finish_after(async {
                        pending.await.unwrap();
                    })
                    .await;
            });
            assert!(
                tokio::time::timeout(Duration::from_millis(25), &mut cleanup)
                    .await
                    .is_err()
            );
            assert!(!state.ready_to_exit());
            finished.send(()).unwrap();
            cleanup.await.unwrap();
            assert!(state.ready_to_exit());
            assert!(!state.start_exit());
        });
    }
}
