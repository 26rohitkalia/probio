/** Loop gain, noise and DC sweep. */

import {
  UNIT_SYMBOL, card, defaultTargetNet, drawPlot, emptyCard, needsSignal, escapeHtml, facts, field, figure, getSchematicNets, netSelectOptions,
  number, option, parseEngNumber, plotColor, range, readRange, select, verdict, wire,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

// ---------------------------------------------------------------------------------------------
// Loop gain
// ---------------------------------------------------------------------------------------------

/** What the margins mean, in words. `r` is a LoopGainResult. */
export function loopVerdict(r) {
  const s = r.stability;
  const peak = Math.max(...r.mag_db);
  if (peak < -100) return { tone: 'warn', title: 'No feedback', text: 'No feedback path from this pin. Choose another pin.', noLoop: true };
  if (peak <= 0) return { tone: 'ok', title: 'Cannot oscillate', text: 'The loop gain never reaches 0 dB in this range.' };
  if (s.phase_margin_deg == null) {
    const last = r.mag_db[r.mag_db.length - 1] > 0;
    return { tone: 'warn', title: 'No verdict', text: last ? 'The loop gain is still above 0 dB at the last frequency. Raise the stop frequency.' : 'The loop gain is already below 0 dB at the first frequency. Lower the start frequency.' };
  }
  const pm = s.phase_margin_deg;
  if (r.converter) return converterVerdict(r, pm);
  const text = `${pm.toFixed(0)}° of phase margin at ${formatEngUnit(s.gain_crossover_hz, 'Hz')}`;
  if (pm <= 0) return { tone: 'err', title: 'Unstable', text: `${text}. This circuit will oscillate.` };
  if (pm < 30) return { tone: 'err', title: 'Nearly unstable', text: `${text}. Expect long ringing after every step.` };
  if (pm < 45) return { tone: 'warn', title: 'Rings', text: `${text}. Expect clear overshoot; 60° is a common target.` };
  if (pm < 60) return { tone: 'ok', title: 'Stable', text: `${text}. Expect a little overshoot.` };
  return { tone: 'ok', title: 'Stable', text: `${text}. Expect little or no overshoot.` };
}

/** The answer for a converter is a range, because its chip and its capacitors are only known within one. */
function converterVerdict({ stability: s, converter: c }, pm) {
  const [least, most] = c.margin_deg ?? [pm, pm];
  const text = `${pm.toFixed(0)}° of phase margin at ${formatEngUnit(s.gain_crossover_hz, 'Hz')} and ${formatEngUnit(c.load_amps, 'A')}, ${least.toFixed(0)}° to ${most.toFixed(0)}° over the usual spread`;
  if (pm <= 0) return { tone: 'err', title: 'Unstable', text: `${text}. This converter will oscillate.` };
  if (pm < 30) return { tone: 'err', title: 'Nearly unstable', text: `${text}. Change the compensation.` };
  if (pm < 45 || least < 30) return { tone: 'warn', title: 'Little margin', text: `${text}. Aim for 45° in the worst case.` };
  return { tone: 'ok', title: 'Stable', text: `${text}.` };
}

/** What is entered for a converter, or null where the data sheet's figure is used. */
function readConverter(root) {
  const read = (id, name) => {
    const el = root.querySelector(`#loop-${id}`);
    const text = el.closest('.hidden') ? '' : el.value.trim();
    const value = text ? parseEngNumber(text, NaN) : null;
    if (value !== null && !(value > 0)) throw `The ${name} must be a number above zero.`;
    return value;
  };
  return {
    loadAmps: read('amps', 'load'), clockHz: read('clock', 'switching frequency'),
    ampSiemens: read('amp', 'gain of the error amplifier'), powerSiemens: read('power', 'gain of the power stage'),
  };
}

const entry = (id, name, placeholder, title) => field(name, `<input id="loop-${id}" class="eng-input" placeholder="${placeholder}" title="${title}" />`);

export async function renderLoopGain(root, state, api, { title }) {
  const inputs = await api.analysisInputs();
  if (!inputs.loop_points.length) {
    root.innerHTML = emptyCard(title, 'This circuit has no loop to open. Loop gain needs an op-amp input, a regulator feedback pin, or a transistor base or gate that is driven by another part.');
    return;
  }
  const points = inputs.loop_points;
  const label = (p) => `${p.reference} pin ${p.pin}${p.pin_name && p.pin_name !== '~' && p.pin_name !== p.pin ? ` (${p.pin_name})` : ''}, ${p.net}`;
  root.innerHTML = card(title,
    field('Open the loop at', select('loop-point', points.map((p, i) => option(i, label(p), i === 0)).join('')))
      + `<span class="inst-field-set loop-converter">${entry('amps', 'Load', 'Auto', 'Load current. Half of the rated current if empty')}</span>
        <span class="inst-field-set loop-chip">${entry('clock', 'Clock', 'Hz', 'Switching frequency, from the data sheet')}
        ${entry('amp', 'Amplifier', 'A/V', 'Transconductance of the error amplifier, from the data sheet')}
        ${entry('power', 'Power stage', 'A/V', 'Transconductance from COMP to the switch current, from the data sheet')}</span>`
      + range('loop', '1', '100Meg'),
    `<div class="inst-verdict" id="loop-verdict"></div>
     <div class="inst-facts" id="loop-facts"></div>
     <div class="inst-grid-2">
       ${figure('loop-mag', 'Gain around the loop')}
       ${figure('loop-phase', 'Phase around the loop. At −180° the feedback turns positive')}
     </div>
     <p class="inst-note" id="loop-note"></p>`);
  const chosen = () => points[Number(root.querySelector('#loop-point').value)];
  const offer = () => {
    const { converter } = chosen();
    root.querySelector('.loop-converter').classList.toggle('hidden', converter == null);
    root.querySelector('.loop-chip').classList.toggle('hidden', converter !== false);
  };
  offer();
  root.querySelector('#loop-point').addEventListener('change', offer);

  await wire(root, () => {
    const p = chosen();
    return api.runLoopGain({ component: p.component, pin: p.pin, given: readConverter(root), ...readRange(root, 'loop') });
  }, (r) => {
    const v = loopVerdict(r);
    const s = r.stability;
    root.querySelector('#loop-verdict').innerHTML = verdict(v.tone, v.title, v.text);
    for (const el of [root.querySelector('#loop-facts'), root.querySelector('.inst-grid-2'), root.querySelector('.inst-note')]) el.classList.toggle('hidden', !!v.noLoop);
    if (v.noLoop) return;
    const c = r.converter;
    const span = (pair, show) => pair && `${show(pair[0])} to ${show(pair[1])}`;
    root.querySelector('#loop-note').textContent = c
      ? `The switches are averaged over a period, which holds up to half the clock. The range covers the slope compensation, which makers do not publish, and what is left of the output capacitors at ${formatEngUnit(c.output_volts, 'V')}. Against eight loops measured by the chip maker, the margin is within 18° and the crossover within 45%.`
      : 'The loop is opened for signals only, so the circuit keeps its real operating point. If the loop has an inner loop, check that one too.';
    root.querySelector('#loop-facts').innerHTML = facts([
      ['Crossover', s.gain_crossover_hz != null && formatEngUnit(s.gain_crossover_hz, 'Hz')],
      ['Phase margin', s.phase_margin_deg != null && `${s.phase_margin_deg.toFixed(1)}°`],
      ['Gain margin', s.gain_margin_db != null && `${s.gain_margin_db.toFixed(1)} dB`],
      ['Low-frequency gain', `${(Math.round(r.mag_db[0] * 10) / 10 || 0).toFixed(1)} dB`],
      ...(c ? [
        ['Crossover range', span(c.crossover_hz, (f) => formatEngUnit(f, 'Hz'))],
        ['Margin range', span(c.margin_deg, (d) => `${d.toFixed(0)}°`)],
        ['Switching at', formatEngUnit(c.clock_hz, 'Hz')],
        ['Load', formatEngUnit(c.load_amps, 'A')],
      ] : []),
    ]);
    const marks = [{ x: s.gain_crossover_hz, label: 'crossover' }];
    drawPlot('loop-mag', { series: [{ name: 'Gain', color: 0, xs: r.freqs_hz, ys: r.mag_db }], xLog: true, xUnit: 'Hz', yUnit: 'dB', marks, levels: [{ y: 0, label: '0 dB' }] });
    drawPlot('loop-phase', { series: [{ name: 'Phase', color: 1, xs: r.freqs_hz, ys: r.phase_deg }], xLog: true, xUnit: 'Hz', yUnit: '°', marks, levels: [{ y: -180, label: '−180°' }] });
  });
}

// ---------------------------------------------------------------------------------------------
// Noise
// ---------------------------------------------------------------------------------------------

export async function renderNoise(root, state, api, { title, net }) {
  const inputs = await api.analysisInputs();
  if (!inputs.sources.length) {
    needsSignal(root, api, title, 'Noise is referred to an input signal. This circuit has none.');
    return;
  }
  root.innerHTML = card(title,
    field('Output', select('noise-out', netSelectOptions(state, defaultTargetNet(state, net))))
      + field('Input', select('noise-in', inputs.sources.map((s) => option(s, s)).join('')))
      + range('noise', '10', '100k'),
    `<div class="inst-facts" id="noise-facts"></div>
     <div class="inst-grid-2">
       ${figure('noise-plot', 'Output noise density per √Hz')}
       <figure><figcaption>Contributions, as a share of noise power</figcaption><div id="noise-parts" class="noise-parts"></div></figure>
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
    drawPlot('noise-plot', { series: [{ name: 'Noise', color: 0, xs: r.freqs_hz, ys: r.output_density }], xLog: true, yLog: true, xUnit: 'Hz', yUnit: 'V' });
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

export async function renderDcSweep(root, state, api, { title }) {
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
     ${figure('dc-volts', 'Voltage')}
     ${figure('dc-amps', 'Current')}
     <p class="inst-note">Every point is a DC operating point. Capacitors are open, inductors are shorted and nothing switches.</p>`);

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
    const series = r.traces.map((t, i) => ({ name: t.name, unit: t.unit, color: i, xs: r.x, ys: t.values }));
    $('dc-chips').innerHTML = series.map((s) => `<span class="inst-chip" data-color="${s.color}" style="--ch-color:${plotColor(s.color)}"><i></i>${escapeHtml(s.name)}<button type="button" data-drop="${escapeHtml(s.name)}" aria-label="Remove ${escapeHtml(s.name)}" ${series.length === 1 ? 'disabled' : ''}>×</button></span>`).join('');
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
