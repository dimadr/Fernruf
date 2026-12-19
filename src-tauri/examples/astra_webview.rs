// cargo rustc --example astra_webview -- --cfg test
// Only the test crate is included. This executable never selects a platform RecordStore.
#![allow(unused_imports, dead_code)]
#[cfg(test)]
include!("../src/lib.rs");

#[cfg(not(test))]
fn main() {
    panic!("Use the isolated WebView test launcher");
}

#[cfg(test)]
struct Page;
#[cfg(test)]
impl tauri::Assets<tauri::Wry> for Page {
    fn get(&self, _: &tauri::utils::assets::AssetKey) -> Option<std::borrow::Cow<'_, [u8]>> {
        Some(std::borrow::Cow::Borrowed(b"<!doctype html><html><head><title>wait</title></head><body><button id='recover'>Recover SSH files</button></body></html>"))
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

#[cfg(test)]
fn main() {
    use tauri::{WebviewUrl, WebviewWindowBuilder, webview::PageLoadEvent};
    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    assert_eq!(
        std::env::var_os("ASTRA_IPC_HOME"),
        Some(home.clone().into_os_string())
    );
    assert!(
        home.file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("astra-web-")
            && !home.join(".ssh").exists()
    );
    backup::transaction::ipc_fixture(&home).unwrap();
    let mut ctx = app_context();
    ctx.config_mut().app.windows.clear();
    ctx.config_mut().build.dev_url = None;
    ctx.config_mut().identifier = "com.dimadr.fernruf.astra-test".into();
    ctx.set_assets(Box::new(Page));
    let panel = include_str!("../../src/lib/SettingsPanel.svelte");
    let i = panel.find("async function recoverSshFiles()").unwrap();
    let handler = &panel[i..i + panel[i..].find("\n  }").unwrap() + 4];
    let main_js = r#"(async()=>{
        const invoke=window.__TAURI_INTERNALS__.invoke, t=k=>k;
        let backupBusy=false,recoveryStatus='';
        HANDLER
        const button=document.querySelector('#recover');
        button.onclick=recoverSshFiles;
        button.click();
        while(backupBusy) await new Promise(r=>setTimeout(r,10));
        if(recoveryStatus!=='settings.recoveryDone')throw Error('reconcile');
        await invoke('applock_setup',{pin:'123456',timeoutSecs:60,biometric:false});
        await invoke('applock_lock');
        const result=await invoke('backup_reconcile').then(()=>'',String);
        if(!result.includes('заблокировано'))throw Error('lock');
        document.title='astra-main-ok';
    })().catch(e=>document.title='astra-error-'+String(e).slice(0,100))"#
        .replace("HANDLER", handler);
    let denied_js = r#"window.__TAURI_INTERNALS__.invoke('backup_reconcile').then(()=>document.title='astra-error-denial',
        e=>document.title=/not allowed|denied|not permitted|forbidden/i.test(String(e))?'astra-acl-ok':'astra-error-acl-'+String(e).slice(0,90))"#;
    let app = commands(tauri::Builder::default())
        .manage(applock::tests::app())
        .manage(terminal::TerminalState::default())
        .manage(sync::Service::at(Ok(home.join("data"))))
        .manage(backup::Backup::default())
        .setup(move |app| {
            let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            for (label, js) in [("secondary", denied_js.to_string()), ("main", main_js)] {
                let count = count.clone();
                WebviewWindowBuilder::new(app, label, WebviewUrl::App("index.html".into()))
                    .visible(false)
                    .incognito(true)
                    .on_page_load(move |window, load| {
                        if matches!(load.event(), PageLoadEvent::Finished) {
                            window.eval(&js).unwrap();
                        }
                    })
                    .on_document_title_changed(move |window, title| {
                        if !title.starts_with("astra-") {
                            return;
                        }
                        eprintln!("{title}");
                        if title.starts_with("astra-error") {
                            std::process::exit(1);
                        }
                        if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                            assert!(!backup::transaction::pending().unwrap());
                            window.app_handle().exit(0);
                        }
                    })
                    .build()?;
            }
            Ok(())
        })
        .build(ctx)
        .unwrap();
    app.run(|_, _| {});
}
