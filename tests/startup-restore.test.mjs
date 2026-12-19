import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
import { runInNewContext } from 'node:vm';

test('startup passes the saved locale to the native restore dialog before importing hosts', async () => {
  const read = path => readFileSync(new URL('../src/' + path, import.meta.url), 'utf8');
  const code = stripTypeScriptTypes(read('lib/i18n/index.svelte.ts'))
    .replace(/^import .*$/gm, '').replaceAll('export ', '');
  const page = read('routes/+page.svelte');
  const call = page.match(/const status = await (invoke<LockStatus>\('applock_status'.*?\));/);
  assert.ok(call && call.index < page.indexOf('void importServers()', call.index));
  for (const locale of ['ru', 'en', 'de', 'zh']) {
    const actual = await runInNewContext(code + '\n' + stripTypeScriptTypes(call[1]), {
      $state: x => x, document: { documentElement: {} },
      localStorage: { getItem: key => key === 'fernruf.locale' ? locale : null },
      navigator: { languages: [locale === 'en' ? 'de-DE' : 'en-US'] },
      invoke: (_, args) => args.startupLocale
    });
    assert.equal(actual, locale);
  }
});
