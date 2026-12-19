mod applock;
mod auth;
#[cfg(unix)]
mod backup;
mod history;
#[cfg(unix)]
mod host_setup;
mod host_error;
mod lifecycle;
mod local;
mod metrics;
mod process_group;
#[cfg(target_os = "linux")]
mod secrets_linux;
#[cfg(target_os = "linux")]
mod terminal_linux;
#[cfg(unix)]
mod sftp;
mod ssh_config;
#[cfg(unix)]
mod sync;
use tauri::{Emitter, Manager};
mod ssh_runner;
mod terminal;
mod window_geometry;
#[cfg(unix)]
mod workspace_snapshot;

#[tauri::command]
async fn ssh_probe(
    host: String,
    metrics: bool,
    lock: tauri::State<'_, applock::AppLock>,
) -> Result<String, host_error::HostError> {
    lock.guard(std::time::Instant::now())?;
    probe(&ssh_runner::document()?, host, metrics).await
}

async fn probe(
    document: &ssh_runner::Document,
    host: String,
    metrics: bool,
) -> Result<String, host_error::HostError> {
    let remote = if metrics {
        "echo __BEGIN__; hostname; uptime; free -m; df -h /; echo __END__"
    } else {
        "echo __BEGIN__; hostname; echo __END__"
    };

    let result = ssh_runner::run_in(document, &host, remote).await?;

    host_error::check(&result)?;

    let text = String::from_utf8_lossy(&result.stdout);

    let (_, data) = text
        .split_once("__BEGIN__")
        .ok_or("Missing response marker")?;

    let (data, _) = data.split_once("__END__").ok_or("Incomplete response")?;

    Ok(data.trim().to_string())
}

#[cfg(target_os = "linux")]
mod startup_restore;

#[cfg(target_os = "linux")]
fn show_startup_restore(app: &tauri::AppHandle, error: Option<&str>, locale: Option<&str>) {
    use tauri_plugin_dialog::DialogExt;
    if let Some(notice) = app.try_state::<startup_restore::Notice>() {
        if let Some(text) = notice.update(error, locale) {
            app.dialog().message(text).title("Fernruf").show(|_| {});
        }
    }
}

fn check_pending_restore(app: &tauri::AppHandle) {
    #[cfg(unix)]
    {
        #[cfg(not(target_os = "linux"))]
        use tauri_plugin_dialog::DialogExt;
        // A locked startup only discovers the journal. Both unlock paths retry
        // recovery before returning. SSH operations also check the on-disk head.
        let result = backup::transaction::pending().and_then(|pending| {
            if pending {
                let lock = app.state::<applock::AppLock>();
                if lock.guard(std::time::Instant::now()).is_ok() {
                    backup::transaction::access()?;
                }
            }
            Ok(())
        });
        if let Err(message) = result {
            #[cfg(target_os = "linux")]
            {
                show_startup_restore(app, Some(&message), None);
                // Keep a native warning even if the WebView fails to initialize.
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                    show_startup_restore(&handle, None, Some("en"));
                });
            }
            #[cfg(not(target_os = "linux"))]
            app.dialog().message(message).title("Fernruf").show(|_| {});
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().plugin(tauri_plugin_dialog::init());
    #[cfg(unix)]
    let builder = builder.manage(sftp::Manager::default());
    commands(builder)
        .setup(|app| {
            #[cfg(target_os = "linux")]
            backup::transaction::init_linux_signals().map_err(|e| e.to_string())?;
            #[cfg(target_os = "linux")]
            host_setup::recover_config_modes();
            let data_dir = app.path().app_data_dir().map_err(|e| e.to_string());
            app.manage(applock::AppLock::new(data_dir.as_deref())?);
            app.manage(history::History::new(data_dir.clone()));
            #[cfg(unix)]
            app.manage(sync::Service::at(data_dir));
            #[cfg(unix)]
            app.manage(backup::Backup::default());
            #[cfg(unix)]
            app.manage(host_setup::Confirmations::default());
            #[cfg(target_os = "linux")]
            app.manage(startup_restore::Notice::default());
            check_pending_restore(app.handle());
            #[cfg(target_os="linux")]
            {
                let handle=app.handle().clone();
                let _=backup::transaction::RETAINED.set(Box::new(move||{
                    let _=handle.emit("linux-original-retained", ());
                }));
            }
            applock::spawn_watcher(app.handle().clone());
            #[cfg(target_os = "linux")]
            {
                let handle = app.handle().clone();
                let _ = std::thread::Builder::new()
                    .name("applock-init".into())
                    .spawn(move || {
                        let status = handle.state::<applock::AppLock>().startup_initialize(std::time::Instant::now());
                        if !status.locked || status.error.is_none() {
                            crate::check_pending_restore(&handle);
                        }
                        let _ = handle.emit("applock-locked", status);
                    });
            }
            if let (Some(window), Ok(dir)) = (app.get_webview_window("main"), app.path().app_data_dir()) {
                window_geometry::restore(&window, &dir);
            }
            Ok(())
        })
        .manage(lifecycle::Lifecycle::default())
        .manage(terminal::TerminalState::default())
        .on_page_load(|webview, payload| {
            if webview.label() == "main"
                && matches!(payload.event(), tauri::webview::PageLoadEvent::Started)
            {
                lifecycle::document_ended(webview.app_handle(), false);
            }
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                match event {
                    tauri::WindowEvent::Resized(_) => {
                        if let Ok(dir) = window.app_handle().path().app_data_dir() {
                            window_geometry::remember(window, event, &dir);
                        }
                    }
                    tauri::WindowEvent::Destroyed => lifecycle::document_ended(window.app_handle(), true),
                    _ => {}
                }
            }
        })
        .build(app_context())
        .expect("Application error")
        .run(lifecycle::run_event);
}

