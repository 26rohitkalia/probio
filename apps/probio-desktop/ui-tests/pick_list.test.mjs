import test from 'node:test';
import assert from 'node:assert/strict';
import { matching, matchRank } from '../ui/pick_list.js';
import { estimateLeft, timeLeft } from '../ui/instrument_kit.js';

const labels = (query, ...names) => matching(names.map((label) => ({ label })), query).map((e) => e.label);

test('a search finds nets by any part of their name, the closest first', () => {
  assert.deepEqual(labels('sda', 'USB_DATA', '/I2C1_SDA', 'SDA', 'SDA_EXT', 'BUSDA'), ['SDA', 'SDA_EXT', '/I2C1_SDA', 'BUSDA']);
  assert.deepEqual(labels('ddr dq1', '/DDR/DQ1', '/DDR/DQ10', '/DDR/CLK', 'DQ1'), ['/DDR/DQ1', '/DDR/DQ10']);
  assert.deepEqual(labels(' ', 'B', 'A'), ['B', 'A']);
  assert.equal(matchRank('VCC', 'x'), null);
});

test('the time that is left is coarse, and absent while it is too early to tell', () => {
  assert.equal(timeLeft(estimateLeft(500, 0.5)), '');
  assert.equal(timeLeft(estimateLeft(4000, 0.25)), 'About 15 s left');
  assert.equal(timeLeft(estimateLeft(4000, 0.5)), 'About 4 s left');
  assert.equal(timeLeft(200), 'About 3 min left');
  assert.equal(timeLeft(NaN), '');
});
