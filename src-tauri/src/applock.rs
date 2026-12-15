use argon2::{Algorithm, Argon2, Block, Params, Version};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter, Manager, State};
use zeroize::Zeroizing;

const SERVICE: &str = "com.dimadr.sshmanager.applock";
const ACCOUNT: &str = "pin";
const RECORD_VERSION: u8 = 1;
const SALT: usize = 16;
const KEY: usize = 32;
const M_COST: u32 = 64 * 1024;
const T_COST: u32 = 3;
const P_COST: u32 = 1;
const MIN_TIMEOUT: u64 = 60;
const MAX_TIMEOUT: u64 = 30 * 60;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Record {
    version: u8,
    salt: String,
    verifier: String,
    timeout_secs: u64,
    biometric: bool,
    #[serde(default)]
    failures: u32,
    #[serde(default)]
    retry_until_ms: u64,
}

#[derive(Clone, Serialize)]
pub struct LockStatus {
    configured: bool,
    locked: bool,
    lock_epoch: u64,
    timeout_secs: u64,
    biometric: bool,
    biometric_available: bool,
    retry_after_secs: u64,
    error: Option<String>,
}

trait RecordStore: Send + Sync {
    fn load(&self) -> Result<Option<Record>, String>;
    fn create(&self, record: &Record) -> Result<(), String>;
    fn save(&self, record: &Record) -> Result<(), String>;
    fn delete(&self) -> Result<(), String>;
}

#[cfg(target_os = "macos")]
struct PlatformStore;

#[cfg(target_os = "macos")]
impl RecordStore for PlatformStore {
    fn load(&self) -> Result<Option<Record>, String> {
        use security_framework::passwords::{PasswordOptions, generic_password};
        match generic_password(PasswordOptions::new_generic_password(SERVICE, ACCOUNT)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| "Данные App Lock в Keychain повреждены".to_string()),
            Err(error) if error.code() == -25300 => Ok(None),
            Err(error) => Err(format!("Keychain недоступен: {error}")),
        }
    }

    fn create(&self, record: &Record) -> Result<(), String> {
        use security_framework::os::macos::keychain::SecKeychain;
        let bytes = serde_json::to_vec(record).map_err(|_| "Не удалось подготовить данные PIN")?;
        // Initial setup must never replace a record, even if it appeared after load().
        SecKeychain::default()
            .and_then(|keychain| keychain.add_generic_password(SERVICE, ACCOUNT, &bytes))
            .map_err(|error| format!("Не удалось сохранить PIN в Keychain: {error}"))
    }

    fn save(&self, record: &Record) -> Result<(), String> {
        let bytes = serde_json::to_vec(record).map_err(|_| "Не удалось подготовить данные PIN")?;
        security_framework::passwords::set_generic_password(SERVICE, ACCOUNT, &bytes)
            .map_err(|error| format!("Не удалось сохранить PIN в Keychain: {error}"))
    }

    fn delete(&self) -> Result<(), String> {
        match security_framework::passwords::delete_generic_password(SERVICE, ACCOUNT) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == -25300 => Ok(()),
            Err(error) => Err(format!("Не удалось удалить PIN из Keychain: {error}")),
        }
    }
}

#[cfg(windows)]
struct PlatformStore;

#[cfg(windows)]
const CREDENTIAL_TARGET: &str = "com.dimadr.sshmanager.applock/pin";

#[cfg(windows)]
impl RecordStore for PlatformStore {
    fn load(&self) -> Result<Option<Record>, String> {
        let Some(bytes) = crate::platform::windows::credentials::load(CREDENTIAL_TARGET)? else {
            return Ok(None);
        };
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| "Данные App Lock в Credential Manager повреждены".to_string())
    }

    fn create(&self, record: &Record) -> Result<(), String> {
        if self.load()?.is_some() {
            return Err("PIN уже настроен".to_string());
        }
        let bytes = serde_json::to_vec(record).map_err(|_| "Не удалось подготовить данные PIN")?;
        crate::platform::windows::credentials::store(CREDENTIAL_TARGET, &bytes)
    }

    fn save(&self, record: &Record) -> Result<(), String> {
        let bytes = serde_json::to_vec(record).map_err(|_| "Не удалось подготовить данные PIN")?;
        crate::platform::windows::credentials::store(CREDENTIAL_TARGET, &bytes)
    }

    fn delete(&self) -> Result<(), String> {
        crate::platform::windows::credentials::delete(CREDENTIAL_TARGET)
    }
}

#[cfg(all(not(target_os = "macos"), not(windows)))]
struct PlatformStore;

#[cfg(all(not(target_os = "macos"), not(windows)))]
impl RecordStore for PlatformStore {
    fn load(&self) -> Result<Option<Record>, String> {
        Ok(None)
    }
    fn create(&self, record: &Record) -> Result<(), String> {
        self.save(record)
    }
    fn save(&self, _: &Record) -> Result<(), String> {
        Err("App Lock пока поддерживается только на macOS и Windows".into())
    }
    fn delete(&self) -> Result<(), String> {
        Ok(())
    }
}

/// A biometric implementation is kept behind a small interface so another
/// platform can provide its native prompt without changing the lock state.
trait Biometric: Send + Sync {
    fn available(&self) -> bool;
    fn authenticate(&self, reason: &str) -> Result<(), String>;
}

#[cfg(target_os = "macos")]
struct PlatformBiometric;

