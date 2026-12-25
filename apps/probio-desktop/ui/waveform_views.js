/** Instruments that draw the last run’s waveforms in another way: one signal against another, and an eye diagram. */

import { card, chips, drawPlot, emptyCard, escapeHtml, facts, field, figure, number, option, readNumber, select, wire } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';
import { foldEye, guessBit, loopPoints } from './waveform_analysis.js';

const named = (s) => (s.unit === 'V' && !s.name.includes('(') ? `V(${s.name})` : s.name);
const options = (signals, wanted) => signals.map((s) => option(s.name, named(s), s.name === wanted)).join('');
const NEEDS_RUN = 'Run a transient first. This draws the waveforms of the last run.';

/** Signals to choose from, probed ones first, or null without a run over time. */
function readSignals(api) {
  const w = api.waveforms();
  return w?.signals.length ? w : null;
}

export async function renderXY(root, state, api, { title, net }) {
  const w = readSignals(api);
  if (!w) { root.innerHTML = emptyCard(title, NEEDS_RUN); return; }
  const was = root.querySelector('#xy-x') && [root.querySelector('#xy-x').value, root.querySelector('#xy-y').value];
  const first = was?.[0] ?? net ?? w.signals[0].name;
  const second = was?.[1] ?? w.signals.find((s) => s.name !== first)?.name;
  root.innerHTML = card(title,
    field('Across', select('xy-x', options(w.signals, first))) + field('Up', select('xy-y', options(w.signals, second))),
    `${figure('xy-plot', '')}<div class="inst-facts" id="xy-facts"></div>`);
  await wire(root, async () => {
    const [a, b] = ['xy-x', 'xy-y'].map((id) => w.signals.find((s) => s.name === root.querySelector(`#${id}`).value));
    return { a, b, ...loopPoints(a.y, b.y) };
  }, ({ a, b, xs, ys }) => {
    root.querySelector('#xy-plot-fig figcaption').innerHTML = `<span class="inst-chips">${chips([`${named(b)} against ${named(a)}`])}</span>`;
    drawPlot('xy-plot', { series: [{ name: named(b), color: 0, xs, ys }], xUnit: a.unit, yUnit: b.unit, loop: true });
    const show = (v, s) => formatEngUnit(v, s.unit, 4);
    const ends = (v, s) => `${show(v.reduce((m, k) => Math.min(m, k), Infinity), s)} to ${show(v.reduce((m, k) => Math.max(m, k), -Infinity), s)}`;
    root.querySelector('#xy-facts').innerHTML = facts([[named(a), ends(xs, a)], [named(b), ends(ys, b)]]);
  });
}

export async function renderEye(root, state, api, { title, net }) {
  const w = readSignals(api);
  if (!w) { root.innerHTML = emptyCard(title, NEEDS_RUN); return; }
  const was = root.querySelector('#eye-sig')?.value;
  const typed = root.querySelector('#eye-rate')?.value;
  // Signals that switch, or the list is mostly supplies.
  const swings = (ys) => { let [lo, hi] = [Infinity, -Infinity]; for (const v of ys) { if (v < lo) lo = v; if (v > hi) hi = v; } return hi - lo; };
  const alive = w.signals.filter((s) => swings(s.y) > (s.unit === 'V' ? 1e-3 : 1e-6) && guessBit(w.x, s.y)); // less than that is rounding
  if (!alive.length) { root.innerHTML = emptyCard(title, 'No signal switched in the last run, so there is no eye to draw.'); return; }
  const chosen = [was, net].find((n) => alive.some((s) => s.name === n)) ?? alive[0].name;
  root.innerHTML = card(title,
    field('Signal', select('eye-sig', options(alive, chosen)))
      + field('Bits per second', number('eye-rate', typed || 'Detect', 'Leave as Detect to work it out from the shortest pulses')),
    `<div id="eye-note" class="t-soft t-sm"></div><div class="inst-facts" id="eye-facts"></div>${figure('eye-plot', 'Every two bits of the signal, drawn over each other')}`);
  await wire(root, async () => {
    const s = alive.find((k) => k.name === root.querySelector('#eye-sig').value);
    const text = root.querySelector('#eye-rate').value.trim();
    const detected = !text || /^detect$/i.test(text);
    const bit = detected ? guessBit(w.x, s.y) : 1 / readNumber(root, 'eye-rate', 'The bit rate', { above: 0 });
    const eye = foldEye(w.x, s.y, bit);
    if (!eye) throw `The run is too short for an eye of ${named(s)}. It needs at least three bits, and more bits show more.`;
    return { s, eye, detected };
  }, ({ s, eye, detected }) => {
    const rate = 1 / eye.bit;
    root.querySelector('#eye-note').textContent = `${detected ? 'Detected ' : ''}${formatEngUnit(rate, 'bit/s', 4)}, ${eye.count} bits.${eye.count < 50 ? ' A longer run catches more of the worst cases.' : ''}`;
    root.querySelector('#eye-facts').innerHTML = facts([
      ['Opening, height', eye.height == null ? null : eye.height > 0 ? formatEngUnit(eye.height, s.unit, 3) : 'Closed'],
      ['Opening, width', eye.width > 0 ? `${formatEngUnit(eye.width, 's', 3)}, ${Math.round((100 * eye.width) / eye.bit)} %` : 'Closed'],
      ['Jitter', formatEngUnit(eye.jitter, 's', 3)],
    ]);
    drawPlot('eye-plot', { series: eye.traces.map((t) => ({ name: escapeHtml(s.name), color: 0, faint: true, ...t })), xUnit: 's', yUnit: s.unit, quiet: true });
  });
}
