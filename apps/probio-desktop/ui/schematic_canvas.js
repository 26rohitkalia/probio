/**
 * Two-Layer Viewport-Sized GPU Canvas2D KiCad Schematic Renderer — Studio Hardware Style.
 * - Pure matte neutral ground (`--sch-bg`), subtle 20px dot grid (`--sch-grid`), crisp 2px symbol ink (`--sch-body`)
 * - Perceptually clean voltage-mapped wire coloring (zero blurry neon glow halos!)
 * - Eased camera with cursor-locked zoom; Spotlight dims everything else to 20%
 * - Opt-in directional current-flow chevrons driven strictly by real `libngspice` signed branch currents
 * - Magnetic wire-centerline Probe reticle + click confirmation ring
 * - Animated `⌘⇧D` Component Bypass overlays (`OPEN` dashed cutout / `SHORT` jumper arc)
 * - Explicitly user-pinned compact telemetry callouts (`<= 6` parts)
 */

import {
  FONT_MONO, FONT_MONO_BODY, FONT_MONO_LG, FONT_MONO_STRONG, FONT_UI_BODY, FONT_UI_LG, textWidth,
  sizedFont, BODY_PX, plainText,
} from './canvas_type.js';
import { rampColors } from './board_canvas.js';
import { oncePerFrame, themeCached } from './frame.js';
import { isOtherUnit, marksInside } from './design_map.js';
import { placeLabels } from './label_layout.js';
import {
  CLICK_SLOP_PX, cameraAtAnchor, clampScale, createStepAccumulator, pinCamera, wheelPixels, wheelZoomFactor, zoomAnchor,
} from './interaction.js';

const EMPTY_VIEW = { components: [], wires: [], labels: [], junctions: [], pins: [], symbols: [] };

/** Space (px) between a symbol and its selection frame, and between a symbol and its labels. */
const FRAME_PAD = 4;
const FONT_PIN_NUMBER = sizedFont('mono', 9);
const LABEL_GAP = 6;

/** Extra sheet (px) drawn around the view, so panning slides the finished picture instead of redrawing it. */
const PAN_MARGIN = 240;
/** Zooming a stretched picture is allowed up to this ratio before it is redrawn sharp. */
const STRETCH_LIMIT = 1.35;

export class SchematicCanvas {
  constructor(wrapEl, staticCanvas, overlayCanvas, callbacks) {
    this.wrap = wrapEl;
    this.staticCanvas = staticCanvas;
    this.overlayCanvas = overlayCanvas;
    this.sCtx = staticCanvas.getContext('2d', { alpha: false });
    this.oCtx = overlayCanvas.getContext('2d', { alpha: true });
    this.cb = callbacks;

    // The drawn sheet, a margin larger than the view. `_base` says which camera it was drawn for.
    this._baseCache = document.createElement('canvas');
    this._baseCtx = this._baseCache.getContext('2d', { alpha: false });
    this._baseCacheKey = '';
    this._baseRev = 0;
    this._base = null;                // { x, y, scale, margin }
    this._geom = new WeakMap();       // component -> its symbol in sheet coordinates
    this._voltKeys = new Map();       // net name -> key it has in nodeVoltages
    this._drawSoon = oncePerFrame(() => { this.renderStatic(); this.renderOverlay(); });
    this._overlaySoon = oncePerFrame(() => this.renderOverlay());
    this._settleTimer = null;
    this._lateFrames = 0;             // slow redraws in a row while zooming
    this._stretchZoom = false;        // this machine is too slow to redraw the sheet on every zoom frame
    this._kclCacheDoc = null;
    this._kclNetGraphs = new Map();

    this.doc = null;                  // whole project
    this.sheetPath = '/';
    this.view = EMPTY_VIEW;           // what is drawn: the parts of `doc` on the open sheet
    this._sheetCams = new Map();      // sheet path -> camera it was left with
    this.hoveredSheet = null;
    this.cam = { x: 0, y: 0, scale: 6.0 };
    this.targetCam = { x: 0, y: 0, scale: 6.0 };
    this._zoomAnchor = null;   // { sx, sy, wx, wy, target }: point a wheel zoom keeps under the cursor
    this._fitCam = null;       // targetCam last set by fitToView (identity check = "still fitted")
    this._valueWheelSteps = createStepAccumulator(40);
    this.dimAlpha = 1.0;       // Smoothly cross-fades 1.0 <-> 0.20 during Spotlight
    this.targetDimAlpha = 1.0;
    this._selBox = null;       // Screen-space selection rect { x, y, w, h }
    this.width = 640;
    this.height = 480;
    this.dpr = window.devicePixelRatio || 1;

    this.hoveredCompId = null;
    this.hoveredNetName = null;
    this.hoveredValueCompId = null;
    this._fileDropTarget = null; // { compIds: number[], label: string }
    this.externalHighlight = null; // { netName?: string, compId?: number }
    this.modKeys = { alt: false, shift: false };
    this.trackpadPanMode = true;      // two-finger scroll pans; pinch or ⌘+scroll zooms
    this._benchActionHit = null; // { kind: 'switch'|'pot', comp, x, y, w, h }
    this._draggingPot = null;    // { comp, startX, startWiper, curWiper }
    this.selectedCompId = null;
    this.spotlightCompId = null;
    this.probedNets = new Set();
    this.diffProbes = [];             // [{ id, netA, netB, color, label }]
    this.marks = null;                // the answer shown in colour: { nets, parts }, each name → 0…1
    this.stressBadges = [];           // [{ compId, reference, severity, label, reason, violationTimeS }]
    this.virtualStimuli = [];         // [{ id, net_name, label, element }]
    this.traceStats = new Map();      // netName -> { vpp_formatted, rms_formatted, mean_formatted }
    this.pinnedCallouts = new Set();
    this.pinnedCardState = new Map(); // cid -> { dx, dy, folded }
    this._cardHitRects = [];          // [{ cid, x, y, w, h, foldBtn, closeBtn, headerH }]
    this._valueLabels = [];           // [{ cid, x, y, w, h }] in sheet pixels (world * _base.scale)
    this._stressBadgeRects = [];      // [{ badge, x, y, w, h }]
    this._stimBadgeRects = [];        // [{ stim, x, y, w, h }]
    this._draggingCard = null;        // { cid, startX, startY, origDx, origDy }
    this._wireDownPending = null;     // { netName, sx, sy, pointerId }
    this._dragDiff = null;            // { netA, startSx, startSy, curSx, curSy, targetNet }
    this._scrubbingValue = null;      // { comp, startX, lastStepX, moved }
    this._pointerScreen = null;       // { sx, sy }
    this.showVoltageLegend = true;
    this.rightInset = 0;              // px covered by the floating inspector
    this.minimapMode = 'auto';        // 'auto' | 'on' | 'off'
    this._minimapRect = null;
    this._draggingMinimap = false;
    this.traceColors = new Map();
    this.valueOverrides = new Map();
    this.faults = new Map();
    this.nodeVoltages = new Map();
    this.componentStates = new Map();
    this.biasMap = false;             // voltage colours on wires, plus a voltage on every net tag
    this.modelNotes = new Map();      // reference -> { left_out, reason } for parts not simulated as themselves
    this._labels = null;              // { key, scale, placed }: chosen label positions
    this.signalFlow = false;
    this.flowActive = false;
    this.flowPhase = 0;
    this.mode = 'select';

    this._probeSnapPt = null;
    this._clickPulse = null; // { sx, sy, color, t }
    this._rafId = null;
    this._lastFrameTs = 0;

    this._draggingPan = false;
    this._panStart = null;            // { x, y, cam, isBlankPress, moved }
    this.spaceHeld = false;           // hold Space to pan with the pointer
    this._spaceUsed = false;          // that Space press was used for panning
    this.selectedNetName = null;

    this._bindEvents();
    this.resize();
    // Fires after layout and before paint, so the bitmap never shows stretched while panels move.
    new ResizeObserver(() => {
      const r = this.wrap.getBoundingClientRect();
      if (Math.floor(r.width) !== this.width || Math.floor(r.height) !== this.height || window.devicePixelRatio !== this.dpr) this.resize();
    }).observe(this.wrap);
  }

  /** On-demand self-terminating vsync animation engine (`0.0%` CPU once settled!). */
  _ensureAnim() {
    if (this._rafId != null) return;
    if (document.body.classList.contains('reduced-motion') && !this.flowActive) {
      this.cam = { ...this.targetCam };
      this.dimAlpha = this.targetDimAlpha;
      this._clickPulse = null;
      this._selBox = this._targetSelBox();
      this.renderStatic();
      this.renderOverlay();
      return;
    }
    this._lastFrameTs = performance.now();
    const step = (now) => {
      this._rafId = null;
      const elapsed = now - this._lastFrameTs;
      const dt = Math.min(0.05, Math.max(0.001, elapsed / 1000));
      this._lastFrameTs = now;
      this._noteZoomFrame(elapsed);
      let staticDirty = false;
      let overlayDirty = false;
      let keepGoing = false;

      // 1. Damped exponential camera glide (pan + zoom-to-cursor + fit + spotlight)
      const kCam = 1 - Math.exp(-dt * 18);
      const dx = this.targetCam.x - this.cam.x;
      const dy = this.targetCam.y - this.cam.y;
      const ds = this.targetCam.scale - this.cam.scale;
      if (Math.abs(dx) > 1e-3 || Math.abs(dy) > 1e-3 || Math.abs(ds) > 1e-3) {
        const scale = this.cam.scale + ds * kCam;
        if (this._zoomAnchor?.target === this.targetCam) {
          // Derive x/y from the anchor: easing pan and scale separately makes the cursor point swim.
          this.cam = cameraAtAnchor(this._zoomAnchor, scale, this.width, this.height);
        } else {
          this.cam.x += dx * kCam;
          this.cam.y += dy * kCam;
          this.cam.scale = scale;
        }
        staticDirty = true;
        overlayDirty = true;
        keepGoing = true;
      } else if (dx !== 0 || dy !== 0 || ds !== 0) {
        this.cam.x = this.targetCam.x;
        this.cam.y = this.targetCam.y;
        this.cam.scale = this.targetCam.scale;
        staticDirty = true;
        overlayDirty = true;
      }

      // 2. Smooth Spotlight ambient dim cross-fade (1.0 <-> 0.20)
      const dDim = this.targetDimAlpha - this.dimAlpha;
      if (Math.abs(dDim) > 0.005 && !this._stretchZoom) {
        this.dimAlpha += dDim * (1 - Math.exp(-dt * 16));
        staticDirty = true;
        keepGoing = true;
      } else if (dDim !== 0) {
        this.dimAlpha = this.targetDimAlpha;
        staticDirty = true;
      }

      // 3. Selection frame is locked to its part (it must never lag behind the camera)
      const tBox = this._targetSelBox();
      const sBox = this._selBox;
      if (tBox?.x !== sBox?.x || tBox?.y !== sBox?.y || tBox?.w !== sBox?.w || tBox?.h !== sBox?.h) {
        this._selBox = tBox;
        overlayDirty = true;
      }

      // 4. Probe drop ripple ring (160 ms ease-out)
      if (this._clickPulse) {
        this._clickPulse.t += dt / 0.18;
        overlayDirty = true;
        if (this._clickPulse.t >= 1) {
          this._clickPulse = null;
        } else {
          keepGoing = true;
        }
      }

      // 5. Silky 60/120fps current-flow chevrons ONLY while actively playing or Live Bench running!
      if (this.flowActive) {
        this.flowPhase = (this.flowPhase + dt * 1.15) % 1.0;
        overlayDirty = true;
        keepGoing = true;
      }

      if (staticDirty) this.renderStatic();
      if (overlayDirty) this.renderOverlay();
      if (keepGoing) {
        this._rafId = requestAnimationFrame(step);
      }
    };
    this._rafId = requestAnimationFrame(step);
  }

  /** After two late frames in a row caused by redrawing, zoom by stretching the picture and sharpen it at the end. */
  _noteZoomFrame(elapsed) {
    if (!this._redrewWhileZooming) return;
    this._redrewWhileZooming = false;
    this._lateFrames = elapsed > 22 ? this._lateFrames + 1 : 0;
    if (this._lateFrames >= 2) this._stretchZoom = true;
  }

  stopAnimations() {
    if (this._rafId != null) {
      cancelAnimationFrame(this._rafId);
      this._rafId = null;
    }
  }

  setFlowActive(active) {
    this.flowActive = !!active;
    if (this.flowActive) {
      this._ensureAnim();
    } else {
      this.renderOverlay();
    }
  }

  setSelectedComponentId(cid) {
    if (cid != null) this.selectedNetName = null;
    this.selectedCompId = cid;
    this._selBox = this._targetSelBox(); // frame appears with the click, not a frame later
    this.renderOverlay();
    this._ensureAnim();
  }

  /** Selection and hover frame: hugs the symbol body, inside the gap left before its labels. */
  _compScreenBox(comp) {
    if (!comp || !comp.bbox_min || !comp.bbox_max || !this._onSheet(comp)) return null;
    const b = this._bodyRect(comp);
    const x = b.x + this.width / 2 - this.cam.x * this.cam.scale;
    const y = b.y + this.height / 2 - this.cam.y * this.cam.scale;
    return { x: x - FRAME_PAD, y: y - FRAME_PAD, w: b.w + FRAME_PAD * 2, h: b.h + FRAME_PAD * 2 };
  }

  _wireNetName(w) {
    if (!w || w.net == null) return null;
    const net = this._netById(w.net);
    return net ? net.name : null;
  }

  _targetSelBox() {
    const cid = this.spotlightCompId != null ? this.spotlightCompId : this.selectedCompId;
    return this._compScreenBox(this._compById(cid));
  }

  _tokens = themeCached((cs) => {
    const isLight = document.documentElement.dataset.theme === 'light';
    return {
      isLight,
      ramp: ['--ramp-0', '--ramp-1', '--ramp-2', '--ramp-3'].map((name) => cs.getPropertyValue(name).trim()),
      bg: cs.getPropertyValue('--sch-bg').trim() || '#0C0F14',
      grid: cs.getPropertyValue('--sch-grid').trim() || 'rgba(148, 163, 184, 0.18)',
      wireZero: cs.getPropertyValue('--sch-wire-zero').trim() || '#6B7C93',
      symbol: cs.getPropertyValue('--sch-body').trim() || '#DCE6F2',
      pwrPos: cs.getPropertyValue('--sch-pwr-pos').trim() || '#FB7185',
      pwrGnd: cs.getPropertyValue('--sch-pwr-gnd').trim() || '#64748B',
      pin: cs.getPropertyValue('--sch-pin').trim() || '#8B9BB2',
      surface: cs.getPropertyValue('--surface').trim() || '#12161E',
      hudGlass: cs.getPropertyValue('--hud-glass').trim() || 'rgba(18, 22, 30, 0.84)',
      rule: cs.getPropertyValue('--rule-strong').trim() || 'rgba(255, 255, 255, 0.14)',
      ref: cs.getPropertyValue('--ink-1').trim() || '#F1F5F9',
      ink2: cs.getPropertyValue('--ink-2').trim() || '#B6C2D2',
      ink3: cs.getPropertyValue('--ink-3').trim() || '#7D8BA0',
      partFill: cs.getPropertyValue('--sch-part-fill').trim() || 'rgba(220, 230, 242, 0.05)',
      voltPos: cs.getPropertyValue('--volt-pos').trim() || '#7CC4A4',
      voltNeg: cs.getPropertyValue('--volt-neg').trim() || '#D98A9A',
      select: cs.getPropertyValue('--select').trim() || '#8AB4F8',
      selectFill: cs.getPropertyValue('--select-fill').trim() || 'rgba(138, 180, 248, 0.10)',
      accent: cs.getPropertyValue('--accent').trim() || '#10E88A',
      accentText: cs.getPropertyValue('--accent-text').trim() || '#10E88A',
      amber: cs.getPropertyValue('--amber').trim() || '#F59E0B',
      crimson: cs.getPropertyValue('--crimson').trim() || '#F43F5E',
      info: cs.getPropertyValue('--info').trim() || '#38BDF8',
    };
  });

  setDocument(doc) {
    this.stopAnimations();
    this.doc = doc;
    this.sheetPath = '/';
    this._sheetCams.clear();
    this._buildView();
    this.hoveredCompId = null;
    this.hoveredNetName = null;
    this.selectedNetName = null;
    this.spotlightCompId = null;
    this.pinnedCardState.clear();
    this._cardHitRects = [];
    this.dimAlpha = 1.0;
    this.targetDimAlpha = 1.0;
    this._selBox = null;
    this._probeSnapPt = null;
    this.resize({ recenter: true });
    this.fitToView(true);
  }

  /** Show a newer version of the same project without moving the view. */
  updateDocument(doc) {
    this.doc = doc;
    if (!this._sheetExists(this.sheetPath)) this.sheetPath = '/';
    this._buildView();
  }

  _sheetExists(path) {
    return path === '/' || (this.doc?.sub_sheets || []).some((v) => v.path === path);
  }

  _onSheet(comp) {
    return (comp.sheet_path || '/') === this.sheetPath;
  }

  _buildView() {
    const { doc, sheetPath } = this;
    const sheet = sheetPath === '/' ? doc : doc.sub_sheets.find((v) => v.path === sheetPath);
    const components = doc.components.filter((c) => this._onSheet(c));
    const ids = new Set(components.map((c) => c.id));
    this.view = {
      components,
      pins: doc.pins.filter((p) => ids.has(p.component)),
      wires: sheet.wires,
      junctions: sheet.junctions || [],
      symbols: sheet.sheet_symbols || [],
      // `name` is the project-wide net, `text` is what the sheet says (every channel has its own `IN`).
      labels: (sheet.labels || []).map((l) => ({ x: l.x, y: l.y, text: plainText(l.name), angle: l.angle_deg || 0, flag: l.kind && l.kind !== 'Local', name: this._netById(l.net)?.name ?? l.name })),
      notes: sheet.notes || [],
      outlines: sheet.outlines || [],
    };
    this.hoveredSheet = null;
    this._voltKeys.clear();
    this._baseRev++;
    this._baseCacheKey = '';
    this._kclCacheDoc = null;
    this._kclNetGraphs.clear();
  }

  /** Open another sheet, returning to the camera it was left with. Returns false if there is nothing to do. */
  setSheet(path) {
    if (!this.doc || path === this.sheetPath || !this._sheetExists(path)) return false;
    this.stopAnimations();
    this._sheetCams.set(this.sheetPath, { cam: { ...this.targetCam }, fitted: this._fitCam === this.targetCam });
    this.sheetPath = path;
    this.hoveredCompId = null;
    this.hoveredNetName = null;
    this.hoveredValueCompId = null;
    this._probeSnapPt = null;
    this._buildView();
    const saved = this._sheetCams.get(path);
    if (!saved || saved.fitted) {
      this.fitToView(true);
    } else {
      this.cam = { ...saved.cam };
      this.targetCam = { ...saved.cam };
      this._zoomAnchor = null;
    }
    this._selBox = this._targetSelBox();
    this.renderStatic();
    this.renderOverlay();
    return true;
  }

  /** Sheet to show a net on: the open one if the net is there, otherwise the first that has it. */
  sheetForNet(netName) {
    const net = (this.doc?.nets || []).find((n) => n.name === netName);
    if (!net) return null;
    const has = (wires) => wires.some((w) => w.net === net.id);
    if (has(this.view.wires)) return this.sheetPath;
    if (has(this.doc.wires)) return '/';
    return (this.doc.sub_sheets || []).find((v) => has(v.wires))?.path ?? null;
  }

  /** Select a net on the open sheet and bring it into view if it is off screen. */
  showNet(netName) {
    this.selectNet(netName);
    const at = this._netAnchorScreen(netName);
    if (!at || (at[0] > 40 && at[1] > 40 && at[0] < this.width - 40 && at[1] < this.height - 40)) return;
    const [x, y] = this.screenToWorld(at[0], at[1]);
    this.targetCam = { x, y, scale: this.targetCam.scale };
    this._ensureAnim();
  }

  _hitTestSheet(wx, wy) {
    return this.view.symbols.find((b) => wx > b.x && wx < b.x + b.w && wy > b.y && wy < b.y + b.h) || null;
  }

  zoomToSelected() {
    const cid = this.spotlightCompId != null ? this.spotlightCompId : this.selectedCompId;
    const c = this._compById(cid);
    if (!c) {
      this.fitToView(false);
      return;
    }
    const bw = Math.max(12, c.bbox_max[0] - c.bbox_min[0]);
    const bh = Math.max(12, c.bbox_max[1] - c.bbox_min[1]);
    const idealScale = Math.min(11.0, Math.max(4.0, Math.min(this.width / (bw * 4.5), this.height / (bh * 4.5))));
    this.targetCam = { x: c.x, y: c.y, scale: idealScale };
    this._ensureAnim();
  }

  setVoltageLegendVisible(v) {
    this.showVoltageLegend = !!v;
    this.renderOverlay();
  }

  setMinimapMode(mode) {
    this.minimapMode = mode;
    this.renderOverlay();
  }

