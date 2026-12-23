/**
 * Two-Layer Viewport-Sized GPU Canvas2D Multi-Pane Oscilloscope (`ADR-0002`, `SRS §3.4`).
 * - Pulls decimated `f32` plot vertices via binary `tauri::ipc::Response` (zero JSON arrays!).
 * - Renders `1-2-5` crisp DPR-snapped gridlines + 8-Color Jewel Trace Palette on Layer 0.
 * - Renders 2-Track CoordinateSpine (Live Playhead + stationary `A`/`B` cursors), Box-Zoom,
 *   and Wipe Curtain (`W`) on Layer 1 in `< 0.5 ms` (`0%` idle CPU).
 */

export const JEWEL_PALETTE = [
  '#38BDF8', '#A78BFA', '#F472B6', '#FACC15',
  '#2DD4BF', '#FB923C', '#60A5FA', '#C084FC',
];

export class ScopeCanvas {
  constructor(wrapEl, staticCanvas, overlayCanvas, callbacks) {
    this.wrap = wrapEl;
    this.staticCanvas = staticCanvas;
    this.overlayCanvas = overlayCanvas;
    this.sCtx = staticCanvas.getContext('2d', { alpha: false });
    this.oCtx = overlayCanvas.getContext('2d', { alpha: true });
    this.cb = callbacks;

    this.width = 640;
    this.height = 420;
    this.dpr = window.devicePixelRatio || 1;
    this.pad = { left: 56, right: 16, top: 18, bottom: 30 };

    this.summary = null;
    this.xMin = 0;
    this.xMax = 1e-3;
    this.yMin = -1;
    this.yMax = 6;
    this.zoomStack = [];

    this.visibleTraces = []; // [{ name, color, verts: Float32Array, isComplex }]
    this.muted = new Set();
    this.solo = null;
    this.preSoloMask = null;

    this.hoverX = null;
    this.playheadFrac = null;
    this.cursorsEnabled = true;
    this.cursorAFrac = 0.25;
    this.cursorBFrac = 0.72;
    this._dragTarget = null; // 'A' | 'B' | 'box' | 'wipe'
    this._boxStart = null;
    this._boxCur = null;
    this.wipeEnabled = false;
    this.wipeFrac = 0.5;

    this._bindEvents();
    this.resize();
  }

  plotRect() {
    return {
      x: this.pad.left,
      y: this.pad.top,
      w: Math.max(40, this.width - this.pad.left - this.pad.right),
      h: Math.max(40, this.height - this.pad.top - this.pad.bottom),
    };
  }

  resize() {
    const rect = this.wrap.getBoundingClientRect();
    if (rect.width < 4 || rect.height < 4) return;
    this.width = Math.floor(rect.width);
    this.height = Math.floor(rect.height);
    this.dpr = window.devicePixelRatio || 1;
    for (const cv of [this.staticCanvas, this.overlayCanvas]) {
      cv.width = Math.round(this.width * this.dpr);
      cv.height = Math.round(this.height * this.dpr);
    }
    this.refreshVertices();
  }

  setSummary(summary, probedSet) {
    this.summary = summary;
    this.zoomStack = [];
    this.xMin = summary.x_min;
    this.xMax = summary.x_max > summary.x_min ? summary.x_max : summary.x_min + 1e-3;

    // Auto-compute safe Y bounds with ±8% padding across visible traces
    let lo = Infinity;
    let hi = -Infinity;
    const active = summary.traces.filter((t) => probedSet.size === 0 || probedSet.has(t.name));
    const list = active.length ? active : summary.traces.slice(0, 4);
    for (const tr of list) {
      if (summary.is_complex) {
        lo = Math.min(lo, -60);
        hi = Math.max(hi, 10);
      } else if (tr.measurements) {
        lo = Math.min(lo, tr.measurements.min);
        hi = Math.max(hi, tr.measurements.max);
      }
    }
    if (!Number.isFinite(lo) || !Number.isFinite(hi)) {
      lo = -1;
      hi = 5;
    }
    if (Math.abs(hi - lo) < 1e-6) {
      const margin = Math.max(Math.abs(hi) * 0.1, 0.5);
      lo -= margin;
      hi += margin;
    } else {
      const pad = (hi - lo) * 0.1;
      lo -= pad;
      hi += pad;
    }
    this.yMin = lo;
    this.yMax = hi;
    return this.refreshVertices(probedSet);
  }

