import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { INSTRUMENT_GROUPS } from '../ui/instrument_catalog.js';
import { describeMetric } from '../ui/instrument_kit.js';
import { cpk, failing, histogram } from '../ui/yield_view.js';

test('the menu bar has the groups and names of the launcher, in the same order', () => {
  const rust = readFileSync(new URL('../src-tauri/src/main.rs', import.meta.url), 'utf8');
  const table = rust.slice(rust.indexOf('const INSTRUMENTS'), rust.indexOf('];', rust.indexOf('const INSTRUMENTS')));
  const names = [...table.matchAll(/"([^"]+)"/g)].map(([, text]) => text.replaceAll('&&', '&'));
  assert.deepEqual(names, INSTRUMENT_GROUPS.flatMap((g) => [g.name, ...g.items.flatMap((it) => [it.kind, it.name])]));
});

test('a histogram counts every sample once, whatever they are', () => {
  for (const samples of [[1, 2, 2, 3], [5, 5, 5], [0], [-1, 1, NaN], Array.from({ length: 60 }, (_, i) => Math.sin(i))]) {
    const { xs, ys } = histogram(samples);
    assert.equal(ys.reduce((a, b) => a + b, 0), samples.filter(Number.isFinite).length);
    assert.ok(xs.every((x, i) => i === 0 || x > xs[i - 1]));
  }
  assert.deepEqual(histogram([]), { xs: [], ys: [] });
});

test('a measured quantity is put in words', () => {
  assert.equal(describeMetric('V(out) VPP'), 'Peak to peak of V(out)');
  assert.equal(describeMetric('V(out) THD'), 'V(out) THD');
});

test('the capability looks at the nearer limit, and a free side has none', () => {
  const at = (low, high, sigma = 0.1) => cpk({ mean: 5, sigma, limits: { low, high } });
  assert.ok(Math.abs(at(4.7, 5.6) - 1) < 1e-9);
  assert.ok(Math.abs(at(null, 5.6) - 2) < 1e-9);
  assert.equal(at(null, null), null);
  assert.equal(at(4, 6, 0), null);
});

test('few failures are one in so many', () => {
  assert.deepEqual([0.27, 0.016, 0.00042, 0].map(failing), ['27 %', '1 in 63', '1 in 2,400', 'Next to none']);
});
