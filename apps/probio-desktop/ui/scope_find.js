/** Finding events in the run: every short pulse, dip or slow edge, stepped through one by one. */

import { escapeHtml, parseEngNumber } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';
import { EVENT_KINDS, findEvents } from './waveform_analysis.js';

export function createScopeFind({ bar, button, scope, goTo }) {
  let events = [];
  let at = -1;
  const el = (id) => bar.querySelector(`[data-find="${id}"]`);
  bar.innerHTML = `<span class="eyebrow">Find</span>
    <select data-find="signal" class="ctl t-sm select-flat mono" aria-label="Channel"></select>
    <select data-find="kind" class="ctl t-sm select-flat" aria-label="What to find">${EVENT_KINDS.map((k) => `<option value="${k.id}" title="${escapeHtml(k.hint || '')}">${k.name}</option>`).join('')}</select>
    <input data-find="value" class="mono" spellcheck="false" aria-label="Limit" />
    <button data-find="prev" class="ctl sc-btn" title="Previous (⇧↩)" aria-label="Previous">‹</button>
    <span data-find="count" class="t-sm t-dim mono" role="status"></span>
    <button data-find="next" class="ctl sc-btn" title="Next (↩)" aria-label="Next">›</button>`;
  const typed = {}; // the last value given for each kind

  const kind = () => EVENT_KINDS.find((k) => k.id === el('kind').value);

  /** Channels to choose from. Keeps the chosen one if it is still there. */
  function signals() {
    const names = [...scope.visibleTraces, ...scope.mathTraces].map((t) => t.name);
    const was = el('signal').value;
    const wanted = names.includes(was) ? was : names.includes(scope.selectedTrace) ? scope.selectedTrace : names[0];
    el('signal').innerHTML = names.map((n) => `<option ${n === wanted ? 'selected' : ''} value="${escapeHtml(n)}">${escapeHtml(n)}</option>`).join('');
    return wanted;
  }

  /** A value worth starting from: just inside the extreme for a level, a tenth of a cycle for a time. */
  function suggest(samples) {
    const k = kind();
    let [lo, hi] = [Infinity, -Infinity];
    for (const v of samples.y) { if (v < lo) lo = v; if (v > hi) hi = v; }
    if (k.level) return formatEngUnit(Number((k.id === 'above' ? hi - (hi - lo) * 0.1 : lo + (hi - lo) * 0.1).toPrecision(3)), 'V').replace(/V$/, '').trim() || '0';
    const span = samples.x[samples.x.length - 1] - samples.x[0];
    return formatEngUnit(Number((span / 1000).toPrecision(1)), 's');
  }

  function show() {
    const k = kind();
    el('value').classList.toggle('hidden', !k.level && !k.time);
    el('value').placeholder = k.level ? 'Level' : 'Time';
    el('count').textContent = !events.length ? 'None' : at < 0 ? `${events.length} found` : `${at + 1} of ${events.length}`;
    for (const b of ['prev', 'next']) el(b).disabled = !events.length;
    scope.setEvents(events, at);
  }

  /** Look again, in a new run or with what is now in the form. */
  function search({ jump = false } = {}) {
    if (bar.classList.contains('hidden')) return;
    const samples = scope.summary && !scope.summary.is_complex && !scope.liveActive ? scope.samplesOf(signals()) : null;
    at = -1;
    events = [];
    if (samples) {
      const k = kind();
      if ((k.level || k.time) && !el('value').value.trim()) el('value').value = typed[k.id] ?? suggest(samples);
      const value = parseEngNumber(el('value').value, NaN);
      if ((k.level || k.time) && !Number.isFinite(value)) {
        show();
        el('count').textContent = k.level ? 'Type a level, such as 3.0' : 'Type a time, such as 2u';
        return;
      }
      events = findEvents(samples.x, samples.y, { kind: k.id, level: value, time: value });
      if (jump && events.length) { step(1); return; }
    }
    show();
    if (!samples) el('count').textContent = scope.liveActive ? 'Stop Live to search' : 'Run a transient first';
  }

  function step(by) {
    if (!events.length) return;
    at = at < 0 ? (by > 0 ? 0 : events.length - 1) : (at + by + events.length) % events.length;
    show();
    goTo(events[at]);
  }

  function toggle(open = bar.classList.contains('hidden')) {
    bar.classList.toggle('hidden', !open);
    button.classList.toggle('on', open);
    if (open) { search(); el('kind').focus(); } else { events = []; at = -1; scope.setEvents([], -1); }
  }

  button.addEventListener('click', () => toggle());
  el('prev').addEventListener('click', () => step(-1));
  el('next').addEventListener('click', () => step(1));
  bar.addEventListener('change', (e) => {
    const what = e.target.dataset.find;
    if (what === 'value') typed[kind().id] = e.target.value;
    if (what === 'kind' || what === 'signal') el('value').value = what === 'kind' ? typed[kind().id] ?? '' : '';
    search({ jump: what === 'value' });
  });
  bar.addEventListener('keydown', (e) => {
    e.stopPropagation();
    if (e.key === 'Escape') { toggle(false); return; }
    if (e.key !== 'Enter' || e.target.tagName === 'BUTTON') return;
    e.preventDefault();
    if (e.target.dataset.find === 'value' && e.target.value !== (typed[kind().id] ?? '')) e.target.dispatchEvent(new Event('change', { bubbles: true }));
    else step(e.shiftKey ? -1 : 1);
  });
  return { search, toggle, signalsChanged: () => search() };
}