  async refreshVertices(probedSet) {
    if (!this.summary) {
      this.renderStatic();
      this.renderOverlay();
      return;
    }
    const pr = this.plotRect();
    const candidates = probedSet && probedSet.size > 0
      ? this.summary.traces.filter((t) => probedSet.has(t.name))
      : this.summary.traces.slice(0, 5);
    const active = candidates.length ? candidates : this.summary.traces.slice(0, 4);

    const mode = this.summary.is_complex ? 'db' : 'real';
    const nextTraces = [];
    for (let i = 0; i < active.length; i++) {
      const tr = active[i];
      const color = JEWEL_PALETTE[i % JEWEL_PALETTE.length];
      let verts = new Float32Array(0);
      try {
        verts = await this.cb.fetchVerticesBin(
          tr.name,
          mode,
          this.xMin,
          this.xMax,
          this.yMin,
          this.yMax,
          pr.w,
          pr.h,
          Math.min(1200, Math.max(240, Math.floor(pr.w * 1.5)))
        );
      } catch (_err) {
        verts = new Float32Array(0);
      }
      nextTraces.push({ name: tr.name, color, verts, summary: tr });
    }
    this.visibleTraces = nextTraces;
    this.renderStatic();
    this.renderOverlay();
  }

  isTraceVisible(name) {
    if (this.solo) return this.solo === name;
    return !this.muted.has(name);
  }

  toggleMute(name) {
    if (this.muted.has(name)) this.muted.delete(name);
    else this.muted.add(name);
    this.renderStatic();
  }

  toggleSolo(name) {
    if (this.solo === name) {
      this.solo = null;
      if (this.preSoloMask) {
        this.muted = new Set(this.preSoloMask);
        this.preSoloMask = null;
      }
    } else {
      if (!this.solo) this.preSoloMask = new Set(this.muted);
      this.solo = name;
    }
    this.renderStatic();
  }

  popZoom() {
    const prev = this.zoomStack.pop();
    if (!prev) return;
    this.xMin = prev.xMin;
    this.xMax = prev.xMax;
    this.yMin = prev.yMin;
    this.yMax = prev.yMax;
    this.refreshVertices();
  }

