import { spawnSync } from 'node:child_process';
import { realpathSync, statSync } from 'node:fs';
import { inputHash, recordBuild } from './app-receipt.mjs';
import { homedir } from 'node:os';
import { isAbsolute, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const cli = fileURLToPath(new URL('../node_modules/@tauri-apps/cli/tauri.js', import.meta.url));
const args = process.argv.slice(2);
const env = { ...process.env };

if (args[0] === 'build' && !args.includes('--debug')) {
  const root = fileURLToPath(new URL('../', import.meta.url));
  const resolveCargoPath = (path, fallback) => path && isAbsolute(path)
    ? path : resolve(root, 'src-tauri', path || fallback);
  const prefixes = new Map();
  for (const [path, replacement] of [
    [root, '/fernruf/source'],
    [resolveCargoPath(env.CARGO_HOME, resolve(homedir(), '.cargo')), '/fernruf/cargo'],
    [resolveCargoPath(env.CARGO_TARGET_DIR, 'target'), '/fernruf/target'],
    [resolveCargoPath(env.RUSTUP_HOME, resolve(homedir(), '.rustup')), '/fernruf/rustup'],
    [homedir(), '/fernruf/home']
  ]) {
    const absolute = resolve(path);
    prefixes.set(absolute, replacement);
    try {
      prefixes.set(realpathSync(absolute), replacement);
    } catch (error) {
      if (error.code !== 'ENOENT') throw error;
    }
  }

  const separator = '\x1f';
  const rustFlags = env.CARGO_ENCODED_RUSTFLAGS?.split(separator).filter(Boolean)
    ?? (env.RUSTFLAGS ?? '').trim().split(/\s+/).filter(Boolean);
  for (const [path, replacement] of [...prefixes].sort(([a], [b]) => a.length - b.length)) {
    // rustc uses the last matching prefix. Put more specific paths last.
    rustFlags.push(`--remap-path-prefix=${path}=${replacement}`);
  }
  env.CARGO_ENCODED_RUSTFLAGS = rustFlags.join(separator);

  if (process.platform === 'darwin') {
    // cc-rs invokes clang for native dependencies such as bundled SQLite.
    const nativeFlags = [...prefixes].sort(([a], [b]) => b.length - a.length)
      .map(([path, replacement]) => JSON.stringify(`-ffile-prefix-map=${path}=${replacement}`));
    env.CC_SHELL_ESCAPED_FLAGS = '1';
    for (const key of ['CFLAGS', 'CXXFLAGS']) {
      env[key] = [env[key], ...nativeFlags].filter(Boolean).join(' ');
    }
  }
}

const app = resolve(env.CARGO_TARGET_DIR || 'src-tauri/target','release/bundle/macos/Fernruf.app');
const receipt = process.platform === 'darwin' && args[0]==='build' && !args.includes('--debug') &&
  !args.includes('--no-bundle') && !args.includes('--target') && !args.includes('--target-dir');
const source = receipt && inputHash();
const previous = source && statSync(app,{throwIfNoEntry:false})?.ctimeMs;
const result = spawnSync(process.execPath, [cli, ...args], { env, stdio: 'inherit' });
if (result.error) throw result.error;
process.exitCode = result.status ?? 1;
if(source && result.status===0 && statSync(app,{throwIfNoEntry:false})?.ctimeMs > (previous ?? 0)) {
  recordBuild(app,source);
}
