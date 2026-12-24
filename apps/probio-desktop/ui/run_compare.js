/** What moved between two runs of the same circuit, biggest first. */

/** A net has to move by this share of its own size, and by this many volts, to be listed. */
const LEAST_SHARE = 0.02;
const LEAST_VOLTS = 1e-3;
/** Points of a part's limit. */
const LEAST_STRESS = 5;

/** The figures of a run that are worth keeping to compare a later one with. */
export function keepRun(summary, setup) {
  const nets = new Map();
  for (const tr of summary.traces || []) {
    const m = tr.measurements;
    if (tr.unit_symbol === 'V' && m) nets.set(tr.name, { average: m.mean, swing: m.vpp });
  }
  // A single operating point has no waveform, only a level.
  if (!nets.size) for (const [name, v] of Object.entries(summary.node_dc_voltages || {})) nets.set(name, { average: v, swing: 0 });
  const stress = new Map((summary.soa || []).map((s) => [s.reference, { pct: s.max_stress_pct, over: s.status === 'OVER-STRESS' }]));
  return { setup, nets, stress };
}

/** Rows `{ kind, name, what, unit, before, now, share, alarm }`. Averages and swings, so a small shift in time is not a change. */
export function compareRuns(before, now) {
  const rows = [];
  for (const [name, b] of now.nets) {
    const a = before.nets.get(name);
    if (!a) continue;
    const size = Math.max(Math.abs(a.average), Math.abs(b.average), a.swing, b.swing);
    if (!(size > 0)) continue;
    const moved = [['average', 'Average'], ['swing', 'Peak to peak']]
      .map(([key, what]) => ({ kind: 'net', name, what, unit: 'V', before: a[key], now: b[key], share: Math.abs(b[key] - a[key]) / size, alarm: false }))
      .filter((r) => r.share >= LEAST_SHARE && Math.abs(r.now - r.before) >= LEAST_VOLTS)
      .sort((x, y) => y.share - x.share)[0];
    if (moved) rows.push(moved);
  }
  for (const [name, b] of now.stress) {
    const a = before.stress.get(name);
    if (!a || !Number.isFinite(a.pct) || !Number.isFinite(b.pct)) continue;
    const alarm = b.over && !a.over;
    if (alarm || Math.abs(b.pct - a.pct) >= LEAST_STRESS) {
      rows.push({ kind: 'part', name, what: 'Of its limit', unit: '%', before: a.pct, now: b.pct, share: Math.abs(b.pct - a.pct) / 100, alarm });
    }
  }
  return rows.sort((x, y) => y.alarm - x.alarm || y.share - x.share);
}

const COLUMNS = 200;

/** Lowest and highest value in each of 200 stretches of a waveform: enough to draw it small. Null without one. */
export function thumbnail(x, y) {
  const n = Math.min(x?.length ?? 0, y?.length ?? 0);
  if (n < 2 || !(x[n - 1] > x[0])) return null;
  const lo = new Float32Array(COLUMNS).fill(NaN);
  const hi = new Float32Array(COLUMNS).fill(NaN);
  const perColumn = COLUMNS / (x[n - 1] - x[0]);
  for (let i = 0; i < n; i++) {
    const v = y[i];
    if (v - v !== 0) continue; // NaN or infinite
    const c = Math.min(COLUMNS - 1, Math.floor((x[i] - x[0]) * perColumn));
    if (!(lo[c] <= v)) lo[c] = v;
    if (!(hi[c] >= v)) hi[c] = v;
  }
  return { lo, hi };
}