  _sheetBoundsWorld() {
    if (!this.doc) return { minX: -50, maxX: 50, minY: -50, maxY: 50 };
    let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
    for (const c of this.view.components) {
      minX = Math.min(minX, c.bbox_min[0] - 8);
      maxX = Math.max(maxX, c.bbox_max[0] + 10);
      minY = Math.min(minY, c.bbox_min[1] - 8);
      maxY = Math.max(maxY, c.bbox_max[1] + 8);
    }
    for (const b of this.view.symbols) {
      minX = Math.min(minX, b.x - 4);
      maxX = Math.max(maxX, b.x + b.w + 4);
      minY = Math.min(minY, b.y - 6);
      maxY = Math.max(maxY, b.y + b.h + 4);
    }
    for (const w of this.view.wires) {
      minX = Math.min(minX, w.x1, w.x2);
      maxX = Math.max(maxX, w.x1, w.x2);
      minY = Math.min(minY, w.y1, w.y2);
      maxY = Math.max(maxY, w.y1, w.y2);
    }
    if (!Number.isFinite(minX)) return { minX: -50, maxX: 50, minY: -50, maxY: 50 };
    return { minX, maxX, minY, maxY };
  }

  /** Export clean vector SVG of the schematic (wires, symbols, labels, bias flags, pinned cards). */
  exportSvg() {
    if (!this.doc) return '<svg xmlns="http://www.w3.org/2000/svg"></svg>';
    const t = this._tokens();
    const b = this._sheetBoundsWorld();
    for (const note of this.view.notes) {
      const { spot } = note;
      const { lines, w: long } = this._noteLines(this.sCtx, note);
      const [w, h] = spot.vertical ? [lines.length * spot.size * 1.62, long] : [long, lines.length * spot.size * 1.62];
      const x = spot.x + ((spot.dx - 1) * w) / 2, y = spot.y + ((spot.dy - 1) * h) / 2;
      b.minX = Math.min(b.minX, x); b.maxX = Math.max(b.maxX, x + w);
      b.minY = Math.min(b.minY, y); b.maxY = Math.max(b.maxY, y + h);
    }
    const pad = 8;
    const vx = b.minX - pad;
    const vy = b.minY - pad;
    const vw = Math.max(40, b.maxX - b.minX + pad * 2);
    const vh = Math.max(40, b.maxY - b.minY + pad * 2);
    const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');
    const wireColor = voltageRamp(t, this._maxAbsVoltage());
    const out = [
      `<svg xmlns="http://www.w3.org/2000/svg" viewBox="${vx.toFixed(2)} ${vy.toFixed(2)} ${vw.toFixed(2)} ${vh.toFixed(2)}" width="${Math.round(vw * 6)}" height="${Math.round(vh * 6)}" style="background:${t.bg}">`,
    ];
    const put = (n) => Number(n).toFixed(2);
    /** Text at its KiCad place, or at the one given. */
    const write = (text, spot, color, mono) => {
      const anchor = ['end', 'middle', 'start'][(spot.vertical ? -spot.dy : spot.dx) + 1];
      const down = spot.size * (0.35 + 0.65 * (spot.vertical ? spot.dx : spot.dy));
      const [x, y] = spot.vertical ? [spot.x + down, spot.y] : [spot.x, spot.y + down];
      const turn = spot.vertical ? ` transform="rotate(-90 ${put(x)} ${put(y)})"` : '';
      out.push(`<text x="${put(x)}" y="${put(y)}"${turn} text-anchor="${anchor}" fill="${color}" font-family="${mono ? 'SF Mono,monospace' : '-apple-system,sans-serif'}" font-size="${put(spot.size * 1.35)}" xml:space="preserve">${esc(plainText(text))}</text>`);
    };
    const thin = `fill="none" stroke="${t.ink3}" stroke-width="0.2" stroke-opacity="0.6"`;
    for (const it of this.view.outlines) {
      if (it.Polyline) out.push(`<polyline points="${it.Polyline.points.map((q) => q.map(put).join(',')).join(' ')}" ${thin}/>`);
      else if (it.Rectangle) out.push(`<rect x="${put(Math.min(it.Rectangle.x1, it.Rectangle.x2))}" y="${put(Math.min(it.Rectangle.y1, it.Rectangle.y2))}" width="${put(Math.abs(it.Rectangle.x2 - it.Rectangle.x1))}" height="${put(Math.abs(it.Rectangle.y2 - it.Rectangle.y1))}" ${thin}/>`);
      else if (it.Circle) out.push(`<circle cx="${put(it.Circle.cx)}" cy="${put(it.Circle.cy)}" r="${put(it.Circle.radius)}" ${thin}/>`);
    }
    for (const note of this.view.notes) {
      const { lines } = this._noteLines(this.sCtx, note);
      const step = note.spot.size * 1.62;
      const { spot } = note;
      lines.forEach((l, i) => {
        const off = (i + 0.5 + ((spot.vertical ? spot.dx : spot.dy) - 1) * lines.length / 2) * step;
        write(l, { ...spot, ...(spot.vertical ? { x: spot.x + off, dx: 0 } : { y: spot.y + off, dy: 0 }) }, t.ink3, false);
      });
    }
    for (const w of this.view.wires) {
      const net = this._netById(w.net);
      let col = t.wireZero;
      if (this.biasMap && net && !net.is_ground) {
        const v = this._lookupNetVoltage(net.name);
        if (v != null) col = wireColor(v);
      }
      out.push(`<line x1="${w.x1.toFixed(2)}" y1="${w.y1.toFixed(2)}" x2="${w.x2.toFixed(2)}" y2="${w.y2.toFixed(2)}" stroke="${col}" stroke-width="0.45" stroke-linecap="round"/>`);
    }
    for (const box of this.view.symbols) {
      out.push(`<rect x="${put(box.x)}" y="${put(box.y)}" width="${put(box.w)}" height="${put(box.h)}" rx="0.6" fill="${t.surface}" stroke="${t.symbol}" stroke-width="0.3"/>`);
      write(box.name, { x: box.x, y: box.y - 1, dx: 1, dy: -1, vertical: false, size: 1.5 }, t.ref, false);
      for (const q of box.pins) {
        const left = q.x - box.x < box.x + box.w - q.x;
        write(q.name, { x: q.x + (left ? 1 : -1), y: q.y, dx: left ? 1 : -1, dy: 0, vertical: false, size: 1.1 }, t.ink3, true);
      }
    }
    for (const [jx, jy] of this.view.junctions || []) {
      out.push(`<circle cx="${jx.toFixed(2)}" cy="${jy.toFixed(2)}" r="0.65" fill="${t.symbol}"/>`);
    }
    for (const c of this.view.components) {
      const g = this._geometry(c);
      const pen = `stroke="${t.symbol}" stroke-width="0.3" stroke-linejoin="round" stroke-linecap="round"`;
      for (const { pts, closed, opaque } of [...g.lines].sort((m, n) => n.opaque - m.opaque)) {
        out.push(`<${closed ? 'polygon' : 'polyline'} points="${pts.map((q) => q.map(put).join(',')).join(' ')}" fill="${opaque ? t.bg : 'none'}" ${pen}/>`);
      }
      for (const { x, y, r } of g.circles) out.push(`<circle cx="${put(x)}" cy="${put(y)}" r="${put(r)}" fill="none" ${pen}/>`);
      for (const { x, y, r, a0, a1, ccw } of g.arcs) {
        const turn = ((((ccw ? a0 - a1 : a1 - a0) % (2 * Math.PI)) + 2 * Math.PI) % (2 * Math.PI));
        out.push(`<path d="M${put(x + r * Math.cos(a0))} ${put(y + r * Math.sin(a0))}A${put(r)} ${put(r)} 0 ${turn > Math.PI ? 1 : 0} ${ccw ? 0 : 1} ${put(x + r * Math.cos(a1))} ${put(y + r * Math.sin(a1))}" fill="none" ${pen}/>`);
      }
      for (const w of this._geometry(c).words) write(w.text, { x: w.x, y: w.y, dx: 0, dy: 0, vertical: w.upright, size: w.size }, t.symbol, false);
      for (const pid of c.pins || []) {
        const pin = this._pinById(pid);
        if (pin && !pin.hidden) out.push(`<line x1="${put(pin.x)}" y1="${put(pin.y)}" x2="${put(pin.body_x)}" y2="${put(pin.body_y)}" stroke="${t.pin}" stroke-width="0.3" stroke-linecap="round"/>`);
        const lib = this.doc.lib_symbols[c.symbol];
        if (!pin || pin.hidden || lib?.pin_names_hidden || isPowerPart(c) || !pin.name || pin.name === '~' || pin.name === pin.number) continue;
        const long = Math.hypot(pin.body_x - pin.x, pin.body_y - pin.y) || 1;
        const [ux, uy] = [(pin.body_x - pin.x) / long, (pin.body_y - pin.y) / long];
        write(pin.name, { x: pin.body_x + ux * 0.8, y: pin.body_y + uy * 0.8, dx: Math.round(ux), dy: Math.round(uy), vertical: Math.abs(uy) > 0.5, size: 1.1 }, t.ink3, true);
      }
      const beside = (dy) => ({ x: c.bbox_max[0] + 1.4, y: c.y + dy, dx: 1, dy: 0, vertical: false, size: 1.4 });
      const val = formatCompactComponentValue(this.valueOverrides.get(c.id) || c.value || '');
      if (!isPowerPart(c) && !c.reference_spot?.hidden) write(c.reference, c.reference_spot || beside(-1.2), t.ref, false);
      if (val && val !== '~' && !c.value_spot?.hidden && !/PWR_FLAG/i.test(c.value)) write(val, c.value_spot || beside(1.2), t.ink2, true);
    }
    for (const l of this.view.labels || []) {
      const turn = ((Math.round(l.angle / 90) % 4) + 4) % 4;
      const [dx, dy] = [[1, -1], [-1, -1], [-1, -1], [-1, 1]][turn];
      write(l.text, { x: l.x, y: l.y, dx: l.flag && turn % 2 ? 0 : dx, dy: l.flag && turn % 2 === 0 ? 0 : dy, vertical: turn % 2 === 1, size: 1.27 }, t.accentText, true);
    }
    out.push('</svg>');
    return out.join('\n');
  }

  focusComponent(comp) {
    if (!comp || !this.doc) return;
    this.spotlightCompId = comp.id;
    this.selectedCompId = comp.id;
    this.targetDimAlpha = 0.20;
    const bw = Math.max(12, comp.bbox_max[0] - comp.bbox_min[0]);
    const bh = Math.max(12, comp.bbox_max[1] - comp.bbox_min[1]);
    const idealScale = Math.min(9.5, Math.max(3.6, Math.min(this.width / (bw * 5.4), this.height / (bh * 5.4))));
    this.targetCam = { x: comp.x, y: comp.y, scale: idealScale };
    this._ensureAnim();
  }

  /** Move just enough to see a part, if it is outside the view or under the inspector. */
  bringIntoView(comp) {
    const b = this._compScreenBox(comp);
    if (!b) return;
    const margin = 32;
    const left = b.x - margin;
    const right = b.x + b.w + margin - (this.width - this.rightInset);
    const above = b.y - margin;
    const below = b.y + b.h + margin - this.height;
    const dx = left < 0 ? left : Math.max(0, right);
    const dy = above < 0 ? above : Math.max(0, below);
    if (!dx && !dy) return;
    this.targetCam = { x: this.cam.x + dx / this.cam.scale, y: this.cam.y + dy / this.cam.scale, scale: this.cam.scale };
    this._ensureAnim();
  }

  clearSpotlight() {
    if (this.spotlightCompId == null) return;
    this.spotlightCompId = null;
    this.targetDimAlpha = 1.0;
    this._ensureAnim();
  }

  advanceFlowPhase(delta = 0.14) {
    this.flowPhase = (this.flowPhase + delta) % 1.0;
  }

  _triggerProbePulse(sx, sy, color) {
    if (document.body.classList.contains('reduced-motion')) return;
    this._clickPulse = { sx, sy, color, t: 0 };
    this._ensureAnim();
  }

  fitToView(instant = false) {
    if (!this.doc || (!this.view.components.length && !this.view.wires.length && !this.view.symbols.length)) {
      this.renderStatic();
      this.renderOverlay();
      return;
    }
    let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
    for (const c of this.view.components) {
      minX = Math.min(minX, c.bbox_min[0] - 8);
      maxX = Math.max(maxX, c.bbox_max[0] + 10);
      minY = Math.min(minY, c.bbox_min[1] - 8);
      maxY = Math.max(maxY, c.bbox_max[1] + 8);
    }
    for (const b of this.view.symbols) {
      minX = Math.min(minX, b.x - 4);
      maxX = Math.max(maxX, b.x + b.w + 4);
      minY = Math.min(minY, b.y - 6);
      maxY = Math.max(maxY, b.y + b.h + 4);
    }
    for (const w of this.view.wires) {
      minX = Math.min(minX, w.x1, w.x2);
      maxX = Math.max(maxX, w.x1, w.x2);
      minY = Math.min(minY, w.y1, w.y2);
      maxY = Math.max(maxY, w.y1, w.y2);
    }
    if (!Number.isFinite(minX)) {
      minX = -50; maxX = 50; minY = -50; maxY = 50;
    }
    const spanX = Math.max(20, maxX - minX);
    const spanY = Math.max(20, maxY - minY);
    const pad = 44;
    const scaleX = Math.max(0.25, (this.width - pad * 2) / spanX);
    const scaleY = Math.max(0.25, (this.height - pad * 2) / spanY);
    this.targetCam = {
      x: (minX + maxX) * 0.5,
      y: (minY + maxY) * 0.5,
      scale: Math.min(scaleX, scaleY, 13.0),
    };
    this._fitCam = this.targetCam;
    if (instant || document.body.classList.contains('reduced-motion')) {
      this.cam = { ...this.targetCam };
      this.renderStatic();
      this.renderOverlay();
    } else {
      this._ensureAnim();
    }
  }

  invalidateStaticCache() {
    this._baseRev++;
    this._baseCacheKey = '';
  }

  /**
   * Match the bitmap to the on-screen size. By default drawn content stays still on screen;
   * `recenter` (window or layout changes) keeps the view centred and re-fits it if it was fitted.
   */
  resize({ recenter = false } = {}) {
    const rect = this.wrap.getBoundingClientRect();
    if (rect.width < 4 || rect.height < 4) return;
    const wasFitted = this._fitCam === this.targetCam;
    if (this._viewRect && !recenter) {
      this.cam = pinCamera(this.cam, this._viewRect, rect);
      this.targetCam = pinCamera(this.targetCam, this._viewRect, rect);
      if (wasFitted) this._fitCam = this.targetCam; // still showing everything as far as the user is concerned
    }
    this._viewRect = { left: rect.left, top: rect.top, width: rect.width, height: rect.height };
    this._zoomAnchor = null;
    this.width = Math.floor(rect.width);
    this.height = Math.floor(rect.height);
    this.dpr = window.devicePixelRatio || 1;
    const pw = Math.round(this.width * this.dpr);
    const ph = Math.round(this.height * this.dpr);
    for (const cv of [this.staticCanvas, this.overlayCanvas]) {
      cv.width = pw;
      cv.height = ph;
    }
    this._baseCache.width = pw + Math.round(PAN_MARGIN * 2 * this.dpr);
    this._baseCache.height = ph + Math.round(PAN_MARGIN * 2 * this.dpr);
    this._baseCacheKey = '';
    if (recenter && wasFitted) {
      this.fitToView(true);
      return;
    }
    this._selBox = this._targetSelBox();
    this.renderStatic();
    this.renderOverlay();
  }

  /** Where a part, or the longest wire of a net, is on this sheet, in pixels. Null if it isn't. */
  placeOf({ part = null, net = null }) {
    if (!this.doc) return null;
    const comp = part && this.view.components.find((c) => c.reference === part || c.part === part);
    if (comp) return this.worldToScreen(comp.bbox_max[0], comp.bbox_min[1]);
    if (!net) return null;
    const long = (w) => Math.hypot(w.x2 - w.x1, w.y2 - w.y1);
    const id = this.doc.nets.find((n) => n.name === net)?.id;
    const best = id == null ? null : this.view.wires.reduce((a, w) => (w.net === id && (!a || long(w) > long(a)) ? w : a), null);
    return best && this.worldToScreen((best.x1 + best.x2) / 2, (best.y1 + best.y2) / 2);
  }

  worldToScreen(wx, wy) {
    return [
      (wx - this.cam.x) * this.cam.scale + this.width * 0.5,
      (wy - this.cam.y) * this.cam.scale + this.height * 0.5,
    ];
  }

  screenToWorld(sx, sy) {
    return [
      (sx - this.width * 0.5) / this.cam.scale + this.cam.x,
      (sy - this.height * 0.5) / this.cam.scale + this.cam.y,
    ];
  }

  _transformLibPt(lx, ly, comp) {
    const px = lx;
    const py = -ly;
    const rad = (-comp.rotation_deg * Math.PI) / 180;
    let rx = px * Math.cos(rad) - py * Math.sin(rad);
    let ry = px * Math.sin(rad) + py * Math.cos(rad);
    if (comp.mirror_x) ry = -ry;
    if (comp.mirror_y) rx = -rx;
    return [comp.x + rx, comp.y + ry];
  }

  _graphicsForComponent(lib, comp) {
    if (!lib) return [];
    if (lib.unit_graphics && Object.keys(lib.unit_graphics).length > 0) {
      const common = lib.unit_graphics[0] || lib.unit_graphics['0'] || [];
      const u = comp.unit || 1;
      const specific = lib.unit_graphics[u] || lib.unit_graphics[String(u)] || [];
      if (common.length || specific.length) return [...common, ...specific];
    }
    return lib.graphics || [];
  }

  /**
   * A part's symbol in sheet coordinates, worked out once: `lines` (open or closed polylines),
   * `circles`, `arcs`, and `body`, the outline of it all without pins.
   */
  _geometry(comp) {
    let g = this._geom.get(comp);
    if (g) return g;
    g = { lines: [], circles: [], arcs: [], hasRect: false, body: null, words: [] };
    let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
    const at = (lx, ly) => {
      const p = this._transformLibPt(lx, ly, comp);
      x0 = Math.min(x0, p[0]); x1 = Math.max(x1, p[0]);
      y0 = Math.min(y0, p[1]); y1 = Math.max(y1, p[1]);
      return p;
    };
    for (const it of this._graphicsForComponent(this.doc.lib_symbols[comp.symbol], comp)) {
      if (it.Polyline) {
        const pts = it.Polyline.points.map(([x, y]) => at(x, y));
        if (pts.length >= 2) g.lines.push({ pts, closed: !!it.Polyline.fill, fill: !!it.Polyline.fill, opaque: false });
      } else if (it.Rectangle) {
        const r = it.Rectangle;
        g.hasRect = true;
        g.lines.push({ pts: [at(r.x1, r.y1), at(r.x2, r.y1), at(r.x2, r.y2), at(r.x1, r.y2)], closed: true, fill: true, opaque: true });
      } else if (it.Circle) {
        const c = it.Circle;
        at(c.cx - c.radius, c.cy - c.radius);
        at(c.cx + c.radius, c.cy + c.radius);
        const [x, y] = this._transformLibPt(c.cx, c.cy, comp);
        g.circles.push({ x, y, r: c.radius, fill: !!c.fill });
      } else if (it.Arc) {
        const [a, m, b] = [it.Arc.start, it.Arc.mid, it.Arc.end].map(([x, y]) => at(x, y));
        const arc = circleThrough(a, m, b);
        if (arc) g.arcs.push(arc);
        else g.lines.push({ pts: [a, b], closed: false, fill: false, opaque: false });
      } else if (it.Text) {
        const w = it.Text;
        const [x, y] = this._transformLibPt(w.x, w.y, comp);
        g.words.push({ text: plainText(w.text), x, y, size: w.size, upright: Math.round((w.angle_deg + comp.rotation_deg) / 90) % 2 !== 0 });
      }
    }
    if (x0 === Infinity) {
      [x0, y0] = comp.bbox_min;
      [x1, y1] = comp.bbox_max;
    }
    g.body = { x0, y0, x1, y1 };
    this._geom.set(comp, g);
    return g;
  }

  _compById(cid) {
    if (!this.doc || cid == null) return null;
    const direct = this.doc.components[cid];
    if (direct && direct.id === cid) return direct;
    return this.doc.components.find((c) => c.id === cid) || null;
  }

  _netById(nid) {
    if (!this.doc || nid == null) return null;
    const direct = this.doc.nets[nid];
    if (direct && direct.id === nid) return direct;
    return this.doc.nets.find((n) => n.id === nid) || null;
  }

  _pinById(pid) {
    if (!this.doc || pid == null) return null;
    const direct = this.doc.pins[pid];
    if (direct && direct.id === pid) return direct;
    return this.doc.pins.find((p) => p.id === pid) || null;
  }

  _spotlightNetSet() {
    if (this.spotlightCompId == null || !this.doc) return null;
    const comp = this._compById(this.spotlightCompId);
    if (!comp) return null;
    const set = new Set();
    for (const pid of comp.pins || []) {
      const pin = this._pinById(pid);
      const net = pin ? this._netById(pin.net) : null;
      if (net) set.add(net.name);
    }
    return set;
  }

  _maxAbsVoltage() {
    let maxV = 0.2;
    for (const [k, v] of this.nodeVoltages.entries()) {
      if (!k.endsWith('#branch') && Number.isFinite(v)) {
        maxV = Math.max(maxV, Math.abs(v));
      }
    }
    return maxV;
  }

  /** Everything besides the camera that changes what is written or coloured on the sheet. */
  _contentKey() {
    const pairs = (m) => [...m].map(([k, v]) => `${k}=${v}`).join();
    return `${[...this.modelNotes.keys()]}|${this.stressBadges.map((b) => b.compId)}|${pairs(this.valueOverrides)}|${pairs(this.faults)}|${[...this.probedNets].map((n) => `${n}=${this.traceColors.get(n)}`).join()}`;
  }

