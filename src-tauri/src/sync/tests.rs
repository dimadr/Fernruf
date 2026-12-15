use super::*;
use crate::sync::model::{GroupInput, ProfileInput, Record, SCHEMA_VERSION};
use crate::sync::transport::{LocalRemote, LockFault};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, SystemTime},
};
#[cfg(unix)]
use tokio::process::Command;

struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "omny-sync-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }
    fn dir(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir(&path).unwrap();
        path
    }
    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn check(test: impl std::future::Future<Output = ()>) {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap()
        .block_on(test);
}

fn fixture_endpoint() -> Endpoint {
    Endpoint {
        hostname: "fixture.invalid".into(),
        port: 22,
        user: "tester".into(),
        route: "fixture".into(),
    }
}

fn config(remote: &Path) -> SyncConfig {
    SyncConfig {
        enabled: true,
        host: "127.0.0.1".into(),
        remote_path: remote.to_str().unwrap().into(),
    }
}

async fn store(temp: &Temp, name: &str, remote: &Path) -> Store {
    let store = Store::open(&temp.dir(name)).unwrap();
    store.save_settings(config(remote)).await.unwrap();
    store
}

fn input(profiles: &[(&str, Option<&str>)], settings: Value) -> LocalStateInput {
    LocalStateInput {
        authoritative: true,
        profiles: profiles
            .iter()
            .map(|(alias, group)| ProfileInput {
                alias: (*alias).into(),
                group: group.map(|name| Some(model::stable_id("group", name))),
            })
            .collect(),
        groups: Some(vec![]),
        favourites: vec![],
        discovered: Default::default(),
        settings: serde_json::from_value(settings).unwrap(),
        workspaces: None,
    }
}

async fn sync(
    store: &Store,
    remote: &mut Transport,
    state: LocalStateInput,
    passphrase: &str,
    now: i64,
) -> Result<SyncOutcome, String> {
    let data = store.load().await.unwrap();
    let (_tx, mut stop) = tokio::sync::watch::channel(());
    execute(
        store,
        remote,
        &fixture_endpoint(),
        data,
        state,
        Passphrases::new(Arc::new(Zeroizing::new(passphrase.into())), None).unwrap(),
        now,
        &mut stop,
    )
    .await
}

#[test]
fn minimum_applies_to_creation_and_rotation_but_not_legacy_containers() {
    check(async {
        let temp = Temp::new();
        let path = temp.file("sync.bin");
        let store = store(&temp, "device", &path).await;
        let mut remote = local();
        let input = || input(&[("sample", None)], json!({}));
        let short = "é".repeat(NEW_PASSPHRASE_MINIMUM - 1);
        let allowed = "𐐷".repeat(NEW_PASSPHRASE_MINIMUM);
        assert_eq!(
            sync(&store, &mut remote, input(), &short, 10)
                .await
                .unwrap_err(),
            SHORT_PASSPHRASE
        );
        assert!(!path.exists());
        assert!(store.load().await.unwrap().state_token.is_none());
        let (_tx, mut stop) = tokio::sync::watch::channel(());
        let cannot_rotate = execute(
            &store,
            &mut remote,
            &fixture_endpoint(),
            store.load().await.unwrap(),
            input(),
            Passphrases::new(
                Arc::new(Zeroizing::new(short.clone())),
                Some(Zeroizing::new(allowed.clone())),
            )
            .unwrap(),
            11,
            &mut stop,
        )
        .await;
        assert_eq!(cannot_rotate.unwrap_err(), MISSING_ROTATION_CONTAINER);
        assert!(!path.exists());
        assert!(
            sync(&store, &mut remote, input(), &allowed, 11)
                .await
                .unwrap()
                .published
        );
        let published = fs::read(&path).unwrap();
        assert!(crypto::open(allowed.as_bytes(), &published).is_ok());
        assert!(
            sync(&store, &mut remote, input(), "wrong", 12)
                .await
                .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), published);

        // A container produced before the policy continues to open and accept ordinary changes.
        let legacy_path = temp.file("legacy.bin");
        let legacy = self::store(&temp, "legacy", &legacy_path).await;
        let payload = Payload::new(1, 1, &Uuid::new_v4().to_string(), []);
        fs::write(&legacy_path, crypto::seal(b"legacy", &payload).unwrap()).unwrap();
        let change = sync(&legacy, &mut remote, input(), "legacy", 13)
            .await
            .unwrap();
        assert!(change.published);
        let before = fs::read(&legacy_path).unwrap();
        let local_before = legacy.load().await.unwrap().state_token;
        let old = Arc::new(Zeroizing::new("legacy".to_string()));
        assert!(
            matches!(Passphrases::new(old.clone(), Some(Zeroizing::new(short))), Err(error) if error == SHORT_PASSPHRASE)
        );
        assert_eq!(fs::read(&legacy_path).unwrap(), before);

        let mut failing = Transport::Local(LocalRemote {
            fail_write: true,
            ..Default::default()
        });
        let cannot_publish = execute(
            &legacy,
            &mut failing,
            &fixture_endpoint(),
            legacy.load().await.unwrap(),
            input(),
            Passphrases::new(old.clone(), Some(Zeroizing::new(allowed.clone()))).unwrap(),
            14,
            &mut stop,
        )
        .await;
        assert!(cannot_publish.is_err());
        assert_eq!(fs::read(&legacy_path).unwrap(), before);
        for (old, accepted) in [
            (Arc::new(Zeroizing::new("wrong".to_string())), false),
            (old, true),
        ] {
            let change = execute(
                &legacy,
                &mut remote,
                &fixture_endpoint(),
                legacy.load().await.unwrap(),
                input(),
                Passphrases::new(old, Some(Zeroizing::new(allowed.clone()))).unwrap(),
                14,
                &mut stop,
            )
            .await;
            assert_eq!(change.is_ok(), accepted);
            if !accepted {
                assert_eq!(fs::read(&legacy_path).unwrap(), before);
            }
        }
        let after = fs::read(&legacy_path).unwrap();
        assert!(crypto::open(b"legacy", &after).is_err());
        let before = crypto::open(b"legacy", &before).unwrap();
        let after = crypto::open(allowed.as_bytes(), &after).unwrap();
        assert_eq!(
            serde_json::to_value(before).unwrap(),
            serde_json::to_value(after).unwrap()
        );
        assert_eq!(legacy.load().await.unwrap().state_token, local_before);
    });
}

