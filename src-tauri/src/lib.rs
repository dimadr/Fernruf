mod auth;
mod history;
mod host_error;
mod metrics;
mod process_group;
mod ssh_config;
use tauri::Manager;
mod ssh_runner;
mod terminal;

#[tauri::command]
async fn ssh_probe(host: String, metrics: bool) -> Result<String, host_error::HostError> {
    let remote = if metrics {
        "echo __BEGIN__; hostname; uptime; free -m; df -h /; echo __END__"
    } else {
        "echo __BEGIN__; hostname; echo __END__"
    };

    let result = ssh_runner::run(&host, remote).await?;

    host_error::check(&result)?;

    let text = String::from_utf8_lossy(&result.stdout);

    let (_, data) = text
        .split_once("__BEGIN__")
        .ok_or("Missing response marker")?;

    let (data, _) = data.split_once("__END__").ok_or("Incomplete response")?;

    Ok(data.trim().to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            app.manage(history::History::new(
                app.path().app_data_dir().map_err(|e| e.to_string()),
            ));
            Ok(())
        })
        .manage(terminal::TerminalState::default())
        .on_page_load(|webview, payload| {
            if webview.label() == "main"
                && matches!(payload.event(), tauri::webview::PageLoadEvent::Started)
            {
                webview.state::<terminal::TerminalState>().invalidate();
                ssh_runner::stop_requests(false);
            }
        })
        .on_window_event(|window, event| {
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
                window.state::<terminal::TerminalState>().invalidate();
                ssh_runner::stop_requests(true);
            }
        })
        .invoke_handler(tauri::generate_handler![
            ssh_probe,
            auth::ssh_unlock_keys,
            auth::ssh_unlock,
            ssh_config::ssh_aliases,
            metrics::ssh_metrics,
            history::history_series,
            history::history_set_retention,
            terminal::terminal_generation,
            terminal::terminal_ack,
            terminal::terminal_open,
            terminal::terminal_write,
            terminal::terminal_resize,
            terminal::terminal_close
        ])
        .build(tauri::generate_context!())
        .expect("Application error")
        .run(|_, event| {
            if matches!(event, tauri::RunEvent::Exit) {
                ssh_runner::stop_requests(true);
            }
        });
}
