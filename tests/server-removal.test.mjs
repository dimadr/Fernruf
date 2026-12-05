import assert from 'node:assert/strict';
import { test } from 'node:test';
import {
  createGroup, emptyOrganisation, groupIdOf, isFavourite, moveServer, removeServer, toggleFavourite
} from '../src/lib/organisation.ts';

test('a server that no longer exists is forgotten together with its group and favourite mark', () => {
  let org = createGroup(emptyOrganisation(), 'Web');
  org = moveServer(org, 'old', org.groups[0].id);
  org = moveServer(org, 'keep', org.groups[0].id);
  org = toggleFavourite(org, 'old');
  org = removeServer(org, 'old');
  assert.equal(groupIdOf(org, 'old'), null);
  assert.equal(isFavourite(org, 'old'), false);
  assert.equal(groupIdOf(org, 'keep'), org.groups[0].id, 'other servers keep their place');
  assert.deepEqual(org.groups.map(group => group.name), ['Web'], 'groups stay');
});
