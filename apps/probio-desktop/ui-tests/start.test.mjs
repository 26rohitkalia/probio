import test from 'node:test';
import assert from 'node:assert/strict';
import { isFirstLaunch } from '../ui/start.js';

const store = (value) => ({ getItem: () => value });
test('the start card is for those who have opened nothing yet', () => {
  assert.equal(isFirstLaunch(store(null), { last: null, recents: [] }), true);
  assert.equal(isFirstLaunch(store('1'), { last: null, recents: [] }), false);
  assert.equal(isFirstLaunch(store(null), { last: { path: '/a' }, recents: [{}] }), false);
  assert.equal(isFirstLaunch({ getItem() { throw new Error('blocked'); } }, { last: null, recents: [] }), false);
});