#[cfg(test)]
mod astra_fault {
    thread_local! { static POINT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") }; }
    pub fn arm(at: &'static str) {
        POINT.set(at);
    }
    pub fn check(at: &str) -> std::io::Result<()> {
        if POINT.get() == at {
            POINT.set("");
            Err(std::io::Error::from_raw_os_error(nix::libc::EIO))
        } else {
            Ok(())
        }
    }
}

fn app_context() -> tauri::Context<tauri::Wry> {
    tauri::generate_context!()
}

fn commands(builder: tauri::Builder<tauri::Wry>) -> tauri::Builder<tauri::Wry> {
    builder
        .invoke_handler(tauri::generate_handler![
            applock::applock_status,
            applock::applock_touch,
            applock::applock_setup,
            applock::applock_unlock,
            applock::applock_biometric_unlock,
            applock::applock_update,
            applock::applock_disable,
            applock::applock_lock,
            ssh_probe,
            #[cfg(unix)]
            sftp::sftp_open,
            #[cfg(unix)]
            sftp::sftp_run,
            #[cfg(unix)]
            sftp::sftp_control,
            auth::ssh_unlock_keys,
            auth::ssh_unlock,
            ssh_config::ssh_aliases,
            ssh_config::ssh_host_details,
            ssh_config::terminal_forwardings,
            #[cfg(unix)]
            host_setup::ssh_keys,
            #[cfg(unix)]
            host_setup::ssh_key_generate,
            #[cfg(unix)]
            host_setup::ssh_public_key,
            #[cfg(unix)]
            host_setup::ssh_host_preview,
            #[cfg(unix)]
            host_setup::ssh_host_save,
            #[cfg(unix)]
            host_setup::ssh_host_test,
            #[cfg(unix)]
            host_setup::ssh_host_accept,
            #[cfg(unix)]
            host_setup::ssh_host_remove,
            metrics::ssh_metrics,
            history::history_series,
            history::history_set_retention,
            #[cfg(unix)]
            sync::sync_status,
            #[cfg(unix)]
            sync::sync_save_config,
            #[cfg(unix)]
            sync::sync_forget_passphrase,
            #[cfg(unix)]
            sync::sync_test_connection,
            #[cfg(unix)]
            sync::sync_now,
            #[cfg(unix)]
            sync::sync_resolve_conflict,
            #[cfg(unix)]
            backup::backup_export,
            #[cfg(unix)]
            backup::transaction::backup_reconcile,
            #[cfg(unix)]
            backup::backup_preview,
            #[cfg(unix)]
            backup::backup_discard_preview,
            #[cfg(unix)]
            backup::backup_import,
            terminal::terminal_generation,
            terminal::terminal_ack,
            terminal::terminal_shell,
            terminal::terminal_open,
            terminal::terminal_write,
            terminal::terminal_resize,
            terminal::terminal_close
        ])
}
