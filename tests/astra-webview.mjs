// Launch the test-only native executable after cargo rustc --example astra_webview -- --cfg test.
import { mkdtempSync, rmSync, readdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';
import assert from 'node:assert/strict';
const {target_directory} = JSON.parse(execFileSync('cargo',[
  'metadata','--locked','--offline','--manifest-path','src-tauri/Cargo.toml','--no-deps','--format-version','1'
]));
const home = mkdtempSync(join(tmpdir(),'astra-web-'));
try {
  const env = {...process.env,HOME:home,TMPDIR:home,ASTRA_IPC_HOME:home};
  for (const key of ['SSH_AUTH_SOCK','SSH_ASKPASS','SSH_AGENT_PID']) delete env[key];
  const result = spawnSync(join(target_directory,'debug/examples/astra_webview'),[], {
    env,encoding:'utf8',timeout:45000,killSignal:'SIGKILL'
  });
  if (result.error) {
    console.error(result.stderr.slice(-850));
    throw result.error;
  }
  const output = result.stderr.split('\n').filter(line=>line.startsWith('astra-'));
  console.log(output.join('\n'));
  if (result.status!==0) throw Error(String(result.signal || result.status)+' '+result.stderr.slice(-460));
  assert.deepEqual(output.sort(),['astra-acl-ok','astra-main-ok']);
  const names = readdirSync(join(home,'.fernruf-restore-v1'));
  assert.ok(names.some(name=>name.startsWith('resolved-')) && !names.includes('journal'));
} finally {
  rmSync(home,{recursive:true,force:true});
}
