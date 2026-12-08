//! Prints the console dimensions observed by the hosted process.
//!
//! This deliberately avoids localized `mode con` labels so the integration
//! tests can verify `ResizePseudoConsole` on any Windows display language.

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use windows::Win32::System::Console::{
        CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetStdHandle, STD_OUTPUT_HANDLE,
    };

    let output = unsafe { GetStdHandle(STD_OUTPUT_HANDLE)? };
    let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
    unsafe { GetConsoleScreenBufferInfo(output, &mut info)? };

    let window_cols = info.srWindow.Right - info.srWindow.Left + 1;
    let window_rows = info.srWindow.Bottom - info.srWindow.Top + 1;
    println!(
        "CONSOLE_SIZE buffer={}x{} window={}x{} CONSOLE_SIZE_END",
        info.dwSize.X, info.dwSize.Y, window_cols, window_rows
    );
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("console_size is Windows-only");
    std::process::exit(2);
}