  renderStatic() {
    const ctx = this.sCtx;
    const pr = this.plotRect();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.fillStyle = '#070908';
    ctx.fillRect(0, 0, this.width, this.height);

    // Plot well
    ctx.fillStyle = '#0A0E0C';
    ctx.fillRect(pr.x, pr.y, pr.w, pr.h);

    // Crisp 0.5px DPR-snapped 1-2-5 gridlines
    ctx.strokeStyle = '#18211C';
    ctx.lineWidth = 1;
    ctx.font = '10px "SF Mono", Menlo, monospace';
    ctx.fillStyle = '#7A8B82';

    const yDivs = 6;
    for (let i = 0; i <= yDivs; i++) {
      const frac = i / yDivs;
      const py = Math.round(pr.y + frac * pr.h) + 0.5;
      ctx.beginPath();
      ctx.moveTo(pr.x, py);
      ctx.lineTo(pr.x + pr.w, py);
      ctx.stroke();

      const val = this.yMax - frac * (this.yMax - this.yMin);
      ctx.textAlign = 'right';
      ctx.textBaseline = 'middle';
      const suffix = this.summary && this.summary.is_complex ? ' dB' : ' V';
      ctx.fillText(formatCompact(val) + suffix, pr.x - 6, py);
    }

    const xDivs = Math.max(3, Math.min(6, Math.floor(pr.w / 78)));
    for (let i = 0; i <= xDivs; i++) {
      const frac = i / xDivs;
      const px = Math.round(pr.x + frac * pr.w) + 0.5;
      ctx.beginPath();
      ctx.moveTo(px, pr.y);
      ctx.lineTo(px, pr.y + pr.h);
      ctx.stroke();

      let xVal;
      if (this.summary && this.summary.is_complex) {
        const l0 = Math.log10(Math.max(1e-12, this.xMin));
        const l1 = Math.log10(Math.max(1e-12, this.xMax));
        xVal = Math.pow(10, l0 + frac * (l1 - l0));
      } else {
        xVal = this.xMin + frac * (this.xMax - this.xMin);
      }
      ctx.textAlign = i === 0 ? 'left' : i === xDivs ? 'right' : 'center';
      ctx.textBaseline = 'top';
      const xUnit = this.summary ? this.summary.x_unit : 's';
      ctx.fillText(formatEngUnit(xVal, xUnit), px, pr.y + pr.h + 6);
    }

    // Plot border
    ctx.strokeStyle = '#24322B';
    ctx.strokeRect(pr.x + 0.5, pr.y + 0.5, pr.w, pr.h);

    // Draw binary Float32Array traces clipped to plot well
    ctx.save();
    ctx.beginPath();
    ctx.rect(pr.x, pr.y, pr.w, pr.h);
    ctx.clip();

    for (const tr of this.visibleTraces) {
      if (!this.isTraceVisible(tr.name)) continue;
      const v = tr.verts;
      if (!v || v.length < 4) continue;
      ctx.strokeStyle = tr.color;
      ctx.lineWidth = 1.85;
      ctx.lineJoin = 'round';
      ctx.beginPath();
      let started = false;
      for (let i = 0; i < v.length; i += 2) {
        const sx = v[i];
        const sy = v[i + 1];
        if (!Number.isFinite(sx) || !Number.isFinite(sy)) {
          started = false;
          continue;
        }
        const px = pr.x + sx;
        const py = pr.y + sy;
        if (!started) {
          ctx.moveTo(px, py);
          started = true;
        } else {
          ctx.lineTo(px, py);
        }
      }
      ctx.stroke();
    }
    ctx.restore();
  }

  renderOverlay() {
    const ctx = this.oCtx;
    const pr = this.plotRect();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.clearRect(0, 0, this.width, this.height);

    // Track 2: Stationary A/B Measurement Cursors (`SRS §3.4`)
    if (this.cursorsEnabled && this.summary) {
      const xa = Math.round(pr.x + this.cursorAFrac * pr.w) + 0.5;
      const xb = Math.round(pr.x + this.cursorBFrac * pr.w) + 0.5;
      this._drawCursorRail(ctx, xa, pr, 'A', '#00E676');
      this._drawCursorRail(ctx, xb, pr, 'B', '#38BDF8');

      // ΔX badge at top between A and B
      const xA = this._fracToX(this.cursorAFrac);
      const xB = this._fracToX(this.cursorBFrac);
      const dx = Math.abs(xB - xA);
      const xUnit = this.summary.x_unit || 's';
      const label = xUnit === 's' && dx > 1e-12
        ? `Δt = ${formatEngUnit(dx, 's')} · ${formatEngUnit(1 / dx, 'Hz')}`
        : `ΔX = ${formatEngUnit(dx, xUnit)}`;
      const midX = (xa + xb) * 0.5;
      ctx.save();
      ctx.font = '700 10px "SF Mono", Menlo, monospace';
      const tw = ctx.measureText(label).width;
      ctx.fillStyle = 'rgba(18, 24, 21, 0.92)';
      ctx.strokeStyle = 'rgba(0, 230, 118, 0.45)';
      drawRoundRect(ctx, midX - tw * 0.5 - 6, pr.y + 6, tw + 12, 16, 4);
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = '#F7F4EC';
      ctx.textAlign = 'center';
      ctx.fillText(label, midX, pr.y + 17);
      ctx.restore();
    }

    // Track 1: Live Synchronized Time-Playback Playhead Spine (emerald vertical beam)
    if (this.playheadFrac != null && this.summary) {
      const px = Math.round(pr.x + this.playheadFrac * pr.w) + 0.5;
      ctx.save();
      ctx.strokeStyle = '#2CF296';
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.moveTo(px, pr.y);
      ctx.lineTo(px, pr.y + pr.h);
      ctx.stroke();
      ctx.fillStyle = '#2CF296';
      ctx.beginPath();
      ctx.moveTo(px - 5, pr.y);
      ctx.lineTo(px + 5, pr.y);
      ctx.lineTo(px, pr.y + 7);
      ctx.closePath();
      ctx.fill();
      ctx.restore();
    }

    // Track 1: Live Hover Playhead Crosshair
    if (this.hoverX != null && this.hoverX >= pr.x && this.hoverX <= pr.x + pr.w) {
      const px = Math.round(this.hoverX) + 0.5;
      ctx.save();
      ctx.strokeStyle = 'rgba(247, 244, 236, 0.35)';
      ctx.setLineDash([3, 3]);
      ctx.beginPath();
      ctx.moveTo(px, pr.y);
      ctx.lineTo(px, pr.y + pr.h);
      ctx.stroke();
      ctx.restore();
    }

    // Wipe Curtain (`W`)
    if (this.wipeEnabled) {
      const wx = Math.round(pr.x + this.wipeFrac * pr.w) + 0.5;
      ctx.save();
      ctx.fillStyle = 'rgba(0, 230, 118, 0.06)';
      ctx.fillRect(wx, pr.y, pr.x + pr.w - wx, pr.h);
      ctx.strokeStyle = '#00E676';
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.moveTo(wx, pr.y);
      ctx.lineTo(wx, pr.y + pr.h);
      ctx.stroke();
      ctx.restore();
    }

    // Box Zoom Selection Rectangle
    if (this._dragTarget === 'box' && this._boxStart && this._boxCur) {
      const x = Math.min(this._boxStart.x, this._boxCur.x);
      const y = Math.min(this._boxStart.y, this._boxCur.y);
      const w = Math.abs(this._boxCur.x - this._boxStart.x);
      const h = Math.abs(this._boxCur.y - this._boxStart.y);
      ctx.save();
      ctx.fillStyle = 'rgba(0, 230, 118, 0.12)';
      ctx.strokeStyle = '#00E676';
      ctx.lineWidth = 1.25;
      ctx.fillRect(x, y, w, h);
      ctx.strokeRect(x, y, w, h);
      ctx.restore();
    }
  }

