/** Waveform: what the receivers of a net see, with the driver from its IBIS file and the tracks from the board. */

import { readFigure, sayFigure } from './assumptions.js';
import { badge, card, drawPlot, emptyCard, escapeHtml, facts, field, figure, getSchematicNets, option, seeded, select, table, verdict, VIAS, wire } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const LEVEL = { good: 'Pass', risky: 'Warning', bad: 'Fail', open: 'Undetermined' };
const CORNER = { typical: 'Typical', slow: 'Slow', fast: 'Fast' };
const DRIVE = { two_edges: 'Recorded edges on two loads', one_edge: 'Recorded edges on one load', ramp: 'Rise time only', none: 'Does not drive' };
const volts = (v) => (v < 0.005 ? '0 V' : formatEngUnit(v, 'V', 2));
const fileName = (path) => path.split(/[\\/]/).pop();

export async function renderWaveform(root, state, api, { title, net, seed, onStart, onAnswer }) {
  if (!api.hasBoard()) {
    root.innerHTML = emptyCard(title, 'This works from the layout. Save a board with tracks next to the schematic, and it is read by itself.');
    return;
  }
  const project = state.projectPath || state.projectTitle;
  if (state.waveform?.of !== project) state.waveform = { of: project, net: null, series: null };
  const mine = state.waveform;
  if (net && net !== mine.net) Object.assign(mine, { net, series: null });
  const names = getSchematicNets(state).map((n) => n.name);
  root.innerHTML = card(title,
    field('Net', select('wf-net', option('', 'First clock on the board', !mine.net) + names.map((n) => option(n, n, n === mine.net)).join('')))
    + field('Driver', select('wf-driver', option('', 'By its pins', true)))
    + field('IBIS file of the driver', '<span class="file-pick"><button type="button" class="btn-ghost btn-small" id="wf-file" title="File from the maker of the chip (.ibs) with the behaviour of its pins">Add File…</button><button type="button" class="btn-ghost btn-small hidden" id="wf-file-off" aria-label="Remove the IBIS file">Remove</button></span>')
    + field('Pin setting', select('wf-model', option('', 'Only one', true)))
    + field('Frequency', '<input id="wf-hertz" class="eng-input" title="Clear for single edges, each until it has settled" />')
    + field('Vias', select('wf-vias', VIAS)),
    `<div class="inst-verdict" id="wf-verdict"></div>
     <div class="inst-actions" id="wf-tried"></div>
     <div class="inst-facts" id="wf-facts"></div>
     <div id="wf-fix"></div>
     ${figure('wf-wave', 'At the receiver with the least margin, in three corners')}
     <div id="wf-receivers"></div>
     <div class="inst-notes" id="wf-notes"></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const again = () => root.querySelector('.inst-form').requestSubmit();
  let shown = null;
  /** Say something about the net or the part and evaluate again. */
  const say = async (about, figures) => {
    mine.net = shown.net;
    await api.given.say(about, figures);
    again();
  };

  $('wf-net').addEventListener('change', () => { Object.assign(mine, { net: $('wf-net').value || null, series: null, in3d: false }); again(); });
  $('wf-vias').addEventListener('change', () => { mine.in3d = $('wf-vias').value === '3d'; again(); });
  // Another driver has settings of its own.
  $('wf-driver').addEventListener('change', () => shown && say({ net: shown.net }, { driven_by: $('wf-driver').value || null, driver_model: null }));
  $('wf-model').addEventListener('change', () => shown && say({ net: shown.net }, { driver_model: $('wf-model').value || null }));
  $('wf-hertz').addEventListener('change', () => {
    const v = readFigure('hertz', $('wf-hertz').value);
    $('wf-hertz').setAttribute('aria-invalid', String(v === undefined));
    if (v !== undefined && shown) say({ net: shown.net }, { hertz: v });
  });
  const pick = async (part) => {
    try {
      const file = await api.pickIbisFile();
      if (file && root.contains($('wf-file'))) await say({ part }, { ibis_file: file });
    } catch (err) {
      api.warn(String(err));
    }
  };
  $('wf-file').addEventListener('click', () => shown && pick(shown.driver.part));
  $('wf-file-off').addEventListener('click', () => shown && say({ part: shown.driver.part }, { ibis_file: null }));

  const paint = (r) => {
    shown = r;
    mine.net = r.net;
    $('wf-net').value = r.net;
    mine.in3d = r.windows.length > 0;
    $('wf-vias').value = mine.in3d ? '3d' : '';
    const lost = Math.max(...r.windows.map((w) => w.loss_db?.[1] ?? -1));
    const { driver } = r;
    const said = api.given.get({ net: r.net }, 'driven_by');
    $('wf-driver').innerHTML = option('', said ? 'By its pins' : `${driver.part}?`, !said) + r.drivers.map((p) => option(p, p, p === said)).join('');
    const stored = api.given.get({ part: driver.part }, 'ibis_file');
    $('wf-file').textContent = stored ? fileName(stored) : 'Add File…';
    $('wf-file-off').classList.toggle('hidden', !stored);
    const model = api.given.get({ net: r.net }, 'driver_model');
    $('wf-model').innerHTML = driver.choices.length
      ? option('', driver.is_unchosen ? 'Not selected' : 'First of the file', !model) + driver.choices.map(([name, about]) => option(name, about || name, name === model)).join('')
      : option('', driver.model ?? 'No file', true);
    $('wf-model').disabled = !driver.choices.length;
    const hertz = api.given.get({ net: r.net }, 'hertz');
    $('wf-hertz').value = hertz == null ? '' : sayFigure('hertz', hertz);
    $('wf-hertz').placeholder = 'Edges';
    $('wf-hertz').setAttribute('aria-invalid', 'false');

    const problem = driver.problem ? `${driver.problem}.` : '';
    $('wf-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [problem, r.because, r.todo].filter(Boolean).join(' '));
    $('wf-tried').innerHTML = r.series_ohm == null ? '' : `<span class="inst-note">With ${formatEngUnit(r.series_ohm, 'Ω', 3)} in series next to ${escapeHtml(driver.part)}</span><button type="button" class="btn-ghost btn-small" data-back>Clear</button>`;
    root.querySelector('[data-back]')?.addEventListener('click', () => { mine.series = null; again(); });
    const [up, down] = r.driver_ohm.map((z) => (z == null ? '—' : formatEngUnit(z, 'Ω', 2)));
    $('wf-facts').innerHTML = facts([
      ['Driver', `${driver.part} pin ${driver.pin}${driver.file ? '' : '?'}`],
      ['Supply', formatEngUnit(r.supply_v, 'V', 3)],
      ['Pulls up, down', `${up}, ${down}`],
      ['Rise time, 20 to 80 %', formatEngUnit(r.rise_ns * 1e-9, 's', 2)],
      ['Model', driver.model ? DRIVE[r.drive] : 'Assumed'],
      ...(r.file_error == null ? [] : [['Against its file', `Within ${Math.max(0.1, r.file_error * 100).toFixed(1)} %`]]),
      ...(lost < 0 ? [] : [['Lost in a via at 10 GHz', `Up to ${lost.toFixed(1)} dB`]]),
    ]);
    $('wf-fix').innerHTML = r.fix ? table(['Change', 'Above the supply', '', ''], [[
      `<span class="t-ink">${escapeHtml(r.fix.text)}</span>`,
      `${volts(r.receivers[r.worst].over_v)} → <span class="t-ink">${volts(r.fix.over_v)}</span>`,
      badge(TONE[r.fix.verdict], LEVEL[r.fix.verdict]),
      '<button type="button" class="btn-ghost btn-small" data-try title="Evaluates it here only. The part has to be added in KiCad">Try</button>',
    ]]) : '';
    root.querySelector('[data-try]')?.addEventListener('click', () => { Object.assign(mine, { net: r.net, series: r.fix.ohm }); again(); });

    const worst = r.receivers[r.worst];
    drawPlot('wf-wave', {
      series: r.traces.map((t, i) => ({ name: CORNER[t.corner], color: i, dashed: i > 0, xs: t.points.map((p) => p[0] * 1e-9), ys: t.points.map((p) => p[1]) })),
      levels: worst.thresholds.map((y, i) => ({ y, label: i ? 'High' : 'Low' })),
      xUnit: 's', yUnit: 'V',
    });
    $('wf-receivers').innerHTML = table(['Receiver', 'Model', 'Above, below supply', 'Returns by', 'Delay', '', ''], r.receivers.map((x, i) => [
      `<span class="mono t-ink">${escapeHtml(`${x.at.part}.${x.at.pin}`)}</span>`,
      x.at.problem ? escapeHtml(x.at.problem) : escapeHtml(x.at.model ?? 'Assumed'),
      `${volts(x.over_v)}, ${volts(x.under_v)}`, volts(x.back_v), formatEngUnit(x.delay_ns * 1e-9, 's', 3),
      badge(TONE[x.verdict], LEVEL[x.verdict]),
      `<button type="button" class="btn-ghost btn-small" data-ibis="${i}">${x.at.file ? 'Change File…' : 'Add File…'}</button>`,
    ]));
    root.querySelectorAll('[data-ibis]').forEach((b) => b.addEventListener('click', () => pick(r.receivers[b.dataset.ibis].at.part)));
    $('wf-notes').innerHTML = r.notes.map((t) => `<p>${escapeHtml(t)}.</p>`).join('');
  };

  await wire(root, seeded({ seed: mine.series == null ? seed : null, onStart, onAnswer }, () => api.judgeWaveform({ net: mine.net, seriesOhm: mine.series, in3d: Boolean(mine.in3d) })), paint);
}
