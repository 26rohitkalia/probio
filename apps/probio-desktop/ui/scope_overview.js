/**
 * The whole run in miniature under the plot, with a window on the part in view. Shown while there is
 * more to the run than what is on screen, or events to find in it.
 */

import { columnStarts, envelopeIndex, rangeExtremes } from './waveform_envelope.js';

export const OVERVIEW_H = 26;
const EDGE = 6; // how close to an end of the window counts as on it

export class ScopeOverview {
  constructor(scope) {
    this.scope = scope;
    this.canvas = document.createElement('canvas');
    this.key = '';
    this.shown = false;
  }

  /** The run and the view share of it, or null when there is nothing to show. */
  _view() {
    const { summary, liveActive, fullPlot, xMin, xMax } = this.scope;
    if (!summary || summary.is_complex || liveActive || !fullPlot || fullPlot.x.length < 3) return null;
    const [from, to] = [summary.x_min, summary.x_max];
    const span = to - from;
    if (!(span > 0)) return null;
    return { from, span, a: Math.max(0, (xMin - from) / span), b: Math.min(1, (xMax - from) / span) };
  }

  /** Decide whether to show, giving the strip its room under the time axis. True if that changed. */
  sync() {
    const v = this._view();
    const want = !!v && (v.b - v.a < 0.985 || this.scope.events.length > 0);
    if (want === this.shown) return false;
    this.shown = want;
    this.scope.pad.bottom = 26 + (want ? OVERVIEW_H + 6 : 0);
    return true;
  }

  rect() {
    const pr = this.scope.plotRect();
    return { x: pr.x, y: this.scope.height - OVERVIEW_H - 3, w: pr.w, h: OVERVIEW_H };
  }

  /** The traces only change with the run, the channels or the size, so they are drawn once. */
  _traces(r) {
    const { scope } = this;
    const { x, traces } = scope.fullPlot;
    const list = scope.visibleTraces.filter((t) => scope.isTraceVisible(t.name) && traces.has(t.name));
    const key = `${r.w}|${scope.dpr}|${list.map((t) => t.name + t.color).join()}`;
    if (key === this.key && this.x === x) return;
    this.key = key;
    this.x = x;
    const cols = Math.max(1, Math.floor(r.w));
    this.canvas.width = Math.round(r.w * scope.dpr);
    this.canvas.height = Math.round(r.h * scope.dpr);
    const ctx = this.canvas.getContext('2d');
    ctx.setTransform(scope.dpr, 0, 0, scope.dpr, 0, 0);
    ctx.lineWidth = 1;
    const x0 = x[0];
    const perCol = (x[x.length - 1] - x0) / cols;
    const starts = columnStarts(x, 0, x.length, cols, (c) => x0 + c * perCol);
    const found = [-1, -1];
    for (const t of list) {
      const y = traces.get(t.name);
      const levels = envelopeIndex(y, y.length);
      rangeExtremes(y, levels, 0, y.length, found);
      if (found[0] < 0) continue;
      const [lo, hi] = [y[found[0]], y[found[1]]];
      const flat = !(hi > lo);
      const at = (v) => (flat ? r.h / 2 : 3 + (1 - (v - lo) / (hi - lo)) * (r.h - 6));
      ctx.strokeStyle = t.color;
      ctx.globalAlpha = 0.7;
      ctx.beginPath();
      let started = false;
      for (let c = 0; c < cols; c++) {
        if (starts[c] === starts[c + 1]) continue;
        rangeExtremes(y, levels, starts[c], starts[c + 1], found);
        const [l, h] = found;
        if (l < 0) continue;
        ctx[started ? 'lineTo' : 'moveTo'](c + 0.5, at(y[Math.min(l, h)]));
        if (l !== h) ctx.lineTo(c + 0.5, at(y[Math.max(l, h)]));
        started = true;
      }
      ctx.stroke();
    }
  }

  draw(ctx, tok) {
    const v = this.shown && this._view();
    if (!v) return;
    const r = this.rect();
    this._traces(r);
    ctx.save();
    ctx.fillStyle = tok.well;
    ctx.fillRect(r.x, r.y, r.w, r.h);
    ctx.drawImage(this.canvas, r.x, r.y, r.w, r.h);
    const [a, b] = [r.x + v.a * r.w, r.x + v.b * r.w];
    ctx.fillStyle = tok.bg;
    ctx.globalAlpha = 0.62;
    ctx.fillRect(r.x, r.y, Math.max(0, a - r.x), r.h);
    ctx.fillRect(b, r.y, Math.max(0, r.x + r.w - b), r.h);
    ctx.globalAlpha = 1;
    ctx.fillStyle = tok.amber;
    const { events, eventAt } = this.scope;
    let last = -Infinity;
    for (let i = 0; i < events.length; i++) {
      const x = Math.round(r.x + ((events[i].t0 - v.from) / v.span) * r.w);
      const now = i === eventAt;
      if (!now && x - last < 2) continue; // thousands of events would only draw over each other
      ctx.fillRect(x, now ? r.y : r.y + r.h - 5, now ? 2 : 1, now ? r.h : 5);
      last = x;
    }
    ctx.strokeStyle = tok.border;
    ctx.strokeRect(r.x + 0.5, r.y + 0.5, r.w - 1, r.h - 1);
    ctx.strokeStyle = tok.ink3;
    ctx.strokeRect(Math.round(a) + 0.5, r.y + 0.5, Math.max(4, Math.round(b - a)) - 1, r.h - 1);
    ctx.restore();
  }

  /** What is under the pointer: an end of the window, the window, or the run around it. */
  hit(sx, sy) {
    const v = this.shown && this._view();
    if (!v) return null;
    const r = this.rect();
    if (sy < r.y - 2 || sx < r.x - EDGE || sx > r.x + r.w + EDGE) return null;
    const [a, b] = [r.x + v.a * r.w, r.x + v.b * r.w];
    const grip = Math.min(EDGE, Math.max(2, (b - a) / 3));
    if (Math.abs(sx - a) <= grip) return 'from';
    if (Math.abs(sx - b) <= grip) return 'to';
    return sx > a && sx < b ? 'window' : 'run';
  }

  /** The view after dragging `what` from `start` to `sx`. `view` is the one the drag began with. */
  drag(what, start, sx, view) {
    const v = this._view();
    const per = v.span / this.rect().w;
    const by = (sx - start) * per;
    let [lo, hi] = view;
    const least = v.span * 1e-6;
    if (what === 'from') lo = Math.min(Math.max(v.from, lo + by), hi - least);
    else if (what === 'to') hi = Math.max(Math.min(v.from + v.span, hi + by), lo + least);
    else {
      const shift = Math.max(v.from - lo, Math.min(v.from + v.span - hi, by));
      lo += shift;
      hi += shift;
    }
    return [lo, hi];
  }

  /** The view of the same width around a point of the strip. */
  centredOn(sx, view) {
    const v = this._view();
    const r = this.rect();
    const width = Math.min(v.span, view[1] - view[0]);
    const lo = v.from + ((sx - r.x) / r.w) * v.span - width / 2;
    const from = Math.max(v.from, Math.min(v.from + v.span - width, lo));
    return [from, from + width];
  }
}
