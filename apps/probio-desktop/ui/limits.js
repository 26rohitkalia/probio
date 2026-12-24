/**
 * Pass/fail limits on the simulated signals, kept in the project's `probio.toml`.
 * The app, `probio verify` and CI all check the same file.
 */

import { UNIT_SYMBOL, escapeHtml, parseEngNumber } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

export const MEASURES = [
  ['', 'At all times'], ['max', 'Maximum'], ['min', 'Minimum'], ['avg', 'Average'],
  ['rms', 'RMS'], ['vpp', 'Peak to peak'], ['freq', 'Frequency'], ['duty', 'Duty'],
  ['rise', 'Rise time'], ['fall', 'Fall time'], ['overshoot', 'Overshoot'], ['bw', 'Bandwidth, −3 dB'],
];
const IN_PERCENT = /^(duty|overshoot)\(/i;
export const show = (value, unit, digits) => (unit === '%' ? `${Number(value.toPrecision(digits))} %` : formatEngUnit(value, unit, digits));
const ALIASES = { vmax: 'max', vmin: 'min', vavg: 'avg', vrms: 'rms', irms: 'rms', pp: 'vpp' };

/** Expression for a plotted signal. Nets are plotted by bare name, currents as `I(R1)`. */
export function buildExpression(measure, signal) {
  const whole = /[(#]/.test(signal) ? signal : `V(${signal})`;
  return measure ? `${measure}(${whole})` : whole;
}

/** The measure and signal of an expression, or null if it was written by hand as something else. */
export function parseExpression(text) {
  let expr = String(text).trim();
  let measure = '';
  const call = /^([a-z]+)\((.*)\)$/i.exec(expr);
  const fn = call && (ALIASES[call[1].toLowerCase()] ?? call[1].toLowerCase());
  if (call && MEASURES.some(([id]) => id === fn)) {
    measure = fn;
    expr = call[2].trim();
  }
  const volts = /^v\(([^()]*)\)$/i.exec(expr);
  if (volts) return { measure, signal: volts[1].trim() };
  if (/^i\([^()]*\)$/i.test(expr)) return { measure, signal: expr };
  return measure && !/[()+\-*/\s]/.test(expr) ? { measure, signal: expr } : null;
}

/** Limits in base units. A file may state them in mV; the app always shows and saves plain units. */
export function toBaseUnits(limit) {
  if (!limit.unit) return limit;
  const scale = limit.unit.trim() === '%' ? (IN_PERCENT.test(limit.expression) ? 1 : 0.01) : parseEngNumber(`1${limit.unit}`, 1);
  const by = (v) => (v == null ? null : Number((v * scale).toPrecision(12)));
  return { ...limit, min: by(limit.min), max: by(limit.max), unit: null };
}

/** How one limit stands. `result` is null when it is about another analysis than the last one run. */
export function statusOf(limit, result) {
  if (!result) {
    const need = limit.analysis || (/^(bw|pm)\(/i.test(limit.expression) ? 'ac' : null);
    return { tone: '', text: 'Not checked', why: need ? `Checked when you run ${{ ac: 'AC', op: 'OP', tran: 'Transient' }[need] || need}` : 'Checked on the next run' };
  }
  if (result.diagnostic) return { tone: 'err', text: 'Can’t check', why: result.diagnostic };
  return result.pass ? { tone: 'ok', text: 'Pass', why: '' } : { tone: 'err', text: 'Fail', why: '' };
}

/** Totals over the limits that the last run could check. */
export function tally(results) {
  const checked = (results || []).filter(Boolean);
  return { checked: checked.length, passed: checked.filter((r) => r.pass).length };
}

/** Horizontal limit lines for the scope: those on a signal itself, its peak or its lowest point. */
export function scopeLimitLines(limits, results) {
  const lines = [];
  limits.forEach((limit, i) => {
    const r = results?.[i];
    const parsed = parseExpression(limit.expression);
    if (!r || !parsed || !['', 'max', 'min'].includes(parsed.measure)) return;
    const always = parsed.measure === '';
    if (r.max != null && (always || parsed.measure === 'max')) lines.push({ signal: parsed.signal.toLowerCase(), value: r.max, side: 'max' });
    if (r.min != null && (always || parsed.measure === 'min')) lines.push({ signal: parsed.signal.toLowerCase(), value: r.min, side: 'min' });
  });
  return lines;
}

export const describe = (l) => {
  const p = parseExpression(l.expression);
  if (!p) return l.expression;
  const signal = buildExpression('', p.signal);
  return p.measure ? `${signal} ${MEASURES.find(([id]) => id === p.measure)[1].toLowerCase()}` : signal;
};

/**
 * The Limits tab.
 * env: { host, invoke, signals(), analysis(), toast(message, options), onChange(limits, results) }
 */
export function createLimitsPanel(env) {
  let limits = [];
  let results = [];
  let file = null;
  let offered = []; // limits that a design block brought along
  let draft = null; // a new row that has no numbers yet, so it is not saved
  let queue = Promise.resolve();
  let nextId = 1; // rows keep their identity across saves, so a quick second edit still finds its row

  const unitOf = (i) => (results[i]?.measured ? UNIT_SYMBOL[results[i].measured.unit] || '' : '');
  const accept = (payload, ids = []) => {
    limits = payload.limits.map((l, i) => ({ ...toBaseUnits(l), id: ids[i] ?? nextId++ }));
    results = payload.results;
    file = payload.file;
    offered = (payload.offered || []).map(toBaseUnits);
    render();
    env.onChange(limits, results);
  };

  /** Read the file again, e.g. after opening a project or coming back from an editor. */
  async function load({ quiet = false } = {}) {
    if (quiet && env.host.contains(document.activeElement)) return;
    try {
      accept(await env.invoke('load_limits'));
    } catch (err) {
      accept({ limits: [], results: [], file: null });
      env.toast(String(err), { tone: 'err', durationMs: 8000 });
    }
  }

  /** Saves run one after another, each applied to the list as the one before left it. */
  function change(edit, undoText = null) {
    queue = queue.then(async () => {
      const before = limits;
      const next = edit(limits);
      if (!next) { render(); return; }
      try {
        accept(await env.invoke('save_limits', { limits: next.map(({ id, now, ...limit }) => limit) }), next.map((l) => l.id));
        if (undoText) env.toast(undoText, { actionLabel: 'Undo', onAction: () => change(() => before) });
      } catch (err) {
        env.toast(String(err), { tone: 'err', durationMs: 8000 });
        await load();
      }
    });
    return queue;
  }

  const rows = () => (draft ? [...limits, draft] : limits);

  function update(id, patch) {
    if (draft?.id === id) {
      draft = { ...draft, ...patch };
      if (draft.min == null && draft.max == null) { render(); return; }
      const added = draft;
      draft = null;
      change((list) => [...list, added]);
      return;
    }
    change((list) => {
      const target = list.find((l) => l.id === id);
      if (!target) return null;
      const changed = { ...target, ...patch };
      if (changed.min == null && changed.max == null) {
        env.toast('A limit needs a minimum or a maximum. Use × to remove it.', { tone: 'warn', durationMs: 4000 });
        return null;
      }
      return list.map((l) => (l === target ? changed : l));
    });
  }

  const renamed = (old, expression) => (old.name === describe(old) ? { expression, name: describe({ expression }) } : { expression });

  function rowHtml(limit, i) {
    const parsed = parseExpression(limit.expression);
    const signals = env.signals();
    const isKnown = parsed && signals.find((s) => s.toLowerCase() === parsed.signal.toLowerCase());
    const chosen = isKnown || parsed?.signal;
    const what = parsed
      ? `<select class="pill-select" data-edit="signal" aria-label="Signal">${[...(isKnown ? [] : [chosen]), ...signals].map((s) => `<option value="${escapeHtml(s)}" ${s === chosen ? 'selected' : ''}>${escapeHtml(buildExpression('', s))}</option>`).join('')}</select>
         <select class="pill-select" data-edit="measure" aria-label="Measure">${MEASURES.map(([id, label]) => `<option value="${id}" ${id === parsed.measure ? 'selected' : ''}>${label}</option>`).join('')}</select>`
      : `<code>${escapeHtml(limit.expression)}</code>`;
    const text = (v) => (v == null ? '' : show(v, unitOf(i), 6));
    return `<tr data-row="${i}" data-id="${limit.id}">
      <td><span class="step-badge" data-status></span></td>
      <td><input class="eng-input limit-name" data-edit="name" value="${escapeHtml(limit.name)}" aria-label="Name" /></td>
      <td class="limit-what">${what}</td>
      <td class="mono" data-measured></td>
      <td><input class="eng-input" data-edit="min" value="${text(limit.min)}" placeholder="none" aria-label="Minimum" /></td>
      <td><input class="eng-input" data-edit="max" value="${text(limit.max)}" placeholder="none" aria-label="Maximum" /></td>
      <td><button class="icon-btn-sm" data-remove title="Remove this limit" aria-label="Remove ${escapeHtml(limit.name)}">×</button></td>
    </tr>`;
  }

  /** Fill in verdicts without rebuilding the rows, so typing is never interrupted by a run. */
  function paintResults() {
    env.host.querySelectorAll('[data-row]').forEach((tr) => {
      const i = Number(tr.dataset.row);
      const isDraft = i >= limits.length;
      const s = isDraft ? { tone: '', text: 'New', why: 'Enter a minimum or a maximum' } : statusOf(limits[i], results[i]);
      const badge = tr.querySelector('[data-status]');
      badge.className = `step-badge ${s.tone}`;
      badge.textContent = s.text;
      const m = isDraft ? null : results[i]?.measured;
      const [lo, hi] = m ? [m.min, m.max].map((v) => show(v, unitOf(i), 4)) : [];
      const measured = isDraft ? draft.now || '' : !m ? '' : lo === hi ? hi : `${lo} to ${hi}`;
      tr.querySelector('[data-measured]').innerHTML = [measured, s.why && `<span class="limit-why">${escapeHtml(s.why)}</span>`].filter(Boolean).join(' ');
      for (const side of ['min', 'max']) {
        const r = results[i];
        const out = !isDraft && r?.measured && !r.pass && r[side] != null && (side === 'min' ? r.measured.min < r.min : r.measured.max > r.max);
        tr.querySelector(`[data-edit="${side}"]`).classList.toggle('limit-broken', !!out);
      }
    });
  }

  function render() {
    const list = rows();
    // A redraw after a save must not steal the field the user has already moved on to.
    const active = env.host.contains(document.activeElement) ? document.activeElement : null;
    const place = active && { row: active.closest('[data-row]')?.dataset.row, edit: active.dataset.edit, text: active.value, from: active.selectionStart };
    const typed = active?.tagName === 'INPUT' && active.value !== active.defaultValue;
    env.host.innerHTML = `
      <div class="limits">
        ${list.length ? `<table class="data-table limits-table">
          <thead><tr><th>Result</th><th>Name</th><th>What to check</th><th>Measured</th><th>Minimum</th><th>Maximum</th><th></th></tr></thead>
          <tbody>${list.map(rowHtml).join('')}</tbody>
        </table>` : `<div class="limits-empty"><strong>No limits yet</strong><p>Set the range a signal must stay in, and every run tells you whether it did. You can also right-click a channel in the scope.</p></div>`}
        ${offered.length ? `<div class="limits-offer"><span>${offered.length === 1 ? 'A limit came' : `${offered.length} limits came`} with a block on the sheet: ${escapeHtml(offered.map((l) => l.name).join(', '))}</span><button class="btn-flat accent" data-take>${offered.length === 1 ? 'Add it' : 'Add them'}</button></div>` : ''}
        <div class="limits-foot">
          <button class="btn-flat" data-add>Add limit</button>
          <span>${file ? `Saved in <code>${escapeHtml(file.split(/[\\/]/).pop())}</code> beside the project. <code>probio verify</code> checks the same limits.` : 'Built-in circuit: these limits last until you open another one.'}</span>
        </div>
      </div>`;
    paintResults();
    if (place?.row != null) {
      const again = env.host.querySelector(`[data-row="${place.row}"] [data-edit="${place.edit}"]`);
      if (again) {
        if (typed) again.value = place.text;
        again.focus({ preventScroll: true });
        if (typed && place.from != null) again.setSelectionRange(place.from, place.from);
        else if (again.select) again.select();
      }
    }
  }

  env.host.addEventListener('change', (e) => {
    const input = e.target.closest('[data-edit]');
    if (!input) return;
    const id = Number(input.closest('[data-row]').dataset.id);
    const limit = rows().find((l) => l.id === id);
    const kind = input.dataset.edit;
    if (kind === 'min' || kind === 'max') {
      const text = input.value.trim();
      const v = text === '' || text === 'none' ? null : parseEngNumber(text.replace(/\s*%$/, ''), NaN);
      if (Number.isNaN(v)) {
        env.toast(`“${text}” is not a number. Try 3.3, 50m or 1.2k.`, { tone: 'warn', durationMs: 4000 });
        input.value = input.defaultValue;
        return;
      }
      input.defaultValue = input.value;
      update(id, { [kind]: v });
    } else if (!limit) {
      render();
    } else if (kind === 'name') {
      input.defaultValue = input.value;
      update(id, { name: input.value.trim() || describe(limit) });
    } else {
      const p = parseExpression(limit.expression);
      p[kind] = input.value;
      const analysis = p.measure === 'bw' ? 'ac' : limit.analysis === 'ac' && kind === 'measure' ? env.analysis() : limit.analysis;
      update(id, { ...renamed(limit, buildExpression(p.measure, p.signal)), analysis });
    }
  });
  env.host.addEventListener('keydown', (e) => {
    if (e.target.tagName !== 'INPUT') return;
    if (e.key === 'Enter') e.target.blur();
    if (e.key === 'Escape') { e.target.value = e.target.defaultValue; e.target.blur(); e.stopPropagation(); }
  });
  env.host.addEventListener('click', (e) => {
    if (e.target.closest('[data-take]')) { const more = offered; change((list) => [...list, ...more.map((l) => ({ ...l, id: nextId++ }))], `Added ${more.length === 1 ? 'the limit' : `${more.length} limits`} of the block`); return; }
    if (e.target.closest('[data-add]')) { add(env.signals()[0]); return; }
    const remove = e.target.closest('[data-remove]');
    if (!remove) return;
    const id = Number(remove.closest('[data-row]').dataset.id);
    if (draft?.id === id) { draft = null; render(); return; }
    const target = limits.find((l) => l.id === id);
    if (target) change((list) => list.filter((l) => l.id !== id), `Removed the limit “${target.name}”`);
  });

  /** Start a new limit on a signal or a measure of it, or go to the one it already has. `now` is what it measures. */
  function add(signal, measure = '', now = '') {
    if (!signal) { env.toast('Run a simulation first, so there is a signal to check.', { tone: 'warn' }); return; }
    const expression = buildExpression(measure, signal);
    let i = limits.findIndex((l) => l.expression.toLowerCase() === expression.toLowerCase());
    if (i < 0) {
      draft = { id: nextId++, name: describe({ expression }), expression, min: null, max: null, unit: null, analysis: env.analysis(), now };
      i = limits.length;
    }
    render();
    env.host.querySelector(`[data-row="${i}"] [data-edit="max"]`)?.focus();
  }

  return {
    load,
    add,
    /** The limits as they are saved. */
    saved: () => limits.map(({ id, now, ...limit }) => limit),
    /** Each saved limit with its verdict, null for those the last run didn't check. */
    withResults: () => limits.map(({ id, now, ...limit }, i) => [limit, results[i] ?? null]),
    /** Verdicts of a new run. */
    setResults(next) {
      results = next || [];
      paintResults();
      env.onChange(limits, results);
    },
    reset() { draft = null; accept({ limits: [], results: [], file: null }); },
  };
}
