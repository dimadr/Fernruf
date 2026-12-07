//! Helper process for the breakaway test.
//!
//! It is launched *inside* the managed Job by the integration test. It then
//! asks Windows to create a child with `CREATE_BREAKAWAY_FROM_JOB`. Because the
//! Fernruf Job deliberately does not set `JOB_OBJECT_LIMIT_BREAKAWAY_OK`, the
//! expected result is `ERROR_ACCESS_DENIED` (5).

#[cfg(windows)]
fn main() {
    use fernruf_conpty_poc::cmdline::{command_line, wide_path};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW, CreateProcessW, PROCESS_INFORMATION,
        STARTUPINFOW,
    };
    use windows::core::{PCWSTR, PWSTR};

    let system = match fernruf_conpty_poc::system_directory() {
        Ok(system) => system,
        Err(error) => {
            println!("BREAKAWAY_OTHER reason=system_directory {error}");
            return;
        }
    };
    let application = system.join("cmd.exe");
    let application_wide = match wide_path(&application) {
        Ok(wide) => wide,
        Err(error) => {
            println!("BREAKAWAY_OTHER reason=path {error}");
            return;
        }
    };

    let mut command = command_line(
        &application,
        &[
            "/d".to_string(),
            "/q".to_string(),
            "/c".to_string(),
            "exit".to_string(),
        ],
    )
    .encode_utf16()
    .chain(std::iter::once(0))
    .collect::<Vec<u16>>();

    let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
    startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };

    let flags = CREATE_BREAKAWAY_FROM_JOB | CREATE_NO_WINDOW;
    let result = unsafe {
        CreateProcessW(
            PCWSTR(application_wide.as_ptr()),
            Some(PWSTR(command.as_mut_ptr())),
            None,
            None,
            false,
            flags,
            None,
            PCWSTR::null(),
            &startup,
            &mut process,
        )
    };

    match result {
        Ok(()) => {
            println!("BREAKAWAY_OK pid={}", process.dwProcessId);
            unsafe {
                let _ = CloseHandle(process.hThread);
                let _ = CloseHandle(process.hProcess);
            }
        }
        Err(error) => {
            let code = win32_code(&error);
            if code == 5 {
                println!("BREAKAWAY_DENIED code=5");
            } else {
                println!("BREAKAWAY_OTHER code={code} error={error}");
            }
        }
    }

    fn win32_code(error: &windows::core::Error) -> i32 {
        let hr = error.code().0;
        if (hr as u32 & 0xFFFF_0000) == 0x8007_0000 {
            (hr as u32 & 0xFFFF) as i32
        } else {
            hr
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("This helper is Windows-only.");
    std::process::exit(2);
}