fn local() -> Transport {
    Transport::Local(LocalRemote::default())
}

#[test]
fn two_clients_publish_pull_and_never_store_plaintext() {
    check(async {
        let temp = Temp::new();
        let remote_path = temp.file("sync.bin");
        let a = store(&temp, "a", &remote_path).await;
        let b = store(&temp, "b", &remote_path).await;
        let passphrase = "correct horse battery staple";
        let marker = "unique-secret-alias-9f3a";

        let mut state = input(
            &[(marker, None)],
            json!({
                "theme": "dark",
                "monitor_interval": 30,
                "monitor_enabled": [marker],
            }),
        );
        state.groups.as_mut().unwrap().push(GroupInput {
            id: None,
            name: "Production".into(),
            parent: None,
        });
        let first = sync(&a, &mut local(), state, passphrase, 100)
            .await
            .unwrap();
        assert!(first.published);
        assert_eq!(first.status.state.profiles.len(), 1);
        assert_eq!(first.status.state.groups[0].name, "Production");

        let bytes = fs::read(&remote_path).unwrap();
        assert!(!bytes.windows(marker.len()).any(|w| w == marker.as_bytes()));
        assert!(
            !bytes
                .windows(passphrase.len())
                .any(|w| w == passphrase.as_bytes())
        );

        let second = sync(&b, &mut local(), input(&[], json!({})), passphrase, 101)
            .await
            .unwrap();
        assert!(!second.published);
        assert_eq!(second.status.state.profiles[0].alias, marker);
        assert_eq!(second.status.state.groups[0].name, "Production");
        assert_eq!(
            second.status.state.settings.get("theme"),
            Some(&json!("dark"))
        );
        assert_eq!(second.status.last_success, Some(101));
    });
}

#[test]
fn concurrent_edit_is_a_conflict_and_resolution_keeps_both_choices() {
    check(async {
        let temp = Temp::new();
        let remote_path = temp.file("sync.bin");
        let a = store(&temp, "a", &remote_path).await;
        let b = store(&temp, "b", &remote_path).await;
        let pass = "shared passphrase";
        let initial = input(&[("host1", None)], json!({}));

        sync(&a, &mut local(), initial, pass, 100).await.unwrap();
        sync(
            &b,
            &mut local(),
            input(&[("host1", None)], json!({})),
            pass,
            101,
        )
        .await
        .unwrap();

        sync(
            &a,
            &mut local(),
            input(&[("host1", Some("prod"))], json!({})),
            pass,
            102,
        )
        .await
        .unwrap();

        let conflicted = sync(
            &b,
            &mut local(),
            input(&[("host1", Some("staging"))], json!({})),
            pass,
            103,
        )
        .await
        .unwrap();
        assert!(!conflicted.published);
        assert_eq!(conflicted.status.conflicts.len(), 1);
        assert_eq!(
            conflicted.status.state.profiles[0].group.as_deref(),
            Some(model::stable_id("group", "staging").as_str())
        );

        let bytes = fs::read(&remote_path).unwrap();
        let remote = crypto::open(pass.as_bytes(), &bytes).unwrap();
        assert_eq!(
            remote.records[0].data.as_ref().unwrap().get("group"),
            Some(&json!(model::stable_id("group", "prod")))
        );

        // The remote choice replaces the local one and stops being a conflict.
        b.resolve(conflicted.status.conflicts[0].id.clone(), true, now())
            .await
            .unwrap();
        let resolved = sync(
            &b,
            &mut local(),
            input(&[("host1", Some("prod"))], json!({})),
            pass,
            104,
        )
        .await
        .unwrap();
        assert!(resolved.status.conflicts.is_empty());
        assert_eq!(
            resolved.status.state.profiles[0].group.as_deref(),
            Some(model::stable_id("group", "prod").as_str())
        );
    });
}

#[test]
fn deletions_propagate_as_tombstones_not_as_missing_records() {
    check(async {
        let temp = Temp::new();
        let remote_path = temp.file("sync.bin");
        let a = store(&temp, "a", &remote_path).await;
        let b = store(&temp, "b", &remote_path).await;
        let pass = "delete passphrase";

        sync(
            &a,
            &mut local(),
            input(&[("old-host", None)], json!({})),
            pass,
            100,
        )
        .await
        .unwrap();
        sync(
            &b,
            &mut local(),
            input(&[("old-host", None)], json!({})),
            pass,
            101,
        )
        .await
        .unwrap();

        let deleted = sync(&a, &mut local(), input(&[], json!({})), pass, 102)
            .await
            .unwrap();
        assert!(deleted.published);
        assert!(deleted.status.state.profiles.is_empty());

        let pulled = sync(
            &b,
            &mut local(),
            input(&[("old-host", None)], json!({})),
            pass,
            103,
        )
        .await
        .unwrap();
        assert!(pulled.status.state.profiles.is_empty());

        let bytes = fs::read(&remote_path).unwrap();
        let payload = crypto::open(pass.as_bytes(), &bytes).unwrap();
        assert!(payload.records.iter().all(|record| record.deleted));
        assert!(payload.records.iter().all(|record| record.data.is_none()));
    });
}

