import test from 'node:test';
import assert from 'node:assert/strict';
import { goalLimit, virtues } from '../ui/find_values.js';
import { describeChanges } from '../ui/checks.js';

test('a goal is a limit', () => {
  const about = goalLimit({ measure: 'avg', net: 'out', kind: 'about', value: -10 });
  assert.deepEqual([about.expression, about.min, about.max], ['avg(V(out))', -10.5, -9.5]);
  const least = goalLimit({ measure: 'bw', net: 'out', kind: 'min', value: 1e4 });
  assert.deepEqual([least.min, least.max, least.analysis], [1e4, null, 'ac']);
});

test('a way is only praised for what sets it apart', () => {
  const way = (n, off, watts) => ({ changes: new Array(n), off, watts });
  assert.deepEqual(virtues([way(1, 0.02, 1), way(2, 0.001, 1)]), [['Fewest changes'], ['Closest']]);
  assert.deepEqual(virtues([way(1, 0.02, 1)]), [[]]);
  assert.deepEqual(virtues([way(2, 0.01, null), way(2, 0.02, 1)]), [['Closest'], []]);
});

test('changes read as a phrase', () => {
  const c = (part, value) => ({ part, value });
  assert.equal(describeChanges([c('C1', '30p'), c('C2', '30p')]), 'C1 and C2 at 30p');
  assert.equal(describeChanges([c('R1', '1k'), c('R2', '2k')]), 'R1 at 1k, R2 at 2k');
});
