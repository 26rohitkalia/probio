/**
 * The fixes that were collected from the tools, beside the edits that Probio writes to KiCad itself. All of them
 * can be reviewed together before anything is written.
 */

import { effectsBadge, effectsButton, wireEffects } from './fix_effects.js';
import { badge, escapeHtml, table } from './instrument_kit.js';

const KEY = 'probio.fixes';
const MAX_PROJECTS = 8;

const idOf = (f) => `${f.kind}|${f.text}`;

/**
 * Buttons of a row that offers a fix. `fix` is `{ kind, from, text, was, will, net, part, place: { at, layer }, area, change }`.
 * `area` and `change` belong to a fix that Design Review can solve together with others, and `proposal` to one whose side
 * effects can be checked.
 */
export const fixButtons = (api, fix, i, tryIt = '') => {
  const isListed = api.fixes.has(fix);
  return `<span class="fix-buttons">${tryIt}${effectsButton(fix, i)}<button type="button" class="btn-ghost btn-small" data-keep="${i}" aria-pressed="${isListed}" title="${isListed ? 'Remove from Fixes' : 'Collect it in Fixes, to review it together with others'}">${isListed ? 'Added' : 'Add'}</button></span>`;
};

export function wireFixButtons(root, api, fixes) {
  root.querySelectorAll('[data-keep]').forEach((b) => b.addEventListener('click', () => {
    const fix = fixes[b.dataset.keep];
    const on = api.fixes.toggle(fix);
    b.textContent = on ? 'Added' : 'Add';
    b.setAttribute('aria-pressed', String(on));
    // What is collected says what it costs elsewhere.
    if (on && fix.proposal && !fix.effects) api.fixEffects(fix.proposal).then((e) => { fix.effects = e; api.fixes.note(fix, e); }, () => {});
  }));
  wireEffects(root, api, fixes, (fix, e) => api.fixes.note(fix, e));
}

/** The list as text, for a ticket or an email. */
export function fixText(title, edits, fixes) {
  const line = (f) => `- [${f.done ? 'x' : ' '}] ${f.text}${f.will ? ` (${f.was} → ${f.will}, ${f.from})` : ` (${f.from})`}${f.effects && f.effects.verdict !== 'clear' ? `. ${f.effects.headline}` : ''}`;
  return [
    `# Fixes: ${title}`,
    edits.length ? `Written by Probio:\n${edits.map((e) => `- ${e.name}: ${e.was} → ${e.will}`).join('\n')}` : '',
    fixes.length ? `To do in KiCad:\n${fixes.map(line).join('\n')}` : '',
  ].filter(Boolean).join('\n\n');
}

/**
 * `hooks`: `project()`, `title()`, `edits()` gives `[{ name, was, will, remove() }]`, `show(fix)`, `open(fix)`,
 * `review()`, `write()`, `copy(text, button)`, `isOpen()`.
 */
