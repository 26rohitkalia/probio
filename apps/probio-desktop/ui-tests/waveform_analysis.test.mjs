import test from 'node:test';
import assert from 'node:assert/strict';
import { findEvents, foldEye, guessBit, loopPoints, measure, whatMoved } from '../ui/waveform_analysis.js';

const line = (n, end, f) => {
  const x = Float64Array.from({ length: n + 1 }, (_, i) => (i / n) * end);
  return [x, x.map(f)];
};
const near = (a, b, tol = 0.01) => assert.ok(Math.abs(a - b) <= Math.abs(b) * tol, `${a} is not ${b}`);
/** 0 to `high` with straight edges of `edge`, high from `start` for `width`, every `period`. */
const pulse = (t, { period = 1e-3, start = 1e-4, width = 3e-4, edge = 1e-5, high = 5 }) => {
  const p = ((t % period) + period) % period - start;
  if (p < 0) return 0;
  if (p < edge) return (high * p) / edge;
  if (p < width) return high;
  return p < width + edge ? high * (1 - (p - width) / edge) : 0;
};

test('a pulse train is measured', () => {
  const [x, y] = line(100000, 5e-3, (t) => pulse(t, {}));
  const m = measure(x, y);
  near(m.freq, 1000);
  near(m.duty, 0.3);
  near(m.rise, 8e-6);
  near(m.fall, 8e-6);
  near(m.pp, 5);
  near(m.mean, 1.5);
  assert.equal(m.overshoot, null);
});

test('a sine has its RMS, and a part of it can be measured alone', () => {
  const [x, y] = line(20000, 1e-2, (t) => 2 * Math.sin(2 * Math.PI * 1000 * t));
  near(measure(x, y).rms, Math.SQRT2);
  near(measure(x, y, 0, 2.5e-4).max, 2);
  assert.ok(measure(x, y, 0, 2.5e-4).min >= 0);
  assert.equal(measure(x, y, 0, 2.5e-4).freq, null);
});

test('a step that rings has overshoot, a flat line has nothing', () => {
  const [x, y] = line(20000, 1e-2, (t) => 1 - Math.exp(-t * 1500) * Math.cos(2 * Math.PI * 1000 * t));
  near(measure(x, y).overshoot, Math.exp(-0.75), 0.06);
  const [fx, fy] = line(100, 1, () => 3.3);
  const flat = measure(fx, fy);
  assert.equal(flat.freq, null);
  assert.equal(flat.rise, null);
  near(flat.rms, 3.3);
});

test('noise on an edge is not more edges', () => {
  const [x, y] = line(50000, 5e-3, (t) => pulse(t, { edge: 5e-5 }) + 0.2 * Math.sin(t * 4e6));
  near(measure(x, y).freq, 1000);
});

test('events are found where they happen', () => {
  const [x, y] = line(100000, 5e-3, (t) => {
    if (t > 2.05e-3 && t < 2.052e-3) return 5;                 // 2 µs glitch
    if (t > 3.6e-3 && t < 3.7e-3) return 2.4;                  // too low
    return pulse(t, {});
  });
  const short = findEvents(x, y, { kind: 'short', time: 1e-5 });
  assert.equal(short.length, 1);
  near(short[0].t0, 2.05e-3);
  near(short[0].value, 2e-6, 0.1);
  const runt = findEvents(x, y, { kind: 'runt' });
  assert.equal(runt.length, 1);
  near(runt[0].t0, 3.6e-3);
  near(runt[0].value, 2.4, 0.05);
  assert.equal(findEvents(x, y, { kind: 'above', level: 4 }).length, 6);
  assert.equal(findEvents(x, y, { kind: 'slow', time: 1e-6 }).length > 8, true);
  assert.equal(findEvents(x, y, { kind: 'slow', time: 1e-3 }).length, 0);
});

test('a dip that wobbles at the level is one event', () => {
  const [x, y] = line(10000, 1, (t) => (t > 0.4 && t < 0.6 ? 2.99 + 0.005 * Math.sin(t * 900) : 3.3 - (t > 0.7 && t < 0.71 ? 0.8 : 0)));
  const dips = findEvents(x, y, { kind: 'below', level: 2.99 });
  assert.equal(dips.length, 2);
  near(dips[1].value, 2.5);
});

test('what moved is told in order, without what stood still', () => {
  const [x, gate] = line(10000, 1e-3, (t) => (t > 5e-4 ? 5 : 0));
  const drain = x.map((t) => (t > 5.02e-4 ? 0.1 : 12));
  const late = x.map((t) => (t > 9e-4 ? 1 : 0));
  const still = x.map(() => 12);
  const moved = whatMoved(x, new Map([['drain', drain], ['gate', gate], ['late', late], ['still', still]]), 5.01e-4, 2e-5);
  assert.deepEqual(moved.map((m) => m.name), ['gate', 'drain']);
  near(moved[1].change, -11.9);
});

test('a long curve is thinned without losing a spike', () => {
  const [x, y] = line(300000, 1, (t) => (t > 0.5 && t < 0.50001 ? 9 : Math.sin(t * 50)));
  const { xs, ys } = loopPoints(x, y);
  assert.ok(xs.length <= 20004 && Math.max(...ys) === 9);
});

test('an eye opens as far as its worst bits', () => {
  const bits = [1, 0, 1, 1, 0, 0, 1, 0, 1, 0, 0, 1, 1, 1, 0, 1, 0, 0, 0, 1];
  const [x, y] = line(40000, 2e-5, (t) => 3.3 * bits[Math.min(19, Math.floor(t / 1e-6))]);
  near(guessBit(x, y), 1e-6);
  const eye = foldEye(x, y, 1e-6);
  near(eye.height, 3.3);
  near(eye.width, 1e-6, 0.02);
});
