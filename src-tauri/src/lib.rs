mod ssh_config;
mod terminal;

use std::process::{Command, Stdio};

#[tauri::command]
async fn ssh_probe(host: String, metrics: bool) -> Result<String, String> {
    if host.is_empty()
        || host.starts_with('-')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err("Invalid SSH alias".into());
    }

    tauri::async_runtime::spawn_blocking(move || {
        let remote = if metrics {
            "echo __BEGIN__; hostname; uptime; free -m; df -h /; echo __END__"
        } else {
            "echo __BEGIN__; hostname; echo __END__"
        };

        let result = Command::new("/usr/bin/ssh")
            .args([
                "-n",
                "-T",
                "-o",
                "BatchMode=yes",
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
                "ControlMaster=no",
            ])
            .arg(&host)
            .arg(remote)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;

        if !result.status.success() {
            return Err(format!(
                "{}: {}",
                result.status,
                String::from_utf8_lossy(&result.stderr)
            ));
        }

        let text = String::from_utf8_lossy(&result.stdout);

        let (_, data) = text
            .split_once("__BEGIN__")
            .ok_or("Missing response marker")?;

        let (data, _) = data.split_once("__END__").ok_or("Incomplete response")?;

        Ok(data.trim().to_string())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(terminal::TerminalState::default())
        .invoke_handler(tauri::generate_handler![
            ssh_probe,
            ssh_config::ssh_aliases,
            terminal::terminal_open,
            terminal::terminal_write,
            terminal::terminal_resize,
            terminal::terminal_close
        ])
        .run(tauri::generate_context!())
        .expect("Application error");
}