  /** Line weight that thins out with the drawing instead of clogging it when zoomed out. */
  _stroke(weight = 1) {
    return Math.max(0.7, Math.min(1.5, this.cam.scale * 0.26)) * weight;
  }

  /** Letters as tall as KiCad draws them, but never too small to read or so large that they shout. */
  _letterPx(size) {
    return Math.round(Math.max(10, Math.min(26, (size || 1.27) * 1.35 * this.cam.scale)) * 2) / 2;
  }

  /** Box of a text at the place KiCad gives it, in sheet pixels. `w` is its width at the body size. */
  _spotRect(spot, w, lineH = 13) {
    const s = this.cam.scale;
    const px = this._letterPx(spot.size);
    const k = px / BODY_PX;
    const [bw, bh] = spot.vertical ? [lineH * k, w * k] : [w * k, lineH * k];
    return { x: spot.x * s + ((spot.dx - 1) * bw) / 2, y: spot.y * s + ((spot.dy - 1) * bh) / 2, w: bw, h: bh, px, vertical: spot.vertical };
  }

  /** Write one line of text into a box in sheet pixels, along it if it stands upright. */
  _writeIn(ctx, rect, ox, oy, family, text) {
    ctx.font = sizedFont(family, rect.px || BODY_PX);
    if (!rect.vertical) { ctx.fillText(text, rect.x + ox, rect.y + oy + rect.h / 2); return; }
    ctx.save();
    ctx.translate(rect.x + ox + rect.w / 2, rect.y + oy + rect.h);
    ctx.rotate(-Math.PI / 2);
    ctx.fillText(text, 0, 0);
    ctx.restore();
  }

  /** Name of a supply symbol. An ordinary ground needs none: its shape says it. */
  _powerLabelItem(comp, ctx) {
    const s = this.cam.scale;
    const text = plainText(comp.value || '');
    if (s < 1.8 || !text || /^(GND|0)$/i.test(text) || comp.value_spot?.hidden || /PWR_FLAG/i.test(comp.lib_id || comp.value)) return null;
    const w = textWidth(ctx, FONT_MONO_BODY, text);
    const b = this._bodyRect(comp);
    const at = (y) => { const val = { x: b.x + b.w / 2 - w / 2, y, w, h: 13 }; return { ref: null, val, rects: [val] }; };
    const candidates = [at(b.y - 15), at(b.y + b.h + 2)];
    if (comp.value_spot) {
      const val = this._spotRect(comp.value_spot, w);
      candidates.unshift({ ref: null, val, rects: [val], drawn: true });
    }
    return { id: `part:${comp.id}`, owner: comp.id, comp, refText: '', valueText: text, tunable: false, candidates };
  }

  /** Size and place of a part's text for the current scale, in sheet pixels (world * scale). */
  _partLabelItem(comp, ctx) {
    if (isPowerPart(comp)) return this._powerLabelItem(comp, ctx);
    const s = this.cam.scale;
    const refUp = comp.reference.toUpperCase();
    const isIc = isIcPart(comp);
    if (s < 1.8 && !isIc) return null;
    const tunable = /^[RCL]\d/.test(refUp) && !/^LED|^LD/.test(refUp);
    const value = this.valueOverrides.get(comp.id) ?? comp.value;
    const short = value === comp.value ? comp.short_value : null;
    const shown = tunable || !comp.value_spot?.hidden; // hidden in KiCad: not wanted here either
    const valueText = plainText(formatCompactComponentValue(short || value)) + (this.valueOverrides.has(comp.id) ? ' •' : '');
    const refText = this.modelNotes.has(comp.reference) ? `${comp.reference} ≈` : comp.reference;
    const refW = textWidth(ctx, FONT_UI_BODY, refText);
    const valW = shown && s >= 2.3 && valueText && valueText !== '~' ? textWidth(ctx, FONT_MONO_BODY, valueText) : 0;
    const H = 13;
    const body = this._bodyRect(comp);
    const x0 = body.x, y0 = body.y, x1 = body.x + body.w, y1 = body.y + body.h;
    const cx = (x0 + x1) / 2, cy = (y0 + y1) / 2;
    const left = (x, w) => x, mid = (x, w) => x - w / 2, right = (x, w) => x - w;
    const line = (x, y, w, place) => ({ x: place(x, w), y, w, h: H });
    const pair = (x, y, place) => ({ ref: line(x, y, refW, place), val: line(x, y + H, valW, place) });
    const spots = [];
    const { reference_spot: refSpot, value_spot: valSpot } = comp;
    if (refSpot && !refSpot.hidden && !(valW && (!valSpot || valSpot.hidden))) {
      const ref = this._spotRect(refSpot, refW);
      const val = valW ? this._spotRect(valSpot, valW) : null;
      keepOutside(ref, body);
      if (val) { keepOutside(val, body); keepApart(ref, val, cx, cy); }
      spots.push({ ref, val, drawn: true });
    }
    const split = { ref: line(cx, y0 - LABEL_GAP - H, refW, mid), val: line(cx, y1 + LABEL_GAP, valW, mid) };
    const beside = [pair(x1 + LABEL_GAP + 2, cy - H, left), pair(x0 - LABEL_GAP - 2, cy - H, right)];
    const stacked = [pair(cx, y0 - LABEL_GAP - 2 * H, mid), pair(cx, y1 + LABEL_GAP, mid)];
    if (isIc) {
      if (body.w > Math.max(refW, valW) + 8 && body.h > 2 * H + 4 && (s < 4.4 || body.w > Math.max(refW, valW) + 150)) spots.push(pair(cx, cy - H, mid));
      spots.push({ ref: line(x0, y0 - LABEL_GAP - H, refW, left), val: line(x0, y1 + LABEL_GAP, valW, left) }, pair(x0, y0 - LABEL_GAP - 2 * H, left), split, ...stacked, ...beside);
    } else if (comp.bbox_max[0] - comp.bbox_min[0] > (comp.bbox_max[1] - comp.bbox_min[1]) * 1.15) spots.push(split, ...stacked, ...beside);
    else spots.push(...beside, ...stacked, split);
    const candidates = valW ? spots.map((p) => ({ ...p, rects: [p.ref, p.val] })) : [];
    // No room for both: the reference alone still identifies the part.
    for (const p of spots) candidates.push({ ref: p.ref, val: null, rects: [p.ref], drawn: p.drawn });
    return { id: `part:${comp.id}`, owner: comp.id, comp, refText, valueText, tunable, candidates };
  }

  /** Part outline without its pins, in sheet pixels. */
  _bodyRect(comp) {
    const s = this.cam.scale;
    const { x0, y0, x1, y1 } = this._geometry(comp).body;
    return { x: x0 * s, y: y0 * s, w: Math.max(2, (x1 - x0) * s), h: Math.max(2, (y1 - y0) * s) };
  }

  _netTagItems(ctx) {
    const s = this.cam.scale;
    const probedFirst = new Set();
    const items = [];
    const push = (id, name, wx, wy, text = name, label = null) => {
      const isProbed = this.probedNets.has(name);
      if (!isProbed && s < 2.2) return;
      const first = isProbed && !probedFirst.has(name);
      if (first) probedFirst.add(name);
      const showVolts = (this.biasMap || isProbed) && this._lookupNetVoltage(name) != null;
      const nameW = textWidth(ctx, FONT_MONO_BODY, text);
      // Width is reserved for the widest reading, so tags hold still while voltages change.
      const w = nameW + 10 + (showVolts ? textWidth(ctx, FONT_MONO_BODY, '-000.0 mV') + 7 : 0);
      const h = 17, x = wx * s, y = wy * s;
      const spots = [[x - 4, y - 7 - h], [x - 4, y + 7], [x - w + 4, y - 7 - h], [x - w + 4, y + 7], [x + 9, y - h / 2], [x - w - 9, y - h / 2], [x - 4, y - 24 - h], [x - 4, y + 24]];
      const candidates = spots.map(([rx, ry]) => ({ rects: [{ x: rx, y: ry, w, h }] }));
      if (label) {
        // As KiCad has it: a plain label sits on its wire, a flag points at the end of it.
        const turn = ((Math.round(label.angle / 90) % 4) + 4) % 4;
        const vertical = turn % 2 === 1;
        const [bw, bh] = vertical ? [h, w] : [w, h];
        const back = turn === 2 || turn === 3; // reaches left or down
        const along = label.flag ? 2 : -4;
        const rect = vertical
          ? { x: label.flag ? x - bw / 2 : x - 3 - bw, y: back ? y + along : y - bh - along, w: bw, h: bh }
          : { x: back ? x - bw - along : x + along, y: label.flag ? y - bh / 2 : y - 3 - bh, w: bw, h: bh };
        candidates.unshift({ rects: [rect], drawn: true, vertical, flush: back ? 1 : 0, flag: label.flag });
      }
      items.push({ id, name, wx, wy, scale: s, text, nameW, isProbed, showVolts, required: first, candidates });
    };
    const labelled = new Set();
    (this.view.labels || []).forEach((l, i) => { labelled.add(l.name); push(`tag:${i}`, l.name, l.x, l.y, l.text, l); });
    for (const name of this.probedNets) {
      if (labelled.has(name)) continue;
      const net = (this.doc.nets || []).find((n) => n.name === name);
      const w = net ? this.view.wires.find((x) => x.net === net.id) : null;
      if (w) push(`net:${name}`, name, (w.x1 + w.x2) / 2, (w.y1 + w.y2) / 2);
    }
    return items.sort((a, b) => b.isProbed - a.isProbed);
  }

  /**
   * Text to draw, each item with its chosen spot. Positions are re-chosen only when a zoom settles
   * (or has gone far), so labels don't hop around while the view is moving.
   */
  _layoutLabels(ctx) {
    const parts = this.view.components;
    const items = [...this._netTagItems(ctx), ...parts.filter(isIcPart), ...parts.filter((c) => !isIcPart(c))]
      .map((it) => (it.candidates ? it : this._partLabelItem(it, ctx)))
      .filter(Boolean);
    const s = this.cam.scale;
    const key = `${this._baseRev}|${this.biasMap}|${this.nodeVoltages.size > 0}|${this._contentKey()}`;
    const L = this._labels;
    const moving = Math.abs(this.targetCam.scale - s) > 1e-6;
    if (!L || L.key !== key || (L.scale !== s && (!moving || s / L.scale > 1.3 || s / L.scale < 0.77))) {
      const obstacles = this.view.components
        .map((c) => ({ id: c.id, rect: this._bodyRect(c) }));
      for (const badge of this.stressBadges) {
        const comp = this._compById(badge.compId);
        const w = textWidth(ctx, FONT_MONO_STRONG, `! ${badge.label}`) + 14;
        if (comp) obstacles.push({ id: 'badge', rect: { x: comp.bbox_max[0] * s - 4, y: comp.bbox_min[1] * s - 17, w, h: 18 } }); // where section 4.8 draws it
      }
      for (const b of this.view.symbols) {
        obstacles.push({ id: b.path, rect: { x: b.x * s, y: b.y * s - 18, w: b.w * s, h: b.h * s + 18 } }); // name sits on top
      }
      for (const { x, y, w, h } of this._notesShown(ctx)) obstacles.push({ id: 'note', rect: { x, y, w, h } });
      const line = (x1, y1, x2, y2) => ({
        x: Math.min(x1, x2) * s - 1, y: Math.min(y1, y2) * s - 1, w: Math.abs(x2 - x1) * s + 2, h: Math.abs(y2 - y1) * s + 2,
      });
      const wires = [
        ...this.view.wires.map((w) => line(w.x1, w.y1, w.x2, w.y2)),
        ...(this.view.pins || []).map((p) => line(p.x, p.y, p.body_x, p.body_y)),
      ];
      this._labels = { key, scale: s, placed: placeLabels(items, obstacles, wires) };
    }
    const { placed } = this._labels;
    return items.filter((it) => placed.has(it.id)).map((it) => ({ ...it, spot: it.candidates[placed.get(it.id)] || it.candidates[0] }));
  }

  /** Everything the drawn sheet depends on, apart from where the camera is. */
  _computeBaseCacheKey(t) {
    const hc = document.body.classList.contains('high-contrast') ? '1' : '0';
    return `${this.width}x${this.height}@${this.dpr}|${hc}|${this.dimAlpha.toFixed(3)}|${this.spotlightCompId ?? ''}|${this._baseRev}|${this.biasMap}|${this.nodeVoltages.size > 0}|${this._contentKey()}|${t.bg}`;
  }

  /** Can the picture drawn earlier still fill the view, slid (and, when `stretch`, scaled) into place? */
  _baseCovers(stretch) {
    const b = this._base;
    if (!b) return false;
    const k = this.cam.scale / b.scale;
    if (stretch ? k > STRETCH_LIMIT || k < 1 / STRETCH_LIMIT : k !== 1) return false;
    const halfW = (this.width / 2 + b.margin) * k - this.width / 2;
    const halfH = (this.height / 2 + b.margin) * k - this.height / 2;
    return Math.abs(this.cam.x - b.x) * this.cam.scale <= halfW && Math.abs(this.cam.y - b.y) * this.cam.scale <= halfH;
  }

  /** Draw the sheet for the current camera, with `margin` px of it beyond every edge of the view. */
  _renderBaseCache(t, margin) {
    const ctx = this._baseCtx;
    const { x: camX, y: camY, scale } = this.cam;
    const width = this.width + margin * 2;
    const height = this.height + margin * 2;
    this._base = { x: camX, y: camY, scale, margin };
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.fillStyle = t.bg;
    ctx.fillRect(0, 0, width, height);
    // From here on (0, 0) is the top left of the view.
    ctx.translate(margin, margin);
    const X = (wx) => (wx - camX) * scale + this.width * 0.5;
    const Y = (wy) => (wy - camY) * scale + this.height * 0.5;
    const wx0 = camX - (this.width * 0.5 + margin) / scale;
    const wx1 = camX + (this.width * 0.5 + margin) / scale;
    const wy0 = camY - (this.height * 0.5 + margin) / scale;
    const wy1 = camY + (this.height * 0.5 + margin) / scale;
    this._renderGrid(ctx, t, X, Y, wx0, wy0, wx1, wy1);

    this._valueLabels = [];
    if (!this.doc) return;
    const spotNets = this._spotlightNetSet();
    const hasSpotlight = this.spotlightCompId != null;
    const offSheet = (x0, y0, x1, y1) => Math.max(x0, x1) < wx0 || Math.min(x0, x1) > wx1 || Math.max(y0, y1) < wy0 || Math.min(y0, y1) > wy1;

    // Lines that look the same are stroked together: one call per style instead of one per line.
    const batches = new Map();
    const pen = (color, weight, alpha = 1, dash = '') => {
      const key = `${color}|${weight}|${alpha}|${dash}`;
      let b = batches.get(key);
      if (!b) batches.set(key, (b = { path: new Path2D(), color, weight, alpha, dash }));
      return b.path;
    };
    const strokeBatches = () => {
      for (const b of batches.values()) {
        ctx.globalAlpha = b.alpha;
        ctx.strokeStyle = b.color;
        ctx.lineWidth = this._stroke(b.weight);
        ctx.setLineDash(b.dash ? b.dash.split(',').map(Number) : []);
        ctx.stroke(b.path);
      }
      batches.clear();
      ctx.globalAlpha = 1;
      ctx.setLineDash([]);
    };

    // 0. Notes, headings and the frames around parts of the circuit, behind everything
    this._drawNotes(ctx, t, X, Y, offSheet, hasSpotlight ? this.dimAlpha : 1);

    // 1. Wires, in neutral colours. Voltage colours are painted on top in renderStatic.
    ctx.lineCap = 'round';
    ctx.lineJoin = 'round';
    for (const w of this.view.wires) {
      if (offSheet(w.x1, w.y1, w.x2, w.y2)) continue;
      const net = this._netById(w.net);
      const isProbed = !!(net && this.probedNets.has(net.name));
      const color = !this.biasMap && isProbed
        ? (this.traceColors.get(net.name) || t.wireZero)
        : (net && net.is_ground ? t.pwrGnd : t.wireZero);
      const lit = !hasSpotlight || (net && spotNets && spotNets.has(net.name));
      const path = pen(color, isProbed ? 1.35 : 1, lit ? 1 : this.dimAlpha);
      path.moveTo(X(w.x1), Y(w.y1));
      path.lineTo(X(w.x2), Y(w.y2));
    }
    strokeBatches();

    for (const b of this.view.symbols) this._drawSheetSymbol(ctx, t, b, hasSpotlight);

    // 2. Junction dots
    const dotR = Math.max(1, Math.min(3, scale * 0.42));
    const dots = new Path2D();
    for (const [jx, jy] of this.view.junctions || []) {
      if (offSheet(jx, jy, jx, jy)) continue;
      dots.moveTo(X(jx) + dotR, Y(jy));
      dots.arc(X(jx), Y(jy), dotR, 0, Math.PI * 2);
    }
    ctx.globalAlpha = hasSpotlight ? 0.25 : 1;
    ctx.fillStyle = t.wireZero;
    ctx.fill(dots);
    ctx.globalAlpha = 1;

    // 3. Symbols, straight from the KiCad library drawings
    const names = [];
    const numbers = [];
    const words = [];
    for (const comp of this.view.components) {
      if (offSheet(...comp.bbox_min, ...comp.bbox_max)) continue;
      const fault = this.faults.get(comp.id);
      const valUp = String(comp.value || '').toUpperCase();
      const isPower = isPowerPart(comp);
      const isGndSym = isPower && (valUp === '0' || valUp.includes('GND') || valUp.includes('VSS'));
      let alpha = 1;
      let dash = '';
      if (hasSpotlight && comp.id !== this.spotlightCompId) alpha = this.dimAlpha;
      else if (this.modelNotes.get(comp.reference)?.left_out) { alpha = 0.5; dash = '3,3'; } // on the sheet, but not in the simulation
      else if (fault === 'OPEN') { alpha = 0.35; dash = '4,3'; }
      const color = fault === 'OPEN' ? t.amber : fault === 'SHORT' ? t.crimson : isPower ? (isGndSym ? t.pwrGnd : t.pwrPos) : t.symbol;

      const g = this._geometry(comp);
      const path = pen(color, 1, alpha, dash);
      for (const { pts, closed, fill, opaque } of g.lines) {
        path.moveTo(X(pts[0][0]), Y(pts[0][1]));
        for (let i = 1; i < pts.length; i++) path.lineTo(X(pts[i][0]), Y(pts[i][1]));
        if (closed) path.closePath();
        if (!fill) continue;
        ctx.globalAlpha = alpha;
        ctx.beginPath();
        ctx.moveTo(X(pts[0][0]), Y(pts[0][1]));
        for (let i = 1; i < pts.length; i++) ctx.lineTo(X(pts[i][0]), Y(pts[i][1]));
        ctx.closePath();
        if (opaque) { ctx.fillStyle = t.bg; ctx.fill(); } // hide wires that run behind the body
        ctx.fillStyle = t.partFill;
        ctx.fill();
      }
      for (const c of g.circles) {
        const r = Math.max(0.8, c.r * scale);
        path.moveTo(X(c.x) + r, Y(c.y));
        path.arc(X(c.x), Y(c.y), r, 0, Math.PI * 2);
        if (!c.fill) continue;
        ctx.globalAlpha = alpha;
        ctx.fillStyle = t.partFill;
        ctx.beginPath();
        ctx.arc(X(c.x), Y(c.y), r, 0, Math.PI * 2);
        ctx.fill();
      }
      for (const a of g.arcs) {
        path.moveTo(X(a.sx), Y(a.sy));
        path.arc(X(a.x), Y(a.y), a.r * scale, a.a0, a.a1, a.ccw);
      }

      for (const w of g.words) {
        if (w.size * 1.35 * scale >= 7) words.push({ ...w, alpha, px: Math.round(w.size * 1.35 * scale * 2) / 2 });
      }
      if (comp.dnp) {
        // Not on the board: crossed out, as in KiCad.
        const { x0, y0, x1, y1 } = g.body;
        const cross = pen(t.crimson, 1, alpha * 0.8);
        cross.moveTo(X(x0), Y(y0)); cross.lineTo(X(x1), Y(y1));
        cross.moveTo(X(x0), Y(y1)); cross.lineTo(X(x1), Y(y0));
      }

      // Names and numbers of pins, where the library shows them
      const lib = this.doc.lib_symbols[comp.symbol];
      const named = scale >= 4.4 && lib && !lib.pin_names_hidden && !isPower;
      const numbered = scale >= 6 && lib && !lib.pin_numbers_hidden && !isPower;
      for (const pid of comp.pins || []) {
        const pin = this._pinById(pid);
        if (!pin) continue;
        const pinNet = this._netById(pin.net);
        const probeColor = !this.biasMap && pinNet && this.probedNets.has(pinNet.name) ? this.traceColors.get(pinNet.name) : null;
        if (pin.no_connect) {
          const r = Math.max(2.5, 0.64 * scale);
          const cross = pen(t.ink3, 0.8, alpha);
          cross.moveTo(X(pin.x) - r, Y(pin.y) - r); cross.lineTo(X(pin.x) + r, Y(pin.y) + r);
          cross.moveTo(X(pin.x) - r, Y(pin.y) + r); cross.lineTo(X(pin.x) + r, Y(pin.y) - r);
        }
        if (pin.hidden) continue;
        const lead = pen(probeColor || t.pin, probeColor ? 1.35 : 0.8, alpha);
        const length = Math.hypot(pin.x - pin.body_x, pin.y - pin.body_y);
        const [ux, uy] = length ? [(pin.x - pin.body_x) / length, (pin.y - pin.body_y) / length] : [0, 0];
        let [ex, ey] = [pin.body_x, pin.body_y];
        if (pin.shape?.inverted && length > 1) {
          const r = 0.5;
          const [bx, by] = [ex + ux * r, ey + uy * r];
          lead.moveTo(X(bx) + r * scale, Y(by));
          lead.arc(X(bx), Y(by), r * scale, 0, Math.PI * 2);
          ex += ux * 2 * r; ey += uy * 2 * r;
        }
        if (pin.shape?.clock && length) {
          const [bx, by] = [pin.body_x, pin.body_y];
          lead.moveTo(X(bx - uy * 0.6), Y(by + ux * 0.6));
          lead.lineTo(X(bx - ux * 1.1), Y(by - uy * 1.1));
          lead.lineTo(X(bx + uy * 0.6), Y(by - ux * 0.6));
        }
        lead.moveTo(X(pin.x), Y(pin.y));
        lead.lineTo(X(ex), Y(ey));
        const name = pin.name && pin.name !== '~' && pin.name !== pin.number ? pin.name : '';
        if (named && name) names.push({ pin, alpha, offset: lib.pin_names_offset ?? 0.508, wedge: pin.shape?.clock });
        if (numbered && pin.number && pin.number !== '~' && length * scale > 10) numbers.push({ pin, alpha, below: named && name && lib.pin_names_offset === 0 });
      }
    }
    strokeBatches();
    for (const { pin, alpha, offset, wedge } of names) {
      ctx.globalAlpha = alpha;
      const place = [X(pin.x), Y(pin.y), X(pin.body_x), Y(pin.body_y)];
      if (offset === 0) this._writeAlongPin(ctx, t.ink3, FONT_MONO, plainText(pin.name), ...place, -7);
      else this._drawPinName(ctx, t, pin.name, ...place, Math.max(4, offset * scale) + (wedge ? 1.1 * scale : 0));
    }
    for (const { pin, alpha, below } of numbers) {
      ctx.globalAlpha = alpha * 0.8;
      this._writeAlongPin(ctx, t.ink3, FONT_PIN_NUMBER, pin.number, X(pin.x), Y(pin.y), X(pin.body_x), Y(pin.body_y), below ? 7 : -6);
    }
    if (words.length) {
      ctx.fillStyle = t.symbol;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      for (const w of words) {
        ctx.globalAlpha = w.alpha;
        ctx.font = sizedFont('ui', w.px);
        ctx.save();
        ctx.translate(X(w.x), Y(w.y));
        if (w.upright) ctx.rotate(-Math.PI / 2);
        ctx.fillText(w.text, 0, 0);
        ctx.restore();
      }
    }
    ctx.globalAlpha = 1;

    // 4. Part names (quiet) and values (readable), placed clear of everything else
    const labels = this._layoutLabels(ctx);
    this._netTags = labels.filter((l) => !l.comp);
    const ox = this.width / 2 - camX * scale;
    const oy = this.height / 2 - camY * scale;
    ctx.save();
    ctx.textAlign = 'left';
    ctx.textBaseline = 'middle';
    const seen = (r) => r.x + ox < this.width + margin && r.x + r.w + ox > -margin && r.y + oy < this.height + margin && r.y + r.h + oy > -margin;
    const alphaOf = (comp) => (!hasSpotlight || comp.id === this.spotlightCompId ? 1 : this.dimAlpha);
    // All of one font, then all of the other: changing font costs more than writing a word.
    for (const { comp, spot, refText } of labels) {
      if (!comp || !spot.ref || !seen(spot.ref)) continue;
      ctx.globalAlpha = alphaOf(comp);
      ctx.fillStyle = this.modelNotes.has(comp.reference) ? t.amber : t.ink3;
      this._writeIn(ctx, spot.ref, ox, oy, 'ui', refText);
    }
    for (const { comp, spot, valueText, tunable } of labels) {
      const val = spot.val;
      if (!comp || !val || !seen(val)) continue;
      ctx.globalAlpha = alphaOf(comp);
      ctx.fillStyle = this.valueOverrides.has(comp.id) ? t.amber : t.ref;
      if (isPowerPart(comp)) ctx.fillStyle = t.ink2;
      this._writeIn(ctx, val, ox, oy, 'mono', valueText);
      if (tunable) this._valueLabels.push({ cid: comp.id, x: val.x - 4, y: val.y - 2, w: Math.max(24, val.w) + 8, h: val.h + 4 });
    }
    ctx.restore();
  }

