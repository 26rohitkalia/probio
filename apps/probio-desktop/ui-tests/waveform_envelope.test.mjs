import test from 'node:test';
import assert from 'node:assert/strict';
import { columnStarts, envelopeIndex, rangeExtremes } from '../ui/waveform_envelope.js';

let seed = 7;
const rnd = () => (seed = (seed * 16807) % 2147483647) / 2147483647;

test('indexed min and max match a plain scan, including gaps and spikes', () => {
  const y = Float64Array.from({ length: 50_003 }, () => rnd() - 0.5);
  y[12_345] = 90;
  y[40_000] = -90;
  for (let i = 20_000; i < 20_300; i++) y[i] = i % 2 ? NaN : Infinity;
  const levels = envelopeIndex(y, y.length);
  assert.ok(levels.length >= 3);
  const fast = [0, 0], slow = [0, 0];
  for (let k = 0; k < 400; k++) {
    const a = Math.floor(rnd() * y.length);
    const b = Math.min(y.length, a + Math.floor(rnd() ** 3 * y.length));
    rangeExtremes(y, levels, a, b, fast);
    rangeExtremes(y, null, a, b, slow);
    assert.deepEqual(fast.map((i) => y[i]), slow.map((i) => y[i]), `${a}..${b}`);
  }
  rangeExtremes(y, levels, 0, y.length, fast);
  assert.deepEqual(fast, [40_000, 12_345]);
  rangeExtremes(y, levels, 20_001, 20_002, fast);
  assert.deepEqual(fast, [-1, -1]);
});

test('the live buffer and short views are never indexed', () => {
  assert.equal(envelopeIndex(new Array(50_000).fill(0), 50_000), null);
  assert.equal(envelopeIndex(new Float64Array(50_000), 500), null);
});

test('every sample belongs to exactly one pixel column', () => {
  const x = Float64Array.from({ length: 1000 }, (_, i) => (i / 999) ** 2);
  const s = columnStarts(x, 0, x.length, 50, (c) => c / 50);
  assert.equal(s[0], 0);
  for (let c = 0; c < 50; c++) for (let i = s[c]; i < s[c + 1]; i++) assert.equal(Math.floor(x[i] * 50), c);
  assert.equal(s[50], 999); // the sample exactly on the right edge
});
