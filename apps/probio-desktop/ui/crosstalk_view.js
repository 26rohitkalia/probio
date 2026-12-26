/** Crosstalk: how far neighbouring tracks move a net, which one is to blame, and what would stop it. */

import { readFigure, sayFigure } from './assumptions.js';
import { fixButtons, wireFixButtons } from './fix_list.js';
import {
  badge, card, drawPlot, emptyCard, escapeHtml, facts, field, figure, getSchematicNets, option, seeded, select, table, verdict, wire,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const LEVEL = { good: 'Pass', risky: 'Near limit', bad: 'Over limit', open: '' };
const volts = (v) => formatEngUnit(Math.abs(v), 'V', 2);
const mm = (v) => `${+v.toFixed(2)} mm`;
/** What the user can say: input, key among the assumptions, what it is without a word. */
const SHOWN = [['xt-limit', 'may_move_volts', '400 mV?'], ['xt-edge', 'neighbour_rise_seconds', '1 ns?'], ['xt-swing', 'neighbour_volts', '3.3 V?']];

export async function renderCrosstalk(root, state, api, { title, net, seed, onStart, onAnswer }) {
  if (!api.hasBoard()) {
    root.innerHTML = emptyCard(title, 'This works from the layout. Save a board with tracks next to the schematic, and it is read by itself.');
    return;
  }
  const project = state.projectPath || state.projectTitle;
  if (state.crosstalk?.of !== project) state.crosstalk = { of: project, net: null, tried: [] };
  const mine = state.crosstalk;
  // Another net than the one before starts from the board as it is. An empty one asks for the worst.
  if (net != null && (net || null) !== mine.net) Object.assign(mine, { net: net || null, tried: [] });
  const names = getSchematicNets(state).map((n) => n.name);
  root.innerHTML = card(title,
    field('Net', select('xt-net', option('', 'Most critical on the board', !mine.net) + names.map((n) => option(n, n, n === mine.net)).join('')))
    + field('Limit', '<input id="xt-limit" class="eng-input" title="Permitted disturbance. Clear for 400 mV, the noise margin of a logic input" />')
    + field('Neighbour rise time', '<input id="xt-edge" class="eng-input" title="Rise time of neighbours that no run shows" />')
    + field('Neighbour swing', '<input id="xt-swing" class="eng-input" title="Swing of neighbours that no run shows" />'),
    `<div class="inst-verdict" id="xt-verdict"></div>
     <div class="inst-actions" id="xt-tried"></div>
     <div class="inst-facts" id="xt-facts"></div>
     <div class="inst-actions" id="xt-show"></div>
     <div id="xt-fixes"></div>
     <div id="xt-beside"></div>
     ${figure('xt-wave', 'Far-end voltages of both nets for one edge of the dominant neighbour')}
     <div id="xt-others"></div>
     <div class="inst-notes" id="xt-notes"></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const again = () => root.querySelector('.inst-form').requestSubmit();
  let shown = mine.net;
  const go = (name) => { mine.net = name || null; mine.tried = []; again(); };

  $('xt-net').addEventListener('change', () => go($('xt-net').value));
  for (const [id, key] of SHOWN) {
    const input = $(id);
    input.addEventListener('focus', () => input.select());
    input.addEventListener('change', async () => {
      const v = readFigure(key, input.value);
      input.setAttribute('aria-invalid', String(v === undefined));
      if (v === undefined) return;
      // A limit belongs to the net it was typed for, so that net stays.
      const isLimit = key === 'may_move_volts';
      if (isLimit) mine.net = shown;
      await api.given.say(isLimit ? { net: shown } : {}, { [key]: v });
      again();
    });
  }

  const views = (r) => ({
    title: `Crosstalk into ${r.net}`,
    span: 30,
    ends: ['Little shared', 'Most'],
    note: 'Where it shares its field with others.',
    options: [{ map: r.map, at: r.neighbours[0].at, layer: r.neighbours[0].layer, label: 'Present layout', value: volts(r.volts) }],
  });

  const paint = (r) => {
    shown = r.net;
    const worst = r.neighbours[0];
    for (const [id, key, hint] of SHOWN) {
      const v = api.given.get(key === 'may_move_volts' ? { net: r.net } : {}, key);
      $(id).value = v == null ? '' : sayFigure(key, v);
      $(id).placeholder = hint;
      $(id).setAttribute('aria-invalid', 'false');
    }
    $('xt-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    $('xt-tried').innerHTML = r.tried.length ? `<span class="inst-note">With: ${escapeHtml(r.tried.join('. '))}</span><button type="button" class="btn-ghost btn-small" data-back>Clear</button>` : '';
    root.querySelector('[data-back]')?.addEventListener('click', () => { mine.tried = []; again(); });
    $('xt-facts').innerHTML = worst ? facts([
      ['Disturbed', r.net],
      ['All neighbours', volts(r.volts)],
      ['Limit', volts(r.limit_v)],
      ['Driver or load', r.held_ohm >= 1e7 ? 'Nothing known' : `${r.held_by}, ${formatEngUnit(r.held_ohm, 'Ω', 2)}`],
    ]) : '';
    $('xt-show').innerHTML = worst && r.map ? '<button type="button" class="btn-ghost" data-show>Show on Board</button>' : '';
    root.querySelector('[data-show]')?.addEventListener('click', () => api.showLoop(views(r), 0));

    const offered = r.fixes.map((f) => ({ kind: 'xtalk', from: 'Crosstalk', area: 'crosstalk', change: f.change, proposal: f.proposal, net: r.net, text: f.text, was: volts(r.volts), will: volts(f.volts) }));
    $('xt-fixes').innerHTML = r.fixes.length ? table(['Change', 'Coupling', '', ''], r.fixes.map((f, i) => [
      `<span class="t-ink">${escapeHtml(f.text)}</span>`,
      `${volts(r.volts)} → <span class="t-ink">${volts(f.volts)}</span>`,
      badge(TONE[f.verdict], LEVEL[f.verdict]),
      fixButtons(api, offered[i], i, `<button type="button" class="btn-ghost btn-small" data-try="${i}">Try</button>`),
    ])) : '';
    wireFixButtons($('xt-fixes'), api, offered);
    root.querySelectorAll('[data-try]').forEach((b) => b.addEventListener('click', () => {
      mine.net = r.net;
      mine.tried.push(r.fixes[b.dataset.try].change);
      again();
    }));

    const guess = (n, what, text) => (n.assumed.includes(what) ? `${text}?` : text);
    $('xt-beside').innerHTML = worst ? table(['Neighbour', 'Coupling', 'Together', 'Gap', 'Swing', 'Rise time', ''], r.neighbours.map((n, i) => [
      `<span class="mono t-ink">${escapeHtml(n.net)}</span>`, `${n.volts < 0 ? '−' : ''}${volts(n.volts)}`, mm(n.beside_mm), mm(n.gap_mm),
      guess(n, 'swing', formatEngUnit(n.swing_v, 'V', 2)), guess(n, 'edge', formatEngUnit(n.edge_s, 's', 2)),
      `<button type="button" class="btn-ghost btn-small" data-place="${i}">Show</button>`,
    ])) : '';
    root.querySelectorAll('[data-place]').forEach((b) => b.addEventListener('click', () => {
      const n = r.neighbours[b.dataset.place];
      api.showPlace(n.at, n.layer);
    }));

    $('xt-wave-fig').classList.toggle('hidden', !worst);
    if (worst) {
      const xs = r.wave.map((p) => p[0]);
      drawPlot('xt-wave', {
        series: [{ name: r.net, color: 0, xs, ys: r.wave.map((p) => p[2]) }, { name: worst.net, dashed: true, xs, ys: r.wave.map((p) => p[1]) }],
        xUnit: 's', yUnit: 'V',
      });
    }
    const others = r.others.filter((o) => o.net !== r.net);
    $('xt-others').innerHTML = others.length ? table(['Others on the board', 'Mostly by', 'Moved by', '', ''], others.map((o) => [
      `<span class="mono t-ink">${escapeHtml(o.net)}</span>`, `<span class="mono">${escapeHtml(o.by)}</span>`, volts(o.volts), badge(TONE[o.verdict], LEVEL[o.verdict]),
      `<button type="button" class="btn-ghost btn-small" data-net="${escapeHtml(o.net)}">Show</button>`,
    ])) : '';
    root.querySelectorAll('[data-net]').forEach((b) => b.addEventListener('click', () => { $('xt-net').value = b.dataset.net; go(b.dataset.net); }));
    $('xt-notes').innerHTML = [...r.notes, r.neighbours.some((n) => n.assumed.length) && 'A figure with a question mark is assumed.']
      .filter(Boolean).map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  };

  await wire(root, seeded({ seed: mine.tried.length ? null : seed, onStart, onAnswer }, () => api.judgeCrosstalk({ net: mine.net, tried: mine.tried })), paint);
}
