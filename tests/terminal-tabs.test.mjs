import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  activeTab, closeExited, closeTab, emptyTabs, needsConfirmation, openTab, renameTab, setTabState, activateTab, TAB_MAX
} from '../src/lib/terminal-tabs.ts';

test('tabs are independent sessions and switching never closes them', () => {
  let tabs = openTab(emptyTabs(), 'web-1');
  tabs = openTab(tabs, 'db-1');
  tabs = openTab(tabs, 'web-1');
  assert.deepEqual(tabs.order, [1, 2, 3]);
  assert.equal(tabs.active, 3, 'новая вкладка становится активной');
  tabs = activateTab(tabs, 1);
  assert.equal(activeTab(tabs).host, 'web-1');
  assert.equal(Object.keys(tabs.byId).length, 3, 'переключение не закрывает вкладки');
  assert.equal(activateTab(tabs, 99), tabs);
});

test('state tracking distinguishes connecting, connected and exited', () => {
  let tabs = openTab(emptyTabs(), 'web-1');
  assert.equal(tabs.byId[1].state, 'connecting');
  assert.equal(needsConfirmation(tabs.byId[1]), true);
  tabs = setTabState(tabs, 1, 'connected');
  assert.equal(needsConfirmation(tabs.byId[1]), true);
  tabs = setTabState(tabs, 1, 'exited', 0);
  assert.equal(tabs.byId[1].exitCode, 0);
  assert.equal(needsConfirmation(tabs.byId[1]), false, 'завершённую вкладку закрываем без вопроса');
  assert.equal(setTabState(tabs, 42, 'connected'), tabs);
});

test('renaming keeps the alias as fallback', () => {
  let tabs = openTab(emptyTabs(), 'web-1');
  tabs = renameTab(tabs, 1, '  production shell ');
  assert.equal(tabs.byId[1].title, 'production shell');
  assert.equal(tabs.byId[1].customTitle, 'production shell');
  tabs = renameTab(tabs, 1, 'web-1');
  assert.equal(tabs.byId[1].customTitle, null);
  assert.equal(tabs.byId[1].title, 'web-1');
});

test('closing picks the neighbouring tab and is the only way a session ends', () => {
  let tabs = openTab(emptyTabs(), 'a');
  tabs = openTab(tabs, 'b');
  tabs = openTab(tabs, 'c');
  tabs = closeTab(tabs, 3);
  assert.equal(tabs.active, 2, 'правой нет — берём левую');
  tabs = activateTab(tabs, 1);
  tabs = closeTab(tabs, 1);
  assert.equal(tabs.active, 2, 'берём правую соседнюю');
  tabs = closeTab(tabs, 2);
  assert.equal(tabs.active, null);
  assert.deepEqual(tabs.order, []);
  assert.equal(closeTab(tabs, 7), tabs);
});

test('the tab limit and closeExited keep live sessions', () => {
  let tabs = emptyTabs();
  for (let i = 0; i < TAB_MAX; i++) tabs = openTab(tabs, `host-${i}`);
  assert.equal(openTab(tabs, 'one-too-many'), null);
  tabs = setTabState(tabs, 1, 'exited', 255);
  tabs = setTabState(tabs, 3, 'exited', 1);
  tabs = activateTab(tabs, 5);
  const kept = closeExited(tabs);
  assert.deepEqual(kept.order.filter(id => id === 1 || id === 3), []);
  assert.equal(kept.order.length, TAB_MAX - 2);
  assert.equal(kept.active, 5);
  assert.equal(kept.byId[5].state, 'connecting', 'живые вкладки не тронуты');
});
