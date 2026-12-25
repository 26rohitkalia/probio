/**
 * Real Bench Oscilloscope Engine — Two-Layer GPU Canvas2D (`ADR-0002`, `SRS §3.4`).
 * - True Hardware Acquisition Modes:
 *     • `trig`: Edge-Triggered (Rising/Falling + draggable Level + Auto fallback) — locks periodic signals rock-solid!
 *     • `roll`: Phase-locked 60/120fps Strip-Chart Glide over deep ring buffer — silky smooth, ZERO 25% snapping!
 * - True World-Space `1-2-5` Gridlines on BOTH X and Y (no flickering fractional axis labels!)
 * - Proper Oscilloscope Interactions:
 *     • Left-Drag = Smooth Pan X & Y | Shift+Drag = Box-Zoom X & Y
 *     • Wheel = Zoom X (Time/div) around cursor | Shift+Wheel or Y-Gutter Wheel = Zoom Y (V/div)
 *     • Cmd/Ctrl+Wheel (pinch) = Zoom Both X & Y | Double-Click = Clean Auto-Fit
 *     • Deep Zoom automatically re-queries full-resolution libngspice points in `[xMin, xMax]`
 * - Zero Clutter Over Waveforms: Cursors OFF by default, zero floating pills covering traces,
 *   100% local in-memory 120fps hover interpolation (ZERO IPC spam & ZERO schematic redraws on hover!)
 */
import { ScopeOverview } from './scope_overview.js';
import { FONT_MONO, FONT_MONO_LG, FONT_MONO_STRONG, FONT_UI } from './canvas_type.js';
import { oncePerFrame, themeCached } from './frame.js';
import { columnStarts, envelopeIndex, rangeExtremes } from './waveform_envelope.js';

export const JEWEL_PALETTE = [
  '#38BDF8', '#FFE14D', '#F472B6', '#A78BFA',
  '#2DD4BF', '#FB923C', '#60A5FA', '#C084FC',
];

export const JEWEL_PALETTE_LIGHT = [
  '#0284C7', '#B45309', '#BE185D', '#6D28D9',
  '#0F766E', '#C2410C', '#1D4ED8', '#7E22CE',
];

export function activeTracePalette() {
  return document.documentElement.dataset.theme === 'light' ? JEWEL_PALETTE_LIGHT : JEWEL_PALETTE;
}

const AS_DRAWN = { ax: 1, bx: 0, ay: 1, by: 0 };

export class ScopeCanvas {
  constructor(wrapEl, staticCanvas, overlayCanvas, callbacks) {
    this.wrap = wrapEl;
    this.staticCanvas = staticCanvas;
    this.overlayCanvas = overlayCanvas;
    this.sCtx = staticCanvas.getContext('2d', { alpha: false });
    this.oCtx = overlayCanvas.getContext('2d', { alpha: true });
    this.cb = callbacks;

    this.width = 640;
    this.height = 300;
    this.dpr = window.devicePixelRatio || 1;
    this.pad = { left: 64, right: 20, top: 12, bottom: 26 };

    this.summary = null;
    this.rawPlot = null; // { x: Float64Array, is_complex: bool, traces: Map<string, Float64Array> }
    this.probedSet = new Set();
    this._envScratch = new Float32Array(8192); // Pre-allocated min-max pixel-envelope scratch buffer
    this._envFound = [-1, -1];
    this._colStarts = null;           // { xArr, key, starts }: see _columnStarts
    this._drawSoon = oncePerFrame(() => this._drawView());
    this._overlaySoon = oncePerFrame(() => { this.renderOverlay(); this.emitReadout(); });

    // Viewport state (world units)
    this.xMin = 0;
    this.xMax = 2e-3;
    this.yMin = -1;
    this.yMax = 6;
    this.xOriginOffset = 0; // Subtracted from X tick labels in Triggered mode (0 s at trigger!)
    this.userZoomedX = false;
    this.zoomStack = [];

    // Live Acquisition State (`trig` = rock-solid edge lock, `roll` = smooth 60/120fps strip-chart)
    this.liveActive = false;
    this.liveModeKind = 'trig'; // 'trig' | 'roll'
    this.liveWindowSpan = 2e-3;
    this.ring = { x: [], traces: new Map() };
    this.rollCursorT = 0;
    this.rollBaseRate = 1e-3; // sim seconds per real second (~1 window every 2.0 real seconds)
    this._rollRaf = null;
    this._rollLastTs = 0;

    // Hardware Edge Trigger state
    this.triggerSource = null; // null = auto first visible trace
    this.triggerSlope = 'rising'; // 'rising' | 'falling'
    this.triggerLevel = null; // null = auto midpoint
    this.triggerPosFrac = 0.20;
    this.triggerLocked = false;
    this._showTriggerLineUntil = 0;

    // Multi-pane & per-trace customization
    this.stackedLanes = false; // false = Overlaid, true = Per-channel Stacked Y-Lanes
    this.tracePanes = new Map();
    this.traceCustomColors = new Map();
    this.netColors = new Map(); // probed net -> colour, shared with the schematic so both always agree
    this.paneYRanges = new Map(); // paneIdx -> { yMin, yMax, locked }
    this.ownRanges = new Map(); // trace -> { yMin, yMax, auto }: a channel with a scale of its own
    this.selectedTrace = null;  // the channel the axis, its measurements and its scale are about
    this.fullPlot = null;       // the whole run, also while a zoomed-in part of it is loaded
    this.events = [];           // what a search found: [{ t0, t1 }]
    this.eventAt = -1;
    this.shownMeasure = null;   // { name, key, m }: a measurement to show on the waveform
    this.overview = new ScopeOverview(this);
    this.mathDefs = [];
    this.mathTraces = [];
    this.hoverGhostNet = null;    // Unprobed wire live translucent preview trace
    this._packetHitRects = [];    // Clickable protocol decoder pills [{ x, y, w, h, pkt }]
    this._inspectedPacketNote = '';

    this.limitLines = []; // [{ signal, value, side: 'min' | 'max' }], see limits.js

    this.sigDigits = 4;
    this.visibleTraces = [];
    this.baselineTraces = null;
    this.ghostTrailTraces = null;
    this.peekTraces = null;           // while \\ is held: the plot from before the last change
    this.ghostAlpha = 0.45;
    this._ghostFadeTimer = null;
    this._ghostRaf = null;
    this.muted = new Set();
    this.solo = null;
    this.preSoloMask = null;

    // Overlay interaction state (A/B cursors OFF by default for zero clutter!)
    this.hoverX = null;
    this.hoverY = null;
    this.playheadFrac = null;
    this.cursorsEnabled = false;
    this.cursorAFrac = 0.25;
    this.cursorBFrac = 0.72;
    this._dragTarget = null;
    this._dragPaneIdx = 0;
    this._panStart = null;
    this._boxStart = null;
    this._boxCur = null;
    this.wipeEnabled = false;
    this.wipeFrac = 0.5;
    this._deepZoomTimer = null;
    this.decodedPackets = [];
    this._vpGlideRaf = null;
    this._vpGlideTarget = null;
    this._laneMorphRaf = null;
    this._laneMorphT = 1;
    this._laneFromRects = null;
    this._cursorSnapInfo = null; // { which, x, y, label }
    this._hoverPlayhead = false;
    this.hoveredTraceName = null;     // External hover from Channel Strip or Schematic
    this._curveHoveredTrace = null;   // Direct curve hover inside plot
    this._hoveredPacket = null;       // Protocol packet pill hover { x, y, w, h, pkt }
    this._hoverAxis = null;           // 'x' | 'y' | null
    this._hoverAxisPaneId = 0;
    this._hoverTriggerMarker = false;

    this._bindEvents();
    this.resize();    new ResizeObserver(() => {
      const r = this.wrap.getBoundingClientRect();
      if (Math.floor(r.width) !== this.width || Math.floor(r.height) !== this.height || window.devicePixelRatio !== this.dpr) this.resize();
    }).observe(this.wrap);
  }

  _tokens = themeCached((cs) => {
    const isLight = document.documentElement.dataset.theme === 'light';
    return {
      isLight,
      bg: cs.getPropertyValue('--scope-bg').trim() || '#0B0E13',
      well: cs.getPropertyValue('--scope-bg').trim() || '#0B0E13',
      surface: cs.getPropertyValue('--surface').trim() || '#12161E',
      hudGlass: cs.getPropertyValue('--hud-glass').trim() || 'rgba(18, 22, 30, 0.84)',
      grid: cs.getPropertyValue('--scope-grid').trim() || 'rgba(148, 163, 184, 0.11)',
      gridMajor: cs.getPropertyValue('--scope-grid-major').trim() || 'rgba(148, 163, 184, 0.20)',
      border: cs.getPropertyValue('--rule').trim() || 'rgba(255, 255, 255, 0.075)',
      ink1: cs.getPropertyValue('--ink-1').trim() || '#F1F5F9',
      ink2: cs.getPropertyValue('--ink-2').trim() || '#B6C2D2',
      ink3: cs.getPropertyValue('--ink-3').trim() || '#7D8BA0',
      emerald: cs.getPropertyValue('--accent').trim() || '#10E88A',
      emeraldBright: cs.getPropertyValue('--accent-text').trim() || '#10E88A',
      amber: cs.getPropertyValue('--amber').trim() || '#F59E0B',
      crimson: cs.getPropertyValue('--crimson').trim() || '#F43F5E',
      info: cs.getPropertyValue('--info').trim() || '#38BDF8',
    };
  });

  plotRect() {
    return {
      x: this.pad.left,
      y: this.pad.top,
      w: Math.max(40, this.width - this.pad.left - this.pad.right),
      h: Math.max(40, this.height - this.pad.top - this.pad.bottom),
    };
  }

  paneLayout() {
    const pr = this.plotRect();
    const used = new Set();
    if (this.stackedLanes) {
      let lane = 0;
      for (const tr of this.visibleTraces) {
        if (this.isTraceVisible(tr.name)) used.add(lane++);
      }
      for (const mt of this.mathTraces) {
        if (this.isTraceVisible(mt.name)) used.add(lane++);
      }
    } else {
      for (const tr of this.visibleTraces) {
        if (this.isTraceVisible(tr.name)) used.add(this.getTracePane(tr.name));
      }
      for (const mt of this.mathTraces) {
        if (this.isTraceVisible(mt.name)) used.add(mt.pane ?? 0);
      }
    }
    const ids = used.size ? Array.from(used).sort((a, b) => a - b) : [0];
    const gap = ids.length > 1 ? 6 : 0;
    const totalGap = gap * (ids.length - 1);
    const eachH = Math.max(28, Math.floor((pr.h - totalGap) / ids.length));
    return ids.map((paneId, i) => {
      const y = pr.y + i * (eachH + gap);
      const h = i === ids.length - 1 ? Math.max(28, pr.y + pr.h - y) : eachH;
      return { paneId, x: pr.x, y, w: pr.w, h };
    });
  }

  _paneAtY(sy) {
    const panes = this.paneLayout();
    for (const p of panes) {
      if (sy >= p.y - 4 && sy <= p.y + p.h + 4) return p;
    }
    return panes[0];
  }

  // ==========================================================================
  // Live Acquisition: Deep Ring Buffer + Edge Trigger + Smooth 120fps Roll
  // ==========================================================================
  beginLiveSession(windowSpanS) {
    this.stopRollClock();
    this.liveActive = true;
    this.liveWindowSpan = Math.max(1e-7, windowSpanS || 2e-3);
    this.rollBaseRate = this.liveWindowSpan / 2.2; // 1 full screen every ~2.2 real seconds (readable!)
    this.ring = { x: [], traces: new Map() };
    this.rollCursorT = 0;
    this.userZoomedX = false;
    this.xOriginOffset = 0;
    this.playheadFrac = null;
    this.triggerLocked = false;
  }

  pauseLiveClock() {
    this.stopRollClock();
  }

  resumeLiveClock() {
    if (this.liveActive && this.liveModeKind === 'roll') {
      this._startRollClock();
    }
  }

  endLiveSession() {
    this.stopRollClock();
    this.liveActive = false;
    this.xOriginOffset = 0;
    this.triggerLocked = false;
    this.emitReadout();
  }

  setLiveModeKind(kind) {
    this.liveModeKind = kind === 'roll' ? 'roll' : 'trig';
    this.stopRollClock();
    if (this.liveActive && this.ring.x.length >= 2) {
      if (this.liveModeKind === 'roll') {
        this.xOriginOffset = 0;
        const tEnd = this.ring.x[this.ring.x.length - 1];
        this.rollCursorT = Math.max(this.ring.x[0] + this.liveWindowSpan, tEnd - this.liveWindowSpan * 0.35);
        this._startRollClock();
      } else {
        this._applyTriggeredView();
        this._projectFromActiveData();
        this.renderStatic();
        this.renderOverlay();
      }
    }
    this.emitReadout();
  }

  setTriggerConfig({ source, slope, level } = {}) {
    if (source !== undefined) this.triggerSource = source || null;
    if (slope !== undefined) this.triggerSlope = slope === 'falling' ? 'falling' : 'rising';
    if (level !== undefined) this.triggerLevel = level;
    this._showTriggerLineUntil = performance.now() + 1800;
    if (this.liveActive && this.liveModeKind === 'trig') {
      this._applyTriggeredView();
      this._projectFromActiveData();
      this.renderStatic();
      this.renderOverlay();
    }
    this.emitReadout();
  }

  /** Append newly solved `libngspice` chunk into the client ring buffer (ZERO double-IPC flash!). */
  appendLiveChunk({ x: chunkX, traces }, summary, probedSet) {
    if (probedSet) this.probedSet = new Set(probedSet);
    this.summary = summary;
    const isFirstChunk = this.ring.x.length === 0;

    if (chunkX && chunkX.length) {
      const lastT = this.ring.x.length ? this.ring.x[this.ring.x.length - 1] : -Infinity;
      let startIdx = 0;
      while (startIdx < chunkX.length && chunkX[startIdx] <= lastT + 1e-15) startIdx++;

      if (startIdx < chunkX.length) {
        const added = chunkX.length - startIdx;
        for (let i = startIdx; i < chunkX.length; i++) this.ring.x.push(chunkX[i]);
        const totalLen = this.ring.x.length;
        for (const [name, vals] of traces) {
          let dst = this.ring.traces.get(name);
          if (!dst) {
            dst = new Array(totalLen - added).fill(vals[startIdx] ?? 0);
            this.ring.traces.set(name, dst);
          }
          for (let i = startIdx; i < chunkX.length; i++) dst.push(vals[i] ?? 0);
        }
        // Keep all existing traces aligned in length
        for (const dst of this.ring.traces.values()) {
          while (dst.length < totalLen) dst.push(dst.length ? dst[dst.length - 1] : 0);
        }

        // Trim older than 4× windowSpan to keep memory flat
        const tEnd = this.ring.x[this.ring.x.length - 1];
        const retainCutoff = tEnd - this.liveWindowSpan * 4.2;
        let drop = 0;
        while (drop < this.ring.x.length - 4 && this.ring.x[drop] < retainCutoff) drop++;
        if (drop > 64) {
          this.ring.x.splice(0, drop);
          for (const dst of this.ring.traces.values()) dst.splice(0, drop);
        }
      }
    }

    // Sync rawPlot view to the ring buffer (zero-copy wrapper for math & hover!)
    const mapView = new Map();
    for (const [k, arr] of this.ring.traces.entries()) mapView.set(k, arr);
    this.rawPlot = { x: this.ring.x, is_complex: false, traces: mapView };
    this._recomputeMathTraces();

    if (isFirstChunk) {
      // Lock clean initial 1-2-5 Y bounds ONCE; expand-only during live run so Y NEVER bounces!
      this.paneYRanges.clear();
      this._autoScaleUnlockedPanes({ expandOnly: false });
      const tEnd = this.ring.x.length ? this.ring.x[this.ring.x.length - 1] : this.liveWindowSpan;
      this.rollCursorT = tEnd;
    } else {
      this._autoScaleUnlockedPanes({ expandOnly: true });
    }

    if (this.liveModeKind === 'trig') {
      this._applyTriggeredView();
      this._projectFromActiveData();
      this.renderStatic();
      this.renderOverlay();
    } else {
      // Roll mode: smoothly glide rollCursorT via vsync clock!
      if (isFirstChunk) {
        const tEnd = this.ring.x.length ? this.ring.x[this.ring.x.length - 1] : this.liveWindowSpan;
        this.rollCursorT = tEnd;
        this.xMax = this.rollCursorT;
        this.xMin = this.xMax - this.liveWindowSpan;
        this._projectFromActiveData();
        this.renderStatic();
        this.renderOverlay();
      }
      this._startRollClock();
    }
    this.emitReadout();
  }

  _startRollClock() {
    if (this._rollRaf != null || !this.liveActive || this.liveModeKind !== 'roll') return;
    this._rollLastTs = performance.now();
    const tick = (now) => {
      this._rollRaf = null;
      if (!this.liveActive || this.liveModeKind !== 'roll') return;
      const dtReal = Math.min(0.05, Math.max(0.001, (now - this._rollLastTs) / 1000));
      this._rollLastTs = now;

      const xArr = this.ring.x;
      if (xArr.length >= 2) {
        const tBufEnd = xArr[xArr.length - 1];
        const span = Math.max(1e-7, this.liveWindowSpan);
        const lead = tBufEnd - this.rollCursorT;
        const targetLead = span * 0.45;
        // Phase-locked velocity controller: silky smooth constant scroll, gently adapts to buffer depth
        const baseSpeed = span / 2.2;
        const speed = Math.max(baseSpeed * 0.25, Math.min(baseSpeed * 2.2, baseSpeed + (lead - targetLead) * 1.4));
        const nextT = Math.min(tBufEnd, this.rollCursorT + speed * dtReal);
        if (nextT > this.rollCursorT) {
          this.rollCursorT = nextT;
          if (!this.userZoomedX) {
            this.xMax = this.rollCursorT;
            this.xMin = this.xMax - span;
            this.xOriginOffset = 0;
            this._projectFromActiveData();
            this.renderStatic();
            this.renderOverlay();
          }
        }
        // Ask backend asynchronously for next chunk BEFORE our runway drops below 0.85× window!
        if (tBufEnd - this.rollCursorT < span * 0.85) {
          this.cb.onNeedMoreLiveData?.();
        }
      }
      this._rollRaf = requestAnimationFrame(tick);
    };
    this._rollRaf = requestAnimationFrame(tick);
  }

  stopRollClock() {
    if (this._rollRaf != null) {
      cancelAnimationFrame(this._rollRaf);
      this._rollRaf = null;
    }
  }

  _activeTriggerTraceName() {
    if (this.triggerSource && this.ring.traces.has(this.triggerSource)) return this.triggerSource;
    const vis = this._activeTraceList();
    if (vis.length) return vis[0].name;
    const first = this.ring.traces.keys().next();
    return first.done ? null : first.value;
  }

