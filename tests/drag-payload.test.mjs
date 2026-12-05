import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  acceptsDrag, endDrag, readDrag, SERVER_MIME, SIDEBAR_MOVE, TERMINAL_MIME, writeDrag
} from '../src/lib/drag-payload.ts';

// A minimal stand-in for DataTransfer: only what the payload module uses.
class FakeTransfer {
  data = new Map();
  effectAllowed = 'uninitialized';
  get types() { return Array.from(this.data.keys()); }
  setData(type, value) { this.data.set(type, value); }
  getData(type) { return this.data.get(type) ?? ''; }
}
const transfer = () => new FakeTransfer();

test('a server and an open session are different payloads that cannot be confused', () => {
  const server = transfer();
  writeDrag(server, { kind: 'server', alias: 'web-1' });
  assert.deepEqual(readDrag(server), { kind: 'server', alias: 'web-1' });
  assert.equal(server.effectAllowed, 'move');

  const session = transfer();
  writeDrag(session, { kind: 'terminal', tabId: 7 });
  assert.deepEqual(readDrag(session), { kind: 'terminal', tabId: 7 });

  // Neither payload reads as the other kind.
  assert.equal(server.types.includes(TERMINAL_MIME), false);
  assert.equal(session.types.includes(SERVER_MIME), false);
});

test('a server named like a number is still a server, not a session', () => {
  // The text fallback of a session is its tab ID; a server alias can look the same.
  const server = transfer();
  writeDrag(server, { kind: 'server', alias: '123' });
  const session = transfer();
  writeDrag(session, { kind: 'terminal', tabId: 123 });
  assert.equal(server.getData('text/plain'), session.getData('text/plain'), 'the plain text alone is ambiguous');
  assert.deepEqual(readDrag(server), { kind: 'server', alias: '123' });
  assert.deepEqual(readDrag(session), { kind: 'terminal', tabId: 123 }, 'the typed payload tells them apart');
});

test('malformed or foreign payloads are refused instead of guessed', () => {
  endDrag();
  const bad = transfer();
  bad.setData(TERMINAL_MIME, '{"tabId":"seven"}');
  assert.equal(readDrag(bad), undefined, 'a tab ID must be a positive integer');
  bad.setData(TERMINAL_MIME, '{"tabId":-1}');
  assert.equal(readDrag(bad), undefined);
  bad.setData(TERMINAL_MIME, 'not json');
  assert.equal(readDrag(bad), undefined);

  const alias = transfer();
  alias.setData(SERVER_MIME, JSON.stringify({ alias: 'bad alias!' }));
  assert.equal(readDrag(alias), undefined, 'an alias must be a valid SSH alias');
  alias.setData(SERVER_MIME, JSON.stringify({ alias: '' }));
  assert.equal(readDrag(alias), undefined);

  endDrag();
  const foreign = transfer();
  foreign.setData('text/plain', 'web-1');
  foreign.setData(SIDEBAR_MOVE, 'web-1');
  assert.equal(readDrag(foreign), undefined, 'the sidebar’s own group drag is not a workspace drop');
  assert.equal(readDrag(transfer()), undefined);
});

test('targets accept only typed drags', () => {
  const server = transfer();
  writeDrag(server, { kind: 'server', alias: 'web-1' });
  const session = transfer();
  writeDrag(session, { kind: 'terminal', tabId: 1 });
  const own = transfer();
  own.setData(SIDEBAR_MOVE, 'web-1');
  assert.equal(acceptsDrag(server), true);
  assert.equal(acceptsDrag(session), true);
  assert.equal(acceptsDrag(own), false, 'a drag inside the sidebar is left to the sidebar');
});

test('a target that cannot read the data yet still knows what the page is dragging', () => {
  const source = transfer();
  writeDrag(source, { kind: 'terminal', tabId: 5 });
  // A `dragover` event: the target must accept or refuse before the data can be read.
  const unreadable = transfer();
  assert.deepEqual(readDrag(unreadable), { kind: 'terminal', tabId: 5 });
  endDrag();
  assert.equal(readDrag(unreadable), undefined, 'nothing is accepted once the drag is over');
  assert.equal(readDrag(null), undefined);
});

test('data that can be read wins over the remembered drag', () => {
  const server = transfer();
  writeDrag(server, { kind: 'server', alias: 'web-1' });
  const session = transfer();
  writeDrag(session, { kind: 'terminal', tabId: 9 });
  assert.deepEqual(readDrag(server), { kind: 'server', alias: 'web-1' });
  endDrag();
  assert.deepEqual(readDrag(server), { kind: 'server', alias: 'web-1' }, 'a dropped payload needs no memory');
});

test('during dragover the browser lists the type but hands out no data', () => {
  const source = transfer();
  writeDrag(source, { kind: 'server', alias: 'web-1' });
  const over = new FakeTransfer();
  for (const type of source.types) over.setData(type, 'x');
  over.getData = () => '';
  assert.deepEqual(readDrag(over), { kind: 'server', alias: 'web-1' }, 'the drag that the page started decides');
  endDrag();
  assert.equal(readDrag(over), undefined, 'without a drag of this page nothing is accepted');
});
