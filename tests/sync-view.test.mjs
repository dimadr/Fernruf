import test from 'node:test';
import assert from 'node:assert/strict';
import { replay, readView } from '../src/lib/sync-view.ts';

const base = {manual:['one'], enabled:[], interval:30, theme:'dark'};
test('recovery incorporates local edits after another window commits', () => {
  const local = {...base, manual:['two'], interval:60};
  const stored = {...base, manual:['one','three'], theme:'light'};
  assert.deepEqual(replay(base, local, stored), {...stored, manual:['three','two'], interval:60});
});
test('divergent intervals require a choice and never discard independent edits', () => {
  const local = {...base, interval:15, enabled:['one']}, stored = {...base, interval:120};
  assert.equal(replay(base,local,stored),undefined);
  assert.deepEqual(replay(base,local,stored,'saved'),{...stored,enabled:['one']});
  assert.deepEqual(replay(base,local,stored,'local'),local);
  assert.equal(readView({...base,enabled:[null]}),undefined);
  assert.deepEqual(replay(undefined,local,stored),stored);
});
