// Build a standalone native fixture. No production Keychain, SSH config, network or dev server.
import { build } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, writeFileSync, copyFileSync } from 'node:fs';
import { join, resolve } from 'node:path';
const dir=mkdtempSync('/private/tmp/astra-native-');
const js=join(dir,'panel.js');
const result=await build({
  configFile:false, publicDir:false, logLevel:'error',
  resolve:{alias:{$lib:resolve('src/lib')},conditions:['browser']},
  define:{__APP_VERSION__:JSON.stringify('fixture')},
  plugins:[{name:'observe-settings-ipc',enforce:'pre',transform(code,id) {
    if(!id.endsWith('/SettingsPanel.svelte')) return;
    const before="import { invoke } from '@tauri-apps/api/core';";
    if(!code.includes(before))throw Error('SettingsPanel invoke changed');
    // Count calls and capture test tokens. Every call goes to real Tauri IPC.
    return code.replace(before,'const invoke = window.astraObserve;');
  }},svelte({configFile:false})],
  build:{write:false,target:'safari16',lib:{entry:resolve('tests/astra-panel.mjs'),formats:['iife'],name:'AstraPanel'}}
});
writeFileSync(js,result[0].output.find(o=>o.type==='chunk').code);
const cargo=(...args)=>execFileSync('cargo',args,{encoding:'utf8',env:{...process.env,ASTRA_PANEL:js}});
const manifest=['--offline','--locked','--manifest-path','src-tauri/Cargo.toml'];
const {target_directory}=JSON.parse(cargo('metadata',...manifest,'--no-deps','--format-version','1'));
cargo('rustc',...manifest,'--example','astra_native','--message-format=short','--','--cfg','test','--cfg','astra_ui');
const app=join(dir,'AstraNative.app');
mkdirSync(join(app,'Contents/MacOS'),{recursive:true});
copyFileSync(join(target_directory,'debug/examples/astra_native'),join(app,'Contents/MacOS/astra_native'));
writeFileSync(join(app,'Contents/Info.plist'),`<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>astra_native</string>
<key>CFBundleName</key><string>AstraNative</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleIdentifier</key><string>com.dimadr.fernruf.astra-native</string>
<key>CFBundleVersion</key><string>1</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
</dict></plist>`);
execFileSync('/usr/bin/codesign',['--force','--sign','-',app]);
execFileSync('/usr/bin/codesign',['--verify','--strict',app]);
console.log(app);