#[test]
fn wrong_passphrase_corruption_and_server_failures_preserve_local_data() {
    check(async {
        let temp = Temp::new();
        let remote_path = temp.file("sync.bin");
        let a = store(&temp, "a", &remote_path).await;
        let b = store(&temp, "b", &remote_path).await;
        let pass = "right passphrase";

        sync(
            &a,
            &mut local(),
            input(&[("host1", None)], json!({})),
            pass,
            100,
        )
        .await
        .unwrap();
        let good = fs::read(&remote_path).unwrap();

        let wrong = sync(
            &b,
            &mut local(),
            input(&[("host2", None)], json!({})),
            "wrong passphrase",
            101,
        )
        .await
        .unwrap_err();
        assert!(wrong.contains("парольная фраза"));
        assert_eq!(fs::read(&remote_path).unwrap(), good);
        let untouched = b.load().await.unwrap();
        assert!(untouched.records.is_empty());
        assert_eq!(untouched.last_success, None);

        fs::write(&remote_path, b"not an encrypted container").unwrap();
        let corrupted = sync(
            &b,
            &mut local(),
            input(&[("host2", None)], json!({})),
            pass,
            102,
        )
        .await
        .unwrap_err();
        assert!(corrupted.contains("Повреждённый"));
        assert_eq!(
            fs::read(&remote_path).unwrap(),
            b"not an encrypted container"
        );
        assert!(b.load().await.unwrap().records.is_empty());

        fs::write(&remote_path, &good).unwrap();
        let mut failing = LocalRemote::default();
        failing.fail_read = true;
        assert!(
            sync(
                &b,
                &mut Transport::Local(failing),
                input(&[], json!({})),
                pass,
                103
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read(&remote_path).unwrap(), good);
        assert!(b.load().await.unwrap().records.is_empty());
    });
}

#[test]
fn interrupted_publish_leaves_the_previous_container_and_no_temp_files() {
    check(async {
        let temp = Temp::new();
        let remote_path = temp.file("sync.bin");
        let a = store(&temp, "a", &remote_path).await;
        let pass = "publish passphrase";
        sync(
            &a,
            &mut local(),
            input(&[("host1", None)], json!({})),
            pass,
            100,
        )
        .await
        .unwrap();
        let before = fs::read(&remote_path).unwrap();
        let before_data = a.load().await.unwrap();

        let mut remote = LocalRemote::default();
        remote.fail_write = true;
        let error = sync(
            &a,
            &mut Transport::Local(remote),
            input(&[("host1", Some("newgroup"))], json!({"theme": "light"})),
            pass,
            101,
        )
        .await
        .unwrap_err();
        assert!(error.contains("соединение прервано"));
        assert_eq!(fs::read(&remote_path).unwrap(), before);
        let after = a.load().await.unwrap();
        assert_eq!(after.last_success, before_data.last_success);
        assert_eq!(after.records.len(), before_data.records.len());
        let temp_files = fs::read_dir(&temp.0)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(temp_files, 0);
    });
}

#[test]
fn disabled_sync_never_touches_the_network() {
    check(async {
        let temp = Temp::new();
        let store = Store::open(&temp.dir("a")).unwrap();
        let remote = LocalRemote::default();
        let ops = remote.ops.clone();
        let mut transport = Transport::Local(remote);
        let error = sync(
            &store,
            &mut transport,
            input(&[("host1", None)], json!({})),
            "passphrase",
            100,
        )
        .await
        .unwrap_err();
        assert!(error.contains("отключена"));
        assert_eq!(ops.load(Ordering::Relaxed), 0);
        assert!(store.load().await.unwrap().records.is_empty());
        assert!(!temp.file("sync.bin").exists());
    });
}

#[test]
fn locks_exclude_other_clients_even_with_old_timestamps() {
    check(async {
        let temp = Temp::new();
        let path = temp.file("sync.bin");
        let path = path.to_str().unwrap();
        let lock = temp.file("sync.bin.lock");
        let owner = Uuid::new_v4().to_string();
        let other = Uuid::new_v4().to_string();
        let mut transport = local();
        transport
            .acquire_lock(path, &owner, Duration::ZERO)
            .await
            .unwrap();
        transport
            .acquire_lock(path, &owner, Duration::ZERO)
            .await
            .unwrap();
        assert!(
            transport
                .acquire_lock(path, &other, Duration::ZERO)
                .await
                .is_err()
        );
        let marker = fs::read(&lock).unwrap();
        transport.release_lock(path, &other).await.unwrap();
        transport.recover_lock(path, &other).await.unwrap();
        assert_eq!(fs::read(&lock).unwrap(), marker);
        transport.release_lock(path, &owner).await.unwrap();
        transport.release_lock(path, &owner).await.unwrap();

        fs::write(&lock, b"legacy-owner").unwrap();
        let old = SystemTime::now() - Duration::from_secs(3600);
        // Windows rejects FILE_WRITE_ATTRIBUTES on a read-only handle.
        #[cfg(windows)]
        let opened = fs::OpenOptions::new().write(true).open(&lock).unwrap();
        #[cfg(not(windows))]
        let opened = fs::File::open(&lock).unwrap();
        opened.set_modified(old).unwrap();
        assert!(
            transport
                .acquire_lock(path, &other, Duration::ZERO)
                .await
                .is_err()
        );
        transport.recover_lock(path, &other).await.unwrap();
        assert_eq!(fs::read(&lock).unwrap(), b"legacy-owner");
        fs::remove_file(&lock).unwrap();

        // A pre-upgrade lock with no marker cannot be attributed safely.
        fs::create_dir(&lock).unwrap();
        transport.recover_lock(path, &owner).await.unwrap();
        transport.recover_lock(path, &owner).await.unwrap();
        assert!(
            transport
                .acquire_lock(path, &other, Duration::ZERO)
                .await
                .is_err()
        );
        assert!(lock.is_dir());
    });
}

#[test]
fn legacy_rmdir_failure_cannot_block_a_new_owner() {
    check(async {
        let temp = Temp::new();
        let path = temp.file("sync.bin");
        let lock = temp.dir("sync.bin.lock");
        let owner = Uuid::new_v4().to_string();
        fs::write(lock.join(&owner), []).unwrap();
        fs::write(&path, b"published container").unwrap();
        let path = path.to_str().unwrap();
        let mut first = Transport::Local(LocalRemote {
            fault: Some(LockFault::LegacyRmdir),
            ..LocalRemote::default()
        });
        assert!(first.release_lock(path, &owner).await.is_err());
        assert!(!lock.exists());
        let retired = temp.file(&format!("sync.bin.lock.released-{owner}"));
        assert!(retired.is_dir());
        assert!(!retired.join(&owner).exists());

        let mut second = local();
        let next = Uuid::new_v4().to_string();
        second
            .acquire_lock(path, &next, Duration::ZERO)
            .await
            .unwrap();
        let marker = fs::read(&lock).unwrap();
        for _ in 0..2 {
            first.recover_lock(path, &owner).await.unwrap();
        }
        assert_eq!(fs::read(&lock).unwrap(), marker);
        assert!(retired.is_dir());
        assert_eq!(fs::read(path).unwrap(), b"published container");
        second.release_lock(path, &next).await.unwrap();
    });
}

#[test]
fn same_token_can_retry_when_marker_write_was_interrupted() {
    check(async {
        let temp = Temp::new();
        let path = temp.file("sync.bin");
        let path = path.to_str().unwrap();
        let owner = Uuid::new_v4().to_string();
        let mut transport = Transport::Local(LocalRemote {
            fault: Some(LockFault::MarkerWrite),
            ..LocalRemote::default()
        });
        assert!(
            transport
                .acquire_lock(path, &owner, Duration::ZERO)
                .await
                .is_err()
        );
        transport
            .acquire_lock(path, &owner, Duration::ZERO)
            .await
            .unwrap();
        transport.release_lock(path, &owner).await.unwrap();
        assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 0);
    });
}

