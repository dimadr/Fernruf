use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;
use uuid::Uuid;

use super::model::{
    Conflict, ConflictView, LocalRecord, Record, SyncedState, canonical, conflict_view,
    synced_state, valid_id,
};
use super::transport::valid_remote_path;

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS records(
        id TEXT PRIMARY KEY,
        kind TEXT NOT NULL,
        body TEXT,
        version INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        deleted INTEGER NOT NULL,
        base TEXT,
        managed INTEGER NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS conflicts(
        id TEXT PRIMARY KEY,
        kind TEXT NOT NULL,
        local TEXT NOT NULL,
        remote TEXT NOT NULL,
        base TEXT,
        detected_at INTEGER NOT NULL
    ) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS meta(
        key TEXT PRIMARY KEY,
        value TEXT NOT NULL
    ) WITHOUT ROWID;";

type Db = Arc<Mutex<Connection>>;

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
pub struct SyncConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub remote_path: String,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            remote_path: String::new(),
        }
    }
}

impl SyncConfig {
    pub fn same_target(&self, other: &Self) -> bool {
        self.host == other.host
            && self.remote_path == other.remote_path
    }
    pub fn validate(&self) -> Result<(), String> {
        if self.host.trim().is_empty() {
            return Err("Укажите SFTP Host".into());
        }
        if !crate::ssh_runner::valid_alias(&self.host) {
            return Err("Invalid SSH alias".into());
        }
        if !valid_remote_path(&self.remote_path) {
            return Err("Удалённый путь должен быть абсолютным путём к файлу".into());
        }
        Ok(())
    }

    pub fn configured(&self) -> bool {
        self.validate().is_ok()
    }
}

#[derive(Clone)]
pub struct LocalData {
    pub config: SyncConfig,
    pub state_token: Option<String>,
    pub records: BTreeMap<String, LocalRecord>,
    pub conflicts: BTreeMap<String, Conflict>,
    pub device_id: String,
    pub last_success: Option<i64>,
    pub last_revision: Option<u64>,
    pub last_error: Option<String>,
}

impl LocalData {
    pub fn state(&self) -> SyncedState {
        synced_state(&self.records)
    }

    pub fn conflict_views(&self) -> Vec<ConflictView> {
        self.conflicts.values().map(conflict_view).collect()
    }
}

pub struct Store {
    db: Db,
    guard_path: PathBuf,
}

/// The operation lock is held for as long as this value lives. Unix keeps the
/// `flock` owner; Windows keeps the `LockFileEx` handle, which releases the
/// byte-range lock when the `File` is dropped.
pub struct OperationGuard {
    #[cfg(unix)]
    _flock: nix::fcntl::Flock<std::fs::File>,
    #[cfg(windows)]
    _file: std::fs::File,
}

fn bool_meta(value: Option<String>) -> bool {
    value.as_deref() == Some("1")
}

fn number_meta<T: std::str::FromStr>(value: Option<String>) -> Option<T> {
    value.and_then(|value| value.parse().ok())
}

fn meta(conn: &Connection, key: &str) -> Result<Option<String>, String> {
    conn.query_row("SELECT value FROM meta WHERE key=?1", [key], |row| {
        row.get(0)
    })
    .optional()
    .map_err(|e| e.to_string())
}

fn set_meta(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO meta(key,value) VALUES(?1,?2)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )?;
    Ok(())
}

fn read_config(conn: &Connection) -> Result<SyncConfig, String> {
    Ok(SyncConfig {
        enabled: bool_meta(meta(conn, "sync.enabled")?),
        host: meta(conn, "sync.host")?.unwrap_or_default(),
        remote_path: meta(conn, "sync.remote_path")?.unwrap_or_default(),
    })
}

fn write_config(conn: &Connection, config: &SyncConfig) -> rusqlite::Result<()> {
    set_meta(conn, "sync.enabled", if config.enabled { "1" } else { "0" })?;
    set_meta(conn, "sync.host", &config.host)?;
    set_meta(conn, "sync.remote_path", &config.remote_path)?;
    Ok(())
}

fn record_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Record> {
    let body: Option<String> = row.get(2)?;
    let data = match body {
        Some(body) => Some(serde_json::from_str(&body).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                body.len(),
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?),
        None => None,
    };
    Ok(Record {
        id: row.get(0)?,
        kind: row.get(1)?,
        data,
        version: row.get::<_, i64>(3)? as u64,
        updated_at: row.get(4)?,
        deleted: row.get::<_, i64>(5)? != 0,
    })
}

