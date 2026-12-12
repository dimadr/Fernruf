use std::{fs, io::Write as _, os::unix::fs::DirBuilderExt, path::Path};

fn record(event: &str) {
    let path = std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join("events");
    writeln!(
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap(),
        "{event}"
    )
    .unwrap();
}

struct NativePage;
impl tauri::Assets<tauri::Wry> for NativePage {
    fn get(&self, _: &tauri::utils::assets::AssetKey) -> Option<std::borrow::Cow<'_, [u8]>> {
        Some(std::borrow::Cow::Borrowed(
            b"<!doctype html><meta charset=utf-8><title>Astra</title><body><main></main>",
        ))
    }
    fn iter(&self) -> Box<tauri::utils::assets::AssetsIter<'_>> {
        Box::new(std::iter::empty())
    }
    fn csp_hashes(
        &self,
        _: &tauri::utils::assets::AssetKey,
    ) -> Box<dyn Iterator<Item = tauri::utils::assets::CspHash<'_>> + '_> {
        Box::new(std::iter::empty())
    }
}

// Fernruf's current exporter omits SSH files. Build encrypted schema-2
// fixtures so the real component can select both kinds of overwrite consent.
fn archives(home: &Path) {
    use sync::crypto::*;
    for alias in ["a", "b"] {
        let data = serde_json::json!({
            "format":"fernruf-backup","schema_version":2,"created_at":1,"app_version":"0.7.2",
            "profiles":[{"alias":alias,"group":null}],"groups":[],"settings":{"theme":"light"},
            "config":[{"path":".ssh/config","mode":384,"data":format!("Host {alias}.invalid\n")}],
            "keys":[{"path":".ssh/id_test","private":"-----BEGIN PRIVATE KEY-----\nSYNTHETIC\n-----END PRIVATE KEY-----\n"}]
        });
        let salt = random::<SALT>().unwrap();
        let nonce = random::<NONCE>().unwrap();
        let mut bytes = b"FERNRUFBK1\x01\x01".to_vec();
        for n in [M_COST, T_COST, P_COST] {
            bytes.extend(n.to_le_bytes());
        }
        bytes.extend(salt);
        bytes.extend(nonce);
        let key = derive(b"synthetic-only-archive", &salt, M_COST, T_COST, P_COST).unwrap();
        let body = encrypt(
            &key[..],
            &nonce,
            &bytes,
            &serde_json::to_vec(&data).unwrap(),
        )
        .unwrap();
        bytes.extend(body);
        fs::write(home.join(format!("{alias}.fernbackup")), bytes).unwrap();
    }
}

