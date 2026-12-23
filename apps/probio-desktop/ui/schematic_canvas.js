/**
 * Two-Layer Viewport-Sized GPU Canvas2D KiCad Schematic Renderer (`ADR-0002`, `SRS §3.3`).
 * - Layer 0 (`staticCanvas`): Renders dot-matrix grid, wires, junctions, embedded `(lib_symbols)`
 *   vector graphics (`Polyline`, `Rectangle`, `Circle`, `Arc`, `Pin`), net labels, and RefDes/Value.
 * - Layer 1 (`overlayCanvas`): Renders hover highlight, selection halo, circular probe badges,
 *   DC Bias Map pills (`B`), Signal-Flow spotlight (`L`), and fault badges in `< 0.5 ms`!
 * - Zero `requestAnimationFrame` loops — strictly event-driven (`0%` idle CPU).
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
    this.cam = { x: 95, y: 78, scale: 6.8 }; // world mm center & px/mm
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
    this.componentStates = new Map(); // ref -> { v_across, i_amps, power_w, state_tag }
    this.biasMap = true; // Show live SPICE net voltages & active conduction states by default!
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
      wire: '#25B874',
      wireDim: 'rgba(37, 184, 116, 0.25)',
      symbol: '#E5EFE9',
      pin: '#7A8B82',
      ref: '#F7F4EC',
      val: '#2CF296',
      amber: cs.getPropertyValue('--amber').trim() || '#F59E0B',
      crimson: cs.getPropertyValue('--crimson').trim() || '#EF4444',
      emerald: cs.getPropertyValue('--emerald').trim() || '#00E676',
      p2: 'rgba(18, 24, 21, 0.94)',
    };
  }

  setDocument(doc) {
    this.doc = doc;
    this.hoveredCompId = null;
    this.hoveredNetName = null;
    this.fitToView();
  }

  fitToView() {
    if (!this.doc || !this.doc.components.length) {
      this.renderStatic();
      this.renderOverlay();
      return;
    }
    let minX = Infinity, maxX = -Infinity, minY = Infinity, maxY = -Infinity;
    for (const c of this.doc.components) {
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
    const spanX = Math.max(20, maxX - minX);
    const spanY = Math.max(20, maxY - minY);
    const pad = 56;
    const scaleX = Math.max(1.5, (this.width - pad * 2) / spanX);
    const scaleY = Math.max(1.5, (this.height - pad * 2) / spanY);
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

  _transformLibPt(lx, ly, comp) {
    let px = lx;
    let py = -ly; // KiCad lib_symbols Y-up -> schematic Y-down
    if (comp.mirror_x) py = -py;
    if (comp.mirror_y) px = -px;
    const rad = (-comp.rotation_deg * Math.PI) / 180;
    const rx = px * Math.cos(rad) - py * Math.sin(rad);
    const ry = px * Math.sin(rad) + py * Math.cos(rad);
    return [comp.x + rx, comp.y + ry];
  }

  renderStatic() {
    const ctx = this.sCtx;
    const t = this._tokens();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.fillStyle = t.bg;
    ctx.fillRect(0, 0, this.width, this.height);

    // Subtle precision engineering dot-matrix grid (2.54mm KiCad pitch)
    const gridMm = this.cam.scale < 3.2 ? 10.16 : 2.54;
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
      const net = w.net != null ? this.doc.nets[w.net] : null;
      const netColor = net && this.traceColors.get(net.name);
      ctx.strokeStyle = netColor || t.wire;
      ctx.lineWidth = netColor ? 2.4 : 1.75;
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
      ctx.arc(sx, sy, 3.2, 0, Math.PI * 2);
      ctx.fill();
    }

    // 3. Embedded KiCad `(lib_symbols ...)` vector geometry + pin leads
    for (const comp of this.doc.components) {
      const lib = this.doc.lib_symbols[comp.lib_id];
      const fault = this.faults.get(comp.id);
      const isPower = comp.reference.startsWith('#') || comp.lib_id.startsWith('power:');

      ctx.strokeStyle = fault === 'OPEN'
        ? t.amber
        : fault === 'SHORT'
          ? t.crimson
          : isPower
            ? '#64748B'
            : t.symbol;
      ctx.lineWidth = 1.65;

      if (lib && lib.graphics) {
        for (const g of lib.graphics) {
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
            ctx.arc(sx, sy, Math.max(2, c.radius * this.cam.scale), 0, Math.PI * 2);
            ctx.fillStyle = 'rgba(21, 28, 25, 0.55)';
            ctx.fill();
            ctx.stroke();
          } else if (g.Arc) {
            const a = g.Arc;
            const p0 = this.worldToScreen(...this._transformLibPt(a.start[0], a.start[1], comp));
            const pm = this.worldToScreen(...this._transformLibPt(a.mid[0], a.mid[1], comp));
            const p1 = this.worldToScreen(...this._transformLibPt(a.end[0], a.end[1], comp));
            ctx.beginPath();
            ctx.moveTo(p0[0], p0[1]);
            ctx.quadraticCurveTo(pm[0] + (pm[0] - (p0[0] + p1[0]) * 0.5), pm[1] + (pm[1] - (p0[1] + p1[1]) * 0.5), p1[0], p1[1]);
            ctx.stroke();
          }
        }
      }

      // Draw exact transformed component pins connecting body to wire
      ctx.strokeStyle = t.pin;
      ctx.lineWidth = 1.4;
      for (const pid of comp.pins || []) {
        const pin = this.doc.pins[pid];
        if (!pin) continue;
        const [px, py] = this.worldToScreen(pin.x, pin.y);
        const [bx, by] = this.worldToScreen(pin.body_x, pin.body_y);
        ctx.beginPath();
        ctx.moveTo(px, py);
        ctx.lineTo(bx, by);
        ctx.stroke();
        ctx.fillStyle = t.emerald;
        ctx.beginPath();
        ctx.arc(px, py, 2.0, 0, Math.PI * 2);
        ctx.fill();
      }

      // Zoom-adaptive LOD labels (`SRS §3.7`) — clear wires & neighboring symbols
      if (!isPower && this.cam.scale >= 2.2) {
        const [cx, cy] = this.worldToScreen(comp.x, comp.y);
        const val = this.valueOverrides.get(comp.id) ?? comp.value;
        const isUnsynced = this.valueOverrides.has(comp.id);
        const shortVal = val.startsWith('PULSE') ? 'PULSE 5V' : (val.length > 10 ? val.slice(0, 9) + '…' : val);
        const isHoriz = Math.abs(comp.rotation_deg % 180) === 90;

        if (isHoriz) {
          ctx.textAlign = 'center';
          ctx.font = '700 11px -apple-system, BlinkMacSystemFont, sans-serif';
          ctx.fillStyle = t.ref;
          ctx.fillText(comp.reference, cx, cy - Math.max(13, 2.8 * this.cam.scale));
          if (this.cam.scale >= 2.8) {
            ctx.font = '600 10.5px "SF Mono", Menlo, monospace';
            ctx.fillStyle = isUnsynced ? t.amber : t.val;
            ctx.fillText(shortVal + (isUnsynced ? ' ●' : ''), cx, cy + Math.max(19, 3.8 * this.cam.scale));
          }
        } else {
          const placeLeft = comp.reference === 'V1';
          const dx = Math.max(14, 3.6 * this.cam.scale);
          const rx = placeLeft ? cx - dx : cx + dx;
          ctx.textAlign = placeLeft ? 'right' : 'left';
          ctx.font = '700 11px -apple-system, BlinkMacSystemFont, sans-serif';
          ctx.fillStyle = t.ref;
          ctx.fillText(comp.reference, rx, cy - 3);
          if (this.cam.scale >= 2.8) {
            ctx.font = '600 10.5px "SF Mono", Menlo, monospace';
            ctx.fillStyle = isUnsynced ? t.amber : t.val;
            ctx.fillText(shortVal + (isUnsynced ? ' ●' : ''), rx, cy + 10);
          }
        }
      }
    }

    // 4. Net labels
    for (const lbl of this.doc.labels || []) {
      const [sx, sy] = this.worldToScreen(lbl.x, lbl.y);
      const col = this.traceColors.get(lbl.name) || '#94A3B8';
      ctx.font = '700 10.5px "SF Mono", Menlo, monospace';
      const tw = ctx.measureText(lbl.name).width;
      const offX = lbl.name === 'vout' ? -(tw + 14) : -4;
      const offY = lbl.name === 'vout' ? -7 : -19;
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

  renderOverlay() {
    const ctx = this.oCtx;
    const t = this._tokens();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.clearRect(0, 0, this.width, this.height);
    if (!this.doc) return;

    // 1. Signal-Flow Spotlight (`L`) or Hovered Net Glow
    const glowNet = this.hoveredNetName || (this.signalFlow ? 'vout' : null);
    if (glowNet) {
      for (const w of this.doc.wires) {
        const net = w.net != null ? this.doc.nets[w.net] : null;
        if (net && net.name === glowNet) {
          const [x1, y1] = this.worldToScreen(w.x1, w.y1);
          const [x2, y2] = this.worldToScreen(w.x2, w.y2);
          ctx.save();
          ctx.strokeStyle = t.emerald;
          ctx.lineWidth = 5;
          ctx.globalAlpha = 0.28;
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
      if (cid == null) continue;
      const c = this.doc.components[cid];
      if (!c) continue;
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

    // 3. Circular Voltage Probe Badges on Probed Nets
    for (const lbl of this.doc.labels || []) {
      if (!this.probedNets.has(lbl.name)) continue;
      const [sx, sy] = this.worldToScreen(lbl.x, lbl.y);
      const col = this.traceColors.get(lbl.name) || t.emerald;
      ctx.save();
      ctx.fillStyle = col;
      ctx.beginPath();
      ctx.arc(sx, sy, 6.5, 0, Math.PI * 2);
      ctx.fill();
      ctx.fillStyle = '#070908';
      ctx.font = '800 8.5px -apple-system, sans-serif';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'middle';
      ctx.fillText('V', sx, sy + 0.5);
      ctx.restore();
    }

    // 4. Live SPICE Voltage Glow + Bias Pills (`B` key, ON by default so state changes are unmistakable!)
    if (this.biasMap && this.nodeVoltages.size > 0) {
      // Dynamic voltage heat glow on wires proportional to live |V(net)|
      for (const w of this.doc.wires) {
        const net = w.net != null ? this.doc.nets[w.net] : null;
        if (!net || net.is_ground) continue;
        const v = this.nodeVoltages.get(net.name);
        if (v == null) continue;
        const intensity = Math.min(1, Math.abs(v) / 5.5);
        if (intensity > 0.08) {
          const [x1, y1] = this.worldToScreen(w.x1, w.y1);
          const [x2, y2] = this.worldToScreen(w.x2, w.y2);
          ctx.save();
          ctx.strokeStyle = this.traceColors.get(net.name) || t.emerald;
          ctx.lineWidth = 2.5 + intensity * 4.5;
          ctx.globalAlpha = 0.10 + intensity * 0.28;
          ctx.beginPath();
          ctx.moveTo(x1, y1);
          ctx.lineTo(x2, y2);
          ctx.stroke();
          ctx.restore();
        }
      }

      for (const lbl of this.doc.labels || []) {
        const v = this.nodeVoltages.get(lbl.name) ?? this.nodeVoltages.get(`v(${lbl.name})`);
        if (v == null) continue;
        const [sx, sy] = this.worldToScreen(lbl.x, lbl.y);
        const text = `${v.toFixed(2)} V`;
        const activeHigh = Math.abs(v) > 2.2;
        ctx.save();
        ctx.font = '700 10px "SF Mono", Menlo, monospace';
        const tw = ctx.measureText(text).width;
        ctx.fillStyle = t.p2;
        ctx.strokeStyle = activeHigh ? t.emerald : '#3B4B43';
        ctx.lineWidth = 1;
        drawRoundRect(ctx, sx - 4, sy + 7, tw + 10, 16, 4);
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = activeHigh ? t.val : '#94A3B8';
        ctx.textAlign = 'left';
        ctx.fillText(text, sx + 1, sy + 18);
        ctx.restore();
      }

      // Live Component Conduction State & Power Badges (`ON·SAT`, `CUTOFF`, `CHRG`, `DISCH`, `mW`)
      for (const comp of this.doc.components) {
        const st = this.componentStates.get(comp.reference);
        if (!st) continue;
        const isInteresting = st.state_tag.startsWith('ON') || st.state_tag === 'CUTOFF' || st.state_tag === 'FWD·ON' || st.state_tag === 'REV·OFF' || st.power_w >= 0.005;
        if (!isInteresting) continue;
        const [cx, cy] = this.worldToScreen(comp.x, comp.y);
        const isOn = st.state_tag.startsWith('ON') || st.state_tag === 'FWD·ON';
        const isOff = st.state_tag === 'CUTOFF' || st.state_tag === 'REV·OFF';
        const badgeText = isOn || isOff
          ? `${st.state_tag} · ${(st.power_w * 1000).toFixed(0)}mW`
          : `${(st.power_w * 1000).toFixed(1)} mW`;
        ctx.save();
        ctx.font = '700 9.5px "SF Mono", Menlo, monospace';
        const tw = ctx.measureText(badgeText).width;
        const bx = cx - tw * 0.5 - 5;
        const by = cy - Math.max(30, 6.2 * this.cam.scale);
        ctx.fillStyle = isOn ? 'rgba(0, 230, 118, 0.18)' : isOff ? 'rgba(21, 28, 25, 0.92)' : 'rgba(245, 158, 11, 0.16)';
        ctx.strokeStyle = isOn ? t.emerald : isOff ? '#3B4B43' : t.amber;
        ctx.lineWidth = 1;
        drawRoundRect(ctx, bx, by, tw + 10, 15, 4);
        ctx.fill();
        ctx.stroke();
        ctx.fillStyle = isOn ? t.val : isOff ? '#94A3B8' : t.amber;
        ctx.textAlign = 'center';
        ctx.fillText(badgeText, cx, by + 10.5);
        ctx.restore();
      }
    }

    // 5. Fault Badges (`OPEN` / `SHORT`)
    for (const [cid, fault] of this.faults.entries()) {
      const c = this.doc.components[cid];
      if (!c) continue;
      const [sx, sy] = this.worldToScreen(c.x, c.y);
      ctx.save();
      ctx.fillStyle = fault === 'OPEN' ? t.amber : t.crimson;
      drawRoundRect(ctx, sx - 20, sy - 9, 40, 16, 4);
      ctx.fill();
      ctx.fillStyle = '#070908';
      ctx.font = '800 9px "SF Mono", monospace';
      ctx.textAlign = 'center';
      ctx.fillText(fault, sx, sy + 2);
      ctx.restore();
    }
  }

  _hitTestComponent(wx, wy) {
    if (!this.doc) return null;
    for (const c of this.doc.components) {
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
        const net = this.doc.nets[w.net];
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

      // `⌥+Scroll` over a component tunes E24 value live via warm worker (`SRS §3.6`)!
      if (e.altKey) {
        const comp = this._hitTestComponent(wx, wy);
        if (comp) {
          const step = e.deltaY < 0 ? (e.shiftKey ? 24 : 1) : (e.shiftKey ? -24 : -1);
          this.cb.onAltScrollTune(comp, step);
          return;
        }
      }

      // Zoom under cursor
      const factor = e.deltaY < 0 ? 1.12 : 0.89;
      this.cam.scale = Math.max(1.2, Math.min(24.0, this.cam.scale * factor));
      const [wxAfter, wyAfter] = this.screenToWorld(sx, sy);
      this.cam.x += wx - wxAfter;
      this.cam.y += wy - wyAfter;
      this.renderStatic();
      this.renderOverlay();
    }, { passive: false });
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

function pointSegDist(px, py, x1, y1, x2, y2) {
  const dx = x2 - x1;
  const dy = y2 - y1;
  const len2 = dx * dx + dy * dy;
  if (len2 < 1e-12) return Math.hypot(px - x1, py - y1);
  const t = Math.max(0, Math.min(1, ((px - x1) * dx + (py - y1) * dy) / len2));
  return Math.hypot(px - (x1 + t * dx), py - (y1 + t * dy));
}
