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
        windows_askpass();
    }
    ssh_manager_lib::run()
}

#[cfg(windows)]
fn windows_askpass() -> ! {
    use std::io::Write;
    use windows::{
        core::PCWSTR,
        Win32::Security::Credentials::{
            CredUIPromptForCredentialsW, CREDUI_FLAGS_ALWAYS_SHOW_UI, CREDUI_FLAGS_DO_NOT_PERSIST,
            CREDUI_FLAGS_GENERIC_CREDENTIALS, CREDUI_FLAGS_PASSWORD_ONLY_OK,
        },
    };
    let mut username: Vec<u16> = vec![0; 64];
    for (slot, unit) in username.iter_mut().zip("SSH key".encode_utf16()) {
        *slot = unit;
    }
    let mut password = vec![0u16; 512];
    let target: Vec<u16> = "Fernruf SSH key\0".encode_utf16().collect();
    let status = unsafe {
        CredUIPromptForCredentialsW(
            None,
            PCWSTR(target.as_ptr()),
            None,
            0,
            &mut username,
            &mut password,
            None,
            CREDUI_FLAGS_ALWAYS_SHOW_UI
                | CREDUI_FLAGS_GENERIC_CREDENTIALS
                | CREDUI_FLAGS_PASSWORD_ONLY_OK
                | CREDUI_FLAGS_DO_NOT_PERSIST,
        )
    };
    if status != windows::Win32::Foundation::ERROR_SUCCESS {
        std::process::exit(1);
    }
    let length = password.iter().position(|&unit| unit == 0).unwrap_or(password.len());
    let secret = String::from_utf16_lossy(&password[..length]);
    let _ = writeln!(std::io::stdout(), "{secret}");
    password.fill(0);
    std::process::exit(0);
}
