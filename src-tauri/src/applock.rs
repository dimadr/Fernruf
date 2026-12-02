use argon2::{Algorithm, Argon2, Block, Params, Version};
use serde::{Deserialize, Serialize};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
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

#[derive(Clone, Serialize, Deserialize)]
struct Record {
    version: u8,
    salt: String,
    verifier: String,
    timeout_secs: u64,
    biometric: bool,
}

#[derive(Clone, Serialize)]
pub struct LockStatus {
    configured: bool,
    locked: bool,
    timeout_secs: u64,
    biometric: bool,
    biometric_available: bool,
    retry_after_secs: u64,
    error: Option<String>,
}

trait RecordStore: Send + Sync {
    fn load(&self) -> Result<Option<Record>, String>;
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
            Ok(bytes) => {
                let record: Record = serde_json::from_slice(&bytes)
                    .map_err(|_| "Данные App Lock в Keychain повреждены".to_string())?;
                if record.version != RECORD_VERSION {
                    return Err("Неподдерживаемая версия данных App Lock".into());
                }
                Ok(Some(record))
            }
            Err(error) if error.code() == -25300 => Ok(None),
            Err(error) => Err(format!("Keychain недоступен: {error}")),
        }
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

#[cfg(not(target_os = "macos"))]
struct PlatformStore;

