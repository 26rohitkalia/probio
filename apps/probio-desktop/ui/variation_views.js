/** What changes when parts do: Monte Carlo, corners, faults, and finding a value. */

import {
  badge, card, defaultTargetNet, describeMetric, drawPlot, emptyCard, escapeHtml, facts, field, figure, linkParts, metricOptions,
  netSelectOptions, number, option, partLink, readNumber, select, table, verdict, wire, withProgress,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const midSentence = (text) => (text.startsWith('RMS') ? text : text[0].toLowerCase() + text.slice(1));
const volts = (v) => formatEngUnit(v, 'V');
const output = (id, state, net) => field('Output', select(id, netSelectOptions(state, defaultTargetNet(state, net))));

/** Many simulations of a large board take a while, so those wait for a click unless a net was dropped on them. */
const waits = (state, net, most, hint) => (!net && (state.schematic?.components.length || 0) > most ? { hint } : {});

/** Group samples into equal steps: { xs: middle of each step, ys: how many }. */
export function histogram(samples) {
  const good = samples.filter(Number.isFinite);
  if (!good.length) return { xs: [], ys: [] };
  const lo = good.reduce((a, b) => Math.min(a, b));
  const hi = good.reduce((a, b) => Math.max(a, b));
  const bins = hi > lo ? Math.min(24, Math.max(6, Math.ceil(Math.sqrt(good.length) * 1.6))) : 1;
  const step = (hi - lo) / bins || Math.abs(lo) * 0.01 || 1;
  const start = hi > lo ? lo : lo - step / 2;
  const ys = new Array(bins).fill(0);
  for (const v of good) ys[Math.min(bins - 1, Math.floor((v - start) / step))]++;
  return { xs: ys.map((_, i) => start + (i + 0.5) * step), ys };
}

export async function renderMonteCarlo(root, state, api, { title, net }) {
  root.innerHTML = card(title,
    output('mc-net-sel', state, net)
      + field('Measure', select('mc-metric-sel', metricOptions()))
      + field('Allow ±%', number('mc-tol-pct', '10', 'How far from the nominal result still passes'))
      + field('Runs', select('mc-runs-sel', [20, 35, 60].map((n) => option(n, n, n === 35)).join(''))),
    `<div class="inst-verdict" id="mc-verdict" data-final></div>
     <div class="inst-facts" id="mc-facts" data-final></div>
     <div class="inst-grid-2">${figure('mc-hist', 'How the results spread')}<div data-final>${figure('mc-waves', 'Every run')}</div></div>
     <figure data-final><figcaption>What each part does on its own, at the ends of its tolerance</figcaption><div id="mc-parts"></div></figure>`);
  const drawSpread = (samples) => drawPlot('mc-hist', { series: [{ name: 'Runs', color: 0, bars: true, ...histogram(samples) }], xUnit: 'V', yUnit: '' });

  await wire(root, ({ say, result }) => {
    const samples = [];
    const request = {
      runs: Number(root.querySelector('#mc-runs-sel').value),
      targetNet: root.querySelector('#mc-net-sel').value || null,
      metric: root.querySelector('#mc-metric-sel').value,
      specTolPct: readNumber(root, 'mc-tol-pct', 'The allowed change', { above: 0 }),
      stopS: state.stopS,
    };
    return withProgress(root, 'mc-trial-progress', (p) => {
      if (Number.isFinite(p.sample)) samples.push(p.sample);
      say(`${p.completed} of ${p.total} runs done`);
      if (samples.length < 2) return;
      result.classList.remove('hidden');
      result.classList.add('partial');
      drawSpread(samples);
    }, () => api.runMonteCarlo(request));
  }, (r) => {
    const y = r.mc.yield_summary;
    const what = describeMetric(r.metric_label);
    root.querySelector('#mc-verdict').innerHTML = verdict(y.yield_pct >= 99.95 ? 'ok' : y.yield_pct >= 90 ? 'warn' : 'err', `${+y.yield_pct.toFixed(1)}% pass`,
      `${what} within ±${+r.spec_tol_pct.toFixed(1)}%, over ${r.mc.samples.length} runs`);
    root.querySelector('#mc-facts').innerHTML = facts([
      ['Average', volts(y.mean)],
      ['Spread, 1σ', `±${volts(y.sigma)}`],
      ['Cp', y.cp && y.cp.toFixed(2)],
      ['Cpk', y.cpk && y.cpk.toFixed(2)],
      ['Matters most', r.mc.top_leverage_part],
    ]);
    drawSpread(r.mc.samples);
    drawPlot('mc-waves', { series: r.spaghetti_runs.map((ys) => ({ name: '', color: 0, faint: true, xs: r.spaghetti_x, ys })), xUnit: 's', yUnit: 'V', quiet: true });
    root.querySelector('#mc-parts').innerHTML = table(['Part', 'At its lowest', 'At its highest', 'Change'],
      r.tornado.map((t) => [partLink(t.reference), volts(t.metric_at_low), volts(t.metric_at_high), volts(t.span)]));
    linkParts(root, api);
  }, waits(state, net, 16, 'Every run solves the whole circuit with parts moved inside their tolerances. Press Run to start.'));
}

const SILICON = { TT: 'Typical', FF: 'Fast', SS: 'Slow' };
const CORNER_HEADS = ['Silicon', 'Supply', 'Temperature', 'Result', 'Verdict'];
const cornerCells = (c) => [
  escapeHtml(SILICON[c.process] || c.process), `${c.supply_v.toFixed(0)}%`, `${c.temp_c.toFixed(0)} °C`, volts(c.metric),
  `${badge(c.pass ? 'ok' : 'err', c.pass ? 'Pass' : 'Fail')}${c.is_worst ? ' Furthest off' : ''}`,
];

export async function renderCorners(root, state, api, { title, net }) {
  root.innerHTML = card(title,
    output('pvt-net-sel', state, net)
      + field('Measure', select('pvt-metric-sel', metricOptions()))
      + field('Allow ±%', number('pvt-tol-pct', '15', 'How far from the nominal result still passes')),
    '<div class="inst-verdict" id="pvt-verdict" data-final></div><div id="pvt-corners"></div>');

  await wire(root, ({ say, result }) => {
    const done = [];
    const request = {
      targetNet: root.querySelector('#pvt-net-sel').value || null,
      metric: root.querySelector('#pvt-metric-sel').value,
      specTolPct: readNumber(root, 'pvt-tol-pct', 'The allowed change', { above: 0 }),
      stopS: state.stopS,
    };
    return withProgress(root, 'pvt-corner-progress', (c) => {
      done.push(c);
      say(`${done.length} of 27 corners done`);
      result.classList.remove('hidden');
      result.classList.add('partial');
      root.querySelector('#pvt-corners').innerHTML = table(CORNER_HEADS, done.map(cornerCells));
    }, () => api.runPvt(request));
  }, (r) => {
    const failed = r.corners.filter((c) => !c.pass).length;
    const what = describeMetric(r.metric_label);
    const limit = `±${+r.spec_tol_pct.toFixed(1)}%`;
    root.querySelector('#pvt-verdict').innerHTML = failed
      ? verdict('err', `${failed} of ${r.corners.length} fail`, `${what} strays more than ${limit} there`)
      : verdict('ok', 'All pass', `${what} stays within ${limit} at all ${r.corners.length} corners`);
    root.querySelector('#pvt-corners').innerHTML = table(CORNER_HEADS, r.corners.map(cornerCells));
  }, waits(state, net, 16, 'This solves the circuit 27 times: fast, typical and slow silicon, each at three supply voltages and three temperatures. Press Run to start.'));
}

const SEVERITY = { CRITICAL: ['err', 'Critical'], MAJOR: ['warn', 'Major'], MINOR: ['ok', 'Minor'] };

export async function renderFaultSweep(root, state, api, { title, net }) {
  root.innerHTML = card(title,
    output('fmea-net-sel', state, net) + field('Measure', select('fmea-metric-sel', option('auto', 'Automatic', true) + metricOptions(''))),
    '<div class="inst-verdict" id="fmea-verdict"></div><div id="fmea-faults"></div>');

  await wire(root, ({ say }) => {
    let done = 0;
    return withProgress(root, 'fmea-row-progress', () => say(`${++done} faults done`), () => api.runFmea({
      targetNet: root.querySelector('#fmea-net-sel').value || null,
      metric: root.querySelector('#fmea-metric-sel').value,
      stopS: state.stopS,
    }));
  }, (r) => {
    const critical = r.rows.filter((f) => f.severity === 'CRITICAL').length;
    root.querySelector('#fmea-verdict').innerHTML = verdict(critical ? 'err' : 'ok', critical ? `${critical} critical` : 'None critical',
      `${r.rows.length} single faults, judged by ${midSentence(describeMetric(r.metric_label))}. Critical is a change of half or more, or no solution.`);
    const host = root.querySelector('#fmea-faults');
    host.innerHTML = table(['Part', 'Fails', 'Normally', 'With the fault', 'Change', 'Severity', ''], r.rows.map((f) => [
      partLink(f.reference), f.fault === 'OPEN' ? 'Open' : 'Short', volts(f.nominal_metric), f.converged ? volts(f.faulted_metric) : 'No solution',
      f.converged ? `${f.delta_pct.toFixed(1)}%` : '—', badge(...(SEVERITY[f.severity] || ['', f.severity])),
      `<button type="button" class="link-btn" data-inject="${f.component_id}" data-fault="${escapeHtml(f.fault)}">Try it</button>`,
    ]));
    linkParts(host, api);
    host.querySelectorAll('[data-inject]').forEach((b) => b.addEventListener('click', () => api.injectFaultAndView(Number(b.dataset.inject), b.dataset.fault)));
  }, waits(state, net, 14, 'This solves the circuit twice for every part, once with it open and once with it shorted. Press Run to start.'));
}

export async function renderFindValue(root, state, api, { title, net, part }) {
  const parts = (state.schematic?.components || []).filter((c) => !c.exclude_from_sim && /^(R|C|L(?!ED|D))/i.test(c.reference));
  if (!parts.length) {
    root.innerHTML = emptyCard(title, 'This circuit has no resistor, capacitor or inductor to change.');
    return;
  }
  const valueOf = (c) => state.valueOverrides?.get(c.id) ?? c.value;
  root.innerHTML = card(title,
    field('Change', select('opt-comp-sel', parts.map((c) => option(c.reference, `${c.reference}, now ${valueOf(c)}`, c.reference === part)).join('')))
      + field('Until', select('opt-metric-sel', metricOptions()))
      + field('Of', select('opt-net-sel', netSelectOptions(state, defaultTargetNet(state, net))))
      + field('Is', number('opt-target-v', '2.5 V', 'Target voltage')),
    `<div class="inst-verdict" id="opt-verdict"></div>
     <div class="inst-facts" id="opt-facts"></div>
     ${figure('opt-plot', 'Result after each try')}
     <div class="inst-actions"><button type="button" class="btn-ghost" id="btn-apply-e24"></button></div>`);

  await wire(root, () => api.runGoalSeek({
    reference: root.querySelector('#opt-comp-sel').value,
    targetNet: root.querySelector('#opt-net-sel').value || null,
    metric: root.querySelector('#opt-metric-sel').value,
    targetV: readNumber(root, 'opt-target-v', 'The target'),
    stopS: state.stopS,
  }), (r) => {
    const near = Math.abs(r.achieved_v - r.target_v) <= Math.max(Math.abs(r.target_v) * 0.05, 1e-3);
    root.querySelector('#opt-verdict').innerHTML = verdict(near ? 'ok' : 'warn', near ? 'Found' : 'Closest',
      `${r.reference} = ${r.snapped_formatted} gives ${volts(r.achieved_v)}${near ? '' : `, not ${volts(r.target_v)}`}`);
    root.querySelector('#opt-facts').innerHTML = facts([
      ['Exact value', r.best_formatted],
      ['Nearest standard value', r.snapped_formatted],
      [describeMetric(r.metric_label), volts(r.achieved_v)],
      ['Off by', volts(r.error_v)],
    ]);
    drawPlot('opt-plot', { series: [{ name: 'Result', color: 0, xs: r.history.map((_, i) => i + 1), ys: r.history.map(([, v]) => v) }], xUnit: '', yUnit: 'V', levels: [{ y: r.target_v, label: 'target' }] });
    const apply = root.querySelector('#btn-apply-e24');
    apply.textContent = `Set ${r.reference} to ${r.snapped_formatted}`;
    apply.onclick = () => api.applyOptimizedValue(r.reference, r.snapped_formatted);
  }, { hint: 'Pick a part and the voltage you want. Press Run to find the standard value that comes closest.' });
}