  /** Dot grid on the 2.54 mm KiCad pitch, thinned out when zoomed away. */
  _renderGrid(ctx, t, X, Y, wx0, wy0, wx1, wy1) {
    const s = this.cam.scale;
    const pitch = s < 1.1 ? 25.4 : s < 2.2 ? 10.16 : s < 4.0 ? 5.08 : 2.54;
    const dot = s >= 5.5 ? 1.5 : 1.15;
    const left = Math.floor(wx0 / pitch) * pitch;
    const top = Math.floor(wy0 / pitch) * pitch;
    // Draw one row of dots, then stamp it down the sheet: thousands of dots, a hundred draw calls.
    const originX = Math.round(X(left));
    const row = (this._gridRow ??= document.createElement('canvas'));
    row.width = Math.ceil((X(wx1) - originX + 2) * this.dpr);
    row.height = Math.ceil(2 * this.dpr);
    const rc = row.getContext('2d');
    rc.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    rc.fillStyle = t.grid;
    for (let x = left; x <= wx1; x += pitch) rc.fillRect(Math.round(X(x)) - originX, 0, dot, dot);
    for (let y = top; y <= wy1; y += pitch) ctx.drawImage(row, originX, Math.round(Y(y)), row.width / this.dpr, row.height / this.dpr);
  }

  /** On-screen boxes of the values that can be dragged. */
  get _valueLabelRects() {
    const b = this._base;
    if (!b) return [];
    const k = this.cam.scale / b.scale;
    const ox = this.width / 2 - this.cam.x * this.cam.scale;
    const oy = this.height / 2 - this.cam.y * this.cam.scale;
    return this._valueLabels.map((r) => ({ cid: r.cid, x: r.x * k + ox, y: r.y * k + oy, w: r.w * k, h: r.h * k }));
  }

  /** Is there room to write the names of a sheet's pins without one running into another? */
  _sheetPinsFit(ctx, b) {
    let room = this._geom.get(b);
    if (!room) {
      const side = [true, false].map((left) => b.pins.filter((p) => (p.x - b.x < b.x + b.w - p.x) === left));
      const gaps = side.flatMap((pins) => pins.map((p) => p.y).sort((m, n) => m - n).map((y, i, all) => (i ? y - all[i - 1] : Infinity)));
      const widest = side.map((pins) => Math.max(0, ...pins.map((p) => textWidth(ctx, FONT_MONO, p.name))));
      room = { gap: Math.min(...gaps, 100), text: widest[0] + widest[1] + 18 };
      this._geom.set(b, room);
    }
    return room.gap * this.cam.scale >= 9 && b.w * this.cam.scale >= room.text;
  }

  _drawSheetSymbol(ctx, t, b, dimmed) {
    const [x, y] = this.worldToScreen(b.x, b.y);
    const w = b.w * this.cam.scale;
    const h = b.h * this.cam.scale;
    ctx.save();
    ctx.globalAlpha = dimmed ? this.dimAlpha : 1;
    ctx.fillStyle = t.surface;
    ctx.strokeStyle = t.symbol;
    ctx.lineWidth = this._stroke();
    drawRoundRect(ctx, x, y, w, h, 3);
    ctx.fill();
    ctx.stroke();
    ctx.textAlign = 'left';
    ctx.textBaseline = 'alphabetic';
    ctx.font = FONT_UI_LG;
    ctx.fillStyle = t.ref;
    ctx.fillText(b.name, x, y - 6);
    if (this._sheetPinsFit(ctx, b)) {
      ctx.font = FONT_MONO;
      ctx.fillStyle = t.ink3;
      ctx.textBaseline = 'middle';
      for (const p of b.pins) {
        const [px, py] = this.worldToScreen(p.x, p.y);
        const onLeft = p.x - b.x < b.x + b.w - p.x;
        ctx.textAlign = onLeft ? 'left' : 'right';
        ctx.fillText(p.name, px + (onLeft ? 6 : -6), py);
      }
    }
    ctx.restore();
  }

  /** The nets and parts that an answer is about, brighter where there is more to it. */
  _drawMarks(ctx, t) {
    const { nets, parts } = this.marks;
    // From where a colour can be told from an ordinary wire.
    if (this._markColorsOf !== t) {
      this._markColorsOf = t;
      const ramp = rampColors(t.ramp);
      this._markColors = Array.from({ length: 6 }, (_, i) => ramp[Math.round((0.45 + (0.55 * i) / 5) * (ramp.length - 1))].join(' '));
    }
    const colorOf = (share) => this._markColors[Math.round(Math.max(0, Math.min(1, share)) * 5)];
    ctx.save();
    ctx.lineCap = 'round';
    ctx.lineWidth = this._stroke(1.6);
    const wires = new Map();
    for (const w of this.view.wires) {
      const share = nets.get(this._netById(w.net)?.name);
      if (share == null) continue;
      const color = colorOf(share);
      if (!wires.has(color)) wires.set(color, new Path2D());
      wires.get(color).moveTo(...this.worldToScreen(w.x1, w.y1));
      wires.get(color).lineTo(...this.worldToScreen(w.x2, w.y2));
    }
    for (const [color, path] of wires) { ctx.strokeStyle = `rgb(${color})`; ctx.stroke(path); }
    ctx.lineWidth = 1.25;
    for (const comp of this.view.components) {
      const share = parts.get(comp.reference);
      if (share == null) continue;
      const b = this._compScreenBox(comp);
      const color = colorOf(share);
      drawRoundRect(ctx, Math.round(b.x) + 0.5, Math.round(b.y) + 0.5, Math.round(b.w), Math.round(b.h), 4);
      ctx.fillStyle = `rgb(${color} / ${(0.1 + 0.2 * share).toFixed(2)})`;
      ctx.fill();
      ctx.strokeStyle = `rgb(${color})`;
      ctx.stroke();
    }
    ctx.restore();
  }

  /** On a sheet box: the voltage at each pin, and a mark if a part inside is overstressed. */
  _drawSheetReadings(ctx, t, box) {
    const [x, y] = this.worldToScreen(box.x, box.y);
    const w = box.w * this.cam.scale;
    ctx.save();
    const { count, severity } = marksInside(box.path, this.stressBadges, (id) => this._compById(id)?.sheet_path || '/');
    if (count) {
      const err = severity === 'err';
      const text = `${err ? '!' : '▲'} ${count}`;
      ctx.font = FONT_UI_LG;
      const rx = Math.round(x + ctx.measureText(box.name).width + 8) + 0.5; // after the sheet's name
      const ry = Math.round(y - 20) + 0.5;
      ctx.font = FONT_MONO_STRONG;
      const bw = Math.ceil(ctx.measureText(text).width + 14);
      ctx.fillStyle = t.surface;
      ctx.strokeStyle = err ? t.crimson : t.amber;
      ctx.lineWidth = 1.25;
      drawRoundRect(ctx, rx, ry, bw, 16, 8);
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = err ? t.crimson : t.amber;
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(text, rx + 7, ry + 8.5);
    }
    if (this._sheetPinsFit(ctx, box)) {
      ctx.font = FONT_MONO;
      ctx.textBaseline = 'middle';
      for (const p of box.pins) {
        const net = this._netById(p.net);
        const v = net?.is_ground ? 0 : this.nodeVoltages.get(net?.name);
        if (!Number.isFinite(v)) continue;
        const [px, py] = this.worldToScreen(p.x, p.y);
        const onLeft = p.x - box.x < box.x + box.w - p.x;
        const past = 6 + ctx.measureText(p.name).width + 8;
        const text = formatEngShort(v, 'V');
        if (past + ctx.measureText(text).width + 6 > w) continue; // no room on this box
        ctx.fillStyle = this.traceColors.get(net.name) || t.ref;
        ctx.textAlign = onLeft ? 'left' : 'right';
        ctx.fillText(text, px + (onLeft ? past : -past), py);
      }
    }
    ctx.restore();
  }

  /** Notes at the size they have on the sheet, once that is large enough to read. */
  _drawNotes(ctx, t, X, Y, offSheet, alpha) {
    const { notes, outlines } = this.view;
    const scale = this.cam.scale;
    ctx.save();
    ctx.globalAlpha = alpha * 0.55;
    ctx.strokeStyle = t.ink3;
    ctx.lineWidth = 1;
    const path = new Path2D();
    const thick = new Path2D();
    for (const it of outlines) {
      if (it.Polyline) {
        // Buses, and what else is drawn thick on the sheet.
        const to = it.Polyline.stroke_width > 0.3 ? thick : path;
        it.Polyline.points.forEach(([x, y], i) => (i ? to.lineTo(X(x), Y(y)) : to.moveTo(X(x), Y(y))));
      } else if (it.Rectangle) {
        const { x1, y1, x2, y2 } = it.Rectangle;
        path.rect(X(Math.min(x1, x2)), Y(Math.min(y1, y2)), Math.abs(x2 - x1) * scale, Math.abs(y2 - y1) * scale);
      } else if (it.Circle) {
        const { cx, cy, radius } = it.Circle;
        path.moveTo(X(cx) + radius * scale, Y(cy));
        path.arc(X(cx), Y(cy), radius * scale, 0, Math.PI * 2);
      } else if (it.Arc) {
        const a = circleThrough(it.Arc.start, it.Arc.mid, it.Arc.end);
        if (a) { path.moveTo(X(a.sx), Y(a.sy)); path.arc(X(a.x), Y(a.y), a.r * scale, a.a0, a.a1, a.ccw); }
      }
    }
    ctx.stroke(path);
    ctx.lineWidth = Math.max(1.5, 0.3 * scale);
    ctx.stroke(thick);
    ctx.globalAlpha = alpha;
    ctx.fillStyle = t.ink3;
    ctx.textBaseline = 'middle';
    for (const { note, lines, px, step, x, y, w, h } of this._notesShown(ctx)) {
      const { spot } = note;
      if (offSheet(x / scale, y / scale, (x + w) / scale, (y + h) / scale)) continue;
      ctx.save();
      ctx.font = sizedFont('ui', Math.round(px * 2) / 2);
      ctx.textAlign = note.align < 0 ? 'left' : note.align > 0 ? 'right' : 'center';
      const along = ((note.align + 1) / 2) * (spot.vertical ? h : w);
      if (spot.vertical) { ctx.translate(X(x / scale), Y((y + h) / scale)); ctx.rotate(-Math.PI / 2); } else ctx.translate(X(x / scale), Y(y / scale));
      lines.forEach((line, i) => ctx.fillText(line, along, (i + 0.5) * step));
      ctx.restore();
    }
    ctx.restore();
  }

  /** The notes that can be read at this scale, with their boxes in sheet pixels. */
  _notesShown(ctx) {
    const s = this.cam.scale;
    const shown = [];
    for (const note of this.view.notes) {
      const { spot } = note;
      const { lines, w: long } = this._noteLines(ctx, note);
      let px = spot.size * 1.35 * s;
      const raised = px < 7;
      if (raised) {
        // A heading is there to find your way from afar.
        if (spot.size < 1.6 || lines.length > 1 || s < 0.9) continue;
        px = 9;
      }
      const step = px * 1.2;
      const [w, h] = spot.vertical ? [lines.length * step, (long * px) / 1.35 / spot.size] : [(long * px) / 1.35 / spot.size, lines.length * step];
      const box = { x: spot.x * s + ((spot.dx - 1) * w) / 2, y: spot.y * s + ((spot.dy - 1) * h) / 2, w, h };
      const hit = (b) => box.x < b.x + b.w + 6 && b.x < box.x + w + 6 && box.y < b.y + b.h && b.y < box.y + h;
      if (raised && shown.some(hit)) continue;
      shown.push({ note, lines, px, step, ...box });
    }
    return shown;
  }

  /** Lines of a note, broken to fit its box, and its width on the sheet. Worked out once. */
  _noteLines(ctx, note) {
    let made = this._geom.get(note);
    if (made) return made;
    const mm = (text) => (textWidth(ctx, FONT_UI_BODY, text) / BODY_PX) * note.spot.size * 1.35;
    const lines = [];
    for (const para of plainText(note.text).replace(/\s+$/, '').split('\n')) {
      let line = '';
      for (const word of note.wrap ? para.split(' ') : [para]) {
        const longer = line ? `${line} ${word}` : word;
        if (line && note.wrap && mm(longer) > note.wrap) { lines.push(line); line = word; } else line = longer;
      }
      lines.push(line);
    }
    made = { lines, w: Math.max(...lines.map(mm)) };
    this._geom.set(note, made);
    return made;
  }

  /** Write centred along a pin, `off` pixels to its side: up, or left if the pin stands. */
  _writeAlongPin(ctx, color, font, text, px, py, bx, by, off) {
    ctx.save();
    ctx.fillStyle = color;
    ctx.font = font;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.translate((px + bx) / 2, (py + by) / 2);
    if (Math.abs(by - py) > Math.abs(bx - px)) ctx.rotate(-Math.PI / 2);
    ctx.fillText(text, 0, off);
    ctx.restore();
  }

  _drawPinName(ctx, t, name, px, py, bx, by, gap = 4) {
    ctx.save();
    ctx.fillStyle = t.ink3;
    ctx.font = FONT_MONO;
    ctx.textBaseline = 'middle';
    const vertical = Math.abs(by - py) > Math.abs(bx - px);
    ctx.translate(bx, by);
    if (vertical) ctx.rotate(-Math.PI / 2);
    const inward = vertical ? py - by : bx - px; // after rotation, +x points up the screen
    ctx.textAlign = inward >= 0 ? 'left' : 'right';
    ctx.fillText(plainText(name), inward >= 0 ? gap : -gap, 0);
    ctx.restore();
  }

  /** Slide the drawn sheet into place (redrawing it only if needed), then colour the wires if Bias is on. */
  /** Something else is shown in its place, so there is nothing to draw until it is back. */
  setCovered(covered) {
    if (covered === !!this.covered) return;
    this.covered = covered;
    if (!covered) { this.resize(); this.renderStatic(); this.renderOverlay(); this._ensureAnim(); }
  }

  renderStatic() {
    if (this.covered) return;
    const t = this._tokens();
    const key = this._computeBaseCacheKey(t);
    const zooming = Math.abs(this.targetCam.scale - this.cam.scale) > 1e-6;
    if (key !== this._baseCacheKey || !this._baseCovers(zooming && this._stretchZoom)) {
      const every = (zooming && !this._stretchZoom) || this.dimAlpha !== this.targetDimAlpha; // redrawn next frame anyway: skip the margin
      this._renderBaseCache(t, every ? 0 : PAN_MARGIN);
      this._baseCacheKey = key;
      this._redrewWhileZooming = zooming && every;
    }

    const ctx = this.sCtx;
    const b = this._base;
    const k = this.cam.scale / b.scale;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    const left = ((this.width / 2 - (this.width / 2 + b.margin) * k) + (b.x - this.cam.x) * this.cam.scale) * this.dpr;
    const top = ((this.height / 2 - (this.height / 2 + b.margin) * k) + (b.y - this.cam.y) * this.cam.scale) * this.dpr;
    if (k === 1) {
      ctx.drawImage(this._baseCache, Math.round(left), Math.round(top)); // whole pixels, so it stays sharp
    } else {
      ctx.drawImage(this._baseCache, left, top, this._baseCache.width * k, this._baseCache.height * k);
    }
    this._settle();

    if (!this.doc || !this.biasMap || this.nodeVoltages.size === 0) return;

    const spotNets = this._spotlightNetSet();
    const hasSpotlight = this.spotlightCompId != null;
    const wireColor = voltageRamp(t, this._maxAbsVoltage());
    // Nets at the same voltage share a colour, so they share a stroke.
    const batches = new Map();
    const netStyle = new Map();
    const styleOf = (netId) => {
      if (netStyle.has(netId)) return netStyle.get(netId);
      const net = this._netById(netId);
      const v = net && !net.is_ground ? this._lookupNetVoltage(net.name) : null;
      const style = v == null ? null : {
        color: wireColor(v),
        alpha: !hasSpotlight || (spotNets && spotNets.has(net.name)) ? 1 : this.dimAlpha,
        weight: this.probedNets.has(net.name) ? 1.35 : 1.1,
      };
      netStyle.set(netId, style);
      return style;
    };
    const line = (color, alpha, weight, x1, y1, x2, y2) => {
      const id = `${color}|${alpha}|${weight}`;
      let batch = batches.get(id);
      if (!batch) batches.set(id, (batch = { path: new Path2D(), color, alpha, weight }));
      batch.path.moveTo(...this.worldToScreen(x1, y1));
      batch.path.lineTo(...this.worldToScreen(x2, y2));
    };
    for (const w of this.view.wires) {
      const s = styleOf(w.net);
      if (s) line(s.color, s.alpha, s.weight, w.x1, w.y1, w.x2, w.y2);
    }
    // Carry the colour through the pins so a net reads as one unbroken line
    for (const p of this.view.pins || []) {
      const s = styleOf(p.net);
      if (s) line(s.color, s.alpha, 1.1, p.x, p.y, p.body_x, p.body_y);
    }
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.lineCap = 'round';
    ctx.lineJoin = 'round';
    for (const b2 of batches.values()) {
      ctx.globalAlpha = b2.alpha;
      ctx.strokeStyle = b2.color;
      ctx.lineWidth = this._stroke(b2.weight);
      ctx.stroke(b2.path);
    }
    ctx.globalAlpha = 1.0;
  }