  _applyTriggeredView() {
    const xArr = this.ring.x;
    if (xArr.length < 4) return;
    const span = Math.max(1e-7, this.userZoomedX ? (this.xMax - this.xMin) : this.liveWindowSpan);
    const tFirst = xArr[0];
    const tLast = xArr[xArr.length - 1];
    const trigName = this._activeTriggerTraceName();
    const yArr = trigName ? this.ring.traces.get(trigName) : null;

    if (yArr && yArr.length === xArr.length) {
      // Auto-compute midpoint trigger level if not manually set
      let lo = Infinity, hi = -Infinity;
      const scanStart = Math.max(0, yArr.length - 600);
      for (let i = scanStart; i < yArr.length; i++) {
        const v = yArr[i];
        if (v < lo) lo = v;
        if (v > hi) hi = v;
      }
      const amp = hi - lo;
      const level = this.triggerLevel != null ? this.triggerLevel : (lo + hi) * 0.5;
      const hyst = Math.max(1e-6, amp * 0.03);
      const preSpan = span * this.triggerPosFrac;
      const postSpan = span * (1 - this.triggerPosFrac);

      if (amp > 1e-4) {
        // Scan backwards for the most recent crossing that gives a full screen `[t_trig - pre, t_trig + post]`
        let foundT = null;
        for (let i = xArr.length - 2; i >= 1; i--) {
          const t0 = xArr[i];
          const t1 = xArr[i + 1];
          if (t1 > tLast - postSpan) continue;
          if (t0 < tFirst + preSpan) break;
          const y0 = yArr[i];
          const y1 = yArr[i + 1];
          const risingHit = this.triggerSlope === 'rising' && y0 < level - hyst * 0.25 && y1 >= level;
          const fallingHit = this.triggerSlope === 'falling' && y0 > level + hyst * 0.25 && y1 <= level;
          if (risingHit || fallingHit) {
            const dy = y1 - y0;
            const frac = Math.abs(dy) > 1e-15 ? Math.max(0, Math.min(1, (level - y0) / dy)) : 0.5;
            foundT = t0 + frac * (t1 - t0);
            break;
          }
        }
        if (foundT != null) {
          this.triggerLocked = true;
          this.xOriginOffset = foundT;
          this.xMin = foundT - preSpan;
          this.xMax = foundT + postSpan;
          return;
        }
      }
    }

    // AUTO fallback (no edge found — e.g. DC signal): show latest clean window without jumping
    this.triggerLocked = false;
    this.xOriginOffset = tLast - span;
    this.xMax = tLast;
    this.xMin = tLast - span;
  }

  // ==========================================================================
  // Multi-Pane, Stacked Y-Lanes, Hover Ghost Preview, Trace Customization & Math
  // ==========================================================================
  _cancelViewportGlide() {
    if (this._vpGlideRaf != null) {
      cancelAnimationFrame(this._vpGlideRaf);
      this._vpGlideRaf = null;
    }
    this._vpGlideTarget = null;
  }

  _glideViewportTo({ xMin = null, xMax = null, paneYRanges = null, durationMs = 180, immediateDeep = false }) {
    if (!this.summary) return;
    const fromXMin = this.xMin;
    const fromXMax = this.xMax;
    const toXMin = xMin != null && Number.isFinite(xMin) ? xMin : fromXMin;
    const toXMax = xMax != null && Number.isFinite(xMax) ? xMax : fromXMax;

    const fromY = new Map();
    const toY = new Map();
    if (paneYRanges) {
      for (const [pid, target] of paneYRanges.entries()) {
        const cur = this._paneYRange(pid);
        fromY.set(pid, { yMin: cur.yMin, yMax: cur.yMax });
        toY.set(pid, { yMin: target.yMin, yMax: target.yMax, locked: target.locked });
      }
    }

    const dxChanged = Math.abs(toXMin - fromXMin) > 1e-14 || Math.abs(toXMax - fromXMax) > 1e-14;
    let dyChanged = false;
    for (const [pid, t] of toY.entries()) {
      const f = fromY.get(pid);
      if (!f || Math.abs(t.yMin - f.yMin) > 1e-12 || Math.abs(t.yMax - f.yMax) > 1e-12) {
        dyChanged = true;
        break;
      }
    }
    if (!dxChanged && !dyChanged) return;

    this._cancelViewportGlide();
    const t0 = performance.now();
    const dur = Math.max(40, durationMs);
    this._vpGlideTarget = { xMin: toXMin, xMax: toXMax, paneYRanges: toY };

    const step = (now) => {
      const p = Math.min(1, (now - t0) / dur);
      const ease = 1 - Math.pow(1 - p, 3);
      this.xMin = fromXMin + (toXMin - fromXMin) * ease;
      this.xMax = fromXMax + (toXMax - fromXMax) * ease;
      for (const [pid, t] of toY.entries()) {
        const f = fromY.get(pid);
        const nyMin = f.yMin + (t.yMin - f.yMin) * ease;
        const nyMax = f.yMax + (t.yMax - f.yMax) * ease;
        this._setYRange(pid, { yMin: nyMin, yMax: nyMax, locked: p >= 1 ? !!t.locked : true });
      }
      this._projectFromActiveData();
      this.renderStatic();
      this.renderOverlay();
      this.emitReadout();
      if (p < 1) {
        this._vpGlideRaf = requestAnimationFrame(step);
      } else {
        this._vpGlideRaf = null;
        this._vpGlideTarget = null;
        if (immediateDeep) this._refreshAfterZoomOrPan(true);
        else this._scheduleDeepZoomRefetch();
      }
    };
    this._vpGlideRaf = requestAnimationFrame(step);
  }

  _scheduleDeepZoomRefetch() {
    if (this.liveActive) return;
    if (this._deepZoomTimer) clearTimeout(this._deepZoomTimer);
    this._deepZoomTimer = setTimeout(() => {
      this._deepZoomTimer = null;
      this._refreshAfterZoomOrPan(true);
    }, 140);
  }

  setStackedLanes(enabled) {
    const next = !!enabled;
    if (next === this.stackedLanes) return;
    // Snapshot each trace's current screen Y band before switching layout so traces glide smoothly
    const prevPanes = this.paneLayout();
    const prevById = new Map(prevPanes.map((p) => [p.paneId, p]));
    const fromRects = new Map();
    for (const tr of this.visibleTraces) {
      const p = prevById.get(tr.pane ?? 0) || prevPanes[0];
      if (p) fromRects.set(tr.name, { y: p.y, h: p.h });
    }
    for (const mt of this.mathTraces) {
      const p = prevById.get(mt.pane ?? 0) || prevPanes[0];
      if (p) fromRects.set(mt.name, { y: p.y, h: p.h });
    }

    this.stackedLanes = next;
    this.paneYRanges.clear();
    this._autoScaleUnlockedPanes({ expandOnly: false });
    this._projectFromActiveData();

    if (this._laneMorphRaf != null) {
      cancelAnimationFrame(this._laneMorphRaf);
      this._laneMorphRaf = null;
    }
    if (fromRects.size > 0) {
      this._laneFromRects = fromRects;
      this._laneMorphT = 0;
      const t0 = performance.now();
      const dur = 180;
      const step = (now) => {
        const p = Math.min(1, (now - t0) / dur);
        this._laneMorphT = 1 - Math.pow(1 - p, 3);
        this.renderStatic();
        this.renderOverlay();
        if (p < 1) {
          this._laneMorphRaf = requestAnimationFrame(step);
        } else {
          this._laneMorphRaf = null;
          this._laneMorphT = 1;
          this._laneFromRects = null;
          this.renderStatic();
          this.renderOverlay();
        }
      };
      this._laneMorphRaf = requestAnimationFrame(step);
    } else {
      this.renderStatic();
      this.renderOverlay();
    }
    this.emitReadout();
  }

  setHoveredTrace(name) {
    const clean = name || null;
    if (clean === this.hoveredTraceName) return;
    this.hoveredTraceName = clean;
    this.renderStatic();
    this.renderOverlay();
  }

  setHoverGhostNet(netName) {
    const clean = netName && !this.probedSet.has(netName) ? netName : null;
    if (clean === this.hoverGhostNet) return;
    this.hoverGhostNet = clean;
    this.renderOverlay();
  }

  /** Smoothly zoom and center the Scope onto a specific time window `[t0, t1]` (e.g. Stress Badge or Protocol Frame). */
  focusTimeWindow(t0, t1) {
    if (!this.summary || !Number.isFinite(t0) || !Number.isFinite(t1)) return;
    this._pushZoomSnapshot();
    const lo = Math.min(t0, t1);
    const hi = Math.max(t0, t1);
    const span = Math.max(1e-8, hi - lo);
    const pad = span * 0.22;
    let nxMin = Math.max(this.summary.x_min, lo - pad);
    let nxMax = Math.min(this.summary.x_max, hi + pad);
    if (nxMax <= nxMin) {
      nxMin = this.summary.x_min;
      nxMax = this.summary.x_max;
    }
    this.userZoomedX = true;
    this._glideViewportTo({ xMin: nxMin, xMax: nxMax, durationMs: 180, immediateDeep: true });
  }

  getTracePane(name) {
    if (this.stackedLanes) {
      let lane = 0;
      for (const tr of this._activeTraceList()) {
        if (!this.isTraceVisible(tr.name)) continue;
        if (tr.name === name) return lane;
        lane++;
      }
      for (const mt of this.mathTraces) {
        if (!this.isTraceVisible(mt.name)) continue;
        if (mt.name === name) return lane;
        lane++;
      }
    }
    return this.tracePanes.get(name) ?? 0;
  }

  setTracePane(name, paneIdx) {
    const clamped = Math.max(0, Math.min(2, Number(paneIdx) || 0));
    this.tracePanes.set(name, clamped);
    for (const m of this.mathDefs) {
      if (m.label === name) m.pane = clamped;
    }
    this._autoScaleUnlockedPanes({ expandOnly: false });
    this.refreshVertices();
  }

  setTraceColor(name, hex) {
    if (hex) this.traceCustomColors.set(name, hex);
    else this.traceCustomColors.delete(name);
    for (const m of this.mathDefs) {
      if (m.label === name && hex) m.color = hex;
    }
    this.refreshVertices();
  }

  setPaneYRange(paneId, yMin, yMax) {
    if (!Number.isFinite(yMin) || !Number.isFinite(yMax) || yMax <= yMin) return;
    this._setYRange(paneId, { yMin, yMax, locked: true });
    this.refreshVertices();
  }

  resetPaneYRange(paneId) {
    const own = paneId != null && this._axisTrace(paneId);
    if (own) {
      const b = this._boundsOf(own);
      if (b) this._glideViewportTo({ paneYRanges: new Map([[paneId, this._fitted(...b)]]), durationMs: 180 });
      return;
    }
    const prevY = new Map();
    const panes = this.paneLayout();
    for (const p of panes) {
      if (this._axisTrace(p.paneId)) continue;
      if (paneId == null || p.paneId === paneId) {
        const cur = this._paneYRange(p.paneId);
        prevY.set(p.paneId, { yMin: cur.yMin, yMax: cur.yMax });
      }
    }
    if (paneId == null) this.paneYRanges.clear();
    else this.paneYRanges.delete(paneId);
    this._autoScaleUnlockedPanes({ expandOnly: false });
    const targetY = new Map();
    for (const [pid] of prevY.entries()) {
      const autoR = this._paneYRange(pid);
      targetY.set(pid, { yMin: autoR.yMin, yMax: autoR.yMax, locked: false });
      this.paneYRanges.set(pid, { ...prevY.get(pid), locked: true });
    }
    this._glideViewportTo({ paneYRanges: targetY, durationMs: 180 });
  }

  setSigDigits(d) {
    this.sigDigits = Math.max(3, Math.min(9, Number(d) || 4));
    this.renderStatic();
    this.renderOverlay();
  }

  setDecodedPackets(packets) {
    this.decodedPackets = Array.isArray(packets) ? packets : [];
    this.renderOverlay();
  }

  /** Zoom X (`Time/div`) around viewport center (for hardware scope −/+ buttons!). */
  zoomX(factor) {
    if (!this.summary) return;
    this._pushZoomSnapshot();
    if (this.liveActive) {
      this.liveWindowSpan = Math.max(1e-7, Math.min(2.0, this.liveWindowSpan * factor));
      if (this.liveModeKind === 'trig') {
        this.userZoomedX = false;
        this._applyTriggeredView();
      } else {
        this.xMax = this.rollCursorT || this.xMax;
        this.xMin = this.xMax - this.liveWindowSpan;
      }
      this._projectFromActiveData();
      this.renderStatic();
      this.renderOverlay();
      this.emitReadout();
      return;
    }
    if (this.summary.is_complex) {
      const l0 = Math.log10(Math.max(1e-12, this.xMin));
      const l1 = Math.log10(Math.max(1e-12, this.xMax));
      const mid = (l0 + l1) * 0.5;
      const half = Math.max(0.05, Math.min(8, (l1 - l0) * factor * 0.5));
      this.xMin = Math.pow(10, mid - half);
      this.xMax = Math.pow(10, mid + half);
    } else {
      const mid = (this.xMin + this.xMax) * 0.5;
      const half = Math.max(1e-11, (this.xMax - this.xMin) * factor * 0.5);
      this.xMin = mid - half;
      this.xMax = mid + half;
    }
    this.userZoomedX = true;
    this._refreshAfterZoomOrPan();
  }

  /** Zoom Y (`V/div`) on a pane around its vertical midpoint (for hardware scope −/+ buttons!). */
  zoomY(factor, paneId = 0) {
    if (!this.summary) return;
    this._pushZoomSnapshot();
    const yr = this._paneYRange(paneId);
    const mid = (yr.yMin + yr.yMax) * 0.5;
    const half = Math.max(1e-9, (yr.yMax - yr.yMin) * factor * 0.5);
    this._setYRange(paneId, { yMin: mid - half, yMax: mid + half, locked: true });
    this._projectFromActiveData();
    this.renderStatic();
    this.renderOverlay();
    this.emitReadout();
  }

  /** Zero-copy decode of `PRBW` 8-byte-aligned binary waveform buffer from Tauri IPC into Float64Array views. */
  setRawPlotBinary(arrayBuffer) {
    const parsed = decodeBinaryPlotBuffer(arrayBuffer);
    if (!parsed || !parsed.x.length) {
      this.rawPlot = null;
      return null;
    }
    this.rawPlot = parsed;
    this._recomputeMathTraces();
    this._projectFromActiveData();
    this.renderStatic();
    this.renderOverlay();
    this.emitReadout();
    return parsed;
  }

  setRawPlot(raw) {
    if (raw instanceof ArrayBuffer || ArrayBuffer.isView(raw)) {
      const ab = raw instanceof ArrayBuffer ? raw : raw.buffer.slice(raw.byteOffset, raw.byteOffset + raw.byteLength);
      this.setRawPlotBinary(ab);
      return;
    }
    if (!raw || !raw.x || !raw.x.length) {
      this.rawPlot = null;
      return;
    }
    const tracesMap = new Map();
    for (const [k, arr] of Object.entries(raw.traces || {})) {
      tracesMap.set(k, arr instanceof Float64Array ? arr : Float64Array.from(arr));
    }
    this.rawPlot = {
      x: raw.x instanceof Float64Array ? raw.x : Float64Array.from(raw.x),
      is_complex: !!raw.is_complex,
      traces: tracesMap,
    };
    this._recomputeMathTraces();
    this._projectFromActiveData();
    this.renderStatic();
    this.renderOverlay();
    this.emitReadout();
  }

  addMathExpression(expr, pane = 0) {
    const clean = String(expr || '').trim();
    if (!clean) return { ok: false, error: 'Enter an expression like V(vout)-V(vin)' };
    const id = `math_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`;
    const pal = activeTracePalette();
    const color = pal[(this.visibleTraces.length + this.mathDefs.length) % pal.length];
    const def = { id, expr: clean, label: `ƒ: ${clean}`, color, pane };
    if (this.rawPlot) {
      const test = evalWaveformExpr(clean, this.rawPlot);
      if (!test.ok) return test;
    }
    this.mathDefs.push(def);
    this._recomputeMathTraces();
    this._autoScaleUnlockedPanes({ expandOnly: false });
    this._projectFromActiveData();
    this.renderStatic();
    this.renderOverlay();
    return { ok: true, def };
  }

  /** Replace the plotted expressions, such as when one is removed or brought back. */
  setMathDefs(defs) {
    this.mathDefs = [...defs];
    this._recomputeMathTraces();
    this._autoScaleUnlockedPanes({ expandOnly: false });
    this._projectFromActiveData();
    this.renderStatic();
    this.renderOverlay();
  }

  _recomputeMathTraces() {
    this.mathTraces = [];
    if (!this.rawPlot || !this.mathDefs.length) return;
    for (const m of this.mathDefs) {
      const res = evalWaveformExpr(m.expr, this.rawPlot);
      if (!res.ok) continue;
      this.mathTraces.push({
        id: m.id,
        name: m.label,
        expr: m.expr,
        unit: expressionUnit(m.expr),
        color: this.traceCustomColors.get(m.label) || m.color,
        pane: this.tracePanes.get(m.label) ?? m.pane ?? 0,
        x: this.rawPlot.x,
        y: res.values,
        verts: new Float32Array(0),
      });
    }
  }

  /** The plot as it is now, with the axes it was drawn against so it can be drawn over different ones later. */
  snapshotTraces() {
    const panes = new Map(this.paneLayout().map((p) => [p.paneId, p]));
    return [...this.visibleTraces, ...this.mathTraces].map((t) => {
      const pane = t.pane ?? 0;
      const { w, h } = panes.get(pane) || this.plotRect();
      const { yMin, yMax } = this._rangeOf(t.name, pane);
      return { name: t.name, color: t.color, pane, verts: new Float32Array(t.verts), axes: { x: this._xAxis(), yMin, yMax, w, h } };
    });
  }

  /** Ends of the time or frequency axis, in the units it is linear in. */
  _xAxis() {
    if (!this.summary?.is_complex) return { log: false, from: this.xMin, to: this.xMax };
    return { log: true, from: Math.log10(Math.max(1e-12, this.xMin)), to: Math.log10(Math.max(1e-12, this.xMax)) };
  }

  /** Scale and shift that put a kept trace on the axes in use now, or null if it was kept against another kind of axis. */
  _onCurrentAxes({ axes }, pr, yr) {
    const x = this._xAxis();
    if (axes.x.log !== x.log) return null;
    const sx = pr.w / Math.max(1e-15, x.to - x.from);
    const sy = pr.h / Math.max(1e-15, yr.yMax - yr.yMin);
    return {
      ax: ((axes.x.to - axes.x.from) / axes.w) * sx, bx: (axes.x.from - x.from) * sx,
      ay: ((axes.yMax - axes.yMin) / axes.h) * sy, by: (yr.yMax - axes.yMax) * sy,
    };
  }

  /** Show only the kept plot `snapshot` until called with null. */
  setPeek(snapshot) {
    if (!snapshot && !this.peekTraces) return;
    this.peekTraces = snapshot;
    this.renderStatic();
  }

  pinBaseline() {
    if (!this.visibleTraces.length && !this.mathTraces.length) return false;
    this.baselineTraces = this.snapshotTraces();
    this.renderStatic();
    this.renderOverlay();
    return true;
  }

