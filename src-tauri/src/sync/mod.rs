mod crypto;
pub(crate) mod model;
mod store;
mod transport;

use serde::Serialize;
use std::{
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::State;
use uuid::Uuid;
use zeroize::Zeroizing;

use model::{ConflictView, LocalStateInput, Payload, SyncedState, canonical, import_local, merge};
use store::{LocalData, Store, SyncConfig};
use transport::{RemoteConfig, SftpRemote, Transport};

const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
const MAX_PASSPHRASE: usize = 1024;

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Debug, Serialize)]
pub struct SyncStatus {
    pub enabled: bool,
    pub configured: bool,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub remote_path: String,
    pub device_id: String,
    pub passphrase_cached: bool,
    pub last_success: Option<i64>,
    pub last_revision: Option<u64>,
    pub last_error: Option<String>,
    pub conflicts: Vec<ConflictView>,
    pub state: SyncedState,
}

#[derive(Debug, Serialize)]
pub struct SyncOutcome {
    pub published: bool,
    pub status: SyncStatus,
}

#[derive(Debug, Serialize)]
pub struct TestResult {
    pub container_size: Option<u64>,
    pub container_exists: bool,
}

pub struct Service {
    store: Result<Store, String>,
    passphrase: Mutex<Option<Zeroizing<String>>>,
}

impl Service {
    pub fn at(dir: Result<std::path::PathBuf, String>) -> Self {
        Self {
            store: dir.and_then(|dir| Store::open(&dir)),
            passphrase: Mutex::new(None),
        }
    }

    fn store(&self) -> Result<&Store, String> {
        self.store.as_ref().map_err(Clone::clone)
    }

    fn cache_passphrase(&self, passphrase: &str) {
        *self.passphrase.lock().expect("passphrase lock") =
            Some(Zeroizing::new(passphrase.to_owned()));
    }

    pub(crate) fn clear_passphrase(&self) {
        *self.passphrase.lock().expect("passphrase lock") = None;
    }

    fn passphrase(&self) -> Option<Zeroizing<String>> {
        self.passphrase.lock().expect("passphrase lock").clone()
    }
}

fn valid_passphrase(passphrase: &str) -> Result<(), String> {
    if passphrase.is_empty() {
        return Err("Введите парольную фразу шифрования".into());
    }
    if passphrase.len() > MAX_PASSPHRASE {
        return Err("Парольная фраза слишком длинная".into());
    }
    Ok(())
}

fn status(data: &LocalData, passphrase_cached: bool) -> SyncStatus {
    SyncStatus {
        enabled: data.config.enabled,
        configured: data.config.configured(),
        host: data.config.host.clone(),
        port: data.config.port,
        username: data.config.username.clone(),
        remote_path: data.config.remote_path.clone(),
        device_id: data.device_id.clone(),
        passphrase_cached,
        last_success: data.last_success,
        last_revision: data.last_revision,
        last_error: data.last_error.clone(),
        conflicts: data.conflict_views(),
        state: data.state(),
    }
}

async fn execute(
    store: &Store,
    remote: &mut Transport,
    mut data: LocalData,
    input: LocalStateInput,
    passphrase: &str,
    now: i64,
) -> Result<SyncOutcome, String> {
    if !data.config.enabled {
        return Err("Синхронизация отключена".into());
    }
    data.config.validate()?;
    import_local(&mut data.records, input, now)?;

    let path = data.config.remote_path.clone();
    let token = Uuid::new_v4().to_string();
    remote.acquire_lock(&path, &token, LOCK_WAIT).await?;
    let result = run(store, remote, data, passphrase, now, &path).await;
    remote.release_lock(&path, &token).await;
    result
}

