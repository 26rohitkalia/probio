import test from 'node:test';
import assert from 'node:assert/strict';
import { effects, sentence } from '../ui/circuit_answers.js';
import { inOrder, powerTreeHtml } from '../ui/power_tree.js';

test('only whole names of parts become links', () => {
  const html = sentence('R1 and R10 divide +5V<R1>', ['R1', 'R10']);
  assert.equal((html.match(/data-answer-part="R1"/g) || []).length, 2);
  assert.equal((html.match(/data-answer-part="R10"/g) || []).length, 1);
  assert.ok(html.includes('&lt;') && !html.includes('<R1>'));
  assert.ok(sentence('It ends at R1.', ['R1']).includes('data-answer-part="R1"'));
  assert.ok(!sentence('XR1 and R1_2', ['R1']).includes('button'));
});

test('parts without a noticeable effect are left out', () => {
  const part = (reference, span) => ({ reference, span });
  const list = effects({ nominal: 5, parts: [part('R1', 0.2), part('R2', 0.05), part('R3', 1e-6)] });
  assert.deepEqual(list.map((p) => [p.reference, p.share]), [['R1', 1], ['R2', 0.25]]);
  assert.deepEqual(effects({ nominal: 5, parts: [part('R1', 0)] }), []);
});

test('a supply is followed by those made from it', () => {
  const s = (net, parent) => ({ net, parent });
  assert.deepEqual(inOrder([s('a', null), s('b', null), s('c', 0), s('d', 2)]).map((x) => `${x.net}${x.depth}`), ['a0', 'c1', 'd2', 'b0']);
});

test('a supply that nothing feeds shows no made-up voltage', () => {
  const supply = (net, volts, from) => ({ net, volts, from, named: true, amps: 0, takes: [], unknown: [], parent: null });
  const html = powerTreeHtml([supply('+12V', 12, 'name'), supply('-VAA', 28000, 'unknown'), supply('AUX', 2.6, 'unknown')]);
  assert.ok(!html.includes('kV') && html.includes('—') && html.includes('2.6'));
});
