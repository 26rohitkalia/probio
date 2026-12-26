/** Use a part of a model library: which part, which pin is which, and whether ngspice can simulate it. */

import { escapeHtml, option } from './instrument_kit.js';

const ROLES = [
  ['D', 'DRAIN'], ['G', 'GATE'], ['S', 'SOURCE'],
  ['C', 'COL', 'COLL', 'COLLECTOR'], ['B', 'BASE'], ['E', 'EMIT', 'EMITTER'],
  ['A', 'ANODE'], ['K', 'CATHODE', 'KATHODE'],
  ['+', 'IN+', 'INP', '+IN', 'NONINV', 'VIP', 'VINP'], ['-', 'IN-', 'INN', '-IN', 'INV', 'VIM', 'VINN'],
  ['OUT', 'VO', 'VOUT', 'O', 'OUTPUT'], ['IN', 'VIN', 'VI', 'INPUT'],
  ['V+', 'VCC', 'VDD', 'VS+', 'VP', 'DPWR', '+VS', 'VS'], ['V-', 'VEE', 'VSS', 'VS-', 'VN', 'GND', 'DGND', '-VS', 'AGND', 'PGND'],
  ['EN', 'ENABLE', 'ON', 'CE'], ['FB', 'VFB', 'FEEDBACK'], ['SW', 'LX', 'PH', 'PHASE'], ['BST', 'BOOT', 'VBST'], ['ADJ', 'VADJ'], ['REF', 'VREF'],
];
/** `~{OE}` of KiCad and `OEBAR` of a library are the same pin. */
const bare = (name) => String(name ?? '').toUpperCase().replace(/~\{(.*?)\}/g, '$1BAR').replace(/_?BAR$/, '!').replace(/[^A-Z0-9+\-!]/g, '');
const roleOf = (name) => ROLES.findIndex((r) => r.includes(name));

/**
 * The pin of the symbol for each pin of the model, and how it was found: `name`, `function`, `number` or null.
 * A pin is never paired by its place alone, for the makers of models number them their own way.
 */
export function matchPins(modelPins, symbolPins) {
  const free = new Set(symbolPins);
  const out = modelPins.map((name) => ({ name, pin: null, by: null }));
  const pair = (by, fits) => {
    for (const row of out) {
      if (row.pin) continue;
      const found = [...free].filter((p) => fits(bare(row.name), p));
      // Two candidates are as good as none, unless they are one pin drawn twice.
      if (!found.length || new Set(found.map((p) => p.net ?? p.number)).size > 1) continue;
      Object.assign(row, { pin: found[0], by });
      found.forEach((p) => free.delete(p));
    }
  };
  pair('name', (m, p) => m && m === bare(p.name));
  pair('function', (m, p) => roleOf(m) >= 0 && roleOf(m) === roleOf(bare(p.name)));
  return out;
}

/** `Sim.Pins` as KiCad writes it: pin of the symbol, then pin of the model. */
export function simPins(rows, symbolPins) {
  const used = new Map(rows.filter((r) => r.pin).map((r) => [r.pin.number, r.name]));
  return symbolPins.map((p) => `${p.number}=${used.get(p.number) ?? '~'}`).join(' ');
}

/** What speaks against an assignment, or ''. */
export function pinProblem(rows, required) {
  const open = rows.slice(0, required).filter((r) => !r.pin).map((r) => r.name);
  if (open.length) return `Assign ${open.length === 1 ? 'pin' : 'pins'} ${open.join(', ')} of the model.`;
  const wrong = rows.find((r) => {
    const [a, b] = [roleOf(bare(r.name)), r.pin ? roleOf(bare(r.pin.name)) : -1];
    return a >= 0 && b >= 0 && a !== b;
  });
  return wrong ? `${wrong.name} of the model is on ${wrong.pin.name} (pin ${wrong.pin.number}) of the symbol. Check the assignment.` : '';
}

const HOW = { name: 'Same name', function: 'Same function', user: 'Set by you' };

/**
 * The dialog. `api` has `openModal`, `closeModal`, `check(name)` and `use({ comp, part, pins, library })`; `parts`
 * are the symbols, each with its pins.
 */