  /** Once the view has been still for a moment, redraw the sheet around it so the next pan has a full margin. */
  _settle() {
    const b = this._base;
    clearTimeout(this._settleTimer);
    const drift = Math.max(Math.abs(this.cam.x - b.x), Math.abs(this.cam.y - b.y)) * this.cam.scale;
    if (b.margin === PAN_MARGIN && b.scale === this.cam.scale && drift < PAN_MARGIN / 2) return;
    this._settleTimer = setTimeout(() => {
      if (this._draggingPan || this.cam.scale !== this.targetCam.scale || this.cam.x !== this.targetCam.x || this.cam.y !== this.targetCam.y) { this._settle(); return; }
      this._base = null;
      this.renderStatic();
    }, 160);
  }

  _signalFlowTargetNets() {
    if (this.hoveredNetName) return new Set([this.hoveredNetName]);
    if (!this.signalFlow || !this.doc) return null;
    const targets = new Set();
    if (this.selectedCompId != null) {
      const comp = this._compById(this.selectedCompId);
      if (comp) {
        for (const pid of comp.pins || []) {
          const pin = this._pinById(pid);
          const net = pin ? this._netById(pin.net) : null;
          if (net && !net.is_ground) targets.add(net.name);
        }
      }
    }
    if (targets.size === 0) {
      for (const n of this.probedNets) targets.add(n);
    }
    return targets.size > 0 ? targets : null;
  }

  _netAnchorScreen(netName) {
    const lbl = (this.view.labels || []).find((l) => l.name === netName);
    if (lbl) return this.worldToScreen(lbl.x, lbl.y);
    const net = (this.doc.nets || []).find((n) => n.name === netName);
    const w = net ? this.view.wires.find((x) => x.net === net.id) : null;
    if (w) return this.worldToScreen((w.x1 + w.x2) * 0.5, (w.y1 + w.y2) * 0.5);
    return null;
  }

