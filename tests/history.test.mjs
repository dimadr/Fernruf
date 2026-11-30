import { test } from 'node:test';
import assert from 'node:assert/strict';
import { trace, rate } from '../src/lib/history.ts';

test('missing observations split paths; zero and isolated observations remain visible', () => {
  const points = [0, 25, null, 40, 60].map((cpu,i) => ({at:i+1,cpu,gap:i===4,net_gap:false,net_rx:cpu}));
  const s={start:0,end:6,points};
  const path=trace(s,'cpu',100);
  assert.equal(path.match(/M/g).length,3);
  assert.equal(path.match(/L/g).length,1);
  assert.match(path,/M60\.00 82\.00/);
  assert.equal(trace({...s,points:[]},'cpu',100),'');
  points[1].net_gap=true;
  assert.equal(trace(s,'net_rx',100).match(/M/g).length,4);
  assert.equal(trace(s,'cpu',100),path);
});
test('network rate labels use bytes per second', () => {
  assert.equal(rate(0),'0 Б/с');
  assert.equal(rate(1536),'1.5 КиБ/с');
});
