/** Instruments that draw the last run's waveforms in another way: one signal against another, an eye diagram, and a real capture over it. */

import { compareAt, findShift, probeMistake, readCapture } from './capture.js';
import { card, chips, drawPlot, emptyCard, escapeHtml, facts, field, figure, number, option, parseEngNumber, readNumber, select, table, verdict, wire } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';
import { foldEye, guessBit, loopPoints, measure } from './waveform_analysis.js';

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

// ---------------------------------------------------------------------------------------------
// Measured against simulated
// ---------------------------------------------------------------------------------------------

let capture = null; // stays while the app is open, to compare again after each change
const MOST_BYTES = 200e6;

/** Few enough points to draw, keeping the highest and lowest of each stretch. */
function thinned(xs, ys, most = 4000) {
  if (xs.length <= most) return { xs, ys };
  const [x, y] = [[], []];
  const each = (xs.length * 2) / most;
  for (let at = 0; at < xs.length; at += each) {
    const [from, to] = [Math.floor(at), Math.min(xs.length, Math.floor(at + each))];
    let [low, high] = [from, from];
    for (let i = from; i < to; i++) { if (ys[i] < ys[low]) low = i; if (ys[i] > ys[high]) high = i; }
    for (const i of low < high ? [low, high] : [high, low]) { x.push(xs[i]); y.push(ys[i]); }
  }
  return { xs: x, ys: y };
}