#[test]
fn durable_intent_survives_lock_request_failures_and_recovery_is_repeatable() {
    check(async {
        for fault in [
            LockFault::BeforeAcquire,
            LockFault::MarkerWrite,
            LockFault::AcquireReply,
            LockFault::ReleaseReply,
        ] {
            let temp = Temp::new();
            let path = temp.file("sync.bin");
            let store = store(&temp, "device", &path).await;
            let cfg = store.load().await.unwrap().config;
            let intent = intent_key(&cfg, &fixture_endpoint()).unwrap();
            let input = || input(&[("test-host", None)], json!({}));
            sync(&store, &mut local(), input(), "fixture test phrase", 10)
                .await
                .unwrap();
            let published = fs::read(&path).unwrap();
            let release_reply_lost = fault == LockFault::ReleaseReply;
            let mut first = Transport::Local(LocalRemote {
                fault: Some(fault),
                ..LocalRemote::default()
            });
            assert!(
                sync(&store, &mut first, input(), "fixture test phrase", 11)
                    .await
                    .is_err()
            );
            let owner = store.lock_intent(intent.clone()).await.unwrap().unwrap();
            let path = path.to_str().unwrap();
            let foreign = Uuid::new_v4().to_string();
            let mut second = local();
            if release_reply_lost {
                second
                    .acquire_lock(path, &foreign, Duration::ZERO)
                    .await
                    .unwrap();
            }
            for _ in 0..2 {
                first.recover_lock(path, &owner).await.unwrap();
            }
            if release_reply_lost {
                assert!(
                    first
                        .acquire_lock(path, &owner, Duration::ZERO)
                        .await
                        .is_err()
                );
                second.release_lock(path, &foreign).await.unwrap();
            }
            sync(&store, &mut second, input(), "fixture test phrase", 12)
                .await
                .unwrap();
            assert!(store.lock_intent(intent).await.unwrap().is_none());
            assert_eq!(fs::read(path).unwrap(), published);
        }
    });
}

#[test]
fn cancelled_sync_releases_or_leaves_recoverable_intent() {
    check(async {
        for close in [false, true] {
            let temp = Temp::new();
            let path = temp.file("sync.bin");
            let service = Service::at(Ok(temp.dir("service")));
            let store = service.store().unwrap();
            let cfg = config(&path);
            store.save_settings(cfg.clone()).await.unwrap();
            let (entered, waiting) = tokio::sync::oneshot::channel();
            let mut remote = Transport::Local(LocalRemote {
                hold_read: Some(entered),
                fault: close.then_some(LockFault::ReleaseReply),
                ..LocalRemote::default()
            });
            let mut stop = service.document().unwrap();
            let mut run = Box::pin(async {
                let _operation = service.operation().unwrap();
                execute(
                    store,
                    &mut remote,
                    &fixture_endpoint(),
                    store.load().await.unwrap(),
                    input(&[], json!({})),
                    Passphrases::new(Arc::new(Zeroizing::new("fixture test phrase".into())), None).unwrap(),
                    10,
                    &mut stop,
                )
                .await
            });
            tokio::select! {
                result = &mut run => panic!("sync completed before cancellation: {result:?}"),
                result = tokio::time::timeout(Duration::from_secs(2), waiting) => result.unwrap().unwrap(),
            }
            let started = std::time::Instant::now();
            service.invalidate(close);
            assert!(started.elapsed() < Duration::from_millis(150));
            assert_eq!(service.document().is_err(), close);
            assert!(run.await.is_err());
            assert!(current(&stop).is_err());
            service.drain().await;
            let intent = intent_key(&cfg, &fixture_endpoint()).unwrap();
            let pending = store.lock_intent(intent.clone()).await.unwrap();
            assert_eq!(pending.is_some(), close);
            assert!(!temp.file("sync.bin.lock").exists());
            assert!(!path.exists());
            if let Some(token) = pending {
                let path = path.to_str().unwrap();
                remote.recover_lock(path, &token).await.unwrap();
                remote.recover_lock(path, &token).await.unwrap();
            }
        }
    });
}

#[test]
fn release_deadline_leaves_a_lock_the_next_operation_can_recover() {
    check(async {
        let temp = Temp::new();
        let path = temp.file("sync.bin");
        let store = store(&temp, "device", &path).await;
        let mut transport = Transport::Local(LocalRemote {
            hold_release: true,
            ..LocalRemote::default()
        });
        let result = tokio::time::timeout(
            RELEASE_TIMEOUT + Duration::from_secs(5),
            sync(&store, &mut transport, input(&[], json!({})), "fixture test phrase", 10),
        )
        .await
        .unwrap();
        assert_eq!(
            result.unwrap_err(),
            "Истекло время освобождения блокировки SFTP"
        );
        assert!(temp.file("sync.bin.lock").is_file());
        assert!(
            sync(&store, &mut transport, input(&[], json!({})), "fixture test phrase", 11)
                .await
                .is_ok()
        );
        assert!(!temp.file("sync.bin.lock").exists());
    });
}

#[test]
fn recovery_fences_late_acquire_and_late_publication() {
    check(async {
        let temp = Temp::new();
        let path = temp.file("sync.bin");
        fs::write(&path, b"published container").unwrap();
        let path = path.to_str().unwrap();
        let lock = temp.file("sync.bin.lock");
        let owner = Uuid::new_v4().to_string();
        let marker = temp.file(&format!("sync.bin.lock.owner-{owner}"));
        let stage = temp.file(&format!("sync.bin.tmp-{owner}"));
        fs::write(&marker, format!("fernruf-sync-lock:{owner}")).unwrap();
        let mut transport = local();
        transport.recover_lock(path, &owner).await.unwrap();
        assert!(fs::hard_link(&marker, &lock).is_err());
        transport
            .acquire_lock(path, &owner, Duration::ZERO)
            .await
            .unwrap();
        fs::write(&stage, b"late publication").unwrap();
        transport.recover_lock(path, &owner).await.unwrap();
        transport.recover_lock(path, &owner).await.unwrap();
        assert!(fs::rename(stage, path).is_err());
        assert_eq!(fs::read(path).unwrap(), b"published container");
    });
}

