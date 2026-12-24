import test from 'node:test';
import assert from 'node:assert/strict';
import * as l from '../ui/limits.js';
import { defaultSweepRange, loopVerdict } from '../ui/small_signal_views.js';

test('an expression survives being split into signal and measure', () => {
  for (const measure of ['', 'max', 'min', 'avg', 'rms', 'vpp', 'bw']) {
    for (const signal of ['vout', 'I(R1)']) {
      assert.deepEqual(l.parseExpression(l.buildExpression(measure, signal)), { measure, signal });
    }
  }
  assert.deepEqual(l.parseExpression('Vrms(out)'), { measure: 'rms', signal: 'out' });
  assert.deepEqual(l.parseExpression(' V(out) '), { measure: '', signal: 'out' });
});

test('hand-written expressions are left alone', () => {
  for (const e of ['V(a) - V(b)', 'max(V(a) - V(b))', 'V(out) * 2', 'pm(out)', '3']) assert.equal(l.parseExpression(e), null, e);
});

test('limits written in other units are shown in plain ones', () => {
  const base = (unit, max) => l.toBaseUnits({ name: 'x', expression: 'V(x)', min: null, max, unit }).max;
  assert.equal(base('mV', 50), 0.05);
  assert.equal(base('MHz', 2), 2e6);
  assert.equal(base('V', 5), 5);
  assert.equal(base('%', 3), 0.03);
  assert.equal(base(null, 7), 7);
});

test('only limits that were checked count', () => {
  assert.deepEqual(l.tally([{ pass: true }, null, { pass: false }]), { checked: 2, passed: 1 });
  assert.equal(l.statusOf({ expression: 'bw(V(x))' }, null).why, 'Checked when you run AC');
  assert.equal(l.statusOf({ expression: 'V(x)' }, { pass: false, diagnostic: 'no such net' }).why, 'no such net');
});

test('the scope draws limits on levels, not on averages', () => {
  const limits = ['V(Out)', 'max(V(out))', 'avg(V(out))', 'V(a)-V(b)'].map((expression) => ({ expression }));
  const r = { min: 1, max: 2 };
  assert.deepEqual(l.scopeLimitLines(limits, [r, r, r, r]), [
    { signal: 'out', value: 2, side: 'max' },
    { signal: 'out', value: 1, side: 'min' },
    { signal: 'out', value: 2, side: 'max' },
  ]);
  assert.deepEqual(l.scopeLimitLines(limits, [null, null, null, null]), []);
});

test('loop verdicts', () => {
  const verdict = (mag_db, phase_margin_deg = null) => loopVerdict({ mag_db, stability: { phase_margin_deg, gain_crossover_hz: 1e5 } }).title;
  assert.equal(verdict([-300, -300]), 'No feedback');
  assert.equal(verdict([-10, -20]), 'Cannot oscillate');
  assert.equal(verdict([60, 10]), 'No verdict yet');
  assert.equal(verdict([60, -10], -5), 'Unstable');
  assert.equal(verdict([60, -10], 20), 'Nearly unstable');
  assert.equal(verdict([60, -10], 65), 'Stable');
});

test('a sweep starts with a range that fits the part', () => {
  assert.deepEqual(defaultSweepRange('source', '12V'), ['0', '12']);
  assert.deepEqual(defaultSweepRange('source', 'DC 3.3'), ['0', '3.3']);
  assert.deepEqual(defaultSweepRange('source', 'PULSE(0 5 0 1n 1n 1u 2u)'), ['0', '5']);
  assert.deepEqual(defaultSweepRange('resistor', '10k'), ['1k', '100k']);
  assert.deepEqual(defaultSweepRange('temperature'), ['-40', '125']);
});
