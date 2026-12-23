/**
 * Two-Layer Viewport-Sized GPU Canvas2D KiCad Schematic Renderer (`ADR-0002`, `SRS §3.3`).
 * 100% project-agnostic:
 * - Exact KiCad rotate-then-mirror transform (`_transformLibPt`) matching `probio-kicad`
 * - Multi-unit `(lib_symbols)` vector graphics (`unit_graphics`), exact 3-point circular Arcs,
 *   polyline fills, and pin numbers/names at detail zoom
 * - Fits A3/A2 sheets cleanly (`minScale = 0.25`), dynamic rail-normalized wire glow & bias pills,
 *   real Signal-Flow spotlight (`L`) on hovered/selected/probed nets, and zero hardcoded demo names.
 */

export class SchematicCanvas {
  constructor(wrapEl, staticCanvas, overlayCanvas, callbacks) {
    this.wrap = wrapEl;
    this.staticCanvas = staticCanvas;
    this.overlayCanvas = overlayCanvas;
    this.sCtx = staticCanvas.getContext('2d', { alpha: false });
    this.oCtx = overlayCanvas.getContext('2d', { alpha: true });
    this.cb = callbacks;

    this.doc = null;
    this.cam = { x: 0, y: 0, scale: 6.0 };
    this.width = 640;
    this.height = 480;
    this.dpr = window.devicePixelRatio || 1;

    this.hoveredCompId = null;
    this.hoveredNetName = null;
    this.selectedCompId = null;
    this.probedNets = new Set();
    this.traceColors = new Map();
    this.valueOverrides = new Map();
    this.faults = new Map();
    this.nodeVoltages = new Map();
    this.componentStates = new Map();
    this.biasMap = true;
    this.signalFlow = false;
    this.mode = 'select'; // 'select' | 'probe'

    this._draggingPan = false;
    this._panStart = null;

    this._bindEvents();
    this.resize();
  }

  _tokens() {
    const cs = getComputedStyle(document.documentElement);
    return {
      bg: cs.getPropertyValue('--p0-canvas').trim() || '#070908',
      grid: cs.getPropertyValue('--seam').trim() || '#1E2823',
      wire: cs.getPropertyValue('--emerald-bright').trim() || '#25B874',
      symbol: cs.getPropertyValue('--ink-1').trim() || '#E5EFE9',
      pin: cs.getPropertyValue('--ink-3').trim() || '#7A8B82',
      ref: cs.getPropertyValue('--ink-1').trim() || '#F7F4EC',
      val: cs.getPropertyValue('--emerald-bright').trim() || '#2CF296',
      amber: cs.getPropertyValue('--amber').trim() || '#F59E0B',
      crimson: cs.getPropertyValue('--crimson').trim() || '#EF4444',
      emerald: cs.getPropertyValue('--emerald').trim() || '#00E676',
      p2: cs.getPropertyValue('--p2-elevated').trim() || 'rgba(18, 24, 21, 0.94)',
      seamStrong: cs.getPropertyValue('--seam-strong').trim() || '#3B4B43',
      ink2: cs.getPropertyValue('--ink-2').trim() || '#94A3B8',
    };
  }

  setDocument(doc) {
    this.doc = doc;
    this.hoveredCompId = null;
    this.hoveredNetName = null;
    this.fitToView();
  }

