/** Loop gain, noise and DC sweep. */

import { defaultTargetNet, drawPlot, escapeHtml, getSchematicNets, netSelectOptions, parseEngNumber } from './instrument_kit.js';
import { activeTracePalette, formatEngUnit } from './scope_canvas.js';

/** Symbols of the units the simulator reports. */
export const UNIT_SYMBOL = { Volt: 'V', Ampere: 'A', Watt: 'W', Ohm: 'Ω', Hertz: 'Hz', Second: 's', Decibel: 'dB', Degree: '°', Celsius: '°C', Percent: '%' };

const option = (value, label, selected) => `<option value="${escapeHtml(value)}" ${selected ? 'selected' : ''}>${escapeHtml(label)}</option>`;
const field = (label, control) => `<label class="inst-field"><span>${label}</span>${control}</label>`;
const number = (id, value, title) => `<input id="${id}" class="eng-input" value="${escapeHtml(value)}" title="${title}" />`;
const select = (id, options) => `<select id="${id}" class="pill-select">${options}</select>`;

const card = (title, controls, body) => `
  <div class="inst-card">
    <h3><span>${title}</span></h3>
    <form class="inst-form">${controls}<button class="btn-run">Run</button></form>
    <p class="inst-message hidden" role="status"></p>
    <div class="inst-result hidden">${body}</div>
  </div>`;

const empty = (root, title, text) => {
  root.innerHTML = `<div class="inst-card"><h3><span>${title}</span></h3><p class="inst-message">${text}</p></div>`;
};

/** Read a frequency range from the form, or explain what is wrong with it. */
function readRange(root, prefix) {
  const [f0, f1] = ['f0', 'f1'].map((k) => parseEngNumber(root.querySelector(`#${prefix}-${k}`).value, NaN));
  if (!(f0 > 0) || !(f1 > f0)) throw 'The start frequency must be above zero and below the stop frequency.';
  return { fStartHz: f0, fStopHz: f1 };
}

/** Run now and whenever the form is submitted. A result that arrives after the view was replaced is dropped. */
async function wire(root, work, show) {
  const form = root.querySelector('.inst-form');
  const message = root.querySelector('.inst-message');
  const result = root.querySelector('.inst-result');
  const button = form.querySelector('.btn-run');
  let again = false; // the form changed while a run was in progress
  const execute = async () => {
    if (button.disabled) { again = true; return; }
    button.disabled = true;
    button.textContent = 'Running…';
    try {
      const answer = await work();
      if (!form.isConnected) return;
      message.classList.add('hidden');
      result.classList.remove('hidden');
      show(answer);
    } catch (err) {
      message.textContent = String(err?.message || err);
      message.classList.remove('hidden');
      result.classList.add('hidden');
    } finally {
      button.disabled = false;
      button.textContent = 'Run';
      if (again && form.isConnected) { again = false; execute(); }
    }
  };
  form.addEventListener('submit', (e) => { e.preventDefault(); execute(); });
  await execute();
}

// ---------------------------------------------------------------------------------------------
// Loop gain
// ---------------------------------------------------------------------------------------------

/** What the margins mean, in words. `r` is a LoopGainResult. */
export function loopVerdict(r) {
  const s = r.stability;
  const peak = Math.max(...r.mag_db);
  if (peak < -100) return { tone: 'warn', title: 'No feedback', text: 'Nothing this pin drives comes back to it. Pick another pin.', noLoop: true };
  if (peak <= 0) return { tone: 'ok', title: 'Cannot oscillate', text: 'The loop gain never reaches 0 dB in this range.' };
  if (s.phase_margin_deg == null) {
    const last = r.mag_db[r.mag_db.length - 1] > 0;
    return { tone: 'warn', title: 'No verdict yet', text: last ? 'The loop gain is still above 0 dB at the last frequency. Raise the stop frequency.' : 'The loop gain is already below 0 dB at the first frequency. Lower the start frequency.' };
  }
  const pm = s.phase_margin_deg;
  const text = `${pm.toFixed(0)}° of phase margin at ${formatEngUnit(s.gain_crossover_hz, 'Hz')}`;
  if (pm <= 0) return { tone: 'err', title: 'Unstable', text: `${text}. This circuit will oscillate.` };
  if (pm < 30) return { tone: 'err', title: 'Nearly unstable', text: `${text}. Expect long ringing after every step.` };
  if (pm < 45) return { tone: 'warn', title: 'Rings', text: `${text}. Expect clear overshoot; 60° is a common target.` };
  if (pm < 60) return { tone: 'ok', title: 'Stable', text: `${text}. Expect a little overshoot.` };
  return { tone: 'ok', title: 'Stable', text: `${text}. Expect little or no overshoot.` };
}

