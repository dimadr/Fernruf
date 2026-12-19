import { test } from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, existsSync, appendFileSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { execFileSync, spawnSync } from 'node:child_process';
test('astra_package_preflight', { skip: process.platform !== 'darwin' && 'macOS packaging preflight' }, async () => {
  const tmp = mkdtempSync(join(tmpdir(),'astra-app-'));
  const app = join(tmp,'release/bundle/macos/Fernruf.app');
  const exe = join(app,'Contents/MacOS/fixture');
  const mark = join(tmp,'sign-called');
  const cfg = JSON.parse(readFileSync('src-tauri/tauri.conf.json'));
  const plist = (v, id=cfg.identifier) => writeFileSync(join(app,'Contents/Info.plist'),
    JSON.stringify({CFBundleShortVersionString:v, CFBundleVersion:v,CFBundleIdentifier:id,CFBundleExecutable:'fixture'}));
  const run = () => spawnSync('bash',['scripts/package-macos.sh'],{encoding:'utf8',
    env:{...process.env,CARGO_TARGET_DIR:tmp,PATH:tmp+':'+process.env.PATH}});
  try {
    mkdirSync(join(app,'Contents/MacOS'),{recursive:true});
    for(const cmd of ['codesign','hdiutil']) writeFileSync(join(tmp,cmd),'#!/bin/bash\ntouch "' + mark + '"\nexit 99\n',{mode:0o700});
    plist('0.8.4');
    const old = run();
    assert.equal(existsSync(mark),false);
    assert.match(old.stderr,/CFBundleShortVersionString/);
    const { recordBuild, inputHash, validateBuild } = await import('../scripts/app-receipt.mjs');
    const arch = execFileSync('uname',['-m'],{encoding:'utf8'}).trim();
    execFileSync('clang',['-arch',arch,'-x','c','-o',exe,'-'],{input:'int main(void){return 0;}'});
    plist(cfg.version,'other');
    assert.match(run().stderr,/CFBundleIdentifier/);
    plist(cfg.version);
    assert.match(run().stderr,/receipt/);
    const source=inputHash();
    recordBuild(app,source);
    validateBuild(app,arch);
    assert.throws(()=>validateBuild(app,'wrong'),/architecture/);
    assert.throws(()=>recordBuild(app,'wrong'),/source/);
    appendFileSync(exe,'different build');
    assert.match(run().stderr,/receipt/);
    assert.equal(existsSync(mark),false);
  } finally { rmSync(tmp,{recursive:true,force:true}); }
});