#[cfg(target_os = "macos")]
impl Biometric for PlatformBiometric {
    fn available(&self) -> bool {
        use objc2_local_authentication::{LAContext, LAPolicy};
        // SAFETY: LAContext is created and used on this thread only.
        unsafe {
            LAContext::new()
                .canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthenticationWithBiometrics)
                .is_ok()
        }
    }

    fn authenticate(&self, reason: &str) -> Result<(), String> {
        use block2::RcBlock;
        use objc2::runtime::Bool;
        use objc2_foundation::{NSError, NSString};
        use objc2_local_authentication::{LAContext, LAPolicy};
        use std::sync::mpsc;

        let (sender, receiver) = mpsc::channel();
        // SAFETY: the context and block outlive the evaluation, and the reply
        // is sent through a bounded channel that is consumed before returning.
        unsafe {
            let context = LAContext::new();
            context
                .canEvaluatePolicy_error(LAPolicy::DeviceOwnerAuthenticationWithBiometrics)
                .map_err(|error| format!("Touch ID недоступен: {error}"))?;
            let reason = NSString::from_str(reason);
            let block = RcBlock::new(move |success: Bool, error: *mut NSError| {
                let message = if success.as_bool() {
                    None
                } else if error.is_null() {
                    Some("Аутентификация отменена".to_string())
                } else {
                    Some((*error).localizedDescription().to_string())
                };
                let _ = sender.send((success.as_bool(), message));
            });
            context.evaluatePolicy_localizedReason_reply(
                LAPolicy::DeviceOwnerAuthenticationWithBiometrics,
                &reason,
                &block,
            );
            let (success, message) = receiver
                .recv_timeout(Duration::from_secs(120))
                .map_err(|_| "Истекло время ожидания Touch ID".to_string())?;
            if success {
                Ok(())
            } else {
                Err(message.unwrap_or_else(|| "Touch ID не подтверждён".into()))
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
struct PlatformBiometric;

#[cfg(not(target_os = "macos"))]
impl Biometric for PlatformBiometric {
    fn available(&self) -> bool {
        false
    }
    fn authenticate(&self, _: &str) -> Result<(), String> {
        Err("Биометрия пока недоступна на этой платформе".into())
    }
}

// Ok(None) is a successful lookup with no item. Err means credentials are unknown.
type Credentials = Result<Option<Record>, String>;

fn load_credentials(store: &dyn RecordStore) -> Credentials {
    let record = store.load()?;
    if let Some(record) = &record {
        if record.version != RECORD_VERSION {
            return Err("Неподдерживаемая версия данных App Lock".into());
        }
        if !unhex(&record.salt).is_ok_and(|bytes| bytes.len() == SALT)
            || !unhex(&record.verifier).is_ok_and(|bytes| bytes.len() == KEY)
            || valid_timeout(record.timeout_secs).is_err()
        {
            return Err("Данные App Lock в Keychain повреждены".into());
        }
    }
    Ok(record)
}

struct Inner {
    credentials: Credentials,
    locked: bool,
    lock_epoch: u64,
    last_activity: Instant,
    retry_after: Option<Instant>,
    biometric_available: bool,
}

impl Inner {
    fn status(&self, now: Instant, biometric_available: bool) -> LockStatus {
        let record = self.credentials.as_ref().ok().and_then(Option::as_ref);
        LockStatus {
            configured: record.is_some(),
            locked: self.locked,
            lock_epoch: self.lock_epoch,
            timeout_secs: record.map_or(300, |record| record.timeout_secs),
            biometric: record.is_some_and(|record| record.biometric),
            biometric_available,
            retry_after_secs: self.retry_after.map_or(0, |until| {
                until
                    .saturating_duration_since(now)
                    .as_secs()
                    .saturating_add(u64::from(until > now))
            }),
            error: self.credentials.as_ref().err().cloned(),
        }
    }

    fn record(&self) -> Result<&Record, String> {
        self.credentials
            .as_ref()
            .map_err(Clone::clone)?
            .as_ref()
            .ok_or_else(|| "PIN не настроен".into())
    }

    fn biometric_ready(&self) -> Result<(), String> {
        if !self.record()?.biometric {
            return Err("Touch ID не включён".into());
        }
        if !self.biometric_available {
            return Err("Touch ID недоступен".into());
        }
        Ok(())
    }

    fn revoke(&mut self, now: Instant, invalidate: impl FnOnce()) -> LockStatus {
        self.locked = true;
        self.lock_epoch += 1;
        self.last_activity = now;
        invalidate();
        self.status(now, self.biometric_available)
    }

    fn mark_unlocked(&mut self, now: Instant) {
        self.locked = false;
        self.retry_after = None;
        self.last_activity = now;
    }

    fn touch(&mut self, now: Instant) {
        if !self.locked {
            self.last_activity = now;
        }
    }
}

struct Operation<'a> {
    _local: MutexGuard<'a, ()>,
    #[cfg(windows)]
    _instance: Option<crate::platform::windows::instance::ScopeGuard>,
}

pub struct AppLock {
    inner: Mutex<Inner>,
    // Only credential operations take this gate. Status, activity and lock
    // transitions remain responsive while Keychain or Argon2id is running.
    credentials_gate: Mutex<()>,
    #[cfg(target_os = "macos")]
    _instance: Option<nix::fcntl::Flock<std::fs::File>>,
    #[cfg(windows)]
    credential_scope: Option<String>,
    application: std::sync::OnceLock<std::sync::Weak<AppHandle>>,
    store: Box<dyn RecordStore>,
    biometric: Arc<dyn Biometric>,
}

#[derive(Clone, Copy)]
enum LockSource {
    Manual,
    Idle,
    System,
}

impl AppLock {
    pub fn new(data_dir: Result<&std::path::Path, &String>) -> Result<Self, String> {
        #[cfg(target_os = "macos")]
        let instance = {
            use nix::fcntl::{Flock, FlockArg};
            let dir = data_dir.map_err(Clone::clone)?;
            std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
            let file = crate::local::private_file(&dir.join("applock.guard"), true)
                .map_err(|error| error.to_string())?;
            Flock::lock(file, FlockArg::LockExclusiveNonblock)
                .map_err(|(_, error)| error.to_string())?
        };
        #[cfg(not(target_os = "macos"))]
        let _ = data_dir;
        #[cfg(windows)]
        let scope = crate::platform::windows::instance::pin_scope()?;
        #[cfg(windows)]
        let _startup = crate::platform::windows::instance::lock_scope(&scope, Duration::from_secs(5))?;
        let lock = Self::from_parts(Box::new(PlatformStore), Arc::new(PlatformBiometric));
        #[cfg(windows)]
        let lock = Self {
            credential_scope: Some(scope),
            ..lock
        };
        #[cfg(target_os = "macos")]
        let lock = Self {
            _instance: Some(instance),
            ..lock
        };
        Ok(lock)
    }

    fn from_parts(store: Box<dyn RecordStore>, biometric: Arc<dyn Biometric>) -> Self {
        let now = Instant::now();
        let credentials = load_credentials(store.as_ref());
        let locked = !matches!(credentials, Ok(None));
        let retry_after = restore_delay(&credentials, now);
        Self {
            inner: Mutex::new(Inner {
                credentials,
                locked,
                lock_epoch: 0,
                last_activity: now,
                retry_after,
                biometric_available: biometric.available(),
            }),
            credentials_gate: Mutex::new(()),
            #[cfg(target_os = "macos")]
            _instance: None,
            #[cfg(windows)]
            credential_scope: None,
            application: Default::default(),
            store,
            biometric,
        }
    }

    fn credential_operation(&self) -> Result<Operation<'_>, String> {
        let local = self
            .credentials_gate
            .try_lock()
            .map_err(|_| "Операция App Lock уже выполняется".to_string())?;
        #[cfg(windows)]
        let instance = self.credential_scope.as_deref()
            .map(|name| crate::platform::windows::instance::lock_scope(name, Duration::from_secs(5)))
            .transpose()?;
        Ok(Operation {
            _local: local,
            #[cfg(windows)]
            _instance: instance,
        })
    }

    /// Re-reads the shared record after acquiring the operation guard, so a
    /// second instance cannot write a record from its stale startup snapshot.
    fn refresh_credentials(&self, now: Instant) -> Result<(), String> {
        let fresh = load_credentials(self.store.as_ref());
        let mut inner = self.inner.lock().unwrap();
        let changed = inner.credentials != fresh;
        inner.credentials = fresh.clone();
        inner.retry_after = restore_delay(&fresh, Instant::now());
        if matches!(fresh, Ok(None)) {
            inner.mark_unlocked(now);
        } else if changed {
            let app = self.application.get().and_then(std::sync::Weak::upgrade);
            let status = inner.revoke(now, || {
                if let Some(app) = &app {
                    app.state::<crate::terminal::TerminalState>().invalidate();
                }
            });
            drop(inner);
            if let Some(app) = app {
                notify_revocation(&app, status);
            }
        }
        fresh.map(|_| ())
    }

    #[cfg(windows)]
    fn check_shared_pin(&self) {
        // Confirm a change under both gates before acting on a sample.
        let observed = load_credentials(self.store.as_ref());
        if self.inner.lock().unwrap().credentials != observed {
            if let Ok(_operation) = self.credential_operation() {
                let _ = self.refresh_credentials(Instant::now());
            }
        }
    }

    pub fn status(&self, now: Instant) -> LockStatus {
        let inner = self.inner.lock().unwrap();
        inner.status(now, inner.biometric_available)
    }

    fn retry_keychain(&self, now: Instant) -> LockStatus {
        let Ok(_operation) = self.credential_operation() else {
            return self.status(now);
        };
        if self.inner.lock().unwrap().credentials.is_err() {
            let credentials = load_credentials(self.store.as_ref());
            let mut inner = self.inner.lock().unwrap();
            inner.retry_after = restore_delay(&credentials, now);
            inner.credentials = credentials;
            if matches!(inner.credentials, Ok(None)) {
                inner.mark_unlocked(now);
            }
        }
        self.status(now)
    }

    fn verified_pin(&self, pin: &str, now: Instant) -> Result<(Record, u64), String> {
        self.refresh_credentials(now)?;
        let (mut record, epoch) = {
            let inner = self.inner.lock().unwrap();
            let record = inner.record()?;
            if let Some(until) = inner.retry_after.filter(|until| *until > now) {
                let seconds = until
                    .saturating_duration_since(now)
                    .as_secs()
                    .saturating_add(1);
                return Err(format!(
                    "Слишком много попыток. Повторите через {seconds} с"
                ));
            }
            (record.clone(), inner.lock_epoch)
        };

        // Persist the attempt before testing the PIN, including if Fernruf is
        // terminated during Argon2id. A failed Keychain write grants no guess.
        record.failures = record.failures.saturating_add(1);
        let delay = retry_delay(record.failures);
        record.retry_until_ms = wall_ms().saturating_add(delay.as_millis() as u64);
        self.store.save(&record)?;
        {
            let mut inner = self.inner.lock().unwrap();
            inner.credentials = Ok(Some(record.clone()));
            inner.retry_after = Some(now + delay);
        }
        if !valid_pin(pin) || !verifies(pin, &record) {
            return Err(format!(
                "Неверный PIN. Следующая попытка через {} с",
                delay.as_secs()
            ));
        }
        record.failures = 0;
        record.retry_until_ms = 0;
        Ok((record, epoch))
    }

    fn check_epoch(&self, epoch: u64) -> Result<(), String> {
        if self.inner.lock().unwrap().lock_epoch != epoch {
            return Err("Приложение заблокировано".into());
        }
        Ok(())
    }

    fn finish_unlock(
        &self,
        record: Record,
        epoch: u64,
        now: Instant,
    ) -> Result<LockStatus, String> {
        self.check_epoch(epoch)?;
        self.store.save(&record)?;
        let mut inner = self.inner.lock().unwrap();
        inner.credentials = Ok(Some(record));
        inner.retry_after = None;
        if inner.lock_epoch != epoch {
            return Err("Приложение заблокировано".into());
        }
        inner.mark_unlocked(now);
        Ok(inner.status(now, inner.biometric_available))
    }

    pub fn guard(&self, _now: Instant) -> Result<(), String> {
        self.with_unlocked(|| Ok(()))
    }

    pub(crate) fn with_unlocked<T>(
        &self,
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        self.with_unlocked_epoch(|_| action())
    }

    pub(crate) fn with_unlocked_epoch<T>(
        &self,
        action: impl FnOnce(u64) -> Result<T, String>,
    ) -> Result<T, String> {
        let inner = self.inner.lock().unwrap();
        if inner.locked {
            return Err("Приложение заблокировано".into());
        }
        action(inner.lock_epoch)
    }

    pub fn setup(
        &self,
        pin: &str,
        timeout_secs: u64,
        biometric: bool,
        now: Instant,
    ) -> Result<LockStatus, String> {
        valid_timeout(timeout_secs)?;
        valid_pin(pin)
            .then_some(())
            .ok_or("PIN должен состоять из 6 цифр")?;
        let _operation = self.credential_operation()?;
        self.refresh_credentials(now)?;
        {
            let inner = self.inner.lock().unwrap();
            if inner.credentials.as_ref().map_err(Clone::clone)?.is_some() {
                return Err("PIN уже настроен".into());
            }
            if biometric && !inner.biometric_available {
                return Err("Touch ID недоступен на этом Mac".into());
            }
        }
        let record = new_record(pin, timeout_secs, biometric)?;
        self.store.create(&record)?;
        let mut inner = self.inner.lock().unwrap();
        inner.credentials = Ok(Some(record));
        inner.mark_unlocked(now);
        Ok(inner.status(now, inner.biometric_available))
    }

    pub fn unlock(&self, pin: &str, now: Instant) -> Result<LockStatus, String> {
        let _operation = self.credential_operation()?;
        let (record, epoch) = self.verified_pin(pin, now)?;
        self.finish_unlock(record, epoch, now)
    }

    fn unlock_biometric(&self, reason: &str) -> Result<LockStatus, String> {
        let _operation = self.credential_operation()?;
        self.refresh_credentials(Instant::now())?;
        let (mut record, epoch) = {
            let inner = self.inner.lock().unwrap();
            inner.biometric_ready()?;
            (inner.record()?.clone(), inner.lock_epoch)
        };
        self.biometric.authenticate(reason)?;
        record.failures = 0;
        record.retry_until_ms = 0;
        self.finish_unlock(record, epoch, Instant::now())
    }

    pub fn update(
        &self,
        current_pin: &str,
        new_pin: Option<&str>,
        timeout_secs: u64,
        biometric: bool,
        now: Instant,
    ) -> Result<LockStatus, String> {
        valid_timeout(timeout_secs)?;
        if let Some(pin) = new_pin {
            if !valid_pin(pin) {
                return Err("Новый PIN должен состоять из 6 цифр".into());
            }
        }
        let _operation = self.credential_operation()?;
        self.refresh_credentials(now)?;
        if biometric && !self.inner.lock().unwrap().biometric_available {
            return Err("Touch ID недоступен на этом Mac".into());
        }
        let (mut record, epoch) = self.verified_pin(current_pin, now)?;
        if let Some(pin) = new_pin {
            record = new_record(pin, timeout_secs, biometric)?;
        } else {
            record.timeout_secs = timeout_secs;
            record.biometric = biometric;
        }
        self.check_epoch(epoch)?;
        self.store.save(&record)?;
        let mut inner = self.inner.lock().unwrap();
        inner.credentials = Ok(Some(record));
        inner.retry_after = None;
        Ok(inner.status(now, inner.biometric_available))
    }

    pub fn disable(&self, current_pin: &str, now: Instant) -> Result<LockStatus, String> {
        let _operation = self.credential_operation()?;
        let (_, epoch) = self.verified_pin(current_pin, now)?;
        self.check_epoch(epoch)?;
        // A verified, epoch-checked request owns this mutation under credentials_gate.
        // Deletion is the single durable commit. Locks arriving during the call
        // revoke the old epoch but must never trigger a fallible compensating create.
        self.store.delete()?;
        let mut inner = self.inner.lock().unwrap();
        inner.credentials = Ok(None);
        inner.retry_after = None;
        inner.mark_unlocked(now);
        Ok(inner.status(now, inner.biometric_available))
    }

    fn enter_lock(
        &self,
        source: LockSource,
        now: Instant,
        invalidate_terminals: impl FnOnce(),
    ) -> Option<LockStatus> {
        let mut inner = self.inner.lock().unwrap();
        if inner.locked {
            // A new explicit or system lock invalidates authentication already in flight.
            if !matches!(source, LockSource::Idle) {
                inner.lock_epoch += 1;
                return Some(inner.status(now, inner.biometric_available));
            }
            return None;
        }
        let record = inner.record().ok()?;
        if matches!(source, LockSource::Idle)
            && now.saturating_duration_since(inner.last_activity)
                < Duration::from_secs(record.timeout_secs)
        {
            return None;
        }
        Some(inner.revoke(now, invalidate_terminals))
    }

    pub fn touch(&self, now: Instant) {
        self.inner.lock().unwrap().touch(now);
    }
}

fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn restore_delay(credentials: &Credentials, now: Instant) -> Option<Instant> {
    let record = credentials.as_ref().ok()?.as_ref()?;
    let remaining = Duration::from_millis(record.retry_until_ms.saturating_sub(wall_ms()));
    (!remaining.is_zero()).then(|| now + remaining.min(retry_delay(record.failures)))
}

fn valid_pin(pin: &str) -> bool {
    pin.len() == 6 && pin.bytes().all(|byte| byte.is_ascii_digit())
}

fn valid_timeout(seconds: u64) -> Result<(), String> {
    if (MIN_TIMEOUT..=MAX_TIMEOUT).contains(&seconds) {
        Ok(())
    } else {
        Err("Таймаут должен быть от 1 до 30 минут".into())
    }
}

fn retry_delay(failures: u32) -> Duration {
    const DELAYS: [u64; 9] = [1, 2, 4, 8, 15, 30, 60, 120, 300];
    Duration::from_secs(DELAYS[(failures.saturating_sub(1) as usize).min(DELAYS.len() - 1)])
}

fn new_record(pin: &str, timeout_secs: u64, biometric: bool) -> Result<Record, String> {
    let salt = *uuid::Uuid::new_v4().as_bytes();
    let key = derive(pin, &salt)?;
    Ok(Record {
        version: RECORD_VERSION,
        salt: hex(&salt),
        verifier: hex(&key[..]),
        timeout_secs,
        biometric,
        failures: 0,
        retry_until_ms: 0,
    })
}

fn verifies(pin: &str, record: &Record) -> bool {
    let Ok(salt) = unhex(&record.salt) else {
        return false;
    };
    let Ok(expected) = unhex(&record.verifier) else {
        return false;
    };
    if salt.len() != SALT || expected.len() != KEY {
        return false;
    }
    let Ok(actual) = derive(pin, &salt) else {
        return false;
    };
    constant_time_eq(&actual[..], &expected)
}

fn derive(pin: &str, salt: &[u8]) -> Result<Zeroizing<[u8; KEY]>, String> {
    let params = Params::new(M_COST, T_COST, P_COST, Some(KEY))
        .map_err(|_| "Неподдерживаемые параметры PIN".to_string())?;
    let mut memory = Zeroizing::new(vec![Block::default(); params.block_count()]);
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = Zeroizing::new([0u8; KEY]);
    argon
        .hash_password_into_with_memory(pin.as_bytes(), salt, &mut key[..], &mut memory[..])
        .map_err(|_| "Не удалось вычислить PIN".to_string())?;
    Ok(key)
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push(DIGITS[(byte >> 4) as usize] as char);
        text.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    text
}

fn unhex(text: &str) -> Result<Vec<u8>, ()> {
    if text.len() % 2 != 0 {
        return Err(());
    }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    let mut digits = text.bytes();
    while let (Some(high), Some(low)) = (digits.next(), digits.next()) {
        let high = (high as char).to_digit(16).ok_or(())? as u8;
        let low = (low as char).to_digit(16).ok_or(())? as u8;
        bytes.push((high << 4) | low);
    }
    Ok(bytes)
}

#[cfg(target_os = "macos")]
fn screen_locked() -> bool {
    use core_foundation::base::TCFType;
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
    use core_foundation::string::CFString;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
    }

    // SAFETY: the dictionary follows the Create rule and is released by
    // CFDictionary's Drop implementation.
    unsafe {
        let raw = CGSessionCopyCurrentDictionary();
        if raw.is_null() {
            return false;
        }
        let dictionary = CFDictionary::<CFString, CFBoolean>::wrap_under_create_rule(raw);
        dictionary
            .find(&CFString::new("CGSSessionScreenIsLocked"))
            .is_some_and(|value| bool::from((*value).clone()))
    }
}

