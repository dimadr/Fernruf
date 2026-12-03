import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  clampRatio, defaultLayout, layoutKey, monitorShown, RATIO_MAX, RATIO_MIN, ratioFromDrag, readLayout,
  terminalShare, writeLayout
} from '../src/lib/terminal-layout.ts';

test('the layout survives storage and damaged values fall back to defaults', () => {
  assert.deepEqual(readLayout(null), defaultLayout());
  for (const raw of ['', 'not json', '[]', '"x"']) assert.deepEqual(readLayout(raw), defaultLayout());
  assert.equal(layoutKey, 'fernruf.terminalLayout');
  const saved = { ratio: 0.3, size: 'full', monitor: false };
  assert.deepEqual(readLayout(writeLayout(saved)), saved);
  const manual = readLayout(JSON.stringify({ ratio: 0.7, size: 'split', monitor: true }));
  assert.deepEqual(manual, { ratio: 0.7, size: 'split', monitor: true });
  // Unknown fields and values never break the layout.
  assert.deepEqual(readLayout(JSON.stringify({ ratio: 0.2, extra: 1 })), { ratio: 0.2, size: 'split', monitor: null });
});

test('the splitter ratio is clamped so that both halves stay usable', () => {
  assert.equal(clampRatio(0.5), 0.5);
  assert.equal(clampRatio(0), RATIO_MIN);
  assert.equal(clampRatio(3), RATIO_MAX);
  assert.equal(clampRatio('0.7'), 0.5);
  assert.equal(clampRatio(NaN), 0.5);
  assert.deepEqual(readLayout(JSON.stringify({ ratio: 99 })), { ratio: RATIO_MAX, size: 'split', monitor: null });
  assert.deepEqual(readLayout(JSON.stringify({ ratio: 'half' })), defaultLayout());
});

test('dragging the splitter down gives monitoring more room', () => {
  assert.equal(ratioFromDrag(0.5, 100, 1000), 0.6);
  assert.equal(ratioFromDrag(0.5, -100, 1000), 0.4);
  assert.equal(ratioFromDrag(0.5, 5000, 1000), RATIO_MAX);
  assert.equal(ratioFromDrag(0.5, -5000, 1000), RATIO_MIN);
  // A hidden pane has no height: the ratio stays where it was.
  assert.equal(ratioFromDrag(0.5, 120, 0), 0.5);
});

test('monitoring is shown while it is active unless the user decides otherwise', () => {
  const auto = defaultLayout();
  assert.equal(monitorShown(auto, true), true);
  assert.equal(terminalShare(auto, true), 0.5);
  // Without active monitoring the terminal takes the whole work area.
  assert.equal(monitorShown(auto, false), false);
  assert.equal(terminalShare(auto, false), null);
  assert.equal(monitorShown({ ...auto, size: 'full' }, true), false);
  assert.equal(terminalShare({ ...auto, size: 'full' }, true), null);
  assert.equal(monitorShown({ ...auto, monitor: false }, true), false);
  assert.equal(monitorShown({ ...auto, monitor: true }, false), true);
  assert.equal(terminalShare({ ratio: 0.25, size: 'split', monitor: true }, false), 0.75);
});
