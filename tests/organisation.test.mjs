import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  createGroup, deleteGroup, dropTargets, emptyOrganisation, groupPath, isDescendant, isFavourite, moveGroup,
  moveServer, readOrganisation, renameGroup, toggleFavourite, tree
} from '../src/lib/organisation.ts';
import { search } from '../src/lib/search.ts';

// Детерминированные id, чтобы проверять структуру.
let counter = 0;
globalThis.crypto.randomUUID = () => `g${++counter}`;
const servers = ['web-1', 'web-2', 'db-1', 'cache'];

function fixture() {
  counter = 0;
  let org = createGroup(emptyOrganisation(), 'Прод', null);
  const prod = org.groups[0].id;
  org = createGroup(org, 'API', prod);
  org = createGroup(org, 'Внутренний', null);
  org = moveServer(org, 'web-1', 'g2');
  org = moveServer(org, 'web-2', 'g2');
  org = moveServer(org, 'db-1', prod);
  return { org, prod };
}

test('groups nest and the tree reflects membership', () => {
  const { org } = fixture();
  assert.equal(org.groups.length, 3);
  assert.equal(groupPath(org.groups, 'g2'), 'Прод → API');
  const view = tree(org, servers);
  assert.deepEqual(view.roots.map(n => n.group.name), ['Внутренний', 'Прод']);
  const api = view.roots[1].children[0];
  assert.equal(api.group.name, 'API');
  assert.deepEqual(api.servers, ['web-1', 'web-2']);
  assert.deepEqual(view.roots[1].servers, ['db-1']);
  assert.deepEqual(view.ungrouped, ['cache']);
});

test('a group cannot be moved into itself or its descendant', () => {
  const { org } = fixture();
  assert.equal(isDescendant(org.groups, 'g1', 'g2'), true, 'g2 лежит внутри g1');
  assert.equal(moveGroup(org, 'g1', 'g2'), null);
  assert.equal(moveGroup(org, 'g1', 'missing'), null);
  assert.ok(moveGroup(org, 'g3', 'g2'));
  assert.deepEqual(dropTargets(org, 'g1').map(t => t.id), ['g3']);
});

test('deleting a group keeps servers, children and favourites', () => {
  const { org, prod } = fixture();
  const withFav = toggleFavourite(org, 'web-1');
  const after = deleteGroup(withFav, prod);
  assert.equal(after.groups.length, 2);
  assert.equal(after.groups.find(g => g.id === 'g2').parentId, null, 'дочерняя группа поднята в корень');
  assert.equal(after.members['db-1'], undefined, 'сервер стал «Без группы»');
  assert.equal(after.members['web-1'], 'g2', 'сервер остался в своей группе');
  assert.deepEqual(after.favourites, ['web-1']);
  assert.deepEqual(tree(after, servers).ungrouped, ['cache', 'db-1']);
});

test('rename, create and move validate their input', () => {
  const { org } = fixture();
  assert.equal(renameGroup(org, 'g1', ''), null);
  assert.equal(renameGroup(org, 'missing', 'x'), null);
  assert.equal(renameGroup(org, 'g1', '  Production ').groups[0].name, 'Production');
  assert.equal(createGroup(org, '   '), null);
  assert.equal(createGroup(org, 'X', 'missing'), null);
  const moved = moveServer(org, 'cache', 'g3');
  assert.equal(moved.members.cache, 'g3');
  assert.deepEqual(moveServer(org, 'bad alias!', 'g3').members, org.members);
  assert.deepEqual(moveServer(org, 'cache', 'missing').members, org.members);
});

test('favourites toggle without touching groups', () => {
  const { org } = fixture();
  const once = toggleFavourite(org, 'db-1');
  assert.equal(isFavourite(once, 'db-1'), true);
  assert.equal(isFavourite(toggleFavourite(once, 'db-1'), 'db-1'), false);
  assert.deepEqual(toggleFavourite(org, 'nope!').favourites, []);
});

test('corrupted saved organisation is repaired, never fatal', () => {
  const broken = readOrganisation(JSON.stringify({
    groups: [
      { id: 'a', name: 'A', parentId: 'b' }, { id: 'b', name: 'B', parentId: 'a' },
      { id: 'c', name: 'C', parentId: 'ghost' }, { id: 'a', name: 'dup' }, { id: 'd', name: '' }
    ],
    members: { 'web-1': 'a', 'bad host': 'a', 'web-2': 'zzz' },
    favourites: ['web-1', 'web-1', 'bad!', 5]
  }));
  assert.deepEqual(broken.groups.map(g => g.id), ['a', 'b', 'c']);
  assert.equal(broken.groups[0].parentId, null, 'цикл разорван');
  assert.equal(broken.groups[2].parentId, null, 'сирота в корне');
  assert.deepEqual(broken.members, { 'web-1': 'a' });
  assert.deepEqual(broken.favourites, ['web-1']);
  assert.deepEqual(readOrganisation('not json'), emptyOrganisation());
  assert.deepEqual(readOrganisation(null), emptyOrganisation());
});

test('search matches alias, address, user and nested group name', () => {
  const { org } = fixture();
  org.favourites = [];
  const details = new Map([
    ['web-1', { alias: 'web-1', hostname: '10.0.0.11', port: 22, user: 'deploy' }],
    ['db-1', { alias: 'db-1', hostname: 'db.internal', port: 2222, user: 'postgres' }]
  ]);
  assert.deepEqual(search(servers, details, org, ''), [...servers]);
  assert.deepEqual(search(servers, details, org, 'API'), ['web-1', 'web-2']);
  assert.deepEqual(search(servers, details, org, 'прод'), ['web-1', 'web-2', 'db-1'], 'родительская группа находит вложенные');
  assert.deepEqual(search(servers, details, org, '10.0.0.11'), ['web-1']);
  assert.deepEqual(search(servers, details, org, 'postgres'), ['db-1']);
  assert.deepEqual(search(servers, details, org, 'web api'), ['web-1', 'web-2'], 'все слова должны совпасть');
  assert.deepEqual(search(servers, details, org, 'nothing'), []);
  assert.deepEqual(servers, ['web-1', 'web-2', 'db-1', 'cache'], 'исходные данные не меняются');
});