#[cfg(windows)]
fn screen_locked() -> bool {
    crate::platform::windows::session::screen_locked()
}

#[cfg(not(any(target_os = "macos", windows)))]
fn screen_locked() -> bool {
    false
}

fn clear_sensitive_caches(app: &AppHandle) {
    app.state::<crate::sync::Service>().clear_cached_secret();
    app.state::<crate::backup::Backup>().clear();
}

fn lock_and_notify(app: &AppHandle, source: LockSource, now: Instant) {
    let Some(status) = app.state::<AppLock>().enter_lock(source, now, || {
        app.state::<crate::terminal::TerminalState>().invalidate();
    }) else {
        return;
    };
    notify_revocation(app, status);
}

fn notify_revocation(app: &AppHandle, status: LockStatus) {
    clear_sensitive_caches(app);
    let _ = app.emit("applock-locked", status);
}

fn lock_event(slept: bool, screen_locked_now: bool, was_screen_locked: bool) -> bool {
    slept || (screen_locked_now && !was_screen_locked)
}

pub fn spawn_watcher(app: AppHandle) {
    let app = Arc::new(app);
    let _ = app.state::<AppLock>().application.set(Arc::downgrade(&app));
    #[cfg(windows)]
    {
        crate::platform::windows::session::spawn_listener();
        let shared = app.clone();
        // Credential I/O must never delay the WTS/power watcher.
        std::thread::Builder::new().name("applock-credentials".into())
            .spawn(move || loop {
                std::thread::sleep(Duration::from_secs(1));
                shared.state::<AppLock>().check_shared_pin();
            }).expect("Cannot start credential watcher");
    }
    std::thread::Builder::new()
        .name("applock-watcher".into())
        .spawn(move || {
            let mut previous = SystemTime::now();
            let mut was_locked = screen_locked();
            loop {
                #[cfg(windows)]
                crate::platform::windows::session::wait(Duration::from_secs(1));
                #[cfg(not(windows))]
                std::thread::sleep(Duration::from_secs(1));
                let now = Instant::now();
                // `Instant` may stop while the system sleeps; a wall-clock jump
                // covers missed wake notifications.
                let wall = SystemTime::now();
                let slept = wall
                    .duration_since(previous)
                    .is_ok_and(|elapsed| elapsed > Duration::from_secs(5));
                previous = wall;
                #[cfg(windows)]
                let power = crate::platform::windows::session::take_power()
                    | crate::platform::windows::session::take_lock_event();
                #[cfg(not(windows))]
                let power = false;
                let is_locked = screen_locked();
                let event = lock_event(slept || power, is_locked, was_locked);
                was_locked = is_locked;
                if event {
                    lock_and_notify(&app, LockSource::System, now);
                } else {
                    lock_and_notify(&app, LockSource::Idle, now);
                }
            }
        }).expect("Cannot start App Lock watcher");
}

