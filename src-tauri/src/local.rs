use rusqlite::{Connection, OpenFlags};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    time::Duration,
};

// Local application data must never be written into a Git working tree or through a symlink.
// Each feature gets its own SQLite database in a private directory.
fn outside_repo(path: &Path, home: Option<&Path>) -> Result<(), String> {
    for root in path.ancestors() {
        if root
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(".git"))
        {
            return Err("Каталог данных находится внутри .git".into());
        }
        if !root.join(".git").try_exists().map_err(|e| e.to_string())? {
            continue;
        }
        // A home-directory dotfiles repo may enclose the system app-data directory.
        // Keep blocking a checkout rooted at home if it contains the Tauri project.
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        if Some(root.as_path()) != home
            || root
                .join("src-tauri/tauri.conf.json")
                .try_exists()
                .map_err(|e| e.to_string())?
        {
            return Err("Каталог данных находится в рабочем дереве Git".into());
        }
    }
    Ok(())
}

pub fn database_path(dir: &Path, name: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    if !dir.is_absolute() || dir.components().any(|p| p == Component::ParentDir) {
        return Err("Некорректный каталог данных".into());
    }
    let existing = dir
        .ancestors()
        .find(|p| p.exists())
        .ok_or("Каталог данных недоступен")?;
    outside_repo(dir, home)?;
    outside_repo(&existing.canonicalize().map_err(|e| e.to_string())?, home)?;
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|e| e.to_string())?;
    let dir = dir.canonicalize().map_err(|e| e.to_string())?;
    outside_repo(&dir, home)?;
    for file in [
        name.to_owned(),
        format!("{name}-wal"),
        format!("{name}-shm"),
        format!("{name}-journal"),
    ] {
        match fs::symlink_metadata(dir.join(&file)) {
            #[cfg(unix)]
            Ok(m) if std::os::unix::fs::MetadataExt::nlink(&m) != 1 => {
                return Err("Файл данных имеет дополнительные ссылки".into());
            }
            Ok(m) if !m.is_file() => return Err("Недопустимый файл данных".into()),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
    }
    Ok(dir.join(name))
}

#[cfg(unix)]
pub fn private_file(path: &Path, create: bool) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != unsafe { nix::libc::geteuid() } {
        return Err(std::io::Error::other("Небезопасный файл локальных данных"));
    }
    if meta.mode() & 0o777 != 0o600 {
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

#[cfg(windows)]
pub fn private_file(path: &Path, create: bool) -> std::io::Result<std::fs::File> {
    crate::platform::windows::file::private_file(path, create)
}

/// Windows-only atomic replacement. The macOS branch keeps its existing write
/// path until the same helper is ported there separately.
#[cfg(windows)]
pub fn write_private_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::platform::windows::file::write_atomic(path, bytes)
}

pub fn open(path: &Path, schema: &str) -> Result<Connection, String> {
    #[cfg(unix)]
    {
        private_file(path, true).map_err(|e| e.to_string())?;
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut sidecar = path.as_os_str().to_owned();
            sidecar.push(suffix);
            match private_file(Path::new(&sidecar), false) {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        }
    }
    #[cfg(windows)]
    let sidecars = {
        // OPEN_ALWAYS sets the private descriptor atomically on creation
        // only. Never infer ownership from an earlier absence check.
        private_file(path, true).map_err(|e| e.to_string())?;
        let names = ["-wal", "-shm", "-journal"].map(|suffix| {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        });
        for (index, sidecar) in names.iter().enumerate() {
            match private_file(sidecar, index < 2) {
                Ok(_) => {}
                Err(e) if index == 2 && e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        names
    };
    let flags = OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let conn = Connection::open_with_flags(path, flags).map_err(|e| e.to_string())?;
    conn.busy_timeout(Duration::from_secs(3))
        .map_err(|e| e.to_string())?;
    let mode: String = conn
        .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err("WAL недоступен".into());
    }
    conn.execute_batch(&format!("PRAGMA synchronous=NORMAL;\n{schema}"))
        .map_err(|e| e.to_string())?;
    #[cfg(windows)]
    for sidecar in sidecars {
        match private_file(&sidecar, false) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(conn)
}

#[cfg(unix)]
pub fn rename_exclusive(dir: i32, from: &std::ffi::OsStr, to: &std::ffi::OsStr) -> std::io::Result<()> {
    use std::{ffi::CString, io, os::unix::ffi::OsStrExt};
    let (a, b) = (CString::new(from.as_bytes())?, CString::new(to.as_bytes())?);
    // Both C strings live through the syscall. Absolute paths ignore dir.
    #[cfg(target_vendor = "apple")]
    let status = unsafe {
        nix::libc::renameatx_np(dir, a.as_ptr(), dir, b.as_ptr(), nix::libc::RENAME_EXCL)
    };
    #[cfg(target_os = "linux")]
    let status = unsafe {
        nix::libc::syscall(
            nix::libc::SYS_renameat2,
            dir,
            a.as_ptr(),
            dir,
            b.as_ptr(),
            nix::libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    return Err(io::Error::other(
        "Atomic rename without replacement is unsupported",
    ));
    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    if status == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(all(test, windows))]
mod sidecar_tests {
    use super::*;
    use crate::platform::windows::file;

    #[test]
    fn foreign_sidecar_is_rejected_without_rewriting_acl() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let db = dir.join("test.db");
        let wal = dir.join("test.db-wal");
        fs::write(&wal, b"external").unwrap();
        let security = || file::file_security(&fs::File::open(&wal).unwrap()).unwrap();
        let before = security();
        assert!(open(&db, "CREATE TABLE t(x)").is_err());
        assert_eq!(fs::read(&wal).unwrap(), b"external");
        assert_eq!(security(), before);
        fs::remove_dir_all(dir).unwrap();
    }
}