#[cfg(unix)]
#[test]
fn real_sftp_server_round_trip_and_atomic_replace() {
    check(async {
        let temp = Temp::new();
        let server = [
            "/usr/libexec/sftp-server",
            "/usr/lib/openssh/sftp-server",
            "/usr/lib/ssh/sftp-server",
        ]
        .into_iter()
        .find(|path| Path::new(path).is_file())
        .expect("system OpenSSH sftp-server");
        let path = temp.file("sync.bin");
        let path = path.to_str().unwrap();
        let connect = || {
            let mut command = Command::new(server);
            command.arg("-d").arg(&temp.0);
            async move { Transport::Sftp(SftpRemote::spawn_for_test(command).await.unwrap()) }
        };
        let mut transport = connect().await;
        let mut second = connect().await;
        let owner = Uuid::new_v4().to_string();
        let other = Uuid::new_v4().to_string();
        let (first, next) = tokio::join!(
            transport.acquire_lock(path, &owner, Duration::ZERO),
            second.acquire_lock(path, &other, Duration::ZERO),
        );
        assert_ne!(first.is_ok(), next.is_ok());
        let (winner, token) = if first.is_ok() {
            (&mut transport, &owner)
        } else {
            (&mut second, &other)
        };
        assert_eq!(winner.read(path).await.unwrap(), None);
        winner
            .write_atomic(path, token, b"first encrypted container")
            .await
            .unwrap();
        assert_eq!(
            winner.read(path).await.unwrap().unwrap(),
            b"first encrypted container"
        );
        winner.write_atomic(path, token, b"second").await.unwrap();
        assert_eq!(winner.read(path).await.unwrap().unwrap(), b"second");
        winner.release_lock(path, token).await.unwrap();
        winner.recover_lock(path, token).await.unwrap();
        assert!(!temp.file("sync.bin.lock").exists());
        second.close().await.unwrap();
        let info = transport.test(path).await.unwrap();
        assert_eq!(info.container_size, Some(6));
        transport.close().await.unwrap();
    });
}

#[test]
fn ignored_local_fields_and_container_limits_fail_closed() {
    let value = json!({
        "authoritative": true,
        "profiles": [{"alias": "host1", "password": "super-secret", "private_key": "KEY"}],
        "settings": {"private_key": "KEY", "theme": "dark"},
        "password": "super-secret",
    });
    let input: LocalStateInput = serde_json::from_value(value).unwrap();
    let mut records = std::collections::BTreeMap::new();
    model::import_local(&mut records, input, 100).unwrap();
    let payload = Payload::new(
        1,
        100,
        &Uuid::new_v4().to_string(),
        records.values().map(|r| r.record.clone()),
    );
    let bytes = crypto::seal(b"pass", &payload).unwrap();
    assert!(!bytes.windows(12).any(|w| w == b"super-secret"));
    assert!(!bytes.windows(3).any(|w| w == b"KEY"));

    let mut too_many = payload.clone();
    too_many.schema_version = SCHEMA_VERSION;
    too_many.records = (0..model::MAX_RECORDS + 1)
        .map(|_| too_many.records[0].clone())
        .collect();
    assert!(too_many.validate().is_err());
    assert!(crypto::open(b"pass", &vec![0; 9 * 1024 * 1024]).is_err());
}

#[test]
fn old_window_cannot_submit_after_commit_and_local_lock_survives_reopen() {
    check(async {
        let temp = Temp::new();
        let db = temp.dir("state");
        let a = Store::open(&db).unwrap();
        let b = Store::open(&db).unwrap();
        let cfg = config(&temp.file("container"));
        a.save_settings(cfg.clone()).await.unwrap();
        let first = a.operation().unwrap();
        assert!(b.operation().is_err());
        let initial = a.load().await.unwrap().state_token;
        let result = sync(
            &a,
            &mut local(),
            input(&[("local", None)], json!({})),
            "fixture test phrase",
            10,
        )
        .await
        .unwrap();
        drop(first);
        let _lock = b.operation().unwrap();
        let current = b.load().await.unwrap();
        assert!(check_view(&current, &cfg, &initial).is_err());
        assert!(check_view(&current, &cfg, &result.status.state_token).is_ok());
        let mut other = cfg.clone();
        other.host = "other".into();
        assert!(check_view(&current, &other, &result.status.state_token).is_err());
        b.save_settings(other).await.unwrap();
        let changed = b.load().await.unwrap();
        assert!(changed.records.values().all(|r| r.base.is_none()));
        assert!(changed.last_revision.is_none());
        assert_eq!(changed.state().profiles.len(), 1);
    });
}

#[test]
fn recovery_after_owner_crash_only_reclaims_its_own_marker() {
    check(async {
        let temp = Temp::new();
        let path = temp.file("sync.bin");
        let s = store(&temp, "device", &path).await;
        let cfg = s.load().await.unwrap().config;
        let target =
            serde_json::to_string(&(&cfg.host, 22, "tester", &cfg.remote_path)).unwrap();
        let intent = format!("sync.lock.{}", model::stable_id("target", &target));
        let id = Uuid::new_v4().to_string();
        s.set_lock_intent(intent.clone(), Some(id.clone()))
            .await
            .unwrap();
        let mut transport = local();
        let lock = temp.dir("sync.bin.lock");
        fs::write(lock.join(&id), []).unwrap();
        transport
            .recover_lock(path.to_str().unwrap(), &Uuid::new_v4().to_string())
            .await
            .unwrap();
        assert!(temp.file("sync.bin.lock").join(&id).exists());
        drop(s);
        let reopened = Store::open(&temp.file("device")).unwrap();
        sync(
            &reopened,
            &mut transport,
            input(&[], json!({})),
            "fixture test phrase",
            12,
        )
        .await
        .unwrap();
        assert!(path.exists());
        assert!(!temp.file("sync.bin.lock").exists());
        assert!(reopened.lock_intent(intent).await.unwrap().is_none());
    });
}

