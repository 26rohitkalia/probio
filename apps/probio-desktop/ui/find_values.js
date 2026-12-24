/** Say what the circuit should do and which parts may change; get the standard values that do it. */

import { describeChanges } from './checks.js';
import {
  badge, card, defaultTargetNet, emptyCard, escapeHtml, field, getSchematicNets, option, parseEngNumber, select, UNIT_SYMBOL, verdict, wire,
} from './instrument_kit.js';
import { buildExpression, describe, MEASURES, show } from './limits.js';

const MOST_PARTS = 4; // as in `find_values.rs`
const NEAR = 0.05;    // what "about" means
const KINDS = [['about', 'about'], ['min', 'at least'], ['max', 'at most']];

/** A goal as the limit that it is. */
export function goalLimit({ measure, net, kind, value }) {
  const edge = (by) => value + by * Math.abs(value) * NEAR;
  return {
    name: net, expression: buildExpression(measure, net), unit: null, analysis: measure === 'bw' ? 'ac' : null,
    min: kind === 'max' ? null : kind === 'min' ? value : edge(-1),
    max: kind === 'min' ? null : kind === 'max' ? value : edge(1),
  };
}

/** What sets a choice apart from the others, if anything does. */
export function virtues(choices) {
  if (choices.length < 2) return choices.map(() => []);
  const only = (of) => {
    const values = choices.map(of);
    const least = Math.min(...values);
    return values.map((v) => v === least && values.filter((w) => w <= least * 1.02 + 1e-12).length === 1);
  };
  const few = only((c) => c.changes.length);
  const close = only((c) => c.off);
  const cool = choices.every((c) => c.watts != null) ? only((c) => c.watts) : [];
  return choices.map((_, i) => [few[i] && 'Fewest changes', close[i] && 'Closest', cool[i] && 'Least power'].filter(Boolean));
}

