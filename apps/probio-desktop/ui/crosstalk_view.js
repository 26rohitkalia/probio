/** Crosstalk: how far neighbouring tracks move a net, which one is to blame, and what would stop it. */

import {
  badge, card, drawPlot, emptyCard, escapeHtml, facts, field, figure, getSchematicNets, option, parseEngNumber, select, table, verdict, wire,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const LEVEL = { good: 'Good', risky: 'Close', bad: 'Too much', open: '' };
const volts = (v) => formatEngUnit(Math.abs(v), 'V', 2);
const mm = (v) => `${+v.toFixed(2)} mm`;
/** What the user can say: input, key in the question, unit, what it is without a word. */
const FIGURES = [['xt-limit', 'limitV', 'V', '400 mV?'], ['xt-edge', 'edgeS', 's', '1 ns?'], ['xt-swing', 'swingV', 'V', '3.3 V?']];

export async function renderCrosstalk(root, state, api, { title, net }) {
  if (!api.hasBoard()) {
    root.innerHTML = emptyCard(title, 'This works from the layout. Save a board with tracks next to the schematic, and it is read by itself.');
    return;
  }
  // What the user said stays until another project is opened. What a net may take is its own.
  const project = state.projectPath || state.projectTitle;
  if (state.crosstalk?.of !== project) state.crosstalk = { of: project, net: null, limits: {}, given: {}, tried: [] };
  const mine = state.crosstalk;
  if (net) mine.net = net;
  const names = getSchematicNets(state).map((n) => n.name);
  root.innerHTML = card(title,
    field('Net', select('xt-net', option('', 'The worst on the board', !mine.net) + names.map((n) => option(n, n, n === mine.net)).join('')))
    + field('May take', '<input id="xt-limit" class="eng-input" title="How far it may be moved. Clear it to go back to 400 mV, what a logic input has to spare" />')
    + field('Neighbour rise time', '<input id="xt-edge" class="eng-input" title="Rise time of neighbours that no run shows" />')
    + field('Neighbour swing', '<input id="xt-swing" class="eng-input" title="Swing of neighbours that no run shows" />'),
    `<div class="inst-verdict" id="xt-verdict"></div>
     <div class="inst-actions" id="xt-tried"></div>
     <div class="inst-facts" id="xt-facts"></div>
     <div class="inst-actions" id="xt-show"></div>
     <div id="xt-fixes"></div>
     <div id="xt-beside"></div>
     ${figure('xt-wave', 'At the ends of both, for one edge of the worst neighbour')}
     <div id="xt-others"></div>
     <div class="inst-notes" id="xt-notes"></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const again = () => root.querySelector('.inst-form').requestSubmit();
  let shown = mine.net;
  const go = (name) => { mine.net = name || null; mine.tried = []; again(); };

  $('xt-net').addEventListener('change', () => go($('xt-net').value));
  for (const [id, key] of FIGURES) {
    const input = $(id);
    input.addEventListener('focus', () => input.select());
    input.addEventListener('change', () => {
      const text = input.value.trim();
      const v = text ? parseEngNumber(text, NaN) : null;
      const isWrong = v !== null && !(v > 0);
      input.setAttribute('aria-invalid', String(isWrong));
      if (isWrong) return;
      const kept = key === 'limitV' ? mine.limits : mine.given;
      const name = key === 'limitV' ? shown : key;
      if (v === null) delete kept[name]; else kept[name] = v;
      // A limit belongs to the net it was typed for, so that net stays.
      if (key === 'limitV') mine.net = shown;
      again();
    });
  }

  const views = (r) => ({
    title: `Crosstalk into ${r.net}`,
    span: 30,
    ends: ['Little shared', 'Most'],
    note: 'Where it shares its field with others.',
    options: [{ map: r.map, at: r.neighbours[0].at, layer: r.neighbours[0].layer, label: 'As it is', value: volts(r.volts) }],
  });

  const paint = (r) => {
    shown = r.net;
    const worst = r.neighbours[0];
    for (const [id, key, unit, hint] of FIGURES) {
      const v = key === 'limitV' ? mine.limits[r.net] : mine.given[key];
      $(id).value = v == null ? '' : formatEngUnit(v, unit, 3);
      $(id).placeholder = hint;
      $(id).setAttribute('aria-invalid', 'false');
    }
    $('xt-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    $('xt-tried').innerHTML = r.tried.length ? `<span class="inst-note">Trying: ${escapeHtml(r.tried.join('. '))}</span><button type="button" class="btn-ghost btn-small" data-back>Back to the board as it is</button>` : '';
    root.querySelector('[data-back]')?.addEventListener('click', () => { mine.tried = []; again(); });
    $('xt-facts').innerHTML = worst ? facts([
      ['Disturbed', r.net],
      ['By all at once', volts(r.volts)],
      ['May take', volts(r.limit_v)],
      ['Held by', r.held_ohm >= 1e7 ? 'Nothing known' : `${r.held_by}, ${formatEngUnit(r.held_ohm, 'Ω', 2)}`],
    ]) : '';
    $('xt-show').innerHTML = worst && r.map ? '<button type="button" class="btn-ghost" data-show>Show on Board</button>' : '';
    root.querySelector('[data-show]')?.addEventListener('click', () => api.showLoop(views(r), 0));

    $('xt-fixes').innerHTML = r.fixes.length ? table(['Change', 'Moves it by', '', ''], r.fixes.map((f, i) => [
      `<span class="t-ink">${escapeHtml(f.text)}</span>`,
      `${volts(r.volts)} → <span class="t-ink">${volts(f.volts)}</span>`,
      badge(TONE[f.verdict], LEVEL[f.verdict]),
      `<button type="button" class="btn-ghost btn-small" data-try="${i}">Try it</button>`,
    ])) : '';
    root.querySelectorAll('[data-try]').forEach((b) => b.addEventListener('click', () => {
      mine.net = r.net;
      mine.tried.push(r.fixes[b.dataset.try].change);
      again();
    }));

    const guess = (n, what, text) => (n.assumed.includes(what) ? `${text}?` : text);
    $('xt-beside').innerHTML = worst ? table(['Neighbour', 'Moves it by', 'Together', 'Gap', 'Swing', 'Rise time', ''], r.neighbours.map((n, i) => [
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
      `<button type="button" class="btn-ghost btn-small" data-net="${escapeHtml(o.net)}">Look at it</button>`,
    ])) : '';
    root.querySelectorAll('[data-net]').forEach((b) => b.addEventListener('click', () => { $('xt-net').value = b.dataset.net; go(b.dataset.net); }));
    $('xt-notes').innerHTML = [...r.notes, r.neighbours.some((n) => n.assumed.length) && 'A figure with a question mark is assumed.']
      .filter(Boolean).map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  };

  await wire(root, () => api.judgeCrosstalk({
    net: mine.net, limitV: mine.limits[mine.net] ?? null, edgeS: mine.given.edgeS ?? null, swingV: mine.given.swingV ?? null, tried: mine.tried,
  }), paint);
}