#[test]
fn dashboard_without_group_editor_preserves_groups_and_imported_tombstones() {
    let mut records = std::collections::BTreeMap::new();
    let mut initial = input(&[("sample", Some("ops"))], json!({}));
    initial.groups.as_mut().unwrap().push(GroupInput {
        id: None,
        name: "ops".into(),
        parent: None,
    });
    model::import_local(&mut records, initial, 10).unwrap();
    let profile = model::stable_id("profile", "sample");
    let group = model::stable_id("group", "ops");
    let mut removed = input(&[], json!({}));
    removed.groups = None;
    model::import_local(&mut records, removed, 11).unwrap();
    assert!(records[&profile].record.deleted);
    let mut listing = input(&[("sample", None)], json!({}));
    listing.groups = None;
    listing.discovered.insert("sample".into());
    model::import_local(&mut records, listing, 12).unwrap();
    assert!(records[&profile].record.deleted);
    assert!(!records[&group].record.deleted);
    let mut add = input(&[("sample", None)], json!({}));
    add.groups = None;
    model::import_local(&mut records, add, 13).unwrap();
    assert!(!records[&profile].record.deleted);
}

#[test]
fn authenticated_rollback_preserves_newer_local_value_until_resolution() {
    check(async {
        let temp = Temp::new();
        let path = temp.file("sync.bin");
        let db = store(&temp, "device", &path).await;
        let mut transport = local();
        sync(
            &db,
            &mut transport,
            input(&[], json!({"theme":"dark"})),
            "fixture test phrase",
            10,
        )
        .await
        .unwrap();
        let old = fs::read(&path).unwrap();
        sync(
            &db,
            &mut transport,
            input(&[], json!({"theme":"light"})),
            "fixture test phrase",
            11,
        )
        .await
        .unwrap();
        fs::write(&path, &old).unwrap();
        let restored = sync(
            &db,
            &mut transport,
            input(&[], json!({"theme":"light"})),
            "fixture test phrase",
            12,
        )
        .await
        .unwrap();
        assert_eq!(restored.status.conflicts.len(), 1);
        assert_eq!(restored.status.state.settings["theme"], json!("light"));
        assert_eq!(fs::read(&path).unwrap(), old);
        db.resolve(restored.status.conflicts[0].id.clone(), false, 13)
            .await
            .unwrap();
        let published = sync(
            &db,
            &mut transport,
            input(&[], json!({"theme":"light"})),
            "fixture test phrase",
            14,
        )
        .await
        .unwrap();
        assert!(published.published && published.status.conflicts.is_empty());
    });
}