fn main() {
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    };
    use tauri::{WebviewUrl, WebviewWindowBuilder, webview::PageLoadEvent};
    let home = std::path::PathBuf::from(format!("/private/tmp/astra-web-{}", uuid::Uuid::new_v4()));
    fs::DirBuilder::new().mode(0o700).create(&home).unwrap();
    // Single-threaded before Tauri, crypto or any subprocess starts.
    unsafe {
        for k in ["HOME", "TMPDIR", "CFFIXED_USER_HOME"] {
            std::env::set_var(k, &home);
        }
        for k in [
            "SSH_AUTH_SOCK",
            "SSH_AGENT_PID",
            "SSH_ASKPASS",
            "FERNRUF_TEST_RESTORE_CHILD",
        ] {
            std::env::remove_var(k);
        }
    }
    if std::env::args().nth(1).as_deref() == Some("--process-only") {
        // Distinct from native acceptance: no AppKit, WKWebView or ExitRequested.
        fs::DirBuilder::new()
            .mode(0o700)
            .create(home.join(".ssh"))
            .unwrap();
        let resume = host_setup::webview_tofu(home.clone());
        ssh_runner::stop_requests(false);
        resume();
        println!("global revoke: token and old command refused, new document ok");
        let d = home.clone();
        let owner = std::thread::spawn(move || host_setup::webview_generator(&d));
        let end = std::time::Instant::now() + std::time::Duration::from_secs(8);
        let mut observed = false;
        while std::time::Instant::now() < end && !owner.is_finished() {
            if let Some(pid) = fs::read_to_string(home.join("pid"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
            {
                let listing = std::process::Command::new("/usr/sbin/lsof")
                    .args(["-nP", "-a", "-p", &pid.to_string(), "-d", "txt", "-Fn"])
                    .output()
                    .unwrap();
                if String::from_utf8_lossy(&listing.stdout)
                    .lines()
                    .any(|s| s == "n/usr/bin/ssh-keygen")
                {
                    observed = true;
                    println!("live child /usr/bin/ssh-keygen confirmed by lsof");
                    break;
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let start = std::time::Instant::now();
        ssh_runner::stop_requests(true);
        tauri::async_runtime::block_on(ssh_runner::drain());
        owner.join().unwrap();
        assert_eq!(fs::read(home.join("reaped")).unwrap(), b"ESRCH");
        assert!(!home.join("disposable").exists() && !home.join("disposable.pub").exists());
        println!(
            "drain + join: {:?}, ESRCH, no generated files",
            start.elapsed()
        );
        fs::remove_dir_all(&home).unwrap();
        assert!(observed, "live keygen could not be verified");
        return;
    }
    record("isolated");
    std::panic::set_hook(Box::new(|info| {
        if let Some(loc) = info.location() {
            record(&format!("panic {}:{}", loc.file(), loc.line()));
        }
    }));
    backup::transaction::ipc_fixture(&home).unwrap();
    archives(&home);
    record("fixtures");
    let mut ctx = app_context();
    ctx.config_mut().app.windows.clear();
    ctx.config_mut().build.dev_url = None;
    ctx.config_mut().identifier = "com.dimadr.fernruf.astra-native".into();
    ctx.set_assets(Box::new(NativePage));
    let launch = home.clone();
    let app=commands(tauri::Builder::default().plugin(tauri_plugin_dialog::init()))
        .manage(applock::tests::app())
        .manage(lifecycle::Lifecycle::default())
        .manage(terminal::TerminalState::default())
        .manage(sftp::Manager::default())
        .manage(host_setup::Confirmations::default())
        .manage(sync::Service::at(Ok(home.join("data"))))
        .manage(backup::Backup::default())
        .on_page_load(|webview,load| {
            if webview.label()=="main" && matches!(load.event(),PageLoadEvent::Started) {
                record("page-start");
                lifecycle::document_ended(webview.app_handle(),false);
            }
        })
        .on_window_event(|w,e| {
            if w.label()=="main" && matches!(e,tauri::WindowEvent::Destroyed) {
                lifecycle::document_ended(w.app_handle(),true);
            }
        })
        .setup(move |app| {
            record("setup");
            let acl=Arc::new(AtomicBool::new(false));
            let allow=acl.clone();
            WebviewWindowBuilder::new(app,"secondary",WebviewUrl::App("index.html".into()))
                .visible(false).incognito(true)
                .on_page_load(|w,l| if matches!(l.event(), PageLoadEvent::Finished) {
                    w.eval(r#"window.__TAURI_INTERNALS__.invoke('backup_reconcile').then(()=>document.title='astra-acl-fail',
                    e=>document.title=/not allowed|denied|not permitted|forbidden/i.test(String(e))?'astra-acl-ok':'astra-acl-error')"#).unwrap();
                })
                .on_document_title_changed(move |_,t|{
                    if t.starts_with("astra-"){record(&t);}
                    if t=="astra-acl-ok"{allow.store(true,Ordering::SeqCst);}
                }).build()?;
            let resume=Arc::new(Mutex::new(None::<Box<dyn FnOnce()+Send>>));
            let next=resume.clone();
            let dir=launch.clone();
            WebviewWindowBuilder::new(app,"main",WebviewUrl::App("index.html".into()))
                .inner_size(900.,720.).incognito(true)
                .on_page_load(move |w,l| if matches!(l.event(), PageLoadEvent::Finished) {
                    record("page-finished");
                    if let Some(check)=next.lock().unwrap().take(){
                        check();
                        record("tofu-revoked-fresh-ok");
                        let d=dir.clone();
                        std::thread::spawn(move || host_setup::webview_generator(&d));
                        w.eval("document.body.innerText='R-02: generator PTY'").unwrap();
                    } else {
                        let js=include_str!(env!("ASTRA_PANEL"));
                        w.eval(format!("window.astraHome='{}';\n{js}",dir.display())).unwrap();
                    }
                })
                .on_document_title_changed(move |w,t| {
                    if !t.starts_with("astra-") {return}
                    record(&t);
                    if t=="astra-reconciled" {
                        assert!(!backup::transaction::pending().unwrap());
                        assert!(fs::read_dir(launch.join(".fernruf-restore-v1")).unwrap()
                            .flatten().any(|e|e.file_name().to_string_lossy().starts_with("resolved-")));
                        fs::write(launch.join(".ssh/config"),"Host original.invalid\n").unwrap();
                        fs::write(launch.join(".ssh/id_test"),"placeholder").unwrap();
                        w.eval("window.diskReady=true").unwrap();
                    }
                    if t=="astra-import-ok" {
                        assert!(acl.load(Ordering::SeqCst));
                        assert_eq!(fs::read_to_string(launch.join(".ssh/config")).unwrap(),"Host original.invalid\n");
                        assert_eq!(fs::read_to_string(launch.join(".ssh/id_test")).unwrap(),"placeholder");
                        record("tofu-issued");
                        *resume.lock().unwrap()=Some(Box::new(host_setup::webview_tofu(launch.clone())));
                        w.reload().unwrap();
                    }
                }).build()?;
            Ok(())
        })
        .build(ctx).unwrap();
    app.run(move |app, event| {
        match &event {
            tauri::RunEvent::ExitRequested { .. } => record("exit-requested"),
            tauri::RunEvent::Exit => {
                if fs::read(home.join("reaped")).as_deref().ok() == Some(b"ESRCH")
                    && !home.join("disposable").exists()
                    && !home.join(".ssh/known_hosts").exists()
                {
                    record("exit-reaped-ok");
                } else {
                    record("exit-incomplete");
                }
            }
            _ => {}
        }
        lifecycle::run_event(app, event);
    });
}