  captureGhostTrail(holdMs = 1100) {
    if (!this.visibleTraces.length) return;
    if (this._ghostRaf != null) { cancelAnimationFrame(this._ghostRaf); this._ghostRaf = null; }
    clearTimeout(this._ghostFadeTimer);
    this.ghostTrailTraces = this.snapshotTraces();
    this.ghostAlpha = 0.45;
    if (holdMs > 0) {
      this._ghostFadeTimer = setTimeout(() => {
        if (document.body.classList.contains('reduced-motion')) {
          this.ghostTrailTraces = null;
          this.renderStatic();
          return;
        }
        const t0 = performance.now();
        const fade = (now) => {
          const p = Math.min(1, (now - t0) / 380);
          this.ghostAlpha = 0.45 * (1 - p);
          this.renderStatic();
          if (p < 1 && this.ghostTrailTraces) {
            this._ghostRaf = requestAnimationFrame(fade);
          } else {
            this._ghostRaf = null;
            this.ghostTrailTraces = null;
            this.renderStatic();
          }
        };
        this._ghostRaf = requestAnimationFrame(fade);
      }, holdMs);
    }
  }

  setPreviewGhost(snapshot) {
    if (this._ghostRaf != null) { cancelAnimationFrame(this._ghostRaf); this._ghostRaf = null; }
    clearTimeout(this._ghostFadeTimer);
    this.ghostAlpha = 0.45;
    this.ghostTrailTraces = snapshot && snapshot.length ? snapshot : null;
    this.renderStatic();
  }

  clearPreviewGhost() {
    if (this._ghostRaf != null) { cancelAnimationFrame(this._ghostRaf); this._ghostRaf = null; }
    clearTimeout(this._ghostFadeTimer);
    if (this.ghostTrailTraces) {
      this.ghostTrailTraces = null;
      this.renderStatic();
    }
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
    this.ghostTrailTraces = null;
    if (!this.rawPlot) {
      // Traces are re-fetched asynchronously here: draw what we have so the plot never flashes blank.
      this.renderStatic();
      this.renderOverlay();
    }
    this.refreshVertices();
  }

  async setSummary(summary, probedSet, { rawPlot = null } = {}) {
    if (this.visibleTraces.length && !this.baselineTraces) {
      this.baselineTraces = this.snapshotTraces();
    }
    if (summary !== this.summary) this.fullPlot = null;
    this.summary = summary;
    this.shownMeasure = null;
    if (probedSet) this.probedSet = new Set(probedSet);
    if (rawPlot) {
      if (rawPlot.x instanceof Float64Array && rawPlot.traces instanceof Map) {
        this.rawPlot = rawPlot;
        this._recomputeMathTraces();
      } else if (rawPlot instanceof ArrayBuffer || ArrayBuffer.isView(rawPlot)) {
        const ab = rawPlot instanceof ArrayBuffer ? rawPlot : rawPlot.buffer.slice(rawPlot.byteOffset, rawPlot.byteOffset + rawPlot.byteLength);
        const decoded = decodeBinaryPlotBuffer(ab);
        if (decoded && decoded.x.length) {
          this.rawPlot = decoded;
          this._recomputeMathTraces();
        }
      } else if (rawPlot.x && rawPlot.x.length) {
        const tracesMap = new Map();
        for (const [k, arr] of Object.entries(rawPlot.traces || {})) {
          tracesMap.set(k, arr instanceof Float64Array ? arr : Float64Array.from(arr));
        }
        this.rawPlot = { x: Float64Array.from(rawPlot.x), is_complex: !!rawPlot.is_complex, traces: tracesMap };
        this._recomputeMathTraces();
      }
    }
    if (rawPlot) this.fullPlot = this.rawPlot;
    this.zoomStack = [];
    this.userZoomedX = false;
    this.xOriginOffset = 0;
    this.xMin = summary.x_min;
    this.xMax = summary.x_max > summary.x_min ? summary.x_max : summary.x_min + 1e-3;
    for (const [k, v] of this.paneYRanges.entries()) {
      if (!v.locked) this.paneYRanges.delete(k);
    }
    this._autoScaleUnlockedPanes({ expandOnly: false });
    await this.refreshVertices();
    this.emitReadout();
  }

  /** Pass/fail limits to draw. They only stretch the axis when they are near the signal. */
  setLimitLines(lines) {
    if (JSON.stringify(lines) === JSON.stringify(this.limitLines)) return;
    this.limitLines = lines;
    if (!this.summary || this.liveActive) return;
    this._autoScaleUnlockedPanes({ expandOnly: false });
    this.refreshVertices();
  }

  _limitsOf(traceName) {
    const name = String(traceName).toLowerCase();
    const isAc = !!this.summary?.is_complex;
    return this.limitLines
      .filter((l) => (l.signal === name || `v(${l.signal})` === name) && (!isAc || l.value > 0))
      .map((l) => ({ ...l, y: isAc ? 20 * Math.log10(l.value) : l.value }));
  }

  _activeTraceList() {
    if (!this.summary) return [];
    const candidates = this.probedSet && this.probedSet.size > 0
      ? this.summary.traces.filter((t) => this.probedSet.has(t.name))
      : this.summary.traces.slice(0, 4);
    return candidates.length ? candidates : this.summary.traces.slice(0, 4);
  }

  _autoScaleUnlockedPanes({ expandOnly = false } = {}) {
    if (!this.summary) return;
    const active = this._activeTraceList();
    const byPane = new Map();
    const pushBounds = (paneId, lo, hi) => {
      if (!Number.isFinite(lo) || !Number.isFinite(hi)) return;
      const cur = byPane.get(paneId) || { lo: Infinity, hi: -Infinity };
      cur.lo = Math.min(cur.lo, lo);
      cur.hi = Math.max(cur.hi, hi);
      byPane.set(paneId, cur);
    };

    // Amperes on an axis of volts would be a flat line, so what has another unit gets its own scale.
    const unitIn = new Map();
    for (const tr of [...active, ...this.mathTraces]) {
      if (!this.isTraceVisible(tr.name)) continue;
      const paneId = this.getTracePane(tr.name);
      const unit = this._unitOf(tr);
      if (!unitIn.has(paneId)) unitIn.set(paneId, unit);
      const own = this.ownRanges.get(tr.name);
      if (own && !own.auto) continue;
      if (unit === unitIn.get(paneId)) { this.ownRanges.delete(tr.name); continue; }
      const b = this._boundsOf(tr.name);
      if (!b) continue;
      const fit = this._fitted(...b);
      if (own && expandOnly) { fit.yMin = Math.min(fit.yMin, own.yMin); fit.yMax = Math.max(fit.yMax, own.yMax); }
      this.ownRanges.set(tr.name, { ...fit, auto: true });
    }

    for (const tr of active) {
      if (!this.isTraceVisible(tr.name) || this.ownRanges.has(tr.name)) continue;
      const paneId = this.getTracePane(tr.name);
      if (this.summary.is_complex && tr.measurements) {
        const minDb = tr.measurements.min > 1e-12 ? 20 * Math.log10(tr.measurements.min) : -120;
        const maxDb = tr.measurements.max > 1e-12 ? 20 * Math.log10(tr.measurements.max) : 0;
        pushBounds(paneId, Math.max(-140, minDb), maxDb);
      } else if (tr.measurements) {
        pushBounds(paneId, tr.measurements.min, tr.measurements.max);
      }
      const seen = byPane.get(paneId);
      const { lo, hi } = seen || {};
      const near = Math.max(hi - lo, Math.abs(hi) * 0.25);
      for (const { y } of seen ? this._limitsOf(tr.name) : []) {
        if (y >= lo - near && y <= hi + near) pushBounds(paneId, y, y);
      }
    }

    for (const mt of this.mathTraces) {
      if (!this.isTraceVisible(mt.name) || this.ownRanges.has(mt.name)) continue;
      let lo = Infinity, hi = -Infinity;
      for (let i = 0; i < mt.y.length; i++) {
        const v = mt.y[i];
        if (Number.isFinite(v)) { if (v < lo) lo = v; if (v > hi) hi = v; }
      }
      pushBounds(mt.pane ?? 0, lo, hi);
    }

    if (!byPane.size) byPane.set(0, { lo: -1, hi: 5 });

    for (const [paneId, b] of byPane.entries()) {
      const existing = this.paneYRanges.get(paneId);
      if (existing && existing.locked) continue;
      let lo = Number.isFinite(b.lo) ? b.lo : (this.summary.is_complex ? -80 : -1);
      let hi = Number.isFinite(b.hi) ? b.hi : (this.summary.is_complex ? 20 : 5);
      if (Math.abs(hi - lo) < 1e-9) {
        const margin = Math.max(Math.abs(hi) * 0.1, this.summary.is_complex ? 10 : 0.5);
        lo -= margin;
        hi += margin;
      } else {
        const pad = (hi - lo) * 0.12;
        lo -= pad;
        hi += pad;
      }
      if (expandOnly && existing) {
        // Never shrink/bounce during continuous Live mode; only expand cleanly if signal clips!
        const nextLo = Math.min(existing.yMin, lo);
        const nextHi = Math.max(existing.yMax, hi);
        if (nextLo !== existing.yMin || nextHi !== existing.yMax) {
          this.paneYRanges.set(paneId, { yMin: nextLo, yMax: nextHi, locked: false });
          if (paneId === 0) { this.yMin = nextLo; this.yMax = nextHi; }
        }
        continue;
      }
      // Snap initial bounds cleanly around 1-2-5 nice divisions
      this.paneYRanges.set(paneId, { yMin: lo, yMax: hi, locked: false });
      if (paneId === 0) { this.yMin = lo; this.yMax = hi; }
    }
  }

  /** The channel whose own scale the axis of a pane shows, if any: the selected one, or the only kind there is. */
  _axisTrace(paneId) {
    const here = (name) => this.ownRanges.has(name) && this.isTraceVisible(name) && this.getTracePane(name) === paneId;
    if (this.selectedTrace && here(this.selectedTrace)) return this.selectedTrace;
    return null;
  }

  /** Values from bottom to top of a pane's axis. */
  _paneYRange(paneId) {
    const own = this._axisTrace(paneId);
    if (own) return this.ownRanges.get(own);
    return this.paneYRanges.get(paneId) || { yMin: this.yMin, yMax: this.yMax, locked: false };
  }

  /** Values from bottom to top of a pane for one channel. */
  _rangeOf(name, paneId) {
    return this.ownRanges.get(name) || this.paneYRanges.get(paneId) || { yMin: this.yMin, yMax: this.yMax, locked: false };
  }

  /** Change the axis of a pane as it is shown, so the selected channel if that has its own. */
  _setYRange(paneId, range) {
    const own = this._axisTrace(paneId);
    if (own) { this.ownRanges.set(own, { yMin: range.yMin, yMax: range.yMax }); return; }
    this.paneYRanges.set(paneId, range);
    if (paneId === 0) { this.yMin = range.yMin; this.yMax = range.yMax; }
  }

  _unitOf(tr) {
    if (this.summary?.is_complex) return 'dB';
    return tr.summary?.unit_symbol ?? tr.unit_symbol ?? tr.unit ?? 'V';
  }

  /** Lowest and highest value of a channel over the run. */
  _boundsOf(name) {
    const tr = this.visibleTraces.find((t) => t.name === name) || this._activeTraceList().find((t) => t.name === name);
    const m = tr?.summary?.measurements || tr?.measurements;
    if (m && !this.summary.is_complex) return [m.min, m.max];
    const y = this.mathTraces.find((t) => t.name === name)?.y || this.rawPlot?.traces.get(name);
    if (!y) return null;
    let [lo, hi] = [Infinity, -Infinity];
    for (let i = 0; i < y.length; i++) { if (y[i] < lo) lo = y[i]; if (y[i] > hi) hi = y[i]; }
    return lo <= hi ? [lo, hi] : null;
  }

  _fitted(lo, hi) {
    const pad = hi - lo > 1e-15 ? (hi - lo) * 0.12 : Math.abs(hi) * 0.1 || 0.5;
    return { yMin: lo - pad, yMax: hi + pad };
  }

  selectTrace(name) {
    const next = name || null;
    if (next === this.selectedTrace) return;
    this.selectedTrace = next;
    this.shownMeasure = null;
    this.refreshVertices();
    this.emitReadout();
  }

  /** Give a channel this many units per division around `centre`, or with null the scale it shares. */
  setTraceScale(name, perDiv, centre = null) {
    this._pushZoomSnapshot();
    if (perDiv == null) this.ownRanges.delete(name);
    else {
      const paneId = this.getTracePane(name);
      const cur = this._rangeOf(name, paneId);
      const mid = centre ?? (cur.yMin + cur.yMax) / 2;
      const half = (perDiv * this._yDivs(paneId)) / 2;
      this.ownRanges.set(name, { yMin: mid - half, yMax: mid + half });
    }
    this._autoScaleUnlockedPanes({ expandOnly: false });
    this.refreshVertices();
    this.emitReadout();
  }

  /** Fill the pane with a channel, on a scale of its own. */
  fitTrace(name) {
    const b = this._boundsOf(name);
    if (!b) return;
    this._pushZoomSnapshot();
    this.ownRanges.set(name, this._fitted(...b));
    this.refreshVertices();
    this.emitReadout();
  }

  _yDivs(paneId) {
    const pane = this.paneLayout().find((p) => p.paneId === paneId);
    return Math.max(3, Math.min(6, Math.floor((pane?.h || 200) / 34)));
  }

  /** Units per division of a channel, and the value in the middle. */
  scaleOf(name) {
    const paneId = this.getTracePane(name);
    const { yMin, yMax } = this._rangeOf(name, paneId);
    const ticks = compute125Ticks(yMin, yMax, this._yDivs(paneId));
    return {
      perDiv: ticks.length >= 2 ? Math.abs(ticks[1] - ticks[0]) : (yMax - yMin) / 4,
      centre: (yMin + yMax) / 2,
      own: this.ownRanges.has(name) && !this.ownRanges.get(name).auto,
    };
  }

  setEvents(events, at = -1) {
    this.events = events;
    this.eventAt = at;
    if (this.overview.sync()) this.refreshVertices();
    else { this.renderStatic(); this.renderOverlay(); }
  }

  showMeasure(shown) {
    this.shownMeasure = shown;
    this.renderOverlay();
  }

  /** The times between the cursors if they are on, else those of the whole run. */
  measuredSpan() {
    if (!this.cursorsEnabled) return null;
    const [a, b] = [this._fracToX(this.cursorAFrac), this._fracToX(this.cursorBFrac)];
    return a < b ? [a, b] : [b, a];
  }

  /** Samples of a channel: the whole run, or the most detailed ones there are for a part of it. */
  samplesOf(name, span = null) {
    const loaded = this.rawPlot && span && this.rawPlot.x[0] <= span[0] && this.rawPlot.x[this.rawPlot.x.length - 1] >= span[1];
    const plot = loaded || !this.fullPlot ? this.rawPlot : this.fullPlot;
    const math = this.mathTraces.find((t) => t.name === name);
    if (math) return { x: math.x, y: math.y };
    const y = plot?.traces.get(name);
    return y ? { x: plot.x, y } : null;
  }

  _projectRawToVerts(xArr, yArr, paneRect, yRange) {
    const n = Math.min(xArr.length, yArr.length);
    if (n < 2) return new Float32Array(0);
    const isLogX = !!(this.summary && this.summary.is_complex);
    const l0 = isLogX ? Math.log10(Math.max(1e-12, this.xMin)) : this.xMin;
    const l1 = isLogX ? Math.log10(Math.max(1e-12, this.xMax)) : this.xMax;
    const dx = Math.max(1e-15, l1 - l0);
    const dy = Math.max(1e-15, yRange.yMax - yRange.yMin);

    // Binary search window `[iStart, iEnd]` in O(log N) for instant 120fps panning & rolling!
    let iStart = lowerBound(xArr, this.xMin);
    if (iStart > 0) iStart--;
    let iEnd = lowerBound(xArr, this.xMax);
    if (iEnd < n - 1) iEnd++;
    if (iEnd <= iStart) return new Float32Array(0);

    const visibleCount = iEnd - iStart + 1;
    const pixelCols = Math.max(64, Math.floor(paneRect.w));
    const scaleX = paneRect.w / dx;
    const scaleY = paneRect.h / dy;
    const yMax = yRange.yMax;

    if (visibleCount <= pixelCols * 2) {
      const out = new Float32Array(visibleCount * 2);
      let k = 0;
      for (let i = iStart; i <= iEnd; i++) {
        const xv = xArr[i];
        const yv = yArr[i];
        if (!Number.isFinite(xv) || !Number.isFinite(yv)) continue;
        out[k++] = ((isLogX ? Math.log10(Math.max(1e-12, xv)) : xv) - l0) * scaleX;
        out[k++] = (yMax - yv) * scaleY;
      }
      return k === out.length ? out : out.subarray(0, k);
    }

    // One vertical min-to-max line per pixel column, so no spike is ever dropped.
    const cols = Math.ceil(paneRect.w);
    const starts = this._columnStarts(xArr, iStart, iEnd + 1, cols, isLogX, l0, scaleX);
    const levels = envelopeIndex(yArr, visibleCount);
    const outside = starts[0] - iStart + (iEnd + 1 - starts[cols]);
    const needed = cols * 4 + outside * 2;
    if (this._envScratch.length < needed) this._envScratch = new Float32Array(needed);
    const scratch = this._envScratch;
    let outLen = 0;
    const put = (x, i) => {
      scratch[outLen++] = x;
      scratch[outLen++] = (yMax - yArr[i]) * scaleY;
    };
    // The neighbours just outside the view, so the line runs off both edges.
    const putExact = (i) => {
      if (!Number.isFinite(yArr[i])) return;
      put(((isLogX ? Math.log10(Math.max(1e-12, xArr[i])) : xArr[i]) - l0) * scaleX, i);
    };
    for (let i = iStart; i < starts[0]; i++) putExact(i);
    const found = this._envFound;
    for (let c = 0; c < cols; c++) {
      if (starts[c] === starts[c + 1]) continue;
      rangeExtremes(yArr, levels, starts[c], starts[c + 1], found);
      const [lo, hi] = found;
      if (lo < 0) continue;
      put(c + 0.5, Math.min(lo, hi));
      if (lo !== hi) put(c + 0.5, Math.max(lo, hi));
    }
    for (let i = starts[cols]; i <= iEnd; i++) putExact(i);
    return scratch.slice(0, outLen);
  }

  /** Column boundaries for this view, shared by every trace drawn against the same x axis. */
  _columnStarts(xArr, from, to, cols, isLogX, l0, scaleX) {
    const key = `${from}|${to}|${cols}|${isLogX}|${l0}|${scaleX}`;
    const m = this._colStarts;
    if (m && m.xArr === xArr && m.key === key) return m.starts;
    const starts = columnStarts(xArr, from, to, cols, (c) => {
      const v = l0 + c / scaleX;
      return isLogX ? 10 ** v : v;
    });
    this._colStarts = { xArr, key, starts };
    return starts;
  }