export function openLibrary(library, parts, selected, api) {
  const first = parts.find((c) => c.id === selected?.id) ?? parts[0];
  const wanted = first && library.parts.findIndex((p) => p.name.toUpperCase() === first.value.trim().toUpperCase());
  const pinsOf = (p) => [...p.pins, ...p.optional];
  api.openModal('pinmap', 'Model Library', `
    <div class="t-sm t-soft"><span class="mono">${escapeHtml(library.file)}</span>, ${library.parts.length} ${library.parts.length === 1 ? 'model' : 'models'}</div>
    <div class="funcgen-grid">
      <div class="funcgen-field"><label for="lib-comp">Part</label><select id="lib-comp" class="ctl-sm select-flat">${parts.map((c) => option(c.id, `${c.reference}, ${c.value}`, c === first)).join('')}</select></div>
      <div class="funcgen-field"><label for="lib-model">Model</label><select id="lib-model" class="ctl-sm select-flat">${library.parts.map((p, i) => option(i, `${p.name} (${p.kind === 'SUBCKT' ? `${p.pins.length} pins` : p.kind})`, i === Math.max(0, wanted))).join('')}</select></div>
    </div>
    <div id="lib-check" class="t-sm" role="status"></div>
    <pre id="lib-about" class="lib-about" hidden></pre>
    <div id="lib-pins" class="lib-pins"></div>
    <div id="lib-problem" class="t-sm t-warn" role="status"></div>
    ${library.in_project ? '' : '<div class="t-sm t-dim">The file is outside the project folder. Copy it into the project and import it from there, or Probio will ask for it again the next time.</div>'}
    <div class="row-end gap-8 mt-8">
      <button id="lib-cancel" class="btn-flat">Cancel</button>
      <button id="lib-use" class="btn-flat accent" disabled>Use Model</button>
    </div>`);
  const $ = (id) => document.getElementById(`lib-${id}`);
  const comp = () => parts.find((c) => c.id === Number($('comp').value));
  const model = () => library.parts[Number($('model').value)];
  let rows = [];
  let solved = null;

  const judge = () => {
    const problem = pinProblem(rows, model().pins.length);
    $('problem').textContent = problem;
    $('use').disabled = !solved || solved.problem != null || /^Assign/.test(problem);
  };
  const paint = () => {
    const symbol = comp().pins;
    $('pins').innerHTML = `<table class="data-table"><thead><tr><th>Model pin</th><th>Symbol pin</th><th>Match</th></tr></thead><tbody>${rows.map((r, i) => `<tr>
      <td class="mono">${escapeHtml(r.name)}${i >= model().pins.length ? ' <span class="t-dim">optional</span>' : ''}</td>
      <td><select class="ctl-sm select-flat" data-row="${i}" aria-label="Symbol pin for ${escapeHtml(r.name)}">${option('', 'Open', !r.pin)}${symbol.map((p) => option(p.number, `${p.number}${p.name && p.name !== '~' ? ` ${p.name}` : ''}${p.net ? ` (${p.net})` : ''}`, p === r.pin)).join('')}</select></td>
      <td class="${r.pin ? 't-soft' : i < model().pins.length ? 't-warn' : 't-dim'}">${r.pin ? HOW[r.by] : 'Not assigned'}</td></tr>`).join('')}</tbody></table>`;
    judge();
  };
  const match = () => {
    rows = matchPins(pinsOf(model()), comp().pins);
    const { about } = model();
    $('about').textContent = about;
    $('about').hidden = !about.trim() || rows.every((r) => r.pin);
    paint();
  };
  const check = async () => {
    const { name } = model();
    solved = null;
    $('check').className = 't-sm t-dim';
    $('check').textContent = 'Checking the model';
    judge();
    const found = await api.check(name).catch((err) => ({ problem: String(err), ignored: [] }));
    if (!$('check') || model().name !== name) return; // closed, or another model since
    solved = found;
    $('check').className = `t-sm ${found.problem ? 't-bad' : found.unsettled ? 't-warn' : 't-ok'}`;
    $('check').textContent = found.problem ?? [
      found.unsettled ? 'ngspice reads this model, but finds no operating point for it alone and without a supply.' : 'ngspice solves this model.',
      found.ignored.length ? `Without effect in it: ${found.ignored.join(', ').toUpperCase()}.` : '',
    ].join(' ').trim();
    judge();
  };
  $('pins').addEventListener('change', (e) => {
    const row = rows[Number(e.target.dataset.row)];
    const pin = comp().pins.find((p) => p.number === e.target.value) ?? null;
    const other = rows.find((r) => r !== row && pin && r.pin === pin);
    if (other) Object.assign(other, { pin: row.pin, by: row.pin ? 'user' : null });
    Object.assign(row, { pin, by: pin ? 'user' : null });
    paint();
    $('pins').querySelector(`[data-row="${e.target.dataset.row}"]`)?.focus();
  });
  $('comp').addEventListener('change', match);
  $('model').addEventListener('change', () => { match(); check(); });
  $('cancel').addEventListener('click', () => api.closeModal());
  $('use').addEventListener('click', () => api.use({ comp: comp(), part: model(), pins: simPins(rows, comp().pins), library: library.stored }));
  match();
  check();
}