export async function renderFindValues(root, state, api, { title, net, part }) {
  const usable = (state.schematic?.components || []).filter((c) => !c.exclude_from_sim && /^(R|C|L)\d/i.test(c.reference));
  if (!usable.length) {
    root.innerHTML = emptyCard(title, 'This circuit has no resistor, capacitor or coil to change.');
    return;
  }
  const valueOf = (c) => state.valueOverrides?.get(c.id) ?? c.value;
  const nets = getSchematicNets(state).map((n) => n.name);
  const limits = api.savedLimits();
  let parts = [usable.find((c) => c.reference === part) ?? usable[0]];
  let goals = [{ measure: 'avg', net: defaultTargetNet(state, net), kind: 'about', text: '' }];

  root.innerHTML = card(title,
    `<div class="fv-rows">
       <div class="fv-row"><span class="fv-label">Change</span><span id="fv-parts" class="fv-parts"></span></div>
       <div id="fv-goals"></div>
     </div>
     ${field('Resistors', select('fv-series', option('5', '5 % values', true) + option('1', '1 % values')))}`,
    `<div class="inst-verdict" id="fv-verdict"></div>
     <table class="data-table inst-table" id="fv-choices"></table>`);

  const paintParts = () => {
    const host = root.querySelector('#fv-parts');
    const left = usable.filter((c) => !parts.includes(c));
    host.innerHTML = parts.map((c) => `<span class="fv-part"><strong class="mono">${escapeHtml(c.reference)}</strong><span class="t-dim mono">${escapeHtml(valueOf(c))}</span><button type="button" class="el-close" data-drop="${escapeHtml(c.reference)}" title="Leave ${escapeHtml(c.reference)} as it is">×</button></span>`).join('')
      + (left.length && parts.length < MOST_PARTS ? select('fv-add', option('', parts.length ? 'and…' : 'Pick a part…', true) + left.map((c) => option(c.reference, `${c.reference}, now ${valueOf(c)}`)).join('')) : '');
    host.querySelectorAll('[data-drop]').forEach((b) => b.addEventListener('click', () => { parts = parts.filter((c) => c.reference !== b.dataset.drop); paintParts(); }));
    host.querySelector('#fv-add')?.addEventListener('change', (e) => { parts.push(usable.find((c) => c.reference === e.target.value)); paintParts(); });
  };

  const paintGoals = () => {
    const host = root.querySelector('#fv-goals');
    const pick = (key, label, options) => `<select class="pill-select" data-goal="${key}" aria-label="${label}">${options}</select>`;
    host.innerHTML = goals.map((g, i) => `<div class="fv-row" data-i="${i}"><span class="fv-label">${i ? 'and' : 'So that'}</span>${g.limit
      ? `<span class="mono">${escapeHtml(g.limit.name)}</span><span class="t-dim">stays within its limit</span>`
      : pick('measure', 'Measure', MEASURES.map(([id, l]) => option(id, l, id === g.measure)).join(''))
        + '<span class="t-dim">of</span>' + pick('net', 'Net', nets.map((n) => option(n, n, n === g.net)).join(''))
        + '<span class="t-dim">is</span>' + pick('kind', 'How', KINDS.map(([id, l]) => option(id, l, id === g.kind)).join(''))
        + `<input class="eng-input" data-goal="text" placeholder="3.3 V" aria-label="Value" value="${escapeHtml(g.text)}" />`
    }${goals.length > 1 ? '<button type="button" class="el-close" data-forget title="Remove this goal">×</button>' : ''}</div>`).join('')
      + `<div class="fv-row"><span class="fv-label"></span><button type="button" class="link-btn" id="fv-more">Add a goal</button>${
        limits.length ? '<button type="button" class="link-btn" id="fv-limits">Use my limits</button>' : ''}</div>`;
    host.querySelectorAll('[data-goal]').forEach((el) => el.addEventListener('input', () => { goals[el.closest('[data-i]').dataset.i][el.dataset.goal] = el.value; }));
    host.querySelectorAll('[data-forget]').forEach((b) => b.addEventListener('click', () => { goals.splice(Number(b.closest('[data-i]').dataset.i), 1); paintGoals(); }));
    host.querySelector('#fv-more').addEventListener('click', () => { goals.push({ ...goals.filter((g) => !g.limit).at(-1) ?? { measure: 'avg', net: nets[0], kind: 'about' }, text: '' }); paintGoals(); });
    host.querySelector('#fv-limits')?.addEventListener('click', () => { goals = limits.map((limit) => ({ limit })); paintGoals(); });
  };
  paintParts();
  paintGoals();

  await wire(root, ({ say }) => {
    if (!parts.length) throw 'Pick at least one part that may change.';
    const asked = goals.map((g) => {
      if (g.limit) return g.limit;
      const value = parseEngNumber(String(g.text).replace(/\s*%$/, ''), NaN);
      if (!Number.isFinite(value)) throw `Say what ${g.net} should be, such as 3.3 V.`;
      return goalLimit({ ...g, value });
    });
    say('Trying values…');
    return api.findValues({ parts: parts.map((c) => c.reference), goals: asked, fineResistors: root.querySelector('#fv-series').value === '1' });
  }, (r) => {
    const [best] = r.choices;
    root.querySelector('#fv-verdict').innerHTML = !best ? verdict('warn', 'As it is', 'No other values do better than the present ones')
      : best.meets ? verdict('ok', r.choices.length === 1 ? 'Found' : `${r.choices.length} ways`, r.choices.length === 1 ? `${describeChanges(best.changes)} does it` : 'Each of these does it. They differ in what else they change')
        : verdict('warn', 'Out of reach', 'These come closest. Let another part change, or ask for less');
    const heads = (r.now ?? best)?.results ?? [];
    const power = [r.now, ...r.choices].some((c) => c?.watts != null);
    const measured = (x) => {
      if (!x.measured) return '—';
      const text = [x.measured.min, x.measured.max].map((v) => show(v, UNIT_SYMBOL[x.measured.unit] || '', 4));
      return `<span class="mono ${x.pass ? '' : 't-warn'}">${escapeHtml(text[0] === text[1] ? text[0] : text.join(' to '))}</span>`;
    };
    const says = virtues(r.choices);
    const row = (what, c, last) => `<tr><td>${what}</td>${c.results.map((x) => `<td>${measured(x)}</td>`).join('')}${power ? `<td class="mono">${c.watts == null ? '—' : escapeHtml(show(c.watts, 'W', 3))}</td>` : ''}<td>${last}</td></tr>`;
    root.querySelector('#fv-choices').innerHTML = `<thead><tr><th>Values</th>${heads.map((x) => `<th>${escapeHtml(describe(x))}</th>`).join('')}${power ? '<th>Power taken</th>' : ''}<th></th></tr></thead><tbody>${
      r.now ? row('<span class="t-dim">Now</span>', r.now, '') : ''}${
      r.choices.map((c, i) => row(`<strong class="mono">${escapeHtml(c.changes.map((v) => `${v.part} ${v.value}`).join('  '))}</strong> ${says[i].map((s) => badge('', s)).join(' ')}`, c, `<button type="button" class="btn-flat btn-small" data-use="${i}">Use</button>`)).join('')}</tbody>`;
    root.querySelectorAll('[data-use]').forEach((b) => b.addEventListener('click', () => api.useValues(r.choices[Number(b.dataset.use)].changes)));
  }, { hint: 'Say what a net should be and which parts may change. Every answer is a set of standard values that was simulated.' });
}