export async function renderLoopGain(root, state, api) {
  const title = 'Loop Gain';
  const inputs = await api.analysisInputs();
  if (!inputs.loop_points.length) {
    empty(root, title, 'This circuit has no loop to open. Loop gain needs an op-amp input, a regulator feedback pin, or a transistor base or gate that is driven by another part.');
    return;
  }
  const points = inputs.loop_points;
  const label = (p) => `${p.reference} pin ${p.pin}${p.pin_name && p.pin_name !== '~' && p.pin_name !== p.pin ? ` (${p.pin_name})` : ''}, ${p.net}`;
  root.innerHTML = card(title,
    field('Open the loop at', select('loop-point', points.map((p, i) => option(i, label(p), i === 0)).join('')))
      + field('From', number('loop-f0', '1', 'Start frequency')) + field('To', number('loop-f1', '100Meg', 'Stop frequency')),
    `<div class="inst-verdict" id="loop-verdict"></div>
     <div class="inst-facts" id="loop-facts"></div>
     <div class="inst-grid-2">
       <figure><figcaption>Gain around the loop</figcaption><canvas id="loop-mag" class="inst-canvas"></canvas></figure>
       <figure><figcaption>Phase around the loop. At −180° the feedback turns positive</figcaption><canvas id="loop-phase" class="inst-canvas"></canvas></figure>
     </div>
     <p class="inst-note">The loop is opened for signals only, so the circuit keeps its real operating point. If the loop has an inner loop, check that one too.</p>`);

  await wire(root, () => {
    const p = points[Number(root.querySelector('#loop-point').value)];
    return api.runLoopGain({ component: p.component, pin: p.pin, ...readRange(root, 'loop') });
  }, (r) => {
    const v = loopVerdict(r);
    const s = r.stability;
    root.querySelector('#loop-verdict').innerHTML = `<span class="step-badge ${v.tone}">${v.title}</span><span>${escapeHtml(v.text)}</span>`;
    for (const el of [root.querySelector('#loop-facts'), root.querySelector('.inst-grid-2'), root.querySelector('.inst-note')]) el.classList.toggle('hidden', !!v.noLoop);
    if (v.noLoop) return;
    root.querySelector('#loop-facts').innerHTML = facts([
      ['Crossover', s.gain_crossover_hz != null && formatEngUnit(s.gain_crossover_hz, 'Hz')],
      ['Phase margin', s.phase_margin_deg != null && `${s.phase_margin_deg.toFixed(1)}°`],
      ['Gain margin', s.gain_margin_db != null && `${s.gain_margin_db.toFixed(1)} dB`],
      ['Low-frequency gain', `${r.mag_db[0].toFixed(1)} dB`],
    ]);
    const [gain, phase] = activeTracePalette();
    const marks = [{ x: s.gain_crossover_hz, label: 'crossover' }];
    drawPlot('loop-mag', { series: [{ name: 'Gain', color: gain, xs: r.freqs_hz, ys: r.mag_db }], xLog: true, xUnit: 'Hz', yUnit: 'dB', marks, levels: [{ y: 0, label: '0 dB' }] });
    drawPlot('loop-phase', { series: [{ name: 'Phase', color: phase, xs: r.freqs_hz, ys: r.phase_deg }], xLog: true, xUnit: 'Hz', yUnit: '°', marks, levels: [{ y: -180, label: '−180°' }] });
  });
}

const facts = (rows) => rows.map(([name, value]) => `<div><span>${name}</span><strong class="mono">${value ? escapeHtml(value) : '—'}</strong></div>`).join('');

// ---------------------------------------------------------------------------------------------
// Noise
// ---------------------------------------------------------------------------------------------

