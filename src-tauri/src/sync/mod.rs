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
use transport::{SftpRemote, Transport};

const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(10);
const RELEASE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);
const MAX_PASSPHRASE: usize = 1024;
const NEW_PASSPHRASE_MINIMUM: usize = 16;
const SHORT_PASSPHRASE: &str = "sync_new_passphrase_too_short";
const MISSING_ROTATION_CONTAINER: &str = "sync_rotation_container_missing";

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
    pub remote_path: String,
    pub device_id: String,
    pub passphrase_cached: bool,
    pub new_passphrase_minimum: usize,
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
#[derive(Clone, PartialEq, Eq)]
struct Endpoint {
    hostname: String,
    port: u16,
    user: String,
    // Scope the in-memory passphrase to the effective OpenSSH route as well as the alias.
    route: String,
}

async fn endpoint(alias: &str) -> Result<Endpoint, String> {
    crate::ssh_config::require_configured(alias)?;
    let command = crate::sftp::subsystem_command(alias, true).map_err(|e| e.to_string())?;
    let result = crate::ssh_runner::bounded(command, std::time::Duration::from_secs(15)).await?;
    if !result.status.success() { return Err("OpenSSH не смог прочитать конфигурацию".into()); }
    let text = std::str::from_utf8(&result.stdout).map_err(|e| e.to_string())?;
    let field = |key| text.lines().find_map(|line| line.strip_prefix(key));
    Ok(Endpoint {
        hostname: field("hostname ").filter(|s| !s.is_empty()).ok_or("Нет имени SSH-сервера")?.to_ascii_lowercase(),
        port: field("port ").and_then(|v| v.parse().ok()).ok_or("Укажите корректный порт")?,
        user: field("user ").ok_or("Укажите Username")?.to_owned(),
        route: model::stable_id("ssh-config", text),
    })
}
#[derive(Default)]
struct Secrets {
    generation: u64,
    cached: Option<(SyncConfig, Endpoint, Secret)>,
}
impl Secrets {
    fn get(&self, target: &SyncConfig, endpoint: &Endpoint) -> Option<Secret> {
        self.cached
            .as_ref()
            .filter(|(cfg, route, _)| cfg.same_target(target) && route == endpoint)
            .map(|(_, _, s)| s.clone())
    }
    fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.cached = None;
    }
    fn remember(&mut self, generation: u64, target: &SyncConfig, endpoint: &Endpoint, secret: Secret) {
        if generation == self.generation {
            self.cached = Some((target.clone(), endpoint.clone(), secret));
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
    }

    pub async fn drain(&self) {
        let _drained = self.slot.acquire().await;
    }

    fn document(&self) -> Result<tokio::sync::watch::Receiver<()>, String> {
        let stop = self.lifecycle.subscribe();
        if self.closing.load(Ordering::Acquire) {
            return Err("Приложение закрывается".into());
        }
        Ok(stop)
    }
    async fn status(&self, data: &LocalData) -> SyncStatus {
        let has_cache = self.secrets.lock().unwrap().cached.is_some();
        let cached = if has_cache {
            endpoint(&data.config.host).await.ok().is_some_and(|route|
                self.secrets.lock().unwrap().get(&data.config, &route).is_some())
        } else { false };
        status(data, cached)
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
fn current(stop: &tokio::sync::watch::Receiver<()>) -> Result<(), String> {
    if stop.has_changed().unwrap_or(true) {
        return Err("Операция прервана при смене страницы".into());
    }
    Ok(())
}

async fn network<T>(
    stop: &mut tokio::sync::watch::Receiver<()>,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    current(stop)?;
    // Wait with a clone so the caller still sees revocation after this returns.
    let mut cancellation = stop.clone();
    tokio::select! {
        biased;
        _ = cancellation.changed() => Err("Операция прервана при смене страницы".into()),
        result = tokio::time::timeout(std::time::Duration::from_secs(120), work) => {
            result.map_err(|_| "Истекло время операции SFTP")?
        }
    }
}

async fn release(work: impl Future<Output = Result<(), String>>) -> Result<(), String> {
    tokio::time::timeout(RELEASE_TIMEOUT, work)
        .await
        .map_err(|_| "Истекло время освобождения блокировки SFTP")?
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

fn validate_new_passphrase(passphrase: &str) -> Result<(), String> {
    if passphrase.chars().count() < NEW_PASSPHRASE_MINIMUM {
        return Err(SHORT_PASSPHRASE.into());
    }
    valid_passphrase(passphrase)
}

struct Passphrases {
    current: Secret,
    replacement: Option<Secret>,
}

impl Passphrases {
    fn new(current: Secret, replacement: Option<Zeroizing<String>>) -> Result<Self, String> {
        if let Some(new) = &replacement {
            validate_new_passphrase(new)?;
        }
        Ok(Self {
            current,
            replacement: replacement.map(Arc::new),
        })
    }

    fn after_success(&self) -> Secret {
        self.replacement.as_ref().unwrap_or(&self.current).clone()
    }
}

fn status(data: &LocalData, passphrase_cached: bool) -> SyncStatus {
    SyncStatus {
        state_token: data.state_token.clone(),
        enabled: data.config.enabled,
        configured: data.config.configured(),
        host: data.config.host.clone(),
        remote_path: data.config.remote_path.clone(),
        device_id: data.device_id.clone(),
        passphrase_cached,
        new_passphrase_minimum: NEW_PASSPHRASE_MINIMUM,
        last_success: data.last_success,
        last_revision: data.last_revision,
        last_error: data.last_error.clone(),
        conflicts: data.conflict_views(),
        state: data.state(),
    }
}

fn intent_key(config: &SyncConfig, endpoint: &Endpoint) -> Result<String, String> {
    let identity = serde_json::to_string(&(
        &config.host,
        &endpoint.hostname,
        endpoint.port,
        &endpoint.user,
        &config.remote_path,
    ))
    .map_err(|e| e.to_string())?;
    Ok(format!(
        "sync.lock.v2.{}",
        model::stable_id("target", &identity)
    ))
}

async fn execute(
    store: &Store,
    remote: &mut Transport,
    endpoint: &Endpoint,
    mut data: LocalData,
    input: LocalStateInput,
    passphrases: Passphrases,
    now: i64,
    stop: &mut tokio::sync::watch::Receiver<()>,
) -> Result<SyncOutcome, String> {
    if !data.config.enabled {
        return Err("Синхронизация отключена".into());
    }
    data.config.validate()?;
    if passphrases.replacement.is_none() {
        import_local(&mut data.records, input, now)?;
    }

    let path = data.config.remote_path.clone();
    let target = serde_json::to_string(&(
        &data.config.host,
        endpoint.port,
        &endpoint.user,
        &path,
    ))
    .map_err(|e| e.to_string())?;
    let legacy = format!("sync.lock.{}", model::stable_id("target", &target));
    if let Some(old) = store.lock_intent(legacy.clone()).await? {
        // Old keys lack HostName. Absence on this server proves nothing about the old target.
        if network(stop, remote.owns_recovery(&path, &old)).await? {
            network(stop, remote.recover_lock(&path, &old)).await?;
            store.set_lock_intent(legacy, None).await?;
        }
    }
    let intent = intent_key(&data.config, endpoint)?;
    if let Some(old) = store.lock_intent(intent.clone()).await? {
        network(stop, remote.recover_lock(&path, &old)).await?;
    }
    let token = Uuid::new_v4().to_string();
    store
        .set_lock_intent(intent.clone(), Some(token.clone()))
        .await?;
    // If acquisition is interrupted, only the persisted token can prove what
    // happened. On an acknowledged acquire the worker owns release regardless
    // of cancellation, clearing the intent only after positive confirmation.
    network(stop, remote.acquire_lock(&path, &token, LOCK_WAIT)).await?;
    let result = run(store, remote, data, passphrases, now, &path, &token, stop).await;
    release(remote.release_lock(&path, &token)).await?;
    #[cfg(test)]
    crate::astra_fault::check("intent").map_err(|e| e.to_string())?;
    store.set_lock_intent(intent, None).await?;
    current(stop)?;
    result
}

async fn run(
    store: &Store,
    remote: &mut Transport,
    mut data: LocalData,
    passphrases: Passphrases,
    now: i64,
    path: &str,
    token: &str,
    stop: &mut tokio::sync::watch::Receiver<()>,
) -> Result<SyncOutcome, String> {
    let bytes = network(stop, remote.read(path)).await?;
    let remote_payload = match bytes {
        Some(bytes) => {
            let key = passphrases.current.clone();
            Some(
                tokio::task::spawn_blocking(move || crypto::open(key.as_bytes(), &bytes))
                    .await
                    .map_err(|e| e.to_string())??,
            )
        }
        None => None,
    };
    if let Some(replacement) = passphrases.replacement {
        let payload = remote_payload.ok_or(MISSING_ROTATION_CONTAINER)?;
        publish_payload(remote, path, token, payload, replacement, stop).await?;
        return Ok(SyncOutcome {
            published: true,
            status: status(&data, true),
        });
    }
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
    if merged.records.len().max(merged.output.len()) > model::MAX_RECORDS {
        return Err("sync_record_limit".into());
    }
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
        if remote_payload.is_none() {
            validate_new_passphrase(&passphrases.current)?;
        }
        let payload = Payload::new(
            revision.expect("published revision"),
            now,
            &data.device_id,
            output.values().cloned(),
        );
        publish_payload(remote, path, token, payload, passphrases.current, stop).await?;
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

    current(stop)?;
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

async fn publish_payload(
    remote: &mut Transport,
    path: &str,
    token: &str,
    payload: Payload,
    passphrase: Secret,
    stop: &mut tokio::sync::watch::Receiver<()>,
) -> Result<(), String> {
    let container =
        tokio::task::spawn_blocking(move || crypto::seal(passphrase.as_bytes(), &payload))
            .await
            .map_err(|e| e.to_string())??;
    network(stop, remote.write_atomic(path, token, &container)).await
}

async fn connect(config: &SyncConfig) -> Result<SftpRemote, String> {
    SftpRemote::connect(&config.host).await
}

#[tauri::command]
pub async fn sync_status(
    service: State<'_, Service>,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<SyncStatus, String> {
    lock.guard(std::time::Instant::now())?;
    let stop = service.document()?;
    let data = service.store()?.load().await?;
    current(&stop)?;
    Ok(service.status(&data).await)
}

#[tauri::command]
pub async fn sync_save_config(
    service: State<'_, Service>,
    config: SyncConfig,
    expected: SyncConfig,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<SyncStatus, String> {
    lock.guard(std::time::Instant::now())?;
    let stop = service.document()?;
    let mut config = config;
    config.host = config.host.trim().to_owned();
    config.remote_path = config.remote_path.trim().to_owned();
    if config.enabled {
        config.validate()?;
        let _access = crate::backup::transaction::access()?;
        crate::ssh_config::require_configured(&config.host)?;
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
    current(&stop)?;
    store.save_settings(config).await?;
    let data = store.load().await?;
    current(&stop)?;
    Ok(service.status(&data).await)
}

#[tauri::command]
pub async fn sync_forget_passphrase(
    service: State<'_, Service>,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<(), String> {
    lock.guard(std::time::Instant::now())?;
    service.document()?;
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
    config.remote_path = config.remote_path.trim().to_owned();
    config.validate()?;
    let mut stop = service.document()?;
    let _operation = service.operation()?;
    let _access = crate::backup::transaction::access()?;
    let mut transport = Transport::Sftp(network(&mut stop, connect(&config)).await?);
    let info = network(&mut stop, transport.test(&config.remote_path)).await;
    let _ = transport.close().await;
    current(&stop)?;
    let info = info?;
    Ok(TestResult {
        container_exists: info.container_size.is_some(),
        container_size: info.container_size,
    })
}

struct Admission {
    generation: u64,
    stop: tokio::sync::watch::Receiver<()>,
}
impl Service {
    fn admit(&self, lock: &crate::applock::AppLock) -> Result<Admission, String> {
        lock.with_unlocked(|| {
            Ok(Admission {
                stop: self.document()?,
                generation: self.secrets.lock().unwrap().generation,
            })
        })
    }
}

#[tauri::command]
pub async fn sync_now(
    app: tauri::AppHandle,
    service: State<'_, Service>,
    local: LocalStateInput,
    passphrase: Option<String>,
    new_passphrase: Option<String>,
    config: SyncConfig,
    state_token: Option<String>,
    lock: State<'_, crate::applock::AppLock>,
) -> Result<SyncOutcome, String> {
    let admission = service.admit(&lock)?;
    // The operation owns its permit, transport, and release even if the IPC
    // receiver is destroyed. Shutdown waits for that permit or relies on intent.
    tauri::async_runtime::spawn(async move {
        use tauri::Manager;
        let _access = crate::backup::transaction::access()?;
        sync_now_in(
            &app.state::<Service>(),
            local,
            passphrase.map(Zeroizing::new),
            new_passphrase.map(Zeroizing::new),
            config,
            state_token,
            admission,
            #[cfg(test)]
            None,
        )
        .await
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn sync_now_in(
    service: &Service,
    local: LocalStateInput,
    supplied: Option<Zeroizing<String>>,
    replacement: Option<Zeroizing<String>>,
    config: SyncConfig,
    state_token: Option<String>,
    admission: Admission,
    #[cfg(test)] adapter: Option<(Endpoint, Transport)>,
) -> Result<SyncOutcome, String> {
    let mut stop = admission.stop;
    current(&stop)?;
    let _operation = service.operation()?;
    let store = service.store()?;
    let generation = admission.generation;
    let data = store.load().await?;
    check_view(&data, &config, &state_token)?;
    if !data.config.enabled {
        return Err("Синхронизация отключена".into());
    }
    #[cfg(not(test))]
    let route = network(&mut stop, endpoint(&config.host)).await?;
    #[cfg(test)]
    let route = match &adapter {
        Some((ep, _)) => ep.clone(),
        None => network(&mut stop, endpoint(&config.host)).await?,
    };
    let secret = {
        let cache = service.secrets.lock().unwrap();
        let secret = match supplied {
            Some(s) if !s.is_empty() => {
                valid_passphrase(&s)?;
                Arc::new(s)
            }
            _ => cache
                .get(&config, &route)
                .ok_or("Введите парольную фразу шифрования")?,
        };
        secret
    };
    let passphrases = Passphrases::new(secret, replacement)?;
    let cached = passphrases.after_success();
    let connection = async {
        #[cfg(test)]
        if let Some((_, remote)) = adapter {
            return Ok(remote);
        }
        network(&mut stop, connect(&config))
            .await
            .map(Transport::Sftp)
    }
    .await;
    let mut remote = match connection {
        Ok(remote) => remote,
        Err(error) => {
            current(&stop)?;
            let _ = store
                .save_error("Не удалось подключиться к SFTP-серверу".into())
                .await;
            return Err(error);
        }
    };
    // A lost write or release reply may mean the server has already rotated.
    // Invalidate before the first possible publish, even if the worker is cancelled.
    if passphrases.replacement.is_some() {
        let mut cache = service.secrets.lock().unwrap();
        if cache.generation == generation {
            cache.cached = None;
        }
    }
    let result = execute(
        store,
        &mut remote,
        &route,
        data,
        local,
        passphrases,
        now(),
        &mut stop,
    )
    .await;
    let _ = remote.close().await;
    current(&stop)?;
    match result {
        Ok(mut outcome) => {
            let mut cache = service.secrets.lock().unwrap();
            cache.remember(generation, &config, &route, cached);
            outcome.status.passphrase_cached = cache.get(&config, &route).is_some();
            Ok(outcome)
        }
        Err(error)
            if matches!(
                error.as_str(),
                SHORT_PASSPHRASE | MISSING_ROTATION_CONTAINER
            ) =>
        {
            Err(error)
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
    let stop = service.document()?;
    let store = service.store()?;
    let _operation = service.operation()?;
    let before = store.load().await?;
    check_view(&before, &config, &state_token)?;
    if !config.enabled {
        return Err("Синхронизация отключена".into());
    }
    current(&stop)?;
    store.resolve(id, use_remote, now()).await?;
    let data = store.load().await?;
    current(&stop)?;
    Ok(service.status(&data).await)
}

#[cfg(test)]
mod tests;
