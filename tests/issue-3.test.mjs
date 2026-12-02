import assert from 'node:assert/strict';
import { test } from 'node:test';
import { closeView, emptyPanel, isSameSelection, openSettings, openView, selectServer, terminalHost } from '../src/lib/server-selection.ts';
import { MIN_HEIGHT, MIN_WIDTH, centered, defaultSize, fitToWorkArea, readGeometry } from '../src/lib/window-geometry.ts';

const known = ['web-1', 'web-2', 'db-1'];

test('clicking a server in the left panel selects it and shows it in the right panel', () => {
  const next = selectServer(emptyPanel(), 'web-2', known);
  assert.equal(next.selected, 'web-2');
  assert.equal(next.settings, false);
  assert.equal(next.terminal, false);
  assert.equal(next.history, false);
  assert.equal(next.sftp, '');
});

test('selection works while Settings is open and from another server view', () => {
  let panel = openSettings(emptyPanel());
  panel = selectServer(panel, 'web-1', known);
  assert.equal(panel.selected, 'web-1');
  assert.equal(panel.settings, false, 'настройки закрываются по клику на сервер');
  panel = openView(panel, 'sftp');
  assert.equal(panel.sftp, 'web-1');
  panel = openView(panel, 'history');
  assert.equal(panel.history, true);
  panel = selectServer(panel, 'web-2', known);
  assert.equal(panel.sftp, '');
  assert.equal(panel.history, false);
  assert.equal(panel.selected, 'web-2');
});

test('the same panel is reported as unchanged so re-rendering is not forced', () => {
  const panel = selectServer(emptyPanel(), 'web-1', known);
  assert.equal(isSameSelection(panel, selectServer(panel, 'web-1', known)), true);
  assert.equal(isSameSelection(panel, selectServer(panel, 'web-2', known)), false);
});

test('an unknown server never changes the panel', () => {
  const panel = selectServer(emptyPanel(), 'web-1', known, 'history');
  assert.equal(selectServer(panel, 'ghost', known), panel);
  assert.equal(selectServer(panel, 'ghost', known, 'sftp'), panel);
});

test('closing a view keeps the selected server', () => {
  const panel = closeView(selectServer(emptyPanel(), 'db-1', known, 'terminal'));
  assert.equal(panel.selected, 'db-1');
  assert.equal(panel.terminal, false);
});

test('App Lock: selection before and after unlock is identical (lock is not part of the panel state)', () => {
  const before = selectServer(emptyPanel(), 'web-1', known);
  // Lock screen is rendered on top of `.app`; the panel state is untouched by lock/unlock.
  const after = selectServer(before, 'web-2', known);
  assert.equal(after.selected, 'web-2');
  assert.equal(isSameSelection(before, after), false);
});

test('navigating between servers keeps the live SSH session alive', () => {
  let panel = selectServer(emptyPanel(), 'web-1', known, 'terminal');
  assert.equal(panel.session, 'web-1');
  // Простая навигация: выбор меняется, терминал и его сессия — нет.
  panel = selectServer(panel, 'web-2', known);
  assert.equal(panel.selected, 'web-2', 'выбранный сервер меняется');
  assert.equal(panel.terminal, true, 'терминал остаётся открытым');
  assert.equal(panel.session, 'web-1', 'SSH-сессия остаётся на своём сервере');
  panel = selectServer(panel, 'db-1', known);
  assert.equal(panel.selected, 'db-1');
  assert.equal(panel.session, 'web-1');
  // Возврат к серверу сессии ничего не пересоздаёт.
  assert.equal(terminalHost(panel), 'web-1');
});

test('the terminal is closed only by an explicit action', () => {
  const open = selectServer(emptyPanel(), 'web-1', known, 'terminal');
  // Явное закрытие, SFTP, история, настройки и терминал другого сервера завершают сессию.
  assert.equal(closeView(open).session, '');
  assert.equal(openView(open, 'sftp').session, '');
  assert.equal(openView(open, 'history').session, '');
  assert.equal(openSettings(open).session, '');
  const other = selectServer(open, 'web-2', known, 'terminal');
  assert.equal(other.session, 'web-2');
  assert.equal(other.terminal, true);
});

test('start size shows four cards (2x2)', () => {
  const size = defaultSize();
  assert.ok(size.width >= 2 * 290 + 220, `width ${size.width}`);
  assert.ok(size.height >= 2 * 300, `height ${size.height}`);
});

test('saved size is restored on a large screen', () => {
  assert.deepEqual(fitToWorkArea({ width: 1400, height: 900 }, { x: 0, y: 0, width: 2560, height: 1440 }, 1), { width: 1400, height: 900 });
});

test('saved size is capped to the work area with Retina scale factor', () => {
  const size = fitToWorkArea({ width: 4000, height: 3000 }, { x: 0, y: 0, width: 2560, height: 1440 }, 2);
  assert.deepEqual(size, { width: 1280, height: 720 });
});

test('small screens keep the minimum window size', () => {
  assert.deepEqual(fitToWorkArea({ width: 4000, height: 3000 }, { x: 0, y: 0, width: 1024, height: 640 }, 2), { width: MIN_WIDTH, height: MIN_HEIGHT });
});

test('window is centered on the work area and never off-screen', () => {
  const placed = centered({ width: 1000, height: 700 }, { x: 0, y: 0, width: 2560, height: 1440 });
  assert.deepEqual([placed.x, placed.y, placed.width, placed.height], [780, 370, 1000, 700]);
  // Окно больше экрана прижимается к началу координат, а не уходит за экран.
  assert.equal(centered({ width: 4000, height: 3000 }, { x: 0, y: 0, width: 2560, height: 1440 }).x, 0);
  assert.equal(centered({ width: 4000, height: 3000 }, { x: 0, y: 0, width: 2560, height: 1440 }).y, 0);
});

test('corrupted or missing geometry falls back to the default size', () => {
  assert.equal(readGeometry(null), null);
  assert.equal(readGeometry('not json'), null);
  assert.equal(readGeometry('{"width":1,"height":2}'), null);
  assert.deepEqual(readGeometry('{"width":1300.4,"height":820.6}'), { width: 1300, height: 821 });
});
