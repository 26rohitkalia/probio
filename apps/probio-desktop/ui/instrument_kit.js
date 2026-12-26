/** Shared by the instrument views: the form and result layout, net pickers, number entry and plots. */

import { isUnnamedNet } from './interaction.js';
import { FONT_MONO, FONT_MONO_LG, FONT_MONO_STRONG } from './canvas_type.js';
import { activeTracePalette, compute125Ticks, computeLogTicks, formatEngUnit } from './scope_canvas.js';

/** Symbols of the units the simulator reports. */
export const UNIT_SYMBOL = { Volt: 'V', Ampere: 'A', Watt: 'W', Ohm: 'Ω', Hertz: 'Hz', Second: 's', Decibel: 'dB', Degree: '°', Celsius: '°C', Percent: '%' };

export function escapeHtml(str) {
  return String(str ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

export function getSchematicNets(state) {
  const raw = (state.schematic && state.schematic.nets) || [];
  const named = raw.filter((n) => !n.is_ground && !isUnnamedNet(n.name));
  const unnamed = raw.filter((n) => !n.is_ground && isUnnamedNet(n.name));
  return named.length ? [...named, ...unnamed] : raw.filter((n) => !n.is_ground);
}

/** The net to start with: the one the instrument was opened for, else a probed one, else the first. */
export function defaultTargetNet(state, wanted) {
  const nets = getSchematicNets(state);
  if (!nets.length) return '';
  if (wanted && nets.some((n) => n.name === wanted)) return wanted;
  for (const p of state.probedNets || []) {
    if (nets.some((n) => n.name === p)) return p;
  }
  return nets[0].name;
}

/** The supply to start with, the heaviest first, or any net if the board names none. */
export function defaultRail(state, wanted) {
  const rails = (state.simSummary?.rails || []).filter((r) => Number.isFinite(r.volts)).map((r) => r.net);
  return defaultTargetNet(state, wanted ?? rails[0]);
}

/** Says that nothing feeds a signal into the circuit, with a way to add one. */
export function needsSignal(root, api, title, why) {
  root.innerHTML = emptyCard(title, why);
  root.querySelector('.inst-card, .inst-note')?.insertAdjacentHTML('beforeend', '<div class="inst-actions"><button type="button" class="btn-flat accent" data-add-signal>Add a Signal…</button></div>');
  root.querySelector('[data-add-signal]')?.addEventListener('click', () => api.addSignal());
}

export function netSelectOptions(state, selected) {
  const nets = getSchematicNets(state);
  if (!nets.length) return '<option value="">(no nets)</option>';
  return nets
    .map((n) => `<option value="${escapeHtml(n.name)}" ${n.name === selected ? 'selected' : ''}>${escapeHtml(n.name)}</option>`)
    .join('');
}

const METRICS = [['rms', 'RMS'], ['vpp', 'Peak to peak'], ['max', 'Maximum'], ['min', 'Minimum'], ['avg', 'Average']];

export const metricOptions = (selected = 'rms') => METRICS.map(([v, l]) => option(v, l, v === selected)).join('');

/** `V(out) VPP` from the simulator, in words. */
export function describeMetric(label) {
  const [, signal, kind] = /^(.*?)\s+(\w+)$/.exec(label) || [null, label, ''];
  const name = METRICS.find(([v]) => v === kind.toLowerCase())?.[1];
  return name ? `${name} of ${signal}` : label;
}

export function parseEngNumber(raw, fallback) {
  if (raw == null) return fallback;
  const s = String(raw).trim().replace(/µ|μ/g, 'u');
  if (!s) return fallback;
  const meg = s.match(/^([+-]?[0-9]*\.?[0-9]+(?:[eE][+-]?[0-9]+)?)\s*[mM][eE][gG]/);
  if (meg) return parseFloat(meg[1]) * 1e6;
  const m = s.match(/^([+-]?[0-9]*\.?[0-9]+(?:[eE][+-]?[0-9]+)?)\s*([fFpPnNuUmMkKGgTt]?)/);
  if (!m) return fallback;
  const num = parseFloat(m[1]);
  if (!Number.isFinite(num)) return fallback;
  const pfx = m[2];
  const scale = {
    f: 1e-15, F: 1e-15, p: 1e-12, P: 1e-12, n: 1e-9, N: 1e-9,
    u: 1e-6, U: 1e-6, m: 1e-3, '': 1, k: 1e3, K: 1e3, M: 1e6, g: 1e9, G: 1e9, t: 1e12, T: 1e12,
  }[pfx] ?? 1;
  return num * scale;
}

// ---------------------------------------------------------------------------------------------
// Layout: one form, one message line, one result
// ---------------------------------------------------------------------------------------------

export const option = (value, label, selected) => `<option value="${escapeHtml(value)}" ${selected ? 'selected' : ''}>${escapeHtml(label)}</option>`;
export const field = (label, control) => `<label class="inst-field"><span>${label}</span>${control}</label>`;
export const number = (id, value, title, empty = '') => `<input id="${id}" class="eng-input" value="${escapeHtml(value)}" title="${title}"${empty && ` placeholder="${empty}"`} />`;
export const select = (id, options) => `<select id="${id}" class="pill-select">${options}</select>`;
export const range = (prefix, from, to) => field('From', number(`${prefix}-f0`, from, 'Start frequency')) + field('To', number(`${prefix}-f1`, to, 'Stop frequency'));
export const figure = (id, caption) => `<figure id="${id}-fig"><figcaption>${caption}</figcaption><canvas id="${id}" class="inst-canvas"></canvas></figure>`;

export const card = (title, controls, body) => `
  <div class="inst-card">
    <h3><span>${title}</span></h3>
    <form class="inst-form">${controls}<button class="btn-run">Run</button><span class="inst-left" aria-live="off"></span></form>
    <p class="inst-message hidden" role="status"></p>
    <div class="inst-result hidden">${body}</div>
  </div>`;

/** A card for when there is nothing to run. */
export const emptyCard = (title, text) => `<div class="inst-card"><h3><span>${title}</span></h3><p class="inst-message">${text}</p></div>`;

export const facts = (rows) => rows.map(([name, value]) => `<div><span>${name}</span><strong class="mono">${value ? escapeHtml(value) : '—'}</strong></div>`).join('');
export const badge = (tone, text) => `<span class="step-badge ${tone}">${escapeHtml(text)}</span>`;
export const verdict = (tone, title, text) => `${badge(tone, title)}<span>${escapeHtml(text)}</span>`;

/** How much of a whole, from 0 to 1. */
export const shareBar = (share) => `<span class="effect-bar share-bar"><i style="width:${(Math.max(0, Math.min(1, share)) * 100).toFixed(1)}%"></i></span>`;

/** Table of ready-made cells. */
export const table = (heads, rows) => `<table class="data-table inst-table"><thead><tr>${heads.map((h) => `<th>${h}</th>`).join('')}</tr></thead><tbody>${rows.map((r) => `<tr>${r.map((c) => `<td>${c}</td>`).join('')}</tr>`).join('')}</tbody></table>`;

/** A part's name that leads to it on the schematic. Needs `linkParts` once it is on the page. */
export const partLink = (reference) => `<button type="button" class="link-btn mono" data-ref="${escapeHtml(reference)}" title="Show ${escapeHtml(reference)} on the schematic">${escapeHtml(reference)}</button>`;
export function linkParts(root, api) {
  root.querySelectorAll('[data-ref]').forEach((b) => b.addEventListener('click', () => api.showPart(b.dataset.ref)));
}

/** Read a number from the form, or explain what is wrong with it. */
export function readNumber(root, id, name, { min = -Infinity, above = -Infinity } = {}) {
  const v = parseEngNumber(root.querySelector(`#${id}`).value, NaN);
  if (!Number.isFinite(v)) throw `${name} must be a number.`;
  if (v <= above) throw `${name} must be above ${above === 0 ? 'zero' : above}.`;
  if (v < min) throw `${name} must be at least ${min === 0 ? 'zero' : min}.`;
  return v;
}

/** Read a frequency range from the form, or explain what is wrong with it. */
export function readRange(root, prefix) {
  const [f0, f1] = ['f0', 'f1'].map((k) => parseEngNumber(root.querySelector(`#${prefix}-${k}`).value, NaN));
  if (!(f0 > 0) || !(f1 > f0)) throw 'The start frequency must be above zero and below the stop frequency.';
  return { fStartHz: f0, fStopHz: f1 };
}

/** Time that is left, in words. Coarse, because it is an estimate. */
export function timeLeft(seconds) {
  if (!(seconds >= 1)) return '';
  if (seconds >= 90) return `About ${Math.round(seconds / 60)} min left`;
  return `About ${seconds > 10 ? Math.ceil(seconds / 5) * 5 : Math.ceil(seconds)} s left`;
}

/** Seconds left of work that began `ms` ago and is at `share` of the whole. NaN while it is too early to tell. */
export const estimateLeft = (ms, share) => (ms > 1500 && share > 0.05 ? (ms / 1000) * (1 / share - 1) : NaN);

/**
 * Run now and whenever the form is submitted. A result that arrives after the view was replaced is dropped.
 * With `hint`, wait for the first click and show the hint until then. While it runs, the button stops it: that
 * sends the event `stop-tool`, and `work` can ask `isStopped()`. `left(seconds)` shows the time that is left.
 */
export async function wire(root, work, show, { hint } = {}) {
  const form = root.querySelector('.inst-form');
  const message = root.querySelector('.inst-message');
  const result = root.querySelector('.inst-result');
  const button = form.querySelector('.btn-run');
  const remaining = form.querySelector('.inst-left');
  let again = false; // the form changed while a run was in progress
  let running = false;
  let stopped = false;
  const left = (seconds) => { remaining.textContent = stopped ? '' : timeLeft(seconds); };
  const say = (text) => {
    message.textContent = text;
    message.classList.toggle('hidden', !text);
  };
  const execute = async () => {
    if (running) { again = true; return; }
    running = true;
    stopped = false;
    button.textContent = 'Stop';
    button.classList.add('stop');
    const began = performance.now();
    const was = result.innerHTML;
    const unlisten = await window.__TAURI__?.event?.listen('sim-progress', ({ payload: p }) => {
      if (p?.total > 2 && !p.done && !/^Simulation$/i.test(p.task)) left(estimateLeft(performance.now() - began, p.current / p.total));
    }).catch(() => null);
    try {
      const answer = await work({ say, result, left, isStopped: () => stopped });
      if (!form.isConnected) return;
      if (stopped && !answer?.isStopped) throw 'Stopped.';
      say('');
      result.classList.remove('hidden', 'partial');
      show(answer);
    } catch (err) {
      say(stopped ? 'Stopped.' : String(err?.message || err));
      // What this run had already found stays. An older answer does not belong to the question any more.
      if (!stopped || result.innerHTML === was) result.classList.add('hidden');
      result.classList.remove('partial');
    } finally {
      unlisten?.();
      running = false;
      remaining.textContent = '';
      button.disabled = false;
      button.classList.remove('stop');
      button.textContent = 'Run';
      if (again && form.isConnected) { again = false; execute(); }
    }
  };
  form.addEventListener('submit', (e) => { e.preventDefault(); execute(); });
  button.addEventListener('click', (e) => {
    if (!running) return;
    e.preventDefault();
    stopped = true;
    again = false;
    remaining.textContent = '';
    button.disabled = true;
    button.textContent = 'Stopping…';
    root.dispatchEvent(new CustomEvent('stop-tool', { bubbles: true }));
  });
  if (hint) say(hint);
  else await execute();
}

/** Work for [`wire`] that starts from an answer that is already there, and tells of every new one. */
export function seeded({ seed, onStart, onAnswer }, ask) {
  let first = seed;
  return async (...args) => {
    const known = first;
    first = null;
    if (!known) onStart?.();
    const answer = known ?? await ask(...args);
    onAnswer?.(answer);
    return answer;
  };
}

/** How vias are solved, for the views of a signal. */
export const VIAS = option('', 'As round openings', true) + option('3d', 'In 3D, some seconds each');

/** Listen to a progress event while `work` runs. Nothing arrives once the view is gone. */
export async function withProgress(root, event, onProgress, work) {
  const form = root.querySelector('.inst-form');
  const stop = await window.__TAURI__?.event?.listen(event, ({ payload }) => {
    if (payload && form.isConnected) onProgress(payload);
  }).catch(() => null);
  try {
    return await work();
  } finally {
    stop?.();
  }
}

// ---------------------------------------------------------------------------------------------
// Baselines: a kept result, drawn dashed behind the next ones
// ---------------------------------------------------------------------------------------------

const baselines = new Map();
export const baselineButtons = '<div class="inst-actions"><button type="button" class="btn-ghost" data-baseline="keep">Keep as baseline</button><button type="button" class="sc-btn" data-baseline="show"></button></div>';

/**
 * Connect the baseline buttons and draw. `curves` maps a plot to its { xs, ys }, and
 * `draw(baseline)` draws the plots, adding `baseline(plot)` to the series of each.
 */
export function wireBaseline(root, kind, state, label, curves, draw) {
  const key = `${kind}|${state.projectPath || state.projectTitle}`;
  const [keep, show] = ['keep', 'show'].map((k) => root.querySelector(`[data-baseline="${k}"]`));
  const paint = () => {
    const kept = baselines.get(key);
    show.classList.toggle('hidden', !kept);
    show.classList.toggle('on', !!kept?.shown);
    show.setAttribute('aria-pressed', String(!!kept?.shown));
    show.textContent = kept ? `Baseline: ${kept.label}` : '';
    draw((plot) => (kept?.shown ? [{ name: 'Baseline', dashed: true, ...kept.curves[plot] }] : []));
  };
  keep.onclick = () => { baselines.set(key, { label, curves, shown: true }); paint(); };
  show.onclick = () => { baselines.get(key).shown = !baselines.get(key).shown; paint(); };
  paint();
}

// ---------------------------------------------------------------------------------------------
// Plots
// ---------------------------------------------------------------------------------------------

/** Name and colour of each line in a plot. Colours are places in the palette, so they follow the theme. */
export const chips = (names) => names.map((name, i) => `<span class="inst-chip" data-color="${i}" style="--ch-color:${plotColor(i)}"><i></i>${escapeHtml(name)}</span>`).join('');

export const plotColor = (i) => activeTracePalette()[i % activeTracePalette().length];

/** Draw everything again after the theme changed. */
export function repaintPlots() {
  document.querySelectorAll('.inst-canvas').forEach((cv) => { if (cv._plot && cv.clientWidth) paintPlot(cv); });
  document.querySelectorAll('.inst-chip[data-color]').forEach((c) => c.style.setProperty('--ch-color', plotColor(Number(c.dataset.color))));
}

function setupCanvas(id, defaultH = 220) {
  const cv = document.getElementById(id);
  if (!cv) return null;
  const rect = cv.getBoundingClientRect();
  const w = Math.max(240, rect.width || 420);
  const h = Math.max(140, rect.height || defaultH);
  const dpr = window.devicePixelRatio || 1;
  cv.width = Math.round(w * dpr);
  cv.height = Math.round(h * dpr);
  const ctx = cv.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  const cs = getComputedStyle(document.documentElement);
  const tok = (k, fb) => cs.getPropertyValue(k).trim() || fb;
  const colors = {
    bg: tok('--scope-bg', '#090C11'),
    grid: tok('--scope-grid', 'rgba(255,255,255,0.06)'),
    border: tok('--rule-strong', 'rgba(255,255,255,0.14)'),
    axis: tok('--ink-3', '#7A8699'),
    zero: tok('--rule-strong', 'rgba(255,255,255,0.22)'),
    accent: tok('--accent', '#10E88A'),
    ink: tok('--ink-1', '#F1F5F9'),
    panel: tok('--surface', '#12161E'),
  };
  ctx.fillStyle = colors.bg;
  ctx.fillRect(0, 0, w, h);
  return { ctx, w, h, colors };
}

/**
 * Plot with round-number axes and a readout under the pointer.
 * spec: { series: [{ name, color, xs, ys, dashed, faint, bars }], xLog, yLog, xUnit, yUnit, marks: [{ x, label }], levels: [{ y, label }], loop, quiet }
 * `color` is a place in the trace palette. `loop` is for curves that turn back on themselves: the readout follows
 * the nearest point instead of the nearest x. `quiet` has no readout.
 */
export function drawPlot(id, spec) {
  const cv = document.getElementById(id);
  if (!cv) return;
  if (!cv._plot) {
    cv.addEventListener('pointermove', (e) => {
      if (cv._plot.quiet) return;
      const r = cv.getBoundingClientRect();
      paintPlot(cv, e.clientX - r.left, e.clientY - r.top);
    });
    cv.addEventListener('pointerleave', () => paintPlot(cv));
    new ResizeObserver(() => { if (cv.clientWidth) paintPlot(cv); }).observe(cv);
  }
  cv._plot = spec;
  paintPlot(cv);
}

function paintPlot(cv, hoverPx = null, hoverPy = 0) {
  const spec = cv._plot;
  const s = setupCanvas(cv.id);
  if (!s) return;
  const { ctx, w, h, colors } = s;
  const pad = { l: 66, r: 16, t: 14, b: 26 };
  const pw = w - pad.l - pad.r;
  const ph = h - pad.t - pad.b;
  const fx = (v) => (spec.xLog ? Math.log10(Math.max(1e-30, v)) : v);
  const fy = (v) => (spec.yLog ? Math.log10(Math.max(1e-30, v)) : v);

  let [x0, x1, y0, y1] = [Infinity, -Infinity, Infinity, -Infinity];
  for (const c of spec.series) {
    for (let i = 0; i < c.xs.length; i++) {
      const x = fx(c.xs[i]);
      const y = fy(c.ys[i]);
      if (!Number.isFinite(x) || !Number.isFinite(y)) continue;
      x0 = Math.min(x0, x); x1 = Math.max(x1, x);
      y0 = Math.min(y0, y); y1 = Math.max(y1, y);
    }
  }
  if (!Number.isFinite(y0)) return;
  for (const l of spec.levels || []) { y0 = Math.min(y0, fy(l.y)); y1 = Math.max(y1, fy(l.y)); }
  const bars = spec.series.find((c) => c.bars);
  const margin = (y1 - y0) * 0.08 || Math.abs(y1) * 0.1 || 1;
  y0 = bars ? 0 : y0 - margin;
  y1 += margin;
  const barWidth = bars && bars.xs.length > 1 ? bars.xs[1] - bars.xs[0] : 0;
  x0 -= barWidth / 2; x1 += barWidth / 2;
  // Limits belong in the picture unless they would squeeze the bars into a line.
  if (bars) {
    const [from, to, room] = [x0, x1, (x1 - x0) * 1.5];
    for (const { x } of spec.marks || []) {
      if (x > from - room && x < to + room) { x0 = Math.min(x0, x - room * 0.05); x1 = Math.max(x1, x + room * 0.05); }
    }
  }
  if (x1 <= x0) x1 = x0 + 1;
  const px = (v) => pad.l + ((fx(v) - x0) / (x1 - x0)) * pw;
  const py = (v) => pad.t + ((y1 - fy(v)) / (y1 - y0)) * ph;

  const showY = (v, digits = 3) => (spec.yUnit === 'dB' || spec.yUnit === '°' ? `${+v.toFixed(1)}${spec.yUnit === 'dB' ? ' dB' : '°'}` : formatEngUnit(v, spec.yUnit, digits));
  const showX = (v, digits = 3) => (spec.xUnit === '°C' ? `${+v.toPrecision(4)} °C` : formatEngUnit(v, spec.xUnit, digits));

  ctx.font = FONT_MONO;
  ctx.lineWidth = 1;
  ctx.strokeStyle = colors.grid;
  ctx.fillStyle = colors.axis;
  const line = (ax, ay, bx, by) => { ctx.beginPath(); ctx.moveTo(ax, ay); ctx.lineTo(bx, by); ctx.stroke(); };
  // Less than a decade has at most one power of ten in it, which is no axis at all.
  const logTicks = (lo, hi) => {
    const t = computeLogTicks(10 ** lo, 10 ** hi);
    return t.length >= 2 ? t : compute125Ticks(10 ** lo, 10 ** hi, 4);
  };
  const yTicks = (spec.yLog ? logTicks(y0, y1) : compute125Ticks(y0, y1, Math.max(3, ph / 44))).filter((t) => !bars || Number.isInteger(t));
  ctx.textAlign = 'right';
  ctx.textBaseline = 'middle';
  for (const t of yTicks) {
    const y = Math.round(py(t)) + 0.5;
    line(pad.l, y, pad.l + pw, y);
    ctx.fillText(showY(t), pad.l - 7, y);
  }
  ctx.textAlign = 'center';
  ctx.textBaseline = 'top';
  for (const t of spec.xLog ? logTicks(x0, x1) : compute125Ticks(x0, x1, Math.max(3, pw / 92))) {
    const x = Math.round(px(t)) + 0.5;
    line(x, pad.t, x, pad.t + ph);
    if (x > pad.l + 14 && x < pad.l + pw - 14) ctx.fillText(showX(t), x, pad.t + ph + 8);
  }
  ctx.strokeStyle = colors.border;
  ctx.strokeRect(pad.l + 0.5, pad.t + 0.5, pw, ph);

  ctx.save();
  ctx.strokeStyle = colors.axis;
  ctx.setLineDash([4, 4]);
  ctx.textAlign = 'left';
  ctx.textBaseline = 'bottom';
  for (const l of spec.levels || []) {
    const y = Math.round(py(l.y)) + 0.5;
    line(pad.l, y, pad.l + pw, y);
    ctx.fillText(l.label, pad.l + 6, y - 2);
  }
  ctx.textBaseline = 'top';
  for (const m of spec.marks || []) {
    if (m.x == null || fx(m.x) < x0 || fx(m.x) > x1) continue;
    const x = Math.round(px(m.x)) + 0.5;
    line(x, pad.t, x, pad.t + ph);
    const left = x + 6 + ctx.measureText(m.label).width > pad.l + pw;
    ctx.textAlign = left ? 'right' : 'left';
    ctx.fillText(m.label, left ? x - 5 : x + 5, pad.t + 5);
  }
  ctx.restore();

  ctx.save();
  ctx.beginPath();
  ctx.rect(pad.l, pad.t, pw, ph);
  ctx.clip();
  ctx.lineWidth = 1.6;
  ctx.lineJoin = 'round';
  const color = (c) => (c.dashed ? colors.axis : plotColor(c.color ?? 0));
  for (const c of spec.series) {
    ctx.strokeStyle = ctx.fillStyle = color(c);
    ctx.globalAlpha = c.faint ? 0.45 : 1;
    ctx.setLineDash(c.dashed ? [5, 4] : []);
    if (c.bars) {
      const bw = (barWidth / (x1 - x0)) * pw;
      for (let i = 0; i < c.xs.length; i++) ctx.fillRect(px(c.xs[i]) - bw / 2 + 1, py(c.ys[i]), Math.max(1, bw - 2), py(0) - py(c.ys[i]));
      continue;
    }
    ctx.beginPath();
    for (let i = 0; i < c.xs.length; i++) ctx[i ? 'lineTo' : 'moveTo'](px(c.xs[i]), py(c.ys[i]));
    ctx.stroke();
  }
  ctx.restore();

  if (hoverPx == null || hoverPx < pad.l || hoverPx > pad.l + pw) return;
  const at = x0 + ((hoverPx - pad.l) / pw) * (x1 - x0);
  const rows = [];
  let snap = null;
  for (const c of spec.series) {
    let best = 0;
    const far = spec.loop
      ? (i) => Math.hypot(px(c.xs[i]) - hoverPx, py(c.ys[i]) - hoverPy)
      : (i) => Math.abs(fx(c.xs[i]) - at);
    for (let i = 1, least = far(0); i < c.xs.length; i++) {
      const d = far(i);
      if (d < least) { least = d; best = i; }
    }
    snap ??= c.xs[best];
    rows.push({ color: color(c), text: `${spec.series.length > 1 ? `${c.name}  ` : ''}${bars ? `${c.ys[best]} ${c.ys[best] === 1 ? 'run' : 'runs'}` : showY(c.ys[best], 4)}`, y: py(c.ys[best]), x: px(c.xs[best]) });
  }
  ctx.strokeStyle = colors.axis;
  line(px(snap), pad.t, px(snap), pad.t + ph);
  for (const r of rows) {
    ctx.fillStyle = r.color;
    ctx.beginPath();
    ctx.arc(r.x, r.y, 3, 0, Math.PI * 2);
    ctx.fill();
  }
  ctx.font = FONT_MONO_LG;
  const lines = [{ color: colors.ink, text: showX(snap, 4) }, ...rows];
  const bw = Math.max(...lines.map((r) => ctx.measureText(r.text).width)) + 18;
  const bh = lines.length * 16 + 10;
  const bx = px(snap) + 12 + bw > w - pad.r ? px(snap) - 12 - bw : px(snap) + 12;
  ctx.fillStyle = colors.panel;
  ctx.strokeStyle = colors.border;
  ctx.fillRect(bx, pad.t + 8, bw, bh);
  ctx.strokeRect(bx + 0.5, pad.t + 8.5, bw, bh);
  ctx.textAlign = 'left';
  ctx.textBaseline = 'middle';
  lines.forEach((r, i) => { ctx.fillStyle = r.color; ctx.fillText(r.text, bx + 9, pad.t + 8 + 5 + 8 + i * 16); });
}
