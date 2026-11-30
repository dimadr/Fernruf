use rusqlite::{Connection, OptionalExtension, params};
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::State;
use tokio::sync::Mutex;

const DAY: i64 = 86_400;
const BINS: i64 = 360;
type Db = Arc<Mutex<Connection>>;
pub struct History(Result<Db, String>);

#[derive(Clone, Copy, serde::Serialize)]
pub struct Reading {
    pub cpu: f64,
    pub ram: f64,
    pub disk: f64,
    pub net_rx: Option<f64>,
    pub net_tx: Option<f64>,
}

#[derive(serde::Serialize)]
pub struct Point {
    at: i64,
    cpu: Option<f64>,
    ram: Option<f64>,
    disk: Option<f64>,
    net_rx: Option<f64>,
    net_tx: Option<f64>,
    gap: bool,
    net_gap: bool,
}
#[derive(serde::Serialize)]
pub struct Series {
    start: i64,
    end: i64,
    retention: i64,
    points: Vec<Point>,
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn outside_repo(path: &Path, home: Option<&Path>) -> Result<(), String> {
    for root in path.ancestors() {
        if root
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case(".git"))
        {
            return Err("Каталог истории находится внутри .git".into());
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
            return Err("Каталог истории находится в рабочем дереве Git".into());
        }
    }
    Ok(())
}

fn database_path(dir: &Path, home: Option<&Path>) -> Result<PathBuf, String> {
    if !dir.is_absolute() || dir.components().any(|p| p == Component::ParentDir) {
        return Err("Некорректный каталог истории".into());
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
        "metrics.sqlite3",
        "metrics.sqlite3-wal",
        "metrics.sqlite3-shm",
        "metrics.sqlite3-journal",
    ] {
        match fs::symlink_metadata(dir.join(file)) {
            #[cfg(unix)]
            Ok(m) if std::os::unix::fs::MetadataExt::nlink(&m) != 1 => {
                return Err("Файл истории имеет дополнительные ссылки".into());
            }
            Ok(m) if !m.is_file() => return Err("Недопустимый файл истории".into()),
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
            _ => {}
        }
    }
    Ok(dir.join("metrics.sqlite3"))
}

