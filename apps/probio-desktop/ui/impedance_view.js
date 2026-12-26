/** Track Impedance: what a net or pair is along its tracks, whether that matters, and the width it needs. */

import { readFigure } from './assumptions.js';
import { effectsButton, wireEffects } from './fix_effects.js';
import {
  badge, card, emptyCard, escapeHtml, facts, field, option, select, seeded, table, verdict, wire,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const ROWS_SHOWN = 8;

const mm = (v) => (v == null ? '—' : `${+v.toFixed(2)} mm`);
const ohms = ([low, high]) => (high - low < 1.5 ? `${Math.round(low)} Ω` : `${Math.round(low)} to ${Math.round(high)} Ω`);
/** The foil is not in the board file, so loss is a range where it matters. */
const loss = (r) => {
  if (r.loss_db == null) return '';
  const [low, high] = r.loss_range_db ?? [r.loss_db, r.loss_db];
  const digits = r.loss_db < 1 ? 2 : 1;
  const [a, b] = [low, high].map((v) => v.toFixed(digits));
  return a === b ? `${a} dB` : `${a} to ${b} dB, by roughness of the foil`;
};

/** Both halves of a pair in one name. */
export const lineName = (n) => (n.partner ? `${n.net} and ${n.partner}` : n.net);

export async function renderImpedance(root, state, api, { title, net, seed, onStart, onAnswer }) {
  if (!api.hasBoard()) {
    root.innerHTML = emptyCard(title, 'This works from the layout. Save a board with tracks next to the schematic, and it is read by itself.');
    return;
  }
  const project = state.projectPath || state.projectTitle;
  if (state.impedance?.of !== project) state.impedance = { of: project, net: null };
  const mine = state.impedance;
  if (net) mine.net = net;
  root.innerHTML = card(title,
    field('Net', select('li-net', option('', 'The most demanding', true)))
    + field('Target', '<input id="li-target" class="eng-input" title="Target impedance. Clear for the default of this interface" />')
    + field('Rise time', '<input id="li-edge" class="eng-input" title="Rise time. Clear for the value of the last run, or 1 ns" />'),
    `<div class="inst-verdict" id="li-verdict"></div>
     <div class="inst-facts" id="li-facts"></div>
     <div class="inst-actions" id="li-show"></div>
     <div id="li-fixes"></div>
     <div id="li-sections"></div>
     <div class="inst-notes" id="li-notes"></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const again = () => root.querySelector('.inst-form').requestSubmit();
  let asked = null;

  $('li-net').addEventListener('change', () => { mine.net = $('li-net').value; again(); });
  for (const [id, key] of [['li-target', 'ohms'], ['li-edge', 'rise_seconds']]) {
    const input = $(id);
    input.addEventListener('focus', () => input.select());
    input.addEventListener('change', async () => {
      const v = readFigure(key, input.value);
      input.setAttribute('aria-invalid', String(v === undefined));
      if (v === undefined || !asked) return;
      await api.given.say({ net: asked }, { [key]: v });
      again();
    });
  }

  const views = (r) => {
    const place = (at, layer) => ({ map: r.map, at, layer });
    const first = r.sections[0];
    return {
      title: `Impedance of ${lineName(r)}`,
      span: 30,
      ends: ['Target', 'Furthest off'],
      note: 'Where it differs along the way.',
      options: [
        { ...place(first?.at ?? r.map.origin, first?.layer ?? 0), label: 'Present layout', value: r.ohm ? ohms(r.ohm) : 'No plane' },
      ],
    };
  };

  const paint = ([r, nets]) => {
    asked = r.net;
    mine.net = r.net;
    const [pairs, single] = [nets.filter((n) => n.partner), nets.filter((n) => !n.partner)];
    const group = (label, list) => (list.length ? `<optgroup label="${label}">${list.map((n) => option(n.net, `${lineName(n)} · ${Math.round(n.length_mm)} mm`, n.net === r.net || n.partner === r.net)).join('')}</optgroup>` : '');
    $('li-net').innerHTML = group('Pairs', pairs) + group('Nets', single);
    const [target, edge] = [$('li-target'), $('li-edge')];
    target.value = r.target_ohm == null ? '' : `${+r.target_ohm.toFixed(1)} Ω`;
    target.placeholder = 'Any';
    edge.value = r.is_edge_assumed ? '' : formatEngUnit(r.edge_s, 's', 2);
    edge.placeholder = `${formatEngUnit(r.edge_s, 's', 2)}?`;
    for (const i of [target, edge]) i.setAttribute('aria-invalid', 'false');

    $('li-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    $('li-facts').innerHTML = facts([
      [r.partner ? 'Between the two' : 'Impedance', r.ohm && ohms(r.ohm)],
      ['Length', mm(r.length_mm)],
      ['Delay', `${Math.round(r.picoseconds)} ps`],
      ['Critical from', mm(Math.round(r.short_mm))],
      ['Loss at its edge', loss(r)],
    ]);
    $('li-show').innerHTML = r.map ? '<button type="button" class="btn-ghost" data-show>Show on Board</button>' : '';
    root.querySelector('[data-show]')?.addEventListener('click', () => api.showLoop(views(r), 0));

    $('li-fixes').innerHTML = r.fixes.length ? table(['Change', '', ''], r.fixes.map((f, i) => [
      `<span class="t-ink">${escapeHtml(f.text)}</span>`,
      f.blocked_by ? `${escapeHtml(f.blocked_by.replace(/^./, (c) => c.toUpperCase()))} is in the way` : 'It fits',
      f.blocked_by ? '' : `<span class="fix-buttons"><button type="button" class="btn-ghost btn-small" data-try="${i}" title="Applies it in Probio only. ⌥↵ writes it to KiCad, ⌘Z reverts it">Try</button>${effectsButton(f, i)}</span>`,
    ])) : '';
    wireEffects(root, api, r.fixes);
    root.querySelectorAll('[data-try]').forEach((b) => b.addEventListener('click', async () => {
      const f = r.fixes[b.dataset.try];
      b.disabled = true;
      await api.tryWidth(f.sources, f.width, lineName(r));
      if (root.contains(b)) again();
    }));

    const rows = r.sections.slice(0, ROWS_SHOWN);
    $('li-sections').innerHTML = rows.length ? table(['Layer', 'Length', 'Width', ...(r.partner ? ['Gap'] : []), 'To the plane', 'Impedance', ''], rows.map((s, i) => [
      `<span class="mono t-ink">${escapeHtml(s.layer_name)}</span>`, mm(s.length_mm), mm(s.width), ...(r.partner ? [s.gap_mm == null ? 'Apart' : mm(s.gap_mm)] : []), s.height_mm == null ? 'None' : mm(s.height_mm),
      s.ohm == null ? badge('warn', 'No return') : `<span class="t-ink">${Math.round(s.ohm)} Ω</span>`,
      `<button type="button" class="btn-ghost btn-small" data-place="${i}">Show</button>`,
    ])) : '';
    root.querySelectorAll('[data-place]').forEach((b) => b.addEventListener('click', () => {
      const s = r.sections[b.dataset.place];
      api.showPlace(s.at, s.layer);
    }));
    $('li-notes').innerHTML = [r.sections.length > rows.length && `${r.sections.length - rows.length} shorter stretches are not listed.`, ...r.notes]
      .filter(Boolean).map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  };

  const ask = (of) => api.judgeImpedance({ net: of });
  await wire(root, seeded({ seed, onStart, onAnswer }, async () => {
    const of = mine.net || null;
    try {
      return await ask(of);
    } catch (err) {
      // A net without tracks still leaves the others to choose from.
      if (!of || of === asked) throw err;
      const [report, nets] = await ask(null);
      report.notes.unshift(`${of} can’t be evaluated: ${err}. This is ${lineName(report)} instead.`);
      return [report, nets];
    }
  }), paint);
}
