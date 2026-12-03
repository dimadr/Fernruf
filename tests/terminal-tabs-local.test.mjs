import assert from 'node:assert/strict';
import { test } from 'node:test';
import { closeTab, customTitle, emptyTabs, openTab, renameTab, TAB_MAX } from '../src/lib/terminal-tabs.ts';

test('each local terminal is a new tab of the system shell', () => {
  let tabs = openTab(emptyTabs(), 'zsh', { kind: 'local' });
  tabs = openTab(tabs, 'zsh', { kind: 'local' });
  assert.deepEqual(tabs.order, [1, 2]);
  assert.deepEqual(tabs.order.map(id => [tabs.byId[id].kind, tabs.byId[id].host]), [['local', 'zsh'], ['local', 'zsh']]);
  assert.equal(tabs.active, 2);
  // SSH tabs remain the default kind.
  assert.equal(openTab(emptyTabs(), 'web-1').byId[1].kind, 'ssh');
});

test('local and remote tabs share one limit', () => {
  let tabs = emptyTabs();
  for (let index = 0; index < TAB_MAX; index++) tabs = openTab(tabs, 'zsh', { kind: 'local' });
  assert.equal(openTab(tabs, 'web-1'), null);
  tabs = closeTab(tabs, 1);
  assert.equal(openTab(tabs, 'web-1').order.length, TAB_MAX);
});

test('a local tab is named by the interface unless the user renames it', () => {
  let tabs = openTab(emptyTabs(), 'zsh', { kind: 'local' });
  assert.equal(customTitle(tabs.byId[1]), null);
  tabs = renameTab(tabs, 1, 'build');
  assert.equal(customTitle(tabs.byId[1]), 'build');
  // Renaming back to the shell name returns to the interface title.
  tabs = renameTab(tabs, 1, 'zsh');
  assert.equal(customTitle(tabs.byId[1]), null);
  const ssh = openTab(emptyTabs(), 'web-1').byId[1];
  assert.equal(customTitle(ssh), 'web-1');
});