fn open(dir: &Path) -> Result<Connection, String> {
    let flags = rusqlite::OpenFlags::default() | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let home = std::env::home_dir().and_then(|p| p.canonicalize().ok());
    let conn = Connection::open_with_flags(database_path(dir, home.as_deref())?, flags)
        .map_err(|e| e.to_string())?;
    conn.busy_timeout(Duration::from_secs(3))
        .map_err(|e| e.to_string())?;
    let mode: String = conn
        .query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if !mode.eq_ignore_ascii_case("wal") {
        return Err("WAL недоступен".into());
    }
    conn.execute_batch("PRAGMA synchronous=NORMAL;
        CREATE TABLE IF NOT EXISTS settings(id INTEGER PRIMARY KEY CHECK(id=1), days INTEGER NOT NULL CHECK(days IN (7,30,90)));
        INSERT OR IGNORE INTO settings VALUES(1,30);
        CREATE TABLE IF NOT EXISTS samples(
            alias TEXT NOT NULL, at INTEGER NOT NULL, cpu REAL, ram REAL, disk REAL, rx REAL, tx REAL,
            gap INTEGER NOT NULL, net_gap INTEGER NOT NULL, PRIMARY KEY(alias, at)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS samples_expiry ON samples(at);
        CREATE INDEX IF NOT EXISTS samples_valid ON samples(alias, at) WHERE cpu IS NOT NULL;
        CREATE INDEX IF NOT EXISTS samples_gaps ON samples(alias, at) WHERE gap=1;
        CREATE INDEX IF NOT EXISTS samples_net_gaps ON samples(alias, at) WHERE net_gap=1;").map_err(|e| e.to_string())?;
    prune(&conn, now()).map_err(|e| e.to_string())?;
    Ok(conn)
}

fn prune(conn: &Connection, end: i64) -> rusqlite::Result<usize> {
    conn.execute(
        "DELETE FROM samples WHERE at < ?1 - (SELECT days FROM settings WHERE id=1)*86400",
        [end],
    )
}

fn record(
    conn: &mut Connection,
    alias: &str,
    at: i64,
    cadence: u32,
    sample: Option<Reading>,
) -> rusqlite::Result<()> {
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let prev: Option<(i64, bool, bool)> = tx
        .query_row(
            "SELECT at,cpu IS NULL,(rx IS NULL OR tx IS NULL) FROM samples
        WHERE alias=?1 AND at<?2 ORDER BY at DESC LIMIT 1",
            params![alias, at],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let gap = sample.is_none()
        || prev
            .is_none_or(|(time, missing, _)| missing || at - time > i64::from(cadence) * 3 / 2 + 2);
    let rx = sample.and_then(|s| s.net_rx);
    let tx_rate = sample.and_then(|s| s.net_tx);
    let net_gap =
        gap || rx.is_none() || tx_rate.is_none() || prev.is_some_and(|(_, _, missing)| missing);
    tx.execute("INSERT INTO samples VALUES(?,?,?,?,?,?,?,?,?)
        ON CONFLICT(alias,at) DO UPDATE SET cpu=excluded.cpu, ram=excluded.ram, disk=excluded.disk,
        rx=excluded.rx, tx=excluded.tx, gap=max(gap,excluded.gap), net_gap=max(net_gap,excluded.net_gap)",
        params![alias,at,sample.map(|s|s.cpu),sample.map(|s|s.ram),sample.map(|s|s.disk),rx,tx_rate,gap,net_gap])?;
    tx.commit()
}

// Indexed seeks select the last successful observation per display bucket. Partial indexes also
// preserve discontinuities hidden by downsampling, without scanning the whole period.
fn series(conn: &Connection, alias: &str, hours: i64, end: i64) -> rusqlite::Result<Series> {
    let start = end - hours * 3600;
    let width = hours * 3600 / BINS;
    let retention: i64 =
        conn.query_row("SELECT days FROM settings WHERE id=1", [], |r| r.get(0))?;
    let mut stmt = conn.prepare_cached(
        "WITH RECURSIVE bins(lo) AS (
        VALUES(?2) UNION ALL SELECT lo+?3 FROM bins WHERE lo+?3<?4 LIMIT 360
    ) SELECT s.at,s.cpu,s.ram,s.disk,s.rx,s.tx,
        EXISTS(SELECT 1 FROM samples INDEXED BY samples_gaps WHERE alias=?1 AND at>=lo AND at<=s.at AND gap=1),
        EXISTS(SELECT 1 FROM samples INDEXED BY samples_net_gaps WHERE alias=?1 AND at>=lo AND at<=s.at AND net_gap=1)
      FROM bins CROSS JOIN samples s ON s.alias=?1 AND s.at=(
        SELECT at FROM samples INDEXED BY samples_valid WHERE alias=?1 AND cpu IS NOT NULL AND at>=max(lo,?5)
        AND at<CASE WHEN lo+?3>=?4 THEN ?4+1 ELSE lo+?3 END ORDER BY at DESC LIMIT 1
      ) ORDER BY s.at LIMIT 360",
    )?;
    let points = stmt
        .query_map(
            params![alias, start, width, end, end - retention * DAY],
            |r| {
                Ok(Point {
                    at: r.get(0)?,
                    cpu: r.get(1)?,
                    ram: r.get(2)?,
                    disk: r.get(3)?,
                    net_rx: r.get(4)?,
                    net_tx: r.get(5)?,
                    gap: r.get(6)?,
                    net_gap: r.get(7)?,
                })
            },
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Series {
        start,
        end,
        retention,
        points,
    })
}

impl History {
    pub fn new(dir: Result<PathBuf, String>) -> Self {
        let db = dir
            .and_then(|p| open(&p.join("history")))
            .map(|conn| Arc::new(Mutex::new(conn)));
        if let Ok(conn) = &db {
            let weak = Arc::downgrade(conn);
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                    let Some(db) = weak.upgrade() else {
                        break;
                    };
                    let conn = db.lock_owned().await;
                    let _ = tauri::async_runtime::spawn_blocking(move || prune(&conn, now())).await;
                }
            });
        }
        Self(db)
    }

    async fn access<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    ) -> Result<T, String> {
        let mut conn = self.0.clone()?.lock_owned().await;
        tauri::async_runtime::spawn_blocking(move || work(&mut conn).map_err(|e| e.to_string()))
            .await
            .map_err(|e| e.to_string())?
    }
    pub async fn save(
        &self,
        host: String,
        cadence: u32,
        sample: Option<Reading>,
    ) -> Result<(), String> {
        let at = now();
        self.access(move |db| record(db, &host, at, cadence, sample))
            .await
    }
}

#[tauri::command]
pub async fn history_series(
    state: State<'_, History>,
    host: String,
    hours: i64,
) -> Result<Series, String> {
    if !crate::ssh_runner::valid_alias(&host) || !matches!(hours, 1 | 24 | 168 | 720) {
        return Err("Некорректный запрос истории".into());
    }
    state
        .access(move |db| series(db, &host, hours, now()))
        .await
}

fn change_retention(conn: &mut Connection, days: i64, end: i64) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    tx.execute("UPDATE settings SET days=? WHERE id=1", [days])?;
    prune(&tx, end)?;
    tx.commit()
}

