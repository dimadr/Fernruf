import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFileSync, readdirSync, lstatSync, writeFileSync, renameSync, existsSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const run = (tool,...args) => execFileSync(tool,args,{cwd:root,encoding:'utf8'}).trim();
const config = () => JSON.parse(readFileSync(join(root,'src-tauri/tauri.conf.json')));
function fingerprint(base, paths) {
  const hash = createHash('sha256');
  function add(name) {
    const path = join(base,name);
    const stat = lstatSync(path);
    if(stat.isDirectory()) {
      for(const entry of readdirSync(path).sort()) add(join(name,entry));
    } else {
      if(!stat.isFile()) throw Error('Unsupported bundle or source link: '+name);
      hash.update(JSON.stringify([name,stat.size,stat.mode])).update(readFileSync(path));
    }
  }
  for(const name of paths) add(name);
  return hash.digest('hex');
}
export function inputHash() {
  const files = run('git','ls-files','-z','--cached','--others','--exclude-standard','--',
    'src','static','src-tauri/src','src-tauri/icons','src-tauri/permissions','src-tauri/capabilities',
    'src-tauri/Cargo.*','src-tauri/*.json','src-tauri/build.rs','package*.json','*.config.*','tsconfig*.json','scripts/tauri.mjs')
    .split('\0').filter(name=>name && existsSync(join(root,name))).sort();
  return run('git','rev-parse','HEAD')+':'+fingerprint(root,files);
}
function inspect(app,arch) {
  if(!lstatSync(app).isDirectory()) throw Error('APP must be a directory');
  const cfg = config();
  const field = name=>run('/usr/bin/plutil','-extract',name,'raw','-o','-',join(app,'Contents/Info.plist'));
  for(const [name,value] of Object.entries({CFBundleShortVersionString:cfg.version,
      CFBundleVersion:cfg.version,CFBundleIdentifier:cfg.identifier})) {
    if(field(name)!==value) throw Error('APP mismatch: '+name);
  }
  const exe=field('CFBundleExecutable');
  if(!exe || exe.includes('/')) throw Error('Invalid executable');
  const file=join(app,'Contents/MacOS',exe);
  if(!lstatSync(file).isFile() || !run('/usr/bin/file','-b',file).includes('Mach-O') ||
      run('/usr/bin/lipo','-archs',file)!==arch) throw Error('APP architecture mismatch');
  return fingerprint(app,['Contents']);
}
export function recordBuild(app,source) {
  if(source!==inputHash()) throw Error('Build source changed');
  const digest = inspect(app,run('uname','-m'));
  const dest = app+'.receipt';
  writeFileSync(dest+'.'+process.pid,JSON.stringify({source,digest}),{flag:'wx',mode:0o600});
  renameSync(dest+'.'+process.pid,dest);
}
export function validateBuild(app,arch,receipt=app+'.receipt') {
  const digest=inspect(app,arch);
  const proof=JSON.parse(readFileSync(receipt,'utf8'));
  if(proof.digest!==digest || proof.source!==inputHash()) throw Error('Stale APP receipt');
}
if (resolve(process.argv[1]||'')===fileURLToPath(import.meta.url)) {
  validateBuild(process.argv[2],run('uname','-m'),process.argv[3]);
}