export async function renderCapture(root, state, api, view) {
  const { title, net } = view;
  const w = readSignals(api);
  if (!w) { root.innerHTML = emptyCard(title, 'Run a transient first, so there is something to compare the capture with.'); return; }
  const pick = '<input type="file" id="cap-file" class="off-screen" accept=".csv,.txt,.tsv,.dat" />';
  const open = async (file) => {
    if (!file) return;
    const message = root.querySelector('.inst-message');
    message.classList.remove('hidden');
    message.textContent = `Reading ${file.name}…`;
    try {
      if (file.size > MOST_BYTES) throw 'This file is larger than 200 MB. Save a shorter part of the capture.';
      capture = { name: file.name, ...readCapture(await file.text()) };
      if (root.contains(message)) await renderCapture(root, state, api, { title });
    } catch (err) {
      message.textContent = `${file.name}: ${err?.message || err}`;
    }
  };
  const wireFile = () => {
    const input = root.querySelector('#cap-file');
    input.addEventListener('change', () => open(input.files[0]));
    root.querySelector('[data-open]').addEventListener('click', () => input.click());
  };
  if (!capture) {
    root.innerHTML = `<div class="inst-card"><h3><span>${title}</span></h3>
      <p class="inst-note">Open the CSV your oscilloscope saved, to see it over the simulated signal. Nothing leaves this computer.</p>
      <div class="inst-actions"><button type="button" class="btn-flat accent" data-open>Open Capture…</button>${pick}</div><p class="inst-message hidden" role="status"></p></div>`;
    wireFile();
    return;
  }
  const was = Object.fromEntries(['cap-sig', 'cap-ch', 'cap-gain', 'cap-shift'].map((id) => [id, root.querySelector(`#${id}`)?.value]));
  const first = [was['cap-sig'], net].find((n) => w.signals.some((s) => s.name === n)) ?? w.signals[0].name;
  root.innerHTML = card(title,
    field('Measured', select('cap-ch', capture.channels.map((c, i) => option(i, c.name, String(i) === was['cap-ch'])).join('')))
      + field('Simulated', select('cap-sig', options(w.signals, first)))
      + field('Multiply by', number('cap-gain', was['cap-gain'] ?? '1', 'Use 10 for a ×10 probe that the oscilloscope read as ×1'))
      + field('Move by', number('cap-shift', was['cap-shift'] ?? 'Fit', 'Leave as Fit to lay it where it matches best, or give a time in seconds')),
    `<div class="inst-verdict" id="cap-verdict"></div>${figure('cap-plot', '')}<div id="cap-table"></div>
     <div class="inst-notes" id="cap-notes"></div>`);
  root.querySelector('.inst-form').insertAdjacentHTML('beforeend', `<button type="button" class="btn-ghost" data-open title="${escapeHtml(capture.name)}">Open Another…</button>${pick}`);
  wireFile();
  root.querySelectorAll('.inst-form select').forEach((el) => el.addEventListener('change', () => root.querySelector('.inst-form').requestSubmit()));

  await wire(root, async () => {
    const gain = readNumber(root, 'cap-gain', 'The factor');
    if (!gain) throw 'The factor can’t be zero.';
    const channel = capture.channels[Number(root.querySelector('#cap-ch').value)];
    const s = w.signals.find((k) => k.name === root.querySelector('#cap-sig').value);
    const cap = { x: capture.x, y: gain === 1 ? channel.y : channel.y.map((v) => v * gain) };
    const sim = { x: w.x, y: s.y };
    const typed = root.querySelector('#cap-shift').value.trim();
    const isFit = !typed || /^fit$/i.test(typed);
    let shift = isFit ? findShift(sim, cap) : parseEngNumber(typed, NaN);
    if (Number.isNaN(shift)) throw 'The time to move by must be a number, or Fit.';
    const noFit = shift == null;
    if (noFit) shift = sim.x[0] - cap.x[0];
    const is = compareAt(sim, cap, shift);
    if (!is) throw 'Moved by that much, the capture and the simulation don’t overlap.';
    return { channel, s, cap, sim, shift, noFit, isFit, is, gain };
  }, ({ channel, s, cap, sim, shift, noFit, isFit, is, gain }) => {
    const show = (v, unit = s.unit) => formatEngUnit(v, unit, 3);
    const off = is.swing > 1e-6 ? (100 * is.rms) / is.swing : null;
    const [tone, head] = noFit ? ['', 'Not lined up'] : off == null || off > 15 ? ['err', 'Differs'] : off > 5 ? ['warn', 'Close'] : ['ok', 'Agrees'];
    const size = off == null ? show(is.rms) : `${show(is.rms)} (${off < 10 ? off.toFixed(1) : Math.round(off)} % of the swing)`;
    const mistake = channel.unit === s.unit && !noFit ? probeMistake(is.gain) : null;
    root.querySelector('#cap-verdict').innerHTML = verdict(tone, head, mistake
      ? `The measured signal is ${is.gain > 1 ? 'about' : 'only about'} ${is.gain > 1 ? `${Math.round(is.gain)} times` : `1/${Math.round(1 / is.gain)} of`} the simulated one. Was the probe set to another factor? Try multiplying by ${mistake}.`
      : noFit ? 'Nothing in the two looks alike enough to line them up. They start together here. Move the capture by hand, or choose another signal.'
        : `On average they are ${size} apart, and at most ${show(Math.abs(is.worst.cap - is.worst.sim))}, at ${show(is.worst.t, 's')}.`);
    root.querySelector('#cap-plot-fig figcaption').innerHTML = `<span class="inst-chips">${chips([`${named(s)}, simulated`, `${channel.name}, measured`])}</span>`;
    const late = cap.x.map((t) => t + shift);
    drawPlot('cap-plot', {
      series: [{ name: `${channel.name}, measured`, color: 1, ...thinned(...within(late, cap.y, sim.x[0], sim.x[sim.x.length - 1])) }, { name: `${named(s)}, simulated`, color: 0, ...thinned(sim.x, sim.y) }],
      xUnit: 's', yUnit: s.unit, marks: noFit ? [] : [{ x: is.worst.t, label: 'Farthest apart' }],
    });
    const a = measure(sim.x, sim.y, is.from, is.to);
    const b = measure(cap.x, cap.y, is.from - shift, is.to - shift);
    const line = (name, key, unit = s.unit) => {
      if (a?.[key] == null || b?.[key] == null) return null;
      const by = Math.abs(a[key]) > 1e-12 ? (100 * (b[key] - a[key])) / Math.abs(a[key]) : null;
      return [name, show(b[key], unit), show(a[key], unit), by == null || Math.abs(by) > 999 ? '—' : `${by > 0 ? '+' : by < 0 ? '−' : ''}${Math.abs(by).toFixed(1)} %`];
    };
    root.querySelector('#cap-table').innerHTML = table(['', 'Measured', 'Simulated', 'Difference'], [line('Highest', 'max'), line('Lowest', 'min'), line('Average', 'mean'), line('Peak to peak', 'pp'), line('Frequency', 'freq', 'Hz'), line('Rise time', 'rise', 's'), line('Fall time', 'fall', 's')].filter(Boolean));
    root.querySelector('#cap-notes').innerHTML = [
      `${capture.name}: ${capture.x.length.toLocaleString('en-US')} samples${gain === 1 ? '' : `, multiplied by ${gain}`}, moved by ${show(shift, 's')}${isFit && !noFit ? ' to fit' : ''}. Compared from ${show(is.from, 's')} to ${show(is.to, 's')}.`,
      'Noise of the oscilloscope counts as a difference, and makes the highest and lowest values a little larger.',
    ].map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  });
}

/** The part of a waveform between two times, with one sample more on each side. */
function within(xs, ys, from, to) {
  let [a, b] = [0, xs.length];
  while (a + 1 < b && xs[a + 1] < from) a++;
  while (b - 2 > a && xs[b - 2] > to) b--;
  return [xs.subarray(a, b), ys.subarray(a, b)];
}
