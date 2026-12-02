pub(crate) mod crypto;
pub(crate) mod model;
mod store;
mod transport;

use serde::Serialize;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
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
    pub state_token: Option<String>,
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

type Secret = Arc<Zeroizing<String>>;
#[derive(Default)]
struct Secrets {
    generation: u64,
    cached: Option<(SyncConfig, Secret)>,
}
impl Secrets {
    fn get(&self, target: &SyncConfig) -> Option<Secret> {
        self.cached
            .as_ref()
            .filter(|(cfg, _)| cfg.same_target(target))
            .map(|(_, s)| s.clone())
    }
    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cached = None;
    }
    fn remember(&mut self, generation: u64, target: &SyncConfig, secret: Secret) {
        if generation == self.generation {
            self.cached = Some((target.clone(), secret));
        }
    }
}
pub struct Service {
    store: Result<Store, String>,
    secrets: Mutex<Secrets>,
    slot: tokio::sync::Semaphore,
    closing: AtomicBool,
    lifecycle: tokio::sync::watch::Sender<()>,
}
impl Service {
    pub fn at(dir: Result<std::path::PathBuf, String>) -> Self {
        Self {
            store: dir.and_then(|dir| Store::open(&dir)),
            secrets: Mutex::default(),
            slot: tokio::sync::Semaphore::new(1),
            closing: AtomicBool::new(false),
            lifecycle: tokio::sync::watch::channel(()).0,
        }
    }
    fn store(&self) -> Result<&Store, String> {
        self.store.as_ref().map_err(Clone::clone)
    }
    fn operation(
        &self,
    ) -> Result<
        (
            tokio::sync::SemaphorePermit<'_>,
            nix::fcntl::Flock<std::fs::File>,
        ),
        String,
    > {
        let permit = self
            .slot
            .try_acquire()
            .map_err(|_| "Операция синхронизации уже выполняется")?;
        if self.closing.load(Ordering::Acquire) {
            return Err("Приложение закрывается".into());
        }
        Ok((permit, self.store()?.operation()?))
    }
    fn clear_passphrase(&self) {
        self.secrets.lock().unwrap().clear();
    }
    /// Drops cached credentials without cancelling a sync already in flight.
    pub fn clear_cached_secret(&self) {
        self.clear_passphrase();
    }
    pub fn invalidate(&self, close: bool) {
        if close {
            self.closing.store(true, Ordering::Release);
        }
        self.clear_passphrase();
        self.lifecycle.send_replace(());
        if close {
            tauri::async_runtime::block_on(async {
                let _drained = self.slot.acquire().await;
            });
        }
    }
    fn status(&self, data: &LocalData) -> SyncStatus {
        status(
            data,
            self.secrets.lock().unwrap().get(&data.config).is_some(),
        )
    }
}
fn check_view(data: &LocalData, config: &SyncConfig, token: &Option<String>) -> Result<(), String> {
    if &data.config != config || &data.state_token != token {
        return Err(
            "Данные синхронизации изменились. Обновите состояние и повторите действие.".into(),
        );
    }
    Ok(())
}
async fn network<T>(
    stop: &mut tokio::sync::watch::Receiver<()>,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    use futures_util::future::{Either, select};
    match select(
        Box::pin(stop.changed()),
        Box::pin(tokio::time::timeout(
            std::time::Duration::from_secs(120),
            work,
        )),
    )
    .await
    {
        Either::Left(_) => Err("Операция прервана при закрытии окна".into()),
        Either::Right((result, _)) => result.map_err(|_| "Истекло время операции SFTP")?,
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
        state_token: data.state_token.clone(),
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
    passphrase: Secret,
    now: i64,
    stop: &mut tokio::sync::watch::Receiver<()>,
) -> Result<SyncOutcome, String> {
    if !data.config.enabled {
        return Err("Синхронизация отключена".into());
    }
    data.config.validate()?;
    import_local(&mut data.records, input, now)?;

    let path = data.config.remote_path.clone();
    let target = serde_json::to_string(&(
        &data.config.host,
        data.config.port,
        &data.config.username,
        &path,
    ))
    .map_err(|e| e.to_string())?;
    let intent = format!("sync.lock.{}", model::stable_id("target", &target));
    if let Some(old) = store.lock_intent(intent.clone()).await? {
        remote.recover_lock(&path, &old).await?;
    }
    let token = Uuid::new_v4().to_string();
    store
        .set_lock_intent(intent.clone(), Some(token.clone()))
        .await?;
    remote.acquire_lock(&path, &token, LOCK_WAIT).await?;
    let result = run(store, remote, data, passphrase, now, &path, stop).await;
    let released = remote.release_lock(&path, &token).await;
    released?;
    store.set_lock_intent(intent, None).await?;
    let outcome = result?;
    Ok(outcome)
}

async fn run(
    store: &Store,
    remote: &mut Transport,
    mut data: LocalData,
    passphrase: Secret,
    now: i64,
    path: &str,
    stop: &mut tokio::sync::watch::Receiver<()>,
) -> Result<SyncOutcome, String> {
    let bytes = network(stop, remote.read(path)).await?;
    let remote_payload = match bytes {
        Some(bytes) => {
            let key = passphrase.clone();
            Some(
                tokio::task::spawn_blocking(move || crypto::open(key.as_bytes(), &bytes))
                    .await
                    .map_err(|e| e.to_string())??,
            )
        }
        None => None,
    };
    // A restore can replay a valid AEAD ciphertext. Divergent values must be
    // resolved explicitly even if the local record still equals its previous base.
    if remote_payload
        .as_ref()
        .is_some_and(|p| data.last_revision.is_some_and(|v| v > p.revision))
    {
        for local in data.records.values_mut() {
            local.base = None;
        }
    }
    if let Some(payload) = &remote_payload {
        if payload.records.iter().any(|r| {
            data.records
                .get(&r.id)
                .is_some_and(|l| l.record.kind != r.kind)
        }) {
            return Err("Тип записи изменился для существующего идентификатора".into());
        }
    }
    let merged = merge(&data.records, remote_payload.as_ref(), now);
    let mut records = merged.records;
    let mut conflicts = merged.conflicts;
    let output = merged.output;
    let published = merged.publish;
    let revision = if published {
        Some(
            data.last_revision
                .unwrap_or(0)
                .max(merged.revision - 1)
                .checked_add(1)
                .ok_or("Исчерпан номер ревизии")?,
        )
    } else {
        remote_payload.as_ref().map(|payload| payload.revision)
    };

    if published {
        let payload = Payload::new(
            revision.expect("published revision"),
            now,
            &data.device_id,
            output.values().cloned(),
        );
        let container =
            tokio::task::spawn_blocking(move || crypto::seal(passphrase.as_bytes(), &payload))
                .await
                .map_err(|e| e.to_string())??;
        network(stop, remote.write_atomic(path, &container)).await?;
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
    data.state_token = Some(Uuid::new_v4().to_string());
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
pub async fn sync_status(
    service: State<'_, Service>,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<SyncStatus, String> {
    lock.guard(std::time::Instant::now())?;
    let data = service.store()?.load().await?;
    Ok(service.status(&data))
}

#[tauri::command]
pub async fn sync_save_config(
    service: State<'_, Service>,
    config: SyncConfig,
    expected: SyncConfig,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<SyncStatus, String> {
    lock.guard(std::time::Instant::now())?;
    let mut config = config;
    config.host = config.host.trim().to_owned();
    config.username = config.username.trim().to_owned();
    config.remote_path = config.remote_path.trim().to_owned();
    if config.enabled {
        config.validate()?;
    }
    let store = service.store()?;
    let _operation = service.operation()?;
    let previous = store.load().await?.config;
    if previous != expected {
        return Err("Настройки изменились в другом окне".into());
    }
    if !config.enabled || !previous.same_target(&config) {
        service.clear_passphrase();
    }
    store.save_settings(config).await?;
    let data = store.load().await?;
    Ok(service.status(&data))
}

#[tauri::command]
pub async fn sync_forget_passphrase(
    service: State<'_, Service>,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<(), String> {
    lock.guard(std::time::Instant::now())?;
    service.clear_passphrase();
    Ok(())
}

#[tauri::command]
pub async fn sync_test_connection(
    service: State<'_, Service>,
    config: SyncConfig,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<TestResult, String> {
    lock.guard(std::time::Instant::now())?;
    let mut config = config;
    config.host = config.host.trim().to_owned();
    config.username = config.username.trim().to_owned();
    config.remote_path = config.remote_path.trim().to_owned();
    config.validate()?;
    let mut stop = service.lifecycle.subscribe();
    let _operation = service.operation()?;
    let mut transport = Transport::Sftp(connect(&config).await?);
    let info = network(&mut stop, transport.test(&config.remote_path)).await;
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
    config: SyncConfig,
    state_token: Option<String>,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<SyncOutcome, String> {
    lock.guard(std::time::Instant::now())?;
    let supplied = passphrase.map(Zeroizing::new);
    let mut stop = service.lifecycle.subscribe();
    let _operation = service.operation()?;
    let store = service.store()?;
    let generation = service.secrets.lock().unwrap().generation;
    let data = store.load().await?;
    check_view(&data, &config, &state_token)?;
    if !data.config.enabled {
        return Err("Синхронизация отключена".into());
    }
    let secret = {
        let cache = service.secrets.lock().unwrap();
        let secret = match supplied {
            Some(s) if !s.is_empty() => {
                valid_passphrase(&s)?;
                Arc::new(s)
            }
            _ => cache
                .get(&config)
                .ok_or("Введите парольную фразу шифрования")?,
        };
        secret
    };
    let mut remote = match connect(&config).await {
        Ok(remote) => Transport::Sftp(remote),
        Err(error) => {
            let _ = store
                .save_error("Не удалось подключиться к SFTP-серверу".into())
                .await;
            return Err(error);
        }
    };
    let result = execute(
        store,
        &mut remote,
        data,
        local,
        secret.clone(),
        now(),
        &mut stop,
    )
    .await;
    let _ = remote.close().await;
    match result {
        Ok(mut outcome) => {
            let mut cache = service.secrets.lock().unwrap();
            cache.remember(generation, &config, secret);
            outcome.status.passphrase_cached = cache.get(&config).is_some();
            Ok(outcome)
        }
        Err(error) => {
            let _ = store
                .save_error(
                    "Обмен не завершён. Проверьте подключение, контейнер и блокировку.".into(),
                )
                .await;
            Err(error)
        }
    }
}

#[tauri::command]
pub async fn sync_resolve_conflict(
    service: State<'_, Service>,
    id: String,
    use_remote: bool,
    config: SyncConfig,
    state_token: Option<String>,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<SyncStatus, String> {
    lock.guard(std::time::Instant::now())?;
    let store = service.store()?;
    let _operation = service.operation()?;
    let before = store.load().await?;
    check_view(&before, &config, &state_token)?;
    if !config.enabled {
        return Err("Синхронизация отключена".into());
    }
    store.resolve(id, use_remote, now()).await?;
    let data = store.load().await?;
    Ok(service.status(&data))
}

#[cfg(test)]
mod tests;