#[tauri::command]
pub async fn applock_status(
    app: AppHandle,
    retry_keychain: Option<bool>,
) -> Result<LockStatus, String> {
    if retry_keychain == Some(true) {
        return blocking(move || Ok(app.state::<AppLock>().retry_keychain(Instant::now()))).await;
    }
    Ok(app.state::<AppLock>().status(Instant::now()))
}

#[tauri::command]
pub fn applock_touch(lock: State<'_, AppLock>) {
    lock.touch(Instant::now());
}

async fn blocking<T, F>(task: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    match tauri::async_runtime::spawn_blocking(task).await {
        Ok(result) => result,
        Err(error) => Err(error.to_string()),
    }
}

#[tauri::command]
pub async fn applock_setup(
    app: AppHandle,
    pin: String,
    timeout_secs: u64,
    biometric: bool,
) -> Result<LockStatus, String> {
    // PIN hashing is intentionally slow, so keep it off the UI and async runtimes.
    blocking(move || {
        app.state::<AppLock>()
            .setup(&pin, timeout_secs, biometric, Instant::now())
    })
    .await
}

#[tauri::command]
pub async fn applock_unlock(app: AppHandle, pin: String) -> Result<LockStatus, String> {
    blocking(move || {
        let status = app.state::<AppLock>().unlock(&pin, Instant::now())?;
        crate::check_pending_restore(&app);
        Ok(status)
    })
    .await
}

