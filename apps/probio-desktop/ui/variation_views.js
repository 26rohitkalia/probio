/** What changes when parts do: corners and faults. */

import {
  badge, card, defaultTargetNet, describeMetric, escapeHtml, field, linkParts, metricOptions, netSelectOptions,
  number, option, partLink, readNumber, select, table, verdict, wire, withProgress,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const midSentence = (text) => (text.startsWith('RMS') ? text : text[0].toLowerCase() + text.slice(1));
const volts = (v) => formatEngUnit(v, 'V');
const output = (id, state, net) => field('Output', select(id, netSelectOptions(state, defaultTargetNet(state, net))));

/** Many simulations of a large board take a while, so those wait for a click unless a net was dropped on them. */
const waits = (state, net, most, hint) => (!net && (state.schematic?.components.length || 0) > most ? { hint } : {});

const SILICON = { TT: 'Typical', FF: 'Fast', SS: 'Slow' };
const CORNER_HEADS = ['Silicon', 'Supply', 'Temperature', 'Result', 'Verdict'];
const cornerCells = (c) => [
  escapeHtml(SILICON[c.process] || c.process), `${c.supply_v.toFixed(0)}%`, `${c.temp_c.toFixed(0)} °C`, volts(c.metric),
  `${badge(c.pass ? 'ok' : 'err', c.pass ? 'Pass' : 'Fail')}${c.is_worst ? ' Worst corner' : ''}`,
];

export async function renderCorners(root, state, api, { title, net }) {
  root.innerHTML = card(title,
    output('pvt-net-sel', state, net)
      + field('Measure', select('pvt-metric-sel', metricOptions()))
      + field('Allow ±%', number('pvt-tol-pct', '15', 'Permitted deviation from the nominal result')),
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
      ? verdict('err', `${failed} of ${r.corners.length} fail`, `${what} deviates by more than ${limit} there`)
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
      `${r.rows.length} single faults, evaluated by ${midSentence(describeMetric(r.metric_label))}. Critical is a change of half or more, or no solution.`);
    const host = root.querySelector('#fmea-faults');
    host.innerHTML = table(['Part', 'Fails', 'Normally', 'With the fault', 'Change', 'Severity', ''], r.rows.map((f) => [
      partLink(f.reference), f.fault === 'OPEN' ? 'Open' : 'Short', volts(f.nominal_metric), f.converged ? volts(f.faulted_metric) : 'No solution',
      f.converged ? `${f.delta_pct.toFixed(1)}%` : '—', badge(...(SEVERITY[f.severity] || ['', f.severity])),
      `<button type="button" class="link-btn" data-inject="${f.component_id}" data-fault="${escapeHtml(f.fault)}">Try</button>`,
    ]));
    linkParts(host, api);
    host.querySelectorAll('[data-inject]').forEach((b) => b.addEventListener('click', () => api.injectFaultAndView(Number(b.dataset.inject), b.dataset.fault)));
  }, waits(state, net, 14, 'This solves the circuit twice for every part, once with it open and once with it shorted. Press Run to start.'));
}
