/** Single parts: stress and heat, device curves, and magnetic cores. */

import {
  badge, card, chips, drawPlot, emptyCard, escapeHtml, facts, field, figure, linkParts, number, option, partLink,
  readNumber, select, table, verdict, wire,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const STRESS = { SAFE: ['ok', 'Safe'], 'DERATING WARN': ['warn', 'Close to its limit'], 'OVER-STRESS': ['err', 'Over its limit'] };
const PACKAGES = [['auto', 'From its footprint'], ...['0402', '0603', '0805', '1206', 'SOT-23', 'SOIC-8', 'DPAK', 'TO-220', 'TO-247'].map((p) => [p, p])];

export async function renderStress(root, state, api, { title, part }) {
  // A source is whatever feeds the board, not a part that gets hot.
  const parts = (state.simSummary?.soa || []).filter((r) => !/^[VI]\d/.test(r.reference)).sort((a, b) => b.max_stress_pct - a.max_stress_pct);
  if (!parts.length) {
    root.innerHTML = emptyCard(title, 'Run a transient simulation to see how hard each part is driven.');
    return;
  }
  const hottest = parts.reduce((a, b) => (b.peak_p_w > a.peak_p_w ? b : a)).reference;
  const start = parts.some((r) => r.reference === part) ? part : hottest;
  root.innerHTML = card(title,
    field('Part', select('tj-comp-sel', parts.map((r) => option(r.reference, `${r.reference}, ${formatEngUnit(r.peak_p_w, 'W')} peak`, r.reference === start)).join('')))
      + field('Package', select('tj-pkg-sel', PACKAGES.map(([v, l]) => option(v, l)).join('')))
      + field('Ambient °C', number('tj-amb-in', '25', 'Air temperature')),
    `<div class="inst-verdict" id="tj-verdict"></div><div class="inst-facts" id="tj-facts"></div>${figure('tj-plot', 'Inside the part, over the last run')}`)
    + `<div class="inst-card"><h3><span>Every part at its worst</span></h3>${table(['Part', 'Peak voltage', 'Peak current', 'Peak power', 'Of its limit', 'Verdict'], parts.map((r) => [
      partLink(r.reference), formatEngUnit(r.peak_v, 'V'), formatEngUnit(r.peak_i, 'A'), formatEngUnit(r.peak_p_w, 'W'), `${r.max_stress_pct.toFixed(1)}%`,
      badge(...(STRESS[r.status] || ['warn', r.status])),
    ]))}</div>`;
  linkParts(root, api);

  await wire(root, () => api.runElectroThermal({
    reference: root.querySelector('#tj-comp-sel').value,
    package: root.querySelector('#tj-pkg-sel').value,
    tAmbientC: readNumber(root, 'tj-amb-in', 'The ambient temperature'),
  }), (r) => {
    const t = r.trajectory;
    root.querySelector('#tj-facts').innerHTML = facts([
      ['Hottest in this run', `${t.peak_tj_c.toFixed(1)} °C`],
      ['Once warmed up', `${r.settled_c.toFixed(1)} °C`],
      ['Package', r.package.split(':').pop()],
      ['Limit', `${r.limit_c.toFixed(0)} °C`],
    ]);
    const worst = Math.max(t.peak_tj_c, r.settled_c);
    const say = (c) => `${Math.round(c)} °C`;
    root.querySelector('#tj-verdict').innerHTML = worst > r.limit_c
      ? verdict('err', 'Too hot', `${r.reference} reaches ${say(worst)} if it goes on like this. Its package stands ${say(r.limit_c)}`)
      : worst > r.limit_c - 25 ? verdict('warn', 'Close to its limit', `${r.reference} reaches ${say(worst)} of the ${say(r.limit_c)} its package stands`)
        : verdict('ok', 'Cool enough', worst - r.t_ambient_c < 1 ? `${r.reference} stays at the temperature of the air` : `${r.reference} settles at ${say(worst)}, ${say(worst - r.t_ambient_c)} above the air`);
    drawPlot('tj-plot', { series: [{ name: r.reference, color: 5, xs: r.time_s, ys: t.tj_c }], xUnit: 's', yUnit: '°C' });
  });
}

/** `|Id| (mA)` without its unit: the axis shows that. */
const quantity = (label) => label.replace(/\s*\([^)]*\)$/, '');

