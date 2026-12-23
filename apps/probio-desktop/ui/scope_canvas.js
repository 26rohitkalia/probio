/**
 * Two-Layer Viewport-Sized GPU Canvas2D Multi-Pane Oscilloscope (`ADR-0002`, `SRS §3.4`).
 * - Preserves `probedSet` across resize, box-zoom, and pop-zoom!
 * - True `1-2-5` crisp DPR-snapped gridlines, auto-scaled AC magnitude (never clipped at [-60,10]),
 *   unit-aware Y-axis labels, A/B cursor ΔX + ΔY readouts, and REAL Baseline Wipe Curtain (`W`)!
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
    this.pad = { left: 62, right: 16, top: 18, bottom: 30 };

    this.summary = null;
    this.probedSet = new Set();
    this.xMin = 0;
    this.xMax = 1e-3;
    this.yMin = -1;
    this.yMax = 6;
    this.zoomStack = [];

    this.visibleTraces = []; // [{ name, color, verts: Float32Array, summary }]
    this.baselineTraces = null; // Pinned snapshot for REAL Baseline Wipe Curtain (`W`)!
    this.muted = new Set();
    this.solo = null;
    this.preSoloMask = null;

    this.hoverX = null;
    this.playheadFrac = null;
    this.cursorsEnabled = true;
    this.cursorAFrac = 0.25;
    this.cursorBFrac = 0.72;
    this._dragTarget = null;
    this._boxStart = null;
    this._boxCur = null;
    this.wipeEnabled = false;
    this.wipeFrac = 0.5;

    this._bindEvents();
    this.resize();
  }

  _tokens() {
    const cs = getComputedStyle(document.documentElement);
    return {
      bg: cs.getPropertyValue('--p0-canvas').trim() || '#070908',
      well: cs.getPropertyValue('--p1-surface').trim() || '#0A0E0C',
      grid: cs.getPropertyValue('--seam').trim() || '#18211C',
      border: cs.getPropertyValue('--seam-strong').trim() || '#24322B',
      ink1: cs.getPropertyValue('--ink-1').trim() || '#F7F4EC',
      ink3: cs.getPropertyValue('--ink-3').trim() || '#7A8B82',
      emerald: cs.getPropertyValue('--emerald').trim() || '#00E676',
      emeraldBright: cs.getPropertyValue('--emerald-bright').trim() || '#2CF296',
      amber: cs.getPropertyValue('--amber').trim() || '#F59E0B',
    };
  }

  plotRect() {
    return {
      x: this.pad.left,
      y: this.pad.top,
      w: Math.max(40, this.width - this.pad.left - this.pad.right),
      h: Math.max(40, this.height - this.pad.top - this.pad.bottom),
    };
  }

  pinBaseline() {
    if (!this.visibleTraces.length) return false;
    this.baselineTraces = this.visibleTraces.map((t) => ({
      name: t.name,
      color: t.color,
      verts: new Float32Array(t.verts),
    }));
    this.renderStatic();
    this.renderOverlay();
    return true;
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

  async setSummary(summary, probedSet) {
    // Auto-capture previous traces as baseline before replacing if user hasn't pinned one yet
    if (this.visibleTraces.length && !this.baselineTraces) {
      this.baselineTraces = this.visibleTraces.map((t) => ({
        name: t.name,
        color: t.color,
        verts: new Float32Array(t.verts),
      }));
    }
    this.summary = summary;
    if (probedSet) this.probedSet = new Set(probedSet);
    this.zoomStack = [];
    this.xMin = summary.x_min;
    this.xMax = summary.x_max > summary.x_min ? summary.x_max : summary.x_min + 1e-3;

    const active = summary.traces.filter((t) => this.probedSet.size === 0 || this.probedSet.has(t.name));
    const list = active.length ? active : summary.traces.slice(0, 4);

    let lo = Infinity;
    let hi = -Infinity;
    for (const tr of list) {
      if (summary.is_complex) {
        // Compute genuine dB bounds from real linear magnitude measurements (never clip at [-60, 10]!)
        if (tr.measurements) {
          const minDb = tr.measurements.min > 1e-12 ? 20 * Math.log10(tr.measurements.min) : -120;
          const maxDb = tr.measurements.max > 1e-12 ? 20 * Math.log10(tr.measurements.max) : 0;
          lo = Math.min(lo, Math.max(-140, minDb));
          hi = Math.max(hi, maxDb);
        }
      } else if (tr.measurements) {
        lo = Math.min(lo, tr.measurements.min);
        hi = Math.max(hi, tr.measurements.max);
      }
    }
    if (!Number.isFinite(lo) || !Number.isFinite(hi)) {
      lo = summary.is_complex ? -80 : -1;
      hi = summary.is_complex ? 20 : 5;
    }
    if (Math.abs(hi - lo) < 1e-9) {
      const margin = Math.max(Math.abs(hi) * 0.1, summary.is_complex ? 10 : 0.25);
      lo -= margin;
      hi += margin;
    } else {
      const pad = (hi - lo) * 0.1;
      lo -= pad;
      hi += pad;
    }
    this.yMin = lo;
    this.yMax = hi;
    return this.refreshVertices();
  }

  async refreshVertices(overrideProbed) {
    if (overrideProbed) this.probedSet = new Set(overrideProbed);
    if (!this.summary) {
      this.renderStatic();
      this.renderOverlay();
      return;
    }
    const pr = this.plotRect();
    const candidates = this.probedSet && this.probedSet.size > 0
      ? this.summary.traces.filter((t) => this.probedSet.has(t.name))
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

  _yAxisUnit() {
    if (this.summary && this.summary.is_complex) return 'dB';
    const vis = this.visibleTraces.find((t) => this.isTraceVisible(t.name));
    return (vis && vis.summary && vis.summary.unit_symbol) || 'V';
  }

  _samplePrimaryYAtFrac(frac) {
    const tr = this.visibleTraces.find((t) => this.isTraceVisible(t.name) && t.verts && t.verts.length >= 4);
    if (!tr) return null;
    const pr = this.plotRect();
    const targetSx = frac * pr.w;
    let bestSy = null;
    let bestDx = Infinity;
    for (let i = 0; i < tr.verts.length; i += 2) {
      const sx = tr.verts[i];
      const sy = tr.verts[i + 1];
      if (!Number.isFinite(sx) || !Number.isFinite(sy)) continue;
      const d = Math.abs(sx - targetSx);
      if (d < bestDx) {
        bestDx = d;
        bestSy = sy;
      }
    }
    if (bestSy == null) return null;
    return this.yMax - (bestSy / pr.h) * (this.yMax - this.yMin);
  }

  renderStatic() {
    const ctx = this.sCtx;
    const tok = this._tokens();
    const pr = this.plotRect();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.fillStyle = tok.bg;
    ctx.fillRect(0, 0, this.width, this.height);

    ctx.fillStyle = tok.well;
    ctx.fillRect(pr.x, pr.y, pr.w, pr.h);

    // True `1-2-5` DPR-snapped gridlines!
    ctx.strokeStyle = tok.grid;
    ctx.lineWidth = 1;
    ctx.font = '10px "SF Mono", Menlo, monospace';
    ctx.fillStyle = tok.ink3;

    const yUnit = this._yAxisUnit();
    const yTicks = compute125Ticks(this.yMin, this.yMax, 6);
    for (const val of yTicks) {
      const frac = (this.yMax - val) / Math.max(1e-15, this.yMax - this.yMin);
      const py = Math.round(pr.y + frac * pr.h) + 0.5;
      if (py < pr.y - 1 || py > pr.y + pr.h + 1) continue;
      ctx.beginPath();
      ctx.moveTo(pr.x, py);
      ctx.lineTo(pr.x + pr.w, py);
      ctx.stroke();

      ctx.textAlign = 'right';
      ctx.textBaseline = 'middle';
      ctx.fillText(yUnit === 'dB' ? `${val.toFixed(0)} dB` : formatEngUnit(val, yUnit), pr.x - 6, py);
    }

    const xUnit = this.summary ? this.summary.x_unit : 's';
    const xDivs = Math.max(3, Math.min(6, Math.floor(pr.w / 82)));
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
      ctx.fillText(formatEngUnit(xVal, xUnit), px, pr.y + pr.h + 6);
    }

    ctx.strokeStyle = tok.border;
    ctx.strokeRect(pr.x + 0.5, pr.y + 0.5, pr.w, pr.h);

    const drawTraceList = (traces, clipRect, dashed, alpha) => {
      ctx.save();
      ctx.beginPath();
      ctx.rect(clipRect.x, clipRect.y, clipRect.w, clipRect.h);
      ctx.clip();
      ctx.globalAlpha = alpha;
      ctx.setLineDash(dashed ? [5, 4] : []);
      for (const tr of traces) {
        if (!this.isTraceVisible(tr.name)) continue;
        const v = tr.verts;
        if (!v || v.length < 4) continue;
        ctx.strokeStyle = tr.color;
        ctx.lineWidth = dashed ? 1.5 : 1.85;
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
    };

    if (this.wipeEnabled && this.baselineTraces && this.baselineTraces.length) {
      const splitX = pr.x + this.wipeFrac * pr.w;
      // Left of curtain: pinned BASELINE traces (dashed); Right of curtain: LIVE traces!
      drawTraceList(this.baselineTraces, { x: pr.x, y: pr.y, w: Math.max(0, splitX - pr.x), h: pr.h }, true, 0.78);
      drawTraceList(this.visibleTraces, { x: splitX, y: pr.y, w: Math.max(0, pr.x + pr.w - splitX), h: pr.h }, false, 1.0);
    } else {
      drawTraceList(this.visibleTraces, pr, false, 1.0);
    }
  }

  renderOverlay() {
    const ctx = this.oCtx;
    const tok = this._tokens();
    const pr = this.plotRect();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.clearRect(0, 0, this.width, this.height);

    // Track 2: Stationary A/B Measurement Cursors with ΔX AND ΔY (`SRS §3.4`)
    if (this.cursorsEnabled && this.summary) {
      const xa = Math.round(pr.x + this.cursorAFrac * pr.w) + 0.5;
      const xb = Math.round(pr.x + this.cursorBFrac * pr.w) + 0.5;
      this._drawCursorRail(ctx, xa, pr, 'A', tok.emerald);
      this._drawCursorRail(ctx, xb, pr, 'B', '#38BDF8');

      const xA = this._fracToX(this.cursorAFrac);
      const xB = this._fracToX(this.cursorBFrac);
      const dx = Math.abs(xB - xA);
      const xUnit = this.summary.x_unit || 's';
      const yA = this._samplePrimaryYAtFrac(this.cursorAFrac);
      const yB = this._samplePrimaryYAtFrac(this.cursorBFrac);
      const yUnit = this._yAxisUnit();
      const dyTxt = (yA != null && yB != null)
        ? ` · ΔY=${yUnit === 'dB' ? (yB - yA).toFixed(1) + ' dB' : formatEngUnit(yB - yA, yUnit)}`
        : '';
      const label = xUnit === 's' && dx > 1e-12
        ? `Δt=${formatEngUnit(dx, 's')} (${formatEngUnit(1 / dx, 'Hz')})${dyTxt}`
        : `ΔX=${formatEngUnit(dx, xUnit)}${dyTxt}`;
      const midX = Math.max(pr.x + 80, Math.min(pr.x + pr.w - 80, (xa + xb) * 0.5));
      ctx.save();
      ctx.font = '700 10px "SF Mono", Menlo, monospace';
      const tw = ctx.measureText(label).width;
      ctx.fillStyle = 'rgba(18, 24, 21, 0.94)';
      ctx.strokeStyle = 'rgba(0, 230, 118, 0.45)';
      drawRoundRect(ctx, midX - tw * 0.5 - 6, pr.y + 6, tw + 12, 16, 4);
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = tok.ink1;
      ctx.textAlign = 'center';
      ctx.fillText(label, midX, pr.y + 17);
      ctx.restore();
    }

    // Track 1: Live Synchronized Playhead Spine
    if (this.playheadFrac != null && this.summary) {
      const px = Math.round(pr.x + this.playheadFrac * pr.w) + 0.5;
      ctx.save();
      ctx.strokeStyle = tok.emeraldBright;
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.moveTo(px, pr.y);
      ctx.lineTo(px, pr.y + pr.h);
      ctx.stroke();
      ctx.fillStyle = tok.emeraldBright;
      ctx.beginPath();
      ctx.moveTo(px - 5, pr.y);
      ctx.lineTo(px + 5, pr.y);
      ctx.lineTo(px, pr.y + 7);
      ctx.closePath();
      ctx.fill();
      ctx.restore();
    }

    // Live Hover Crosshair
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

    // REAL Baseline Wipe Curtain (`W`)
    if (this.wipeEnabled) {
      const wx = Math.round(pr.x + this.wipeFrac * pr.w) + 0.5;
      ctx.save();
      ctx.strokeStyle = tok.amber;
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.moveTo(wx, pr.y);
      ctx.lineTo(wx, pr.y + pr.h);
      ctx.stroke();
      ctx.font = '800 9px "SF Mono", monospace';
      ctx.fillStyle = tok.amber;
      ctx.textAlign = 'right';
      ctx.fillText('BASELINE', wx - 6, pr.y + pr.h - 6);
      ctx.fillStyle = tok.emeraldBright;
      ctx.textAlign = 'left';
      ctx.fillText('LIVE', wx + 6, pr.y + pr.h - 6);
      ctx.restore();
    }

    // Box Zoom Rectangle
    if (this._dragTarget === 'box' && this._boxStart && this._boxCur) {
      const x = Math.min(this._boxStart.x, this._boxCur.x);
      const y = Math.min(this._boxStart.y, this._boxCur.y);
      const w = Math.abs(this._boxCur.x - this._boxStart.x);
      const h = Math.abs(this._boxCur.y - this._boxStart.y);
      ctx.save();
      ctx.fillStyle = 'rgba(0, 230, 118, 0.12)';
      ctx.strokeStyle = tok.emerald;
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
        this.renderStatic();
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
        this.cb.onHoverX(this._fracToX(frac), frac);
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

function compute125Ticks(min, max, target) {
  if (!Number.isFinite(min) || !Number.isFinite(max) || max <= min) return [];
  const span = max - min;
  const approx = span / Math.max(2, target);
  const mag = Math.pow(10, Math.floor(Math.log10(approx)));
  const norm = approx / mag;
  const mult = norm <= 1.5 ? 1 : norm <= 3.5 ? 2 : norm <= 7.5 ? 5 : 10;
  const step = mult * mag;
  const first = Math.ceil(min / step) * step;
  const ticks = [];
  for (let v = first; v <= max + step * 1e-6 && ticks.length < 32; v += step) {
    ticks.push(Math.abs(v) < step * 1e-9 ? 0 : v);
  }
  return ticks;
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

export function formatEngUnit(v, unit) {
  const abs = Math.abs(v);
  if (abs === 0) return `0${unit ? ' ' + unit : ''}`;
  const table = [
    [1e12, 'T'], [1e9, 'G'], [1e6, 'M'], [1e3, 'k'], [1, ''],
    [1e-3, 'm'], [1e-6, 'µ'], [1e-9, 'n'], [1e-12, 'p'], [1e-15, 'f'],
  ];
  for (const [scale, pfx] of table) {
    if (abs >= scale) {
      return `${Number((v / scale).toPrecision(3))} ${pfx}${unit}`.trim();
    }
  }
  return `${v.toExponential(2)} ${unit}`.trim();
}
