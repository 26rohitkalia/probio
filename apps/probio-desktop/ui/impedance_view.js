/** Track Impedance: what a net or pair is along its tracks, whether that matters, and the width it needs. */

import {
  badge, card, emptyCard, escapeHtml, facts, field, option, parseEngNumber, select, table, verdict, wire,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const ROWS_SHOWN = 8;

const mm = (v) => (v == null ? '—' : `${+v.toFixed(2)} mm`);
const ohms = ([low, high]) => (high - low < 1.5 ? `${Math.round(low)} Ω` : `${Math.round(low)} to ${Math.round(high)} Ω`);
/** Both halves of a pair in one name. */
export const lineName = (n) => (n.partner ? `${n.net} and ${n.partner}` : n.net);

export async function renderImpedance(root, state, api, { title, net }) {
  if (!api.hasBoard()) {
    root.innerHTML = emptyCard(title, 'This works from the layout. Save a board with tracks next to the schematic, and it is read by itself.');
    return;
  }
  // What the user said stays until another project is opened.
  const project = state.projectPath || state.projectTitle;
  if (state.impedance?.of !== project) state.impedance = { of: project, net: null, targets: {}, edges: {} };
  const mine = state.impedance;
  if (net) mine.net = net;
  root.innerHTML = card(title,
    field('Net', select('li-net', option('', 'The most demanding', true)))
    + field('Should be', '<input id="li-target" class="eng-input" title="The impedance it should have. Clear it to go back to what its kind asks for" />')
    + field('Rise time', '<input id="li-edge" class="eng-input" title="How fast its edges are. Clear it to go back to the last run, or 1 ns" />'),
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
  for (const [id, kept] of [['li-target', mine.targets], ['li-edge', mine.edges]]) {
    const input = $(id);
    input.addEventListener('focus', () => input.select());
    input.addEventListener('change', () => {
      const text = input.value.trim();
      const v = text ? parseEngNumber(text.replace(/\s*(Ω|ohms?)$/i, ''), NaN) : null;
      const isWrong = v !== null && !(v > 0);
      input.setAttribute('aria-invalid', String(isWrong));
      if (isWrong || !asked) return;
      if (v === null) delete kept[asked]; else kept[asked] = v;
      again();
    });
  }

  const views = (r) => {
    const place = (at, layer) => ({ map: r.map, at, layer });
    const first = r.sections[0];
    return {
      title: `Impedance of ${lineName(r)}`,
      span: 30,
      ends: ['As it should be', 'Furthest off'],
      note: 'Where it differs along the way.',
      options: [
        { ...place(first?.at ?? r.map.origin, first?.layer ?? 0), label: 'As it is', value: r.ohm ? ohms(r.ohm) : 'No plane' },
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
      ['Matters from', mm(Math.round(r.short_mm))],
      ['Loss at its edge', r.loss_db == null ? '' : `${r.loss_db.toFixed(r.loss_db < 1 ? 2 : 1)} dB`],
    ]);
    $('li-show').innerHTML = r.map ? '<button type="button" class="btn-ghost" data-show>Show on Board</button>' : '';
    root.querySelector('[data-show]')?.addEventListener('click', () => api.showLoop(views(r), 0));

    $('li-fixes').innerHTML = r.fixes.length ? table(['Change', '', ''], r.fixes.map((f, i) => [
      `<span class="t-ink">${escapeHtml(f.text)}</span>`,
      f.blocked_by ? `${escapeHtml(f.blocked_by.replace(/^./, (c) => c.toUpperCase()))} is in the way` : 'It fits',
      f.blocked_by ? '' : `<button type="button" class="btn-ghost btn-small" data-try="${i}" title="Tries it here. ⌥↵ writes it to KiCad, ⌘Z takes it back">Try it</button>`,
    ])) : '';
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

  const ask = (of) => api.judgeImpedance({ net: of, targetOhm: mine.targets[of] ?? null, edgeS: mine.edges[of] ?? null });
  await wire(root, async () => {
    const of = mine.net || null;
    try {
      return await ask(of);
    } catch (err) {
      // A net without tracks still leaves the others to choose from.
      if (!of || of === asked) throw err;
      const [report, nets] = await ask(null);
      report.notes.unshift(`${of} can’t be judged: ${err}. This is ${lineName(report)} instead.`);
      return [report, nets];
    }
  }, paint);
}