#[tauri::command]
pub async fn history_set_retention(state: State<'_, History>, days: i64) -> Result<(), String> {
    if !matches!(days, 7 | 30 | 90) {
        return Err("Допустимые сроки хранения: 7, 30, 90 дней".into());
    }
    state
        .access(move |db| change_retention(db, days, now()))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static ID: AtomicU32 = AtomicU32::new(0);
            let p = std::env::temp_dir().join(format!(
                "omny-history-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn reading(cpu: f64) -> Option<Reading> {
        Some(Reading {
            cpu,
            ram: 50.,
            disk: 25.,
            net_rx: Some(0.),
            net_tx: Some(20.),
        })
    }

    #[test]
    fn wal_retention_and_expiry_survive_reopen() {
        let dir = Temp::new();
        let mut db = open(&dir.0).unwrap();
        assert_eq!(
            db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
                .unwrap(),
            "wal"
        );
        let t = now();
        for days in [31, 8, 7, 0] {
            record(&mut db, "sample", t - days * DAY, 30, reading(40.)).unwrap();
        }
        assert_eq!(prune(&db, t).unwrap(), 1);
        assert_eq!(series(&db, "sample", 720, t).unwrap().retention, 30);
        change_retention(&mut db, 7, t).unwrap();
        drop(db);
        let mut db = open(&dir.0).unwrap();
        let s = series(&db, "sample", 720, t).unwrap();
        assert_eq!(s.retention, 7);
        assert_eq!(s.points.last().unwrap().at, t);
        assert!(s.points.iter().all(|p| p.at >= t - 7 * DAY));
        change_retention(&mut db, 90, t).unwrap();
        assert_eq!(series(&db, "sample", 1, t).unwrap().retention, 90);
        assert!(change_retention(&mut db, 8, t).is_err());
    }

    #[test]
    fn bounded_buckets_preserve_host_isolation_and_gaps() {
        let dir = Temp::new();
        let mut db = open(&dir.0).unwrap();
        let end = now();
        let start = end - 3600;
        for i in 0..=3600 {
            record(&mut db, "sample", start + i, 15, reading(10.)).unwrap();
        }
        record(&mut db, "other", end, 30, reading(99.)).unwrap();
        record(&mut db, "sample", start + 31, 15, None).unwrap();
        let s = series(&db, "sample", 1, end).unwrap();
        assert_eq!(s.points.len(), 360);
        assert!(s.points.iter().all(|p| p.cpu == Some(10.)));
        assert!(s.points[3].gap);
        assert!(!s.points[4].gap);
        assert_eq!(s.points.last().unwrap().at, end);
        assert_eq!(series(&db, "other", 168, end).unwrap().points.len(), 1);
        assert!(series(&db, "absent", 24, end).unwrap().points.is_empty());
    }

    #[test]
    fn missed_polls_and_null_rates_are_not_zero_samples() {
        let dir = Temp::new();
        let mut db = open(&dir.0).unwrap();
        let end = now();
        record(&mut db, "sample", end - 600, 30, reading(12.)).unwrap();
        let mut sample = reading(14.).unwrap();
        sample.net_rx = None;
        record(&mut db, "sample", end - 30, 30, Some(sample)).unwrap();
        record(&mut db, "sample", end, 30, reading(15.)).unwrap();
        let p = series(&db, "sample", 1, end).unwrap().points;
        assert_eq!(p.len(), 3);
        assert!(p[1].gap && p[1].net_rx.is_none());
        assert!(!p[2].gap && p[2].net_gap);
        assert_eq!(p[2].net_rx, Some(0.));
    }

    #[test]
    fn home_git_allows_app_data_but_not_a_checkout_or_git_metadata() {
        let dir = Temp::new();
        let home = dir.0.canonicalize().unwrap();
        fs::create_dir(home.join(".git")).unwrap();
        let data = home.join("Library/Application Support/test-app/history");
        let file = database_path(&data, Some(&home)).unwrap();
        assert_eq!(file, data.join("metrics.sqlite3"));
        let db = Connection::open(file).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE sample(id INTEGER);")
            .unwrap();
        for name in [
            "metrics.sqlite3",
            "metrics.sqlite3-wal",
            "metrics.sqlite3-shm",
        ] {
            assert!(data.join(name).is_file());
        }
        assert!(database_path(&home.join(".git/history"), Some(&home)).is_err());
        let checkout = home.join("project");
        fs::create_dir(&checkout).unwrap();
        fs::write(checkout.join(".git"), "gitdir: elsewhere").unwrap();
        assert!(database_path(&checkout.join("history"), Some(&home)).is_err());
        assert!(!checkout.join("history").exists());
        fs::create_dir(home.join("src-tauri")).unwrap();
        fs::write(home.join("src-tauri/tauri.conf.json"), "{}").unwrap();
        assert!(database_path(&data, Some(&home)).is_err());
    }

    #[test]
    fn repository_paths_are_rejected_before_creating_files() {
        let dir = Temp::new();
        fs::create_dir(dir.0.join(".git")).unwrap();
        assert!(database_path(&dir.0.join("data"), None).is_err());
        assert!(!dir.0.join("data").exists());
        #[cfg(unix)]
        {
            let other = Temp::new();
            std::os::unix::fs::symlink(&dir.0, other.0.join("link")).unwrap();
            assert!(database_path(&other.0.join("link/data"), None).is_err());
            assert!(!dir.0.join("data").exists());
        }
    }
}