#[tauri::command]
pub async fn applock_biometric_unlock(app: AppHandle) -> Result<LockStatus, String> {
    blocking(move || {
        let lock = app.state::<AppLock>();
        let status = lock.unlock_biometric("разблокировать Fernruf")?;
        crate::check_pending_restore(&app);
        Ok(status)
    })
    .await
}

#[tauri::command]
pub async fn applock_update(
    app: AppHandle,
    current_pin: String,
    new_pin: Option<String>,
    timeout_secs: u64,
    biometric: bool,
) -> Result<LockStatus, String> {
    blocking(move || {
        app.state::<AppLock>().update(
            &current_pin,
            new_pin.as_deref(),
            timeout_secs,
            biometric,
            Instant::now(),
        )
    })
    .await
}

#[tauri::command]
pub async fn applock_disable(app: AppHandle, current_pin: String) -> Result<LockStatus, String> {
    blocking(move || app.state::<AppLock>().disable(&current_pin, Instant::now())).await
}

#[tauri::command]
pub async fn applock_lock(app: AppHandle) -> Result<LockStatus, String> {
    let now = Instant::now();
    lock_and_notify(&app, LockSource::Manual, now);
    Ok(app.state::<AppLock>().status(now))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    struct MemoryStore(Mutex<Option<Record>>);
    impl RecordStore for MemoryStore {
        fn load(&self) -> Result<Option<Record>, String> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn create(&self, record: &Record) -> Result<(), String> {
            let mut slot = self.0.lock().unwrap();
            assert!(slot.is_none());
            *slot = Some(record.clone());
            Ok(())
        }
        fn save(&self, record: &Record) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(record.clone());
            Ok(())
        }
        fn delete(&self) -> Result<(), String> {
            *self.0.lock().unwrap() = None;
            Ok(())
        }
    }

    struct NoBiometrics;
    impl Biometric for NoBiometrics {
        fn available(&self) -> bool {
            false
        }
        fn authenticate(&self, _: &str) -> Result<(), String> {
            Err("unavailable".into())
        }
    }

    pub(crate) fn lock(app: &AppLock, source: usize) {
        let at = Instant::now() + Duration::from_secs(1800);
        app.enter_lock(
            [LockSource::Manual, LockSource::System, LockSource::Idle][source],
            at,
            || {},
        )
        .unwrap();
    }

    pub(crate) fn app() -> AppLock {
        AppLock::from_parts(
            Box::new(MemoryStore(Mutex::new(None))),
            Arc::new(NoBiometrics),
        )
    }

    #[derive(Default)]
    struct StoreState {
        record: Option<Record>,
        read_error: Option<String>,
        fail_write: bool,
        writes: usize,
    }

    struct FaultyStore(Arc<Mutex<StoreState>>);

    impl RecordStore for FaultyStore {
        fn load(&self) -> Result<Option<Record>, String> {
            let state = self.0.lock().unwrap();
            match &state.read_error {
                Some(error) => Err(error.clone()),
                None => Ok(state.record.clone()),
            }
        }

        fn create(&self, record: &Record) -> Result<(), String> {
            let mut state = self.0.lock().unwrap();
            state.writes += 1;
            if state.fail_write || state.record.is_some() {
                return Err("create failed".into());
            }
            state.record = Some(record.clone());
            Ok(())
        }

        fn save(&self, record: &Record) -> Result<(), String> {
            let mut state = self.0.lock().unwrap();
            state.writes += 1;
            if state.fail_write {
                return Err("write failed".into());
            }
            state.record = Some(record.clone());
            Ok(())
        }

        fn delete(&self) -> Result<(), String> {
            let mut state = self.0.lock().unwrap();
            state.writes += 1;
            if state.fail_write {
                return Err("delete failed".into());
            }
            state.record = None;
            Ok(())
        }
    }

    struct TestBiometrics;
    impl Biometric for TestBiometrics {
        fn available(&self) -> bool {
            true
        }
        fn authenticate(&self, _: &str) -> Result<(), String> {
            Ok(())
        }
    }

    fn faulty_app(state: StoreState) -> (AppLock, Arc<Mutex<StoreState>>) {
        let state = Arc::new(Mutex::new(state));
        let app = AppLock::from_parts(
            Box::new(FaultyStore(state.clone())),
            Arc::new(TestBiometrics),
        );
        (app, state)
    }

    #[test]
    fn unknown_credentials_reject_setup_pin_and_biometrics_without_writes() {
        let good = new_record("123456", 60, true).unwrap();
        let now = Instant::now();
        for (record, error) in [
            (good.clone(), Some("malformed Keychain JSON")),
            (good.clone(), Some("access denied")),
            (
                Record {
                    version: 99,
                    ..good.clone()
                },
                None,
            ),
            (
                Record {
                    verifier: "truncated".into(),
                    ..good.clone()
                },
                None,
            ),
        ] {
            let (app, store) = faulty_app(StoreState {
                record: Some(record),
                read_error: error.map(str::to_owned),
                ..StoreState::default()
            });
            assert!(app.status(now).error.is_some());
            assert!(app.status(now).locked);
            assert!(app.setup("654321", 60, true, now).is_err());
            assert!(app.unlock("123456", now).is_err());
            assert!(app.unlock_biometric("fixture").is_err());
            assert!(app.update("123456", None, 60, false, now).is_err());
            assert!(app.disable("123456", now).is_err());
            assert!(app.retry_keychain(now).locked);
            assert!(app.guard(now).is_err());
            assert_eq!(store.lock().unwrap().writes, 0);
        }
    }

    #[test]
    fn retry_recovers_existing_pin_challenge_and_can_confirm_absence() {
        let now = Instant::now();
        let (app, store) = faulty_app(StoreState {
            record: Some(new_record("123456", 60, true).unwrap()),
            read_error: Some("access denied".into()),
            ..StoreState::default()
        });
        store.lock().unwrap().read_error = None;
        let recovered = app.retry_keychain(now);
        assert!(recovered.configured && recovered.locked && recovered.error.is_none());
        assert!(app.setup("654321", 60, false, now).is_err());
        assert_eq!(store.lock().unwrap().writes, 0);
        assert!(!app.unlock("123456", now).unwrap().locked);

        let (app, store) = faulty_app(StoreState {
            read_error: Some("access denied".into()),
            ..StoreState::default()
        });
        assert!(app.status(now).locked);
        store.lock().unwrap().read_error = None;
        let absent = app.retry_keychain(now);
        assert!(!absent.configured && !absent.locked && absent.error.is_none());
        assert!(app.setup("123456", 60, false, now).unwrap().configured);
    }

    #[test]
    fn biometric_result_cannot_unlock_a_later_lock_epoch() {
        use std::{sync::mpsc, thread};

        struct WaitingBiometrics(mpsc::SyncSender<()>, Mutex<mpsc::Receiver<()>>);
        impl Biometric for WaitingBiometrics {
            fn available(&self) -> bool {
                true
            }
            fn authenticate(&self, _: &str) -> Result<(), String> {
                self.0.send(()).unwrap();
                self.1.lock().unwrap().recv().unwrap();
                Ok(())
            }
        }

        let (entered, waiting) = mpsc::sync_channel(0);
        let (release, resume) = mpsc::sync_channel(0);
        let app = AppLock::from_parts(
            Box::new(MemoryStore(Mutex::new(Some(
                new_record("123456", 60, true).unwrap(),
            )))),
            Arc::new(WaitingBiometrics(entered, Mutex::new(resume))),
        );
        thread::scope(|scope| {
            let authentication = scope.spawn(|| app.unlock_biometric("fixture"));
            waiting.recv().unwrap();
            let now = Instant::now();
            let epoch = app.status(now).lock_epoch;
            assert!(app.unlock("123456", now).is_err());
            assert!(app.update("123456", Some("654321"), 60, true, now).is_err());
            assert!(
                app.enter_lock(LockSource::System, now, || {})
                    .unwrap()
                    .lock_epoch
                    > epoch
            );
            release.send(()).unwrap();
            assert!(authentication.join().unwrap().is_err());
            assert!(app.status(now).locked);
        });
    }

    #[test]
    fn pin_retry_survives_restart_and_resets_after_success() {
        let now = Instant::now();
        let original = new_record("123456", 60, false).unwrap();
        let (app, store) = faulty_app(StoreState {
            record: Some(Record {
                failures: 7,
                ..original
            }),
            ..StoreState::default()
        });
        assert!(app.unlock("000000", now).is_err());
        assert_eq!(store.lock().unwrap().record.as_ref().unwrap().failures, 8);
        let reopened =
            AppLock::from_parts(Box::new(FaultyStore(store.clone())), Arc::new(NoBiometrics));
        assert!(reopened.status(Instant::now()).retry_after_secs > 0);
        assert!(reopened.unlock("123456", Instant::now()).is_err());
        assert_eq!(store.lock().unwrap().record.as_ref().unwrap().failures, 8);
        assert!(
            !reopened
                .unlock("123456", Instant::now() + Duration::from_secs(121))
                .unwrap()
                .locked
        );
        let state = store.lock().unwrap();
        let record = state.record.as_ref().unwrap();
        assert_eq!((record.failures, record.retry_until_ms), (0, 0));
    }

    #[test]
    fn failed_credential_writes_preserve_the_record_and_lock_state() {
        let now = Instant::now();
        let original = new_record("123456", 60, false).unwrap();
        let (app, store) = faulty_app(StoreState {
            record: Some(original.clone()),
            fail_write: true,
            ..StoreState::default()
        });
        assert!(app.update("123456", None, 300, false, now).is_err());
        assert!(app.disable("123456", now).is_err());
        assert!(app.status(now).locked);
        let stored = store.lock().unwrap().record.clone().unwrap();
        assert_eq!(stored.verifier, original.verifier);
        assert_eq!(stored.timeout_secs, 60);

        let (app, store) = faulty_app(StoreState {
            fail_write: true,
            ..StoreState::default()
        });
        assert!(app.setup("654321", 60, false, now).is_err());
        assert!(!app.status(now).configured);
        assert!(store.lock().unwrap().record.is_none());

        // An item added after the initial lookup must also survive setup.
        {
            let mut state = store.lock().unwrap();
            state.fail_write = false;
            state.record = Some(original.clone());
        }
        assert!(app.setup("654321", 60, false, now).is_err());
        assert_eq!(
            store.lock().unwrap().record.as_ref().unwrap().verifier,
            original.verifier
        );
    }

    #[test]
    fn pin_and_timeout_validation_is_strict() {
        assert!(valid_pin("123456"));
        for pin in ["12345", "1234567", "12345a", " 12345", ""] {
            assert!(!valid_pin(pin));
        }
        assert!(valid_timeout(60).is_ok());
        assert!(valid_timeout(1800).is_ok());
        assert!(valid_timeout(59).is_err());
        assert!(valid_timeout(1801).is_err());
    }

    #[test]
    fn verifier_is_salted_and_never_contains_the_pin() {
        let record = new_record("123456", 300, false).unwrap();
        assert_eq!(record.verifier.len(), KEY * 2);
        assert_eq!(record.salt.len(), SALT * 2);
        assert_ne!(record.verifier, "123456");
        assert!(verifies("123456", &record));
        assert!(!verifies("654321", &record));
    }

    #[test]
    fn retry_delay_grows_and_stays_bounded() {
        let delays: Vec<_> = (1..=12).map(|n| retry_delay(n).as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 15, 30, 60, 120, 300, 300, 300, 300]);
    }

    #[test]
    fn setup_lock_unlock_change_and_disable_round_trip() {
        let app = app();
        let mut now = Instant::now();
        assert!(!app.status(now).configured);
        assert!(!app.status(now).locked);
        let status = app.setup("123456", 300, false, now).unwrap();
        assert!(status.configured && !status.locked);

        assert!(app.enter_lock(LockSource::Manual, now, || {}).is_some());
        assert!(app.status(now).locked);
        assert!(app.guard(now).is_err());

        assert!(app.unlock("000000", now).is_err());
        assert!(app.status(now).retry_after_secs > 0);
        now += Duration::from_secs(2);
        let status = app.unlock("123456", now).unwrap();
        assert!(!status.locked);

        let status = app
            .update("123456", Some("654321"), 900, false, now)
            .unwrap();
        assert_eq!(status.timeout_secs, 900);
        assert!(app.update("123456", None, 900, false, now).is_err());

        now += Duration::from_secs(2);
        let status = app.disable("654321", now).unwrap();
        assert!(!status.configured && !status.locked);
    }

    #[test]
    fn idle_lock_waits_for_the_configured_timeout() {
        let app = app();
        let start = Instant::now();
        app.setup("123456", 60, false, start).unwrap();
        assert!(
            !app.enter_lock(LockSource::Idle, start + Duration::from_secs(59), || {})
                .is_some()
        );
        assert!(!app.status(start).locked);
        assert!(
            app.enter_lock(LockSource::Idle, start + Duration::from_secs(61), || {})
                .is_some()
        );
        assert!(app.status(start).locked);
    }

    #[test]
    fn activity_postpones_idle_lock() {
        let app = app();
        let start = Instant::now();
        app.setup("123456", 60, false, start).unwrap();
        app.touch(start + Duration::from_secs(50));
        assert!(
            !app.enter_lock(LockSource::Idle, start + Duration::from_secs(100), || {})
                .is_some()
        );
        assert!(
            app.enter_lock(LockSource::Idle, start + Duration::from_secs(111), || {})
                .is_some()
        );
    }

    #[test]
    fn background_ipc_does_not_reset_the_idle_timer() {
        let app = app();
        let start = Instant::now();
        app.setup("123456", 60, false, start).unwrap();
        assert!(app.guard(start + Duration::from_secs(59)).is_ok());
        assert!(
            app.enter_lock(LockSource::Idle, start + Duration::from_secs(61), || {})
                .is_some()
        );
        assert!(app.guard(start + Duration::from_secs(61)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn all_lock_sources_stop_ptys_and_unlock_keeps_the_revocation_epoch() {
        use crate::terminal::tests::verify_lock_stops_four_ptys;
        let app = app();
        let start = Instant::now();
        app.setup("123456", 60, false, start).unwrap();
        for (index, source) in [LockSource::Manual, LockSource::Idle, LockSource::System]
            .into_iter()
            .enumerate()
        {
            let now = start + Duration::from_secs(61 * (index as u64 + 1));
            verify_lock_stops_four_ptys(|terminals| {
                let locked = app
                    .enter_lock(source, now, || terminals.invalidate())
                    .unwrap();
                assert!(locked.locked && locked.lock_epoch == index as u64 + 1);
                assert!(app.guard(now).is_err());
                // Authenticate immediately, before the background PTY reapers have joined.
                let unlocked = app.unlock("123456", now).unwrap();
                assert!(!unlocked.locked && unlocked.lock_epoch == locked.lock_epoch);
            });
        }
    }

    #[cfg(unix)]
    #[test]
    fn host_confirmation_cannot_survive_lock_and_quick_unlock() {
        let app = app();
        let now = Instant::now();
        app.setup("123456", 60, false, now).unwrap();
        crate::host_setup::assert_lock_revocation(&app, |while_locked| {
            app.enter_lock(LockSource::Manual, now, || {}).unwrap();
            while_locked();
            app.unlock("123456", now).unwrap();
        });
    }

    #[test]
    fn sleep_and_screen_lock_requests_are_detected_once() {
        assert!(lock_event(true, false, false));
        assert!(lock_event(false, true, false));
        assert!(!lock_event(false, true, true));
        assert!(!lock_event(false, false, false));
    }

    #[test]
    fn stale_second_instance_rechecks_shared_record_before_writing() {
        let state = Arc::new(Mutex::new(StoreState::default()));
        let first = AppLock::from_parts(
            Box::new(FaultyStore(state.clone())),
            Arc::new(NoBiometrics),
        );
        let second = AppLock::from_parts(
            Box::new(FaultyStore(state.clone())),
            Arc::new(NoBiometrics),
        );
        let now = Instant::now();
        first.setup("123456", 60, false, now).unwrap();
        let error = second
            .setup("654321", 60, false, now)
            .err()
            .expect("second setup must fail");
        assert!(error.contains("PIN уже настроен"), "{error}");
        let revoked = second.status(now);
        assert!(revoked.locked);
        assert_eq!(revoked.lock_epoch, 1);
        assert!(second.guard(now).is_err());
        let stored = state.lock().unwrap().record.clone().unwrap();
        assert!(verifies("123456", &stored));
        assert!(!verifies("654321", &stored));
        let unlocked = second.unlock("123456", now).unwrap();
        assert!(!unlocked.locked);
        // A failed attempt from the first instance is visible to the second.
        assert!(first.unlock("000000", now).is_err());
        assert_eq!(state.lock().unwrap().record.as_ref().unwrap().failures, 1);
        let reopened = AppLock::from_parts(
            Box::new(FaultyStore(state.clone())),
            Arc::new(NoBiometrics),
        );
        assert!(reopened.status(now).configured);
        assert!(reopened.status(now).locked);
    }
}