export async function renderNoise(root, state, api) {
  const title = 'Noise';
  const inputs = await api.analysisInputs();
  if (!inputs.sources.length) {
    empty(root, title, 'Noise is measured against an input signal, and this circuit has no voltage or current source.');
    return;
  }
  root.innerHTML = card(title,
    field('Output', select('noise-out', netSelectOptions(state, defaultTargetNet(state))))
      + field('Input', select('noise-in', inputs.sources.map((s) => option(s, s)).join('')))
      + field('From', number('noise-f0', '10', 'Start frequency')) + field('To', number('noise-f1', '100k', 'Stop frequency')),
    `<div class="inst-facts" id="noise-facts"></div>
     <div class="inst-grid-2">
       <figure><figcaption>Output noise density per √Hz</figcaption><canvas id="noise-plot" class="inst-canvas"></canvas></figure>
       <figure><figcaption>Where it comes from, as a share of noise power</figcaption><div id="noise-parts" class="noise-parts"></div></figure>
     </div>
     ${inputs.has_op_amps ? '<p class="inst-note">Built-in op-amp models add no noise of their own, so the real circuit is noisier. Import the maker’s model to include it.</p>' : ''}`);

  await wire(root, () => api.runNoise({
    outputNet: root.querySelector('#noise-out').value,
    source: root.querySelector('#noise-in').value,
    ...readRange(root, 'noise'),
  }), (r) => {
    const unit = UNIT_SYMBOL[r.input_unit] || 'V';
    const mid = Math.floor(r.freqs_hz.length / 2);
    root.querySelector('#noise-facts').innerHTML = facts([
      ['Output noise, RMS over the band', formatEngUnit(r.output_total_v, 'V')],
      [`Referred to ${r.source}`, formatEngUnit(r.input_total, unit)],
      [`Density at ${formatEngUnit(r.freqs_hz[mid], 'Hz')}`, `${formatEngUnit(r.output_density[mid], 'V')}/√Hz`],
    ]);
    drawPlot('noise-plot', { series: [{ name: 'Noise', color: activeTracePalette()[0], xs: r.freqs_hz, ys: r.output_density }], xLog: true, yLog: true, xUnit: 'Hz', yUnit: 'V' });
    const parts = root.querySelector('#noise-parts');
    const shown = r.contributors.filter((c) => c.share >= 0.0005).slice(0, 12);
    parts.innerHTML = shown.map((c) => `
      <button type="button" class="noise-part" data-ref="${escapeHtml(c.reference)}" title="Show ${escapeHtml(c.reference)} on the schematic">
        <strong class="mono">${escapeHtml(c.reference)}</strong>
        <span class="noise-bar"><i style="width:${(c.share * 100).toFixed(1)}%"></i></span>
        <span class="mono">${(c.share * 100).toFixed(1)}%</span>
        <span class="mono">${formatEngUnit(c.output_v, 'V')}</span>
      </button>`).join('') || '<p class="inst-message">No part in this circuit makes noise.</p>';
    parts.querySelectorAll('[data-ref]').forEach((b) => b.addEventListener('click', () => api.showPart(b.dataset.ref)));
  });
}

// ---------------------------------------------------------------------------------------------
// DC sweep
// ---------------------------------------------------------------------------------------------

/** A sensible first range: zero to the source's own value, a decade either side of a resistor. */
export function defaultSweepRange(kind, value) {
  const eng = (v) => formatEngUnit(v, '').replace(/\s+/g, '').replace('µ', 'u');
  if (kind === 'temperature') return ['-40', '125'];
  const text = String(value || '').trim();
  if (kind === 'resistor') {
    const r = parseEngNumber(text, NaN);
    return r > 0 ? [eng(r / 10), eng(r * 10)] : ['100', '100k'];
  }
  const dc = parseEngNumber(text.replace(/^dc\s*=?\s*/i, ''), NaN);
  return Number.isFinite(dc) && dc !== 0 ? ['0', eng(dc)] : ['0', '5'];
}