  _projectFromActiveData() {
    if (!this.rawPlot || !this.summary) return false;
    this.overview.sync();
    const panes = this.paneLayout();
    const paneMap = new Map(panes.map((p) => [p.paneId, p]));
    const pal = activeTracePalette();
    const active = this._activeTraceList();

    let allMatched = true;
    const nextTraces = [];
    for (let i = 0; i < active.length; i++) {
      const tr = active[i];
      const rawY = this.rawPlot.traces.get(tr.name);
      if (!rawY) { allMatched = false; break; }
      const paneId = this.getTracePane(tr.name);
      const pr = paneMap.get(paneId) || panes[0];
      const yr = this._rangeOf(tr.name, paneId);
      const color = this.traceCustomColors.get(tr.name) || this.netColors.get(tr.name) || pal[i % pal.length];
      const verts = this._projectRawToVerts(this.rawPlot.x, rawY, pr, yr);
      nextTraces.push({ name: tr.name, color, pane: paneId, verts, summary: tr, rawY });
    }
    if (allMatched) this.visibleTraces = nextTraces;
    for (const mt of this.mathTraces) {
      const paneId = this.getTracePane(mt.name);
      mt.pane = paneId;
      const pr = paneMap.get(paneId) || panes[0];
      mt.verts = this._projectRawToVerts(mt.x, mt.y, pr, this._rangeOf(mt.name, paneId));
    }
    return allMatched;
  }