fn load(conn: &Connection) -> Result<LocalData, String> {
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM records", [], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    if count > super::model::MAX_RECORDS as i64 { return Err("sync_record_limit".into()); }
    let config = read_config(conn)?;
    let mut records = BTreeMap::new();
    {
        let mut statement = conn
            .prepare("SELECT id,kind,body,version,updated_at,deleted,base,managed FROM records")
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, i64>(7)? != 0,
                    record_from_row(row)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (base, managed, record) = row.map_err(|e| e.to_string())?;
            records.insert(
                record.id.clone(),
                LocalRecord {
                    record,
                    base,
                    managed,
                },
            );
        }
    }
    let mut conflicts = BTreeMap::new();
    {
        let mut statement = conn
            .prepare("SELECT local,remote,base,detected_at FROM conflicts")
            .map_err(|e| e.to_string())?;
        let rows = statement
            .query_map([], |row| {
                let local: String = row.get(0)?;
                let remote: String = row.get(1)?;
                Ok((
                    local,
                    remote,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for row in rows {
            let (local, remote, base, detected_at) = row.map_err(|e| e.to_string())?;
            let local: Record = serde_json::from_str(&local)
                .map_err(|_| "Повреждённая запись конфликта".to_string())?;
            let remote: Record = serde_json::from_str(&remote)
                .map_err(|_| "Повреждённая запись конфликта".to_string())?;
            conflicts.insert(
                local.id.clone(),
                Conflict {
                    local,
                    remote,
                    base,
                    detected_at,
                },
            );
        }
    }
    let device_id = meta(conn, "device.id")?
        .filter(|id| valid_id(id))
        .ok_or("Повреждён идентификатор устройства")?;
    Ok(LocalData {
        state_token: meta(conn, "ui.state_token")?,
        config,
        records,
        conflicts,
        device_id,
        last_success: number_meta(meta(conn, "sync.last_success")?),
        last_revision: number_meta(meta(conn, "sync.last_revision")?),
        last_error: meta(conn, "sync.last_error")?,
    })
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self, String> {
        let home = std::env::home_dir().and_then(|path| path.canonicalize().ok());
        let path = crate::local::database_path(dir, "sync.sqlite3", home.as_deref())?;
        Self::open_path(path)
    }

    pub fn open_path(path: PathBuf) -> Result<Self, String> {
        let conn = crate::local::open(&path, SCHEMA)?;
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT OR IGNORE INTO meta(key,value) VALUES('device.id',?1)",
            [Uuid::new_v4().to_string()],
        )
        .map_err(|e| e.to_string())?;
        Ok(Self {
            guard_path: path.with_extension("sqlite3.guard"),
            db: Arc::new(Mutex::new(conn)),
        })
    }

    // Separate opens contend even between two instances of the desktop app. The OS
    // releases the lock on process exit; the guard file must never be unlinked.
    pub fn operation(&self) -> Result<OperationGuard, String> {
        let file = crate::local::private_file(&self.guard_path, true).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use nix::fcntl::{Flock, FlockArg};
            let _flock = Flock::lock(file, FlockArg::LockExclusiveNonblock)
                .map_err(|(_, e)| format!("Локальная операция синхронизации занята: {e}"))?;
            Ok(OperationGuard { _flock })
        }
        #[cfg(windows)]
        {
            let _file = crate::platform::windows::file::lock_exclusive_nonblock(file)
                .map_err(|e| format!("Локальная операция синхронизации занята: {e}"))?;
            Ok(OperationGuard { _file })
        }
    }

    pub async fn load(&self) -> Result<LocalData, String> {
        let db = self.db.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let guard = db.blocking_lock();
            let tx = guard.unchecked_transaction().map_err(|e| e.to_string())?;
            let data = load(&tx)?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(data)
        })
        .await
        .map_err(|e| e.to_string())?
    }

    pub async fn save_settings(&self, config: SyncConfig) -> Result<(), String> {
        self.with(move |conn| {
            let tx = conn.transaction()?;
            let previous=read_config(&tx).map_err(|e|rusqlite::Error::InvalidParameterName(e))?;
            if !previous.same_target(&config) {
                tx.execute_batch("DELETE FROM records WHERE deleted=1; UPDATE records SET base=NULL; DELETE FROM conflicts;
                    DELETE FROM meta WHERE key IN ('sync.last_revision','sync.last_success','sync.last_error');")?;
            }
            write_config(&tx, &config)?;
            tx.commit()
        })
        .await
    }

    pub async fn lock_intent(&self, key: String) -> Result<Option<String>, String> {
        self.with(move |conn| {
            conn.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
                .optional()
        })
        .await
    }
    pub async fn set_lock_intent(&self, key: String, token: Option<String>) -> Result<(), String> {
        self.with(move |conn| match token {
            Some(token) => set_meta(conn, &key, &token),
            None => conn
                .execute("DELETE FROM meta WHERE key=?1", [key])
                .map(|_| ()),
        })
        .await
    }

    pub async fn save_error(&self, message: String) -> Result<(), String> {
        let message: String = message.chars().take(2000).collect();
        self.with(move |conn| set_meta(conn, "sync.last_error", &message))
            .await
    }

    pub async fn save_merge(
        &self,
        data: LocalData,
        revision: Option<u64>,
        now: i64,
    ) -> Result<(), String> {
        if data.records.len() > super::model::MAX_RECORDS {
            return Err("sync_record_limit".into());
        }
        self.with(move |conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            for local in data.records.values() {
                let body = local
                    .record
                    .data
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|error| {
                        rusqlite::Error::ToSqlConversionFailure(Box::new(error))
                    })?;
                tx.execute(
                    "INSERT INTO records(id,kind,body,version,updated_at,deleted,base,managed)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8)
                     ON CONFLICT(id) DO UPDATE SET kind=excluded.kind,body=excluded.body,
                     version=excluded.version,updated_at=excluded.updated_at,deleted=excluded.deleted,
                     base=excluded.base,managed=excluded.managed",
                    params![
                        local.record.id,
                        local.record.kind,
                        body,
                        local.record.version as i64,
                        local.record.updated_at,
                        i64::from(local.record.deleted),
                        local.base,
                        i64::from(local.managed)
                    ],
                )?;
            }
            tx.execute("DELETE FROM conflicts", [])?;
            for conflict in data.conflicts.values() {
                let local =
                    serde_json::to_string(&conflict.local).map_err(|error| {
                        rusqlite::Error::ToSqlConversionFailure(Box::new(error))
                    })?;
                let remote =
                    serde_json::to_string(&conflict.remote).map_err(|error| {
                        rusqlite::Error::ToSqlConversionFailure(Box::new(error))
                    })?;
                tx.execute(
                    "INSERT INTO conflicts(id,kind,local,remote,base,detected_at)
                     VALUES(?1,?2,?3,?4,?5,?6)",
                    params![
                        conflict.local.id,
                        conflict.local.kind,
                        local,
                        remote,
                        conflict.base,
                        conflict.detected_at
                    ],
                )?;
            }
            if let Some(revision) = revision {
                set_meta(&tx, "sync.last_revision", &revision.to_string())?;
            }
            set_meta(&tx,"ui.state_token",data.state_token.as_deref().ok_or(rusqlite::Error::InvalidQuery)?)?;
            set_meta(&tx, "sync.last_success", &now.to_string())?;
            tx.execute("DELETE FROM meta WHERE key='sync.last_error'", [])?;
            tx.commit()
        })
        .await
    }

    pub async fn resolve(&self, id: String, use_remote: bool, now: i64) -> Result<(), String> {
        if !valid_id(&id) {
            return Err("Некорректный конфликт".into());
        }
        self.with(move |conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let remote_json: Option<String> = tx
                .query_row("SELECT remote FROM conflicts WHERE id=?1", [&id], |row| {
                    row.get(0)
                })
                .optional()?;
            let Some(remote_json) = remote_json else {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            };
            let remote: Record = serde_json::from_str(&remote_json)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
            let current: Option<(String, i64, i64)> = tx
                .query_row(
                    "SELECT kind,version,managed FROM records WHERE id=?1",
                    [&id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            let Some((_kind, version, managed)) = current else {
                return Err(rusqlite::Error::QueryReturnedNoRows);
            };
            let remote_base = canonical(&remote);
            if use_remote {
                let body = remote
                    .data
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
                tx.execute(
                    "UPDATE records SET kind=?2,body=?3,version=?4,updated_at=?5,deleted=?6,
                     base=?7,managed=?8 WHERE id=?1",
                    params![
                        id,
                        remote.kind,
                        body,
                        version.max(remote.version as i64),
                        now,
                        i64::from(remote.deleted),
                        remote_base,
                        i64::from(managed != 0 && !remote.deleted)
                    ],
                )?;
            } else {
                // Keep the local value but treat the remote value as the new common base, so the
                // next sync publishes the local choice instead of re-detecting the conflict.
                tx.execute(
                    "UPDATE records SET base=?2 WHERE id=?1",
                    params![id, remote_base],
                )?;
            }
            tx.execute("DELETE FROM conflicts WHERE id=?1", [&id])?;
            set_meta(&tx, "ui.state_token", &Uuid::new_v4().to_string())?;
            tx.commit()
        })
        .await
    }

    async fn with<T, F>(&self, work: F) -> Result<T, String>
    where
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let db = self.db.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let mut conn = db.blocking_lock();
            work(&mut conn).map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| error.to_string())?
    }
}
