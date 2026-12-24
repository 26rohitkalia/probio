import assert from 'node:assert/strict';
import test from 'node:test';
import { workOut, writeValue } from '../ui/value_math.js';

test('sums are worked out', () => {
  for (const [text, want] of [
    ['10k/3', '3.333k'], ['2*4.7k', '9.4k'], ['4k7*2', '9.4k'], ['10k+4.7k', '14.7k'], ['1M/2', '500k'],
    ['(1k + 2k) * 2', '6k'], ['1u + 100n', '1.1u'], ['10k+10%', '11k'], ['10k - 10%', '9k'], ['2*1e-6', '2u'],
    ['2 * -3', '-6'], ['1/(2*3.1416*1k*100n)', '1.592k'], ['3*1meg', '3Meg'], ['100n / 50', '2n'], ['100n/2', '50n'], ['10k/50', '200'],
  ]) assert.equal(workOut(text), want, text);
});

test('a leading operator starts from the value in the box', () => {
  for (const [text, current, want] of [
    ['+10%', '10k', '11k'], ['-5%', '100', '95'], ['*2', '4k7', '9.4k'], ['/3', '10k', '3.333k'],
    ['*2', '100nF 50V X7R', '200nF 50V X7R'], ['+10%', '10kΩ', '11kΩ'], ['*2', '1F', '2F'], ['*2', 'BC547', null], ['+10%', '', null],
  ]) assert.equal(workOut(text, current), want, `${current} ${text}`);
});

test('everything that is not a sum is left alone', () => {
  for (const text of ['10k', '4k7', '1e-6', '1e+3', '-5', '+5', 'abc', 'BC547', '2N3904', 'IRF540-N', '1N4148W-7-F', '10uF/16V', '100n/50V', '100n/50', '4u7/6.3', '10uF/16',
    '10k/0.25W', '10k-1%', '10k 1%', 'SIN(0 1 1k)', 'PULSE(0 5 0 1n 1n 5u 10u)', 'LM358/NS', '1/0', '10k/', '', 'R_1206', '20..20k']) {
    assert.equal(workOut(text, '10k'), null, text);
  }
});

test('results are short and readable', () => {
  assert.deepEqual([0, 999.99, 4700, 2.2e6, 1e-9, -3.3, 1e-16].map(writeValue), ['0', '1k', '4.7k', '2.2Meg', '1n', '-3.3', '0.1f']);
});
