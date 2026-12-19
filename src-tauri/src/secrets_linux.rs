//! Linux Secret Service adapter (zbus/secret-service 6.0, encrypted DH session).
//! All calls use finite timeouts; background reads never request a prompt.
mod bus;
use nix::fcntl::{Flock, FlockArg};
use secret_service::{EncryptionType, SecretService};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fmt,
    fs::{self, File, OpenOptions},
    future::Future,
    io::{Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
    sync::mpsc,
    time::Duration,
};
use zeroize::Zeroizing;

pub(crate) const SCHEMA: &str = "com.dimadr.fernruf.secret";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
const UNLOCK_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const APPLOCK_SERVICE: &str = "com.dimadr.sshmanager.applock";
pub(crate) const APPLOCK_ACCOUNT: &str = "pin";

#[derive(Clone, Debug)]
pub(crate) enum SecretError {
    Unavailable(String),
    Locked,
    Duplicate { unlocked: usize, locked: usize },
    Malformed(String),
    Timeout,
    NotFound,
    Guard(String),
    Indeterminate(String),
}
impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(d) => write!(f, "unavailable: {d}"),
            Self::Locked => f.write_str("locked"),
            Self::Duplicate { unlocked, locked } => {
                write!(f, "duplicate records (unlocked={unlocked}, locked={locked})")
            }
            Self::Malformed(d) => write!(f, "malformed: {d}"),
            Self::Timeout => f.write_str("timeout"),
            Self::NotFound => f.write_str("not found"),
            Self::Guard(d) => write!(f, "credential guard: {d}"),
            Self::Indeterminate(d) => write!(f, "indeterminate: {d}"),
        }
    }
}
impl std::error::Error for SecretError {}

fn timeout<T>(
    fut: impl Future<Output = Result<T, secret_service::Error>>,
) -> impl Future<Output = Result<T, SecretError>> {
    async move {
        match tokio::time::timeout(CALL_TIMEOUT, fut).await {
            Ok(Ok(v)) => Ok(v),
            Ok(Err(e)) => Err(classify(e)),
            Err(_) => Err(SecretError::Timeout),
        }
    }
}

fn classify(e: secret_service::Error) -> SecretError {
    use secret_service::Error;
    match e {
        Error::Unavailable => SecretError::Unavailable("no Secret Service provider".into()),
        Error::Locked => SecretError::Locked,
        Error::Prompt => SecretError::Indeterminate("prompt required".into()),
        Error::PromptDisconnected => {
            SecretError::Indeterminate("prompt disconnected".into())
        }
        Error::NoResult => SecretError::Indeterminate("no result".into()),
        Error::Crypto(d) => SecretError::Malformed(d.into()),
        Error::Zbus(err) => {
            let text = err.to_string();
            if text.contains("IsLocked") {
                SecretError::Locked
            } else {
                SecretError::Indeterminate(format!("dbus: {text}"))
            }
        }
        Error::ZbusFdo(err) => {
            let text = err.to_string();
            if text.contains("IsLocked") {
                SecretError::Locked
            } else {
                SecretError::Indeterminate(format!("dbus: {text}"))
            }
        }
        other => SecretError::Indeterminate(other.to_string()),
    }
}

// Version with fallible worker setup for user-facing operations.
fn run_try<F, Fut, T>(f: F) -> Result<T, SecretError>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<T, SecretError>> + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("fernruf-secrets".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
                Ok(rt) => rt,
                Err(e) => {
                    let _ = tx.send(Err(SecretError::Indeterminate(e.to_string())));
                    return;
                }
            };
            let outcome = rt.block_on(async {
                tokio::time::timeout(Duration::from_secs(26), f()).await
                    .unwrap_or(Err(SecretError::Timeout))
            });
            let _ = tx.send(outcome);
        })
        .map_err(|e| SecretError::Indeterminate(e.to_string()))?;
    rx.recv_timeout(Duration::from_secs(30))
        .map_err(|_| SecretError::Indeterminate("secret worker disconnected".into()))?
}

