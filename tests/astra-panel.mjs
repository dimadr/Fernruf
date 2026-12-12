// UI driver for the production SettingsPanel mounted in an ephemeral WKWebView.
import { mount, tick } from 'svelte';
import { invoke } from '@tauri-apps/api/core';
import Panel from '../src/lib/SettingsPanel.svelte';
import { t } from '../src/lib/i18n/index.svelte';

const note = msg => { document.title = 'astra-' + msg; };
const assert = (ok, name) => { if (!ok) throw Error(name); };
const wait = async (check, name, ms=18000) => {
  const end = Date.now()+ms;
  while (!check()) {
    assert(Date.now()<end, name);
    await new Promise(resolve=>setTimeout(resolve,35));
  }
};
const one = selector => document.querySelector(selector);
const input = (field,value) => {
  field.value=value;
  field.dispatchEvent(new Event('input',{bubbles:true}));
};
const calls=[];
window.astraObserve = async (command,args) => {
  const item={command,args};
  calls.push(item);
  const result=await invoke(command,args);
  item.result=result;
  item.done=true;
  return result;
};
let attempts=0;
function applyImport(result,completed) {
  assert(result.profiles.length===1 && result.profiles[0].alias==='b' && !result.written.length, 'wrong-import');
  if (++attempts===1) {
    completed.add('profiles');
    throw Error('fixture-retry');
  }
  assert(completed.has('profiles'),'lost-progress');
}
async function run(){
  const target=one('main');
  const status=document.createElement('header');
  status.style='position:fixed;top:0;left:0;right:0;z-index:10000;background:#123;color:white;padding:10px;font:16px sans-serif';
  status.textContent='Astra / Settings';
  document.body.prepend(status);
  mount(Panel,{target,props:{
    dashboard:{ready:false,profiles:[],groups:[],favourites:[],discovered:[],settings:{}},
    locked:false,appearanceColor:null,applyImport,syncView:()=>({}),apply:()=>true,onWorkspaceDecision(){},onColor(){}
  }});
  await tick();
  const button = k=>[...target.querySelectorAll('button')].find(el=>el.textContent.trim()===t('settings.'+k));
  await wait(()=>button('recoverSsh') && !button('recoverSsh').disabled,'recover-button');
  button('recoverSsh').click();
  await wait(()=>target.textContent.includes(t('settings.recoveryDone')),'recover');
  note('reconciled');
  await wait(()=>window.diskReady,'disk');
  const pin='123456';
  await invoke('applock_setup',{pin,timeoutSecs:300,biometric:false});
  await invoke('applock_lock');
  const result=await invoke('backup_reconcile').then(()=>'',String);
  assert(result.includes('заблокировано'),'lock');
  await invoke('applock_unlock',{pin});
  await invoke('applock_disable',{currentPin:pin});
  note('main-lock-ok');
  const A=window.astraHome+'/a.fernbackup', B=window.astraHome+'/b.fernbackup';
  const field=[...target.querySelectorAll('.path-row input')].at(-1);
  const pass=[...target.querySelectorAll('input[type=password]')].at(-1);
  const check=button('checkArchive');
  const submit=()=>one('.preview .actions button');
  const pick=()=>[...target.querySelectorAll('.preview .pick input')];
  const consents=()=>[...target.querySelectorAll('.preview > label.check input')];
  const inputs=[];
  field.addEventListener('input',e=>{ if(e.isTrusted) inputs.push(e.inputType); });
  let index=0;
  async function inspect(alias) {
    await tick();
    assert(!check.disabled,'disabled');
    check.click();
    await wait(()=>one('.preview') && !check.disabled,'preview-'+alias);
    const latest=calls.filter(c=>c.command==='backup_preview').at(-1);
    assert(latest.result.profiles[0]===alias && latest.args.path===field.value,'alias');
    assert(pick().length===4 && pick().slice(-2).every(el=>!el.checked),'file-selection');
    return latest.result.token;
  }
  for(const mode of ['typing','paste','dialog']){
    input(field,A);
    input(pass,'synthetic-only-archive');
    const old=await inspect('a');
    for (const el of pick()) el.click();
    await tick();
    assert(consents().length===2,'consents');
    for(const el of consents()) el.click();
    await tick();
    assert(!submit().disabled,'first-consent');
    inputs.length=0;
    field.scrollIntoView({block:'center'});
    field.focus();
    if(mode==='typing') field.setSelectionRange(A.lastIndexOf('/')+1, A.lastIndexOf('/')+2);
    else field.select();
    status.textContent='Astra / '+mode+' / '+B;
    note('ready-'+mode);
    await wait(()=>field.value===B && !one('.preview'),'switch-'+mode,180000);
    if(mode!=='dialog') assert(inputs.includes(mode==='typing'?'insertText':'insertFromPaste'),'input-'+inputs.join('-'));
    else assert(calls.some(c=>c.command==='backup_discard_preview' && c.args.token===old),'dialog-change');
    await wait(()=>calls.some(c=>c.command==='backup_discard_preview'&&c.args.token===old&&c.done),'discard');
    const refusal=await invoke('backup_import',{token:old,selection:{profiles:['a']},overwriteConfig:false,overwriteKeys:false}).then(()=>'',String);
    assert(refusal.includes('проверьте архив'),'token');
    const current=await inspect('b');
    assert(current!==old && pick().slice(0,2).every(el=>el.checked),'fresh');
    for(const el of pick().slice(-2)) el.click();
    await tick();
    assert(consents().length===2 && consents().every(el=>!el.checked) && submit().disabled,'old-consent');
    for(const el of pick().slice(-2)) el.click();
    await tick();
    note('switch-'+mode+'-ok');
    index++;
  }
  assert(index===3,'switch-count');
  submit().click();
  await wait(()=>attempts===1 && submit() && !submit().disabled,'retry');
  assert(field.disabled && field.value===B && check.disabled, 'retry-source');
  submit().click();
  await wait(()=>attempts===2 && !one('.preview'),'apply');
  const commits=calls.filter(c=>c.command==='backup_import');
  assert(commits.length===1 && commits[0].args.token===calls.filter(c=>c.command==='backup_preview').at(-1).result.token, 'double-import');
  status.textContent='Astra / A → B / OK';
  note('import-ok');
}
run().catch(e=>note('fail-'+String(e).slice(0,115)));