export async function renderDcSweep(root, state, api) {
  const title = 'DC Sweep';
  const inputs = await api.analysisInputs();
  const nets = getSchematicNets(state).map((n) => n.name);
  const known = (ref) => state.schematic.components.find((c) => c.reference === ref);
  const probed = [...(state.probedNets || [])].filter((n) => nets.includes(n));
  let shown = (probed.length ? probed : nets.slice(0, 1)).map((n) => `net:${n}`);

  const group = (label, kind, refs) => (refs.length ? `<optgroup label="${label}">${refs.map((r) => option(`${kind}:${r}`, r)).join('')}</optgroup>` : '');
  root.innerHTML = card(title,
    field('Sweep', select('dc-var', `${group('Sources', 'source', inputs.sources)}${group('Resistors', 'resistor', inputs.resistors)}<optgroup label="Circuit">${option('temperature:', 'Temperature')}</optgroup>`))
      + field('From', number('dc-from', '0', 'First value')) + field('To', number('dc-to', '5', 'Last value')) + field('Points', number('dc-points', '101', 'Number of points'))
      + field('Plot', select('dc-add', '')),
    `<div class="inst-chips" id="dc-chips"></div>
     <figure id="dc-volts-fig"><figcaption>Voltage</figcaption><canvas id="dc-volts" class="inst-canvas"></canvas></figure>
     <figure id="dc-amps-fig"><figcaption>Current</figcaption><canvas id="dc-amps" class="inst-canvas"></canvas></figure>
     <p class="inst-note">Every point is a settled DC state. Capacitors are open and inductors are short, and nothing switches.</p>`);

  const $ = (id) => root.querySelector(`#${id}`);
  const variable = () => {
    const [kind, ref] = $('dc-var').value.split(/:(.*)/s);
    return ref ? { kind, reference: ref } : { kind };
  };
  const setRange = () => {
    const v = variable();
    const c = known(v.reference);
    const value = c && ((state.valueOverrides && state.valueOverrides.get(c.id)) ?? c.value);
    [$('dc-from').value, $('dc-to').value] = defaultSweepRange(v.kind, value);
  };
  const name = (key) => (key.startsWith('net:') ? `V(${key.slice(4)})` : `I(${key.slice(5)})`);
  const fillAdd = () => {
    const free = (keys) => keys.filter((k) => !shown.includes(k)).map((k) => option(k, name(k))).join('');
    $('dc-add').innerHTML = `<option value="">Add a curve…</option><optgroup label="Voltages">${free(nets.map((n) => `net:${n}`))}</optgroup><optgroup label="Currents">${free([...inputs.sources, ...inputs.resistors].map((r) => `part:${r}`))}</optgroup>`;
  };
  setRange();
  fillAdd();
  const rerun = () => root.querySelector('.inst-form').requestSubmit();
  $('dc-var').addEventListener('change', () => { setRange(); rerun(); });
  $('dc-add').addEventListener('change', () => {
    shown.push($('dc-add').value);
    fillAdd();
    rerun();
  });

  await wire(root, () => {
    const [start, stop, points] = ['dc-from', 'dc-to', 'dc-points'].map((id) => parseEngNumber($(id).value, NaN));
    if (!Number.isFinite(start) || !Number.isFinite(stop) || start === stop) throw 'Enter two different numbers to sweep between.';
    if (!(points >= 2 && points <= 5000)) throw 'Use between 2 and 5000 points.';
    const pick = (prefix) => shown.filter((k) => k.startsWith(prefix)).map((k) => k.slice(prefix.length));
    return api.runDcSweep({ variable: variable(), start, stop, points: Math.round(points), nets: pick('net:'), parts: pick('part:') });
  }, (r) => {
    const palette = activeTracePalette();
    const series = r.traces.map((t, i) => ({ name: t.name, unit: t.unit, color: palette[i % palette.length], xs: r.x, ys: t.values }));
    $('dc-chips').innerHTML = series.map((s) => `<span class="inst-chip" style="--ch-color:${s.color}"><i></i>${escapeHtml(s.name)}<button type="button" data-drop="${escapeHtml(s.name)}" aria-label="Remove ${escapeHtml(s.name)}" ${series.length === 1 ? 'disabled' : ''}>×</button></span>`).join('');
    $('dc-chips').querySelectorAll('[data-drop]').forEach((b) => b.addEventListener('click', () => {
      shown = shown.filter((k) => name(k) !== b.dataset.drop);
      fillAdd();
      rerun();
    }));
    for (const [id, unit] of [['dc-volts', 'Volt'], ['dc-amps', 'Ampere']]) {
      const mine = series.filter((s) => s.unit === unit);
      $(`${id}-fig`).classList.toggle('hidden', !mine.length);
      if (mine.length) drawPlot(id, { series: mine, xUnit: UNIT_SYMBOL[r.x_unit] || '', yUnit: UNIT_SYMBOL[unit] });
    }
  });
}