export async function renderCurveTracer(root, state, api, { title, part }) {
  const devices = await api.listCurveTracerDevices();
  if (!devices.length) {
    root.innerHTML = emptyCard(title, 'There is no transistor or diode model to trace.');
    return;
  }
  const value = state.schematic?.components.find((c) => c.reference === part)?.value?.toLowerCase();
  const start = value && devices.find((d) => d.model_name.toLowerCase().includes(value));
  const group = (label, list) => (list.length ? `<optgroup label="${label}">${list.map((d) => option(d.model_name, d.label.replace(' · in schematic)', ')'), d === start)).join('')}</optgroup>` : '');
  root.innerHTML = card(title,
    field('Device', select('ct-model-sel', group('In this circuit', devices.filter((d) => d.from_schematic)) + group('Library', devices.filter((d) => !d.from_schematic))))
      + field('Up to', number('ct-vmax', '12 V', 'Highest voltage')),
    `<div class="inst-chips" id="ct-chips"></div>${figure('ct-plot', '')}`);
  root.querySelector('#ct-model-sel').addEventListener('change', () => root.querySelector('.inst-form').requestSubmit());

  await wire(root, () => api.runCurveTracer({
    modelName: root.querySelector('#ct-model-sel').value,
    vMax: readNumber(root, 'ct-vmax', 'The highest voltage', { above: 0 }),
  }), (r) => {
    root.querySelector('#ct-chips').innerHTML = chips(r.curves.map((c) => c.step_label));
    root.querySelector('#ct-plot-fig figcaption').textContent = `${quantity(r.y_label)} against ${quantity(r.x_label)}`;
    drawPlot('ct-plot', { series: r.curves.map((c, i) => ({ name: c.step_label, color: i, xs: c.x_v, ys: c.y_ma.map((v) => v * 1e-3) })), xUnit: 'V', yUnit: 'A' });
  });
}

export async function renderMagneticCore(root, state, api, { title, part }) {
  const inductors = (state.schematic?.components || []).filter((c) => /^L[0-9_]/i.test(c.reference) && !c.exclude_from_sim);
  root.innerHTML = card(title,
    field('Driven by', select('bh-ind-sel', inductors.map((c) => option(c.reference, `${c.reference}, ${c.value}`, c.reference === part)).join('') + option('', 'A field I set')))
      + `<span class="inst-field-set" id="bh-drive">${field('Peak field, A/m', number('bh-hpeak', '260', 'Peak magnetic field'))}${field('Frequency', number('bh-freq', '100k', 'Frequency'))}</span>`
      + field('Saturates at, T', number('bh-bs', '0.42', 'Saturation flux density'))
      + field('Air gap, mm', number('bh-gap', '0.2', 'Length of the gap in the core')),
    `<div class="inst-facts" id="bh-facts"></div>${figure('bh-plot', 'Flux density against field, over one cycle')}<p class="inst-note" id="bh-note"></p>`);
  const source = root.querySelector('#bh-ind-sel');
  const syncDrive = () => root.querySelector('#bh-drive').classList.toggle('hidden', !!source.value);
  source.addEventListener('change', () => { syncDrive(); root.querySelector('.inst-form').requestSubmit(); });
  syncDrive();

  await wire(root, () => {
    // An inductor brings its own field and frequency from the last run.
    const drive = source.value ? {} : {
      hPeak: readNumber(root, 'bh-hpeak', 'The peak field', { above: 0 }),
      freqHz: readNumber(root, 'bh-freq', 'The frequency', { above: 0 }),
    };
    return api.computeBhLoop({
      ...drive,
      airGapMm: readNumber(root, 'bh-gap', 'The air gap', { min: 0 }),
      bsTesla: readNumber(root, 'bh-bs', 'Saturation', { above: 0 }),
      inductorRef: source.value || null,
    });
  }, (r) => {
    root.querySelector('#bh-facts').innerHTML = facts([
      ['Core loss', formatEngUnit(r.loop_data.core_loss_w, 'W')],
      ['Peak field', formatEngUnit(r.h_peak_used, 'A/m')],
      ['Frequency', formatEngUnit(r.freq_hz_used, 'Hz')],
    ]);
    const undriven = source.value && !r.derived_from_inductor;
    root.querySelector('#bh-note').classList.toggle('hidden', !undriven);
    root.querySelector('#bh-note').textContent = undriven ? `This is a standard field. Run the simulation first to use the current in ${source.value}.` : '';
    const { h_a_per_m: h, b_tesla: b } = r.loop_data;
    drawPlot('bh-plot', { series: [{ name: 'B', color: 0, xs: [...h, h[0]], ys: [...b, b[0]] }], xUnit: 'A/m', yUnit: 'T', loop: true });
  });
}