  async refreshVertices(overrideProbed) {
    if (overrideProbed) this.probedSet = new Set(overrideProbed);
    if (!this.summary) {
      this.renderStatic();
      this.renderOverlay();
      return;
    }
    if (this.rawPlot && this._projectFromActiveData()) {
      this.renderStatic();
      this.renderOverlay();
      return;
    }
    const panes = this.paneLayout();
    const paneMap = new Map(panes.map((p) => [p.paneId, p]));
    const active = this._activeTraceList();
    const mode = this.summary.is_complex ? 'db' : 'real';
    const pal = activeTracePalette();
    const nextTraces = [];
    for (let i = 0; i < active.length; i++) {
      const tr = active[i];
      const paneId = this.getTracePane(tr.name);
      const pr = paneMap.get(paneId) || panes[0];
      const yr = this._rangeOf(tr.name, paneId);
      const color = this.traceCustomColors.get(tr.name) || this.netColors.get(tr.name) || pal[i % pal.length];
      let verts = new Float32Array(0);
      try {
        verts = await this.cb.fetchVerticesBin(
          tr.name, mode, this.xMin, this.xMax, yr.yMin, yr.yMax,
          pr.w, pr.h, Math.min(1200, Math.max(240, Math.floor(pr.w * 1.5)))
        );
      } catch (_) {}
      nextTraces.push({ name: tr.name, color, pane: paneId, verts, summary: tr });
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
    this._autoScaleUnlockedPanes({ expandOnly: false });
    this.refreshVertices();
  }

  toggleSolo(name) {
    if (this.solo === name) {
      this.solo = null;
      if (this.preSoloMask) { this.muted = new Set(this.preSoloMask); this.preSoloMask = null; }
    } else {
      if (!this.solo) this.preSoloMask = new Set(this.muted);
      this.solo = name;
    }
    this._autoScaleUnlockedPanes({ expandOnly: false });
    this.refreshVertices();
  }

  _pushZoomSnapshot() {
    const paneCopy = new Map();
    for (const [k, v] of this.paneYRanges.entries()) paneCopy.set(k, { ...v });
    this.zoomStack.push({
      xMin: this.xMin, xMax: this.xMax, yMin: this.yMin, yMax: this.yMax,
      userZoomedX: this.userZoomedX, liveWindowSpan: this.liveWindowSpan, paneYRanges: paneCopy, ownRanges: new Map(this.ownRanges),
    });
    if (this.zoomStack.length > 32) this.zoomStack.shift();
  }

  popZoom() {
    const prev = this.zoomStack.pop();
    if (!prev) return;
    this.xMin = prev.xMin; this.xMax = prev.xMax;
    this.yMin = prev.yMin; this.yMax = prev.yMax;
    this.userZoomedX = prev.userZoomedX;
    this.liveWindowSpan = prev.liveWindowSpan || this.liveWindowSpan;
    this.paneYRanges = prev.paneYRanges;
    this.ownRanges = prev.ownRanges;
    this._refreshAfterZoomOrPan();
  }

  resetZoomAll() {
    if (!this.summary) return;
    this.zoomStack = [];
    this.userZoomedX = false;
    if (this.liveActive) {
      this.paneYRanges.clear();
      this._autoScaleUnlockedPanes({ expandOnly: false });
      if (this.liveModeKind === 'trig') this._applyTriggeredView();
      else {
        this.xMax = this.rollCursorT || (this.ring.x[this.ring.x.length - 1] ?? this.liveWindowSpan);
        this.xMin = this.xMax - this.liveWindowSpan;
      }
      this._projectFromActiveData();
      this.renderStatic();
      this.renderOverlay();
      this.emitReadout();
      return;
    }
    for (const [name, own] of this.ownRanges) {
      const b = own.auto ? null : this._boundsOf(name);
      if (b) this.ownRanges.set(name, this._fitted(...b));
    }
    const prevY = new Map();
    for (const p of this.paneLayout()) {
      if (this._axisTrace(p.paneId)) continue;
      const cur = this._paneYRange(p.paneId);
      prevY.set(p.paneId, { yMin: cur.yMin, yMax: cur.yMax });
    }
    this.xOriginOffset = 0;
    const txMin = this.summary.x_min;
    const txMax = this.summary.x_max > this.summary.x_min ? this.summary.x_max : this.summary.x_min + 1e-3;
    this.paneYRanges.clear();
    this._autoScaleUnlockedPanes({ expandOnly: false });
    const targetY = new Map();
    for (const [pid, old] of prevY.entries()) {
      const autoR = this._paneYRange(pid);
      targetY.set(pid, { yMin: autoR.yMin, yMax: autoR.yMax, locked: false });
      this.paneYRanges.set(pid, { yMin: old.yMin, yMax: old.yMax, locked: true });
    }
    this._glideViewportTo({ xMin: txMin, xMax: txMax, paneYRanges: targetY, durationMs: 180, immediateDeep: true });
  }

  exportPngDataUrl() {
    const out = document.createElement('canvas');
    out.width = this.staticCanvas.width;
    out.height = this.staticCanvas.height;
    const ctx = out.getContext('2d');
    ctx.drawImage(this.staticCanvas, 0, 0);
    ctx.drawImage(this.overlayCanvas, 0, 0);
    return out.toDataURL('image/png');
  }

  getChannelYPerDiv(traceName, unitOverride = null) {
    const panes = this.paneLayout();
    const tr = this.visibleTraces.find((t) => t.name === traceName) || this.mathTraces.find((t) => t.name === traceName);
    const paneId = tr ? (tr.pane ?? 0) : this.getTracePane(traceName);
    const pane = panes.find((p) => p.paneId === paneId) || panes[0];
    if (!pane) return '';
    const yr = this._rangeOf(traceName, pane.paneId);
    const yTicks = compute125Ticks(yr.yMin, yr.yMax, Math.max(3, Math.min(6, Math.floor(pane.h / 34))));
    const step = yTicks.length >= 2 ? Math.abs(yTicks[1] - yTicks[0]) : Math.max(1e-12, (yr.yMax - yr.yMin) / 4);
    const u = unitOverride || (tr ? this._unitOf(tr) : this._paneUnit(pane.paneId));
    return u === 'dB' ? `${step.toFixed(0)} dB/div` : `${formatEngUnit(step, u, 2)}/div`;
  }

  reorderTraces(orderedNames) {
    if (!Array.isArray(orderedNames) || !this.visibleTraces.length) return;
    const rank = new Map();
    orderedNames.forEach((n, i) => rank.set(n, i));
    this.visibleTraces.sort((a, b) => (rank.get(a.name) ?? 999) - (rank.get(b.name) ?? 999));
    if (this.stackedLanes) {
      this.paneYRanges.clear();
      this._autoScaleUnlockedPanes({ expandOnly: false });
    }
    this._projectFromActiveData();
    this.renderStatic();
    this.renderOverlay();
    this.emitReadout();
  }

  _paneUnit(paneId) {
    if (this.summary && this.summary.is_complex) return 'dB';
    const own = this._axisTrace(paneId);
    const tr = [...this.visibleTraces, ...this.mathTraces].find((t) => (own ? t.name === own : this.isTraceVisible(t.name) && (t.pane ?? 0) === paneId));
    return tr ? this._unitOf(tr) : 'V';
  }

  /** Fast local linear interpolation of any trace at world X (ZERO IPC!). */
  _interpAtX(xArr, yArr, xVal) {
    const n = Math.min(xArr.length, yArr.length);
    if (n === 0) return null;
    if (xVal <= xArr[0]) return yArr[0];
    if (xVal >= xArr[n - 1]) return yArr[n - 1];
    const hi = lowerBound(xArr, xVal);
    if (hi <= 0) return yArr[0];
    const lo = hi - 1;
    const dt = xArr[hi] - xArr[lo];
    const f = dt > 1e-18 ? (xVal - xArr[lo]) / dt : 0;
    return yArr[lo] + (yArr[hi] - yArr[lo]) * f;
  }

  /** Emit clean instrument readouts (`T/div`, `V/div`, `Trig`, `Δt/ΔY`, hover values) to the Scope bar — NEVER cluttering the plot! */
  emitReadout() {
    if (!this.cb.onScopeReadout || !this.summary) return;
    const pr = this.plotRect();
    const xUnit = this.summary.x_unit || 's';
    const xTicks = this.summary.is_complex
      ? []
      : compute125Ticks(this.xMin - this.xOriginOffset, this.xMax - this.xOriginOffset, Math.max(4, Math.floor(pr.w / 92)));
    const xStep = xTicks.length >= 2 ? Math.abs(xTicks[1] - xTicks[0]) : (this.xMax - this.xMin) / 6;
    const timePerDiv = this.summary.is_complex ? 'LOG f' : `${formatEngUnit(xStep, xUnit, 3)}/div`;

    const panes = this.paneLayout();
    const h0 = panes.length ? panes[0].h : pr.h;
    const yr0 = this._paneYRange(0);
    const yTicks0 = compute125Ticks(yr0.yMin, yr0.yMax, Math.max(3, Math.min(6, Math.floor(h0 / 34))));
    const yStep0 = yTicks0.length >= 2 ? Math.abs(yTicks0[1] - yTicks0[0]) : (yr0.yMax - yr0.yMin) / 4;
    const yUnit0 = this._paneUnit(0);
    const yPerDiv = yUnit0 === 'dB' ? `${yStep0.toFixed(0)} dB/div` : `${formatEngUnit(yStep0, yUnit0, 3)}/div`;

    let deltaText = '';
    if (this.cursorsEnabled) {
      const xA = this._fracToX(this.cursorAFrac);
      const xB = this._fracToX(this.cursorBFrac);
      const dx = Math.abs(xB - xA);
      let dyTxt = '';
      if (this.rawPlot && this.visibleTraces.length) {
        const primary = this.visibleTraces.find((t) => this.isTraceVisible(t.name));
        const arr = primary && this.rawPlot.traces.get(primary.name);
        if (arr) {
          const yA = this._interpAtX(this.rawPlot.x, arr, xA);
          const yB = this._interpAtX(this.rawPlot.x, arr, xB);
          if (yA != null && yB != null) {
            dyTxt = ` · ΔY ${yUnit0 === 'dB' ? (yB - yA).toFixed(1) + ' dB' : formatEngUnit(yB - yA, yUnit0, this.sigDigits)}`;
          }
        }
      }
      deltaText = xUnit === 's' && dx > 1e-12
        ? `Δt ${formatEngUnit(dx, 's', this.sigDigits)} (${formatEngUnit(1 / dx, 'Hz', this.sigDigits)})${dyTxt}`
        : `ΔX ${formatEngUnit(dx, xUnit, this.sigDigits)}${dyTxt}`;
    }

    let hoverText = '';
    if (this.hoverX != null && this.hoverX >= pr.x && this.hoverX <= pr.x + pr.w && this.rawPlot) {
      const frac = (this.hoverX - pr.x) / pr.w;
      const xVal = this._fracToX(frac);
      const xDisp = xVal - this.xOriginOffset;
      const vals = [];
      for (const tr of this.visibleTraces) {
        if (!this.isTraceVisible(tr.name)) continue;
        const arr = this.rawPlot.traces.get(tr.name);
        if (!arr) continue;
        const yv = this._interpAtX(this.rawPlot.x, arr, xVal);
        if (yv != null) {
          const u = this.summary.is_complex ? 'dB' : (tr.summary?.unit_symbol || 'V');
          vals.push(`${tr.name} ${u === 'dB' ? yv.toFixed(1) + ' dB' : formatEngUnit(yv, u, this.sigDigits)}`);
        }
        if (vals.length >= 3) break;
      }
      hoverText = `${formatEngUnit(xDisp, xUnit, this.sigDigits)} · ${vals.join(' · ')}`;
    }

    const trigName = this._activeTriggerTraceName();
    this.cb.onScopeReadout({
      timePerDiv,
      yPerDiv,
      yLocked: !!yr0.locked,
      liveActive: this.liveActive,
      liveModeKind: this.liveModeKind,
      triggerLocked: this.triggerLocked,
      triggerSource: trigName,
      triggerSlope: this.triggerSlope,
      deltaText,
      hoverText,
    });
  }

  // ==========================================================================
  // Crisp DPR-Snapped Rendering (TRUE World-Space 1-2-5 X & Y Gridlines!)
  // ==========================================================================
  renderStatic() {
    const ctx = this.sCtx;
    const tok = this._tokens();
    const prAll = this.plotRect();
    const panes = this.paneLayout();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.fillStyle = tok.bg;
    ctx.fillRect(0, 0, this.width, this.height);

    const xUnit = this.summary ? this.summary.x_unit : 's';
    const isComplex = !!(this.summary && this.summary.is_complex);
    const relXMin = this.xMin - this.xOriginOffset;
    const relXMax = this.xMax - this.xOriginOffset;
    const targetXDivs = Math.max(4, Math.min(9, Math.floor(prAll.w / 92)));
    const xTicks = isComplex
      ? computeLogTicks(this.xMin, this.xMax)
      : compute125Ticks(relXMin, relXMax, targetXDivs);

    const allTraces = [...this.visibleTraces, ...this.mathTraces];

    for (let pi = 0; pi < panes.length; pi++) {
      const pr = panes[pi];
      const yr = this._paneYRange(pr.paneId);
      const yUnit = this._paneUnit(pr.paneId);

      ctx.fillStyle = tok.well;
      ctx.fillRect(pr.x, pr.y, pr.w, pr.h);

      // 1. Faint `1-2-5` Y Graticule
      ctx.font = FONT_MONO_LG;
      const axisTrace = this._axisTrace(pr.paneId);
      const axisInk = (axisTrace && allTraces.find((t) => t.name === axisTrace)?.color) || tok.ink3;

      const targetYTicks = Math.max(3, Math.min(6, Math.floor(pr.h / 36)));
      const yTicks = compute125Ticks(yr.yMin, yr.yMax, targetYTicks);
      for (let ti = 0; ti < yTicks.length; ti++) {
        const val = yTicks[ti];
        const frac = (yr.yMax - val) / Math.max(1e-15, yr.yMax - yr.yMin);
        const py = Math.round(pr.y + frac * pr.h) + 0.5;
        if (py >= pr.y + 1 && py <= pr.y + pr.h - 1) {
          ctx.save();
          if (Math.abs(val) < 1e-12) {
            ctx.strokeStyle = tok.gridMajor;
            ctx.setLineDash([]);
          } else {
            ctx.strokeStyle = tok.grid;
            ctx.setLineDash([]);
          }
          ctx.lineWidth = 1;
          ctx.beginPath();
          ctx.moveTo(pr.x, py);
          ctx.lineTo(pr.x + pr.w, py);
          ctx.stroke();
          ctx.restore();

          ctx.fillStyle = axisInk;
          ctx.textAlign = 'right';
          ctx.textBaseline = 'middle';
          ctx.fillText(yUnit === 'dB' ? `${val.toFixed(0)} dB` : formatEngUnit(val, yUnit, 3), pr.x - 7, py);
        }
      }

      // 2. Calm Dotted World-Space `1-2-5` X Graticule
      const l0 = isComplex ? Math.log10(Math.max(1e-12, this.xMin)) : relXMin;
      const l1 = isComplex ? Math.log10(Math.max(1e-12, this.xMax)) : relXMax;
      const dxSpan = Math.max(1e-15, l1 - l0);

      for (const xVal of xTicks) {
        const frac = ((isComplex ? Math.log10(Math.max(1e-12, xVal)) : xVal) - l0) / dxSpan;
        if (frac < -0.001 || frac > 1.001) continue;
        const px = Math.round(pr.x + frac * pr.w) + 0.5;
        const isTriggerOrigin = !isComplex && this.liveActive && this.liveModeKind === 'trig' && Math.abs(xVal) < dxSpan * 1e-4;
        ctx.save();
        ctx.strokeStyle = isTriggerOrigin ? 'rgba(245, 158, 11, 0.40)' : tok.grid;
                ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(px, pr.y);
        ctx.lineTo(px, pr.y + pr.h);
        ctx.stroke();
        ctx.restore();

        if (pi === panes.length - 1 && px > pr.x + 18 && px < pr.x + pr.w - 18) {
          ctx.fillStyle = isTriggerOrigin ? tok.amber : tok.ink3;
          ctx.textAlign = 'center';
          ctx.textBaseline = 'top';
          const lbl = isTriggerOrigin ? '0 s (T)' : formatEngUnit(xVal, xUnit, 3);
          ctx.fillText(lbl, px, pr.y + pr.h + 6);
        }
      }

      ctx.strokeStyle = tok.border;
      ctx.strokeRect(pr.x + 0.5, pr.y + 0.5, pr.w, pr.h);

      // 3. Traces
      const paneTraces = allTraces.filter((t) => (t.pane ?? 0) === pr.paneId);
      const drawList = (traces, clipRect, dashed, alpha) => {
        ctx.save();
        const isMorphing = this._laneMorphT < 0.999 && this._laneFromRects;
        if (!isMorphing) {
          ctx.beginPath();
          ctx.rect(clipRect.x, clipRect.y, clipRect.w, clipRect.h);
          ctx.clip();
        } else {
          const allPr = this.plotRect();
          ctx.beginPath();
          ctx.rect(allPr.x, allPr.y, allPr.w, allPr.h);
          ctx.clip();
        }
        const activeHover = this.hoveredTraceName || this._curveHoveredTrace;
        ctx.setLineDash(dashed ? [5, 4] : []);
        for (const tr of traces) {
          if (!this.isTraceVisible(tr.name)) continue;
          const v = tr.verts;
          if (!v || v.length < 4) continue;
          const on = tr.axes ? this._onCurrentAxes(tr, pr, this._rangeOf(tr.name, pr.paneId)) : AS_DRAWN;
          if (!on) continue;
          const isHovTr = activeHover && tr.name === activeHover;
          const isDimmedTr = activeHover && !isHovTr && !dashed;
          const trAlpha = isDimmedTr ? alpha * 0.28 : alpha;
          const fromR = isMorphing ? this._laneFromRects.get(tr.name) : null;
          ctx.save();
          ctx.globalAlpha = trAlpha;
          if (fromR && pr.h > 1) {
            const curY = fromR.y + (pr.y - fromR.y) * this._laneMorphT;
            const curH = fromR.h + (pr.h - fromR.h) * this._laneMorphT;
            const syScale = Math.max(0.05, curH / pr.h);
            ctx.translate(0, curY - pr.y * syScale);
            ctx.scale(1, syScale);
          }

          // Area tint marks the hovered trace only: several at once blend into mud
          if (!dashed && isHovTr) {
            const own = this._rangeOf(tr.name, pr.paneId);
            const zeroY = Math.max(pr.y, Math.min(pr.y + pr.h, pr.y + (own.yMax / Math.max(1e-15, own.yMax - own.yMin)) * pr.h));
            ctx.save();
            const grad = ctx.createLinearGradient(0, pr.y, 0, pr.y + pr.h);
            grad.addColorStop(0, hexWithAlpha(tr.color, tok.isLight ? 0.08 : 0.075));
            grad.addColorStop(1, hexWithAlpha(tr.color, 0.005));
            ctx.fillStyle = grad;
            ctx.beginPath();
            let firstX = null;
            let lastX = null;
            for (let i = 0; i < v.length; i += 2) {
              const sx = v[i];
              const sy = v[i + 1];
              if (!Number.isFinite(sx) || !Number.isFinite(sy)) continue;
              const px = pr.x + sx;
              const py = pr.y + sy;
              if (firstX == null) {
                firstX = px;
                ctx.moveTo(px, zeroY);
                ctx.lineTo(px, py);
              } else {
                ctx.lineTo(px, py);
              }
              lastX = px;
            }
            if (firstX != null && lastX != null) {
              ctx.lineTo(lastX, zeroY);
              ctx.closePath();
              ctx.fill();
            }
            ctx.restore();
          }

          // Crisp phosphor trace stroke (thickens cleanly on hover!)
          ctx.save();
          ctx.strokeStyle = tr.color;
          ctx.lineWidth = dashed ? 1.1 : (isHovTr || (tr.name === this.selectedTrace && traces.length > 1) ? 2 : 1.4);
          ctx.lineJoin = v.length > pr.w * 2 ? 'bevel' : 'round'; // round joins are invisible, and slow, on dense traces
          ctx.lineCap = 'round';
          ctx.beginPath();
          const left = pr.x + on.bx;
          const top = pr.y + on.by;
          let started = false;
          for (let i = 0; i < v.length; i += 2) {
            const sx = v[i];
            const sy = v[i + 1];
            if (!Number.isFinite(sx) || !Number.isFinite(sy)) { started = false; continue; }
            const px = left + sx * on.ax;
            const py = top + sy * on.ay;
            if (!started) { ctx.moveTo(px, py); started = true; }
            else ctx.lineTo(px, py);
          }
          ctx.stroke();
          ctx.restore();
          ctx.restore();
        }
        ctx.restore();
      };

      if (this.peekTraces) {
        drawList(this.peekTraces.filter((t) => t.pane === pr.paneId), pr, false, 1.0);
        continue;
      }
      if (this.wipeEnabled && this.baselineTraces && this.baselineTraces.length) {
        const splitX = pr.x + this.wipeFrac * pr.w;
        const basePane = this.baselineTraces.filter((t) => (t.pane ?? 0) === pr.paneId);
        drawList(basePane, { x: pr.x, y: pr.y, w: Math.max(0, splitX - pr.x), h: pr.h }, true, 0.72);
        drawList(paneTraces, { x: splitX, y: pr.y, w: Math.max(0, pr.x + pr.w - splitX), h: pr.h }, false, 1.0);
      } else {
        if (this.ghostTrailTraces && this.ghostTrailTraces.length && this.ghostAlpha > 0.01) {
          const ghostPane = this.ghostTrailTraces.filter((t) => (t.pane ?? 0) === pr.paneId);
          drawList(ghostPane, pr, true, this.ghostAlpha);
        }
        drawList(paneTraces, pr, false, 1.0);
      }
      this._drawLimits(ctx, tok, pr, paneTraces);

      // Subtle pane index tag only when multi-pane is active (top-left inside margin, zero trace overlap)
      if (panes.length > 1) {
        ctx.save();
        ctx.fillStyle = tok.ink3;
        ctx.font = FONT_MONO_STRONG;
        ctx.textAlign = 'left';
        ctx.textBaseline = 'top';
        ctx.fillText(`P${pr.paneId + 1}`, pr.x + 5, pr.y + 4);
        ctx.restore();
      }
    }
    this._drawEvents(ctx, tok, prAll);
    this.overview.draw(ctx, tok);
  }

  /** A band over each event in view, stronger for the one the search is at. */
  _drawEvents(ctx, tok, pr) {
    if (!this.events.length || this.summary?.is_complex) return;
    const per = pr.w / Math.max(1e-18, this.xMax - this.xMin);
    ctx.save();
    ctx.beginPath();
    ctx.rect(pr.x, pr.y, pr.w, pr.h);
    ctx.clip();
    ctx.fillStyle = tok.amber;
    let last = -Infinity;
    for (let i = 0; i < this.events.length; i++) {
      const e = this.events[i];
      if (e.t1 < this.xMin || e.t0 > this.xMax) continue;
      const x = pr.x + (e.t0 - this.xMin) * per;
      if (i !== this.eventAt && x - last < 2) continue;
      last = x;
      ctx.globalAlpha = i === this.eventAt ? 0.22 : 0.1;
      ctx.fillRect(x, pr.y, Math.max(2, (e.t1 - e.t0) * per), pr.h);
    }
    ctx.restore();
  }

  /** Where on the waveform the pointed-at measurement comes from. */
  _drawMeasure(ctx, tok) {
    const s = this.shownMeasure;
    if (!s || this.summary?.is_complex || !this.isTraceVisible(s.name)) return;
    const pane = this.paneLayout().find((p) => p.paneId === this.getTracePane(s.name));
    if (!pane) return;
    const yr = this._rangeOf(s.name, pane.paneId);
    const { m, key } = s;
    const y = (v) => Math.round(pane.y + ((yr.yMax - v) / Math.max(1e-15, yr.yMax - yr.yMin)) * pane.h) + 0.5;
    const x = (t) => Math.round(pane.x + ((t - this.xMin) / Math.max(1e-18, this.xMax - this.xMin)) * pane.w) + 0.5;
    ctx.save();
    ctx.beginPath();
    ctx.rect(pane.x, pane.y, pane.w, pane.h);
    ctx.clip();
    ctx.strokeStyle = ctx.fillStyle = tok.amber;
    const line = (x0, y0, x1, y1) => { ctx.beginPath(); ctx.moveTo(x0, y0); ctx.lineTo(x1, y1); ctx.stroke(); };
    const [from, to] = [x(m.from), x(m.to)];
    ctx.setLineDash([5, 4]);
    const levels = { min: [m.min], max: [m.max], pp: [m.min, m.max], mean: [m.mean], rms: [m.rms] }[key];
    for (const v of levels || []) line(from, y(v), to, y(v));
    const at = m.at[key === 'freq' || key === 'duty' ? 'period' : key];
    if (Array.isArray(at)) {
      ctx.globalAlpha = 0.16;
      ctx.fillRect(x(at[0]), pane.y, Math.max(1, x(at[1]) - x(at[0])), pane.h);
      ctx.globalAlpha = 1;
      for (const t of at) line(x(t), pane.y, x(t), pane.y + pane.h);
    } else if (at != null) {
      ctx.setLineDash([]);
      const v = key === 'min' ? m.min : key === 'max' ? m.max : null;
      if (v == null) line(x(at), pane.y, x(at), pane.y + pane.h);
      else { ctx.beginPath(); ctx.arc(x(at), y(v), 4, 0, Math.PI * 2); ctx.fill(); }
    }
    ctx.restore();
  }

  /** Dashed line per limit, and the parts of the trace beyond it redrawn in red. */
  _drawLimits(ctx, tok, pr, traces) {
    if (!this.limitLines.length || this._laneMorphT < 0.999) return;
    for (const tr of traces) {
      if (!this.isTraceVisible(tr.name)) continue;
      const yr = this._rangeOf(tr.name, pr.paneId);
      for (const l of this._limitsOf(tr.name)) {
        const y = pr.y + ((yr.yMax - l.y) / Math.max(1e-15, yr.yMax - yr.yMin)) * pr.h;
        const isMax = l.side === 'max';
        const top = isMax ? pr.y : Math.max(pr.y, y);
        const bottom = isMax ? Math.min(pr.y + pr.h, y) : pr.y + pr.h;
        ctx.save();
        ctx.strokeStyle = tok.crimson;
        ctx.fillStyle = tok.crimson;
        if (bottom > top && tr.verts?.length >= 4) {
          ctx.save();
          ctx.beginPath();
          ctx.rect(pr.x, top, pr.w, bottom - top);
          ctx.clip();
          ctx.lineWidth = 2;
          ctx.lineJoin = 'round';
          ctx.beginPath();
          let started = false;
          for (let i = 0; i < tr.verts.length; i += 2) {
            const [sx, sy] = [tr.verts[i], tr.verts[i + 1]];
            if (!Number.isFinite(sx) || !Number.isFinite(sy)) { started = false; continue; }
            ctx[started ? 'lineTo' : 'moveTo'](pr.x + sx, pr.y + sy);
            started = true;
          }
          ctx.stroke();
          ctx.restore();
        }
        if (y > pr.y && y < pr.y + pr.h) {
          ctx.globalAlpha = 0.75;
          ctx.setLineDash([5, 4]);
          ctx.beginPath();
          ctx.moveTo(pr.x, Math.round(y) + 0.5);
          ctx.lineTo(pr.x + pr.w, Math.round(y) + 0.5);
          ctx.stroke();
          ctx.globalAlpha = 1;
          ctx.font = FONT_MONO_STRONG;
          ctx.textAlign = 'right';
          // On the side the signal should not be on, unless there is no room for it there.
          const above = isMax ? y - pr.y > 14 : pr.y + pr.h - y < 14;
          ctx.textBaseline = above ? 'bottom' : 'top';
          const shown = this.summary?.is_complex ? `${l.y.toFixed(1)} dB` : formatEngUnit(l.value, tr.summary?.unit_symbol || 'V', 4);
          ctx.fillText(`${l.side} ${shown}`, pr.x + pr.w - 6, above ? y - 3 : y + 4);
        }
        ctx.restore();
      }
    }
  }

  renderOverlay() {
    const ctx = this.oCtx;
    const tok = this._tokens();
    const prAll = this.plotRect();
    const panes = this.paneLayout();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.clearRect(0, 0, this.width, this.height);

    // 1. Hardware Trigger Level Marker on Right Edge (always visible in transient mode, draggable directly!)
    if (this.summary && !this.summary.is_complex && panes.length) {
      const trigName = this._activeTriggerTraceName() || (this.visibleTraces[0]?.name ?? null);
      const paneId = trigName ? this.getTracePane(trigName) : 0;
      const pane = panes.find((p) => p.paneId === paneId) || panes[0];
      const yr = this._rangeOf(trigName, pane.paneId);
      let lvl = this.triggerLevel;
      if (lvl == null) {
        const srcArr = (trigName && this.ring.traces.get(trigName)) || (trigName && this.rawPlot?.traces.get(trigName));
        if (srcArr && srcArr.length) {
          let lo = Infinity, hi = -Infinity;
          for (let i = Math.max(0, srcArr.length - 400); i < srcArr.length; i++) {
            if (srcArr[i] < lo) lo = srcArr[i];
            if (srcArr[i] > hi) hi = srcArr[i];
          }
          if (Number.isFinite(lo) && Number.isFinite(hi)) lvl = (lo + hi) * 0.5;
        }
      }
      if (lvl != null && Number.isFinite(lvl)) {
        const fy = Math.max(0, Math.min(1, (yr.yMax - lvl) / Math.max(1e-15, yr.yMax - yr.yMin)));
        const ty = Math.round(pane.y + fy * pane.h) + 0.5;
        ctx.save();
        const rx = pane.x + pane.w;
        ctx.fillStyle = (this.liveActive && !this.triggerLocked) ? tok.ink3 : tok.amber;
        ctx.globalAlpha = this.liveActive || this._dragTarget === 'trig-level' || this._hoverTriggerMarker ? 1.0 : 0.78;
        ctx.beginPath();
        ctx.moveTo(rx + 1, ty);
        ctx.lineTo(rx + 12, ty - 5.5);
        ctx.lineTo(rx + 12, ty + 5.5);
        ctx.closePath();
        ctx.fill();
        if (this._dragTarget === 'trig-level' || this._hoverTriggerMarker || performance.now() < this._showTriggerLineUntil) {
          ctx.strokeStyle = tok.amber;
          ctx.lineWidth = 1;
          ctx.setLineDash([4, 4]);
          ctx.beginPath();
          ctx.moveTo(pane.x, ty);
          ctx.lineTo(rx, ty);
          ctx.stroke();
          ctx.setLineDash([]);
          const arrow = this.triggerSlope === 'falling' ? '↘' : '↗';
          const tlbl = `Trig ${formatEngUnit(lvl, 'V', 3)} ${arrow}`;
          ctx.font = FONT_MONO_STRONG;
          const tw = Math.ceil(ctx.measureText(tlbl).width + 12);
          const bx = rx - tw - 6;
          const by = Math.max(pane.y + 4, Math.min(pane.y + pane.h - 21, ty - 9));
          ctx.fillStyle = tok.surface;
          ctx.strokeStyle = tok.amber;
          ctx.fillRect(bx, by, tw, 17);
          ctx.strokeRect(bx, by, tw, 17);
          ctx.fillStyle = tok.amber;
          ctx.textAlign = 'center';
          ctx.textBaseline = 'middle';
          ctx.fillText(tlbl, bx + tw * 0.5, by + 9);
        }
        ctx.restore();
      }
    }

    // 1.5. Axis-Gutter Hover Discoverability Band ("Drag to scale · Dbl-click to fit")
    if (this._hoverAxis && !this._dragTarget) {
      ctx.save();
      const hint = this._hoverAxis === 'y' ? 'Drag Y to scale V/div · Dbl-click to fit' : 'Drag X to scale T/div · Dbl-click to fit';
      ctx.font = FONT_UI;
      const tw = Math.ceil(ctx.measureText(hint).width + 14);
      if (this._hoverAxis === 'y') {
        const hp = panes.find((p) => p.paneId === this._hoverAxisPaneId) || panes[0];
        if (hp) {
          ctx.fillStyle = tok.isLight ? 'rgba(16, 232, 138, 0.09)' : 'rgba(16, 232, 138, 0.08)';
          ctx.fillRect(2, hp.y, prAll.x - 4, hp.h);
          const bx = prAll.x + 8;
          const by = Math.max(hp.y + 6, Math.min(hp.y + hp.h - 24, (this.hoverY ?? hp.y + 16) - 10));
          ctx.fillStyle = tok.hudGlass;
          ctx.strokeStyle = tok.emerald;
          ctx.lineWidth = 1;
          ctx.fillRect(bx, by, tw, 20);
          ctx.strokeRect(bx, by, tw, 20);
          ctx.fillStyle = tok.ink1;
          ctx.textAlign = 'left';
          ctx.textBaseline = 'middle';
          ctx.fillText(hint, bx + 7, by + 10.5);
        }
      } else if (this._hoverAxis === 'x') {
        ctx.fillStyle = tok.isLight ? 'rgba(16, 232, 138, 0.09)' : 'rgba(16, 232, 138, 0.08)';
        ctx.fillRect(prAll.x, prAll.y + prAll.h + 1, prAll.w, 24);
        const bx = Math.min(prAll.x + prAll.w - tw - 6, Math.max(prAll.x + 6, (this.hoverX ?? prAll.x + 40) - tw * 0.5));
        const by = prAll.y + prAll.h - 24;
        ctx.fillStyle = tok.hudGlass;
        ctx.strokeStyle = tok.emerald;
        ctx.lineWidth = 1;
        ctx.fillRect(bx, by, tw, 20);
        ctx.strokeRect(bx, by, tw, 20);
        ctx.fillStyle = tok.ink1;
        ctx.textAlign = 'left';
        ctx.textBaseline = 'middle';
        ctx.fillText(hint, bx + 7, by + 10.5);
      }
      ctx.restore();
    }

    // 2. Stationary A/B Cursors (OFF by default; readout lives cleanly in the Scope bar, NOT over traces!)
    if (this.cursorsEnabled && this.summary) {
      const xa = Math.round(prAll.x + this.cursorAFrac * prAll.w) + 0.5;
      const xb = Math.round(prAll.x + this.cursorBFrac * prAll.w) + 0.5;
      this._drawCursorRail(ctx, xa, prAll, 'A', tok.emerald);
      this._drawCursorRail(ctx, xb, prAll, 'B', tok.info);
    }

    // 2.5. World-Time-Aligned Clickable Analog Protocol Decoder Ribbon (UART / PWM / I²C / SPI)
    this._packetHitRects = [];
    if (this.decodedPackets.length && this.summary && !this.summary.is_complex) {
      const span = Math.max(1e-18, this.xMax - this.xMin);
      const yTop = prAll.y + 4;
      const hPill = 16;
      ctx.save();
      ctx.beginPath();
      ctx.rect(prAll.x, prAll.y, prAll.w, prAll.h);
      ctx.clip();
      ctx.font = FONT_MONO_STRONG;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      for (const pkt of this.decodedPackets) {
        if (pkt.t_end_s < this.xMin || pkt.t_start_s > this.xMax) continue;
        const x0 = prAll.x + ((pkt.t_start_s - this.xMin) / span) * prAll.w;
        const x1 = prAll.x + ((pkt.t_end_s - this.xMin) / span) * prAll.w;
        const w = Math.max(18, x1 - x0);
        const cx = x0 + (x1 - x0) * 0.5;
        const px0 = x1 - x0 < 18 ? cx - 9 : x0;
        const accent = !pkt.ok
          ? tok.crimson
          : pkt.protocol === 'PWM'
          ? tok.info
          : pkt.protocol === 'I2C'
          ? tok.amber
          : pkt.protocol === 'SPI'
          ? '#A78BFA'
          : tok.emerald;
        ctx.fillStyle = tok.isLight ? 'rgba(255,255,255,0.92)' : 'rgba(13,17,15,0.88)';
        ctx.strokeStyle = accent;
        ctx.lineWidth = 1.2;
        drawRoundRect(ctx, px0 + 0.5, yTop + 0.5, w - 1, hPill, 2);
        ctx.fill();
        ctx.stroke();
        if (w >= 22) {
          ctx.fillStyle = accent;
          ctx.fillText(pkt.label, px0 + w * 0.5, yTop + hPill * 0.5 + 0.5, w - 6);
        }
        this._packetHitRects.push({ x: px0, y: yTop, w, h: hPill, pkt });
      }
      ctx.restore();
    }

    // 2.8. Live Hover Ghost Trace (when hovering any unprobed wire on the schematic!)
    if (this.hoverGhostNet && this.rawPlot && this.summary && panes.length) {
      let ghostY = this.rawPlot.traces.get(this.hoverGhostNet);
      if (!ghostY) {
        const low = this.hoverGhostNet.toLowerCase();
        for (const [k, arr] of this.rawPlot.traces.entries()) {
          if (k.toLowerCase() === low || k.toLowerCase() === `v(${low})`) { ghostY = arr; break; }
        }
      }
      if (ghostY && ghostY.length >= 2) {
        const pane = panes[0];
        let gLo = Infinity, gHi = -Infinity;
        for (let i = 0; i < ghostY.length; i++) {
          const v = ghostY[i];
          if (Number.isFinite(v)) { if (v < gLo) gLo = v; if (v > gHi) gHi = v; }
        }
        if (Number.isFinite(gLo) && Number.isFinite(gHi)) {
          const pad = Math.max(0.2, (gHi - gLo) * 0.14);
          const verts = this._projectRawToVerts(this.rawPlot.x, ghostY, pane, { yMin: gLo - pad, yMax: gHi + pad });
          if (verts.length >= 4) {
            ctx.save();
            ctx.beginPath();
            ctx.rect(pane.x, pane.y, pane.w, pane.h);
            ctx.clip();
            ctx.strokeStyle = tok.emerald;
            ctx.globalAlpha = 0.62;
            ctx.lineWidth = 1.6;
            ctx.setLineDash([5, 4]);
            ctx.beginPath();
            for (let i = 0; i < verts.length; i += 2) {
              const px = pane.x + verts[i];
              const py = pane.y + verts[i + 1];
              if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
            }
            ctx.stroke();
            ctx.setLineDash([]);
            ctx.globalAlpha = 1;
            const tag = `Ghost Preview: V(${this.hoverGhostNet}) [double-click wire to probe]`;
            ctx.font = FONT_MONO_STRONG;
            const tw = Math.ceil(ctx.measureText(tag).width + 12);
            ctx.fillStyle = tok.surface;
            ctx.strokeStyle = tok.emerald;
            ctx.lineWidth = 1;
            ctx.fillRect(pane.x + pane.w - tw - 8.5, pane.y + 5.5, tw, 17);
            ctx.strokeRect(pane.x + pane.w - tw - 8.5, pane.y + 5.5, tw, 17);
            ctx.fillStyle = tok.emeraldBright;
            ctx.textAlign = 'left';
            ctx.textBaseline = 'middle';
            ctx.fillText(tag, pane.x + pane.w - tw - 2, pane.y + 14.5);
            ctx.restore();
          }
        }
      }
    }

    // 3. Synchronized Draggable Playhead Spine (batch scrub/playback mode, never in Live mode)
    if (this.playheadFrac != null && !this.liveActive && this.summary) {
      const px = Math.round(prAll.x + this.playheadFrac * prAll.w) + 0.5;
      const activePh = this._dragTarget === 'playhead' || this._hoverPlayhead;
      ctx.save();
      ctx.strokeStyle = activePh ? tok.emerald : 'rgba(16, 232, 138, 0.58)';
      ctx.lineWidth = activePh ? 2.0 : 1.25;
      ctx.beginPath();
      ctx.moveTo(px, prAll.y);
      ctx.lineTo(px, prAll.y + prAll.h);
      ctx.stroke();

      // Tactile top handle thumb (grab anywhere on line or top pill to scrub schematic live)
      const hw = activePh ? 8 : 6;
      const hh = activePh ? 12 : 9;
      ctx.fillStyle = tok.emerald;
      ctx.beginPath();
      ctx.moveTo(px - hw, prAll.y);
      ctx.lineTo(px + hw, prAll.y);
      ctx.lineTo(px + hw, prAll.y + hh - 4);
      ctx.lineTo(px, prAll.y + hh);
      ctx.lineTo(px - hw, prAll.y + hh - 4);
      ctx.closePath();
      ctx.fill();

      if (this._dragTarget === 'playhead') {
        const tVal = this._fracToX(this.playheadFrac);
        const lbl = formatEngUnit(tVal - this.xOriginOffset, this.summary.x_unit || 's', 3);
        ctx.font = FONT_MONO_STRONG;
        const tw = Math.ceil(ctx.measureText(lbl).width + 12);
        const bx = Math.min(prAll.x + prAll.w - tw - 4, Math.max(prAll.x + 4, px + 10));
        const by = prAll.y + 3;
        ctx.fillStyle = tok.surface;
        ctx.strokeStyle = tok.emerald;
        ctx.lineWidth = 1;
        ctx.fillRect(bx, by, tw, 17);
        ctx.strokeRect(bx, by, tw, 17);
        ctx.fillStyle = tok.emeraldBright;
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(lbl, bx + tw * 0.5, by + 9);
      }
      ctx.restore();
    }

    // 3.5. Magnetic Cursor Snap-to-Edge Diamond Indicator
    if (this._cursorSnapInfo && (this._dragTarget === 'A' || this._dragTarget === 'B')) {
      const sn = this._cursorSnapInfo;
      ctx.save();
      const col = sn.which === 'A' ? tok.emerald : tok.info;
      ctx.fillStyle = col;
      ctx.strokeStyle = tok.surface;
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      ctx.moveTo(sn.x, sn.y - 5.5);
      ctx.lineTo(sn.x + 5.5, sn.y);
      ctx.lineTo(sn.x, sn.y + 5.5);
      ctx.lineTo(sn.x - 5.5, sn.y);
      ctx.closePath();
      ctx.fill();
      ctx.stroke();
      ctx.font = FONT_MONO_STRONG;
      const tw = Math.ceil(ctx.measureText(sn.label).width + 10);
      const bx = Math.min(prAll.x + prAll.w - tw - 4, sn.x + 9);
      const by = Math.max(prAll.y + 4, sn.y - 10);
      ctx.fillStyle = tok.surface;
      ctx.strokeStyle = col;
      ctx.lineWidth = 1;
      ctx.fillRect(bx, by, tw, 16);
      ctx.strokeRect(bx, by, tw, 16);
      ctx.fillStyle = col;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText(sn.label, bx + tw * 0.5, by + 8.5);
      ctx.restore();
    }

    // 4. Live Hover Crosshair + Curve-Tracking Dots + Direct Curve Callout (120fps local, ZERO IPC!)
    const allTraces = [...this.visibleTraces, ...this.mathTraces];
    if (this._hoveredPacket && this.summary && !this.summary.is_complex) {
      const hp = this._hoveredPacket;
      const pkt = hp.pkt;
      const span = Math.max(1e-18, this.xMax - this.xMin);
      const x0 = prAll.x + ((pkt.t_start_s - this.xMin) / span) * prAll.w;
      const x1 = prAll.x + ((pkt.t_end_s - this.xMin) / span) * prAll.w;
      const dur = Math.max(1e-12, pkt.t_end_s - pkt.t_start_s);
      ctx.save();
      // Bit-boundary vertical ticks under hovered packet
      const slices = pkt.protocol === 'UART' ? 10 : pkt.protocol === 'SPI' || pkt.protocol === 'I2C' ? 8 : 2;
      ctx.strokeStyle = 'rgba(56, 189, 248, 0.32)';
      ctx.setLineDash([2, 3]);
      ctx.lineWidth = 1;
      for (let s = 0; s <= slices; s++) {
        const bx = Math.round(x0 + (s / slices) * (x1 - x0)) + 0.5;
        if (bx >= prAll.x && bx <= prAll.x + prAll.w) {
          ctx.beginPath();
          ctx.moveTo(bx, prAll.y + 20);
          ctx.lineTo(bx, prAll.y + prAll.h);
          ctx.stroke();
        }
      }
      ctx.setLineDash([]);
      // Rich decoded breakdown tooltip card
      let detail = `${pkt.protocol}  ${pkt.label} · Δt ${formatEngUnit(dur, 's', 3)} (${formatEngUnit(1 / dur, 'Hz', 3)})`;
      if (pkt.protocol === 'UART' && pkt.value != null && Number.isFinite(pkt.value)) {
        const byte = pkt.value & 0xff;
        const ascii = byte >= 32 && byte <= 126 ? `'${String.fromCharCode(byte)}'` : 'ctrl';
        const bin = byte.toString(2).padStart(8, '0');
        detail = `UART 8N1  0x${byte.toString(16).toUpperCase().padStart(2, '0')} (${ascii}) · ${bin}b · Δt ${formatEngUnit(dur, 's', 3)}`;
      }
      ctx.font = FONT_MONO_LG;
      const tw = Math.ceil(ctx.measureText(detail).width + 16);
      const bx = Math.min(prAll.x + prAll.w - tw - 6, Math.max(prAll.x + 6, hp.x));
      const by = hp.y + hp.h + 5;
      ctx.fillStyle = tok.hudGlass;
      ctx.strokeStyle = tok.info;
      ctx.lineWidth = 1;
      ctx.fillRect(bx, by, tw, 22);
      ctx.strokeRect(bx, by, tw, 22);
      ctx.fillStyle = tok.ink1;
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(detail, bx + 8, by + 11.5);
      ctx.restore();
    }

    if (this.hoverX != null && this.hoverX >= prAll.x && this.hoverX <= prAll.x + prAll.w && this.rawPlot) {
      const px = Math.round(this.hoverX) + 0.5;
      const frac = (this.hoverX - prAll.x) / prAll.w;
      const xVal = this._fracToX(frac);
      ctx.save();
      ctx.strokeStyle = 'rgba(245, 245, 245, 0.24)';
      ctx.setLineDash([3, 3]);
      ctx.beginPath();
      ctx.moveTo(px, prAll.y);
      ctx.lineTo(px, prAll.y + prAll.h);
      ctx.stroke();
      ctx.setLineDash([]);

      let bestCurve = null;
      let bestDist = 16;

      for (const pane of panes) {
        for (const tr of allTraces) {
          if (!this.isTraceVisible(tr.name) || (tr.pane ?? 0) !== pane.paneId) continue;
          const yr = this._rangeOf(tr.name, pane.paneId);
          const dy = Math.max(1e-15, yr.yMax - yr.yMin);
          const yArr = tr.rawY || tr.y || this.rawPlot.traces.get(tr.name);
          if (!yArr) continue;
          const yv = this._interpAtX(this.rawPlot.x, yArr, xVal);
          if (yv == null || !Number.isFinite(yv)) continue;
          const sy = ((yr.yMax - yv) / dy) * pane.h;
          const absY = pane.y + sy;
          if (sy >= -2 && sy <= pane.h + 2) {
            const dY = this.hoverY != null ? Math.abs(absY - this.hoverY) : Infinity;
            if (dY < bestDist) {
              bestDist = dY;
              bestCurve = { tr, yv, absY, yArr, pane };
            }
            const isActiveCurve = (this.hoveredTraceName || this._curveHoveredTrace) === tr.name;
            ctx.fillStyle = isActiveCurve ? tr.color : tok.bg;
            ctx.strokeStyle = tr.color;
            ctx.lineWidth = isActiveCurve ? 2.4 : 1.8;
            ctx.beginPath();
            ctx.arc(px, absY, isActiveCurve ? 4.5 : 3.4, 0, Math.PI * 2);
            ctx.fill();
            ctx.stroke();
          }
        }
      }

      // Floating rich callout next to directly hovered curve (exact value + local slope dV/dt!)
      if (bestCurve && !this._hoveredPacket && !this._dragTarget) {
        const { tr, yv, absY, yArr } = bestCurve;
        const unit = tr.summary?.unit_symbol || tr.unit || 'V';
        let extra = '';
        if (!this.summary?.is_complex && this.rawPlot.x.length > 2) {
          const dt = Math.max(1e-12, (this.xMax - this.xMin) * 0.004);
          const yPrev = this._interpAtX(this.rawPlot.x, yArr, xVal - dt);
          const yNext = this._interpAtX(this.rawPlot.x, yArr, xVal + dt);
          if (yPrev != null && yNext != null) {
            const slope = (yNext - yPrev) / (2 * dt);
            if (Math.abs(slope) > 1e-3 && unit === 'V') {
              const sign = slope >= 0 ? '+' : '−';
              extra = ` · dV/dt ${sign}${formatEngUnit(Math.abs(slope), 'V/s', 2)}`;
            }
          }
        }
        const disp = tr.name.includes('(') || tr.name.includes('#') ? tr.name : `V(${tr.name})`;
        const txt = `${disp}: ${formatEngUnit(yv, unit, 3)}${extra}`;
        ctx.font = FONT_MONO_LG;
        const tw = Math.ceil(ctx.measureText(txt).width + 14);
        const bx = px + 12 + tw > prAll.x + prAll.w ? px - tw - 10 : px + 12;
        const by = Math.max(prAll.y + 6, Math.min(prAll.y + prAll.h - 24, absY - 11));
        ctx.fillStyle = tok.hudGlass;
        ctx.strokeStyle = tr.color;
        ctx.lineWidth = 1;
        ctx.fillRect(bx, by, tw, 21);
        ctx.strokeRect(bx, by, tw, 21);
        ctx.fillStyle = tok.ink1;
        ctx.textAlign = 'left';
        ctx.textBaseline = 'middle';
        ctx.fillText(txt, bx + 7, by + 11);
      }
      ctx.restore();
    }

    // 6. Baseline Wipe Curtain Knife-Edge (`W`)
    if (this.wipeEnabled) {
      const wx = Math.round(prAll.x + this.wipeFrac * prAll.w) + 0.5;
      const midY = prAll.y + prAll.h * 0.5;
      ctx.save();
      ctx.strokeStyle = tok.emerald;
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      ctx.moveTo(wx, prAll.y);
      ctx.lineTo(wx, prAll.y + prAll.h);
      ctx.stroke();
      ctx.fillStyle = tok.bg;
      ctx.strokeStyle = tok.emerald;
      ctx.lineWidth = 1.5;
      drawRoundRect(ctx, wx - 4, midY - 12, 8, 24, 4);
      ctx.fill();
      ctx.stroke();
      ctx.restore();
    }

    this._drawMeasure(ctx, tok);

    // 7. Shift+Drag Box-Zoom Rectangle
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
    ctx.lineWidth = 1.2;
    ctx.setLineDash([4, 3]);
    ctx.beginPath();
    ctx.moveTo(x, pr.y);
    ctx.lineTo(x, pr.y + pr.h);
    ctx.stroke();
    ctx.setLineDash([]);
    ctx.fillStyle = color;
    ctx.fillRect(Math.round(x - 7), Math.round(pr.y), 14, 13);
    ctx.fillStyle = '#0D0D0D';
    ctx.font = FONT_MONO_STRONG;
    ctx.textAlign = 'center';
    ctx.fillText(tag, x, pr.y + 9.5);
    ctx.restore();
  }

  /** Magnetic Snap-to-Edge for A/B cursors: snaps within ±8px (±18px with Shift) to protocol edges, 50% crossings, or peaks. */
  _snapCursorFrac(rawFrac, which, wideSnap = false) {
    this._cursorSnapInfo = null;
    if (!this.summary || this.summary.is_complex || !this.rawPlot) return rawFrac;
    const pr = this.plotRect();
    const span = Math.max(1e-18, this.xMax - this.xMin);
    const tolPx = wideSnap ? 18 : 8;
    const targetX = this.xMin + rawFrac * span;
    let bestFrac = rawFrac;
    let bestPxDist = tolPx + 0.1;
    let bestInfo = null;

    // 1. Protocol frame edges
    for (const pkt of this.decodedPackets) {
      for (const edgeT of [pkt.t_start_s, pkt.t_end_s]) {
        if (edgeT < this.xMin || edgeT > this.xMax) continue;
        const f = (edgeT - this.xMin) / span;
        const d = Math.abs(f - rawFrac) * pr.w;
        if (d < bestPxDist) {
          bestPxDist = d;
          bestFrac = f;
          bestInfo = { which, x: pr.x + f * pr.w, y: pr.y + 16, label: `${pkt.protocol} edge` };
        }
      }
    }

    // 2. Visible trace 50% crossings & local extrema
    const xArr = this.rawPlot.x;
    const tLo = targetX - (tolPx / pr.w) * span;
    const tHi = targetX + (tolPx / pr.w) * span;
    const iStart = Math.max(0, lowerBound(xArr, tLo) - 1);
    const iEnd = Math.min(xArr.length - 1, lowerBound(xArr, tHi) + 1);
    const panes = this.paneLayout();
    const paneMap = new Map(panes.map((p) => [p.paneId, p]));

    for (const tr of this.visibleTraces) {
      if (!this.isTraceVisible(tr.name)) continue;
      const yArr = this.rawPlot.traces.get(tr.name);
      if (!yArr || iEnd <= iStart + 1) continue;
      const pane = paneMap.get(tr.pane ?? 0) || panes[0];
      if (!pane) continue;
      const yr = this._rangeOf(tr.name, pane.paneId);
      const mid = tr.summary?.measurements
        ? (tr.summary.measurements.min + tr.summary.measurements.max) * 0.5
        : (yr.yMin + yr.yMax) * 0.5;
      const yToPx = (yv) => pane.y + ((yr.yMax - yv) / Math.max(1e-15, yr.yMax - yr.yMin)) * pane.h;

      for (let i = iStart; i < iEnd; i++) {
        const y0 = yArr[i];
        const y1 = yArr[i + 1];
        if ((y0 <= mid && y1 > mid) || (y0 >= mid && y1 < mid)) {
          const fracSeg = (mid - y0) / (y1 - y0 || 1e-15);
          const tc = xArr[i] + fracSeg * (xArr[i + 1] - xArr[i]);
          const f = (tc - this.xMin) / span;
          const d = Math.abs(f - rawFrac) * pr.w;
          if (d < bestPxDist) {
            bestPxDist = d;
            bestFrac = f;
            bestInfo = { which, x: pr.x + f * pr.w, y: yToPx(mid), label: y1 > y0 ? '50% ↗' : '50% ↘' };
          }
        }
        if (i > iStart && i < iEnd) {
          const ym = yArr[i - 1];
          const isPeak = y0 > ym && y0 >= y1;
          const isMin = y0 < ym && y0 <= y1;
          if (isPeak || isMin) {
            const f = (xArr[i] - this.xMin) / span;
            const d = Math.abs(f - rawFrac) * pr.w;
            if (d < bestPxDist) {
              bestPxDist = d;
              bestFrac = f;
              bestInfo = { which, x: pr.x + f * pr.w, y: yToPx(y0), label: isPeak ? 'Peak' : 'Min' };
            }
          }
        }
      }
    }

    this._cursorSnapInfo = bestInfo;
    return bestFrac;
  }

  _fracToX(frac) {
    if (this.summary && this.summary.is_complex) {
      const l0 = Math.log10(Math.max(1e-12, this.xMin));
      const l1 = Math.log10(Math.max(1e-12, this.xMax));
      return Math.pow(10, l0 + frac * (l1 - l0));
    }
    return this.xMin + frac * (this.xMax - this.xMin);
  }

  _refreshAfterZoomOrPan(forceFullFetch = false) {
    if (forceFullFetch) this._drawView(true);
    else this._drawSoon();
  }

  /** Redraw the traces for the current view, fetching more detail when zoomed in far enough to need it. */
  _drawView(forceFullFetch = false) {
    if (this.rawPlot) {
      this._projectFromActiveData();
      this.renderStatic();
      this.renderOverlay();
      this.emitReadout();
      // Deep Zoom Full-Resolution Refetch (when not in continuous live ring buffer)
      if (!this.liveActive && this.cb.fetchRawWindow) {
        const xArr = this.rawPlot.x;
        const visSamples = lowerBound(xArr, this.xMax) - lowerBound(xArr, this.xMin);
        const needFull = forceFullFetch || visSamples < 240 || this.xMin < xArr[0] || this.xMax > xArr[xArr.length - 1];
        if (needFull) {
          clearTimeout(this._deepZoomTimer);
          this._deepZoomTimer = setTimeout(async () => {
            try {
              const raw = await this.cb.fetchRawWindow(
                forceFullFetch ? null : this.xMin,
                forceFullFetch ? null : this.xMax
              );
              if (raw && raw.x && raw.x.length) this.setRawPlot(raw);
            } catch (_) {}
          }, 55);
        }
      }
      return;
    }
    this.refreshVertices();
    this.emitReadout();
  }

  _emitLinkedScrubAtViewFrac(viewFrac) {
    if (!this.summary || this.summary.is_complex) return;
    const xVal = this._fracToX(viewFrac);
    const fullSpan = Math.max(1e-18, this.summary.x_max - this.summary.x_min);
    const globalFrac = Math.max(0, Math.min(1, (xVal - this.summary.x_min) / fullSpan));
    this.playheadFrac = viewFrac;
    this.renderOverlay();
    this.cb.onScrubPlayhead?.(globalFrac, xVal);
  }

  _inspectProtocolPacket(pkt) {
    if (!pkt || !this.summary) return;
    this.focusTimeWindow(pkt.t_start_s, pkt.t_end_s);
    const dur = Math.max(1e-12, pkt.t_end_s - pkt.t_start_s);
    // Measure real 10%->90% rise time inside this frame from rawPlot!
    let trText = '';
    if (this.rawPlot && this.rawPlot.x.length >= 4) {
      const tr = this.visibleTraces.find((t) => this.isTraceVisible(t.name));
      const yArr = tr ? this.rawPlot.traces.get(tr.name) : null;
      if (yArr) {
        const i0 = Math.max(0, lowerBound(this.rawPlot.x, pkt.t_start_s - dur * 0.1));
        const i1 = Math.min(yArr.length - 1, lowerBound(this.rawPlot.x, pkt.t_end_s + dur * 0.1));
        let lo = Infinity, hi = -Infinity;
        for (let i = i0; i <= i1; i++) {
          if (yArr[i] < lo) lo = yArr[i];
          if (yArr[i] > hi) hi = yArr[i];
        }
        const amp = hi - lo;
        if (amp > 0.1) {
          const v10 = lo + 0.1 * amp;
          const v90 = lo + 0.9 * amp;
          let t10 = null, t90 = null;
          for (let i = i0; i < i1; i++) {
            if (t10 == null && yArr[i] <= v10 && yArr[i + 1] > v10) {
              const f = (v10 - yArr[i]) / Math.max(1e-15, yArr[i + 1] - yArr[i]);
              t10 = this.rawPlot.x[i] + f * (this.rawPlot.x[i + 1] - this.rawPlot.x[i]);
            }
            if (t10 != null && t90 == null && yArr[i] < v90 && yArr[i + 1] >= v90) {
              const f = (v90 - yArr[i]) / Math.max(1e-15, yArr[i + 1] - yArr[i]);
              t90 = this.rawPlot.x[i] + f * (this.rawPlot.x[i + 1] - this.rawPlot.x[i]);
              break;
            }
          }
          if (t10 != null && t90 != null && t90 > t10) {
            trText = ` · t_rise ${formatEngUnit(t90 - t10, 's', 3)}`;
          }
        }
      }
    }
    this.cb.onProtocolFrameInspect?.(
      `${pkt.protocol} [${pkt.label}] · Δt ${formatEngUnit(dur, 's', 3)} (${formatEngUnit(1 / dur, 'Hz', 3)})${trText}`
    );
  }

  // ==========================================================================
  // Real Hardware Oscilloscope Mouse / Trackpad Ergonomics
  // ==========================================================================
  /** Abandon the drag in progress and restore the view it started from. Returns false if nothing was dragging. */
  cancelDrag() {
    const target = this._dragTarget;
    if (!target) return false;
    this._dragTarget = null;
    this._panStart = null;
    this._boxStart = null;
    this._boxCur = null;
    this._cursorSnapInfo = null;
    Object.assign(this, this._dragUndo);
    this.staticCanvas.style.cursor = 'grab';
    if (target === 'playhead' && this._dragUndo.playheadFrac != null) this._emitLinkedScrubAtViewFrac(this._dragUndo.playheadFrac);
    this._refreshAfterZoomOrPan();
    return true;
  }

  _bindEvents() {
    const cv = this.staticCanvas;
    cv.addEventListener('pointercancel', () => this.cancelDrag());
    cv.addEventListener('lostpointercapture', () => this.cancelDrag());
    cv.addEventListener('pointerdown', (e) => {
      if (e.button === 2) return;
      this._cancelViewportGlide();
      this._dragUndo = {
        xMin: this.xMin, xMax: this.xMax, yMin: this.yMin, yMax: this.yMax, userZoomedX: this.userZoomedX,
        paneYRanges: new Map(this.paneYRanges), ownRanges: new Map(this.ownRanges), cursorAFrac: this.cursorAFrac, cursorBFrac: this.cursorBFrac,
        wipeFrac: this.wipeFrac, triggerLevel: this.triggerLevel, playheadFrac: this.playheadFrac,
      };
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const pr = this.plotRect();
      const pane = this._paneAtY(sy);
      const xa = pr.x + this.cursorAFrac * pr.w;
      const xb = pr.x + this.cursorBFrac * pr.w;
      const wx = pr.x + this.wipeFrac * pr.w;
      const phx = this.playheadFrac != null && !this.liveActive ? pr.x + this.playheadFrac * pr.w : null;

      // 0. Clickable Protocol Ribbon Frame -> smooth zoom + live rise-time / edge measurements!
      for (let i = this._packetHitRects.length - 1; i >= 0; i--) {
        const h = this._packetHitRects[i];
        if (sx >= h.x && sx <= h.x + h.w && sy >= h.y && sy <= h.y + h.h) {
          this._inspectProtocolPacket(h.pkt);
          return;
        }
      }

      const strip = this.overview.hit(sx, sy);
      if (strip) {
        this._pushZoomSnapshot();
        if (strip === 'run') {
          [this.xMin, this.xMax] = this.overview.centredOn(sx, [this.xMin, this.xMax]);
          this.userZoomedX = true;
          this._refreshAfterZoomOrPan();
        }
        this._dragTarget = 'overview';
        this._panStart = { sx, what: strip === 'run' ? 'window' : strip, view: [this.xMin, this.xMax] };
      } else if (this.summary && !this.summary.is_complex && sx >= pr.x + pr.w - 4) {
        // Drag hardware trigger level triangle on right Y edge!
        this._dragTarget = 'trig-level';
        this._dragPaneIdx = pane.paneId;
        this._showTriggerLineUntil = performance.now() + 2000;
      } else if (phx != null && Math.abs(sx - phx) < 10) {
        this._dragTarget = 'playhead';
      } else if (e.altKey && sx >= pr.x && sx <= pr.x + pr.w && sy >= pr.y && sy <= pr.y + pr.h) {
        // Alt+Drag anywhere inside scope -> direct linked schematic playback scrub!
        this._dragTarget = 'playhead';
        const f = Math.max(0, Math.min(1, (sx - pr.x) / pr.w));
        this._emitLinkedScrubAtViewFrac(f);
      } else if (this.wipeEnabled && Math.abs(sx - wx) < 10) {
        this._dragTarget = 'wipe';
      } else if (this.cursorsEnabled && Math.abs(sx - xa) < 10) {
        this._dragTarget = 'A';
      } else if (this.cursorsEnabled && Math.abs(sx - xb) < 10) {
        this._dragTarget = 'B';
      } else if (sx < pr.x && sy >= pane.y && sy <= pane.y + pane.h) {
        // Direct Y-axis gutter drag -> scale V/div around pane midpoint!
        const yr = this._paneYRange(pane.paneId);
        this._dragTarget = 'scale-y';
        this._dragPaneIdx = pane.paneId;
        this._panStart = { sx, sy, xMin: this.xMin, xMax: this.xMax, yMin: yr.yMin, yMax: yr.yMax, pane };
      } else if (sy > pr.y + pr.h && sx >= pr.x && sx <= pr.x + pr.w) {
        // Direct X-axis gutter drag -> scale T/div around viewport center!
        this._dragTarget = 'scale-x';
        this._panStart = { sx, sy, xMin: this.xMin, xMax: this.xMax, pane };
      } else if (e.shiftKey && sx >= pr.x && sx <= pr.x + pr.w && sy >= pr.y && sy <= pr.y + pr.h) {
        // Shift+Drag = Box-Zoom X & Y
        this._dragTarget = 'box';
        this._dragPaneIdx = pane.paneId;
        this._boxStart = { x: sx, y: sy };
        this._boxCur = { x: sx, y: sy };
      } else if (sx >= pr.x && sx <= pr.x + pr.w && sy >= pr.y && sy <= pr.y + pr.h) {
        // Plain Left-Drag inside plot = SMOOTH PAN X & Y (like a real scope!)
        const yr = this._paneYRange(pane.paneId);
        this._dragTarget = 'pan-xy';
        this._dragPaneIdx = pane.paneId;
        this._panStart = { sx, sy, xMin: this.xMin, xMax: this.xMax, yMin: yr.yMin, yMax: yr.yMax, pane };
        cv.style.cursor = 'grabbing';
      }
      if (this._dragTarget) cv.setPointerCapture(e.pointerId);
    });

    cv.addEventListener('pointermove', (e) => {
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const pr = this.plotRect();
      const frac = Math.max(0, Math.min(1, (sx - pr.x) / pr.w));

      if (this._dragTarget === 'trig-level') {
        const trig = this._activeTriggerTraceName() || this.visibleTraces[0]?.name;
        const pane = this.paneLayout().find((p) => p.paneId === this.getTracePane(trig)) || this._paneAtY(sy);
        const yr = this._rangeOf(trig, pane.paneId);
        const fy = Math.max(0.02, Math.min(0.98, (sy - pane.y) / Math.max(20, pane.h)));
        this.triggerLevel = yr.yMax - fy * (yr.yMax - yr.yMin);
        this._showTriggerLineUntil = performance.now() + 1800;
        this._applyTriggeredView();
        this._projectFromActiveData();
        this.renderStatic();
        this._overlaySoon();
        return;
      }
      if (this._dragTarget === 'overview') {
        const { sx: from, what, view } = this._panStart;
        [this.xMin, this.xMax] = this.overview.drag(what, from, sx, view);
        this.userZoomedX = true;
        this._refreshAfterZoomOrPan();
        return;
      }
      if (this._dragTarget === 'playhead') {
        this._emitLinkedScrubAtViewFrac(frac);
        return;
      }
      if (this._dragTarget === 'A') {
        const snapped = this._snapCursorFrac(frac, 'A', e.shiftKey);
        this.cursorAFrac = snapped;
        this._emitLinkedScrubAtViewFrac(snapped);
        this._overlaySoon();
        return;
      }
      if (this._dragTarget === 'B') {
        const snapped = this._snapCursorFrac(frac, 'B', e.shiftKey);
        this.cursorBFrac = snapped;
        this._emitLinkedScrubAtViewFrac(snapped);
        this._overlaySoon();
        return;
      }
      if (this._dragTarget === 'wipe') { this.wipeFrac = frac; this.renderStatic(); this.renderOverlay(); return; }
      if (this._dragTarget === 'box') { this._boxCur = { x: sx, y: sy }; this._overlaySoon(); return; }

      // Direct Axis Scaling: drag X-gutter horizontally to scale T/div, Y-gutter vertically to scale V/div!
      if (this._dragTarget === 'scale-x' && this._panStart) {
        const factor = Math.pow(1.006, this._panStart.sx - sx);
        if (this.summary && this.summary.is_complex) {
          const l0 = Math.log10(Math.max(1e-12, this._panStart.xMin));
          const l1 = Math.log10(Math.max(1e-12, this._panStart.xMax));
          const lc = (l0 + l1) * 0.5;
          const half = Math.max(0.05, Math.min(4.0, (l1 - l0) * 0.5 * factor));
          this.xMin = Math.pow(10, lc - half);
          this.xMax = Math.pow(10, lc + half);
        } else {
          const xc = (this._panStart.xMin + this._panStart.xMax) * 0.5;
          const half = Math.max(1e-11, (this._panStart.xMax - this._panStart.xMin) * 0.5 * factor);
          this.xMin = xc - half;
          this.xMax = xc + half;
        }
        this.userZoomedX = true;
        this._refreshAfterZoomOrPan();
        return;
      }
      if (this._dragTarget === 'scale-y' && this._panStart) {
        const factor = Math.pow(1.008, sy - this._panStart.sy);
        const yc = (this._panStart.yMin + this._panStart.yMax) * 0.5;
        const half = Math.max(1e-9, (this._panStart.yMax - this._panStart.yMin) * 0.5 * factor);
        const nyMin = yc - half;
        const nyMax = yc + half;
        this._setYRange(this._dragPaneIdx, { yMin: nyMin, yMax: nyMax, locked: true });
        this._refreshAfterZoomOrPan();
        return;
      }

      if ((this._dragTarget === 'pan-x' || this._dragTarget === 'pan-xy') && this._panStart) {
        const dxFrac = (sx - this._panStart.sx) / pr.w;
        if (this.summary && this.summary.is_complex) {
          const l0 = Math.log10(Math.max(1e-12, this._panStart.xMin));
          const l1 = Math.log10(Math.max(1e-12, this._panStart.xMax));
          const shift = dxFrac * (l1 - l0);
          this.xMin = Math.pow(10, l0 - shift);
          this.xMax = Math.pow(10, l1 - shift);
        } else {
          const span = this._panStart.xMax - this._panStart.xMin;
          this.xMin = this._panStart.xMin - dxFrac * span;
          this.xMax = this._panStart.xMax - dxFrac * span;
        }
        this.userZoomedX = true;
      }
      if ((this._dragTarget === 'pan-y' || this._dragTarget === 'pan-xy') && this._panStart) {
        const dyFrac = (sy - this._panStart.sy) / Math.max(20, this._panStart.pane.h);
        const ySpan = this._panStart.yMax - this._panStart.yMin;
        const nyMin = this._panStart.yMin + dyFrac * ySpan;
        const nyMax = this._panStart.yMax + dyFrac * ySpan;
        this._setYRange(this._dragPaneIdx, { yMin: nyMin, yMax: nyMax, locked: true });
      }
      if (this._dragTarget && this._dragTarget.startsWith('pan-')) {
        if (Math.hypot(sx - this._panStart.sx, sy - this._panStart.sy) > 3) this._panStart.moved = true;
        this._refreshAfterZoomOrPan();
        return;
      }

      // Contextual cursor & discoverable hover affordances (packet breakdown, axis gutter, trigger preview, direct curve hover)
      const hitPkt = this._packetHitRects.find((h) => sx >= h.x && sx <= h.x + h.w && sy >= h.y && sy <= h.y + h.h) || null;
      const onPlayhead = this.playheadFrac != null && !this.liveActive && Math.abs(sx - (pr.x + this.playheadFrac * pr.w)) < 10;
      const onTrigEdge = !!(this.summary && !this.summary.is_complex && sx >= pr.x + pr.w - 4 && sy >= pr.y && sy <= pr.y + pr.h);
      const onYGutter = sx < pr.x && sy >= pr.y && sy <= pr.y + pr.h;
      const strip = this.overview.hit(sx, sy);
      const onXGutter = !strip && sy > pr.y + pr.h && sx >= pr.x && sx <= pr.x + pr.w;

      this._hoveredPacket = hitPkt;
      this._hoverPlayhead = onPlayhead;
      this._hoverTriggerMarker = onTrigEdge;
      this._hoverAxis = onYGutter ? 'y' : onXGutter ? 'x' : null;
      if (onYGutter) this._hoverAxisPaneId = this._paneAtY(sy).paneId;

      if (strip) cv.style.cursor = strip === 'window' ? 'grab' : strip === 'run' ? 'pointer' : 'ew-resize';
      else if (hitPkt) cv.style.cursor = 'pointer';
      else if (onPlayhead) cv.style.cursor = 'ew-resize';
      else if (onTrigEdge) cv.style.cursor = 'ns-resize';
      else if (onYGutter) cv.style.cursor = 'ns-resize';
      else if (onXGutter) cv.style.cursor = 'ew-resize';
      else cv.style.cursor = e.shiftKey ? 'crosshair' : 'grab';

      // Find nearest trace curve within 16px vertically for bidirectional hover cross-highlighting
      let nextCurve = null;
      if (sx >= pr.x && sx <= pr.x + pr.w && sy >= pr.y && sy <= pr.y + pr.h && this.rawPlot && !hitPkt) {
        const xVal = this._fracToX((sx - pr.x) / pr.w);
        const panes = this.paneLayout();
        const allTraces = [...this.visibleTraces, ...this.mathTraces];
        let bestD = 16;
        for (const pane of panes) {
          if (sy < pane.y - 6 || sy > pane.y + pane.h + 6) continue;
          for (const tr of allTraces) {
            if (!this.isTraceVisible(tr.name) || (tr.pane ?? 0) !== pane.paneId) continue;
            const yr = this._rangeOf(tr.name, pane.paneId);
            const dy = Math.max(1e-15, yr.yMax - yr.yMin);
            const yArr = tr.rawY || tr.y || this.rawPlot.traces.get(tr.name);
            if (!yArr) continue;
            const yv = this._interpAtX(this.rawPlot.x, yArr, xVal);
            if (yv == null || !Number.isFinite(yv)) continue;
            const absY = pane.y + ((yr.yMax - yv) / dy) * pane.h;
            const d = Math.abs(absY - sy);
            if (d < bestD) { bestD = d; nextCurve = tr.name; }
          }
        }
      }
      const curveChanged = nextCurve !== this._curveHoveredTrace;
      this._curveHoveredTrace = nextCurve;

      this.hoverX = sx;
      this.hoverY = sy;
      if (curveChanged) {
        this.renderStatic();
        this.cb.onHoverTrace?.(nextCurve);
      }
      this._overlaySoon();
    });

    cv.addEventListener('pointerup', () => {
      if (this._dragTarget === 'box' && this._boxStart && this._boxCur) {
        const dx = Math.abs(this._boxCur.x - this._boxStart.x);
        const dy = Math.abs(this._boxCur.y - this._boxStart.y);
        if (dx > 12 && dy > 12) {
          const pane = this._paneAtY(this._boxStart.y);
          const yr = this._paneYRange(pane.paneId);
          this._pushZoomSnapshot();
          const f0 = Math.max(0, Math.min(1, (Math.min(this._boxStart.x, this._boxCur.x) - pane.x) / pane.w));
          const f1 = Math.max(0, Math.min(1, (Math.max(this._boxStart.x, this._boxCur.x) - pane.x) / pane.w));
          const g0 = Math.max(0, Math.min(1, (Math.min(this._boxStart.y, this._boxCur.y) - pane.y) / pane.h));
          const g1 = Math.max(0, Math.min(1, (Math.max(this._boxStart.y, this._boxCur.y) - pane.y) / pane.h));
          const nx0 = this._fracToX(f0);
          const nx1 = this._fracToX(f1);
          const nyMax = yr.yMax - g0 * (yr.yMax - yr.yMin);
          const nyMin = yr.yMax - g1 * (yr.yMax - yr.yMin);
          if (nx1 > nx0) { this.xMin = nx0; this.xMax = nx1; this.userZoomedX = true; }
          if (nyMax > nyMin) {
            this._setYRange(pane.paneId, { yMin: nyMin, yMax: nyMax, locked: true });
          }
          this._refreshAfterZoomOrPan();
        } else if (dx > 6 && !this.summary?.is_complex) {
          // A flat box is a stretch of time: put the cursors at its ends, which measures it.
          const f = (x) => Math.max(0, Math.min(1, (x - pr0.x) / pr0.w));
          const pr0 = this.plotRect();
          this.cursorAFrac = f(Math.min(this._boxStart.x, this._boxCur.x));
          this.cursorBFrac = f(Math.max(this._boxStart.x, this._boxCur.x));
          this.cursorsEnabled = true;
          this.cb.onCursorsPlaced?.();
        }
      }
      if (this._dragTarget === 'pan-xy' && this._panStart && !this._panStart.moved && this._curveHoveredTrace) this.cb.onSelectTrace?.(this._curveHoveredTrace);
      this._dragTarget = null;
      this._panStart = null;
      this._boxStart = null;
      this._boxCur = null;
      this._cursorSnapInfo = null;
      cv.style.cursor = 'grab';
      this.renderOverlay();
    });

    cv.addEventListener('pointerleave', () => {
      const hadCurve = this._curveHoveredTrace != null;
      this.hoverX = null;
      this.hoverY = null;
      this._hoverPlayhead = false;
      this._hoverAxis = null;
      this._hoverTriggerMarker = false;
      this._hoveredPacket = null;
      this._curveHoveredTrace = null;
      if (hadCurve) {
        this.renderStatic();
        this.cb.onHoverTrace?.(null);
      }
      this.renderOverlay();
      this.emitReadout();
    });

    cv.addEventListener('dblclick', (e) => {
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const pr = this.plotRect();
      if (this.overview.hit(sx, sy)) { this.resetZoomAll(); return; }
      if (sx < pr.x) {
        const pane = this._paneAtY(sy);
        this.resetPaneYRange(pane.paneId);
      } else if (sy > pr.y + pr.h && this.summary) {
        this.userZoomedX = false;
        this.xOriginOffset = 0;
        const txMin = this.summary.x_min;
        const txMax = this.summary.x_max > this.summary.x_min ? this.summary.x_max : this.summary.x_min + 1e-3;
        this._glideViewportTo({ xMin: txMin, xMax: txMax, durationMs: 180, immediateDeep: true });
      } else {
        this.resetZoomAll();
      }
    });

    cv.addEventListener('contextmenu', (e) => {
      e.preventDefault();
      const rect = cv.getBoundingClientRect();
      const pane = this._paneAtY(e.clientY - rect.top);
      const pr = this.plotRect();
      const frac = (e.clientX - rect.left - pr.x) / pr.w;
      const at = frac >= 0 && frac <= 1 && this.summary && !this.summary.is_complex ? this._fracToX(frac) : null;
      this.cb.onContextMenu?.(e.clientX, e.clientY, pane.paneId, at);
    });

    // Smooth Hardware-Scope Wheel Zoom: X (plain), Y (Shift or Y-gutter), Both (Cmd/Ctrl pinch)
    cv.addEventListener('wheel', (e) => {
      if (!this.summary) return;
      e.preventDefault();
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const pr = this.plotRect();
      const pane = this._paneAtY(sy);

      // Smooth proportional zoom factor for both trackpad gestures and stepped mouse wheels
      const normDelta = Math.max(-120, Math.min(120, e.deltaY));
      const factor = Math.pow(1.0022, normDelta);
      const onYGutter = sx < pr.x;
      const zoomY = onYGutter || e.shiftKey || e.ctrlKey || e.metaKey;
      const zoomX = !onYGutter && (!e.shiftKey || e.ctrlKey || e.metaKey);

      let nextXMin = this._vpGlideTarget?.xMin ?? this.xMin;
      let nextXMax = this._vpGlideTarget?.xMax ?? this.xMax;
      const nextYMap = new Map();

      if (zoomX) {
        if (this.liveActive && !this.userZoomedX) {
          this.liveWindowSpan = Math.max(1e-7, Math.min(2.0, this.liveWindowSpan * factor));
          if (this.liveModeKind === 'trig') this._applyTriggeredView();
          else {
            this.xMax = this.rollCursorT || this.xMax;
            this.xMin = this.xMax - this.liveWindowSpan;
          }
          this._refreshAfterZoomOrPan();
          return;
        } else {
          const fx = Math.max(0, Math.min(1, (sx - pr.x) / pr.w));
          if (this.summary.is_complex) {
            const l0 = Math.log10(Math.max(1e-12, nextXMin));
            const l1 = Math.log10(Math.max(1e-12, nextXMax));
            const lc = l0 + fx * (l1 - l0);
            const span = Math.max(0.05, Math.min(8, (l1 - l0) * factor));
            nextXMin = Math.pow(10, lc - fx * span);
            nextXMax = Math.pow(10, lc + (1 - fx) * span);
          } else {
            const xc = nextXMin + fx * (nextXMax - nextXMin);
            const span = Math.max(1e-11, (nextXMax - nextXMin) * factor);
            nextXMin = xc - fx * span;
            nextXMax = xc + (1 - fx) * span;
          }
          this.userZoomedX = true;
        }
      }

      if (zoomY) {
        const curTgt = this._vpGlideTarget?.paneYRanges?.get(pane.paneId);
        const yr = curTgt || this._paneYRange(pane.paneId);
        const fy = Math.max(0, Math.min(1, (sy - pane.y) / Math.max(20, pane.h)));
        const yc = yr.yMax - fy * (yr.yMax - yr.yMin);
        const span = Math.max(1e-9, (yr.yMax - yr.yMin) * factor);
        nextYMap.set(pane.paneId, { yMin: yc - (1 - fy) * span, yMax: yc + fy * span, locked: true });
      }

      this._glideViewportTo({
        xMin: zoomX ? nextXMin : null,
        xMax: zoomX ? nextXMax : null,
        paneYRanges: nextYMap.size ? nextYMap : null,
        durationMs: 85,
      });
    }, { passive: false });
  }
}

/** Unit of a plotted expression, or none if it isn't plain volts, amperes or their product or ratio. */
export function expressionUnit(expr) {
  const e = String(expr).replace(/\s+/g, '');
  const [volts, amps] = [/\bv\(/i.test(e), /\bi\(/i.test(e)];
  if (/[a-z]{3,}\(/i.test(e.replace(/\b(abs|min|max)\(/gi, '('))) return '';
  if (/^[^*/^]*$/.test(e)) return amps ? (volts ? '' : 'A') : 'V';
  if (volts && amps && /^[^/^]*\*[^/^*]*$/.test(e)) return 'W';
  if (/^[^/*^]*v\([^/*^]*\/[^/*^]*i\([^/*^]*$/i.test(e)) return 'Ω';
  if (/^[\d.e+-]*\*?[^*/^]*(\/[\d.]+)?$/i.test(e)) return amps && !volts ? 'A' : volts && !amps ? 'V' : '';
  return '';
}

/** Safe zero-eval Live Waveform Math Expression Parser & Evaluator. */
export function evalWaveformExpr(expr, rawPlot) {
  const n = rawPlot.x.length;
  if (n === 0) return { ok: false, error: 'No simulation data loaded' };

  const src = String(expr).replace(/\bd\s*\/\s*dt\s*\(/gi, 'deriv(');
  const tokens = [];
  let i = 0;
  while (i < src.length) {
    const ch = src[i];
    if (/\s/.test(ch)) { i++; continue; }
    if ('+-*/^(),'.includes(ch)) { tokens.push({ t: ch, v: ch }); i++; continue; }
    if (/[0-9.]/.test(ch)) {
      let j = i;
      while (j < src.length && /[0-9.eE+\-]/.test(src[j])) {
        if ((src[j] === '+' || src[j] === '-') && j > i && !/[eE]/.test(src[j - 1])) break;
        j++;
      }
      const num = parseFloat(src.slice(i, j));
      if (!Number.isFinite(num)) return { ok: false, error: `Invalid number "${src.slice(i, j)}"` };
      tokens.push({ t: 'num', v: num });
      i = j;
      continue;
    }
    if (/[A-Za-z_#]/.test(ch)) {
      let j = i;
      while (j < src.length && /[A-Za-z0-9_#+\-.]/.test(src[j])) {
        if ((src[j] === '+' || src[j] === '-') && j > i) break;
        j++;
      }
      tokens.push({ t: 'id', v: src.slice(i, j) });
      i = j;
      continue;
    }
    return { ok: false, error: `Unexpected character "${ch}"` };
  }

  let pos = 0;
  const peek = () => tokens[pos];
  const eat = (expected) => {
    const tok = tokens[pos];
    if (expected && (!tok || tok.t !== expected)) throw new Error(`Expected "${expected}"`);
    pos++;
    return tok;
  };

  const lookupTrace = (rawName, kind) => {
    const low = rawName.toLowerCase();
    for (const [k, arr] of rawPlot.traces.entries()) {
      const kl = k.toLowerCase();
      if (kind === 'I') {
        if (kl === `v_am_${low}#branch` || kl === `${low}#branch` || kl === low) return arr;
      } else if (kl === low || kl === `v(${low})`) {
        return arr;
      }
    }
    throw new Error(`Unknown signal "${kind ? `${kind}(${rawName})` : rawName}"`);
  };

  const broadcast = (val) => {
    if (Array.isArray(val) || ArrayBuffer.isView(val)) return val;
    const arr = new Float64Array(n);
    arr.fill(val);
    return arr;
  };

  const binOp = (a, b, fn) => {
    const A = broadcast(a);
    const B = broadcast(b);
    const out = new Float64Array(n);
    for (let k = 0; k < n; k++) out[k] = fn(A[k], B[k]);
    return out;
  };

  const parseExpr = () => {
    let left = parseTerm();
    while (peek() && (peek().t === '+' || peek().t === '-')) {
      const op = eat().t;
      const right = parseTerm();
      left = binOp(left, right, op === '+' ? (a, b) => a + b : (a, b) => a - b);
    }
    return left;
  };

  const parseTerm = () => {
    let left = parsePow();
    while (peek() && (peek().t === '*' || peek().t === '/')) {
      const op = eat().t;
      const right = parsePow();
      left = binOp(left, right, op === '*' ? (a, b) => a * b : (a, b) => (Math.abs(b) < 1e-30 ? 0 : a / b));
    }
    return left;
  };

  const parsePow = () => {
    let left = parseUnary();
    if (peek() && peek().t === '^') {
      eat('^');
      return binOp(left, parsePow(), (a, b) => Math.pow(a, b));
    }
    return left;
  };

  const parseUnary = () => {
    if (peek() && peek().t === '-') { eat('-'); return binOp(0, parseUnary(), (a, b) => a - b); }
    if (peek() && peek().t === '+') { eat('+'); return parseUnary(); }
    return parsePrimary();
  };

  const parsePrimary = () => {
    const tok = peek();
    if (!tok) throw new Error('Unexpected end of expression');
    if (tok.t === 'num') { eat(); return tok.v; }
    if (tok.t === '(') { eat('('); const inner = parseExpr(); eat(')'); return inner; }
    if (tok.t === 'id') {
      const name = eat().v;
      const up = name.toUpperCase();
      if (peek() && peek().t === '(') {
        eat('(');
        if ((up === 'V' || up === 'I') && peek() && peek().t === 'id') {
          const sig = eat().v;
          eat(')');
          return lookupTrace(sig, up);
        }
        const args = [parseExpr()];
        while (peek() && peek().t === ',') { eat(','); args.push(parseExpr()); }
        eat(')');
        const fn = name.toLowerCase();
        const a0 = broadcast(args[0]);
        const out = new Float64Array(n);
        if (fn === 'abs') { for (let k = 0; k < n; k++) out[k] = Math.abs(a0[k]); return out; }
        if (fn === 'sqrt') { for (let k = 0; k < n; k++) out[k] = Math.sqrt(Math.max(0, a0[k])); return out; }
        if (fn === 'log10') { for (let k = 0; k < n; k++) out[k] = Math.log10(Math.max(1e-15, Math.abs(a0[k]))); return out; }
        if (fn === 'ln' || fn === 'log') { for (let k = 0; k < n; k++) out[k] = Math.log(Math.max(1e-15, Math.abs(a0[k]))); return out; }
        if (fn === 'sin') { for (let k = 0; k < n; k++) out[k] = Math.sin(a0[k]); return out; }
        if (fn === 'cos') { for (let k = 0; k < n; k++) out[k] = Math.cos(a0[k]); return out; }
        if (fn === 'min' && args[1] != null) return binOp(a0, args[1], Math.min);
        if (fn === 'max' && args[1] != null) return binOp(a0, args[1], Math.max);
        if (fn === 'deriv' || fn === 'ddt') {
          for (let k = 0; k < n; k++) {
            const k0 = Math.max(0, k - 1);
            const k1 = Math.min(n - 1, k + 1);
            const dt = rawPlot.x[k1] - rawPlot.x[k0];
            out[k] = Math.abs(dt) > 1e-20 ? (a0[k1] - a0[k0]) / dt : 0;
          }
          return out;
        }
        if (fn === 'integ') {
          let acc = 0;
          for (let k = 1; k < n; k++) {
            acc += 0.5 * (a0[k] + a0[k - 1]) * (rawPlot.x[k] - rawPlot.x[k - 1]);
            out[k] = acc;
          }
          return out;
        }
        throw new Error(`Unknown function "${name}()"`);
      }
      if (up === 'PI') return Math.PI;
      return lookupTrace(name, null);
    }
    throw new Error(`Unexpected token "${tok.v}"`);
  };

  try {
    const res = broadcast(parseExpr());
    if (pos < tokens.length) return { ok: false, error: `Unexpected token "${tokens[pos].v}"` };
    return { ok: true, values: res instanceof Float64Array ? res : Float64Array.from(res) };
  } catch (err) {
    return { ok: false, error: err.message || String(err) };
  }
}

function lowerBound(arr, target) {
  let lo = 0;
  let hi = arr.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (arr[mid] < target) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

export function compute125Ticks(min, max, target) {
  if (!Number.isFinite(min) || !Number.isFinite(max) || max <= min) return [];
  const span = max - min;
  const approx = span / Math.max(2, target);
  const mag = Math.pow(10, Math.floor(Math.log10(approx)));
  const norm = approx / mag;
  const mult = norm <= 1.5 ? 1 : norm <= 3.5 ? 2 : norm <= 7.5 ? 5 : 10;
  const step = mult * mag;
  const first = Math.ceil(min / step) * step;
  const ticks = [];
  for (let v = first; v <= max + step * 1e-6 && ticks.length < 36; v += step) {
    ticks.push(Math.abs(v) < step * 1e-9 ? 0 : v);
  }
  return ticks;
}

export function computeLogTicks(min, max) {
  const lo = Math.floor(Math.log10(Math.max(1e-12, min)));
  const hi = Math.ceil(Math.log10(Math.max(1e-12, max)));
  const ticks = [];
  for (let e = lo; e <= hi && ticks.length < 24; e++) {
    const v = Math.pow(10, e);
    if (v >= min * 0.999 && v <= max * 1.001) ticks.push(v);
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

export function decodeBinaryPlotBuffer(arrayBuffer) {
  if (!arrayBuffer || arrayBuffer.byteLength < 8) return null;
  const view = new DataView(arrayBuffer);
  // Magic "PRBW" = 0x50 0x52 0x42 0x57
  if (
    view.getUint8(0) !== 0x50 ||
    view.getUint8(1) !== 0x52 ||
    view.getUint8(2) !== 0x42 ||
    view.getUint8(3) !== 0x57
  ) {
    return null;
  }
  const metaLen = view.getUint32(4, true);
  if (8 + metaLen > arrayBuffer.byteLength) return null;
  const metaBytes = new Uint8Array(arrayBuffer, 8, metaLen);
  const header = JSON.parse(new TextDecoder().decode(metaBytes));
  const dataStart = (8 + metaLen + 7) & ~7;
  const x = new Float64Array(arrayBuffer, dataStart, header.x_len || 0);
  const traces = new Map();
  for (const desc of header.traces || []) {
    traces.set(
      desc.name,
      new Float64Array(arrayBuffer, dataStart + desc.offset_f64 * 8, desc.len)
    );
  }
  return {
    x,
    is_complex: !!header.is_complex,
    traces,
    live: header.live, // what a Live update says about these samples
  };
}

/** Below these, a number is what is left of the solver's rounding, not a reading. */
const ROUNDING = { V: 1e-12, A: 1e-15, W: 1e-12 };

export function formatEngUnit(v, unit, sigDigits = 3) {
  const abs = Math.abs(v);
  if (abs === 0 || abs < (ROUNDING[unit] ?? 0)) return `0${unit ? ' ' + unit : ''}`;
  const table = [
    [1e12, 'T'], [1e9, 'G'], [1e6, 'M'], [1e3, 'k'], [1, ''],
    [1e-3, 'm'], [1e-6, 'µ'], [1e-9, 'n'], [1e-12, 'p'], [1e-15, 'f'],
  ];
  const threshold = 1 - 0.5 * Math.pow(10, -sigDigits);
  for (const [scale, pfx] of table) {
    if (abs >= scale * threshold) {
      return `${Number((v / scale).toPrecision(sigDigits))} ${pfx}${unit}`.trim();
    }
  }
  return `${v.toExponential(Math.max(1, sigDigits - 1))} ${unit}`.trim();
}

function hexWithAlpha(hex, alpha) {
  const s = String(hex || '').trim();
  if (s.startsWith('#') && s.length === 7) {
    const r = parseInt(s.slice(1, 3), 16);
    const g = parseInt(s.slice(3, 5), 16);
    const b = parseInt(s.slice(5, 7), 16);
    if (Number.isFinite(r) && Number.isFinite(g) && Number.isFinite(b)) {
      return `rgba(${r}, ${g}, ${b}, ${alpha})`;
    }
  }
  return s || `rgba(56, 189, 248, ${alpha})`;
}