#[cfg(not(target_os = "macos"))]
impl RecordStore for PlatformStore {
    fn load(&self) -> Result<Option<Record>, String> {
        Ok(None)
    }
    fn save(&self, _: &Record) -> Result<(), String> {
        Err("App Lock пока поддерживается только на macOS".into())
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

struct Inner {
    record: Option<Record>,
    locked: bool,
    last_activity: Instant,
    failures: u32,
    retry_after: Option<Instant>,
    biometric_available: bool,
    error: Option<String>,
}

impl Inner {
    fn status(&self, now: Instant, biometric_available: bool) -> LockStatus {
        let record = self.record.as_ref();
        LockStatus {
            configured: record.is_some(),
            locked: self.locked,
            timeout_secs: record.map_or(300, |record| record.timeout_secs),
            biometric: record.is_some_and(|record| record.biometric),
            biometric_available,
            retry_after_secs: self.retry_after.map_or(0, |until| {
                until
                    .saturating_duration_since(now)
                    .as_secs()
                    .saturating_add(u64::from(until > now))
            }),
            error: self.error.clone(),
        }
    }

    fn verify_pin(&mut self, pin: &str, now: Instant) -> Result<(), String> {
        let record = self.record.as_ref().ok_or("PIN не настроен")?;
        if let Some(until) = self.retry_after.filter(|until| *until > now) {
            let seconds = until
                .saturating_duration_since(now)
                .as_secs()
                .saturating_add(1);
            return Err(format!(
                "Слишком много попыток. Повторите через {seconds} с"
            ));
        }
        if !valid_pin(pin) || !verifies(pin, record) {
            self.failures = self.failures.saturating_add(1);
            let delay = retry_delay(self.failures);
            self.retry_after = Some(now + delay);
            return Err(format!(
                "Неверный PIN. Следующая попытка через {} с",
                delay.as_secs()
            ));
        }
        self.locked = false;
        self.failures = 0;
        self.retry_after = None;
        self.last_activity = now;
        Ok(())
    }

    fn touch(&mut self, now: Instant) {
        if !self.locked {
            self.last_activity = now;
        }
    }
}

pub struct AppLock {
    inner: Mutex<Inner>,
    store: Box<dyn RecordStore>,
    biometric: Arc<dyn Biometric>,
}

impl AppLock {
    pub fn new() -> Self {
        Self::from_parts(Box::new(PlatformStore), Arc::new(PlatformBiometric))
    }

    fn from_parts(store: Box<dyn RecordStore>, biometric: Arc<dyn Biometric>) -> Self {
        let now = Instant::now();
        let (record, error) = match store.load() {
            Ok(record) => (record, None),
            Err(error) => (None, Some(error)),
        };
        let locked = record.is_some() || error.is_some();
        Self {
            inner: Mutex::new(Inner {
                record,
                locked,
                last_activity: now,
                failures: 0,
                retry_after: None,
                biometric_available: biometric.available(),
                error,
            }),
            store,
            biometric,
        }
    }

    pub fn status(&self, now: Instant) -> LockStatus {
        let inner = self.inner.lock().unwrap();
        inner.status(now, inner.biometric_available)
    }

    pub fn guard(&self, _now: Instant) -> Result<(), String> {
        let inner = self.inner.lock().unwrap();
        if inner.locked {
            return Err("Приложение заблокировано".into());
        }
        Ok(())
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
        let mut inner = self.inner.lock().unwrap();
        if inner.record.is_some() {
            return Err("PIN уже настроен".into());
        }
        if biometric && !inner.biometric_available {
            return Err("Touch ID недоступен на этом Mac".into());
        }
        let record = new_record(pin, timeout_secs, biometric)?;
        self.store.save(&record)?;
        inner.record = Some(record);
        inner.locked = false;
        inner.last_activity = now;
        inner.failures = 0;
        inner.retry_after = None;
        inner.error = None;
        Ok(inner.status(now, inner.biometric_available))
    }

    pub fn unlock(&self, pin: &str, now: Instant) -> Result<LockStatus, String> {
        let mut inner = self.inner.lock().unwrap();
        inner.verify_pin(pin, now)?;
        Ok(inner.status(now, inner.biometric_available))
    }

    pub fn biometric_unlocked(&self, now: Instant) -> Result<LockStatus, String> {
        let mut inner = self.inner.lock().unwrap();
        let record = inner.record.as_ref().ok_or("PIN не настроен")?;
        if !record.biometric {
            return Err("Touch ID не включён".into());
        }
        if !inner.biometric_available {
            return Err("Touch ID недоступен".into());
        }
        inner.locked = false;
        inner.failures = 0;
        inner.retry_after = None;
        inner.last_activity = now;
        Ok(inner.status(now, inner.biometric_available))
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
        let mut inner = self.inner.lock().unwrap();
        inner.verify_pin(current_pin, now)?;
        if biometric && !inner.biometric_available {
            return Err("Touch ID недоступен на этом Mac".into());
        }
        let mut record = inner.record.clone().ok_or("PIN не настроен")?;
        if let Some(pin) = new_pin {
            record = new_record(pin, timeout_secs, biometric)?;
        } else {
            record.timeout_secs = timeout_secs;
            record.biometric = biometric;
        }
        self.store.save(&record)?;
        inner.record = Some(record);
        Ok(inner.status(now, inner.biometric_available))
    }

    pub fn disable(&self, current_pin: &str, now: Instant) -> Result<LockStatus, String> {
        let mut inner = self.inner.lock().unwrap();
        inner.verify_pin(current_pin, now)?;
        self.store.delete()?;
        inner.record = None;
        inner.locked = false;
        inner.failures = 0;
        inner.retry_after = None;
        Ok(inner.status(now, inner.biometric_available))
    }

    pub fn lock(&self, now: Instant) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.record.is_none() || inner.locked {
            return false;
        }
        inner.locked = true;
        inner.failures = 0;
        inner.retry_after = None;
        inner.last_activity = now;
        true
    }

    pub fn lock_if_idle(&self, now: Instant) -> bool {
        let mut inner = self.inner.lock().unwrap();
        if inner.locked {
            return false;
        }
        let Some(record) = inner.record.as_ref() else {
            return false;
        };
        if now.saturating_duration_since(inner.last_activity)
            < Duration::from_secs(record.timeout_secs)
        {
            return false;
        }
        inner.locked = true;
        inner.failures = 0;
        inner.retry_after = None;
        true
    }

    pub fn touch(&self, now: Instant) {
        self.inner.lock().unwrap().touch(now);
    }

    pub fn authenticate_biometric(&self, reason: &str) -> Result<(), String> {
        self.biometric.authenticate(reason)
    }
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

#[cfg(not(target_os = "macos"))]
fn screen_locked() -> bool {
    false
}

fn clear_sensitive_caches(app: &AppHandle) {
    #[cfg(unix)]
    {
        app.state::<crate::sync::Service>().clear_cached_secret();
        app.state::<crate::backup::Backup>().clear();
    }
    #[cfg(not(unix))]
    let _ = app;
}

fn lock_and_notify(app: &AppHandle, now: Instant) -> bool {
    if !app.state::<AppLock>().lock(now) {
        return false;
    }
    clear_sensitive_caches(app);
    let _ = app.emit("applock-locked", ());
    true
}

fn lock_event(slept: bool, screen_locked_now: bool, was_screen_locked: bool) -> bool {
    slept || (screen_locked_now && !was_screen_locked)
}

pub fn spawn_watcher(app: AppHandle) {
    let _ = std::thread::Builder::new()
        .name("applock-watcher".into())
        .spawn(move || {
            let mut previous = SystemTime::now();
            let mut was_locked = screen_locked();
            loop {
                std::thread::sleep(Duration::from_secs(1));
                let now = Instant::now();
                // `Instant` may stop while the Mac sleeps, so detect a wall-clock
                // jump to cover wake from sleep reliably.
                let wall = SystemTime::now();
                let slept = wall
                    .duration_since(previous)
                    .is_ok_and(|elapsed| elapsed > Duration::from_secs(5));
                previous = wall;
                let is_locked = screen_locked();
                let event = lock_event(slept, is_locked, was_locked);
                was_locked = is_locked;
                if event {
                    lock_and_notify(&app, now);
                } else if app.state::<AppLock>().lock_if_idle(now) {
                    clear_sensitive_caches(&app);
                    let _ = app.emit("applock-locked", ());
                }
            }
        });
}

#[tauri::command]
pub fn applock_status(lock: State<'_, AppLock>) -> Result<LockStatus, String> {
    Ok(lock.status(Instant::now()))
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
    blocking(move || app.state::<AppLock>().unlock(&pin, Instant::now())).await
}

#[tauri::command]
pub async fn applock_biometric_unlock(app: AppHandle) -> Result<LockStatus, String> {
    blocking(move || {
        let lock = app.state::<AppLock>();
        lock.authenticate_biometric("разблокировать Fernruf")?;
        lock.biometric_unlocked(Instant::now())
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
    lock_and_notify(&app, now);
    Ok(app.state::<AppLock>().status(now))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MemoryStore(Mutex<Option<Record>>);
    impl RecordStore for MemoryStore {
        fn load(&self) -> Result<Option<Record>, String> {
            Ok(self.0.lock().unwrap().clone())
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

    fn app() -> AppLock {
        AppLock::from_parts(
            Box::new(MemoryStore(Mutex::new(None))),
            Arc::new(NoBiometrics),
        )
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

        assert!(app.lock(now));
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
        assert!(!app.lock_if_idle(start + Duration::from_secs(59)));
        assert!(!app.status(start).locked);
        assert!(app.lock_if_idle(start + Duration::from_secs(61)));
        assert!(app.status(start).locked);
    }

    #[test]
    fn activity_postpones_idle_lock() {
        let app = app();
        let start = Instant::now();
        app.setup("123456", 60, false, start).unwrap();
        app.touch(start + Duration::from_secs(50));
        assert!(!app.lock_if_idle(start + Duration::from_secs(100)));
        assert!(app.lock_if_idle(start + Duration::from_secs(111)));
    }

    #[test]
    fn background_ipc_does_not_reset_the_idle_timer() {
        let app = app();
        let start = Instant::now();
        app.setup("123456", 60, false, start).unwrap();
        assert!(app.guard(start + Duration::from_secs(59)).is_ok());
        assert!(app.lock_if_idle(start + Duration::from_secs(61)));
        assert!(app.guard(start + Duration::from_secs(61)).is_err());
    }

    #[test]
    fn sleep_and_screen_lock_requests_are_detected_once() {
        assert!(lock_event(true, false, false));
        assert!(lock_event(false, true, false));
        assert!(!lock_event(false, true, true));
        assert!(!lock_event(false, false, false));
    }
}