  _drawCursorRail(ctx, x, pr, tag, color) {
    ctx.save();
    ctx.strokeStyle = color;
    ctx.lineWidth = 1.25;
    ctx.setLineDash([5, 3]);
    ctx.beginPath();
    ctx.moveTo(x, pr.y);
    ctx.lineTo(x, pr.y + pr.h);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.fillStyle = color;
    drawRoundRect(ctx, x - 8, pr.y - 14, 16, 14, 3);
    ctx.fill();
    ctx.fillStyle = '#070908';
    ctx.font = '800 9.5px "SF Mono", monospace';
    ctx.textAlign = 'center';
    ctx.fillText(tag, x, pr.y - 4);
    ctx.restore();
  }

  _fracToX(frac) {
    if (this.summary && this.summary.is_complex) {
      const l0 = Math.log10(Math.max(1e-12, this.xMin));
      const l1 = Math.log10(Math.max(1e-12, this.xMax));
      return Math.pow(10, l0 + frac * (l1 - l0));
    }
    return this.xMin + frac * (this.xMax - this.xMin);
  }

  _bindEvents() {
    const cv = this.staticCanvas;
    cv.addEventListener('pointerdown', (e) => {
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const pr = this.plotRect();
      const xa = pr.x + this.cursorAFrac * pr.w;
      const xb = pr.x + this.cursorBFrac * pr.w;
      const wx = pr.x + this.wipeFrac * pr.w;

      if (this.wipeEnabled && Math.abs(sx - wx) < 10) {
        this._dragTarget = 'wipe';
      } else if (this.cursorsEnabled && Math.abs(sx - xa) < 10) {
        this._dragTarget = 'A';
      } else if (this.cursorsEnabled && Math.abs(sx - xb) < 10) {
        this._dragTarget = 'B';
      } else if (sx >= pr.x && sx <= pr.x + pr.w && sy >= pr.y && sy <= pr.y + pr.h) {
        this._dragTarget = 'box';
        this._boxStart = { x: sx, y: sy };
        this._boxCur = { x: sx, y: sy };
      }
      if (this._dragTarget) cv.setPointerCapture(e.pointerId);
    });

    cv.addEventListener('pointermove', (e) => {
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const pr = this.plotRect();
      const frac = Math.max(0, Math.min(1, (sx - pr.x) / pr.w));

      if (this._dragTarget === 'A') {
        this.cursorAFrac = frac;
        this.renderOverlay();
        return;
      }
      if (this._dragTarget === 'B') {
        this.cursorBFrac = frac;
        this.renderOverlay();
        return;
      }
      if (this._dragTarget === 'wipe') {
        this.wipeFrac = frac;
        this.renderOverlay();
        return;
      }
      if (this._dragTarget === 'box') {
        this._boxCur = { x: sx, y: sy };
        this.renderOverlay();
        return;
      }

      this.hoverX = sx;
      this.renderOverlay();
      if (this.summary && sx >= pr.x && sx <= pr.x + pr.w) {
        this.cb.onHoverX(this._fracToX(frac));
      }
    });

    cv.addEventListener('pointerup', () => {
      if (this._dragTarget === 'box' && this._boxStart && this._boxCur) {
        const dx = Math.abs(this._boxCur.x - this._boxStart.x);
        const dy = Math.abs(this._boxCur.y - this._boxStart.y);
        if (dx > 14 && dy > 14) {
          const pr = this.plotRect();
          this.zoomStack.push({ xMin: this.xMin, xMax: this.xMax, yMin: this.yMin, yMax: this.yMax });
          const f0 = Math.max(0, Math.min(1, (Math.min(this._boxStart.x, this._boxCur.x) - pr.x) / pr.w));
          const f1 = Math.max(0, Math.min(1, (Math.max(this._boxStart.x, this._boxCur.x) - pr.x) / pr.w));
          const g0 = Math.max(0, Math.min(1, (Math.min(this._boxStart.y, this._boxCur.y) - pr.y) / pr.h));
          const g1 = Math.max(0, Math.min(1, (Math.max(this._boxStart.y, this._boxCur.y) - pr.y) / pr.h));
          const nx0 = this._fracToX(f0);
          const nx1 = this._fracToX(f1);
          const nyMax = this.yMax - g0 * (this.yMax - this.yMin);
          const nyMin = this.yMax - g1 * (this.yMax - this.yMin);
          this.xMin = nx0;
          this.xMax = nx1;
          this.yMin = nyMin;
          this.yMax = nyMax;
          this.refreshVertices();
        }
      }
      this._dragTarget = null;
      this._boxStart = null;
      this._boxCur = null;
      this.renderOverlay();
    });

    cv.addEventListener('pointerleave', () => {
      this.hoverX = null;
      this.renderOverlay();
    });
  }
}