async fn run(
    store: &Store,
    remote: &mut Transport,
    mut data: LocalData,
    passphrase: &str,
    now: i64,
    path: &str,
) -> Result<SyncOutcome, String> {
    let bytes = remote.read(path).await?;
    let remote_payload = match bytes {
        Some(bytes) => Some(crypto::open(passphrase.as_bytes(), &bytes)?),
        None => None,
    };
    let merged = merge(&data.records, remote_payload.as_ref(), now);
    let mut records = merged.records;
    let mut conflicts = merged.conflicts;
    let output = merged.output;
    let published = merged.publish;
    let revision = if published {
        Some(merged.revision)
    } else {
        remote_payload.as_ref().map(|payload| payload.revision)
    };

    if published {
        let payload = Payload::new(
            merged.revision,
            now,
            &data.device_id,
            output.values().cloned(),
        );
        let container = crypto::seal(passphrase.as_bytes(), &payload)?;
        remote.write_atomic(path, &container).await?;
        // The common base advances only after the server accepted the new container.
        // Conflicting records keep their old base until the user makes an explicit choice.
        for (id, record) in &output {
            if conflicts.contains_key(id) {
                continue;
            }
            if let Some(local) = records.get_mut(id) {
                local.base = Some(canonical(record));
            }
        }
    }

    data.records = records;
    data.conflicts = std::mem::take(&mut conflicts);
    data.last_success = Some(now);
    data.last_revision = revision;
    data.last_error = None;
    store.save_merge(data.clone(), revision, now).await?;
    Ok(SyncOutcome {
        published,
        status: status(&data, true),
    })
}

async fn connect(config: &SyncConfig) -> Result<SftpRemote, String> {
    SftpRemote::connect(&RemoteConfig {
        host: &config.host,
        port: config.port,
        user: &config.username,
    })
    .await
}

#[tauri::command]
pub async fn sync_status(service: State<'_, Service>) -> Result<SyncStatus, String> {
    let data = service.store()?.load().await?;
    let cached = service.passphrase().is_some();
    Ok(status(&data, cached))
}

#[tauri::command]
pub async fn sync_save_config(
    service: State<'_, Service>,
    config: SyncConfig,
) -> Result<SyncStatus, String> {
    let mut config = config;
    config.host = config.host.trim().to_owned();
    config.username = config.username.trim().to_owned();
    config.remote_path = config.remote_path.trim().to_owned();
    if config.enabled {
        config.validate()?;
    }
    let store = service.store()?;
    store.save_settings(config).await?;
    let data = store.load().await?;
    let cached = service.passphrase().is_some();
    Ok(status(&data, cached))
}

#[tauri::command]
pub async fn sync_forget_passphrase(service: State<'_, Service>) -> Result<(), String> {
    service.clear_passphrase();
    Ok(())
}

#[tauri::command]
pub async fn sync_test_connection(config: SyncConfig) -> Result<TestResult, String> {
    let mut config = config;
    config.host = config.host.trim().to_owned();
    config.username = config.username.trim().to_owned();
    config.remote_path = config.remote_path.trim().to_owned();
    config.validate()?;
    let mut transport = Transport::Sftp(connect(&config).await?);
    let info = transport.test(&config.remote_path).await;
    let _ = transport.close().await;
    let info = info?;
    Ok(TestResult {
        container_exists: info.container_size.is_some(),
        container_size: info.container_size,
    })
}

#[tauri::command]
pub async fn sync_now(
    service: State<'_, Service>,
    local: LocalStateInput,
    passphrase: Option<String>,
) -> Result<SyncOutcome, String> {
    let (passphrase, fresh) = match passphrase.filter(|value| !value.is_empty()) {
        Some(passphrase) => {
            valid_passphrase(&passphrase)?;
            (
                Zeroizing::new(passphrase.clone()),
                Some(Zeroizing::new(passphrase)),
            )
        }
        None => (
            service
                .passphrase()
                .ok_or_else(|| "Введите парольную фразу шифрования".to_string())?,
            None,
        ),
    };
    let store = service.store()?;
    let data = store.load().await?;
    if !data.config.enabled {
        return Err("Синхронизация отключена".into());
    }
    let config = data.config.clone();
    let mut remote = match connect(&config).await {
        Ok(remote) => Transport::Sftp(remote),
        Err(error) => {
            let _ = store.save_error(error.clone()).await;
            return Err(error);
        }
    };
    let result = execute(store, &mut remote, data, local, &passphrase, now()).await;
    let _ = remote.close().await;
    match result {
        Ok(outcome) => {
            if let Some(fresh) = fresh {
                service.cache_passphrase(fresh.as_str());
            }
            Ok(outcome)
        }
        Err(error) => {
            let _ = store.save_error(error.clone()).await;
            Err(error)
        }
    }
}

#[tauri::command]
pub async fn sync_resolve_conflict(
    service: State<'_, Service>,
    id: String,
    use_remote: bool,
) -> Result<SyncStatus, String> {
    let store = service.store()?;
    store.resolve(id, use_remote, now()).await?;
    let data = store.load().await?;
    let cached = service.passphrase().is_some();
    Ok(status(&data, cached))
}

#[cfg(test)]
mod tests;
