use super::*;
use crate::sync::model::{GroupInput, ProfileInput, SCHEMA_VERSION};
use crate::sync::transport::LocalRemote;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, SystemTime},
};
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

fn config(remote: &Path) -> SyncConfig {
    SyncConfig {
        enabled: true,
        host: "127.0.0.1".into(),
        port: 22,
        username: "tester".into(),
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
                group: group.map(str::to_owned),
            })
            .collect(),
        groups: vec![],
        settings: serde_json::from_value(settings).unwrap(),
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
    execute(store, remote, data, state, passphrase, now).await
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
        state.groups.push(GroupInput {
            id: None,
            name: "Production".into(),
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
            Some("staging")
        );

        let bytes = fs::read(&remote_path).unwrap();
        let remote = crypto::open(pass.as_bytes(), &bytes).unwrap();
        assert_eq!(
            remote.records[0].data.as_ref().unwrap().get("group"),
            Some(&json!("prod"))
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
            Some("prod")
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
fn locks_exclude_other_clients_and_only_stale_locks_are_recovered() {
    check(async {
        let temp = Temp::new();
        let path = temp.file("sync.bin");
        let path = path.to_str().unwrap();
        let mut transport = local();
        transport
            .acquire_lock(path, "owner-1", Duration::from_secs(1))
            .await
            .unwrap();
        assert_eq!(
            transport
                .acquire_lock(path, "owner-2", Duration::from_millis(350))
                .await
                .unwrap_err(),
            "Синхронизация уже выполняется другим клиентом"
        );
        assert_eq!(fs::read(temp.file("sync.bin.lock")).unwrap(), b"owner-1");
        transport.release_lock(path, "owner-2").await;
        assert!(temp.file("sync.bin.lock").exists());
        transport.release_lock(path, "owner-1").await;
        assert!(!temp.file("sync.bin.lock").exists());

        fs::write(temp.file("sync.bin.lock"), b"stale").unwrap();
        let old = SystemTime::now() - Duration::from_secs(3600);
        fs::File::options()
            .write(true)
            .open(temp.file("sync.bin.lock"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let mut transport = local();
        transport
            .acquire_lock(path, "owner-3", Duration::from_secs(1))
            .await
            .unwrap();
        assert_eq!(fs::read(temp.file("sync.bin.lock")).unwrap(), b"owner-3");
        transport.release_lock(path, "owner-3").await;
    });
}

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
        let mut command = Command::new(server);
        command.arg("-d").arg(&temp.0);
        let mut transport = Transport::Sftp(SftpRemote::spawn_for_test(command).await.unwrap());

        assert_eq!(transport.read(path).await.unwrap(), None);
        transport
            .write_atomic(path, b"first encrypted container")
            .await
            .unwrap();
        assert_eq!(
            transport.read(path).await.unwrap().unwrap(),
            b"first encrypted container"
        );
        transport.write_atomic(path, b"second").await.unwrap();
        assert_eq!(transport.read(path).await.unwrap().unwrap(), b"second");
        transport
            .acquire_lock(path, "real-owner", Duration::from_secs(1))
            .await
            .unwrap();
        transport.release_lock(path, "real-owner").await;
        assert!(!temp.file("sync.bin.lock").exists());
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
