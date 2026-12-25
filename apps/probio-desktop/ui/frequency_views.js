/** Frequency response, spectrum and supply impedance. */

import {
  baselineButtons, card, defaultRail, defaultTargetNet, drawPlot, needsSignal, facts, field, figure, netSelectOptions, number, option, range, readNumber,
  readRange, select, verdict, wire, wireBaseline,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

export async function renderFrequencyResponse(root, state, api, { title, net }) {
  if (!(await api.analysisInputs()).sources.length) {
    needsSignal(root, api, title, 'This follows a signal through the circuit, and nothing feeds one in.');
    return;
  }
  root.innerHTML = card(title,
    field('Output', select('bode-out-sel', netSelectOptions(state, defaultTargetNet(state, net))))
      + field('Relative to', select('bode-in-sel', option('', 'The 1 V AC source') + netSelectOptions(state, '')))
      + range('bode', '10', '1Meg'),
    `<div class="inst-facts" id="bode-facts"></div>
     <div class="inst-grid-2">${figure('bode-mag', 'Gain')}${figure('bode-phase', 'Phase')}</div>
     ${baselineButtons}`);

  await wire(root, () => api.runBodeSpice({
    outputNet: root.querySelector('#bode-out-sel').value || null,
    inputNet: root.querySelector('#bode-in-sel').value || null,
    ...readRange(root, 'bode'),
  }), (r) => {
    const s = r.stability;
    root.querySelector('#bode-facts').innerHTML = facts([
      ['Bandwidth, −3 dB', s.cutoff_minus_3db_hz && formatEngUnit(s.cutoff_minus_3db_hz, 'Hz')],
      ['Low-frequency gain', `${(Math.round(r.mag_db[0] * 10) / 10 || 0).toFixed(1)} dB`],
      ['Gain falls to 0 dB at', s.gain_crossover_hz && formatEngUnit(s.gain_crossover_hz, 'Hz')],
    ]);
    const curves = { mag: { xs: r.freqs_hz, ys: r.mag_db }, phase: { xs: r.freqs_hz, ys: r.phase_deg } };
    const marks = [{ x: s.cutoff_minus_3db_hz, label: '−3 dB' }];
    const label = r.input_ref_name ? `V(${r.trace_name}) / V(${r.input_ref_name})` : `V(${r.trace_name})`;
    wireBaseline(root, 'bode', state, label, curves, (baseline) => {
      drawPlot('bode-mag', { series: [{ name: label, color: 0, ...curves.mag }, ...baseline('mag')], xLog: true, xUnit: 'Hz', yUnit: 'dB', marks });
      drawPlot('bode-phase', { series: [{ name: label, color: 1, ...curves.phase }, ...baseline('phase')], xLog: true, xUnit: 'Hz', yUnit: '°', marks });
    });
  });
}

const STEADY_DB = -100; // 10 µV
const ORDINAL = { 2: '2nd', 3: '3rd' };

const WINDOW_KINDS = { hann: 'Hann', blackman: 'BlackmanHarris', flattop: 'FlatTop', rect: 'Rectangular' };

export async function renderSpectrum(root, state, api, { title, net }) {
  root.innerHTML = card(title,
    field('Signal', select('fft-net-sel', netSelectOptions(state, defaultTargetNet(state, net))))
      + field('Window', select('fft-win-sel', option('hann', 'Hann') + option('blackman', 'Blackman–Harris') + option('flattop', 'Flat top') + option('rect', 'None')))
      + field('Record for', number('fft-stop', formatEngUnit(state.stopS || 2e-3, 's'), 'Longer records separate closer frequencies')),
    `<div id="fft-note" class="t-warn t-sm"></div>
     <div class="inst-facts" id="fft-facts"></div>
     ${figure('fft-plot', 'Level at each frequency')}
     <div class="inst-facts" id="fft-harmonics"></div>
     ${baselineButtons}`);

  await wire(root, () => api.runFftSpice({
    targetNet: root.querySelector('#fft-net-sel').value || null,
    window: root.querySelector('#fft-win-sel').value,
    stopS: readNumber(root, 'fft-stop', 'The record time', { above: 0 }),
    settlingFrac: 0.1,
  }), (r) => {
    const f = r.fft;
    if (Math.max(...f.mag_db.slice(1)) < STEADY_DB) throw `V(${r.trace_name}) stays steady, so it has no spectrum. Choose a net that carries a signal.`;
    root.querySelector('#fft-facts').innerHTML = facts([
      ['Fundamental', formatEngUnit(f.fundamental_hz, 'Hz')],
      ['Distortion, THD', `${f.thd_pct.toFixed(2)} %`],
      ['Highest spur, SFDR', `${f.sfdr_db.toFixed(1)} dB below`],
      ['Signal to noise', `${f.snr_db.toFixed(1)} dB`],
      ['Effective bits', f.enob.toFixed(2)],
      ['Whole cycles used', f.cycles ?? 'None'],
    ]);
    const asked = root.querySelector('#fft-win-sel').value;
    root.querySelector('#fft-note').textContent = !f.cycles
      ? 'This signal does not repeat within the record, so distortion is only approximate. Record for longer.'
      : asked !== 'rect' && f.window !== WINDOW_KINDS[asked]
        ? 'Too few cycles for this window, so a narrower one was used. Record for longer to use it.'
        : '';
    root.querySelector('#fft-harmonics').innerHTML = facts((f.harmonics_dbc || []).map(([order, hz, dbc]) => [`${ORDINAL[order] || `${order}th`} harmonic, ${formatEngUnit(hz, 'Hz')}`, `${dbc.toFixed(1)} dBc`]));
    // Bin 0 is DC, which a logarithmic axis cannot show.
    const curve = { xs: f.freqs_hz.slice(1), ys: f.mag_db.slice(1) };
    const label = `V(${r.trace_name})`;
    wireBaseline(root, 'fft', state, label, { fft: curve }, (baseline) => {
      drawPlot('fft-plot', { series: [{ name: label, color: 0, ...curve }, ...baseline('fft')], xLog: true, xUnit: 'Hz', yUnit: 'dB', marks: [{ x: f.fundamental_hz, label: 'fundamental' }] });
    });
  });
}

export async function renderSupplyImpedance(root, state, api, { title, net }) {
  root.innerHTML = card(title,
    field('Rail', select('pdn-rail-sel', netSelectOptions(state, defaultRail(state, net))))
      + field('Stay below', number('pdn-ztarget', '10 Ω', 'Target impedance'))
      + range('pdn', '100', '100Meg'),
    `<div class="inst-verdict" id="pdn-verdict"></div>
     ${figure('pdn-plot', 'Impedance seen by the load')}
     ${baselineButtons}`);

  await wire(root, () => api.runPdnSpice({
    railNet: root.querySelector('#pdn-rail-sel').value,
    zTargetOhm: readNumber(root, 'pdn-ztarget', 'The target', { above: 0 }),
    ...readRange(root, 'pdn'),
  }), (r) => {
    const target = formatEngUnit(r.z_target_ohm, 'Ω');
    root.querySelector('#pdn-verdict').innerHTML = r.peak_z_ohm < 1e-6 ? verdict('', 'Ideal supply',
      `${r.rail_net} is held at its voltage no matter what, so it has no impedance to show. Draw what feeds it, or choose a rail behind a regulator, a ferrite or a trace.`) : verdict(r.pass ? 'ok' : 'err', r.pass ? 'Below target' : 'Above target',
      `${r.rail_net} peaks at ${formatEngUnit(r.peak_z_ohm, 'Ω')}, at ${formatEngUnit(r.peak_freq_hz, 'Hz')}. The target is ${target}.`);
    const curve = { xs: r.freqs_hz, ys: r.z_mag_ohm };
    wireBaseline(root, 'pdn', state, r.rail_net, { z: curve }, (baseline) => {
      drawPlot('pdn-plot', { series: [{ name: r.rail_net, color: 0, ...curve }, ...baseline('z')], xLog: true, yLog: true, xUnit: 'Hz', yUnit: 'Ω', levels: [{ y: r.z_target_ohm, label: `target ${target}` }] });
    });
  });
}