  fitToView() {
    if (!this.doc || (!this.doc.components.length && !this.doc.wires.length)) {
      this.renderStatic();
      this.renderOverlay();
      return;
    }
    let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
    for (const c of this.doc.components) {
      if (c.sheet_path && c.sheet_path !== '/') continue; // Root sheet geometry bounds
      minX = Math.min(minX, c.bbox_min[0] - 8);
      maxX = Math.max(maxX, c.bbox_max[0] + 10);
      minY = Math.min(minY, c.bbox_min[1] - 8);
      maxY = Math.max(maxY, c.bbox_max[1] + 8);
    }
    for (const w of this.doc.wires) {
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
    const pad = 48;
    // Allow zooming out down to 0.25 px/mm so A3 (420 mm) and A2 (594 mm) KiCad sheets fit cleanly!
    const scaleX = Math.max(0.25, (this.width - pad * 2) / spanX);
    const scaleY = Math.max(0.25, (this.height - pad * 2) / spanY);
    this.cam.scale = Math.min(scaleX, scaleY, 12.0);
    this.cam.x = (minX + maxX) * 0.5;
    this.cam.y = (minY + maxY) * 0.5;
    this.renderStatic();
    this.renderOverlay();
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
    this.renderStatic();
    this.renderOverlay();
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

  // Exact KiCad transform order: Y-up -> Y-down, ROTATE FIRST, THEN MIRROR!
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

  renderStatic() {
    const ctx = this.sCtx;
    const t = this._tokens();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.fillStyle = t.bg;
    ctx.fillRect(0, 0, this.width, this.height);

    // Zoom-adaptive engineering dot-matrix grid (2.54 mm KiCad pitch, coarsens smoothly for A3/A2)
    const gridMm = this.cam.scale < 1.2 ? 25.4 : this.cam.scale < 3.2 ? 10.16 : 2.54;
    const [wx0, wy0] = this.screenToWorld(0, 0);
    const [wx1, wy1] = this.screenToWorld(this.width, this.height);
    const gx0 = Math.floor(wx0 / gridMm) * gridMm;
    const gy0 = Math.floor(wy0 / gridMm) * gridMm;
    ctx.fillStyle = t.grid;
    for (let x = gx0; x <= wx1; x += gridMm) {
      const sx = Math.round((x - this.cam.x) * this.cam.scale + this.width * 0.5);
      for (let y = gy0; y <= wy1; y += gridMm) {
        const sy = Math.round((y - this.cam.y) * this.cam.scale + this.height * 0.5);
        ctx.fillRect(sx, sy, 1, 1);
      }
    }

    if (!this.doc) return;

    // 1. Wires
    ctx.lineCap = 'round';
    ctx.lineJoin = 'round';
    for (const w of this.doc.wires) {
      const [x1, y1] = this.worldToScreen(w.x1, w.y1);
      const [x2, y2] = this.worldToScreen(w.x2, w.y2);
      const net = this._netById(w.net);
      const netColor = net && this.traceColors.get(net.name);
      ctx.strokeStyle = netColor || t.wire;
      ctx.lineWidth = netColor ? 2.4 : 1.7;
      ctx.beginPath();
      ctx.moveTo(x1, y1);
      ctx.lineTo(x2, y2);
      ctx.stroke();
    }

    // 2. Junction dots
    ctx.fillStyle = t.emerald;
    for (const [jx, jy] of this.doc.junctions || []) {
      const [sx, sy] = this.worldToScreen(jx, jy);
      ctx.beginPath();
      ctx.arc(sx, sy, Math.max(2.2, Math.min(3.5, this.cam.scale * 0.48)), 0, Math.PI * 2);
      ctx.fill();
    }

    // 3. Embedded KiCad `(lib_symbols ...)` vector geometry + pins (root sheet)
    for (const comp of this.doc.components) {
      if (comp.sheet_path && comp.sheet_path !== '/') continue;
      const lib = this.doc.lib_symbols[comp.lib_id];
      const fault = this.faults.get(comp.id);
      const isPower = comp.reference.startsWith('#') || comp.lib_id.startsWith('power:');

      ctx.strokeStyle = fault === 'OPEN'
        ? t.amber
        : fault === 'SHORT'
          ? t.crimson
          : isPower
            ? t.ink2
            : t.symbol;
      ctx.lineWidth = 1.65;

      const graphics = this._graphicsForComponent(lib, comp);
      for (const g of graphics) {
        if (g.Polyline) {
          const pts = g.Polyline.points;
          if (pts.length >= 2) {
            ctx.beginPath();
            pts.forEach(([lx, ly], idx) => {
              const [wx, wy] = this._transformLibPt(lx, ly, comp);
              const [sx, sy] = this.worldToScreen(wx, wy);
              if (idx === 0) ctx.moveTo(sx, sy);
              else ctx.lineTo(sx, sy);
            });
            if (g.Polyline.fill) {
              ctx.closePath();
              ctx.fillStyle = isPower ? 'rgba(148, 163, 184, 0.35)' : 'rgba(229, 239, 233, 0.25)';
              ctx.fill();
            }
            ctx.stroke();
          }
        } else if (g.Rectangle) {
          const r = g.Rectangle;
          const corners = [
            [r.x1, r.y1], [r.x2, r.y1], [r.x2, r.y2], [r.x1, r.y2],
          ].map(([lx, ly]) => this.worldToScreen(...this._transformLibPt(lx, ly, comp)));
          ctx.beginPath();
          ctx.moveTo(corners[0][0], corners[0][1]);
          for (let i = 1; i < 4; i++) ctx.lineTo(corners[i][0], corners[i][1]);
          ctx.closePath();
          ctx.fillStyle = 'rgba(21, 28, 25, 0.72)';
          ctx.fill();
          ctx.stroke();
        } else if (g.Circle) {
          const c = g.Circle;
          const [wx, wy] = this._transformLibPt(c.cx, c.cy, comp);
          const [sx, sy] = this.worldToScreen(wx, wy);
          ctx.beginPath();
          ctx.arc(sx, sy, Math.max(1.5, c.radius * this.cam.scale), 0, Math.PI * 2);
          ctx.fillStyle = c.fill ? 'rgba(229, 239, 233, 0.25)' : 'rgba(21, 28, 25, 0.55)';
          ctx.fill();
          ctx.stroke();
        } else if (g.Arc) {
          const a = g.Arc;
          const p0 = this.worldToScreen(...this._transformLibPt(a.start[0], a.start[1], comp));
          const pm = this.worldToScreen(...this._transformLibPt(a.mid[0], a.mid[1], comp));
          const p1 = this.worldToScreen(...this._transformLibPt(a.end[0], a.end[1], comp));
          drawCircularArc3Pt(ctx, p0, pm, p1);
        }
      }

      // Exact transformed pins + optional pin names/numbers at readable zoom
      ctx.strokeStyle = t.pin;
      ctx.lineWidth = 1.35;
      for (const pid of comp.pins || []) {
        const pin = this._pinById(pid);
        if (!pin) continue;
        const [px, py] = this.worldToScreen(pin.x, pin.y);
        const [bx, by] = this.worldToScreen(pin.body_x, pin.body_y);
        ctx.beginPath();
        ctx.moveTo(px, py);
        ctx.lineTo(bx, by);
        ctx.stroke();
        ctx.fillStyle = t.emerald;
        ctx.beginPath();
        ctx.arc(px, py, 1.9, 0, Math.PI * 2);
        ctx.fill();

        if (!isPower && this.cam.scale >= 4.2 && pin.name && pin.name !== '~') {
          ctx.fillStyle = t.pin;
          ctx.font = '600 8.5px "SF Mono", monospace';
          ctx.textAlign = 'center';
          ctx.fillText(pin.name, (px + bx) * 0.5, (py + by) * 0.5 - 3);
        }
      }

      // Zoom-adaptive LOD RefDes + parsed live value (project-agnostic)
      if (!isPower && this.cam.scale >= 1.8) {
        const [cx, cy] = this.worldToScreen(comp.x, comp.y);
        const val = this.valueOverrides.get(comp.id) ?? comp.value;
        const isUnsynced = this.valueOverrides.has(comp.id);
        const shortVal = formatCompactComponentValue(val);
        const [bx0, by0] = this.worldToScreen(comp.bbox_min[0], comp.bbox_min[1]);
        const [bx1, by1] = this.worldToScreen(comp.bbox_max[0], comp.bbox_max[1]);
        const isWide = (bx1 - bx0) > (by1 - by0) * 1.15;

        if (isWide) {
          ctx.textAlign = 'center';
          ctx.font = '700 11px -apple-system, BlinkMacSystemFont, sans-serif';
          ctx.fillStyle = t.ref;
          ctx.fillText(comp.reference, cx, by0 - 5);
          if (this.cam.scale >= 2.4) {
            ctx.font = '600 10.5px "SF Mono", Menlo, monospace';
            ctx.fillStyle = isUnsynced ? t.amber : t.val;
            ctx.fillText(shortVal + (isUnsynced ? ' ●' : ''), cx, by1 + 13);
          }
        } else {
          const rx = bx1 + 6;
          ctx.textAlign = 'left';
          ctx.font = '700 11px -apple-system, BlinkMacSystemFont, sans-serif';
          ctx.fillStyle = t.ref;
          ctx.fillText(comp.reference, rx, cy - 3);
          if (this.cam.scale >= 2.4) {
            ctx.font = '600 10.5px "SF Mono", Menlo, monospace';
            ctx.fillStyle = isUnsynced ? t.amber : t.val;
            ctx.fillText(shortVal + (isUnsynced ? ' ●' : ''), rx, cy + 10);
          }
        }
      }
    }

    // 4. Net labels (generic clean placement, zero hardcoded `'vout'`)
    for (const lbl of this.doc.labels || []) {
      const [sx, sy] = this.worldToScreen(lbl.x, lbl.y);
      const col = this.traceColors.get(lbl.name) || t.ink2;
      ctx.font = '700 10.5px "SF Mono", Menlo, monospace';
      const tw = ctx.measureText(lbl.name).width;
      const offX = -4;
      const offY = -19;
      ctx.fillStyle = 'rgba(13, 17, 15, 0.90)';
      ctx.strokeStyle = col;
      ctx.lineWidth = 1;
      drawRoundRect(ctx, sx + offX, sy + offY, tw + 10, 15, 3);
      ctx.fill();
      ctx.stroke();
      ctx.textAlign = 'left';
      ctx.fillStyle = col;
      ctx.fillText(lbl.name, sx + offX + 5, sy + offY + 11);
    }
  }

  _signalFlowTargetNets() {
    if (this.hoveredNetName) return new Set([this.hoveredNetName]);
    if (!this.signalFlow || !this.doc) return null;
    // Real project-agnostic Signal-Flow: highlight selected component's nets, or all probed nets!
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
    // Prefer an explicit label position; fall back to first wire midpoint so unnamed `Net_*` get badges too!
    const lbl = (this.doc.labels || []).find((l) => l.name === netName);
    if (lbl) return this.worldToScreen(lbl.x, lbl.y);
    const net = (this.doc.nets || []).find((n) => n.name === netName);
    if (net && net.wires && net.wires.length > 0) {
      const w = this.doc.wires[net.wires[0]];
      if (w) return this.worldToScreen((w.x1 + w.x2) * 0.5, (w.y1 + w.y2) * 0.5);
    }
    return null;
  }

  renderOverlay() {
    const ctx = this.oCtx;
    const t = this._tokens();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.clearRect(0, 0, this.width, this.height);
    if (!this.doc) return;

    // 1. Signal-Flow Spotlight (`L`) or Hovered Net Glow (100% project-agnostic!)
    const flowNets = this._signalFlowTargetNets();
    if (flowNets) {
      for (const w of this.doc.wires) {
        const net = this._netById(w.net);
        if (net && flowNets.has(net.name)) {
          const [x1, y1] = this.worldToScreen(w.x1, w.y1);
          const [x2, y2] = this.worldToScreen(w.x2, w.y2);
          ctx.save();
          ctx.strokeStyle = this.traceColors.get(net.name) || t.emerald;
          ctx.lineWidth = 5.5;
          ctx.globalAlpha = 0.30;
          ctx.beginPath();
          ctx.moveTo(x1, y1);
          ctx.lineTo(x2, y2);
          ctx.stroke();
          ctx.restore();
        }
      }
    }

    // 2. Selected / Hovered Component Halo
    for (const cid of [this.hoveredCompId, this.selectedCompId]) {
      const c = this._compById(cid);
      if (!c || (c.sheet_path && c.sheet_path !== '/')) continue;
      const [x0, y0] = this.worldToScreen(c.bbox_min[0] - 2.2, c.bbox_min[1] - 2.2);
      const [x1, y1] = this.worldToScreen(c.bbox_max[0] + 2.2, c.bbox_max[1] + 2.2);
      const isSel = cid === this.selectedCompId;
      ctx.save();
      ctx.strokeStyle = isSel ? t.emerald : 'rgba(44, 242, 150, 0.55)';
      ctx.lineWidth = isSel ? 2 : 1.25;
      ctx.setLineDash(isSel ? [] : [4, 3]);
      ctx.fillStyle = isSel ? 'rgba(0, 230, 118, 0.08)' : 'rgba(0, 230, 118, 0.04)';
      drawRoundRect(ctx, x0, y0, x1 - x0, y1 - y0, 6);
      ctx.fill();
      ctx.stroke();
      ctx.restore();
    }

    // 3. Circular Voltage Probe Badges on ALL Probed Nets (including unnamed `Net_*`!)
    for (const netName of this.probedNets) {
      const anchor = this._netAnchorScreen(netName);
      if (!anchor) continue;
      const [sx, sy] = anchor;
      const col = this.traceColors.get(netName) || t.emerald;
      ctx.save();
      ctx.fillStyle = col;
      ctx.beginPath();
      ctx.arc(sx, sy, 6.5, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = t.bg;
      ctx.font = '800 8.5px -apple-system, sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText('V', sx, sy + 0.5);
      ctx.restore();
    }

    // 4. Live SPICE Voltage Glow + Bias Pills (`B`) — dynamically scaled to the circuit's own voltage range!
    if (this.biasMap && this.nodeVoltages.size > 0) {
      let maxAbsV = 0.05;
      for (const [k, v] of this.nodeVoltages.entries()) {
        if (!k.endsWith('#branch') && Number.isFinite(v)) {
          maxAbsV = Math.max(maxAbsV, Math.abs(v));
        }
      }
      const activeThresh = maxAbsV * 0.35;

      for (const w of this.doc.wires) {
        const net = this._netById(w.net);
        if (!net || net.is_ground) continue;
        const v = this._lookupNetVoltage(net.name);
        if (v == null) continue;
        const intensity = Math.min(1, Math.abs(v) / maxAbsV);
        if (intensity > 0.06) {
          const [x1, y1] = this.worldToScreen(w.x1, w.y1);
          const [x2, y2] = this.worldToScreen(w.x2, w.y2);
          ctx.save();
          ctx.strokeStyle = this.traceColors.get(net.name) || t.emerald;
          ctx.lineWidth = 2.4 + intensity * 4.2;
          ctx.globalAlpha = 0.10 + intensity * 0.28;
          ctx.beginPath();
          ctx.moveTo(x1, y1);
          ctx.lineTo(x2, y2);
          ctx.stroke();
          ctx.restore();
        }
      }

      // Render voltage pills for all labeled nets AND any probed unnamed `Net_*`
      const pillNets = new Set((this.doc.labels || []).map((l) => l.name));
      for (const p of this.probedNets) pillNets.add(p);
      for (const netName of pillNets) {
        const v = this._lookupNetVoltage(netName);
        if (v == null) continue;
        const anchor = this._netAnchorScreen(netName);
        if (!anchor) continue;
        const [sx, sy] = anchor;
        const text = formatEngShort(v, 'V');
        const activeHigh = Math.abs(v) > activeThresh;
        ctx.save();
        ctx.font = '700 10px "SF Mono", Menlo, monospace';
        const tw = ctx.measureText(text).width;
        ctx.fillStyle = t.p2;
        ctx.strokeStyle = activeHigh ? t.emerald : t.seamStrong;
        ctx.lineWidth = 1;
        drawRoundRect(ctx, sx - 4, sy + 7, tw + 10, 16, 4);
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = activeHigh ? t.val : t.ink2;
        ctx.textAlign = 'left';
        ctx.fillText(text, sx + 1, sy + 18);
        ctx.restore();
      }

      // Live Component Conduction State & Power Badges (auto-scaled units: µW / mW / W)
      let maxPower = 1e-6;
      for (const st of this.componentStates.values()) {
        if (Number.isFinite(st.power_w)) maxPower = Math.max(maxPower, st.power_w);
      }
      for (const comp of this.doc.components) {
        if (comp.sheet_path && comp.sheet_path !== '/') continue;
        const st = this.componentStates.get(comp.reference);
        if (!st) continue;
        const isActiveDevice = st.state_tag.startsWith('ON') || st.state_tag === 'CUTOFF' || st.state_tag === 'FWD·ON' || st.state_tag === 'REV·OFF' || st.state_tag === 'ZENER·BRK' || st.state_tag === 'SAT' || st.state_tag === 'ACTIVE';
        const isSignificantPower = st.power_w >= Math.max(1e-4, maxPower * 0.12);
        if (!isActiveDevice && !isSignificantPower) continue;
        const [cx, cy] = this.worldToScreen(comp.x, comp.y);
        const isOn = st.state_tag.startsWith('ON') || st.state_tag === 'FWD·ON' || st.state_tag === 'ZENER·BRK' || st.state_tag === 'SAT' || st.state_tag === 'ACTIVE';
        const isOff = st.state_tag === 'CUTOFF' || st.state_tag === 'REV·OFF';
        const pTxt = formatEngShort(st.power_w, 'W');
        const badgeText = isActiveDevice ? `${st.state_tag} · ${pTxt}` : pTxt;
        ctx.save();
        ctx.font = '700 9.5px "SF Mono", Menlo, monospace';
        const tw = ctx.measureText(badgeText).width;
        const bx = cx - tw * 0.5 - 5;
        const by = cy - Math.max(26, 5.5 * this.cam.scale);
        ctx.fillStyle = isOn ? 'rgba(0, 230, 118, 0.18)' : isOff ? 'rgba(21, 28, 25, 0.92)' : 'rgba(245, 158, 11, 0.16)';
        ctx.strokeStyle = isOn ? t.emerald : isOff ? t.seamStrong : t.amber;
        ctx.lineWidth = 1;
        drawRoundRect(ctx, bx, by, tw + 10, 15, 4);
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = isOn ? t.val : isOff ? t.ink2 : t.amber;
        ctx.textAlign = 'center';
        ctx.fillText(badgeText, cx, by + 10.5);
        ctx.restore();
      }
    }

    // 5. Fault Badges (`OPEN` / `SHORT`)
    for (const [cid, fault] of this.faults.entries()) {
      const c = this._compById(cid);
      if (!c || (c.sheet_path && c.sheet_path !== '/')) continue;
      const [sx, sy] = this.worldToScreen(c.x, c.y);
      ctx.save();
      ctx.fillStyle = fault === 'OPEN' ? t.amber : t.crimson;
      drawRoundRect(ctx, sx - 20, sy - 9, 40, 16, 4);
      ctx.fill();
      ctx.fillStyle = t.bg;
      ctx.font = '800 9px "SF Mono", monospace';
      ctx.textAlign = 'center';
      ctx.fillText(fault, sx, sy + 2);
      ctx.restore();
    }
  }

  _lookupNetVoltage(netName) {
    if (this.nodeVoltages.has(netName)) return this.nodeVoltages.get(netName);
    const low = netName.toLowerCase();
    for (const [k, v] of this.nodeVoltages.entries()) {
      if (k.toLowerCase() === low || k.toLowerCase() === `v(${low})`) return v;
    }
    return null;
  }

  _hitTestComponent(wx, wy) {
    if (!this.doc) return null;
    for (const c of this.doc.components) {
      if (c.sheet_path && c.sheet_path !== '/') continue;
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

  _hitTestNet(wx, wy) {
    if (!this.doc) return null;
    let best = null;
    let bestDist = 2.6;
    for (const w of this.doc.wires) {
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

  _bindEvents() {
    const cv = this.staticCanvas;
    cv.addEventListener('pointerdown', (e) => {
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const [wx, wy] = this.screenToWorld(sx, sy);

      if (e.button === 1 || e.shiftKey) {
        this._draggingPan = true;
        this._panStart = { x: e.clientX, y: e.clientY, cx: this.cam.x, cy: this.cam.y };
        cv.setPointerCapture(e.pointerId);
        return;
      }

      const comp = this._hitTestComponent(wx, wy);
      const netName = this._hitTestNet(wx, wy);

      if (this.mode === 'probe' && netName) {
        this.cb.onToggleProbe(netName);
        return;
      }
      if (comp) {
        this.selectedCompId = comp.id;
        this.renderOverlay();
        this.cb.onSelectComponent(comp);
      } else if (netName) {
        this.cb.onToggleProbe(netName);
      } else {
        this._draggingPan = true;
        this._panStart = { x: e.clientX, y: e.clientY, cx: this.cam.x, cy: this.cam.y };
        cv.setPointerCapture(e.pointerId);
      }
    });

    cv.addEventListener('pointermove', (e) => {
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      if (this._draggingPan && this._panStart) {
        this.cam.x = this._panStart.cx - (e.clientX - this._panStart.x) / this.cam.scale;
        this.cam.y = this._panStart.cy - (e.clientY - this._panStart.y) / this.cam.scale;
        this.renderStatic();
        this.renderOverlay();
        return;
      }
      const [wx, wy] = this.screenToWorld(sx, sy);
      const comp = this._hitTestComponent(wx, wy);
      const netName = comp ? null : this._hitTestNet(wx, wy);
      const nextCid = comp ? comp.id : null;
      if (nextCid !== this.hoveredCompId || netName !== this.hoveredNetName) {
        this.hoveredCompId = nextCid;
        this.hoveredNetName = netName;
        this.renderOverlay();
        this.cb.onHoverComponent(comp, sx, sy);
      }
    });

    cv.addEventListener('pointerup', () => {
      this._draggingPan = false;
      this._panStart = null;
    });

    cv.addEventListener('pointerleave', () => {
      if (this.hoveredCompId != null || this.hoveredNetName != null) {
        this.hoveredCompId = null;
        this.hoveredNetName = null;
        this.renderOverlay();
        this.cb.onHoverComponent(null, 0, 0);
      }
    });

    cv.addEventListener('dblclick', (e) => {
      const rect = cv.getBoundingClientRect();
      const [wx, wy] = this.screenToWorld(e.clientX - rect.left, e.clientY - rect.top);
      const comp = this._hitTestComponent(wx, wy);
      if (comp) this.cb.onDoubleClickComponent(comp);
    });

    cv.addEventListener('wheel', (e) => {
      e.preventDefault();
      const rect = cv.getBoundingClientRect();
      const sx = e.clientX - rect.left;
      const sy = e.clientY - rect.top;
      const [wx, wy] = this.screenToWorld(sx, sy);

      if (e.altKey) {
        const comp = this._hitTestComponent(wx, wy);
        if (comp) {
          const step = e.deltaY < 0 ? (e.shiftKey ? 24 : 1) : (e.shiftKey ? -24 : -1);
          this.cb.onAltScrollTune(comp, step);
          return;
        }
      }

      const factor = e.deltaY < 0 ? 1.12 : 0.89;
      this.cam.scale = Math.max(0.20, Math.min(28.0, this.cam.scale * factor));
      const [wxAfter, wyAfter] = this.screenToWorld(sx, sy);
      this.cam.x += wx - wxAfter;
      this.cam.y += wy - wyAfter;
      this.renderStatic();
      this.renderOverlay();
    }, { passive: false });
  }
}

function formatCompactComponentValue(raw) {
  const s = String(raw || '').trim();
  const up = s.toUpperCase();
  if (up.startsWith('PULSE(')) {
    const inner = s.slice(6, s.indexOf(')') > 0 ? s.indexOf(')') : s.length).trim().split(/\s+/);
    if (inner.length >= 2) return `PULSE ${inner[0]}→${inner[1]}V`;
    return 'PULSE';
  }
  if (up.startsWith('SIN(')) {
    const inner = s.slice(4, s.indexOf(')') > 0 ? s.indexOf(')') : s.length).trim().split(/\s+/);
    if (inner.length >= 3) return `SIN ${inner[1]}V ${inner[2]}`;
    return 'SIN';
  }
  return s.length > 12 ? s.slice(0, 11) + '…' : s;
}

function formatEngShort(v, unit) {
  const a = Math.abs(v);
  if (a === 0) return `0 ${unit}`;
  if (a >= 1e3) return `${(v / 1e3).toFixed(1)} k${unit}`;
  if (a >= 1) return `${v.toFixed(2)} ${unit}`;
  if (a >= 1e-3) return `${(v * 1e3).toFixed(1)} m${unit}`;
  if (a >= 1e-6) return `${(v * 1e6).toFixed(0)} µ${unit}`;
  return `${(v * 1e9).toFixed(0)} n${unit}`;
}

// Exact circular arc through 3 screen points (p0, pm, p1)
function drawCircularArc3Pt(ctx, p0, pm, p1) {
  const [x1, y1] = p0;
  const [x2, y2] = pm;
  const [x3, y3] = p1;
  const d = 2 * (x1 * (y2 - y3) + x2 * (y3 - y1) + x3 * (y1 - y2));
  if (Math.abs(d) < 1e-4) {
    ctx.beginPath();
    ctx.moveTo(x1, y1);
    ctx.lineTo(x3, y3);
    ctx.stroke();
    return;
  }
  const ux = ((x1 * x1 + y1 * y1) * (y2 - y3) + (x2 * x2 + y2 * y2) * (y3 - y1) + (x3 * x3 + y3 * y3) * (y1 - y2)) / d;
  const uy = ((x1 * x1 + y1 * y1) * (x3 - x2) + (x2 * x2 + y2 * y2) * (x1 - x3) + (x3 * x3 + y3 * y3) * (x2 - x1)) / d;
  const r = Math.hypot(x1 - ux, y1 - uy);
  const a0 = Math.atan2(y1 - uy, x1 - ux);
  const am = Math.atan2(y2 - uy, x2 - ux);
  const a1 = Math.atan2(y3 - uy, x3 - ux);
  const cross = (x2 - x1) * (y3 - y2) - (y2 - y1) * (x3 - x2);
  const ccw = cross < 0;
  ctx.beginPath();
  ctx.arc(ux, uy, r, a0, a1, ccw);
  ctx.stroke();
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

function pointSegDist(px, py, x1, y1, x2, y2) {
  const dx = x2 - x1;
  const dy = y2 - y1;
  const len2 = dx * dx + dy * dy;
  if (len2 < 1e-12) return Math.hypot(px - x1, py - y1);
  const t = Math.max(0, Math.min(1, ((px - x1) * dx + (py - y1) * dy) / len2));
  return Math.hypot(px - (x1 + t * dx), py - (y1 + t * dy));
}