fn runtime_dir() -> Result<PathBuf, SecretError> {
    let Some(root) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return Err(SecretError::Guard("XDG_RUNTIME_DIR is not set".into()));
    };
    let root = PathBuf::from(root);
    let meta = fs::symlink_metadata(&root).map_err(|e| SecretError::Guard(e.to_string()))?;
    if !meta.is_dir()
        || meta.uid() != unsafe { nix::libc::geteuid() }
        || meta.permissions().mode() & 0o7777 != 0o700
    {
        return Err(SecretError::Guard(
            "XDG_RUNTIME_DIR must be an owned 0700 directory".into(),
        ));
    }
    Ok(root)
}

pub(crate) fn acquire_runtime_guard(
    file_name: &str,
    exclusive: bool,
) -> Result<Flock<File>, SecretError> {
    let root = runtime_dir()?;
    let dir = root.join("fernruf");
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(SecretError::Guard(e.to_string())),
    }
    let dir_meta = fs::symlink_metadata(&dir).map_err(|e| SecretError::Guard(e.to_string()))?;
    if !dir_meta.is_dir()
        || dir_meta.uid() != unsafe { nix::libc::geteuid() }
        || dir_meta.permissions().mode() & 0o7777 != 0o700
    {
        return Err(SecretError::Guard("unsafe credential guard directory".into()));
    }
    let path = dir.join(file_name);
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
        .open(&path)
        .map_err(|e| SecretError::Guard(e.to_string()))?;
    let meta = file.metadata().map_err(|e| SecretError::Guard(e.to_string()))?;
    if !meta.is_file()
        || meta.uid() != unsafe { nix::libc::geteuid() }
        || meta.nlink() != 1
        || meta.permissions().mode() & 0o7777 != 0o600
    {
        return Err(SecretError::Guard("unsafe credential guard file".into()));
    }
    let arg = if exclusive {
        FlockArg::LockExclusiveNonblock
    } else {
        FlockArg::LockSharedNonblock
    };
    Flock::lock(file, arg).map_err(|(_, e)| SecretError::Guard(e.to_string()))
}

fn acquire_credentials_guard() -> Result<Flock<File>, SecretError> {
    acquire_runtime_guard("secrets.guard", true)
}

fn secret_attrs<'a>(namespace: &'a str, account: &'a str) -> HashMap<&'a str, &'a str> {
    HashMap::from([
        ("service", namespace),
        ("account", account),
        ("xdg:schema", SCHEMA),
    ])
}

fn valid_collection_path(path: &str) -> Result<(), SecretError> {
    if path == "/"
        || path.contains("/collection/session")
        || !path.starts_with("/org/freedesktop/secrets/collection/")
    {
        return Err(SecretError::Indeterminate(
            "default collection is not a persistent collection".into(),
        ));
    }
    Ok(())
}

async fn connect() -> Result<SecretService<'static>, SecretError> {
    tokio::time::timeout(CALL_TIMEOUT, async {
        let conn = bus::silent_connection().await.map_err(|e| SecretError::Unavailable(e.to_string()))?;
        SecretService::connect_with_existing(EncryptionType::Dh, conn).await.map_err(classify)
    }).await.map_err(|_| SecretError::Timeout)?
}

async fn search_items<'a>(
    ss: &'a SecretService<'a>,
    collection_path: &str,
    namespace: &str,
    account: &str,
) -> Result<(Vec<secret_service::Item<'a>>, usize), SecretError> {
    let attrs = secret_attrs(namespace, account);
    let result = timeout(ss.search_items(attrs)).await?;
    let prefix = format!("{collection_path}/");
    let unlocked: Vec<_> = result
        .unlocked
        .into_iter()
        .filter(|item| item.item_path.as_str().starts_with(&prefix))
        .collect();
    let locked = result
        .locked
        .iter()
        .filter(|item| item.item_path.as_str().starts_with(&prefix))
        .count();
    Ok((unlocked, locked))
}

async fn check_collection<'a>(
    ss: &'a SecretService<'a>,
) -> Result<secret_service::Collection<'a>, SecretError> {
    let coll = timeout(ss.get_default_collection()).await?;
    valid_collection_path(coll.collection_path.as_str())?;
    if timeout(coll.is_locked()).await? {
        return Err(SecretError::Locked);
    }
    Ok(coll)
}

