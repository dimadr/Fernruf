//! Windows command-line construction.
//!
//! `CreateProcessW` receives one string, not an argument vector. The quoting
//! below follows the rules used by the Microsoft C runtime and
//! `CommandLineToArgvW`; it is unit-tested on every host because a mistake here
//! changes the meaning of a command before any Win32 API is reached.

#[cfg(windows)]
use std::ffi::OsStr;
use std::path::Path;

/// Appends one argument to a Windows command line, quoting it when needed.
pub fn append_arg(out: &mut String, arg: &str) {
    if !arg.is_empty()
        && !arg
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\n' | '\u{0b}' | '"'))
    {
        out.push_str(arg);
        return;
    }

    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    // Backslashes immediately before the closing quote must be doubled.
    out.push_str(&"\\".repeat(backslashes * 2));
    out.push('"');
}

/// Builds a command line from an absolute executable path and its arguments.
pub fn command_line(application: &Path, args: &[String]) -> String {
    let mut line = String::new();
    append_arg(&mut line, &application.to_string_lossy());
    for arg in args {
        line.push(' ');
        append_arg(&mut line, arg);
    }
    line
}

/// Converts a string to a NUL-terminated UTF-16 buffer for Win32.
#[cfg(windows)]
pub fn wide_null(value: &OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    value.encode_wide().chain(std::iter::once(0)).collect()
}

/// Converts a path to a NUL-terminated UTF-16 buffer for Win32.
#[cfg(windows)]
pub fn wide_path(path: &Path) -> Result<Vec<u16>, &'static str> {
    let wide = wide_null(path.as_os_str());
    if wide.len() > 1 && wide[..wide.len() - 1].contains(&0) {
        return Err("path contains an embedded NUL");
    }
    Ok(wide)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn simple_arguments_are_not_quoted() {
        let mut line = String::new();
        append_arg(&mut line, "cmd.exe");
        assert_eq!(line, "cmd.exe");
    }

    #[test]
    fn spaces_are_quoted() {
        let mut line = String::new();
        append_arg(&mut line, r"C:\Program Files\PowerShell\7\pwsh.exe");
        assert_eq!(line, r#""C:\Program Files\PowerShell\7\pwsh.exe""#);
    }

    #[test]
    fn empty_argument_becomes_empty_quotes() {
        let mut line = String::new();
        append_arg(&mut line, "");
        assert_eq!(line, r#""""#);
    }

    #[test]
    fn embedded_quote_is_escaped() {
        let mut line = String::new();
        append_arg(&mut line, r#"say "hello""#);
        assert_eq!(line, r#""say \"hello\"""#);
    }

    #[test]
    fn trailing_backslashes_are_doubled() {
        let mut line = String::new();
        append_arg(&mut line, r"C:\path with space\");
        assert_eq!(line, r#""C:\path with space\\""#);
    }

    #[test]
    fn backslashes_before_quote_are_doubled_and_escaped() {
        let mut line = String::new();
        append_arg(&mut line, r#"a\"b"#);
        assert_eq!(line, r#""a\\\"b""#);
    }

    #[test]
    fn command_line_includes_program_and_arguments() {
        let line = command_line(
            &PathBuf::from(r"C:\Windows\System32\cmd.exe"),
            &["/d".to_string(), "/q".to_string()],
        );
        assert_eq!(line, r"C:\Windows\System32\cmd.exe /d /q");
    }
}
