/** Shared by the instrument views: net pickers, number entry and plots. */

import { isUnnamedNet } from './interaction.js';
import { FONT_MONO, FONT_MONO_LG, FONT_MONO_STRONG } from './canvas_type.js';
import { compute125Ticks, computeLogTicks, formatEngUnit } from './scope_canvas.js';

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

export function defaultTargetNet(state) {
  const nets = getSchematicNets(state);
  if (!nets.length) return '';
  for (const p of state.probedNets || []) {
    if (nets.some((n) => n.name === p)) return p;
  }
  return nets[0].name;
}

export function netSelectOptions(state, selected) {
  const nets = getSchematicNets(state);
  if (!nets.length) return '<option value="">(no nets)</option>';
  return nets
    .map((n) => `<option value="${escapeHtml(n.name)}" ${n.name === selected ? 'selected' : ''}>${escapeHtml(n.name)}</option>`)
    .join('');
}

export function metricSelectOptions(selected = 'rms') {
  return [
    ['rms', 'RMS'],
    ['vpp', 'Vpp'],
    ['max', 'Max'],
    ['min', 'Min'],
    ['avg', 'DC / Avg'],
  ]
    .map(([v, l]) => `<option value="${v}" ${v === selected ? 'selected' : ''}>${l}</option>`)
    .join('');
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

export function arrayMinMax(arr) {
  let min = Infinity;
  let max = -Infinity;
  for (let i = 0; i < arr.length; i++) {
    const v = arr[i];
    if (!Number.isFinite(v)) continue;
    if (v < min) min = v;
    if (v > max) max = v;
  }
  if (!Number.isFinite(min) || !Number.isFinite(max)) return [0, 1];
  return [min, max];
}

export function setupCanvas(id, defaultH = 220) {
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

export function drawLineCanvas(id, xs, ys, color, xUnit, yUnit, opts = {}) {
  if (!xs.length || !ys.length) return;
  const s = setupCanvas(id);
  if (!s) return;
  const { ctx, w, h, colors } = s;
  const pad = { l: 62, r: 16, t: 14, b: 26 };
  const pw = w - pad.l - pad.r, ph = h - pad.t - pad.b;
  const [xMin, xMaxRaw] = arrayMinMax(xs);
  const xMax = xMaxRaw > xMin ? xMaxRaw : xMin + 1;
  let [yMin, yMax] = arrayMinMax(ys);
  if (opts.refLineY != null && Number.isFinite(opts.refLineY)) {
    yMin = Math.min(yMin, opts.refLineY);
    yMax = Math.max(yMax, opts.refLineY);
  }
  if (opts.ghostYs && opts.ghostYs.length) {
    const [gyMin, gyMax] = arrayMinMax(opts.ghostYs);
    yMin = Math.min(yMin, gyMin);
    yMax = Math.max(yMax, gyMax);
  }
  if (Math.abs(yMax - yMin) < 1e-9) { yMin -= 1; yMax += 1; }

  ctx.save();
  ctx.strokeStyle = colors.grid;
  ctx.setLineDash([2, 4]);
  for (let i = 1; i < 4; i++) {
    const py = Math.round(pad.t + (i / 4) * ph) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad.l, py); ctx.lineTo(pad.l + pw, py); ctx.stroke();
  }
  for (let i = 1; i < 5; i++) {
    const px = Math.round(pad.l + (i / 5) * pw) + 0.5;
    ctx.beginPath(); ctx.moveTo(px, pad.t); ctx.lineTo(px, pad.t + ph); ctx.stroke();
  }
  ctx.restore();
  ctx.strokeStyle = colors.border;
  ctx.strokeRect(pad.l + 0.5, pad.t + 0.5, pw, ph);

  if (opts.refLineY != null && Number.isFinite(opts.refLineY)) {
    const ry = pad.t + ph - ((opts.refLineY - yMin) / (yMax - yMin)) * ph;
    ctx.save();
    ctx.strokeStyle = '#F87171';
    ctx.setLineDash([5, 4]);
    ctx.lineWidth = 1.4;
    ctx.beginPath();
    ctx.moveTo(pad.l, ry);
    ctx.lineTo(pad.l + pw, ry);
    ctx.stroke();
    if (opts.refLineLabel) {
      ctx.fillStyle = '#F87171';
      ctx.font = FONT_MONO_STRONG;
      ctx.fillText(opts.refLineLabel, pad.l + 8, ry - 5);
    }
    ctx.restore();
  }

  if (opts.ghostXs && opts.ghostYs && opts.ghostXs.length && opts.ghostYs.length) {
    ctx.save();
    ctx.strokeStyle = color;
    ctx.globalAlpha = 0.42;
    ctx.setLineDash([5, 4]);
    ctx.lineWidth = 1.4;
    ctx.beginPath();
    const gn = Math.min(opts.ghostXs.length, opts.ghostYs.length);
    for (let i = 0; i < gn; i++) {
      const px = pad.l + ((opts.ghostXs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
      const py = pad.t + ph - ((opts.ghostYs[i] - yMin) / (yMax - yMin)) * ph;
      if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
    }
    ctx.stroke();
    ctx.restore();
  }

  ctx.save();
  ctx.beginPath();
  for (let i = 0; i < ys.length; i++) {
    const px = pad.l + ((xs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
    const py = pad.t + ph - ((ys[i] - yMin) / (yMax - yMin)) * ph;
    if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
  }
  ctx.lineTo(pad.l + pw, pad.t + ph);
  ctx.lineTo(pad.l, pad.t + ph);
  ctx.closePath();
  ctx.fillStyle = color;
  ctx.globalAlpha = 0.06;
  ctx.fill();
  ctx.restore();

  ctx.strokeStyle = color;
  ctx.lineWidth = 1.85;
  ctx.lineJoin = 'round';
  ctx.beginPath();
  for (let i = 0; i < ys.length; i++) {
    const px = pad.l + ((xs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
    const py = pad.t + ph - ((ys[i] - yMin) / (yMax - yMin)) * ph;
    if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
  }
  ctx.stroke();

  const fmtY = (v) => opts.yLog10 ? formatEngUnit(Math.pow(10, v), yUnit) : `${v.toFixed(1)} ${yUnit}`;
  const fmtX = (v) => opts.xLog10 ? formatEngUnit(Math.pow(10, v), xUnit) : opts.xEng ? formatEngUnit(v, xUnit) : `${v.toFixed(1)} ${xUnit}`;
  ctx.fillStyle = colors.axis;
  ctx.font = FONT_MONO;
  ctx.fillText(fmtY(yMax), 4, pad.t + 9);
  ctx.fillText(fmtY((yMax + yMin) * 0.5), 4, pad.t + ph * 0.5 + 3);
  ctx.fillText(fmtY(yMin), 4, pad.t + ph);
  ctx.fillText(fmtX(xMin), pad.l, h - 7);
  ctx.textAlign = 'right';
  ctx.fillText(fmtX(xMax), w - pad.r, h - 7);
  ctx.textAlign = 'left';
}

export function drawSpaghettiCanvas(id, xs, runs, color) {
  if (!xs.length || !runs.length) return;
  const s = setupCanvas(id);
  if (!s) return;
  const { ctx, w, h, colors } = s;
  const pad = { l: 58, r: 14, t: 14, b: 22 };
  const pw = w - pad.l - pad.r, ph = h - pad.t - pad.b;
  const [xMin, xMaxRaw] = arrayMinMax(xs);
  const xMax = xMaxRaw > xMin ? xMaxRaw : xMin + 1;
  let yMin = Infinity, yMax = -Infinity;
  for (const r of runs) {
    for (let i = 0; i < r.length; i++) {
      const v = r[i];
      if (v < yMin) yMin = v;
      if (v > yMax) yMax = v;
    }
  }
  if (!Number.isFinite(yMin) || Math.abs(yMax - yMin) < 1e-9) { yMin = 0; yMax = 5; }

  ctx.save();
  ctx.strokeStyle = colors.grid;
  ctx.setLineDash([2, 4]);
  for (let i = 1; i < 4; i++) {
    const py = Math.round(pad.t + (i / 4) * ph) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad.l, py); ctx.lineTo(pad.l + pw, py); ctx.stroke();
  }
  ctx.restore();
  ctx.strokeStyle = colors.border;
  ctx.strokeRect(pad.l + 0.5, pad.t + 0.5, pw, ph);

  ctx.strokeStyle = color;
  ctx.lineWidth = 1.15;
  ctx.globalAlpha = 0.36;
  for (const r of runs) {
    ctx.beginPath();
    for (let i = 0; i < r.length; i++) {
      const px = pad.l + ((xs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
      const py = pad.t + ph - ((r[i] - yMin) / (yMax - yMin)) * ph;
      if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
    }
    ctx.stroke();
  }
  ctx.globalAlpha = 1;
  ctx.fillStyle = colors.axis;
  ctx.font = FONT_MONO;
  ctx.fillText(formatEngUnit(yMax, 'V'), 4, pad.t + 9);
  ctx.fillText(formatEngUnit(yMin, 'V'), 4, pad.t + ph);
}

export function drawMultiCurveCanvas(id, curves, xLabel, yLabel) {
  if (!curves.length) return;
  const s = setupCanvas(id, 300);
  if (!s) return;
  const { ctx, w, h, colors } = s;
  const pad = { l: 62, r: 16, t: 16, b: 28 };
  const pw = w - pad.l - pad.r, ph = h - pad.t - pad.b;
  let xMin = Infinity, xMax = -Infinity, yMin = Infinity, yMax = -Infinity;
  for (const c of curves) {
    for (let i = 0; i < c.xs.length; i++) { if (c.xs[i] < xMin) xMin = c.xs[i]; if (c.xs[i] > xMax) xMax = c.xs[i]; }
    for (let i = 0; i < c.ys.length; i++) { if (c.ys[i] < yMin) yMin = c.ys[i]; if (c.ys[i] > yMax) yMax = c.ys[i]; }
  }
  if (!Number.isFinite(yMin) || !Number.isFinite(yMax) || Math.abs(yMax - yMin) < 1e-9) {
    yMin = 0; yMax = 10;
  } else if (yMin > 0) {
    yMin = 0;
  }

  ctx.save();
  ctx.strokeStyle = colors.grid;
  ctx.setLineDash([2, 4]);
  for (let i = 1; i < 5; i++) {
    const py = Math.round(pad.t + (i / 5) * ph) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad.l, py); ctx.lineTo(pad.l + pw, py); ctx.stroke();
  }
  ctx.restore();
  ctx.strokeStyle = colors.zero;
  if (xMin < 0 && xMax > 0) {
    const zx = Math.round(pad.l + ((0 - xMin) / (xMax - xMin)) * pw) + 0.5;
    ctx.beginPath(); ctx.moveTo(zx, pad.t); ctx.lineTo(zx, pad.t + ph); ctx.stroke();
  }
  if (yMin < 0 && yMax > 0) {
    const zy = Math.round(pad.t + ph - ((0 - yMin) / (yMax - yMin)) * ph) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad.l, zy); ctx.lineTo(pad.l + pw, zy); ctx.stroke();
  }
  ctx.strokeStyle = colors.border;
  ctx.strokeRect(pad.l + 0.5, pad.t + 0.5, pw, ph);

  for (const c of curves) {
    ctx.strokeStyle = c.color;
    ctx.lineWidth = 2.0;
    ctx.lineJoin = 'round';
    ctx.beginPath();
    for (let i = 0; i < c.ys.length; i++) {
      const px = pad.l + ((c.xs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
      const py = pad.t + ph - ((c.ys[i] - yMin) / Math.max(1e-12, yMax - yMin)) * ph;
      if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
    }
    ctx.stroke();
  }

  ctx.fillStyle = colors.axis;
  ctx.font = FONT_MONO;
  ctx.fillText(`${yMax.toFixed(1)} ${yLabel}`, 4, pad.t + 9);
  ctx.fillText(`${yMin.toFixed(1)}`, 4, pad.t + ph);
  ctx.fillText(`${xMin.toFixed(1)}`, pad.l, h - 8);
  ctx.textAlign = 'right';
  ctx.fillText(`${xMax.toFixed(1)} ${xLabel}`, w - pad.r, h - 8);
  ctx.textAlign = 'left';
}

export function drawHistogramCanvas(id, samples, color) {
  if (!samples.length) return;
  const s = setupCanvas(id);
  if (!s) return;
  const { ctx, w, h, colors } = s;
  const bins = 20;
  const [lo, hi] = arrayMinMax(samples);
  const counts = new Array(bins).fill(0);
  for (let i = 0; i < samples.length; i++) {
    const idx = Math.min(bins - 1, Math.floor(((samples[i] - lo) / Math.max(1e-12, hi - lo)) * bins));
    counts[idx]++;
  }
  const [, maxC] = arrayMinMax(counts);
  const denom = Math.max(1, maxC);
  const pad = 24;
  const bw = (w - pad * 2) / bins;

  ctx.save();
  ctx.strokeStyle = colors.grid;
  ctx.setLineDash([2, 4]);
  for (let i = 1; i < 4; i++) {
    const py = Math.round(pad + (i / 4) * (h - pad * 2)) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad, py); ctx.lineTo(w - pad, py); ctx.stroke();
  }
  ctx.restore();

  ctx.fillStyle = color;
  ctx.globalAlpha = 0.85;
  for (let i = 0; i < bins; i++) {
    const bh = (counts[i] / denom) * (h - pad * 2);
    if (bh <= 0.5) continue;
    ctx.fillRect(pad + i * bw + 1.5, h - pad - bh, Math.max(2, bw - 3), bh);
  }
  ctx.globalAlpha = 1;
  ctx.strokeStyle = colors.border;
  ctx.beginPath();
  ctx.moveTo(pad, h - pad + 0.5);
  ctx.lineTo(w - pad, h - pad + 0.5);
  ctx.stroke();

  ctx.fillStyle = colors.axis;
  ctx.font = FONT_MONO;
  ctx.fillText(lo.toFixed(3), pad, h - 6);
  ctx.textAlign = 'right';
  ctx.fillText(hi.toFixed(3), w - pad, h - 6);
  ctx.textAlign = 'left';
}

export function drawXYCanvas(id, xs, ys, color, xLabel, yLabel) {
  if (!xs.length || !ys.length) return;
  const s = setupCanvas(id, 270);
  if (!s) return;
  const { ctx, w, h, colors } = s;
  const pad = 34;
  const pw = w - pad * 2, ph = h - pad * 2;
  const [xMin, xMax] = arrayMinMax(xs);
  const [yMin, yMax] = arrayMinMax(ys);
  const xSpan = Math.max(1e-9, xMax - xMin);
  const ySpan = Math.max(1e-9, yMax - yMin);

  ctx.strokeStyle = colors.border;
  ctx.strokeRect(pad + 0.5, pad + 0.5, pw, ph);
  ctx.strokeStyle = colors.zero;
  ctx.beginPath();
  ctx.moveTo(pad, pad + ph * 0.5); ctx.lineTo(pad + pw, pad + ph * 0.5);
  ctx.moveTo(pad + pw * 0.5, pad); ctx.lineTo(pad + pw * 0.5, pad + ph);
  ctx.stroke();

  ctx.strokeStyle = color;
  ctx.lineWidth = 2.1;
  ctx.lineJoin = 'round';
  ctx.beginPath();
  for (let i = 0; i <= xs.length; i++) {
    const k = i % xs.length;
    const px = pad + ((xs[k] - xMin) / xSpan) * pw;
    const py = pad + ph - ((ys[k] - yMin) / ySpan) * ph;
    if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
  }
  ctx.stroke();

  ctx.fillStyle = colors.axis;
  ctx.font = FONT_MONO;
  ctx.fillText(yLabel, pad + pw * 0.5 + 6, pad + 12);
  ctx.textAlign = 'right';
  ctx.fillText(xLabel, pad + pw - 6, pad + ph * 0.5 - 6);
  ctx.textAlign = 'left';
}

export function setBadge(id, text, tone = 'ok') {
  const el = document.getElementById(id);
  if (!el) return;
  el.textContent = text;
  el.classList.remove('ok', 'warn', 'err');
  el.classList.add(tone);
}

/**
 * Plot with round-number axes and a readout under the pointer.
 * spec: { series: [{ name, color, xs, ys }], xLog, yLog, xUnit, yUnit, marks: [{ x, label }], levels: [{ y, label }] }
 */
export function drawPlot(id, spec) {
  const cv = document.getElementById(id);
  if (!cv) return;
  if (!cv._plot) {
    cv.addEventListener('pointermove', (e) => paintPlot(cv, e.clientX - cv.getBoundingClientRect().left));
    cv.addEventListener('pointerleave', () => paintPlot(cv));
    new ResizeObserver(() => { if (cv.clientWidth) paintPlot(cv); }).observe(cv);
  }
  cv._plot = spec;
  paintPlot(cv);
}

function paintPlot(cv, hoverPx = null) {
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
  const margin = (y1 - y0) * 0.08 || Math.abs(y1) * 0.1 || 1;
  y0 -= margin; y1 += margin;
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
  const yTicks = spec.yLog ? logTicks(y0, y1) : compute125Ticks(y0, y1, Math.max(3, ph / 44));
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
  for (const c of spec.series) {
    ctx.strokeStyle = c.color;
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
    for (let i = 1; i < c.xs.length; i++) if (Math.abs(fx(c.xs[i]) - at) < Math.abs(fx(c.xs[best]) - at)) best = i;
    snap ??= c.xs[best];
    rows.push({ color: c.color, text: `${spec.series.length > 1 ? `${c.name}  ` : ''}${showY(c.ys[best], 4)}`, y: py(c.ys[best]), x: px(c.xs[best]) });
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
