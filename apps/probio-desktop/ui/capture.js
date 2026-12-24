/** Waveforms saved by a real oscilloscope: reading the file, and laying one over a simulated signal. */

import { indexAt } from './waveform_analysis.js';

const SCALE = { p: 1e-12, n: 1e-9, u: 1e-6, µ: 1e-6, μ: 1e-6, m: 1e-3, '': 1, k: 1e3, M: 1e6 };

/** A unit in a heading, such as `(ms)`, `Volt` or `in V`, as `{ unit, scale }`. */
function unitIn(text) {
  const t = String(text).trim();
  const bare = /(?:^|[([\s])([pnuµμmkM]?)(s|V|A)[)\]]?$/.exec(t);
  if (bare) return { unit: bare[2], scale: SCALE[bare[1]] };
  const word = /(milli|micro|nano|kilo)?(second|volt|amp)/i.exec(t);
  if (!word) return null;
  const scale = { milli: 1e-3, micro: 1e-6, nano: 1e-9, kilo: 1e3 }[word[1]?.toLowerCase()] ?? 1;
  return { unit: { second: 's', volt: 'V', amp: 'A' }[word[2].toLowerCase()], scale };
}

const LINE_LIMIT = 5e6;

/**
 * Read a CSV from an oscilloscope or logic analyser: `{ x, channels: [{ name, unit, y }] }`, or an error in words.
 * Makers differ in what comes before the samples and in where the time is, so the columns are found by what is in them.
 */