export function createFixList({ panel, tab, countEl }, storage, hooks) {
  let fixes = [];
  let of = null;

  const readAll = () => { try { return JSON.parse(storage.getItem(KEY)) || {}; } catch (_) { return {}; } };
  function load() {
    of = hooks.project();
    const known = readAll()[of];
    fixes = Array.isArray(known) ? known.filter((f) => f?.kind && f.text) : [];
    render();
  }
  function save() {
    const { [of]: _, ...rest } = readAll();
    const all = Object.entries(rest).filter(([, list]) => list.length);
    try { storage.setItem(KEY, JSON.stringify(Object.fromEntries([[of, fixes], ...all].slice(0, MAX_PROJECTS)))); } catch (_) {}
    render();
  }

  const open = () => fixes.filter((f) => !f.done);

  function render() {
    const edits = hooks.edits();
    const n = edits.length + open().length;
    countEl.textContent = String(n);
    tab.classList.toggle('hidden', !edits.length && !fixes.length && !hooks.isOpen());
    if (!hooks.isOpen()) return;
    if (!edits.length && !fixes.length) {
      panel.innerHTML = '<p class="t-soft">No fixes collected. Add them from the tools, or change a value or a track width.</p>';
      return;
    }
    const alone = [...new Set(open().filter((f) => !f.change).map((f) => f.from))];
    panel.innerHTML = `
      <div class="row-apart gap-8"><span class="t-soft">${n} open. Nothing is written until you confirm it.</span>
        <span class="finding-actions"><button type="button" class="btn-flat accent" data-do="review">Review Together</button>${edits.length ? '<button type="button" class="btn-flat" data-do="write">Write to KiCad…</button>' : ''}<button type="button" class="btn-flat" data-do="copy">Copy as Text</button></span></div>
      ${edits.length ? table(['Written by Probio', 'Now', 'New', ''], edits.map((e, i) => [
        `<span class="t-ink">${escapeHtml(e.name)}</span>`, escapeHtml(e.was), `<span class="t-ink">${escapeHtml(e.will)}</span>`,
        `<button type="button" class="btn-ghost btn-small" data-drop-edit="${i}">Revert</button>`])) : ''}
      ${fixes.length ? table(['To do in KiCad', 'Effect', 'Elsewhere', 'From', '', ''], fixes.map((f, i) => [
        `<label class="fix-done${f.done ? ' is-done' : ''}"><input type="checkbox" data-done="${i}" ${f.done ? 'checked' : ''} /><span>${escapeHtml(f.text)}</span></label>`,
        f.will ? `${escapeHtml(f.was)} → <span class="t-ink">${escapeHtml(f.will)}</span>` : '',
        effectsBadge(f.effects),
        `<button type="button" class="link-btn" data-open="${i}">${escapeHtml(f.from)}</button>${f.change ? '' : ` ${badge('', 'Alone')}`}`,
        f.place || f.net || f.part ? `<button type="button" class="btn-ghost btn-small" data-show="${i}">Show</button>` : '',
        `<button type="button" class="btn-ghost btn-small" data-drop="${i}">Remove</button>`])) : ''}
      ${alone.length ? `<p class="t-dim t-sm">Marked Alone: ${escapeHtml(alone.join(', '))} solve${alone.length === 1 ? 's' : ''} each change by itself, so the joint review leaves these out.</p>` : ''}`;
    const on = (what, run) => panel.querySelectorAll(`[data-${what}]`).forEach((b) => b.addEventListener(what === 'done' ? 'change' : 'click', () => run(Number(b.getAttribute(`data-${what}`)), b)));
    on('drop-edit', (i) => edits[i].remove());
    on('drop', (i) => { fixes.splice(i, 1); save(); });
    on('done', (i, b) => { fixes[i].done = b.checked; save(); });
    on('show', (i) => hooks.show(fixes[i]));
    on('open', (i) => hooks.open(fixes[i]));
    const run = { review: hooks.review, write: hooks.write, copy: (b) => hooks.copy(fixText(hooks.title(), edits, fixes), b) };
    panel.querySelectorAll('[data-do]').forEach((b) => b.addEventListener('click', () => run[b.dataset.do](b)));
  }

  return {
    load, render,
    has: (fix) => fixes.some((f) => idOf(f) === idOf(fix)),
    /** Add it, or take it away. Says whether it is in the list now. */
    toggle({ proposal: _, ...fix }) {
      const at = fixes.findIndex((f) => idOf(f) === idOf(fix));
      if (at >= 0) fixes.splice(at, 1); else fixes.push({ ...fix, done: false });
      save();
      return at < 0;
    },
    /** What is known of the side effects of one, if it is in the list. */
    note(fix, { verdict, headline }) {
      const kept = fixes.find((f) => idOf(f) === idOf(fix));
      if (!kept) return;
      kept.effects = { verdict, headline };
      save();
    },
    /** What Design Review can take as made: `{ crosstalk: [...], emissions: [...] }`, and how many. */
    tried() {
      const by = { crosstalk: [], emissions: [] };
      for (const f of open()) if (f.change && by[f.area]) by[f.area].push(f.change);
      return { ...by, count: by.crosstalk.length + by.emissions.length };
    },
    get list() { return fixes; },
  };
}
