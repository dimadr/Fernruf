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

pub fn open(path: &Path, schema: &str) -> Result<Connection, String> {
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
    Ok(conn)
}