fn read_single(item: secret_service::Item<'_>) -> impl Future<Output = Result<Zeroizing<Vec<u8>>, SecretError>> + '_ {
    async move {
        if timeout(item.is_locked()).await? {
            return Err(SecretError::Locked);
        }
        let secret = timeout(item.get_secret()).await?;
        Ok(Zeroizing::new(secret))
    }
}

async fn lookup_inner(
    ss: &SecretService<'_>,
    collection_path: &str,
    namespace: &str,
    account: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, SecretError> {
    let (unlocked, locked) = search_items(ss, collection_path, namespace, account).await?;
    if locked > 0 {
        return if unlocked.is_empty() {
            Err(SecretError::Locked)
        } else {
            Err(SecretError::Duplicate {
                unlocked: unlocked.len(),
                locked,
            })
        };
    }
    match unlocked.len() {
        0 => Ok(None),
        1 => Ok(Some(read_single(unlocked.into_iter().next().unwrap()).await?)),
        n => Err(SecretError::Duplicate { unlocked: n, locked: 0 }),
    }
}

/// Background read: no prompt is ever requested. `Ok(None)` is only a
/// confirmed absence in an unlocked persistent default collection.
pub(crate) fn lookup(
    namespace: &str,
    account: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, SecretError> {
    let namespace = namespace.to_string();
    let account = account.to_string();
    run_try(move || async move {
        let _guard = acquire_credentials_guard()?;
        let ss = connect().await?;
        let coll = check_collection(&ss).await?;
        lookup_inner(&ss, coll.collection_path.as_str(), &namespace, &account).await
    })
}

pub(crate) fn lookup_with_explicit_unlock(
    namespace: &str,
    account: &str,
) -> Result<Option<Zeroizing<Vec<u8>>>, SecretError> {
    match lookup(namespace, account) {
        Err(SecretError::Locked) => {
            unlock_default_collection()?;
            lookup(namespace, account)
        }
        other => other,
    }
}

pub(crate) fn unlock_default_collection() -> Result<(), SecretError> {
    run_try(|| async {
        tokio::time::timeout(CALL_TIMEOUT + UNLOCK_TIMEOUT + CALL_TIMEOUT, bus::unlock())
            .await.map_err(|_| SecretError::Timeout)??;
        let ss = connect().await?;
        check_collection(&ss).await?;
        Ok(())
    })
}

/// Create only after searching all unlocked/locked matches; never overwrites.
pub(crate) fn create_exclusive(
    namespace: &str,
    account: &str,
    secret: &[u8],
    label: &str,
) -> Result<(), SecretError> {
    let namespace = namespace.to_string();
    let account = account.to_string();
    let secret = Zeroizing::new(secret.to_vec());
    let label = label.to_string();
    run_try(move || async move {
        let _guard = acquire_credentials_guard()?;
        let ss = connect().await?;
        let coll = check_collection(&ss).await?;
        let (unlocked, locked) =
            search_items(&ss, coll.collection_path.as_str(), &namespace, &account).await?;
        if locked > 0 || !unlocked.is_empty() {
            return Err(SecretError::Duplicate {
                unlocked: unlocked.len(),
                locked,
            });
        }
        let attrs = secret_attrs(&namespace, &account);
        let created = timeout(coll.create_item(&label, attrs, &secret, false, "text/plain")).await?;
        if created.item_path.as_str() == "/" {
            return Err(SecretError::Indeterminate("provider requested a prompt".into()));
        }
        let (unlocked, locked) =
            search_items(&ss, coll.collection_path.as_str(), &namespace, &account).await?;
        if locked > 0 || unlocked.len() != 1 {
            return Err(SecretError::Indeterminate(
                "created record is not unique".into(),
            ));
        }
        let stored = read_single(unlocked.into_iter().next().unwrap()).await?;
        if stored.as_slice() != secret.as_slice() {
            return Err(SecretError::Indeterminate(
                "stored secret does not match".into(),
            ));
        }
        Ok(())
    })
}

/// SetSecret on a verified unique existing item. Never upserts.
pub(crate) fn update_existing(
    namespace: &str,
    account: &str,
    secret: &[u8],
) -> Result<(), SecretError> {
    let namespace = namespace.to_string();
    let account = account.to_string();
    let secret = Zeroizing::new(secret.to_vec());
    run_try(move || async move {
        let _guard = acquire_credentials_guard()?;
        let ss = connect().await?;
        let coll = check_collection(&ss).await?;
        let (unlocked, locked) =
            search_items(&ss, coll.collection_path.as_str(), &namespace, &account).await?;
        if locked > 0 {
            return Err(if unlocked.is_empty() {
                SecretError::Locked
            } else {
                SecretError::Duplicate { unlocked: unlocked.len(), locked }
            });
        }
        if unlocked.is_empty() {
            return Err(SecretError::NotFound);
        }
        if unlocked.len() != 1 {
            return Err(SecretError::Duplicate { unlocked: unlocked.len(), locked: 0 });
        }
        let item = unlocked.into_iter().next().unwrap();
        if timeout(item.is_locked()).await? {
            return Err(SecretError::Locked);
        }
        timeout(item.set_secret(&secret, "text/plain")).await?;
        let stored = lookup_inner(&ss, coll.collection_path.as_str(), &namespace, &account).await?;
        match stored {
            Some(s) if s.as_slice() == secret.as_slice() => Ok(()),
            Some(_) => Err(SecretError::Indeterminate("updated secret mismatch".into())),
            None => Err(SecretError::Indeterminate("updated item disappeared".into())),
        }
    })
}

/// Delete a verified unique item and confirm confirmed absence after deletion.
/// Absent initially is a confirmed idempotent success; never deletes on duplicates.
pub(crate) fn delete_existing(namespace: &str, account: &str) -> Result<(), SecretError> {
    let namespace = namespace.to_string();
    let account = account.to_string();
    run_try(move || async move {
        let _guard = acquire_credentials_guard()?;
        let ss = connect().await?;
        let coll = check_collection(&ss).await?;
        let (unlocked, locked) =
            search_items(&ss, coll.collection_path.as_str(), &namespace, &account).await?;
        if locked > 0 {
            return Err(if unlocked.is_empty() {
                SecretError::Locked
            } else {
                SecretError::Duplicate { unlocked: unlocked.len(), locked }
            });
        }
        if unlocked.is_empty() {
            return Ok(());
        }
        if unlocked.len() != 1 {
            return Err(SecretError::Duplicate { unlocked: unlocked.len(), locked: 0 });
        }
        let item = unlocked.into_iter().next().unwrap();
        if timeout(item.is_locked()).await? {
            return Err(SecretError::Locked);
        }
        timeout(item.delete()).await?;
        let (after_unlocked, after_locked) =
            search_items(&ss, coll.collection_path.as_str(), &namespace, &account).await?;
        if after_unlocked.is_empty() && after_locked == 0 {
            Ok(())
        } else if after_unlocked.len() + after_locked > 0 {
            Err(SecretError::Indeterminate(
                "record still present after delete".into(),
            ))
        } else {
            Ok(())
        }
    })
}

// ---------------- durable local App Lock marker ----------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MarkerState {
    Disabled,
    PendingCreate,
    Configured,
    PendingDelete,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Marker {
    pub version: u8,
    pub state: MarkerState,
    pub id: Option<String>,
}

const MARKER_NAME: &str = "applock.marker";
const MARKER_VERSION: u8 = 1;

pub(crate) fn valid_binding_id(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|u| u.to_string() == id)
}

pub(crate) fn read_marker(data_dir: &Path) -> Result<Option<Marker>, String> {
    let path = data_dir.join(MARKER_NAME);
    let mut file = match OpenOptions::new()
        .read(true)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK | nix::libc::O_CLOEXEC)
        .open(&path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("marker read: {e}")),
    };
    let meta = file.metadata().map_err(|e| format!("marker metadata: {e}"))?;
    if !meta.is_file()
        || meta.uid() != unsafe { nix::libc::geteuid() }
        || meta.nlink() != 1
        || meta.permissions().mode() & 0o7777 != 0o600
        || meta.len() > 4096
    {
        return Err("marker file permissions or type are unsafe".into());
    }
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut file)
        .take(4097)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("marker read: {e}"))?;
    let marker: Marker = serde_json::from_slice(&bytes).map_err(|e| format!("marker malformed: {e}"))?;
    if marker.version != MARKER_VERSION {
        return Err("marker version unsupported".into());
    }
    let id_valid = marker.id.as_deref().is_some_and(valid_binding_id);
    let ok = match marker.state {
        MarkerState::Disabled => marker.id.is_none(),
        MarkerState::PendingCreate | MarkerState::Configured | MarkerState::PendingDelete => id_valid,
    };
    if !ok {
        return Err("marker state/id inconsistent".into());
    }
    Ok(Some(marker))
}