export function readCapture(text) {
  const lines = text.replace(/^\uFEFF/, '').split(/\r\n|\n|\r/).filter((l) => l.trim());
  if (lines.length > LINE_LIMIT) throw 'This file has more than 5 million lines. Save a shorter part of the capture.';
  // Well into the file there is nothing but samples.
  const typical = lines[Math.floor(lines.length * 0.75)] || '';
  const delimiter = ['\t', ';', ','].find((d) => typical.includes(d));
  if (!delimiter) throw 'This does not look like a saved waveform: it has no columns.';
  const decimalComma = delimiter !== ',' && /\d,\d/.test(typical) && !/\d\.\d/.test(typical);
  const split = (line) => line.split(delimiter).map((c) => c.trim().replace(/^"(.*)"$/, '$1').trim());
  const value = (cell) => (cell ? Number(decimalComma ? cell.replace(',', '.') : cell) : NaN);

  // Columns with numbers from the middle to the end.
  const probe = [0.5, 0.6, 0.7, 0.8, 0.9].map((f) => split(lines[Math.floor((lines.length - 1) * f)]).map(value));
  const columns = probe[0].map((_, c) => c).filter((c) => probe.every((r) => Number.isFinite(r[c])));
  let first = Math.floor(lines.length / 2);
  while (first > 0) {
    const row = split(lines[first - 1]);
    if (!columns.every((c) => Number.isFinite(value(row[c])))) break;
    first--;
  }
  const count = lines.length - first;
  if (columns.length < 2 || count < 8) throw 'This does not look like a saved waveform: it needs a column with the time and one with a voltage.';
  const data = columns.map(() => new Float64Array(count));
  let n = 0;
  for (let i = first; i < lines.length; i++) {
    const row = split(lines[i]);
    let good = true;
    for (let k = 0; k < columns.length; k++) { data[k][n] = value(row[columns[k]]); good = good && Number.isFinite(data[k][n]); }
    if (good) n++;
  }

  const heads = lines.slice(Math.max(0, first - 12), first).map(split);
  const rising = data.map((d) => { for (let i = 1; i < n; i++) if (!(d[i] > d[i - 1])) return false; return n > 1; });
  const time = rising.indexOf(true);
  if (time < 0) throw 'No column rises steadily, so there is no time to go by.';

  // Rigol counts the samples and gives the start and the step above them.
  let [scale, start] = [1, 0];
  const isCount = data[time][0] === Math.round(data[time][0]) && data[time][n - 1] - data[time][0] === n - 1;
  const stepRow = heads.findIndex((h) => h.some((c) => /^increment$/i.test(c)));
  const cell = (name) => { const h = heads[stepRow]; const c = h.findIndex((k) => new RegExp(`^${name}$`, 'i').test(k)); return heads.slice(stepRow + 1).map((r) => value(r[c])).find(Number.isFinite); };
  if (isCount && stepRow >= 0 && cell('increment') > 0) {
    scale = cell('increment');
    start = (cell('start') || 0) - data[time][0] * scale;
  } else {
    const unit = heads.map((h) => unitIn(h[columns[time]] || '')).filter((u) => u?.unit === 's').pop();
    if (unit) scale = unit.scale;
    else if (isCount) throw 'The file counts samples but does not say how far apart they are. Save it with the time.';
  }
  const x = data[time].subarray(0, n).map((t) => start + t * scale);

  const channels = columns.flatMap((c, k) => {
    if (k === time) return [];
    const above = heads.map((h) => h[c] || '').filter(Boolean);
    const unit = above.map(unitIn).filter((u) => u && u.unit !== 's').pop() || { unit: 'V', scale: 1 };
    const isName = (t) => /[a-z]/i.test(t) && !/^\(?[pnuµμmkM]?[VAs]\)?$|^(volts?|value|amps?|amperes?|seconds?|time|start|increment|sequence)$/i.test(t);
    const name = above.filter(isName).pop()?.replace(/\s*(\(|\[|\bin\b).*$/, '') || `Channel ${k > time ? k : k + 1}`;
    return [{ name, unit: unit.unit, y: data[k].subarray(0, n).map((v) => v * unit.scale) }];
  });
  return { x, channels };
}

/** Value of a waveform at `t`, or null outside it. */
function valueAt(x, y, t) {
  if (t < x[0] || t > x[x.length - 1]) return null;
  const i = Math.max(1, indexAt(x, t));
  const [x0, x1] = [x[i - 1], x[i]];
  return x1 > x0 ? y[i - 1] + ((y[i] - y[i - 1]) * (t - x0)) / (x1 - x0) : y[i];
}

/** A waveform at `n` evenly spaced times. */
function resample(x, y, from, step, n) {
  const out = new Float64Array(n);
  let i = 1;
  for (let k = 0; k < n; k++) {
    const t = Math.min(x[x.length - 1], from + k * step);
    while (i < x.length - 1 && x[i] < t) i++;
    const dx = x[i] - x[i - 1];
    out[k] = dx > 0 ? y[i - 1] + ((y[i] - y[i - 1]) * (t - x[i - 1])) / dx : y[i];
  }
  return out;
}

/** How alike two series are, from -1 to 1, whatever their size and offset. */
function likeness(a, b, shift, from, to) {
  let [n, sa, sb, saa, sbb, sab] = [0, 0, 0, 0, 0, 0];
  for (let i = from; i < to; i++) {
    const [p, q] = [a[i], b[i - shift]];
    n++; sa += p; sb += q; saa += p * p; sbb += q * q; sab += p * q;
  }
  const spread = Math.sqrt((saa - (sa * sa) / n) * (sbb - (sb * sb) / n));
  return spread > 1e-12 * (Math.abs(saa) + Math.abs(sbb)) ? (sab - (sa * sb) / n) / spread : 0;
}

const COARSE = 4096;

/**
 * How much later the capture has to be to lie on the simulated signal, in seconds. Null if neither moves enough to tell.
 * Of equally good places, as in a repeating signal, the one where most of the two can be compared wins, then the nearest.
 */
export function findShift(sim, cap) {
  const [simSpan, capSpan] = [sim, cap].map(({ x }) => x[x.length - 1] - x[0]);
  const step = Math.max(Math.min(simSpan, capSpan) / 1024, Math.max(simSpan, capSpan) / COARSE);
  const [na, nb] = [simSpan, capSpan].map((s) => Math.floor(s / step) + 1);
  const a = resample(sim.x, sim.y, sim.x[0], step, na);
  const b = resample(cap.x, cap.y, cap.x[0], step, nb);
  const overlap = Math.max(8, Math.floor(Math.min(na, nb) / 2));
  const lag = (k) => sim.x[0] - cap.x[0] + k * step;
  const places = [];
  for (let k = overlap - nb; k <= na - overlap; k++) places.push({ score: likeness(a, b, k, Math.max(0, k), Math.min(na, k + nb)), shift: lag(k), shared: Math.min(na, k + nb) - Math.max(0, k) });
  const top = places.reduce((m, p) => Math.max(m, p.score), -1);
  if (top < 0.3) return null;
  const peaks = places.filter((p, i) => p.score > top - 0.01 && p.score >= (places[i - 1]?.score ?? -1) && p.score >= (places[i + 1]?.score ?? -1));
  let best = peaks.reduce((m, p) => {
    const more = p.shared - m.shared;
    return more > 0.02 * m.shared || (more > -0.02 * m.shared && Math.abs(p.shift) < Math.abs(m.shift)) ? p : m;
  });
  // Then between the steps.
  let width = step;
  for (let round = 0; round < 4; round++, width /= 5) {
    const middle = best.shift;
    for (let j = -5; j <= 5; j++) {
      const shift = middle + (j * width) / 5;
      const score = 1 - 1e-9 * Math.abs(j) - unlike(sim, cap, shift);
      if (j === -5 || score > best.score) best = { score, shift };
    }
  }
  return best.shift;
}

/** 1 minus the likeness at a finer grid. */
function unlike(sim, cap, shift) {
  const from = Math.max(sim.x[0], cap.x[0] + shift);
  const to = Math.min(sim.x[sim.x.length - 1], cap.x[cap.x.length - 1] + shift);
  const n = 2000;
  const step = (to - from) / (n - 1);
  if (!(step > 0)) return 2;
  return 1 - likeness(resample(sim.x, sim.y, from, step, n), resample(cap.x, cap.y, from - shift, step, n), 0, 0, n);
}

/**
 * The capture against the simulated signal where both exist: `{ from, to, rms, worst: { t, sim, cap }, swing, gain }`.
 * `gain` is how much larger the capture swings. Null if they don't overlap.
 */
export function compareAt(sim, cap, shift) {
  const from = Math.max(sim.x[0], cap.x[0] + shift);
  const to = Math.min(sim.x[sim.x.length - 1], cap.x[cap.x.length - 1] + shift);
  if (!(to > from)) return null;
  const n = 4000;
  const step = (to - from) / (n - 1);
  const a = resample(sim.x, sim.y, from, step, n);
  const b = resample(cap.x, cap.y, from - shift, step, n);
  const spread = (y) => { const m = y.reduce((s, v) => s + v, 0) / n; return Math.sqrt(y.reduce((s, v) => s + (v - m) ** 2, 0) / n); };
  let [squares, worst, low, high] = [0, 0, Infinity, -Infinity];
  for (let i = 0; i < n; i++) {
    const d = Math.abs(b[i] - a[i]);
    squares += d * d;
    if (d > Math.abs(b[worst] - a[worst])) worst = i;
    low = Math.min(low, a[i]);
    high = Math.max(high, a[i]);
  }
  const t = from + worst * step;
  return {
    from, to, rms: Math.sqrt(squares / n), swing: high - low, gain: spread(a) > 1e-9 ? spread(b) / spread(a) : null,
    worst: { t, sim: valueAt(sim.x, sim.y, t) ?? a[worst], cap: b[worst] },
  };
}

/** The probe setting that would explain a capture this much larger, if there is one: 10 for a ×10 probe read as ×1. */
export function probeMistake(gain) {
  return [0.1, 10, 0.01, 100].map((g) => 1 / g).find((g) => gain && Math.abs(Math.log(gain * g)) < Math.log(1.25)) ?? null;
}