#[test]
fn legacy_sync_database_cannot_supply_port_or_user_to_new_connections() {
    check(async {
        let temp = Temp::new();
        let file = temp.file("old.sqlite3");
        let store = Store::open_path(file.clone()).unwrap();
        let db = rusqlite::Connection::open(file).unwrap();
        db.execute_batch("INSERT OR REPLACE INTO meta(key,value) VALUES
            ('sync.host','lab'), ('sync.port','2209'), ('sync.username','old-user'),
            ('sync.remote_path','/backup')").unwrap();
        let config = store.load().await.unwrap().config;
        let saved = serde_json::to_value(&config).unwrap();
        assert_eq!(saved["host"], "lab");
        assert!(saved.get("port").is_none() && saved.get("username").is_none());
        let command = crate::sftp::subsystem_command(&config.host, false).unwrap();
        let args: Vec<_> = command.as_std().get_args().collect();
        assert!(!args.iter().any(|arg| *arg == "-p" || *arg == "-l"));
    });
}

#[test]
fn forgotten_secrets_cannot_return_and_cache_is_scoped_to_destination() {
    let cfg = config(Path::new("/container"));
    let endpoint = fixture_endpoint();
    let mut different = fixture_endpoint();
    different.port = 2222;
    let mut cache = Secrets::default();
    let epoch = cache.generation;
    let secret = Arc::new(Zeroizing::new("synthetic".to_owned()));
    cache.remember(epoch, &cfg, &endpoint, secret.clone());
    assert!(cache.get(&cfg, &different).is_none());
    assert!(cache.get(&cfg, &endpoint).is_some());
    cache.clear();
    cache.remember(epoch, &cfg, &endpoint, secret);
    assert!(cache.get(&cfg, &endpoint).is_none());
}

#[test]
fn container_validation_catches_malformed_records_before_editing_sqlite() {
    let mut records = std::collections::BTreeMap::new();
    model::import_local(&mut records, input(&[("sample", None)], json!({})), 1).unwrap();
    let payload = Payload::new(
        1,
        1,
        &Uuid::new_v4().to_string(),
        records.into_values().map(|r| r.record),
    );
    assert!(payload.validate().is_ok());
    let mut broken = payload.clone();
    broken.records[0].version = u64::MAX;
    assert!(broken.validate().is_err());
    let mut broken = payload.clone();
    broken.records[0].data = Some(json!({"alias":"other"}));
    assert!(broken.validate().is_err());
    let mut broken = payload;
    broken.records[0].data = Some(json!({"alias":"sample","password":"fixture"}));
    assert!(broken.validate().is_err());
}

#[cfg(unix)]
#[test]
fn sync_files_are_private_and_explicit_default_port_is_honoured() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = Temp::new();
    let filename = tmp.file("sync.sqlite3");
    fs::write(&filename, []).unwrap();
    fs::set_permissions(&filename, fs::Permissions::from_mode(0o644)).unwrap();
    let _db = Store::open_path(filename.clone()).unwrap();
    for file in [
        filename,
        tmp.file("sync.sqlite3-wal"),
        tmp.file("sync.sqlite3-shm"),
    ] {
        assert_eq!(
            fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let command = crate::sftp::subsystem_command("fixture", false).unwrap();
    let args: Vec<_> = command.as_std().get_args().collect();
    assert!(!args.iter().any(|arg| *arg == "-p" || *arg == "-l"));
    assert!(args.contains(&std::ffi::OsStr::new("IdentitiesOnly=yes")));
}

#[test]
fn nested_groups_and_favourites_round_trip_between_clients() {
    check(async {
        let temp = Temp::new();
        let remote_path = temp.file("sync.bin");
        let a = store(&temp, "a", &remote_path).await;
        let b = store(&temp, "b", &remote_path).await;
        let pass = "correct horse battery staple";
        let parent = model::stable_id("group", "Прод");
        let child = Uuid::new_v4().to_string();

        let mut state = input(&[("web-1", Some("API")), ("db-1", None)], json!({}));
        state.groups = Some(vec![
            GroupInput { id: Some(parent.clone()), name: "Прод".into(), parent: None },
            GroupInput { id: Some(child.clone()), name: "API".into(), parent: Some(parent.clone()) },
        ]);
        // The client refers to the nested group by its id, not its name.
        state.profiles[0].group = Some(Some(child.clone()));
        state.favourites = vec!["db-1".into(), "web-1".into()];
        sync(&a, &mut local(), state, pass, 200).await.unwrap();

        let pulled = sync(&b, &mut local(), input(&[], json!({})), pass, 201).await.unwrap();
        let groups = &pulled.status.state.groups;
        assert_eq!(groups.len(), 2);
        let api = groups.iter().find(|g| g.name == "API").unwrap();
        assert_eq!(api.id, child);
        assert_eq!(api.parent.as_deref(), Some(parent.as_str()));
        let web = pulled.status.state.profiles.iter().find(|p| p.alias == "web-1").unwrap();
        assert_eq!(web.group.as_deref(), Some(child.as_str()), "nested group is kept by id");
        let db = pulled.status.state.profiles.iter().find(|p| p.alias == "db-1").unwrap();
        assert_eq!(db.group, None);
        assert_eq!(pulled.status.state.favourites, vec!["db-1".to_string(), "web-1".to_string()]);
    });
}

#[test]
fn removing_a_favourite_and_a_group_publishes_tombstones() {
    let mut records = std::collections::BTreeMap::new();
    let mut first = input(&[("web-1", Some("ops"))], json!({}));
    first.groups.as_mut().unwrap().push(GroupInput { id: None, name: "ops".into(), parent: None });
    first.favourites = vec!["web-1".into()];
    model::import_local(&mut records, first, 10).unwrap();
    let favourite = model::stable_id("favourite", "web-1");
    let group = model::stable_id("group", "ops");
    assert!(!records[&favourite].record.deleted);

    // Authoritative complete sets: whatever is absent becomes a tombstone.
    let mut second = input(&[("web-1", None)], json!({}));
    second.favourites = vec![];
    model::import_local(&mut records, second, 11).unwrap();
    assert!(records[&favourite].record.deleted);
    assert!(records[&favourite].record.data.is_none());
    assert!(records[&group].record.deleted, "group removed with the editor present");
    assert!(!records[&model::stable_id("profile", "web-1")].record.deleted);

    // A favourite record may carry nothing but a valid alias.
    let bad = Record {
        id: model::stable_id("favourite", "web-1"),
        kind: "favourite".into(),
        version: 1,
        updated_at: 1,
        deleted: false,
        data: Some(json!({"alias": "web-1", "group": "x"})),
    };
    let mut payload = Payload::new(1, 1, &Uuid::new_v4().to_string(), [bad]);
    assert!(payload.validate().is_err(), "extra fields are rejected");
    payload.records[0].data = Some(json!({"alias": "web-1"}));
    payload.records[0].id = model::stable_id("favourite", "other");
    assert!(payload.validate().is_err(), "alias must match the stable id");
}

#[test]
fn group_parent_must_be_a_valid_identifier() {
    let mut records = std::collections::BTreeMap::new();
    let mut state = input(&[], json!({}));
    state.groups = Some(vec![GroupInput {
        id: Some(Uuid::new_v4().to_string()),
        name: "nested".into(),
        parent: Some("not-a-uuid".into()),
    }]);
    assert!(model::import_local(&mut records, state, 10).is_err());

    let mut state = input(&[], json!({}));
    state.groups = Some(vec![
        GroupInput { id: Some(Uuid::new_v4().to_string()), name: "root".into(), parent: None },
    ]);
    model::import_local(&mut records, state, 11).unwrap();
    let root = records.values().find(|r| r.record.kind == "group").unwrap().record.id.clone();
    let mut state = input(&[], json!({}));
    state.groups = Some(vec![
        GroupInput { id: Some(Uuid::new_v4().to_string()), name: "child".into(), parent: Some(root.clone()) },
    ]);
    model::import_local(&mut records, state, 12).unwrap();
    let child = records.values().find(|r| r.record.data.as_ref().and_then(|d| d.get("name")) == Some(&json!("child"))).unwrap();
    assert_eq!(child.record.data.as_ref().unwrap().get("parent"), Some(&json!(root)));
}

#[test]
fn encrypted_workspace_sync_preserves_nested_layout_and_resolves_concurrent_edits() {
    check(async {
        let temp = Temp::new();
        let remote_path = temp.file("workspaces.bin");
        let a = store(&temp, "a", &remote_path).await;
        let b = store(&temp, "b", &remote_path).await;
        let passphrase = "synthetic workspace sync passphrase";
        let snapshot = crate::workspace_snapshot::example();
        let state_with = |snapshot| {
            let mut state = input(&[], json!({}));
            state.workspaces = Some(snapshot);
            state
        };

        // A v1 container is accepted and upgraded when a layout is first published.
        sync(&a, &mut local(), input(&[], json!({})), passphrase, 100)
            .await
            .unwrap();
        let legacy = crypto::open(passphrase.as_bytes(), &fs::read(&remote_path).unwrap()).unwrap();
        assert_eq!(legacy.schema_version, 1);
        sync(&a, &mut local(), state_with(snapshot.clone()), passphrase, 101)
            .await
            .unwrap();
        let encrypted = fs::read(&remote_path).unwrap();
        assert!(!encrypted.windows(b"sync-fixture-host".len()).any(|w| w == b"sync-fixture-host"));
        let payload = crypto::open(passphrase.as_bytes(), &encrypted).unwrap();
        assert_eq!(payload.schema_version, SCHEMA_VERSION);

        let pulled = sync(&b, &mut local(), input(&[], json!({})), passphrase, 102)
            .await
            .unwrap();
        assert!(!pulled.published);
        assert_eq!(pulled.status.state.workspaces, Some(snapshot.clone()));

        let mut edited = serde_json::to_value(snapshot).unwrap();
        edited["items"][1]["panes"]["root"]["ratio"] = json!(0.61);
        let remote: crate::workspace_snapshot::WorkspaceSnapshot =
            serde_json::from_value(edited.clone()).unwrap();
        edited["items"][1]["panes"]["root"]["ratio"] = json!(0.47);
        let here = serde_json::from_value(edited).unwrap();

        sync(&a, &mut local(), state_with(remote.clone()), passphrase, 103)
            .await
            .unwrap();
        let conflicted = sync(&b, &mut local(), state_with(here), passphrase, 104)
            .await
            .unwrap();
        let [conflict] = conflicted.status.conflicts.as_slice() else {
            panic!("expected exactly one conflict for the complete layout");
        };
        assert_eq!(conflict.kind, "workspaces");
        assert!(!conflicted.published);
        b.resolve(conflict.id.clone(), true, 105).await.unwrap();
        assert_eq!(b.load().await.unwrap().state().workspaces, Some(remote));
    });
}

#[test]
fn astra_alias_switch() {
    check(async {
        let temp = Temp::new();
        let mount = temp.dir("mounted");
        let archive = mount.join("data");
        let store = store(&temp, "client", &archive).await;
        let endpoint = |name: &str| Endpoint {
            hostname: name.into(),
            route: name.into(),
            ..fixture_endpoint()
        };
        async fn exchange(
            store: &Store,
            ep: &Endpoint,
            remote: &mut Transport,
        ) -> Result<SyncOutcome, String> {
            let (_tx, mut stop) = tokio::sync::watch::channel(());
            execute(
                store,
                remote,
                ep,
                store.load().await.unwrap(),
                input(&[], json!({})),
                Passphrases::new(
                    Arc::new(Zeroizing::new("synthetic passphrase".into())),
                    None,
                )
                .unwrap(),
                1,
                &mut stop,
            )
            .await
        }
        let mut cut = Transport::Local(LocalRemote {
            fault: Some(LockFault::AcquireReply),
            ..Default::default()
        });
        assert!(exchange(&store, &endpoint("a"), &mut cut).await.is_err());
        assert!(mount.join("data.lock").is_file());
        fs::rename(&mount, temp.file("server-a")).unwrap();
        fs::create_dir(&mount).unwrap();
        exchange(&store, &endpoint("b"), &mut local())
            .await
            .unwrap();
        fs::rename(&mount, temp.file("server-b")).unwrap();
        fs::rename(temp.file("server-a"), &mount).unwrap();
        exchange(&store, &endpoint("a"), &mut local())
            .await
            .unwrap();
        assert!(!mount.join("data.lock").exists());
    });
}

#[test]
fn astra_rotation_cleanup() {
    check(async {
        for lost_reply in [true, false] {
            let tmp = Temp::new();
            let service = Service::at(Ok(tmp.dir("device")));
            let store = service.store().unwrap();
            let path = tmp.file("container");
            let cfg = config(&path);
            store.save_settings(cfg.clone()).await.unwrap();
            let app = crate::applock::tests::app();
            let old = "old fixture phrase";
            let new = "new fixture phrase";
            let body = || input(&[("dummy", None)], json!({}));
            sync(store, &mut local(), body(), old, 1).await.unwrap();
            service.secrets.lock().unwrap().remember(
                0,
                &cfg,
                &fixture_endpoint(),
                Arc::new(Zeroizing::new(old.into())),
            );
            let token = store.load().await.unwrap().state_token;
            let remote = Transport::Local(LocalRemote {
                fault: lost_reply.then_some(LockFault::ReleaseReply),
                ..Default::default()
            });
            if !lost_reply {
                crate::astra_fault::arm("intent");
            }
            let run = |pass, replacement, remote| {
                sync_now_in(
                    &service,
                    body(),
                    pass,
                    replacement,
                    cfg.clone(),
                    token.clone(),
                    service.admit(&app).unwrap(),
                    Some((fixture_endpoint(), remote)),
                )
            };
            assert!(
                run(None, Some(Zeroizing::new(new.into())), remote)
                    .await
                    .is_err()
            );
            assert!(crypto::open(new.as_bytes(), &fs::read(&path).unwrap()).is_ok());
            assert!(service.secrets.lock().unwrap().cached.is_none());
            assert!(run(None, None, local()).await.is_err());
            run(Some(Zeroizing::new(new.into())), None, local())
                .await
                .unwrap();
        }
    });
}

#[test]
fn astra_admission_barrier() {
    use crate::applock::tests::{app, lock};
    use std::{sync::Barrier, time::Instant};
    for (quick, rotate) in [(false, false), (true, false), (false, true), (true, true)] {
        let tmp = Temp::new();
        let service = Service::at(Ok(tmp.dir("device")));
        let cfg = config(&tmp.file("container"));
        let app = app();
        app.setup("123456", 60, false, Instant::now()).unwrap();
        let gate = Barrier::new(2);
        let body = || input(&[("dummy", None)], json!({}));
        let pass = "old fixture phrase";
        check(async {
            let store = service.store().unwrap();
            store.save_settings(cfg.clone()).await.unwrap();
            if rotate {
                sync(store, &mut local(), body(), pass, 1).await.unwrap();
            }
        });
        std::thread::scope(|scope| {
            let worker = scope.spawn(|| {
                let ticket = service.admit(&app).unwrap();
                gate.wait();
                gate.wait();
                check(async {
                    let token = service.store().unwrap().load().await.unwrap().state_token;
                    let result = sync_now_in(
                        &service,
                        body(),
                        Some(Zeroizing::new(pass.into())),
                        rotate.then(|| Zeroizing::new("new fixture phrase".into())),
                        cfg.clone(),
                        token,
                        ticket,
                        Some((fixture_endpoint(), local())),
                    )
                    .await
                    .unwrap();
                    assert!(!result.status.passphrase_cached);
                });
            });
            gate.wait();
            lock(&app, 0);
            service.clear_cached_secret();
            if quick {
                app.unlock("123456", Instant::now()).unwrap();
            }
            gate.wait();
            worker.join().unwrap();
        });
        assert!(service.secrets.lock().unwrap().cached.is_none());
    }
}
