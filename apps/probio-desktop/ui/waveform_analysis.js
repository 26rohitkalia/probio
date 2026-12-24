/**
 * What a waveform does: its measurements, where in it something happens, and what else moved then.
 * Works on the samples the window already has, so it also covers maths channels and Live.
 */

/** First index with `x[i] >= at`. */
export function indexAt(x, at) {
  let lo = 0;
  let hi = x.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (x[mid] < at) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

const crossing = (x, y, i, level) => {
  const d = y[i] - y[i - 1];
  return d === 0 ? x[i] : x[i - 1] + ((level - y[i - 1]) / d) * (x[i] - x[i - 1]);
};

function extremes(y, from, to) {
  let min = Infinity, max = -Infinity, iMin = from, iMax = from;
  for (let i = from; i < to; i++) {
    const v = y[i];
    if (v < min) { min = v; iMin = i; }
    if (v > max) { max = v; iMax = i; }
  }
  return { min, max, iMin, iMax };
}

/**
 * Edges of a signal: each time it goes all the way from below `low` to above `high` or back. Noise that
 * stays between the two is not an edge. `t0` and `t1` are where it leaves one and reaches the other.
 */
export function findEdges(x, y, low, high, from = 0, to = y.length) {
  const edges = [];
  let side = 0;     // -1 below low, 1 above high
  let left = NaN;   // when it last left that side
  for (let i = from; i < to; i++) {
    const v = y[i];
    if (i > from) {
      if (side < 0 && y[i - 1] <= low && v > low) left = crossing(x, y, i, low);
      if (side > 0 && y[i - 1] >= high && v < high) left = crossing(x, y, i, high);
    }
    const now = v >= high ? 1 : v <= low ? -1 : 0;
    if (now && side && now !== side) edges.push({ rising: now > 0, t0: left, t1: crossing(x, y, i, now > 0 ? high : low) });
    if (now) side = now;
  }
  return edges;
}

const middle = (e) => (e.t0 + e.t1) / 2;

/**
 * Everything worth knowing about `y` between two times. Values that make no sense for this signal are null.
 * `at` says where each was found, to show it on the waveform.
 */
export function measure(x, y, t0 = x[0], t1 = x[x.length - 1]) {
  const from = Math.max(0, indexAt(x, t0));
  let to = Math.min(y.length, x.length, indexAt(x, t1));
  if (to < x.length && x[to] <= t1) to++;
  if (to - from < 2) return null;
  const { min, max, iMin, iMax } = extremes(y, from, to);
  if (!Number.isFinite(min) || !Number.isFinite(max)) return null;
  let area = 0, squares = 0;
  for (let i = from + 1; i < to; i++) {
    const dt = x[i] - x[i - 1];
    const a = y[i - 1], b = y[i];
    area += 0.5 * (a + b) * dt;
    squares += ((a * a + a * b + b * b) / 3) * dt;
  }
  const span = x[to - 1] - x[from];
  const mean = span > 0 ? area / span : y[from];
  const pp = max - min;
  const out = {
    min, max, pp, mean, rms: span > 0 ? Math.sqrt(squares / span) : Math.abs(y[from]),
    freq: null, period: null, duty: null, rise: null, fall: null, overshoot: null,
    from: x[from], to: x[to - 1], at: { min: x[iMin], max: x[iMax] },
  };
  // A flat line has no edges, only rounding.
  if (!(pp > 1e-9 * Math.max(Math.abs(min), Math.abs(max))) || pp < 1e-12) return out;

  const edges = findEdges(x, y, min + 0.1 * pp, min + 0.9 * pp, from, to);
  const first = (rising) => edges.find((e) => e.rising === rising && Number.isFinite(e.t0));
  for (const [name, rising] of [['rise', true], ['fall', false]]) {
    const e = first(rising);
    if (e) { out[name] = e.t1 - e.t0; out.at[name] = [e.t0, e.t1]; }
  }
  const cycles = findEdges(x, y, min + 0.4 * pp, min + 0.6 * pp, from, to);
  const rises = cycles.filter((e) => e.rising);
  if (rises.length >= 2) {
    const [a, b] = [middle(rises[0]), middle(rises[rises.length - 1])];
    out.period = (b - a) / (rises.length - 1);
    out.freq = 1 / out.period;
    out.at.period = [a, middle(rises[1])];
    let high = 0;
    for (let i = cycles.indexOf(rises[0]); i + 1 < cycles.length && cycles[i + 1]; i += 2) {
      if (middle(cycles[i]) >= b) break;
      high += middle(cycles[i + 1]) - middle(cycles[i]);
    }
    out.duty = high / (b - a);
  }

  // Overshoot is about a level the signal settles to, so only if the last quarter stays near one.
  const tail = indexAt(x, x[to - 1] - span / 4);
  const end = extremes(y, tail, to);
  if (end.max - end.min < 0.25 * pp) {
    let sum = 0;
    for (let i = tail + 1; i < to; i++) sum += 0.5 * (y[i] + y[i - 1]) * (x[i] - x[i - 1]);
    const settled = sum / (x[to - 1] - x[tail]);
    const up = settled >= y[from];
    const step = Math.abs(settled - y[from]);
    const beyond = up ? max - settled : settled - min;
    if (step > 0.2 * pp && beyond > 0) { out.overshoot = beyond / step; out.at.overshoot = up ? x[iMax] : x[iMin]; }
  }
  return out;
}

/** Kinds of event, with what each needs: a `level`, a `time`, or both. */
export const EVENT_KINDS = [
  { id: 'above', name: 'Goes above', level: true },
  { id: 'below', name: 'Goes below', level: true },
  { id: 'short', name: 'Pulse shorter than', time: true },
  { id: 'long', name: 'Pulse longer than', time: true },
  { id: 'slow', name: 'Edge slower than', time: true },
  { id: 'runt', name: 'Pulse too low', hint: 'Starts to switch but turns back before it gets there' },
];

/** Every place where the event happens, in order: `{ t0, t1, value }`, `value` being a level or a time. */
export function findEvents(x, y, { kind, level, time }) {
  const n = Math.min(x.length, y.length);
  if (n < 2) return [];
  const { min, max } = extremes(y, 0, n);
  const pp = max - min;
  const events = [];
  if (kind === 'above' || kind === 'below') {
    const sign = kind === 'above' ? 1 : -1;
    // Coming back a little and going out again is one event.
    const back = level - sign * pp * 0.02;
    let open = null;
    for (let i = 0; i < n; i++) {
      const v = y[i];
      if (!open && (v - level) * sign > 0) open = { t0: i ? crossing(x, y, i, level) : x[0], value: v };
      if (!open) continue;
      if ((v - open.value) * sign > 0) open.value = v;
      if ((v - back) * sign < 0) {
        events.push({ ...open, t1: crossing(x, y, i, back) });
        open = null;
      }
    }
    if (open) events.push({ ...open, t1: x[n - 1] });
    return events;
  }
  if (!(pp > 0)) return events;
  if (kind === 'slow') {
    for (const e of findEdges(x, y, min + 0.1 * pp, min + 0.9 * pp)) {
      if (e.t1 - e.t0 > time) events.push({ t0: e.t0, t1: e.t1, value: e.t1 - e.t0 });
    }
    return events;
  }
  if (kind === 'runt') {
    // Out of one level by a third of the swing, and back without ever nearing the other.
    let from = null, far = 0;
    let base = y[0] - min < pp / 2 ? -1 : 1;
    for (let i = 1; i < n; i++) {
      const away = base < 0 ? (y[i] - min) / pp : (max - y[i]) / pp;
      if (from == null && away > 0.2) { from = x[i - 1]; far = away; }
      if (from == null) continue;
      far = Math.max(far, away);
      if (away > 0.8) { base = -base; from = null; } else if (away < 0.15) {
        if (far > 0.3) events.push({ t0: from, t1: x[i], value: base < 0 ? min + far * pp : max - far * pp });
        from = null;
      }
    }
    return events;
  }
  const edges = findEdges(x, y, min + 0.4 * pp, min + 0.6 * pp);
  for (let i = 1; i < edges.length; i++) {
    const [t0, t1] = [middle(edges[i - 1]), middle(edges[i])];
    if (kind === 'short' ? t1 - t0 < time : t1 - t0 > time) events.push({ t0, t1, value: t1 - t0 });
  }
  return events;
}

/**
 * Which signals moved around a moment, in the order they started to. A signal counts if it moves by a tenth of
 * its own swing within `reach` of the moment, and by more than `least`.
 */
export function whatMoved(x, traces, at, reach, { least = 0.01, most = 12 } = {}) {
  const from = Math.max(0, indexAt(x, at - reach) - 1);
  const to = Math.min(x.length, indexAt(x, at + reach) + 1);
  if (to - from < 2) return [];
  const moved = [];
  for (const [name, y] of traces) {
    const start = y[from];
    let far = 0, iFar = from;
    for (let i = from; i < to; i++) {
      const d = y[i] - start;
      if (Math.abs(d) > Math.abs(far)) { far = d; iFar = i; }
    }
    if (Math.abs(far) < least) continue;
    const whole = extremes(y, 0, Math.min(x.length, y.length));
    if (Math.abs(far) < 0.1 * (whole.max - whole.min)) continue;
    let i = from;
    while (i < iFar && Math.abs(y[i] - start) < 0.1 * Math.abs(far)) i++;
    moved.push({ name, t: i > from ? crossing(x, y, i, start + 0.1 * far) : x[from], change: far, from: start, to: y[Math.min(to, y.length) - 1] });
  }
  moved.sort((a, b) => a.t - b.t || Math.abs(b.change) - Math.abs(a.change));
  return moved.slice(0, most);
}

/** Cut a signal into stretches of two bits that start at its own clock, to draw over each other. */
export function foldEye(x, y, bit, { most = 400, points = 64 } = {}) {
  const n = Math.min(x.length, y.length);
  const { min, max } = extremes(y, 0, n);
  const pp = max - min;
  const edges = findEdges(x, y, min + 0.4 * pp, min + 0.6 * pp).map(middle);
  if (!edges.length || !(bit > 0)) return null;
  // The clock is the phase most edges agree on, averaged round the circle.
  let [c, s] = [0, 0];
  for (const t of edges) { const a = (2 * Math.PI * (t % bit)) / bit; c += Math.cos(a); s += Math.sin(a); }
  const phase = ((Math.atan2(s, c) / (2 * Math.PI) + 1) % 1) * bit;
  const jitter = edges.map((t) => { const d = (((t - phase) % bit) + bit) % bit; return d > bit / 2 ? d - bit : d; });
  const traces = [];
  const first = Math.ceil((x[0] - phase) / bit) * bit + phase - bit / 2;
  const count = Math.floor((x[n - 1] - first) / bit) - 1;
  const step = Math.max(1, Math.ceil(count / most));
  let open = [min, max]; // lowest high and highest low in the middle of the bit
  const highs = [], lows = [];
  for (let k = 0; k < count; k += step) {
    const start = first + k * bit;
    if (start < x[0]) continue;
    const xs = [], ys = [];
    let i = Math.max(1, indexAt(x, start));
    for (let p = 0; p <= points; p++) {
      const t = start + (2 * bit * p) / points;
      while (i < n - 1 && x[i] < t) i++;
      const d = x[i] - x[i - 1];
      xs.push(t - start - bit / 2);
      ys.push(d > 0 ? y[i - 1] + (Math.min(1, (t - x[i - 1]) / d)) * (y[i] - y[i - 1]) : y[i]);
    }
    const mid = ys[Math.round(points / 2)];
    (mid > (min + max) / 2 ? highs : lows).push(mid);
    traces.push({ xs, ys });
  }
  if (!traces.length) return null;
  if (highs.length && lows.length) open = [Math.max(...lows), Math.min(...highs)];
  return {
    traces, bit, count,
    height: highs.length && lows.length ? open[1] - open[0] : null,
    width: bit - (Math.max(...jitter) - Math.min(...jitter)),
    jitter: Math.max(...jitter) - Math.min(...jitter),
  };
}

/** Two signals as points of a curve. A long run is thinned, keeping how far it reaches either way. */
export function loopPoints(a, b, most = 20000) {
  const n = Math.min(a.length, b.length);
  if (n <= most) return { xs: Array.from(a.subarray ? a.subarray(0, n) : a), ys: Array.from(b.subarray ? b.subarray(0, n) : b) };
  const xs = [], ys = [];
  const step = (4 * n) / most;
  for (let from = 0; from < n; from += step) {
    const [i, end] = [Math.floor(from), Math.min(n, Math.floor(from + step))];
    const [p, q] = [extremes(a, i, end), extremes(b, i, end)];
    for (const k of [...new Set([p.iMin, p.iMax, q.iMin, q.iMax])].sort((s, t) => s - t)) { xs.push(a[k]); ys.push(b[k]); }
  }
  return { xs, ys };
}

/** The shortest time between edges that most other times are a multiple of: one bit. */
export function guessBit(x, y) {
  const n = Math.min(x.length, y.length);
  const { min, max } = extremes(y, 0, n);
  const pp = max - min;
  if (!(pp > 0)) return null;
  const at = findEdges(x, y, min + 0.4 * pp, min + 0.6 * pp).map(middle);
  const gaps = at.slice(1).map((t, i) => t - at[i]).sort((a, b) => a - b);
  if (!gaps.length) return null;
  const short = gaps[Math.floor(gaps.length * 0.05)];
  const alike = gaps.filter((g) => g < short * 1.4);
  return alike.reduce((a, b) => a + b, 0) / alike.length;
}
