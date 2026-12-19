import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';

// Run the actual component event handlers. Native WebView coverage is separate.
const source = readFileSync(new URL('../src/lib/SettingsPanel.svelte', import.meta.url), 'utf8');
function handler(name) {
  const part = source.match(new RegExp('  (?:async )?function '+name+'\\([\\s\\S]*?\\n  \\}'));
  return part ? part[0] : '';
}
function panel() {
  const script = ['chooseImportPath','setImportPath','inspectArchive','runImport'].map(handler).join('\n');
  const page=readFileSync(new URL('../src/routes/+page.svelte',import.meta.url),'utf8');
  const apply=page.slice(page.indexOf('  function applyImport('),page.indexOf('  function openSettings()'));
  const harness = stripTypeScriptTypes(script+'\n'+apply);
  return new Function(harness + `\n
    let importPath='A', importPassphrase='fixture', backupBusy=false, busy=false, locked=false;
    let preview, pendingImport, previewSelection, overwriteConfig=false, overwriteKeys=false;
    let importMessage='', importError='', recoveryStatus='', dashboard={}, checkedPath='';
    const completedImportSections=new Set(), calls=[], applied=[];
    const t=k=>k, rememberedDirectory=()=>'', rememberDirectory=()=>{}, openDialog=async()=>'B', backend=String;
    async function invoke(cmd,data){
      calls.push([cmd,data.token]);
      if(cmd==='backup_preview')return {token:data.path, profiles:[data.path],groups:[],settings:['theme'],created_at:1};
      if(cmd==='backup_import')return {profiles:[],groups:[],settings:{theme:'light'},written:['config'],keys_written:[],journal:[],cleanup_pending:true};
    }
    let light = false, first = true;
    const servers=[],prefs={enabled:[]},intervals=[],stateToken='',syncBase={},storageError='write failed';
    const localStorage={setItem:key=>applied.push(key)},restoreMonitoring=()=>[],importServers=()=>{};
    function save(){if(first){first=false;return false;}return true;}
    function configureMonitor(){applied.push('rest');}
    return { inspectArchive, runImport, chooseImportPath, calls, applied,
      edit(path){ if(typeof setImportPath==='function')setImportPath(path);else importPath=path; },
      select(){overwriteConfig=overwriteKeys=true; previewSelection.keys=['id'];},
      state:()=>[preview?.token,overwriteConfig,overwriteKeys,previewSelection.keys,importPath,importMessage] };`)();
}
test('astra_archive_switch_and_retry',async()=>{
  for (const event of ['typing','paste','dialog']){
    const p=panel();
    await p.inspectArchive(); p.select();
    if(event==='dialog') await p.chooseImportPath();
    else {
      const field = new EventTarget();
      const handler=source.match(/oninput=\{e => (setImportPath\(e.currentTarget.value\))\}/)[1];
      field.addEventListener('input',new Function('setImportPath','e',handler).bind(null,p.edit));
      field.value='B';
      field.dispatchEvent(Object.assign(new Event('input'),{inputType:event==='paste'?'insertFromPaste':'insertText'}));
    }
    await p.runImport();
    assert.deepEqual(p.state().slice(0,5),[undefined,false,false,[],'B']);
    assert.deepEqual(p.calls.slice(1),[['backup_discard_preview','A']]);
    await p.inspectArchive(); await p.runImport();
    p.edit('A'); await p.runImport();
    assert.deepEqual(p.applied,['theme','rest']);
    assert.deepEqual(p.calls.filter(c=>c[0]==='backup_import'),[['backup_import','B']]);
    assert.match(p.state().at(-1),/cleanupPending/);
  }
  assert.match(source,/oninput=\{[^}]*setImportPath/);
});
