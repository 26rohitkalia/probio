import test from 'node:test';
import assert from 'node:assert/strict';
import { compareReviews, findingKey, groupPins, keepReview } from '../ui/findings.js';

const row = (headline, verdict = 'risky', from = 'Crosstalk') => ({ from, headline, verdict });
const store = () => { const m = new Map(); return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, v) }; };

test('a finding keeps its identity when its figures move', () => {
  assert.equal(findingKey(row('R1 at 90 °C')), findingKey(row('R1 at 95.5 °C')));
  assert.notEqual(findingKey(row('R1 at 90 °C')), findingKey(row('R2 at 90 °C')));
  assert.notEqual(findingKey(row('3V3 is low')), findingKey(row('5V is low')));
});

test('only tools evaluated both times are compared', () => {
  const before = { rows: [row('A'), row('B', 'risky', 'Heat'), row('C')], sources: ['Crosstalk', 'Heat'] };
  const now = { rows: [row('A', 'bad'), row('D'), row('E', 'bad', 'Pairs')], sources: ['Crosstalk', 'Pairs'] };
  const c = compareReviews(before, now);
  assert.deepEqual([[...c.fresh], [...c.worse], c.resolved.map((r) => r.headline)], [['Crosstalk|D'], ['Crosstalk|A'], ['C']]);
  assert.equal(compareReviews(null, now).fresh.size, 0);
});

test('a review is compared with the last one that differed', () => {
  const s = store();
  const keep = (...rows) => keepReview(s, '/p', { rows, sources: ['Crosstalk'] });
  assert.equal(keep(row('A')).fresh.size, 0);
  assert.equal(keep(row('B')).resolved.length, 1);
  assert.equal(keep(row('B')).resolved.length, 1);
  assert.equal(keep(row('B'), row('Passes', 'good')).fresh.size, 1);
});

test('pins that cover each other become one', () => {
  assert.deepEqual(groupPins([{ n: 1, x: 0, y: 0 }, { n: 2, x: 10, y: 5 }, { n: 3, x: 50, y: 0 }]).map((g) => g.members), [[1, 2], [3]]);
});
