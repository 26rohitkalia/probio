/** Monte Carlo: how many boards miss the limits, which parts are to blame and which are worth buying tighter. */

import {
  badge, card, defaultTargetNet, describeMetric, drawPlot, escapeHtml, facts, field, figure, linkParts, metricOptions,
  netSelectOptions, number, option, partLink, readNumber, select, shareBar, table, verdict, wire, withProgress,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const LEVEL = { good: 'Good', risky: 'Close', bad: 'Too many', open: '' };
const GRADES = [0.1, 0.5, 1, 2, 5, 10, 20];
const volts = (v) => formatEngUnit(v, 'V', 4);
const percent = (fraction) => `${+(fraction * 100).toPrecision(3)} %`;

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

/** How many boards fail, for a table: a share while it is one, then one in so many. */
export function failing(p) {
  if (p >= 0.095) return `${Math.round(p * 100)} %`;
  if (p < 1e-4) return 'Next to none';
  return `1 in ${Number((1 / p).toPrecision(2)).toLocaleString('en')}`;
}

/** Distance from the average to the nearer limit, in units of 3σ. */
export function cpk({ mean, sigma, limits: { low, high } }) {
  const sides = [low == null ? Infinity : mean - low, high == null ? Infinity : high - mean];
  const nearest = Math.min(...sides) / (3 * sigma);
  return sigma > 0 && Number.isFinite(nearest) ? nearest : null;
}

export async function renderMonteCarlo(root, state, api, { title, net }) {
  const project = state.projectPath || state.projectTitle;
  if (state.triedTolerances?.of !== project) state.triedTolerances = { of: project, pct: {} };
  const tried = state.triedTolerances.pct;
  const optional = (id, title) => `<input id="${id}" class="eng-input" placeholder="From ±%" title="${title}" />`;
  root.innerHTML = card(title,
    field('Output', select('mc-net-sel', netSelectOptions(state, defaultTargetNet(state, net))))
      + field('Measure', select('mc-metric-sel', metricOptions()))
      + field('Allow ±%', number('mc-tol-pct', '10', 'How far from the nominal result still passes'))
      + field('Lowest', optional('mc-low', 'Lowest result that passes, in volts'))
      + field('Highest', optional('mc-high', 'Highest result that passes, in volts'))
      + field('Runs', select('mc-runs-sel', [40, 60, 120, 240].map((n) => option(n, n, n === 60)).join(''))),
    `<div class="inst-verdict" id="mc-verdict" data-final></div>
     <div class="inst-actions" id="mc-tried" data-final></div>
     <div class="inst-facts" id="mc-facts" data-final></div>
     <div id="mc-fixes" data-final></div>
     <div class="inst-grid-2">${figure('mc-hist', 'How the results spread')}<div data-final>${figure('mc-waves', 'Some of the runs')}</div></div>
     <figure id="mc-parts-fig" data-final><figcaption>Which parts cause the spread</figcaption><div id="mc-parts"></div></figure>
     <div class="inst-notes" id="mc-notes" data-final></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const again = () => root.querySelector('.inst-form').requestSubmit();
  const drawSpread = (samples, marks) => drawPlot('mc-hist', { series: [{ name: 'Runs', color: 0, bars: true, ...histogram(samples) }], marks, xUnit: 'V', yUnit: '' });
  const tryThese = (parts) => {
    for (const [reference, fraction] of parts) tried[reference] = +(fraction * 100).toPrecision(6);
    again();
  };

  await wire(root, ({ say, result }) => {
    const samples = [];
    const limit = (id, name) => ($(id).value.trim() ? readNumber(root, id, name) : null);
    const question = {
      net: $('mc-net-sel').value,
      measure: $('mc-metric-sel').value,
      allowPct: readNumber(root, 'mc-tol-pct', 'The allowed change', { above: 0 }),
      low: limit('mc-low', 'The lowest result'),
      high: limit('mc-high', 'The highest result'),
      runs: Number($('mc-runs-sel').value),
      tolerances: { ...tried },
    };
    return withProgress(root, 'mc-trial-progress', (p) => {
      if (Number.isFinite(p.sample)) samples.push(p.sample);
      say(`${p.completed} of ${p.total} runs done`);
      if (samples.length < 2 || !Number.isFinite(p.sample)) return;
      result.classList.remove('hidden');
      result.classList.add('partial');
      drawSpread(samples);
    }, () => api.studyYield(question, state.stopS));
  }, (r) => {
    const { low, high } = r.limits;
    $('mc-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    const others = Object.entries(tried);
    $('mc-tried').innerHTML = others.length
      ? `<span class="inst-note">Trying ${escapeHtml(others.map(([ref, pct]) => `${ref} at ${pct} %`).join(', '))}</span><button type="button" class="btn-ghost btn-small" data-back>Back to the schematic</button>` : '';
    root.querySelector('[data-back]')?.addEventListener('click', () => {
      for (const ref of Object.keys(tried)) delete tried[ref];
      again();
    });
    $('mc-facts').innerHTML = facts([
      [describeMetric(`${r.net} ${r.measure}`), volts(r.nominal)],
      ['Passes', low == null ? `Up to ${volts(high)}` : high == null ? `From ${volts(low)}` : `${volts(low)} to ${volts(high)}`],
      ['Spread, 1σ', `±${formatEngUnit(r.sigma, 'V', 3)}`],
      ['Worst case', `${volts(r.worst[0])} to ${volts(r.worst[1])}`],
      ['Cpk', cpk(r)?.toFixed(2)],
      ['Runs', String(r.runs)],
    ]);
    $('mc-fixes').innerHTML = r.fixes.length ? `<p class="inst-note">Tighter parts, and what they would give</p>${table(['Change', 'Would fail', 'Spread, 1σ', '', ''], r.fixes.map((f, i) => [
      `<span class="t-ink">${escapeHtml(f.text)}</span>`, failing(f.fails), `±${formatEngUnit(f.sigma, 'V', 3)}`, badge(TONE[f.verdict], LEVEL[f.verdict]),
      `<button type="button" class="btn-ghost btn-small" data-fix="${i}">Try it</button>`,
    ]))}` : '';
    root.querySelectorAll('[data-fix]').forEach((b) => b.addEventListener('click', () => tryThese(r.fixes[b.dataset.fix].parts)));

    drawSpread(r.samples, [low != null && { x: low, label: 'Lowest' }, high != null && { x: high, label: 'Highest' }].filter(Boolean));
    drawPlot('mc-waves', { series: r.waves.map((ys) => ({ name: '', color: 0, faint: true, xs: r.waves_x, ys })), xUnit: 's', yUnit: 'V', quiet: true });

    // Parts that do nothing are counted, not listed.
    const busy = r.blame.filter((b, i) => i < 12 && (b.share >= 0.001 || b.reference in tried));
    const grades = (b) => {
      const now = +(b.tolerance * 100).toPrecision(6);
      return [...new Set([...GRADES, now])].sort((x, y) => x - y).map((g) => option(g, `±${g} %`, g === now)).join('');
    };
    $('mc-parts-fig').classList.toggle('hidden', !r.blame.length || !r.sigma);
    $('mc-parts').innerHTML = (busy.length ? table(['Part', 'Tolerance', 'Share of the spread', '', 'Moves the result by'], busy.map((b) => [
      partLink(b.reference),
      `<select class="pill-select" data-grade="${escapeHtml(b.reference)}" aria-label="Tolerance of ${escapeHtml(b.reference)}">${grades(b)}</select>${r.assumed.includes(b.reference) ? ' <span class="inst-note">Assumed</span>' : ''}`,
      shareBar(b.share), b.share < 0.01 ? 'Under 1 %' : `${Math.round(b.share * 100)} %`, formatEngUnit(Math.abs(b.swing), 'V', 3),
    ])) : '') + (r.blame.length && r.sigma && r.explained < 0.9 ? `<p class="inst-note">${r.explained < 0.5 ? 'The result does not follow the parts smoothly, so most of the spread can’t be put down to any of them.' : `This accounts for ${percent(r.explained)} of the spread. The rest does not follow the parts smoothly.`}</p>` : '');
    root.querySelectorAll('[data-grade]').forEach((s) => s.addEventListener('change', () => tryThese([[s.dataset.grade, Number(s.value) / 100]])));
    linkParts(root, api);
    const idle = r.idle.length > 6 ? `${r.idle.slice(0, 6).join(', ')} and ${r.idle.length - 6} more` : r.idle.join(', ');
    $('mc-notes').innerHTML = [r.idle.length && `${idle}: a wider tolerance would not show in this result.`, ...r.notes]
      .filter(Boolean).map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  }, !net && (state.schematic?.components.length || 0) > 16
    ? { hint: 'Every run solves the whole circuit with parts moved inside their tolerances. Press Run to start.' } : {});
}
