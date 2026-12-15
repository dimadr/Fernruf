// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(target_os = "macos")]
    if std::env::var_os("SSH_MANAGER_LOCAL_ASKPASS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        use std::os::unix::process::CommandExt;
        // stdout is ssh-add's private askpass pipe. No secret enters Rust or the WebView.
        let _ = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", r#"text returned of (display dialog "Локальная разблокировка SSH-ключа" default answer "" with hidden answer with title "Fernruf" buttons {"Cancel", "OK"} default button "OK" cancel button "Cancel")"#])
            .stderr(std::process::Stdio::null()).exec();
        std::process::exit(1);
    }
    #[cfg(windows)]
    if std::env::var_os("SSH_MANAGER_LOCAL_ASKPASS").as_deref() == Some(std::ffi::OsStr::new("1")) {
        // Return from the helper before exit so its secret buffers have been wiped.
        let ok = ssh_manager_lib::windows_askpass();
        std::process::exit(if ok { 0 } else { 1 });
    }
    ssh_manager_lib::run()
}