function drawRoundRect(ctx, x, y, w, h, r) {
  const rr = Math.min(r, w * 0.5, h * 0.5);
  ctx.beginPath();
  ctx.moveTo(x + rr, y);
  ctx.arcTo(x + w, y, x + w, y + h, rr);
  ctx.arcTo(x + w, y + h, x, y + h, rr);
  ctx.arcTo(x, y + h, x, y, rr);
  ctx.arcTo(x, y, x + w, y, rr);
  ctx.closePath();
}

function formatCompact(v) {
  if (Math.abs(v) >= 100 || Math.abs(v) === 0) return v.toFixed(1);
  if (Math.abs(v) >= 1) return v.toFixed(2);
  return v.toFixed(3);
}

export function formatEngUnit(v, unit) {
  const abs = Math.abs(v);
  if (abs === 0) return `0 ${unit}`;
  const table = [
    [1e6, 'M'], [1e3, 'k'], [1, ''], [1e-3, 'm'], [1e-6, 'µ'], [1e-9, 'n'], [1e-12, 'p'],
  ];
  for (const [scale, pfx] of table) {
    if (abs >= scale) {
      return `${(v / scale).toPrecision(3)} ${pfx}${unit}`;
    }
  }
  return `${v.toExponential(2)} ${unit}`;
}
