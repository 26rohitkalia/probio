/** Assumptions: everything the user told the tools that no KiCad file says, in one place. */

import { FIGURES, readFigure, sayFigure } from './assumptions.js';
import { instrumentName } from './instrument_catalog.js';
import { badge, escapeHtml, getSchematicNets, option, parseEngNumber, select, table } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const same = (a, b) => (a.net ?? null) === (b.net ?? null) && (a.part ?? null) === (b.part ?? null);
const ofKind = (kind) => Object.keys(FIGURES).filter((k) => FIGURES[k].of === kind);

export async function renderAssumptions(root, state, api, { title, net, part }) {
  const { given } = api;
  const loads = async () => { await given.load(); return api.chipLoads(); };
  let draws = await loads();
  /** Rows that were added and have no value yet. */
  let open = net || part ? [{ net: net ?? null, part: part ?? null, key: null }] : [];
  root.innerHTML = `
    <div class="inst-card">
      <h3><span>${title}</span></h3>
      <p class="inst-note">${state.projectPath ? 'Facts that no KiCad file contains. Every tool uses them in place of an assumption. Stored in probio.toml beside the project.' : 'Facts that no KiCad file contains. Every tool uses them in place of an assumption. Kept until another circuit is opened.'}</p>
      <div id="as-board"></div>
      <div id="as-rows"></div>
      <div class="inst-actions" id="as-add"></div>
      <div id="as-loads"></div>
      <div class="inst-notes" id="as-notes"></div>
    </div>`;
  const $ = (id) => root.querySelector(`#${id}`);

  const used = (key) => FIGURES[key].used.map((k) => `<button type="button" class="link-btn" data-tool="${k}">${instrumentName(k)}</button>`).join(', ');
  const input = (key, about, v) => {
    const f = FIGURES[key];
    const whose = about.net ?? about.part ?? 'the board';
    const attrs = `data-key="${key}"${about.net ? ` data-net="${escapeHtml(about.net)}"` : ''}${about.part ? ` data-part="${escapeHtml(about.part)}"` : ''} aria-label="${f.name} of ${escapeHtml(whose)}"`;
    if (f.choices) {
      const usual = f.usual != null ? `${f.choices.find(([c]) => c === f.usual)[1]}?` : 'Not said';
      return `<select class="pill-select" ${attrs}>${option('', usual, v == null)}${f.choices.map(([c, name]) => option(c, name, c === v)).join('')}</select>`;
    }
    if (f.file) return `<button type="button" class="btn-ghost btn-small" data-file ${attrs}>${v == null ? 'Choose File…' : escapeHtml(v.split(/[\\/]/).pop())}</button>${v == null ? '' : ` <button type="button" class="btn-ghost btn-small" data-forget ${attrs}>Remove</button>`}`;
    if (f.words) return `<input ${attrs} value="${escapeHtml(v ?? '')}" title="Clear it to forget it" />`;
    return `<input class="eng-input" ${attrs} value="${v == null ? '' : sayFigure(key, v)}" placeholder="${f.usual != null ? `${sayFigure(key, f.usual)}?` : 'Value'}" title="Clear it to forget it" />`;
  };
  const aboutOf = ({ dataset: d }) => (d.net ? { net: d.net } : d.part ? { part: d.part } : {});

  const paint = () => {
    $('as-board').innerHTML = table(['The board', '', 'Used by'], ofKind('board').map((k) => [`<span class="t-ink">${FIGURES[k].name}</span>`, input(k, {}, given.get({}, k)), used(k)]));

    const nets = new Set((state.schematic?.nets ?? []).map((n) => n.name));
    const parts = new Set((state.schematic?.components ?? []).map((c) => c.part ?? c.reference));
    const rows = [];
    const said = given.rows().filter((r) => r.net || r.part).map((r) => ({ net: r.net ?? null, part: r.net ? null : r.part, r }));
    for (const a of [...said, ...open.filter((o) => !said.some((s) => same(s, o)))]) {
      const keys = [...Object.keys(FIGURES).filter((k) => a.r && k in a.r), ...open.filter((o) => same(o, a) && o.key && !(a.r && o.key in a.r)).map((o) => o.key)];
      const isThere = a.net ? nets.has(a.net) : parts.has(a.part);
      const isWaiting = open.some((o) => same(o, a) && !o.key);
      const left = ofKind(a.net ? 'net' : 'part').filter((k) => !keys.includes(k));
      const attrs = a.net ? `data-net="${escapeHtml(a.net)}"` : `data-part="${escapeHtml(a.part)}"`;
      const who = `<span class="mono t-ink">${escapeHtml(a.net ?? a.part)}</span>`;
      const note = !isThere ? badge('warn', 'Not on the schematic') : a.r ? `<input class="eng-input as-note" data-key="note" ${attrs} value="${escapeHtml(a.r.note ?? '')}" placeholder="Where from?" title="${escapeHtml(a.r.note ?? 'Where this is from, such as a datasheet and its page')}" aria-label="Note on ${escapeHtml(a.net ?? a.part)}" />` : '';
      keys.forEach((k, i) => rows.push([i ? '' : who, FIGURES[k].name, input(k, a, a.r?.[k] ?? null), used(k), i ? '' : note]));
      if (isWaiting && left.length) rows.push([keys.length ? '' : who, `<select class="pill-select" data-more ${attrs} aria-label="Property of ${escapeHtml(a.net ?? a.part)}">${option('', 'Property', true)}${left.map((k) => option(k, FIGURES[k].name)).join('')}</select>`, '', '', '']);
    }
    $('as-rows').innerHTML = rows.length ? table(['Nets and parts', '', '', 'Used by', 'Note'], rows) : '<p class="inst-note">Nothing is said about a net or a part yet. What you type into a tool shows up here, or start below.</p>';

    // Those that have all there is to say are left out.
    const free = (list, kind) => list.filter((n) => { const r = said.find((x) => x[kind] === n)?.r; return !r || ofKind(kind).some((k) => !(k in r)); });
    const sorted = (list) => [...list].sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
    const group = (label, kind, list) => (list.length ? `<optgroup label="${label}">${list.map((n) => `<option value="${kind}:${escapeHtml(n)}">${escapeHtml(n)}</option>`).join('')}</optgroup>` : '');
    $('as-add').innerHTML = select('as-new', option('', 'Add an assumption for a net or part…', true)
      + group('Nets', 'net', free(getSchematicNets(state).map((n) => n.name), 'net')) + group('Parts', 'part', free(sorted(parts).filter((p) => !p.startsWith('#')), 'part')));

    $('as-loads').innerHTML = draws.length ? table(['Chips draw', 'From', '', 'Used by'], draws.map((l, i) => [
      `<span class="mono t-ink">${escapeHtml(l.part)}</span>`, `<span class="mono">${escapeHtml(l.net)}</span>`,
      `<input class="eng-input" data-load="${i}" value="${formatEngUnit(l.amps, 'A', 3)}" title="Clear it to forget it" aria-label="What ${escapeHtml(l.part)} draws from ${escapeHtml(l.net)}" />`, 'Every run',
    ])) : '';
    $('as-notes').innerHTML = [...given.faults(), 'A value with a question mark is the default.'].map((t) => `<p>${escapeHtml(t)}</p>`).join('');
    bind();
  };

  const focusOn = (about, key) => [...root.querySelectorAll('[data-key], [data-more]')].find((e) => (e.dataset.net ?? null) === (about.net ?? null) && (e.dataset.part ?? null) === (about.part ?? null) && (key ? e.dataset.key === key : 'more' in e.dataset))?.focus();

  const say = async (about, key, v) => {
    await given.say(about, { [key]: v });
    open = open.filter((o) => o.key !== key || !same(o, about));
    if (root.isConnected) paint();
  };

  const bind = () => {
    root.querySelectorAll('input.eng-input').forEach((i) => i.addEventListener('focus', () => i.select()));
    root.querySelectorAll('[data-file]').forEach((e) => e.addEventListener('click', async () => {
      try {
        const file = await api[FIGURES[e.dataset.key].file]();
        if (file) say(aboutOf(e), e.dataset.key, file);
      } catch (err) {
        api.warn(String(err));
      }
    }));
    root.querySelectorAll('[data-forget]').forEach((e) => e.addEventListener('click', () => say(aboutOf(e), e.dataset.key, null)));
    root.querySelectorAll('input[data-key], select[data-key]').forEach((e) => e.addEventListener('change', () => {
      const { key } = e.dataset;
      if (key === 'note' || FIGURES[key].words) { say(aboutOf(e), key, e.value.trim() || null); return; }
      const v = FIGURES[key].choices ? FIGURES[key].choices.find(([c]) => String(c) === e.value)?.[0] ?? null : readFigure(key, e.value);
      e.setAttribute('aria-invalid', String(v === undefined));
      if (v !== undefined) say(aboutOf(e), key, v);
    }));
    root.querySelectorAll('[data-more]').forEach((e) => e.addEventListener('change', () => {
      const about = { net: null, part: null, ...aboutOf(e) };
      open = open.filter((o) => o.key || !same(o, about));
      open.push({ ...about, key: e.value });
      paint();
      focusOn(about, e.value);
    }));
    $('as-new').addEventListener('change', (e) => {
      const [, kind, name] = /^(\w+):(.*)$/s.exec(e.target.value);
      const about = { net: null, part: null, [kind]: name };
      open = open.filter((o) => o.key || !same(o, about));
      open.push({ ...about, key: null });
      paint();
      focusOn(about);
    });
    root.querySelectorAll('[data-load]').forEach((e) => e.addEventListener('change', async () => {
      const l = draws[e.dataset.load];
      const v = e.value.trim() ? parseEngNumber(e.value, NaN) : null;
      const isWrong = v !== null && !(v >= 0);
      e.setAttribute('aria-invalid', String(isWrong));
      if (isWrong) return;
      await api.setChipLoad(l.part, l.net, l.amps, v);
      draws = await api.chipLoads();
      if (root.isConnected) paint();
    }));
    root.querySelectorAll('[data-tool]').forEach((b) => b.addEventListener('click', () => api.openInstrument(b.dataset.tool)));
  };
  paint();
  if (net || part) focusOn({ net, part });
}
