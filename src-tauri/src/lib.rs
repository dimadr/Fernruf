mod applock;
mod auth;
mod backup;
mod history;
mod host_setup;
mod host_error;
mod lifecycle;
mod local;
mod metrics;
mod platform;
#[cfg(windows)]
pub use platform::windows::askpass::windows_askpass;
mod process_group;
mod sftp;
mod ssh_config;
mod sync;
use tauri::Manager;
mod ssh_runner;
mod terminal;
mod window_geometry;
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

/// Builds the window declared in the configuration. Tauri does not create it
/// on startup (`create: false`), so an isolated profile can choose where the
/// webview keeps its data before the first page is loaded.
fn main_window(app: &tauri::AppHandle) -> Result<(), String> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .cloned()
        .ok_or("The configuration has no main window")?;
    #[allow(unused_mut)]
    let mut builder = tauri::WebviewWindowBuilder::from_config(app, &config)
        .map_err(|error| error.to_string())?;
    #[cfg(windows)]
    if let Some(dir) = platform::paths::webview_dir() {
        builder = builder.data_directory(dir);
    }
    builder.build().map(|_| ()).map_err(|error| error.to_string())
}

fn check_pending_restore(app: &tauri::AppHandle) {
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
        app.dialog().message(message).title("Fernruf — Restore").show(|_| {});
    }
}

#[cfg(test)]
mod astra_fault {
    thread_local! {
        static POINT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
    }
    pub fn arm(at: &'static str) {
        POINT.set(at);
    }
    pub fn check(at: &str) -> std::io::Result<()> {
        if POINT.get() == at {
            POINT.set("");
            Err(std::io::Error::from_raw_os_error(5))
        } else {
            Ok(())
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let builder = tauri::Builder::default().plugin(tauri_plugin_dialog::init());
    let builder = builder.manage(sftp::Manager::default());
    builder
        .setup(|app| {
            // One validated profile root feeds every service and the WebView.
            // A failed profile must stop startup before any window is created.
            let data_dir = platform::paths::data_dir(app.handle())
                .map_err(|error| std::io::Error::other(error))?;
            let data_dir = Ok(data_dir);
            app.manage(applock::AppLock::new(data_dir.as_deref())?);
            app.manage(history::History::new(data_dir.clone()));
            app.manage(sync::Service::at(data_dir.clone()));
            app.manage(backup::Backup::default());
            app.manage(host_setup::Confirmations::default());
            check_pending_restore(app.handle());
            applock::spawn_watcher(app.handle().clone());
            main_window(app.handle())?;
            if let (Some(window), Ok(dir)) = (app.get_webview_window("main"), data_dir.clone()) {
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
                        if let Ok(dir) = platform::paths::data_dir(window.app_handle()) {
                            window_geometry::remember(window, event, &dir);
                        }
                    }
                    tauri::WindowEvent::Destroyed => lifecycle::document_ended(window.app_handle(), true),
                    _ => {}
                }
            }
        })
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
            sftp::sftp_open,
            sftp::sftp_run,
            sftp::sftp_control,
            auth::ssh_unlock_keys,
            auth::ssh_unlock,
            ssh_config::ssh_aliases,
            ssh_config::ssh_host_details,
            ssh_config::terminal_forwardings,
            host_setup::ssh_keys,
            host_setup::ssh_key_generate,
            host_setup::ssh_public_key,
            host_setup::ssh_host_preview,
            host_setup::ssh_host_save,
            host_setup::ssh_host_test,
            host_setup::ssh_host_accept,
            host_setup::ssh_host_remove,
            metrics::ssh_metrics,
            history::history_series,
            history::history_set_retention,
            sync::sync_status,
            sync::sync_save_config,
            sync::sync_forget_passphrase,
            sync::sync_test_connection,
            sync::sync_now,
            sync::sync_resolve_conflict,
            backup::backup_export,
            backup::transaction::backup_reconcile,
            backup::backup_preview,
            backup::backup_discard_preview,
            backup::backup_import,
            terminal::terminal_generation,
            terminal::terminal_ack,
            terminal::terminal_shell,
            terminal::terminal_open,
            terminal::terminal_write,
            terminal::terminal_resize,
            terminal::terminal_close
        ])
        .build(tauri::generate_context!())
        .expect("Application error")
        .run(lifecycle::run_event);
}
