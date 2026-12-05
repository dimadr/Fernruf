import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';

const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
const acl = read('../src-tauri/capabilities/default.json') + read('../src-tauri/permissions/ssh-manager.toml');

test('every plugin API the page uses is allowed by the capability', () => {
  const page = read('../src/routes/+page.svelte');
  // The page subscribes to backend events. Without the permission the call is rejected and the
  // lock screen never learns about a lock that the backend started.
  if (/from '@tauri-apps\/api\/event'/.test(page)) {
    assert.match(acl, /core:event:allow-listen/);
    assert.match(acl, /core:event:allow-unlisten/);
  }
  if (/ssh_host_remove/.test(page)) assert.match(acl, /ssh_host_remove/);
});
