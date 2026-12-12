import test from 'node:test';
import assert from 'node:assert/strict';
import { replay, readView, replayOrganisation, needsSyncRecovery } from '../src/lib/sync-view.ts';

const base = {enabled:[], interval:30, theme:'dark'};
test('recovery incorporates local edits after another window commits', () => {
  const local = {...base, interval:60};
  const stored = {...base, theme:'light'};
  assert.deepEqual(replay(base, local, stored), {...stored, interval:60});
});
test('divergent intervals require a choice and never discard independent edits', () => {
  const local = {...base, interval:15, enabled:['one']}, stored = {...base, interval:120};
  assert.equal(replay(base,local,stored),undefined);
  assert.deepEqual(replay(base,local,stored,'saved'),{...stored,enabled:['one']});
  assert.deepEqual(replay(base,local,stored,'local'),local);
  assert.equal(readView({...base,enabled:[null]}),undefined);
  assert.deepEqual(replay(undefined,local,stored),stored);
});

test('organisation recovery restores a saved change and preserves divergent local edits until a choice', () => {
  const clean = {groups:[], members:{}, favourites:[]};
  const local = {...clean, favourites:['local']};
  const saved = {...clean, favourites:['saved']};
  assert.deepEqual(replayOrganisation(clean, clean, saved), saved);
  assert.deepEqual(replayOrganisation(clean, local, clean), local);
  assert.equal(replayOrganisation(clean, local, saved), undefined);
  assert.deepEqual(replayOrganisation(clean, local, saved, 'saved'), saved);
  assert.equal(replayOrganisation(undefined, local, saved), undefined);
});

test('old receipts cannot supply hosts or skip organisation recovery', () => {
  const view = readView({...base, manual:['removed']});
  assert.deepEqual(view, base);
  assert.equal(needsSyncRecovery('same', 'same', !!view.organisation), true);
  assert.equal(needsSyncRecovery('same', 'same', true), false);
});