pub(crate) fn write_marker(data_dir: &Path, marker: &Marker) -> Result<(), SecretError> {
    if marker.version != MARKER_VERSION {
        return Err(SecretError::Malformed("marker version".into()));
    }
    fs::create_dir_all(data_dir).map_err(|e| SecretError::Guard(e.to_string()))?;
    let dir_meta = fs::symlink_metadata(data_dir).map_err(|e| SecretError::Guard(e.to_string()))?;
    if !dir_meta.is_dir() || dir_meta.uid() != unsafe { nix::libc::geteuid() } {
        return Err(SecretError::Guard("unsafe app data directory".into()));
    }
    let tmp_name = format!(".{MARKER_NAME}.{}.tmp", uuid::Uuid::new_v4());
    let tmp_path = data_dir.join(&tmp_name);
    let final_path = data_dir.join(MARKER_NAME);
    let bytes = serde_json::to_vec(marker).map_err(|e| SecretError::Malformed(e.to_string()))?;
    let result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_CLOEXEC)
            .open(&tmp_path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, &final_path)?;
        File::open(data_dir)?.sync_all()?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result.map_err(|e| SecretError::Indeterminate(format!("marker write: {e}")))
}

// Keep unused helper imports warning-free on non-test builds.
#[allow(dead_code)]
fn _assert_send_sync() {
    fn check<T: Send + Sync>() {}
    check::<SecretError>();
    let _ = std::mem::size_of::<&File>();
    let _ = std::mem::size_of::<&dyn AsRawFd>();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn real_enabled() -> bool {
        std::env::var("FERNRUF_REAL_KEYRING").as_deref() == Ok("1")
    }

    #[test]
    fn real_provider_crud_duplicates_lock_and_marker() {
        if !real_enabled() {
            return;
        }
        let ns = "com.dimadr.fernruf.s2-test";
        let acct = format!("acc-{}", uuid::Uuid::new_v4());
        assert!(matches!(lookup(ns, &acct), Ok(None)));
        create_exclusive(ns, &acct, b"secret-one", "S2 test item").unwrap();
        assert_eq!(lookup(ns, &acct).unwrap().unwrap().as_slice(), b"secret-one");
        assert!(matches!(
            create_exclusive(ns, &acct, b"secret-two", "S2 test item 2"),
            Err(SecretError::Duplicate { unlocked: 1, locked: 0 })
        ));
        assert_eq!(lookup(ns, &acct).unwrap().unwrap().as_slice(), b"secret-one");
        update_existing(ns, &acct, b"secret-updated").unwrap();
        assert_eq!(lookup(ns, &acct).unwrap().unwrap().as_slice(), b"secret-updated");
        delete_existing(ns, &acct).unwrap();
        assert!(matches!(lookup(ns, &acct), Ok(None)));
        delete_existing(ns, &acct).unwrap();

        let dup_acct = format!("dup-{}", uuid::Uuid::new_v4());
        create_exclusive(ns, &dup_acct, b"one", "S2 dup").unwrap();
        raw_create_item(ns, &dup_acct, b"two");
        assert!(matches!(
            lookup(ns, &dup_acct),
            Err(SecretError::Duplicate { unlocked: 2, locked: 0 })
        ));
        assert!(matches!(update_existing(ns, &dup_acct, b"x"), Err(SecretError::Duplicate { .. })));
        assert!(matches!(delete_existing(ns, &dup_acct), Err(SecretError::Duplicate { .. })));

        let dir = std::env::temp_dir().join(format!("fernruf-marker-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        assert!(read_marker(&dir).unwrap().is_none());
        let id = uuid::Uuid::new_v4().to_string();
        let pending = Marker { version: 1, state: MarkerState::PendingCreate, id: Some(id.clone()) };
        write_marker(&dir, &pending).unwrap();
        assert_eq!(read_marker(&dir).unwrap().unwrap(), pending);
        let configured = Marker { version: 1, state: MarkerState::Configured, id: Some(id.clone()) };
        write_marker(&dir, &configured).unwrap();
        assert_eq!(read_marker(&dir).unwrap().unwrap(), configured);
        let disabled = Marker { version: 1, state: MarkerState::Disabled, id: None };
        write_marker(&dir, &disabled).unwrap();
        assert_eq!(read_marker(&dir).unwrap().unwrap(), disabled);
        fs::write(dir.join(MARKER_NAME), b"{bad").unwrap();
        assert!(read_marker(&dir).is_err());
        let _ = fs::remove_dir_all(&dir);

        let restore_ns = "com.dimadr.fernruf.ssh-restore";
        let restore_acct = "journal-v1";
        let _ = delete_existing(restore_ns, restore_acct);
        let key32 = [0x5au8; 32];
        create_exclusive(restore_ns, restore_acct, &key32, "Restore key").unwrap();
        assert_eq!(lookup(restore_ns, restore_acct).unwrap().unwrap().as_slice(), &key32);
        assert!(matches!(create_exclusive(restore_ns, restore_acct, &key32, "Restore key"),
            Err(SecretError::Duplicate { .. })));
        delete_existing(restore_ns, restore_acct).unwrap();
        assert!(matches!(lookup(restore_ns, restore_acct), Ok(None)));
        delete_existing(restore_ns, restore_acct).unwrap();

        let upload_ns = "com.dimadr.fernruf.sftp-upload";
        let upload_acct = format!("upload-{}", uuid::Uuid::new_v4());
        create_exclusive(upload_ns, &upload_acct, &key32, "SFTP recovery key").unwrap();
        assert_eq!(lookup(upload_ns, &upload_acct).unwrap().unwrap().as_slice(), &key32);
        delete_existing(upload_ns, &upload_acct).unwrap();
        assert!(matches!(lookup(upload_ns, &upload_acct), Ok(None)));
        create_exclusive(restore_ns, &upload_acct, b"other", "other namespace").unwrap();
        assert!(matches!(lookup(upload_ns, &upload_acct), Ok(None)));
        delete_existing(restore_ns, &upload_acct).unwrap();

        let lock_acct = format!("lock-{}", uuid::Uuid::new_v4());
        create_exclusive(ns, &lock_acct, b"locked-secret", "S2 lock").unwrap();
        raw_lock_collection();
        assert!(matches!(lookup(ns, &lock_acct), Err(SecretError::Locked)));
        assert!(lookup_with_explicit_unlock(ns, &lock_acct).is_err());
        assert!(matches!(create_exclusive(ns, &lock_acct, b"x", "x"), Err(SecretError::Locked)));
        assert!(matches!(update_existing(ns, &lock_acct, b"x"), Err(SecretError::Locked)));
        assert!(matches!(delete_existing(ns, &lock_acct), Err(SecretError::Locked)));
    }

    #[test]
    fn mock_timeout_is_indeterminate_bounded() {
        if std::env::var("FERNRUF_MOCK_TIMEOUT").as_deref() != Ok("1") {
            return;
        }
        let start = std::time::Instant::now();
        let result = lookup("com.dimadr.fernruf.s2-test", "timeout");
        let elapsed = start.elapsed();
        assert!(matches!(result, Err(SecretError::Timeout)), "got {result:?}");
        assert!(elapsed < Duration::from_secs(5), "timeout took {elapsed:?}");
    }

    fn raw_create_item(ns: &str, acct: &str, secret: &[u8]) {
        let ns = ns.to_string();
        let acct = acct.to_string();
        let secret = secret.to_vec();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let ss = SecretService::connect(EncryptionType::Dh).await.unwrap();
            let coll = ss.get_default_collection().await.unwrap();
            let attrs = HashMap::from([
                ("service", ns.as_str()),
                ("account", acct.as_str()),
                ("xdg:schema", SCHEMA),
            ]);
            coll.create_item("S2 raw duplicate", attrs, &secret, false, "text/plain").await.unwrap();
        });
    }

    fn raw_lock_collection() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let ss = SecretService::connect(EncryptionType::Dh).await.unwrap();
            let coll = ss.get_default_collection().await.unwrap();
            coll.lock().await.unwrap();
        });
    }
}