  renderOverlay() {
    if (this.covered) return;
    this.cb.onDrawn?.();
    const ctx = this.oCtx;
    const t = this._tokens();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.clearRect(0, 0, this.width, this.height);
    if (!this.doc) return;

    // 1. Crisp Signal-Flow / Hovered Net Highlight (sharp 3.2px stroke, zero blurry aura)
    const flowNets = this._signalFlowTargetNets();
    if (flowNets) {
      for (const w of this.view.wires) {
        const net = this._netById(w.net);
        if (net && flowNets.has(net.name)) {
          const [x1, y1] = this.worldToScreen(w.x1, w.y1);
          const [x2, y2] = this.worldToScreen(w.x2, w.y2);
          ctx.save();
          ctx.strokeStyle = this.traceColors.get(net.name) || t.select;
          ctx.lineWidth = this._stroke(1.6);
          ctx.beginPath();
          ctx.moveTo(x1, y1);
          ctx.lineTo(x2, y2);
          ctx.stroke();
          ctx.restore();
        }
      }
    }

    if (this.marks) this._drawMarks(ctx, t);

    // 2. Opt-In Smooth Round-Capped Traveling Current Beads (along wires + component leads!)
    const showFlow = this.flowActive || this.signalFlow || (this.hoveredNetName && this.probedNets.has(this.hoveredNetName));
    if (showFlow && this.componentStates.size > 0) {
      this._renderCurrentBeads(ctx, t);
    }

    // 3. Smoothly Gliding Selection / Spotlight Frame + Subtle Hover Frame
    if (this._selBox) {
      ctx.save();
      ctx.strokeStyle = t.select;
      ctx.fillStyle = t.selectFill;
      ctx.lineWidth = 1.25;
      drawRoundRect(
        ctx,
        Math.round(this._selBox.x) + 0.5,
        Math.round(this._selBox.y) + 0.5,
        Math.round(this._selBox.w),
        Math.round(this._selBox.h),
        4
      );
      ctx.fill();
      ctx.stroke();
      ctx.restore();
    }
    // The other units of the selected chip, wherever they are on this sheet.
    const chosen = this._compById(this.selectedCompId);
    for (const unit of chosen ? this.view.components.filter((c) => isOtherUnit(c, chosen)) : []) {
      const b = this._compScreenBox(unit);
      if (!b) continue;
      ctx.save();
      ctx.strokeStyle = t.select;
      ctx.setLineDash([4, 3]);
      drawRoundRect(ctx, Math.round(b.x) + 0.5, Math.round(b.y) + 0.5, Math.round(b.w), Math.round(b.h), 4);
      ctx.stroke();
      ctx.restore();
    }
    if (this.hoveredCompId != null && this.hoveredCompId !== this.selectedCompId && this.hoveredCompId !== this.spotlightCompId) {
      const b = this._compScreenBox(this._compById(this.hoveredCompId));
      if (b) {
        ctx.save();
        ctx.fillStyle = t.selectFill;
        drawRoundRect(ctx, b.x, b.y, b.w, b.h, 4);
        ctx.fill();
        ctx.restore();
      }
    }

    if (this.hoveredSheet) {
      const b = this.hoveredSheet;
      const [x, y] = this.worldToScreen(b.x, b.y);
      ctx.save();
      ctx.fillStyle = t.selectFill;
      ctx.strokeStyle = t.select;
      ctx.lineWidth = 1.25;
      drawRoundRect(ctx, x, y, b.w * this.cam.scale, b.h * this.cam.scale, 3);
      ctx.fill();
      ctx.stroke();
      ctx.restore();
    }

    // 4. Clean Circular Voltage Probe Markers + Paired Differential Probe Tips (+)/(−)
    for (const netName of this.probedNets) {
      const anchor = this._netAnchorScreen(netName);
      if (!anchor) continue;
      const [sx, sy] = anchor;
      const col = this.traceColors.get(netName) || t.accent;
      ctx.save();
      ctx.fillStyle = col;
      ctx.strokeStyle = t.bg; // a thin gap keeps the dot readable on its own wire
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.arc(sx, sy, 4.5, 0, Math.PI * 2);
      ctx.stroke();
      ctx.fill();
      ctx.restore();
    }
    for (const dp of this.diffProbes || []) {
      const aA = this._netAnchorScreen(dp.netA);
      const aB = this._netAnchorScreen(dp.netB);
      if (aA && aB) {
        ctx.save();
        ctx.strokeStyle = dp.color;
        ctx.lineWidth = 1.1;
        ctx.setLineDash([4, 3]);
        ctx.beginPath();
        ctx.moveTo(aA[0], aA[1]);
        ctx.lineTo(aB[0], aB[1]);
        ctx.stroke();
        ctx.setLineDash([]);
        for (const [pt, sym] of [[aA, '+'], [aB, '−']]) {
          ctx.fillStyle = dp.color;
          ctx.beginPath();
          ctx.arc(pt[0], pt[1], 7, 0, Math.PI * 2);
          ctx.fill();
          ctx.fillStyle = '#0D0D0D';
          ctx.font = FONT_MONO_STRONG;
          ctx.textAlign = 'center';
          ctx.textBaseline = 'middle';
          ctx.fillText(sym, pt[0], pt[1] + 0.5);
        }
        ctx.restore();
      }
    }

    // 4.2. Active Click-Drag Differential Probe Lead Preview (Wire A -> Wire B)
    if (this._dragDiff) {
      const d = this._dragDiff;
      ctx.save();
      ctx.strokeStyle = t.accent;
      ctx.lineWidth = 1.6;
      ctx.setLineDash([5, 4]);
      ctx.beginPath();
      ctx.moveTo(d.startSx, d.startSy);
      ctx.lineTo(d.curSx, d.curSy);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.fillStyle = t.accent;
      ctx.beginPath();
      ctx.arc(d.startSx, d.startSy, 7, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = '#0D0D0D';
      ctx.font = FONT_MONO_STRONG;
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText('+', d.startSx, d.startSy + 0.5);

      ctx.fillStyle = d.targetNet ? t.info : t.surface;
      ctx.strokeStyle = d.targetNet ? t.info : t.accent;
      ctx.lineWidth = 1.4;
      ctx.beginPath();
      ctx.arc(d.curSx, d.curSy, 7, 0, Math.PI * 2);
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = d.targetNet ? '#0D0D0D' : t.accent;
      ctx.fillText('−', d.curSx, d.curSy + 0.5);

      const tag = d.targetNet ? `V(${d.netA}) − V(${d.targetNet})` : `V(${d.netA}) − V(?) · Drag to wire or Scope`;
      ctx.font = FONT_MONO_STRONG;
      const tw = Math.ceil(ctx.measureText(tag).width + 12);
      const bx = Math.min(this.width - tw - 8, Math.max(8, d.curSx + 12));
      const by = Math.max(8, d.curSy - 24);
      ctx.fillStyle = t.surface;
      ctx.strokeStyle = d.targetNet ? t.info : t.accent;
      ctx.lineWidth = 1;
      ctx.fillRect(Math.round(bx) + 0.5, Math.round(by) + 0.5, tw, 18);
      ctx.strokeRect(Math.round(bx) + 0.5, Math.round(by) + 0.5, tw, 18);
      ctx.fillStyle = t.ref;
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(tag, bx + 6, by + 9.5);
      ctx.restore();
    }

    // 4.4. Inline Value Scrubbing Highlight (horizontal drag affordance with ‹ val › pill)
    if (this.hoveredValueCompId != null || this._scrubbingValue) {
      const targetCid = this._scrubbingValue ? this._scrubbingValue.comp.id : this.hoveredValueCompId;
      const vr = this._valueLabelRects.find((r) => r.cid === targetCid);
      if (vr) {
        ctx.save();
        ctx.fillStyle = t.isLight ? 'rgba(16, 232, 138, 0.12)' : 'rgba(16, 232, 138, 0.14)';
        ctx.strokeStyle = t.accent;
        ctx.lineWidth = 1.25;
        drawRoundRect(ctx, vr.x - 10, vr.y - 2, vr.w + 20, vr.h + 4, 5);
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = t.accentText;
        ctx.font = FONT_MONO_STRONG;
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText('‹', vr.x - 5, vr.y + vr.h * 0.5);
        ctx.fillText('›', vr.x + vr.w + 5, vr.y + vr.h * 0.5);
        if (this._scrubbingValue) {
          ctx.fillStyle = t.surface;
          ctx.strokeStyle = t.accent;
          ctx.lineWidth = 1;
          const hint = '◄ E24 / ⇧E96 ►';
          ctx.font = FONT_MONO_STRONG;
          const hw = Math.ceil(ctx.measureText(hint).width + 10);
          drawRoundRect(ctx, Math.round(vr.x - 10) + 0.5, Math.round(vr.y + vr.h + 4) + 0.5, hw, 16, 4);
          ctx.fill();
          ctx.stroke();
          ctx.fillStyle = t.accentText;
          ctx.textAlign = 'left';
          ctx.textBaseline = 'middle';
          ctx.fillText(hint, vr.x - 5, vr.y + vr.h + 12.5);
        }
        ctx.restore();
      }
    }

    // 4.5. Bidirectional Cross-Highlight: External Scope/Diagnostics Hover & Hovered Component Connected Nets
    const hlNets = new Set();
    if (this.externalHighlight?.netName) hlNets.add(this.externalHighlight.netName);
    if (this.selectedNetName) hlNets.add(this.selectedNetName);
    if (this.hoveredCompId != null) {
      const hComp = this._compById(this.hoveredCompId);
      if (hComp && this.doc && Array.isArray(this.doc.nets)) {
        for (const n of this.doc.nets) {
          if (n.is_ground) continue;
          if ((n.pins || []).some((p) => p.component === hComp.id || p.reference === hComp.reference)) {
            hlNets.add(n.name);
          }
        }
      }
    }
    if (hlNets.size > 0 && this.doc && Array.isArray(this.view.wires)) {
      ctx.save();
      ctx.lineCap = 'round';
      for (const w of this.view.wires) {
        const wn = this._wireNetName(w);
        if (!wn || !hlNets.has(wn)) continue;
        const isExt = this.externalHighlight?.netName === wn || this.selectedNetName === wn;
        const col = this.traceColors.get(wn) || t.select;
        const [x1, y1] = this.worldToScreen(w.x1, w.y1);
        const [x2, y2] = this.worldToScreen(w.x2, w.y2);
        ctx.strokeStyle = col;
        ctx.globalAlpha = isExt ? 1 : 0.55;
        ctx.lineWidth = this._stroke(isExt ? 1.8 : 1.4);
        ctx.beginPath();
        ctx.moveTo(x1, y1);
        ctx.lineTo(x2, y2);
        ctx.stroke();
      }
      ctx.restore();
    }
    if (this.externalHighlight?.compId != null) {
      const hComp = this._compById(this.externalHighlight.compId);
      const b = hComp ? this._compScreenBox(hComp) : null;
      if (b) {
        ctx.save();
        ctx.strokeStyle = t.amber;
        ctx.fillStyle = t.isLight ? 'rgba(245, 158, 11, 0.10)' : 'rgba(245, 158, 11, 0.14)';
        ctx.lineWidth = 1.8;
        ctx.setLineDash([4, 3]);
        drawRoundRect(ctx, b.x - 6, b.y - 6, b.w + 12, b.h + 12, 6);
        ctx.fill();
        ctx.stroke();
        ctx.restore();
      }
    }

    // 4.55. Modifier-Key Live Clamp Hint (`Alt` = I(ref), `Shift+Alt` = P(ref)) & Direct Pot/Switch Canvas Controls
    this._benchActionHit = null;
    if (this.hoveredCompId != null && !this._dragDiff && !this._scrubbingValue) {
      const hComp = this._compById(this.hoveredCompId);
      const b = hComp ? this._compScreenBox(hComp) : null;
      if (hComp && b) {
        if (this.modKeys.alt) {
          const isPwr = this.modKeys.shift;
          const lbl = isPwr ? `P(${hComp.reference}) = V·I  [⇧⌥+Click]` : `I(${hComp.reference})  [⌥+Click]`;
          ctx.save();
          ctx.font = FONT_MONO_LG;
          const tw = Math.ceil(ctx.measureText(lbl).width + 14);
          const bx = Math.round(b.x + b.w * 0.5 - tw * 0.5);
          const by = Math.round(b.y - 26);
          ctx.fillStyle = t.hudGlass;
          ctx.strokeStyle = isPwr ? '#F472B6' : '#FB923C';
          ctx.lineWidth = 1.25;
          drawRoundRect(ctx, bx, by, tw, 20, 10);
          ctx.fill();
          ctx.stroke();
          ctx.fillStyle = isPwr ? '#F472B6' : '#FB923C';
          ctx.textAlign = 'center';
          ctx.textBaseline = 'middle';
          ctx.fillText(lbl, bx + tw * 0.5, by + 10.5);
          ctx.restore();
        } else {
          const refUp = (hComp.reference || '').toUpperCase();
          const libUp = (hComp.lib_id || '').toUpperCase();
          const isSw = refUp.startsWith('SW') || libUp.includes('SW_PUSH') || libUp.includes('SWITCH');
          const isPot = refUp.startsWith('RV') || libUp.includes('POT');
          if (isSw) {
            const st = this.componentStates.get(hComp.reference);
            const closed = !!(st && st.switch_closed);
            const lbl = closed ? 'CLOSED · Click to Open' : 'OPEN · Click to Close';
            ctx.save();
            ctx.font = FONT_MONO_STRONG;
            const tw = Math.ceil(ctx.measureText(lbl).width + 14);
            const bx = Math.round(b.x + b.w * 0.5 - tw * 0.5);
            const by = Math.round(b.y - 25);
            ctx.fillStyle = t.hudGlass;
            ctx.strokeStyle = closed ? t.accent : t.amber;
            ctx.lineWidth = 1.2;
            drawRoundRect(ctx, bx, by, tw, 19, 9.5);
            ctx.fill();
            ctx.stroke();
            ctx.fillStyle = closed ? t.accentText : t.amber;
            ctx.textAlign = 'center';
            ctx.textBaseline = 'middle';
            ctx.fillText(lbl, bx + tw * 0.5, by + 10);
            ctx.restore();
            this._benchActionHit = { kind: 'switch', comp: hComp, x: bx, y: by, w: tw, h: 19 };
          } else if (isPot || this._draggingPot?.comp.id === hComp.id) {
            const wVal = this._draggingPot?.comp.id === hComp.id ? this._draggingPot.curWiper : (this.cb.getPotWiper?.(hComp) ?? 0.5);
            const pct = Math.round(wVal * 100);
            const lbl = `◄ ${hComp.reference} ${pct}% ►`;
            ctx.save();
            ctx.font = FONT_MONO_STRONG;
            const tw = Math.ceil(ctx.measureText(lbl).width + 14);
            const bx = Math.round(b.x + b.w * 0.5 - tw * 0.5);
            const by = Math.round(b.y - 25);
            ctx.fillStyle = t.hudGlass;
            ctx.strokeStyle = t.accent;
            ctx.lineWidth = 1.2;
            drawRoundRect(ctx, bx, by, tw, 19, 9.5);
            ctx.fill();
            ctx.stroke();
            ctx.fillStyle = t.accentText;
            ctx.textAlign = 'center';
            ctx.textBaseline = 'middle';
            ctx.fillText(lbl, bx + tw * 0.5, by + 10);
            ctx.restore();
            this._benchActionHit = { kind: 'pot', comp: hComp, x: bx, y: by, w: tw, h: 19 };
          }
        }
      }
    }

    // 4.6. Hover Wire Floating `Vpp / Vrms / Avg` HUD Pill (unprobed wires!)
    if (
      this.hoveredNetName &&
      !this._dragDiff &&
      !this._scrubbingValue &&
      this._pointerScreen &&
      this.hoveredCompId == null
    ) {
      const st = this._lookupTraceStat(this.hoveredNetName);
      const dcV = this._lookupNetVoltage(this.hoveredNetName);
      if (st || dcV != null) {
        const isProbed = this.probedNets.has(this.hoveredNetName);
        const body = st
          ? `V(${this.hoveredNetName})  Vpp ${st.vpp_formatted} · RMS ${st.rms_formatted} · Avg ${st.avg_formatted}${isProbed ? '' : this.mode === 'probe' ? '  · click to probe' : '  · double-click to probe'}`
          : `V(${this.hoveredNetName})  ${formatEngShort(dcV, 'V')}${isProbed ? '' : this.mode === 'probe' ? '  · click to probe' : '  · double-click to probe'}`;
        ctx.save();
        ctx.font = FONT_MONO_STRONG;
        const pw = Math.ceil(ctx.measureText(body).width + 14);
        const px = Math.max(8, Math.min(this.width - pw - 8, Math.round(this._pointerScreen.sx + 14))) + 0.5;
        const py = Math.max(8, Math.min(this.height - 28, Math.round(this._pointerScreen.sy - 28))) + 0.5;
        ctx.fillStyle = t.hudGlass;
        ctx.strokeStyle = isProbed ? (this.traceColors.get(this.hoveredNetName) || t.rule) : t.accent;
        ctx.lineWidth = 1;
        drawRoundRect(ctx, px, py, pw, 22, 6);
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = t.ref;
        ctx.textAlign = 'left';
        ctx.textBaseline = 'middle';
        ctx.fillText(body, px + 7, py + 11.5);
        ctx.restore();
      }
    }

    // 4.8. Inline "Smoke & Stress" Callout Badges Directly on Stressed Components!
    this._stressBadgeRects = [];
    for (const badge of this.stressBadges || []) {
      const comp = this._compById(badge.compId);
      if (!comp || !this._onSheet(comp)) continue;
      const [bx1, by0] = this.worldToScreen(comp.bbox_max[0], comp.bbox_min[1]);
      const isErr = badge.severity === 'err';
      const accent = isErr ? t.crimson : t.amber;
      const text = `${isErr ? '!' : '▲'} ${badge.label}`;
      ctx.save();
      ctx.font = FONT_MONO_STRONG;
      const bw = Math.ceil(ctx.measureText(text).width + 14);
      const bh = 18;
      const rx = Math.round(bx1 - 4) + 0.5;
      const ry = Math.round(by0 - 17) + 0.5;
      ctx.fillStyle = isErr ? 'rgba(244, 63, 94, 0.18)' : 'rgba(245, 158, 11, 0.18)';
      ctx.strokeStyle = accent;
      ctx.lineWidth = 1.25;
      drawRoundRect(ctx, rx, ry, bw, bh, 9);
      ctx.fill();
      ctx.stroke();
      ctx.fillStyle = accent;
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(text, rx + 7, ry + bh * 0.5 + 0.5);
      ctx.restore();
      this._stressBadgeRects.push({ badge, x: rx, y: ry, w: bw, h: bh });
    }

    for (const box of this.view.symbols) this._drawSheetReadings(ctx, t, box);

    // 4.9. Non-Destructive Virtual Bench Stimulus Badges on Nodes (FG / LOAD / FAULT)
    this._stimBadgeRects = [];
    for (const stim of this.virtualStimuli || []) {
      const anchor = this._netAnchorScreen(stim.net_name);
      if (!anchor) continue;
      const [sx, sy] = anchor;
      const isFault = stim.element?.kind === 'node_fault_switch';
      const accent = isFault ? t.crimson : stim.element?.kind === 'dynamic_step_load' ? t.amber : t.info;
      const txt = stim.label;
      ctx.save();
      ctx.font = FONT_MONO_STRONG;
      const bw = Math.ceil(ctx.measureText(txt).width + 12);
      const bh = 16;
      const rx = Math.round(sx + 10) + 0.5;
      const ry = Math.round(sy - 26) + 0.5;
      ctx.fillStyle = t.surface;
      ctx.strokeStyle = accent;
      ctx.lineWidth = 1.2;
      ctx.fillRect(rx, ry, bw, bh);
      ctx.strokeRect(rx, ry, bw, bh);
      ctx.fillStyle = accent;
      ctx.textAlign = 'left';
      ctx.textBaseline = 'middle';
      ctx.fillText(txt, rx + 6, ry + bh * 0.5 + 0.5);
      ctx.restore();
      this._stimBadgeRects.push({ stim, x: rx, y: ry, w: bw, h: bh });
    }

    // 5. Magnetic Probe Reticle + Click Confirmation Ring
    if (this.mode === 'probe' && this._probeSnapPt) {
      const { sx, sy } = this._probeSnapPt;
      ctx.save();
      ctx.strokeStyle = t.accent;
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      ctx.arc(sx, sy, 8, 0, Math.PI * 2);
      ctx.stroke();
      ctx.fillStyle = t.accent;
      ctx.beginPath();
      ctx.arc(sx, sy, 2.5, 0, Math.PI * 2);
      ctx.fill();
      ctx.restore();
    }
    if (this._clickPulse) {
      const { sx, sy, color, t: p } = this._clickPulse;
      const ease = 1 - Math.pow(1 - p, 3);
      ctx.save();
      ctx.strokeStyle = color || t.accent;
      ctx.lineWidth = 1.6;
      ctx.globalAlpha = Math.max(0, 1 - ease);
      ctx.beginPath();
      ctx.arc(sx, sy, 5 + ease * 16, 0, Math.PI * 2);
      ctx.stroke();
      ctx.restore();
    }

    // 5.5. Context-Aware File Drop Target Highlights (.hex/.elf on MCUs, .lib on semiconductors)
    if (this._fileDropTarget && Array.isArray(this._fileDropTarget.compIds)) {
      for (const cid of this._fileDropTarget.compIds) {
        const comp = this._compById(cid);
        if (!comp) continue;
        const b = this._compScreenBox(comp);
        if (!b) continue;
        ctx.save();
        ctx.fillStyle = t.isLight ? 'rgba(16, 232, 138, 0.14)' : 'rgba(16, 232, 138, 0.18)';
        ctx.strokeStyle = t.accent;
        ctx.lineWidth = 2;
        ctx.setLineDash([5, 3]);
        drawRoundRect(ctx, b.x - 8, b.y - 8, b.w + 16, b.h + 16, 8);
        ctx.fill();
        ctx.stroke();
        ctx.setLineDash([]);
        const lbl = this._fileDropTarget.label || `Drop onto ${comp.reference}`;
        ctx.font = FONT_UI_LG;
        const tw = ctx.measureText(lbl).width + 16;
        const tx = Math.round(b.x + b.w * 0.5 - tw * 0.5);
        const ty = Math.round(b.y - 30);
        ctx.fillStyle = t.accent;
        drawRoundRect(ctx, tx, ty, tw, 20, 10);
        ctx.fill();
        ctx.fillStyle = '#071510';
        ctx.textAlign = 'center';
        ctx.textBaseline = 'middle';
        ctx.fillText(lbl, tx + tw * 0.5, ty + 10.5);
        ctx.restore();
      }
    }

    // 6. Net tags: name, plus the voltage for probed nets (or every net while Bias is on)
    const spotNets = this.spotlightCompId != null ? this._spotlightNetSet() : null;
    const ox = this.width / 2 - this.cam.x * this.cam.scale;
    const oy = this.height / 2 - this.cam.y * this.cam.scale;
    ctx.save();
    ctx.font = FONT_MONO_BODY;
    ctx.textAlign = 'left';
    ctx.textBaseline = 'middle';
    for (const tag of this._netTags || []) {
      const r = tag.spot.rects[0];
      const grown = this.cam.scale - tag.scale; // stays with its wire while the picture is being stretched
      const x = Math.round(r.x + tag.wx * grown + ox) + 0.5;
      const y = Math.round(r.y + tag.wy * grown + oy) + 0.5;
      if (x > this.width || y > this.height || x + r.w < 0 || y + r.h < 0) continue;
      const v = tag.showVolts ? this._lookupNetVoltage(tag.name) : null;
      const volts = v != null ? formatEngShort(v, 'V') : '';
      const color = this.traceColors.get(tag.name);
      const active = tag.isProbed || this.hoveredNetName === tag.name || this.selectedNetName === tag.name;
      const voltsW = volts ? textWidth(ctx, FONT_MONO_BODY, volts) + 7 : 0;
      const w = tag.nameW + 10 + voltsW;
      const { vertical, flush, flag } = tag.spot;
      const long = vertical ? r.h : r.w;
      const thick = vertical ? r.w : r.h;
      ctx.save();
      ctx.globalAlpha = !spotNets || spotNets.has(tag.name) ? 1 : this.dimAlpha;
      // From here on the text runs along x, whichever way the label points.
      if (vertical) { ctx.translate(x, y + r.h); ctx.rotate(-Math.PI / 2); } else ctx.translate(x, y);
      const from = flush ? long - w : 0; // reaching left or down, it ends at its wire
      ctx.fillStyle = t.bg;
      drawRoundRect(ctx, from, 0, w, thick, 4);
      ctx.fill();
      if (active || flag) {
        ctx.strokeStyle = active ? color || t.select : t.line2 || t.ink3;
        ctx.lineWidth = 1;
        ctx.stroke();
      }
      ctx.font = FONT_MONO_BODY;
      // The name stays by its wire; the voltage goes on the far side.
      const nameX = from + 5 + (from ? voltsW : 0);
      ctx.fillStyle = color || t.ink2;
      ctx.fillText(tag.text, nameX, thick / 2);
      if (volts) {
        ctx.fillStyle = t.ref;
        ctx.fillText(volts, from ? from + 5 : from + 12 + tag.nameW, thick / 2);
      }
      ctx.restore();
    }
    ctx.restore();

    // 7. Draggable, Collapsible Pinned Telemetry Cards with Crisp Leader Lines (`<= 6` parts)
    this._cardHitRects = [];
    const occupiedCards = [];
    for (const cid of this.pinnedCallouts) {
      const comp = this._compById(cid);
      if (!comp || !this._onSheet(comp)) continue;
      const st = this.componentStates.get(comp.reference);
      if (!st) continue;
      const [cx, cy] = this.worldToScreen(comp.x, comp.y);
      const [bx0, by0] = this.worldToScreen(comp.bbox_min[0], comp.bbox_min[1]);
      const [bx1, by1] = this.worldToScreen(comp.bbox_max[0], comp.bbox_max[1]);

      let cState = this.pinnedCardState.get(cid);
      if (!cState) {
        // Collision-free candidate placement: above, right, left, below
        const cands = [
          { dx: 0, dy: -66 },
          { dx: Math.round((bx1 - cx) + 86), dy: -16 },
          { dx: Math.round((bx0 - cx) - 86), dy: -16 },
          { dx: 0, dy: Math.round((by1 - cy) + 52) },
        ];
        let pick = cands[0];
        for (const cand of cands) {
          const rx = cx + cand.dx - 74;
          const ry = cy + cand.dy - 26;
          const hit = occupiedCards.some((o) => !(rx + 148 < o.x || rx > o.x + o.w || ry + 54 < o.y || ry > o.y + o.h));
          if (!hit && rx > 8 && rx + 148 < this.width - 66 && ry > 8 && ry + 54 < this.height - 8) {
            pick = cand;
            break;
          }
        }
        cState = { dx: pick.dx, dy: pick.dy, folded: false };
        this.pinnedCardState.set(cid, cState);
      }

      const folded = !!cState.folded;
      const title = `${comp.reference} · ${st.state_tag}`;
      const rowV = `V  ${formatEngShort(st.v_across, 'V')}`;
      const rowI = `I  ${formatEngShort(st.i_amps, 'A')}`;
      const rowP = `P  ${formatEngShort(st.power_w, 'W')}`;
      const brief = `${formatEngShort(st.v_across, 'V')} · ${formatEngShort(st.i_amps, 'A')}`;

      ctx.save();
      ctx.font = FONT_MONO_STRONG;
      const minW = folded
        ? Math.ceil(ctx.measureText(`${title}  ${brief}`).width + 44)
        : Math.ceil(Math.max(ctx.measureText(title).width + 40, ctx.measureText(rowV).width + 20, ctx.measureText(rowI).width + 20, ctx.measureText(rowP).width + 20, 128));
      const boxW = Math.max(118, minW);
      const headerH = 19;
      const boxH = folded ? headerH : headerH + 42;
      const cardX = Math.max(6, Math.min(this.width - boxW - 6, Math.round(cx + cState.dx - boxW * 0.5))) + 0.5;
      const cardY = Math.max(6, Math.min(this.height - boxH - 6, Math.round(cy + cState.dy - boxH * 0.5))) + 0.5;

      // Crisp leader line from nearest card edge to component anchor
      const anchorX = Math.max(cardX, Math.min(cardX + boxW, cx));
      const anchorY = Math.max(cardY, Math.min(cardY + boxH, cy));
      ctx.strokeStyle = t.accent;
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(anchorX, anchorY);
      ctx.lineTo(cx, cy);
      ctx.stroke();
      ctx.fillStyle = t.accent;
      ctx.beginPath();
      ctx.arc(cx, cy, 2.2, 0, Math.PI * 2);
      ctx.fill();

      // Card body & header
      ctx.fillStyle = t.surface;
      ctx.strokeStyle = t.rule;
      ctx.lineWidth = 1;
      ctx.fillRect(cardX, cardY, boxW, boxH);
      ctx.strokeRect(cardX, cardY, boxW, boxH);
      ctx.fillStyle = t.isLight ? '#EFEFEF' : '#1E1E1E';
      ctx.fillRect(cardX + 0.5, cardY + 0.5, boxW - 1, headerH - 1);
      ctx.fillStyle = t.accent;
      ctx.fillRect(cardX, cardY, 2.5, headerH);

      ctx.textAlign = 'left';
      ctx.fillStyle = t.ref;
      ctx.fillText(folded ? `${title} ${brief}` : title, cardX + 7, cardY + 13);

      // Fold (−/+) & Unpin (×) buttons in top-right of card header
      const closeBtn = { x: cardX + boxW - 16, y: cardY + 2, w: 14, h: 15 };
      const foldBtn = { x: cardX + boxW - 31, y: cardY + 2, w: 14, h: 15 };
      ctx.fillStyle = t.ink3;
      ctx.textAlign = 'center';
      ctx.fillText(folded ? '+' : '−', foldBtn.x + 7, foldBtn.y + 10.5);
      ctx.fillText('×', closeBtn.x + 7, closeBtn.y + 10.5);

      if (!folded) {
        ctx.textAlign = 'left';
        ctx.fillStyle = t.accentText;
        ctx.fillText(rowV, cardX + 8, cardY + headerH + 12);
        ctx.fillStyle = t.ink2;
        ctx.fillText(rowI, cardX + 8, cardY + headerH + 25);
        ctx.fillStyle = t.ink3;
        ctx.fillText(rowP, cardX + 8, cardY + headerH + 38);
      }
      ctx.restore();

      const hit = { cid, x: cardX, y: cardY, w: boxW, h: boxH, headerH, foldBtn, closeBtn };
      this._cardHitRects.push(hit);
      occupiedCards.push(hit);
    }

    // 7.5. Real Live LED Glow (proportional to libngspice forward current!) & Interactive Switch State Badges
    for (const comp of this.view.components || []) {
      if (comp.reference.startsWith('#')) continue;
      const st = this.componentStates.get(comp.reference);
      if (!st) continue;
      if (st.led_brightness != null && st.led_brightness > 0.02) {
        const [sx, sy] = this.worldToScreen(comp.x, comp.y);
        const valUp = String(comp.value || '').toUpperCase();
        const rgb = valUp.includes('RED')
          ? '239, 68, 68'
          : valUp.includes('BLUE')
          ? '56, 189, 248'
          : valUp.includes('AMBER') || valUp.includes('YELLOW')
          ? '245, 158, 11'
          : '0, 230, 118';
        const r = Math.max(14, 7.5 * this.cam.scale);
        const b = Math.min(1, st.led_brightness);
        ctx.save();
        const grad = ctx.createRadialGradient(sx, sy, 1, sx, sy, r);
        grad.addColorStop(0, `rgba(${rgb}, ${(0.72 * b).toFixed(3)})`);
        grad.addColorStop(0.45, `rgba(${rgb}, ${(0.32 * b).toFixed(3)})`);
        grad.addColorStop(1, `rgba(${rgb}, 0)`);
        ctx.fillStyle = grad;
        ctx.beginPath();
        ctx.arc(sx, sy, r, 0, Math.PI * 2);
        ctx.fill();
        ctx.restore();
      }
      if (st.switch_closed != null) {
        const [sx, sy] = this.worldToScreen(comp.x, comp.y);
        const closed = !!st.switch_closed;
        ctx.save();
        ctx.font = FONT_MONO_STRONG;
        ctx.textAlign = 'center';
        const tag = closed ? 'CLOSED' : 'OPEN';
        const bw = closed ? 40 : 32;
        ctx.fillStyle = closed ? t.accent : t.surface;
        ctx.strokeStyle = closed ? t.accent : t.rule;
        ctx.lineWidth = 1;
        ctx.fillRect(Math.round(sx - bw * 0.5) + 0.5, Math.round(sy + 9) + 0.5, bw, 13);
        ctx.strokeRect(Math.round(sx - bw * 0.5) + 0.5, Math.round(sy + 9) + 0.5, bw, 13);
        ctx.fillStyle = closed ? '#0D0D0D' : t.ink3;
        ctx.fillText(tag, sx, sy + 18.5);
        ctx.restore();
      }
    }

    // 8. Non-Destructive Bypass Overlays (`⌘⇧D`: `OPEN` cutout & `SHORT` jumper arc)
    for (const [cid, fault] of this.faults.entries()) {
      const c = this._compById(cid);
      if (!c || !this._onSheet(c)) continue;
      const [sx, sy] = this.worldToScreen(c.x, c.y);
      const st = this.componentStates.get(c.reference);
      ctx.save();
      if (fault === 'SHORT' && st && st.pin_pos && st.pin_neg) {
        const [x0, y0] = this.worldToScreen(st.pin_pos[0], st.pin_pos[1]);
        const [x1, y1] = this.worldToScreen(st.pin_neg[0], st.pin_neg[1]);
        const mx = (x0 + x1) * 0.5;
        const my = (y0 + y1) * 0.5;
        const dx = x1 - x0;
        const dy = y1 - y0;
        const len = Math.max(12, Math.hypot(dx, dy));
        const bow = Math.min(24, len * 0.36);
        ctx.strokeStyle = t.crimson;
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.moveTo(x0, y0);
        ctx.quadraticCurveTo(mx + (-dy / len) * bow, my + (dx / len) * bow, x1, y1);
        ctx.stroke();
      } else if (fault === 'OPEN') {
        ctx.strokeStyle = t.amber;
        ctx.lineWidth = 2;
        ctx.beginPath();
        ctx.moveTo(sx - 9, sy - 7);
        ctx.lineTo(sx - 2, sy + 7);
        ctx.moveTo(sx + 2, sy - 7);
        ctx.lineTo(sx + 9, sy + 7);
        ctx.stroke();
      }
      ctx.fillStyle = fault === 'OPEN' ? t.amber : t.crimson;
      ctx.fillRect(Math.round(sx - 22), Math.round(sy - 9), 44, 16);
      ctx.fillStyle = '#0D0D0D';
      ctx.font = FONT_MONO_STRONG;
      ctx.textAlign = 'center';
      ctx.fillText(fault, sx, sy + 2.5);
      ctx.restore();
    }

    // 9. Slim Click-Through Voltage Color Scale Legend (bottom-right, live hover marker!)
    if (this.showVoltageLegend && !this.marks && this.biasMap && this.nodeVoltages.size > 0 && this.height >= 180) {
      this._renderVoltageLegend(ctx, t);
    }

    // 10. Interactive Sheet Minimap (auto on big sheets >= 16 parts, or toggled in View menu)
    const visibleComps = (this.view.components || []).filter((c) => !c.reference.startsWith('#'));
    const showMap = this.minimapMode === 'on' || (this.minimapMode === 'auto' && visibleComps.length >= 16 && !this._showsWholeSheet());
    if (showMap && this.width >= 360 && this.height >= 200) {
      this._renderMinimap(ctx, t);
    } else {
      this._minimapRect = null;
    }
  }

  /** Build & cache the KCL net-tree wire graph once per schematic (ZERO per-frame graph rebuild!). */
  _ensureKclGraphCache() {
    if (this._kclCacheDoc === this.view) return;
    this._kclCacheDoc = this.view;
    this._kclNetGraphs.clear();
    if (!this.doc) return;

    const netWires = new Map();
    for (const w of this.view.wires || []) {
      const net = this._netById(w.net);
      if (!net) continue;
      let list = netWires.get(net.name);
      if (!list) { list = []; netWires.set(net.name, list); }
      list.push(w);
    }

    const netPinCoords = new Map();
    for (const pin of this.view.pins || []) {
      const net = this._netById(pin.net);
      if (!net) continue;
      let list = netPinCoords.get(net.name);
      if (!list) { list = []; netPinCoords.set(net.name, list); }
      list.push([pin.x, pin.y]);
    }

    const ptKey = (x, y) => `${Math.round(x * 20)},${Math.round(y * 20)}`;
    const ptOnSegT = (px, py, x1, y1, x2, y2) => {
      const dx = x2 - x1, dy = y2 - y1;
      const l2 = dx * dx + dy * dy;
      if (l2 < 1e-8) return null;
      const u = ((px - x1) * dx + (py - y1) * dy) / l2;
      if (u <= 0.01 || u >= 0.99) return null;
      const cx = x1 + u * dx, cy = y1 + u * dy;
      return Math.hypot(px - cx, py - cy) < 0.35 ? u : null;
    };

    for (const [netName, wires] of netWires.entries()) {
      const splitPts = [];
      for (const w of wires) { splitPts.push([w.x1, w.y1], [w.x2, w.y2]); }
      const pCoords = netPinCoords.get(netName);
      if (pCoords) { for (const p of pCoords) splitPts.push(p); }

      const nodeIdx = new Map();
      const nodes = [];
      const getNode = (x, y) => {
        const k = ptKey(x, y);
        let id = nodeIdx.get(k);
        if (id == null) { id = nodes.length; nodeIdx.set(k, id); nodes.push({ x, y, adj: [] }); }
        return id;
      };
      const edges = [];
      for (const w of wires) {
        const ts = [0, 1];
        for (const [px, py] of splitPts) {
          const u = ptOnSegT(px, py, w.x1, w.y1, w.x2, w.y2);
          if (u != null) ts.push(u);
        }
        ts.sort((a, b) => a - b);
        for (let i = 0; i + 1 < ts.length; i++) {
          if (ts[i + 1] - ts[i] < 1e-4) continue;
          const ax = w.x1 + (w.x2 - w.x1) * ts[i];
          const ay = w.y1 + (w.y2 - w.y1) * ts[i];
          const bx = w.x1 + (w.x2 - w.x1) * ts[i + 1];
          const by = w.y1 + (w.y2 - w.y1) * ts[i + 1];
          const uId = getNode(ax, ay);
          const vId = getNode(bx, by);
          if (uId === vId) continue;
          const eIdx = edges.length;
          edges.push({ u: uId, v: vId, ax, ay, bx, by, amps: 0 });
          nodes[uId].adj.push({ to: vId, eIdx, dir: 1 });
          nodes[vId].adj.push({ to: uId, eIdx, dir: -1 });
        }
      }

      // Precompute spanning-tree DFS order once per net!
      const visited = new Uint8Array(nodes.length);
      const trees = [];
      for (let root = 0; root < nodes.length; root++) {
        if (visited[root]) continue;
        const order = [];
        const parentEdge = new Int32Array(nodes.length).fill(-1);
        const parentDir = new Int8Array(nodes.length);
        const stack = [root];
        visited[root] = 1;
        while (stack.length) {
          const u = stack.pop();
          order.push(u);
          for (const nb of nodes[u].adj) {
            if (!visited[nb.to]) {
              visited[nb.to] = 1;
              parentEdge[nb.to] = nb.eIdx;
              parentDir[nb.to] = nb.dir;
              stack.push(nb.to);
            }
          }
        }
        trees.push({ order, parentEdge, parentDir });
      }
      this._kclNetGraphs.set(netName, {
        nodes,
        edges,
        trees,
        injectBuf: new Float64Array(nodes.length),
        subBuf: new Float64Array(nodes.length),
      });
    }
  }

  /** True KCL Net-Tree Current Beads over cached spanning tree (`< 2%` animation CPU!). */
  _renderCurrentBeads(ctx, t) {
    this._ensureKclGraphCache();
    const drawSegBeads = (ax, ay, bx, by, amps) => {
      const absI = Math.abs(amps);
      if (absI < 1e-6) return;
      const [sx0, sy0, sx1, sy1] = amps >= 0 ? [ax, ay, bx, by] : [bx, by, ax, ay];
      const dx = sx1 - sx0;
      const dy = sy1 - sy0;
      const dist = Math.hypot(dx, dy);
      if (dist < 10) return;
      const ux = dx / dist;
      const uy = dy / dist;

      const lvl = Math.max(0, Math.min(1, (Math.log10(absI) + 6) / 6));
      const speedMult = 0.45 + lvl * 2.1;
      const spacing = 22;
      const beadLen = 2.4 + lvl * 6.8;
      const alpha = 0.55 + lvl * 0.45;
      const offset = ((this.flowPhase * speedMult * spacing) % spacing + spacing) % spacing;

      ctx.save();
      ctx.lineCap = 'round';
      for (let s = offset; s < dist - 2; s += spacing) {
        const s0 = Math.max(2, s - beadLen * 0.5);
        const s1 = Math.min(dist - 2, s + beadLen * 0.5);
        if (s1 < s0) continue;
        const p0x = sx0 + ux * s0;
        const p0y = sy0 + uy * s0;
        const p1x = sx0 + ux * s1;
        const p1y = sy0 + uy * s1;

        ctx.strokeStyle = t.bg;
        ctx.globalAlpha = 0.85 * alpha;
        ctx.lineWidth = 5.2;
        ctx.beginPath();
        ctx.moveTo(p0x, p0y);
        ctx.lineTo(p1x, p1y);
        ctx.stroke();

        ctx.strokeStyle = t.isLight ? '#047857' : '#FFE14D';
        ctx.globalAlpha = alpha;
        ctx.lineWidth = 2.8;
        ctx.beginPath();
        ctx.moveTo(p0x, p0y);
        ctx.lineTo(p1x, p1y);
        ctx.stroke();
      }
      ctx.restore();
    };

    const netPins = new Map();
    for (const st of this.componentStates.values()) {
      if (!st.pin_pos || !st.pin_neg || !Number.isFinite(st.i_amps) || Math.abs(st.i_amps) < 1e-7) continue;
      if (st.net_pos) {
        let list = netPins.get(st.net_pos);
        if (!list) { list = []; netPins.set(st.net_pos, list); }
        list.push({ x: st.pin_pos[0], y: st.pin_pos[1], iEnter: -st.i_amps });
      }
      if (st.net_neg) {
        let list = netPins.get(st.net_neg);
        if (!list) { list = []; netPins.set(st.net_neg, list); }
        list.push({ x: st.pin_neg[0], y: st.pin_neg[1], iEnter: st.i_amps });
      }
    }

    for (const [netName, graph] of this._kclNetGraphs.entries()) {
      if (!this.flowActive && !this.signalFlow && this.hoveredNetName && netName !== this.hoveredNetName) continue;
      const pins = netPins.get(netName);
      if (!pins || pins.length === 0) continue;

      const { nodes, edges, trees, injectBuf, subBuf } = graph;
      injectBuf.fill(0);
      subBuf.fill(0);
      for (let i = 0; i < edges.length; i++) edges[i].amps = 0;

      for (const p of pins) {
        let bestId = -1, bestD = 3.5;
        for (let i = 0; i < nodes.length; i++) {
          const d = Math.hypot(nodes[i].x - p.x, nodes[i].y - p.y);
          if (d < bestD) { bestD = d; bestId = i; }
        }
        if (bestId >= 0) injectBuf[bestId] += p.iEnter;
      }

      for (const { order, parentEdge, parentDir } of trees) {
        for (let i = order.length - 1; i >= 0; i--) {
          const u = order[i];
          subBuf[u] += injectBuf[u];
          const pe = parentEdge[u];
          if (pe >= 0) {
            edges[pe].amps = -parentDir[u] * subBuf[u];
            const e = edges[pe];
            const pNode = e.u === u ? e.v : e.u;
            subBuf[pNode] += subBuf[u];
          }
        }
      }

      for (let i = 0; i < edges.length; i++) {
        const e = edges[i];
        if (Math.abs(e.amps) < 1e-6) continue;
        const [x1, y1] = this.worldToScreen(e.ax, e.ay);
        const [x2, y2] = this.worldToScreen(e.bx, e.by);
        drawSegBeads(x1, y1, x2, y2, e.amps);
      }
    }
  }

  _renderVoltageLegend(ctx, t) {
    if (this.rightInset && this.width - this.rightInset < 700) return; // no room beside the inspector
    ctx.save();
    ctx.translate(-this.rightInset, 0);
    this._paintVoltageLegend(ctx, t);
    ctx.restore();
  }

  _paintVoltageLegend(ctx, t) {
    if (this.width < 320 || this.height < 180) return;
    let minV = 0, maxV = 0;
    for (const [k, v] of this.nodeVoltages.entries()) {
      if (k.endsWith('#branch') || !Number.isFinite(v)) continue;
      if (v < minV) minV = v;
      if (v > maxV) maxV = v;
    }
    const maxAbsV = Math.max(0.5, Math.abs(minV), Math.abs(maxV));
    const isBipolar = minV < -0.05 * maxAbsV;
    const scaleTop = isBipolar ? maxAbsV : maxAbsV;
    const scaleBot = isBipolar ? -maxAbsV : 0;

    const barW = 8;
    const barH = Math.min(132, Math.max(82, Math.floor(this.height * 0.32)));
    ctx.font = FONT_MONO;
    const topLabel = `+${formatEngShort(scaleTop, 'V')}`;
    const midLabel = isBipolar ? '0 V' : `+${formatEngShort(scaleTop * 0.5, 'V')}`;
    const boxW = Math.ceil(Math.max(ctx.measureText(topLabel).width, ctx.measureText(midLabel).width)) + barW + 21;
    const boxH = barH + 18;
    const bx = Math.round(this.width - boxW - 10) + 0.5;
    // Lift clear of the centred toolbar (about 380 px wide) whenever the two would meet.
    const bottomClear = bx - this.rightInset < this.width / 2 + 200 ? 64 : 14;
    const by = Math.round(this.height - boxH - bottomClear) + 0.5;
    const barX = bx + boxW - barW - 8;
    const barY = by + 9;

    ctx.save();
    ctx.fillStyle = t.hudGlass;
    ctx.strokeStyle = t.rule;
    ctx.lineWidth = 1;
    drawRoundRect(ctx, bx, by, boxW, boxH, 6);
    ctx.fill();
    ctx.stroke();

    // Smooth continuous CanvasGradient matching wire voltage mapping (zero blocky bands!)
    const ramp = voltageRamp(t, maxAbsV);
    const grad = ctx.createLinearGradient(0, barY, 0, barY + barH);
    if (isBipolar) {
      grad.addColorStop(0.0, ramp(maxAbsV));
      grad.addColorStop(0.25, ramp(maxAbsV * 0.45));
      grad.addColorStop(0.50, t.wireZero);
      grad.addColorStop(0.75, ramp(-maxAbsV * 0.45));
      grad.addColorStop(1.0, ramp(-maxAbsV));
    } else {
      grad.addColorStop(0.0, ramp(maxAbsV));
      grad.addColorStop(0.50, ramp(maxAbsV * 0.45));
      grad.addColorStop(0.85, ramp(maxAbsV * 0.12));
      grad.addColorStop(1.0, t.wireZero);
    }
    ctx.fillStyle = grad;
    ctx.fillRect(barX, barY, barW, barH);

    ctx.font = FONT_MONO;
    ctx.fillStyle = t.ink3;
    ctx.textAlign = 'right';
    ctx.fillText(topLabel, barX - 5, barY + 7);
    if (isBipolar) {
      ctx.fillText(midLabel, barX - 5, barY + barH * 0.5 + 3);
      ctx.fillText(`-${formatEngShort(maxAbsV, 'V')}`, barX - 5, barY + barH);
    } else {
      ctx.fillText(midLabel, barX - 5, barY + barH * 0.5 + 3);
      ctx.fillText('0 V', barX - 5, barY + barH);
    }

    if (this.hoveredNetName) {
      const hv = this._lookupNetVoltage(this.hoveredNetName);
      if (hv != null && Number.isFinite(hv)) {
        const frac = Math.max(0, Math.min(1, (scaleTop - hv) / Math.max(1e-9, scaleTop - scaleBot)));
        const my = Math.round(barY + frac * barH) + 0.5;
        ctx.fillStyle = t.ref;
        ctx.fillRect(barX - 3, my - 1, barW + 6, 2);
        const pill = formatEngShort(hv, 'V');
        const pw = Math.ceil(ctx.measureText(pill).width + 8);
        ctx.fillStyle = t.isLight ? '#FFFFFF' : '#202020';
        ctx.strokeStyle = t.accent;
        ctx.fillRect(bx - pw - 4, my - 7, pw, 14);
        ctx.strokeRect(bx - pw - 4, my - 7, pw, 14);
        ctx.fillStyle = t.ref;
        ctx.textAlign = 'center';
        ctx.fillText(pill, bx - pw * 0.5 - 4, my + 3);
      }
    }
    ctx.restore();
  }

  _showsWholeSheet() {
    const b = this._sheetBoundsWorld();
    const [x0, y0] = this.worldToScreen(b.minX, b.minY);
    const [x1, y1] = this.worldToScreen(b.maxX, b.maxY);
    return x0 >= -1 && y0 >= -1 && x1 <= this.width + 1 && y1 <= this.height + 1;
  }

  _renderMinimap(ctx, t) {
    const b = this._sheetBoundsWorld();
    const mw = 164;
    const mh = 102;
    const mx = 10.5;
    const my = Math.round(this.height - mh - 10) + 0.5;
    const spanX = Math.max(10, b.maxX - b.minX);
    const spanY = Math.max(10, b.maxY - b.minY);
    const sc = Math.min((mw - 12) / spanX, (mh - 12) / spanY);
    const ox = mx + (mw - spanX * sc) * 0.5 - b.minX * sc;
    const oy = my + (mh - spanY * sc) * 0.5 - b.minY * sc;
    this._minimapRect = { x: mx, y: my, w: mw, h: mh, ox, oy, sc };

    ctx.save();
    ctx.fillStyle = t.surface;
    ctx.strokeStyle = t.rule;
    ctx.lineWidth = 1;
    ctx.fillRect(mx, my, mw, mh);
    ctx.strokeRect(mx, my, mw, mh);

    ctx.strokeStyle = t.ink3;
    ctx.lineWidth = 0.8;
    ctx.beginPath();
    for (const w of this.view.wires || []) {
      ctx.moveTo(w.x1 * sc + ox, w.y1 * sc + oy);
      ctx.lineTo(w.x2 * sc + ox, w.y2 * sc + oy);
    }
    ctx.stroke();

    ctx.fillStyle = t.symbol;
    for (const c of this.view.components || []) {
      if (c.reference.startsWith('#')) continue;
      const x0 = c.bbox_min[0] * sc + ox;
      const y0 = c.bbox_min[1] * sc + oy;
      const cw = Math.max(2, (c.bbox_max[0] - c.bbox_min[0]) * sc);
      const ch = Math.max(2, (c.bbox_max[1] - c.bbox_min[1]) * sc);
      ctx.fillRect(x0, y0, cw, ch);
    }

    // Current viewport rectangle in emerald
    const [vw0, vh0] = this.screenToWorld(0, 0);
    const [vw1, vh1] = this.screenToWorld(this.width, this.height);
    const vx = Math.max(mx + 1, vw0 * sc + ox);
    const vy = Math.max(my + 1, vh0 * sc + oy);
    const vx2 = Math.min(mx + mw - 1, vw1 * sc + ox);
    const vy2 = Math.min(my + mh - 1, vh1 * sc + oy);
    ctx.strokeStyle = t.select;
    ctx.lineWidth = 1.2;
    ctx.strokeRect(vx, vy, Math.max(6, vx2 - vx), Math.max(6, vy2 - vy));
    ctx.restore();
  }

  _lookupTraceStat(netName) {
    if (this.traceStats.has(netName)) return this.traceStats.get(netName);
    const low = netName.toLowerCase();
    for (const [k, v] of this.traceStats.entries()) {
      if (k.toLowerCase() === low || k.toLowerCase() === `v(${low})`) return v;
    }
    return null;
  }

  _hitTestValueLabel(sx, sy) {
    for (let i = this._valueLabelRects.length - 1; i >= 0; i--) {
      const r = this._valueLabelRects[i];
      if (sx >= r.x && sx <= r.x + r.w && sy >= r.y && sy <= r.y + r.h) {
        return this._compById(r.cid);
      }
    }
    return null;
  }

  _lookupNetVoltage(netName) {
    const volts = this.nodeVoltages;
    if (volts.has(netName)) return volts.get(netName);
    const known = this._voltKeys.get(netName);
    if (known && (known.key != null ? volts.has(known.key) : known.size === volts.size)) return known.key != null ? volts.get(known.key) : null;
    const low = netName.toLowerCase();
    let key = null;
    for (const k of volts.keys()) {
      const kl = k.toLowerCase();
      if (kl === low || kl === `v(${low})`) { key = k; break; }
    }
    this._voltKeys.set(netName, { key, size: volts.size });
    return key != null ? volts.get(key) : null;
  }

  _hitTestComponent(wx, wy) {
    if (!this.doc) return null;
    for (const c of this.view.components) {
      if (c.reference.startsWith('#')) continue;
      if (
        wx >= c.bbox_min[0] - 2.2 &&
        wx <= c.bbox_max[0] + 2.2 &&
        wy >= c.bbox_min[1] - 2.2 &&
        wy <= c.bbox_max[1] + 2.2
      ) {
        return c;
      }
    }
    return null;
  }

  _closestWirePoint(sx, sy) {
    if (!this.doc) return null;
    let best = null;
    let bestDistPx = 14;
    for (const w of this.view.wires) {
      if (w.net == null) continue;
      const net = this._netById(w.net);
      if (!net || net.is_ground) continue;
      const [x1, y1] = this.worldToScreen(w.x1, w.y1);
      const [x2, y2] = this.worldToScreen(w.x2, w.y2);
      const dx = x2 - x1;
      const dy = y2 - y1;
      const len2 = dx * dx + dy * dy;
      const t = len2 < 1e-9 ? 0 : Math.max(0, Math.min(1, ((sx - x1) * dx + (sy - y1) * dy) / len2));
      const cx = x1 + t * dx;
      const cy = y1 + t * dy;
      const d = Math.hypot(sx - cx, sy - cy);
      if (d < bestDistPx) {
        bestDistPx = d;
        best = { sx: cx, sy: cy, netName: net.name };
      }
    }
    return best;
  }

  _hitTestNet(wx, wy) {
    if (!this.doc) return null;
    let best = null;
    let bestDist = 2.6;
    for (const w of this.view.wires) {
      const d = pointSegDist(wx, wy, w.x1, w.y1, w.x2, w.y2);
      if (d < bestDist && w.net != null) {
        const net = this._netById(w.net);
        if (net && !net.is_ground) {
          bestDist = d;
          best = net.name;
        }
      }
    }
    return best;
  }

  setModifierKeys({ alt, shift }) {
    const a = !!alt, s = !!shift;
    if (a === this.modKeys.alt && s === this.modKeys.shift) return;
    this.modKeys = { alt: a, shift: s };
    if (this.hoveredCompId != null) this.renderOverlay();
  }

  /** `isBlankPress`: the press landed on empty canvas, so releasing without moving clears the selection. */
  _beginPan(e, isBlankPress = false) {
    const rect = this.staticCanvas.getBoundingClientRect();
    this._draggingPan = true;
    this._spaceUsed = this._spaceUsed || this.spaceHeld;
    this._panStart = {
      x: e.clientX, y: e.clientY, sx: e.clientX - rect.left, sy: e.clientY - rect.top,
      cam: { ...this.cam }, isBlankPress, moved: false,
    };
    this.staticCanvas.style.cursor = 'grabbing';
    this.staticCanvas.setPointerCapture(e.pointerId);
  }

  /** Abandon the drag in progress and put everything back as it was. Returns false if nothing was dragging. */
  cancelDrag() {
    const scrub = this._scrubbingValue;
    const pot = this._draggingPot;
    const card = this._draggingCard;
    const pan = this._panStart;
    const external = this._dragDiff?.external || this._compDownPending?.activeExternal;
    const active = !!(scrub || pot || card || pan || this._dragDiff || this._compDownPending || this._wireDownPending || this._draggingMinimap);
    if (!active) return false;
    this._scrubbingValue = null;
    this._draggingPot = null;
    this._draggingCard = null;
    this._dragDiff = null;
    this._compDownPending = null;
    this._wireDownPending = null;
    this._draggingMinimap = false;
    this._draggingPan = false;
    this._panStart = null;
    if (scrub?.moved) this.cb.onScrubCancel?.(scrub.comp);
    if (pot) this.cb.onDragPotWiper?.(pot.comp, pot.startWiper, true);
    if (card) Object.assign(this.pinnedCardState.get(card.cid) || {}, { dx: card.origDx, dy: card.origDy });
    if (external) this.cb.onExternalDragCancel?.();
    if (pan?.moved) this._panTo(pan.cam.x, pan.cam.y);
    this.staticCanvas.style.cursor = this.spaceHeld ? 'grab' : 'default';
    this.renderOverlay();
    return true;
  }

  /** Highlight one net. Selecting never changes probes. */
  selectNet(netName) {
    if (this.selectedNetName === netName) return;
    this.selectedNetName = netName;
    this.cb.onSelectNet?.(netName);
    this.renderOverlay();
  }

  setSpaceHeld(held) {
    this.spaceHeld = held;
    if (held) this._spaceUsed = false;
    if (!this._draggingPan) this.staticCanvas.style.cursor = held ? 'grab' : 'default';
  }

  /** Move the view immediately (drag or two-finger pan), ending any glide in progress. */
  _panTo(x, y) {
    this.cam = { x, y, scale: this.cam.scale };
    this.targetCam = { ...this.cam };
    this._selBox = this._targetSelBox();
    this._drawSoon();
  }

  /** Zoom by `factor`, keeping the point at (sx, sy) under the cursor. Defaults to the viewport centre. */
  zoomBy(factor, sx = this.width / 2, sy = this.height / 2) {
    const anchor = zoomAnchor(this.cam, sx, sy, this.width, this.height);
    this.targetCam = cameraAtAnchor(anchor, clampScale(this.targetCam.scale * factor), this.width, this.height);
    this._zoomAnchor = { ...anchor, target: this.targetCam };
    this._ensureAnim();
  }

  setTrackpadPanMode(enabled) {
    this.trackpadPanMode = !!enabled;
  }

  setExternalHighlight(hl) {
    const next = hl && (hl.netName || hl.compId != null) ? hl : null;
    if (
      (next == null && this.externalHighlight == null) ||
      (next && this.externalHighlight && next.netName === this.externalHighlight.netName && next.compId === this.externalHighlight.compId)
    ) return;
    this.externalHighlight = next;
    this.renderOverlay();
  }

  setFileDropTarget(target) {
    this._fileDropTarget = target || null;
    this.renderOverlay();
  }

  _bindEvents() {
    const cv = this.staticCanvas;
    cv.addEventListener('pointerdown', (e) => {
      if (e.button === 2) return; // handled by contextmenu
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;

      if (e.button === 1 || this.spaceHeld) {
        this._beginPan(e);
        return;
      }

      // 0.2. Direct On-Canvas Interactive Switch Toggle or Potentiometer Drag Pill!
      const ba = this._benchActionHit;
      if (ba && sx >= ba.x - 4 && sx <= ba.x + ba.w + 4 && sy >= ba.y - 4 && sy <= ba.y + ba.h + 4) {
        if (ba.kind === 'switch') {
          this.cb.onToggleSwitchCanvas?.(ba.comp);
          this._triggerProbePulse(sx, sy, this._tokens().accent);
          return;
        }
        if (ba.kind === 'pot') {
          const curW = this.cb.getPotWiper?.(ba.comp) ?? 0.5;
          this._draggingPot = { comp: ba.comp, startX: sx, startWiper: curW, curWiper: curW };
          cv.setPointerCapture(e.pointerId);
          return;
        }
      }

      // 0. Hit-test clickable inline "Smoke & Stress" badges -> jump Scope to peak violation!
      for (let i = this._stressBadgeRects.length - 1; i >= 0; i--) {
        const h = this._stressBadgeRects[i];
        if (sx >= h.x && sx <= h.x + h.w && sy >= h.y && sy <= h.y + h.h) {
          this.cb.onClickStressBadge?.(h.badge);
          return;
        }
      }

      // 0.5. Hit-test Virtual Bench Stimulus node badges -> open stimulus manager
      for (let i = this._stimBadgeRects.length - 1; i >= 0; i--) {
        const h = this._stimBadgeRects[i];
        if (sx >= h.x && sx <= h.x + h.w && sy >= h.y && sy <= h.y + h.h) {
          this.cb.onClickStimulusBadge?.(h.stim, e.clientX, e.clientY);
          return;
        }
      }

      // 0.8. Hit-test passive R/C/L Value Label for inline horizontal E24/E96 scrubbing
      if (!e.altKey && !e.shiftKey && this.mode === 'select') {
        const valComp = this._hitTestValueLabel(sx, sy);
        if (valComp) {
          this.selectedCompId = valComp.id;
          this._scrubbingValue = { comp: valComp, startX: sx, lastStepX: sx, moved: false };
          this.cb.onScrubBegin?.(valComp);
          cv.setPointerCapture(e.pointerId);
          this.renderOverlay();
          return;
        }
      }

      // 1. Hit-test draggable / foldable / unpinnable pinned telemetry cards first
      for (let i = this._cardHitRects.length - 1; i >= 0; i--) {
        const h = this._cardHitRects[i];
        if (sx >= h.x && sx <= h.x + h.w && sy >= h.y && sy <= h.y + h.h) {
          if (sx >= h.closeBtn.x && sx <= h.closeBtn.x + h.closeBtn.w && sy >= h.closeBtn.y && sy <= h.closeBtn.y + h.closeBtn.h) {
            this.pinnedCallouts.delete(h.cid);
            this.pinnedCardState.delete(h.cid);
            this.renderOverlay();
            this.cb.onUnpinCard?.(h.cid);
            return;
          }
          if (sx >= h.foldBtn.x && sx <= h.foldBtn.x + h.foldBtn.w && sy >= h.foldBtn.y && sy <= h.foldBtn.y + h.foldBtn.h) {
            const cs = this.pinnedCardState.get(h.cid);
            if (cs) cs.folded = !cs.folded;
            this.renderOverlay();
            return;
          }
          const cs = this.pinnedCardState.get(h.cid) || { dx: 0, dy: -66, folded: false };
          this._draggingCard = { cid: h.cid, startX: sx, startY: sy, origDx: cs.dx, origDy: cs.dy };
          cv.setPointerCapture(e.pointerId);
          return;
        }
      }

      // 2. Hit-test interactive Sheet Minimap
      const mm = this._minimapRect;
      if (mm && sx >= mm.x && sx <= mm.x + mm.w && sy >= mm.y && sy <= mm.y + mm.h) {
        this._draggingMinimap = true;
        this._panTo((sx - mm.ox) / mm.sc, (sy - mm.oy) / mm.sc);
        cv.setPointerCapture(e.pointerId);
        return;
      }

      const [wx, wy] = this.screenToWorld(sx, sy);

      // Alt+Shift+click on a part is the power clamp, handled below.
      if (e.shiftKey && !e.altKey) {
        this._beginPan(e);
        return;
      }

      const comp = this._hitTestComponent(wx, wy);
      const onSheetBox = !comp && this._hitTestSheet(wx, wy);
      const snap = onSheetBox ? null : this._closestWirePoint(sx, sy);
      const netName = onSheetBox ? null : (snap ? snap.netName : this._hitTestNet(wx, wy));

      // Alt+Click component -> live Current Clamp I(R1); Shift+Alt+Click -> Power Clamp P(Q1)=V·I!
      if (comp && e.altKey) {
        if (e.shiftKey) {
          this.cb.onAttachPowerClamp?.(comp);
        } else {
          this.cb.onAttachCurrentClamp?.(comp);
        }
        this._triggerProbePulse(sx, sy, '#FB923C');
        return;
      }

      if (this.mode === 'probe' && netName) {
        const pt = snap || { sx, sy };
        this._wireDownPending = { netName, sx: pt.sx, sy: pt.sy, pointerId: e.pointerId };
        cv.setPointerCapture(e.pointerId);
        return;
      }
      if (comp) {
        this.selectedNetName = null;
        this.selectedCompId = comp.id;
        this._ensureAnim();
        this.cb.onSelectComponent(comp, sx, sy);
        this._compDownPending = { comp, sx, sy, activeExternal: false };
        cv.setPointerCapture(e.pointerId);
      } else if (netName) {
        const pt = snap || { sx, sy };
        this._wireDownPending = { netName, sx: pt.sx, sy: pt.sy, pointerId: e.pointerId };
        cv.setPointerCapture(e.pointerId);
      } else {
        this._beginPan(e, true); // deselects on release, and only if this stays a click
      }
    });

    cv.addEventListener('pointermove', (e) => {
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      this._pointerScreen = { sx, sy };

      if (this._scrubbingValue) {
        const dx = sx - this._scrubbingValue.lastStepX;
        if (Math.abs(sx - this._scrubbingValue.startX) > 4) this._scrubbingValue.moved = true;
        const pxPerStep = 14;
        if (Math.abs(dx) >= pxPerStep) {
          const steps = Math.trunc(dx / pxPerStep);
          this._scrubbingValue.lastStepX += steps * pxPerStep;
          this.cb.onScrubValueStep?.(this._scrubbingValue.comp, steps, e.shiftKey ? 'E96' : 'E24');
        }
        cv.style.cursor = 'ew-resize';
        this._overlaySoon();
        return;
      }

      if (this._draggingPot) {
        const nextW = Math.max(0.01, Math.min(0.99, this._draggingPot.startWiper + (sx - this._draggingPot.startX) / 110));
        this._draggingPot.curWiper = nextW;
        this.cb.onDragPotWiper?.(this._draggingPot.comp, nextW);
        cv.style.cursor = 'ew-resize';
        this._overlaySoon();
        return;
      }

      if (this._compDownPending) {
        const cd = this._compDownPending;
        const outOfCanvas = sx < 0 || sy < 0 || sx > this.width || sy > this.height;
        if (!cd.activeExternal && (outOfCanvas || (e.shiftKey && Math.hypot(sx - cd.sx, sy - cd.sy) > 12))) {
          cd.activeExternal = true;
        }
        if (cd.activeExternal) {
          this.cb.onExternalDragMove?.({ kind: 'comp', comp: cd.comp, clientX: e.clientX, clientY: e.clientY });
          return;
        }
      }

      if (this._wireDownPending) {
        const d = Math.hypot(sx - this._wireDownPending.sx, sy - this._wireDownPending.sy);
        if (d > 10) {
          this._dragDiff = {
            netA: this._wireDownPending.netName,
            startSx: this._wireDownPending.sx,
            startSy: this._wireDownPending.sy,
            curSx: sx,
            curSy: sy,
            targetNet: null,
            external: false,
          };
          this._wireDownPending = null;
        }
      }
      if (this._dragDiff) {
        const outOfCanvas = sx < 0 || sy < 0 || sx > this.width || sy > this.height;
        if (outOfCanvas) {
          this._dragDiff.external = true;
          this.cb.onExternalDragMove?.({ kind: 'net', netName: this._dragDiff.netA, clientX: e.clientX, clientY: e.clientY });
          this._overlaySoon();
          return;
        }
        if (this._dragDiff.external) {
          this._dragDiff.external = false;
          this.cb.onExternalDragCancel?.();
        }
        const [wxD, wyD] = this.screenToWorld(sx, sy);
        const snapB = this._closestWirePoint(sx, sy);
        const netB = snapB ? snapB.netName : this._hitTestNet(wxD, wyD);
        this._dragDiff.curSx = snapB ? snapB.sx : sx;
        this._dragDiff.curSy = snapB ? snapB.sy : sy;
        this._dragDiff.targetNet = netB && netB !== this._dragDiff.netA ? netB : null;
        this._overlaySoon();
        return;
      }

      if (this._draggingCard) {
        const cs = this.pinnedCardState.get(this._draggingCard.cid);
        if (cs) {
          cs.dx = this._draggingCard.origDx + (sx - this._draggingCard.startX);
          cs.dy = this._draggingCard.origDy + (sy - this._draggingCard.startY);
          this._overlaySoon();
        }
        return;
      }
      if (this._draggingMinimap && this._minimapRect) {
        const mm = this._minimapRect;
        this._panTo((sx - mm.ox) / mm.sc, (sy - mm.oy) / mm.sc);
        return;
      }
      if (this._draggingPan && this._panStart) {
        const ps = this._panStart;
        const dx = e.clientX - ps.x;
        const dy = e.clientY - ps.y;
        if (!ps.moved && Math.hypot(dx, dy) < CLICK_SLOP_PX) return;
        ps.moved = true;
        this._panTo(ps.cam.x - dx / this.cam.scale, ps.cam.y - dy / this.cam.scale);
        return;
      }
      const [wx, wy] = this.screenToWorld(sx, sy);
      const valLabelComp = this._hitTestValueLabel(sx, sy);
      const nextValCid = valLabelComp ? valLabelComp.id : null;
      const comp = this._hitTestComponent(wx, wy);
      const snap = this._closestWirePoint(sx, sy);
      const sheet = comp ? null : this._hitTestSheet(wx, wy);
      const sheetChanged = sheet !== this.hoveredSheet;
      this.hoveredSheet = sheet;
      const netName = comp || sheet ? null : (snap ? snap.netName : this._hitTestNet(wx, wy));
      const nextCid = comp ? comp.id : null;
      const snapChanged =
        (snap == null) !== (this._probeSnapPt == null) ||
        (snap && this._probeSnapPt && Math.hypot(snap.sx - this._probeSnapPt.sx, snap.sy - this._probeSnapPt.sy) > 1.5);

      const onBadge = this._stressBadgeRects.some((h) => sx >= h.x && sx <= h.x + h.w && sy >= h.y && sy <= h.y + h.h)
        || this._stimBadgeRects.some((h) => sx >= h.x && sx <= h.x + h.w && sy >= h.y && sy <= h.y + h.h);
      cv.style.cursor = this.spaceHeld ? 'grab' : valLabelComp ? 'ew-resize' : this.mode === 'probe' ? 'crosshair' : (onBadge || comp || sheet || netName) ? 'pointer' : 'default';

      this.cb.onCursorMove?.(wx, wy, netName, netName ? this._lookupNetVoltage(netName) : null);

      const netChanged = netName !== this.hoveredNetName;
      if (nextCid !== this.hoveredCompId || sheetChanged || netChanged || snapChanged || nextValCid !== this.hoveredValueCompId) {
        this.hoveredCompId = nextCid;
        this.hoveredNetName = netName;
        this.hoveredValueCompId = nextValCid;
        this._probeSnapPt = this.mode === 'probe' ? snap : null;
        this._overlaySoon();
        this.cb.onHoverComponent(comp, sx, sy);
        if (netChanged) this.cb.onHoverNet?.(netName);
      } else if (netName && !this.probedNets.has(netName)) {
        // Keep floating Vpp/Vrms/Avg HUD pill smoothly tracking pointer along unprobed wire!
        this._overlaySoon();
      }
    });

    cv.addEventListener('pointerup', (e) => {
      if (this._draggingPot) {
        const dp = this._draggingPot;
        this._draggingPot = null;
        this.cb.onDragPotWiper?.(dp.comp, dp.curWiper, true);
        this.renderOverlay();
        return;
      }
      if (this._compDownPending) {
        const cd = this._compDownPending;
        this._compDownPending = null;
        if (cd.activeExternal) {
          this.cb.onExternalDragDrop?.({ kind: 'comp', comp: cd.comp, clientX: e.clientX, clientY: e.clientY });
          return;
        }
      }
      if (this._scrubbingValue) {
        const sc = this._scrubbingValue;
        this._scrubbingValue = null;
        if (!sc.moved) {
          this.cb.onSelectComponent(sc.comp, sc.startX, this._pointerScreen?.sy || 0);
        }
        this.renderOverlay();
        return;
      }
      if (this._dragDiff) {
        const d = this._dragDiff;
        this._dragDiff = null;
        if (d.external) {
          this.cb.onExternalDragDrop?.({ kind: 'net', netName: d.netA, clientX: e.clientX, clientY: e.clientY });
        } else if (d.targetNet && d.targetNet !== d.netA) {
          this._triggerProbePulse(d.curSx, d.curSy, this._tokens().info);
          this.cb.onCreateDiffProbe?.(d.netA, d.targetNet);
        }
        this.renderOverlay();
        return;
      }
      if (this._wireDownPending) {
        const w = this._wireDownPending;
        this._wireDownPending = null;
        if (this.mode === 'probe') {
          this._triggerProbePulse(w.sx, w.sy, this.traceColors.get(w.netName) || this._tokens().accent);
          this.cb.onToggleProbe(w.netName);
        } else {
          this.selectNet(w.netName);
        }
        return;
      }
      if (this._panStart?.isBlankPress && !this._panStart.moved) {
        if (this.spotlightCompId != null) this.clearSpotlight();
        this.selectNet(null);
        this.cb.onSelectComponent(null, this._panStart.sx, this._panStart.sy);
        const box = this._hitTestSheet(...this.screenToWorld(this._panStart.sx, this._panStart.sy));
        if (box) this.cb.onSelectSheet?.(box);
      }
      if (this._draggingPan) cv.style.cursor = this.spaceHeld ? 'grab' : 'default';
      this._draggingPan = false;
      this._panStart = null;
      this._draggingCard = null;
      this._draggingMinimap = false;
    });

    // The system can end a drag without a pointerup (app switch, gesture, unplugged mouse).
    cv.addEventListener('pointercancel', () => this.cancelDrag());
    cv.addEventListener('lostpointercapture', () => this.cancelDrag());

    cv.addEventListener('contextmenu', (e) => {
      e.preventDefault();
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const [wx, wy] = this.screenToWorld(sx, sy);
      const comp = this._hitTestComponent(wx, wy);
      const netName = comp ? null : this._hitTestNet(wx, wy);
      this.cb.onContextMenu?.(comp, netName, e.clientX, e.clientY);
    });

    cv.addEventListener('pointerleave', () => {
      this._pointerScreen = null;
      if (this.hoveredSheet) {
        this.hoveredSheet = null;
        this.renderOverlay();
      }
      if (this.hoveredCompId != null || this.hoveredNetName != null || this._probeSnapPt != null || this.hoveredValueCompId != null) {
        const hadNet = this.hoveredNetName != null;
        this.hoveredCompId = null;
        this.hoveredNetName = null;
        this.hoveredValueCompId = null;
        this._probeSnapPt = null;
        this.renderOverlay();
        this.cb.onHoverComponent(null, 0, 0);
        if (hadNet) this.cb.onHoverNet?.(null);
      }
      this.cb.onCursorMove?.(null, null, null, null);
    });

    cv.addEventListener('dblclick', (e) => {
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const [wx, wy] = this.screenToWorld(sx, sy);
      const comp = this._hitTestValueLabel(sx, sy) || this._hitTestComponent(wx, wy);
      if (comp) {
        const [cx, cy] = this.worldToScreen(comp.x, comp.y);
        this.cb.onDoubleClickComponent(comp, rect.left + cx, rect.top + cy);
        return;
      }
      const box = this._hitTestSheet(wx, wy);
      if (box) {
        this.cb.onOpenSheet?.(box.path);
        return;
      }
      const net = this.mode === 'select' ? this._closestWirePoint(sx, sy) : null;
      if (net) this.cb.onToggleProbe(net.netName);
    });

    cv.addEventListener('wheel', (e) => {
      e.preventDefault();
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const [wx, wy] = this.screenToWorld(sx, sy);

      // ⌥+scroll over a part or its value steps E24 (Shift = E96). Plain scroll never edits the circuit.
      if (e.altKey) {
        const comp = this._hitTestValueLabel(sx, sy) || this._hitTestComponent(wx, wy);
        if (comp) {
          const steps = this._valueWheelSteps(wheelPixels(e).dy || wheelPixels(e).dx);
          if (steps) this.cb.onScrubValueStep?.(comp, steps, e.shiftKey ? 'E96' : 'E24');
          return;
        }
      }

      if (this.trackpadPanMode && !e.ctrlKey && !e.metaKey) {
        const { dx, dy } = wheelPixels(e);
        this._panTo(this.cam.x + dx / this.cam.scale, this.cam.y + dy / this.cam.scale);
        return;
      }
      this.zoomBy(wheelZoomFactor(e), sx, sy);
    }, { passive: false });
  }
}

/** Colour for a net voltage: neutral at 0 V, blending towards one hue for positive and one for negative. */
function voltageRamp(t, maxAbsV) {
  const rgb = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
  const zero = rgb(t.wireZero);
  const ends = [rgb(t.voltNeg), rgb(t.voltPos)];
  return (v) => {
    const f = Math.sqrt(Math.min(1, Math.abs(v) / Math.max(0.5, maxAbsV))); // sqrt: small rails stay distinguishable
    const end = ends[v > 0 ? 1 : 0];
    return `rgb(${zero.map((z, i) => Math.round(z + (end[i] - z) * f)).join()})`;
  };
}

function isPowerPart(comp) {
  const lib = String(comp.lib_id || '').toUpperCase();
  return comp.reference.startsWith('#') || lib.startsWith('POWER:') || lib === 'SIMULATION_SPICE:0';
}

/** Multi-pin parts drawn as a box, which need pin names. */
function isIcPart(comp) {
  if (isPowerPart(comp)) return false;
  const lib = String(comp.lib_id || '').toUpperCase();
  return /^(U|IC)\d/i.test(comp.reference)
    || /MCU_|AMPLIFIER|REGULATOR|COMPARATOR/.test(lib)
    || ((comp.pins || []).length >= 4 && !lib.includes('TRANSF'));
}

function formatCompactComponentValue(raw) {
  const s = String(raw || '').trim();
  const up = s.toUpperCase();
  const pIdx = up.indexOf('PULSE(');
  if (pIdx >= 0) {
    const sub = s.slice(pIdx + 6);
    const inner = sub.slice(0, sub.indexOf(')') > 0 ? sub.indexOf(')') : sub.length).trim().split(/\s+/);
    if (inner.length >= 2) return `PULSE ${inner[0]}→${inner[1]}V`;
    return 'PULSE';
  }
  const sIdx = up.indexOf('SIN(');
  if (sIdx >= 0) {
    const sub = s.slice(sIdx + 4);
    const inner = sub.slice(0, sub.indexOf(')') > 0 ? sub.indexOf(')') : sub.length).trim().split(/\s+/);
    if (inner.length >= 3) return `SIN ${inner[1]}V ${inner[2]}`;
    return 'SIN';
  }
  return s.length > 14 ? s.slice(0, 13) + '…' : s;
}

function formatEngShort(v, unit) {
  const a = Math.abs(v);
  if (a < 0.5e-9) return `0 ${unit}`;
  if (a >= 1e3) return `${(v / 1e3).toFixed(1)} k${unit}`;
  if (a >= 1) return `${v.toFixed(2)} ${unit}`;
  if (a >= 1e-3) return `${(v * 1e3).toFixed(1)} m${unit}`;
  if (a >= 1e-6) return `${(v * 1e6).toFixed(0)} µ${unit}`;
  return `${(v * 1e9).toFixed(0)} n${unit}`;
}

/** Text that KiCad has beside a symbol stays beside it when it can't shrink along with the symbol. */
function keepOutside(r, body) {
  const x = r.x + r.w / 2;
  const y = r.y + r.h / 2;
  if (y < body.y) r.y = Math.min(r.y, body.y - r.h - 1);
  else if (y > body.y + body.h) r.y = Math.max(r.y, body.y + body.h + 1);
  else if (x < body.x) r.x = Math.min(r.x, body.x - r.w - 2);
  else if (x > body.x + body.w) r.x = Math.max(r.x, body.x + body.w + 2);
}

/** Of a name and a value on top of each other, move the one that is farther from the part away from it. */
function keepApart(a, b, cx, cy) {
  if (a.x >= b.x + b.w || b.x >= a.x + a.w || a.y >= b.y + b.h || b.y >= a.y + a.h) return;
  if (a.vertical && b.vertical) {
    const left = a.x + a.w / 2 <= b.x + b.w / 2;
    const [l, r] = left ? [a, b] : [b, a];
    if ((l.x + r.x + r.w) / 2 <= cx) l.x = r.x - l.w; else r.x = l.x + l.w;
    return;
  }
  const [up, down] = a.y + a.h / 2 <= b.y + b.h / 2 ? [a, b] : [b, a];
  const middle = (up.y + down.y + down.h) / 2;
  if (Math.abs(middle - cy) < up.h) {
    // Beside the part: both give way.
    up.y = middle - up.h;
    down.y = middle;
  } else if (middle < cy) up.y = down.y - up.h;
  else down.y = up.y + up.h;
}

/** The arc from `a` to `b` through `m`, or null when the three points are in a line. */
function circleThrough([x1, y1], [x2, y2], [x3, y3]) {
  const d = 2 * (x1 * (y2 - y3) + x2 * (y3 - y1) + x3 * (y1 - y2));
  if (Math.abs(d) < 1e-6) return null;
  const x = ((x1 * x1 + y1 * y1) * (y2 - y3) + (x2 * x2 + y2 * y2) * (y3 - y1) + (x3 * x3 + y3 * y3) * (y1 - y2)) / d;
  const y = ((x1 * x1 + y1 * y1) * (x3 - x2) + (x2 * x2 + y2 * y2) * (x1 - x3) + (x3 * x3 + y3 * y3) * (x2 - x1)) / d;
  const ccw = (x2 - x1) * (y3 - y2) - (y2 - y1) * (x3 - x2) < 0;
  return { x, y, r: Math.hypot(x1 - x, y1 - y), a0: Math.atan2(y1 - y, x1 - x), a1: Math.atan2(y3 - y, x3 - x), ccw, sx: x1, sy: y1 };
}

function drawRoundRect(ctx, x, y, w, h, r) {
  const rad = Math.min(r, w * 0.5, h * 0.5);
  ctx.beginPath();
  ctx.moveTo(x + rad, y);
  ctx.lineTo(x + w - rad, y);
  ctx.quadraticCurveTo(x + w, y, x + w, y + rad);
  ctx.lineTo(x + w, y + h - rad);
  ctx.quadraticCurveTo(x + w, y + h, x + w - rad, y + h);
  ctx.lineTo(x + rad, y + h);
  ctx.quadraticCurveTo(x, y + h, x, y + h - rad);
  ctx.lineTo(x, y + rad);
  ctx.quadraticCurveTo(x, y, x + rad, y);
  ctx.closePath();
}

function pointSegDist(px, py, x1, y1, x2, y2) {
  const dx = x2 - x1;
  const dy = y2 - y1;
  const len2 = dx * dx + dy * dy;
  if (len2 < 1e-12) return Math.hypot(px - x1, py - y1);
  const t = Math.max(0, Math.min(1, ((px - x1) * dx + (py - y1) * dy) / len2));
  return Math.hypot(px - (x1 + t * dx), py - (y1 + t * dy));
}
