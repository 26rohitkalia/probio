/**
 * The board, drawn from KiCad's file: copper, pads, parts and the edge.
 *
 * The outlines are built once per board as `Path2D`. The picture of them is kept a margin larger than
 * the view and slides or stretches with it while the user moves, and is only drawn again when they
 * stop. Colours for voltage, current and temperature are laid over the same outlines.
 */

import { createRuler } from './ruler.js';
import { FONT_MONO_BODY, FONT_UI_BODY, textWidth } from './canvas_type.js';
import { oncePerFrame, themeCached } from './frame.js';
import { CLICK_SLOP_PX, wheelPixels, wheelZoomFactor } from './interaction.js';

const MARGIN = 160;
const SETTLE_MS = 110;
const GLIDE_MS = 180;
const STEPS = 256;

/** Smallest full scale, so that next to nothing doesn't look alarming. */
const FLOOR = { volts: 0.01, amps: 0.1, heat: 5 };

const tokens = themeCached((css) => {
  const v = (name) => css.getPropertyValue(name).trim();
  return {
    bg: v('--sch-bg'), board: v('--board-fill'), edge: v('--board-edge'), copper: v('--board-copper'), back: v('--board-copper-back'),
    inner: v('--board-copper-inner'), quiet: v('--board-quiet'), pad: v('--board-pad'), part: v('--sch-body'), ink: v('--ink-1'), dim: v('--ink-3'),
    select: v('--select'), amber: v('--amber'), hud: v('--hud-glass'), rule: v('--hud-border'),
    ramp: ['--ramp-0', '--ramp-1', '--ramp-2', '--ramp-3'].map(v),
  };
});

const rgb = (hex) => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));

/** `STEPS` colours from nothing to the most, as `[r, g, b]`. */
export function rampColors(stops) {
  const parts = stops.map(rgb);
  return Array.from({ length: STEPS }, (_, i) => {
    const at = (i / (STEPS - 1)) * (parts.length - 1);
    const k = Math.min(parts.length - 2, Math.floor(at));
    return parts[k].map((c, j) => Math.round(c + (parts[k + 1][j] - c) * (at - k)));
  });
}

/** Join separate lines end to end into closed outlines. Lines that lead nowhere are left out. */
export function closedOutlines(lines) {
  const near = (a, b) => Math.hypot(a[0] - b[0], a[1] - b[1]) < 0.02;
  const left = lines.filter((l) => l.length > 1).map((l) => l.slice());
  const out = [];
  while (left.length) {
    const path = left.pop();
    while (!near(path[0], path.at(-1))) {
      const i = left.findIndex((l) => near(l[0], path.at(-1)) || near(l.at(-1), path.at(-1)));
      if (i < 0) break;
      const [next] = left.splice(i, 1);
      path.push(...(near(next[0], path.at(-1)) ? next : next.reverse()).slice(1));
    }
    if (near(path[0], path.at(-1)) && path.length > 3) out.push(path);
  }
  return out;
}

/** Read the reply of `get_board_flow`. */
export function readFlow(buffer) {
  const bytes = buffer instanceof ArrayBuffer ? buffer : new Uint8Array(buffer).buffer;
  const length = new DataView(bytes).getUint32(4, true);
  const header = JSON.parse(new TextDecoder().decode(new Uint8Array(bytes, 8, length)));
  const numbers = new Float32Array(bytes, (8 + length + 7) & ~7);
  const grid = (g, at) => ({ ...g, values: numbers.subarray(at, at + g.columns * g.rows) });
  const tracks = new Map();
  const zones = [];
  for (const n of header.nets) {
    for (let i = 0; i < n.tracks; i++) {
      const [index, from, to, rms, warming] = numbers.subarray(n.tracks_at + i * 5, n.tracks_at + i * 5 + 5);
      tracks.set(index, { from, to, rms, warming });
    }
    for (const z of n.zones) zones.push({ net: n.net, layer: z.layer, volts: grid(z, z.volts_at), amps: grid(z, z.density_at) });
  }
  const heat = header.heat && { ...grid(header.heat, header.heat.at), parts: new Map(header.heat.parts.map(([part, watts, warming]) => [part, { watts, warming }])) };
  return { hash: header.hash, sources: new Map(header.nets.map((n) => [n.net, n.source])), tracks, zones, heat };
}

/** The value of a grid at a place on the board. NaN beside it. */
export function valueAt(g, [x, y]) {
  const c = Math.floor((x - g.origin[0]) / g.pitch);
  const r = Math.floor((y - g.origin[1]) / g.pitch);
  return c >= 0 && r >= 0 && c < g.columns && r < g.rows ? g.values[r * g.columns + c] : NaN;
}

/** Values one point past every edge, so that the colour reaches the outline it is cut to. */
function spread(g, times = 2) {
  let from = g.values;
  for (let n = 0; n < times; n++) {
    const to = Float32Array.from(from);
    for (let i = 0; i < from.length; i++) {
      if (from[i] === from[i]) continue;
      const c = i % g.columns;
      let sum = 0;
      let count = 0;
      for (const j of [c > 0 ? i - 1 : -1, c < g.columns - 1 ? i + 1 : -1, i - g.columns, i + g.columns]) {
        if (j >= 0 && j < from.length && from[j] === from[j]) { sum += from[j]; count += 1; }
      }
      if (count) to[i] = sum / count;
    }
    from = to;
  }
  return from;
}

/** All but the few largest values: the current right at a contact is not what matters. */
function most(values) {
  const known = Array.from(values).filter((v) => v === v).map(Math.abs).sort((a, b) => a - b);
  return known.length ? known[Math.floor((known.length - 1) * 0.99)] : 0;
}

const offLine = (p, a, b) => {
  const [dx, dy] = [b[0] - a[0], b[1] - a[1]];
  const k = Math.max(0, Math.min(1, ((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / (dx * dx + dy * dy || 1)));
  return Math.hypot(p[0] - a[0] - dx * k, p[1] - a[1] - dy * k);
};
const inside = (shape, [x, y]) => {
  let hit = false;
  for (let i = 0, j = shape.length - 1; i < shape.length; j = i++) {
    const [[xi, yi], [xj, yj]] = [shape[i], shape[j]];
    if (yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi) hit = !hit;
  }
  return hit;
};
const outline = (path, points) => {
  points.forEach(([x, y], i) => (i ? path.lineTo(x, y) : path.moveTo(x, y)));
  path.closePath();
};

export class BoardCanvas {
  constructor(wrap, canvas, overlay, callbacks) {
    this.wrap = wrap;
    this.canvas = canvas;
    this.overlay = overlay;
    this.ctx = canvas.getContext('2d', { alpha: false });
    this.oCtx = overlay.getContext('2d');
    this.cb = callbacks;
    this.base = document.createElement('canvas');
    this._baseCam = null;        // the camera `base` was drawn for, null if it must be drawn again
    this.board = null;
    this.flow = null;
    this.widths = new Map();     // place in the file -> width that is being tried
    this.mode = 'copper';        // 'copper' | 'volts' | 'amps' | 'heat'
    this.layer = 0;
    this.cam = { x: 0, y: 0, scale: 8 };
    this.selected = { part: null, net: null, tracks: null };
    this.mark = null;            // a place that a finding is about
    this.way = null;             // a way over the surface that a finding is about
    this.loop = null;            // { map, outline, layer } of a switching loop
    this.hovered = null;
    this.trackpadPanMode = true;
    this.spaceHeld = false;
    this._spaceUsed = false;
    this._pointerScreen = null;
    this._pan = null;
    this._glide = null;
    this._settle = null;
    this.rightInset = 0;
    this.drawn = 0;              // how often the picture was drawn, for the checks
    this._soon = oncePerFrame(() => { this.render(); this.renderOverlay(); });
    this._overlaySoon = oncePerFrame(() => this.renderOverlay());
    this.ruler = createRuler(this);
    this._bind();
    this.resize();
    new ResizeObserver(() => this.resize()).observe(wrap);
  }

  // -------------------------------------------------------------------------
  // What is drawn
  // -------------------------------------------------------------------------

  setBoard(board) {
    this.board = board;
    this.flow = null;
    this.loop = null;
    this.selected = { part: null, net: null, tracks: null };
    this.mark = null;
    this.way = null;
    this.hovered = null;
    this.ruler.clear();
    if (!board) { this._baseCam = null; return; }
    this.layer = Math.min(this.layer, board.layers.length - 1);
    const loops = closedOutlines(board.edges);
    this._loops = loops;
    this._edge = new Path2D();
    for (const l of loops) outline(this._edge, l);
    this._lines = new Path2D();
    for (const e of board.edges) e.forEach(([x, y], i) => (i ? this._lines.lineTo(x, y) : this._lines.moveTo(x, y)));
    const all = board.edges.length ? board.edges.flat() : board.parts.flatMap((p) => p.corners).concat(board.tracks.map((t) => t.from));
    this.bounds = all.reduce(([x0, y0, x1, y1], [x, y]) => [Math.min(x0, x), Math.min(y0, y), Math.max(x1, x), Math.max(y1, y)], [Infinity, Infinity, -Infinity, -Infinity]);
    this._fills = new Map();     // `net|layer` -> outlines of its zones
    for (const f of board.fills) {
      const key = `${f.net}|${f.layer}`;
      if (!this._fills.has(key)) this._fills.set(key, new Path2D());
      outline(this._fills.get(key), f.outline);
    }
    this._pads = board.layers.map(() => new Path2D());
    this._holes = new Path2D();
    const hole = ([x, y], d) => { this._holes.moveTo(x + d / 2, y); this._holes.arc(x, y, d / 2, 0, Math.PI * 2); };
    for (const p of board.pads) {
      for (const l of p.layers) for (const s of p.shapes) outline(this._pads[l], s);
      if (p.hole) hole(p.at, p.hole);
    }
    this._vias = new Path2D();
    for (const v of board.vias) {
      this._vias.moveTo(v.at[0] + v.size / 2, v.at[1]);
      this._vias.arc(v.at[0], v.at[1], v.size / 2, 0, Math.PI * 2);
      hole(v.at, v.drill);
    }
    this._sortTracks();
    this.fitToView(true);
  }

  /** Tracks of a layer in one path per width: a few strokes instead of thousands. */
  _sortTracks() {
    this._tracks = this.board.layers.map(() => new Map());
    this.board.tracks.forEach((t) => {
      const w = this.widthOf(t);
      const paths = this._tracks[t.layer];
      if (!paths.has(w)) paths.set(w, new Path2D());
      paths.get(w).moveTo(...t.from);
      paths.get(w).lineTo(...t.to);
    });
    this._baseCam = null;
  }

  widthOf(track) { return this.widths.get(track.source) ?? track.width; }

  setWidths(widths) {
    this.widths = widths;
    if (this.board) { this._sortTracks(); this._soon(); }
  }

  /** What the last run sends through the board. Null while that is not known. */
  setFlow(flow) {
    this.flow = flow;
    for (const z of flow?.zones || []) {
      z.volts.wide = spread(z.volts);
      z.amps.wide = spread(z.amps);
    }
    if (flow?.heat) flow.heat.wide = spread(flow.heat);
    this._recolor();
  }

  /** Show where the current of a switching loop goes. `outline` is what a change would add on `layer`. */
  setLoop(loop) {
    this.loop = loop && {
      ...loop,
      grids: new Map(loop.map.layers.map(([layer, values]) => {
        const grid = { ...loop.map, rows: values.length / loop.map.columns, values };
        return [layer, grid];
      })),
      max: loop.max || most(loop.map.layers.flatMap(([, values]) => values.filter((v) => v > 0))) || 1,
    };
    this._recolor();
  }

  setMode(mode) { this.mode = mode; this._recolor(); }

  setLayer(layer) { this.layer = layer; this._recolor(); }

  _recolor() {
    this._pictures = new Map();
    this._baseCam = null;
    this.max = this._fullScale();
    this._soon();
  }

  /** What one track counts as in the current colouring. */
  _trackValue(t, f) {
    if (this.mode === 'volts') return Math.max(Math.abs(f.from), Math.abs(f.to));
    if (this.mode === 'amps') return f.rms / this.widthOf(t);
    const middle = [(t.from[0] + t.to[0]) / 2, (t.from[1] + t.to[1]) / 2];
    return Math.max(f.warming, this.flow.heat ? valueAt(this.flow.heat, middle) || 0 : 0);
  }

  _fullScale() {
    const { flow, mode, board } = this;
    if (!flow || mode === 'copper') return null;
    let max = 0;
    for (const [i, f] of flow.tracks) max = Math.max(max, this._trackValue(board.tracks[i], f) || 0);
    if (mode !== 'heat') for (const z of flow.zones) max = Math.max(max, most(z[mode].values));
    else if (flow.heat) for (const v of flow.heat.values) if (v > max) max = v;
    return max > 0 ? Math.max(max, FLOOR[mode]) : null;
  }

  _picture(grid) {
    let c = this._pictures.get(grid);
    if (c) return c;
    c = document.createElement('canvas');
    c.width = grid.columns;
    c.height = grid.rows;
    const ctx = c.getContext('2d');
    const img = ctx.createImageData(grid.columns, grid.rows);
    const colors = this._colors();
    grid.wide.forEach((v, i) => {
      if (v !== v) return;
      const [r, g, b] = colors[this._step(v)];
      img.data.set([r, g, b, 255], i * 4);
    });
    ctx.putImageData(img, 0, 0);
    this._pictures.set(grid, c);
    return c;
  }

  /** The current of a loop: the more there is, the less can be seen of what is behind it. */
  _loopPicture(grid) {
    let c = this._pictures.get(grid);
    if (c) return c;
    c = document.createElement('canvas');
    c.width = grid.columns;
    c.height = grid.rows;
    const ctx = c.getContext('2d');
    const img = ctx.createImageData(grid.columns, grid.rows);
    const colors = this._colors();
    grid.values.forEach((v, i) => {
      const share = Math.min(1, v / this.loop.max);
      if (share < 0.02) return;
      const [r, g, b] = colors[Math.round((0.25 + 0.75 * share) * (STEPS - 1))];
      img.data.set([r, g, b, Math.round(255 * Math.min(1, 0.25 + 1.5 * share))], i * 4);
    });
    ctx.putImageData(img, 0, 0);
    this._pictures.set(grid, c);
    return c;
  }

  _drawLoop(ctx, t) {
    const { loop, layer, cam } = this;
    const grid = loop.grids.get(layer);
    if (grid) {
      ctx.save();
      ctx.clip(this._edge, 'evenodd');
      ctx.imageSmoothingEnabled = true;
      ctx.drawImage(this._loopPicture(grid), grid.origin[0], grid.origin[1], grid.columns * grid.pitch, grid.rows * grid.pitch);
      ctx.restore();
    }
    if (loop.layer !== layer || !loop.outline?.length) return;
    const path = new Path2D();
    for (const o of loop.outline) outline(path, o);
    ctx.fillStyle = t.select;
    ctx.strokeStyle = t.select;
    ctx.globalAlpha = 0.16;
    ctx.fill(path);
    ctx.globalAlpha = 1;
    ctx.lineWidth = 2 / cam.scale;
    ctx.setLineDash([5 / cam.scale, 4 / cam.scale]);
    ctx.stroke(path);
    ctx.setLineDash([]);
  }

  _colors() {
    const t = tokens();
    if (this._rampOf !== t) { this._rampOf = t; this._ramp = rampColors(t.ramp); }
    return this._ramp;
  }

  _step(v) { return Math.max(0, Math.min(STEPS - 1, Math.round((Math.abs(v) / this.max) * (STEPS - 1)))); }

  // -------------------------------------------------------------------------
  // Drawing
  // -------------------------------------------------------------------------

  resize() {
    const r = this.wrap.getBoundingClientRect();
    const [w, h, dpr] = [Math.floor(r.width), Math.floor(r.height), window.devicePixelRatio || 1];
    if (!w || !h || (w === this.width && h === this.height && dpr === this.dpr)) return;
    Object.assign(this, { width: w, height: h, dpr });
    for (const c of [this.canvas, this.overlay]) { c.width = Math.round(w * dpr); c.height = Math.round(h * dpr); }
    this.base.width = Math.round((w + 2 * MARGIN) * dpr);
    this.base.height = Math.round((h + 2 * MARGIN) * dpr);
    this._baseCam = null;
    if (this._fitted && this.board) this.fitToView(true);
    this.render();
    this.renderOverlay();
  }

  worldToScreen([x, y]) {
    return [(x - this.cam.x) * this.cam.scale + this.width / 2, (y - this.cam.y) * this.cam.scale + this.height / 2];
  }

  screenToWorld(sx, sy) {
    return [(sx - this.width / 2) / this.cam.scale + this.cam.x, (sy - this.height / 2) / this.cam.scale + this.cam.y];
  }

  /** Draw the picture for where the camera is now. */
  _drawBase() {
    const { board, cam, dpr } = this;
    const t = tokens();
    const ctx = this.base.getContext('2d', { alpha: false });
    this._baseCam = { ...cam };
    this._baseTheme = t;
    this.drawn += 1;
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.fillStyle = t.bg;
    ctx.fillRect(0, 0, this.base.width, this.base.height);
    const s = cam.scale * dpr;
    ctx.setTransform(s, 0, 0, s, this.base.width / 2 - cam.x * s, this.base.height / 2 - cam.y * s);
    ctx.lineCap = 'round';
    ctx.lineJoin = 'round';
    const hair = 1 / cam.scale;

    ctx.fillStyle = t.board;
    ctx.fill(this._edge, 'evenodd');
    if (this.mode === 'heat' && this.max && this.flow.heat) this._drawGrid(ctx, this.flow.heat, this._edge);

    const layers = board.layers.map((_, i) => i).filter((i) => i !== this.layer).reverse();
    for (const l of [...layers, this.layer]) this._drawLayer(ctx, t, l, l === this.layer);

    ctx.fillStyle = t.pad;
    ctx.globalAlpha = this.max ? 0.55 : 1;
    ctx.fill(this._pads[this.layer]);
    ctx.fill(this._vias);
    ctx.globalAlpha = 1;
    if (this.loop) this._drawLoop(ctx, t);
    if (this.selected.net != null) this._drawNet(ctx, t, this.selected.net);
    ctx.fillStyle = t.bg;
    ctx.fill(this._holes);

    ctx.strokeStyle = t.edge;
    ctx.lineWidth = 1.5 * hair;
    ctx.stroke(this._lines);
    this._drawParts(ctx, t);
  }

  _drawGrid(ctx, grid, clip) {
    ctx.save();
    ctx.clip(clip, 'evenodd');
    ctx.imageSmoothingEnabled = true;
    ctx.drawImage(this._picture(grid), grid.origin[0], grid.origin[1], grid.columns * grid.pitch, grid.rows * grid.pitch);
    ctx.restore();
  }

  _drawLayer(ctx, t, l, front) {
    const last = this.board.layers.length - 1;
    const plain = this.mode === 'copper' || !this.max;
    const color = !plain ? t.quiet : l === 0 ? t.copper : l === last ? t.back : t.inner;
    // With the board's own warmth behind it, copper is only there to find one's way.
    const strength = (front ? 1 : 0.28) * (this.mode === 'heat' && !plain ? 0.35 : 1);
    ctx.fillStyle = color;
    ctx.strokeStyle = color;
    ctx.globalAlpha = strength * 0.5;
    for (const [key, path] of this._fills) if (key.endsWith(`|${l}`)) ctx.fill(path, 'evenodd');
    ctx.globalAlpha = strength;
    for (const [w, path] of this._tracks[l]) { ctx.lineWidth = w; ctx.stroke(path); }
    ctx.globalAlpha = 1;
    if (plain || !front) return;
    if (this.mode !== 'heat') {
      for (const z of this.flow.zones) if (z.layer === l) this._drawGrid(ctx, z[this.mode], this._fills.get(`${z.net}|${l}`) || this._edge);
    }
    const colors = this._colors();
    for (const [i, f] of this.flow.tracks) {
      const track = this.board.tracks[i];
      if (track.layer !== l) continue;
      ctx.strokeStyle = `rgb(${colors[this._step(this._trackValue(track, f))]})`;
      ctx.lineWidth = this.widthOf(track);
      ctx.beginPath();
      ctx.moveTo(...track.from);
      ctx.lineTo(...track.to);
      ctx.stroke();
    }
  }

  /** The selected net, on every layer. */
  _drawNet(ctx, t, net) {
    ctx.fillStyle = t.select;
    ctx.strokeStyle = t.select;
    this.board.layers.forEach((_, l) => {
      const path = this._fills.get(`${net}|${l}`);
      if (!path) return;
      ctx.globalAlpha = l === this.layer ? 0.22 : 0.08;
      ctx.fill(path, 'evenodd');
      ctx.globalAlpha = l === this.layer ? 0.8 : 0.3;
      ctx.lineWidth = 1 / this.cam.scale;
      ctx.stroke(path);
    });
    for (const track of this.board.tracks) {
      if (track.net !== net) continue;
      ctx.globalAlpha = (this.max ? 0.45 : 0.75) * (track.layer === this.layer ? 1 : 0.4);
      ctx.lineWidth = this.widthOf(track);
      ctx.beginPath();
      ctx.moveTo(...track.from);
      ctx.lineTo(...track.to);
      ctx.stroke();
    }
    ctx.globalAlpha = 0.75;
    for (const p of this.board.pads) {
      if (p.net !== net) continue;
      const path = new Path2D();
      for (const s of p.shapes) outline(path, s);
      ctx.fill(path);
    }
    ctx.globalAlpha = 1;
  }

  _drawParts(ctx, t) {
    const { cam, dpr } = this;
    const back = this.layer > 0 && this.layer === this.board.layers.length - 1;
    ctx.strokeStyle = t.part;
    ctx.lineWidth = 1 / cam.scale;
    for (const p of this.board.parts) {
      ctx.globalAlpha = p.back === back ? 0.6 : 0.15;
      const path = new Path2D();
      outline(path, p.corners);
      ctx.stroke(path);
    }
    // Names in screen pixels, where there is room for them.
    ctx.setTransform(dpr, 0, 0, dpr, this.base.width / 2, this.base.height / 2);
    ctx.font = FONT_UI_BODY;
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    ctx.lineWidth = 3;
    ctx.strokeStyle = t.board;
    ctx.fillStyle = t.ink;
    ctx.globalAlpha = 1;
    for (const p of this.board.parts) {
      if (p.back !== back) continue;
      const [a, b] = [this._boxOf(p.corners), textWidth(ctx, FONT_UI_BODY, p.reference)];
      if (Math.max(a.w, a.h) * cam.scale < b + 2 || a.h * cam.scale < 9) continue;
      const [x, y] = [(a.x + a.w / 2 - cam.x) * cam.scale, (a.y + a.h / 2 - cam.y) * cam.scale];
      ctx.strokeText(p.reference, x, y);
      ctx.fillText(p.reference, x, y);
    }
  }

  _boxOf(points) {
    const xs = points.map((p) => p[0]);
    const ys = points.map((p) => p[1]);
    const [x, y] = [Math.min(...xs), Math.min(...ys)];
    return { x, y, w: Math.max(...xs) - x, h: Math.max(...ys) - y };
  }

  render() {
    const { ctx, cam, dpr } = this;
    if (!this.width) return;
    const t = tokens();
    if (!this.board) {
      ctx.fillStyle = t.bg;
      ctx.fillRect(0, 0, this.canvas.width, this.canvas.height);
      return;
    }
    const from = this._baseCam;
    const ratio = from ? cam.scale / from.scale : 1;
    const [dx, dy] = from ? [(from.x - cam.x) * cam.scale, (from.y - cam.y) * cam.scale] : [0, 0];
    const covers = from && this._baseTheme === t && ratio > 0.5 && ratio < 3
      && Math.abs(dx) <= (this.width / 2 + MARGIN) * ratio - this.width / 2 && Math.abs(dy) <= (this.height / 2 + MARGIN) * ratio - this.height / 2;
    const [w, h] = [this.base.width, this.base.height];
    if (!covers && !(from && this._moving && ratio > 0.5 && ratio < 3 && this._baseTheme === t)) {
      this._drawBase();
      ctx.setTransform(1, 0, 0, 1, 0, 0);
      ctx.drawImage(this.base, -MARGIN * dpr, -MARGIN * dpr);
      return;
    }
    ctx.setTransform(1, 0, 0, 1, 0, 0);
    ctx.fillStyle = t.bg;
    ctx.fillRect(0, 0, this.canvas.width, this.canvas.height);
    ctx.drawImage(this.base, this.canvas.width / 2 + dx * dpr - (w * ratio) / 2, this.canvas.height / 2 + dy * dpr - (h * ratio) / 2, w * ratio, h * ratio);
    if (ratio !== 1) this._settleSoon();
  }

  _settleSoon() {
    clearTimeout(this._settle);
    this._moving = true;
    this._settle = setTimeout(() => { this._moving = false; this._baseCam = null; this._soon(); }, SETTLE_MS);
  }

  renderOverlay() {
    const ctx = this.oCtx;
    if (!this.width) return;
    this.cb.onDrawn?.();
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.clearRect(0, 0, this.width, this.height);
    if (!this.board) return;
    const t = tokens();
    ctx.lineCap = 'round';
    if (this.selected.tracks) {
      for (const [extra, color] of [[4, t.select], [0, t.board]]) {
        ctx.strokeStyle = color;
        for (const i of this.selected.tracks) this._line(ctx, this.board.tracks[i], extra);
      }
      ctx.globalAlpha = 0.6;
      ctx.strokeStyle = t.select;
      for (const i of this.selected.tracks) this._line(ctx, this.board.tracks[i], 0);
      ctx.globalAlpha = 1;
    }
    if (this.selected.part) this._frame(ctx, this.selected.part, t.select, 2);
    if (this.way) this._drawWay(ctx, t);
    if (this.mark) {
      const [x, y] = this.worldToScreen(this.mark);
      ctx.strokeStyle = t.amber;
      ctx.lineWidth = 2;
      ctx.beginPath();
      ctx.arc(x, y, 15, 0, Math.PI * 2);
      ctx.stroke();
    }
    if (this.ruler.on) { this.ruler.draw(ctx, t, (lines, at) => this._note(ctx, t, lines, at)); return; }
    const h = this.hovered;
    if (!h || !this._pointerScreen || this._pan) return;
    if (h.part && h.part !== this.selected.part) this._frame(ctx, h.part, t.dim, 1);
    if (h.track != null && !this.selected.tracks?.includes(h.track)) {
      ctx.strokeStyle = t.select;
      this._line(ctx, this.board.tracks[h.track], 2);
    }
    const lines = this.cb.describe(h);
    if (lines.length) this._note(ctx, t, lines);
  }

  _line(ctx, track, extra) {
    ctx.lineWidth = Math.max(1.5, this.widthOf(track) * this.cam.scale) + extra;
    ctx.beginPath();
    ctx.moveTo(...this.worldToScreen(track.from));
    ctx.lineTo(...this.worldToScreen(track.to));
    ctx.stroke();
  }

  /** Solid on the front, dashed on the back, with a dot at each end. */
  _drawWay(ctx, t) {
    const at = this.way.map((p) => this.worldToScreen(p.at));
    for (const [width, color] of [[6, t.bg], [2.5, t.amber]]) {
      ctx.lineWidth = width;
      ctx.strokeStyle = color;
      at.slice(1).forEach(([x, y], i) => {
        ctx.setLineDash(this.way[i].back && this.way[i + 1].back ? [6, 6] : []);
        ctx.beginPath();
        ctx.moveTo(...at[i]);
        ctx.lineTo(x, y);
        ctx.stroke();
      });
    }
    ctx.setLineDash([]);
    ctx.fillStyle = t.amber;
    for (const [x, y] of [at[0], at.at(-1)]) { ctx.beginPath(); ctx.arc(x, y, 4.5, 0, Math.PI * 2); ctx.fill(); }
  }

  _frame(ctx, reference, color, width) {
    const p = this.partNamed(reference);
    if (!p) return;
    ctx.strokeStyle = color;
    ctx.lineWidth = width;
    ctx.beginPath();
    p.corners.map((c) => this.worldToScreen(c)).forEach(([x, y], i) => (i ? ctx.lineTo(x, y) : ctx.moveTo(x, y)));
    ctx.closePath();
    ctx.stroke();
  }

  /** What is under the pointer, beside it. */
  _note(ctx, t, lines, [sx, sy] = [this._pointerScreen.sx, this._pointerScreen.sy]) {
    const fonts = [FONT_UI_BODY, FONT_MONO_BODY];
    const w = Math.ceil(Math.max(...lines.map((l, i) => textWidth(ctx, fonts[Math.min(i, 1)], l)))) + 18;
    const h = lines.length * 16 + 10;
    const x = sx + 16 + w > this.width - this.rightInset ? sx - w - 12 : sx + 16;
    const y = Math.max(6, Math.min(this.height - h - 6, sy + 14));
    ctx.fillStyle = t.hud;
    ctx.strokeStyle = t.rule;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.roundRect(Math.round(x) + 0.5, Math.round(y) + 0.5, w, h, 6);
    ctx.fill();
    ctx.stroke();
    ctx.textAlign = 'left';
    ctx.textBaseline = 'middle';
    lines.forEach((l, i) => {
      ctx.font = fonts[Math.min(i, 1)];
      ctx.fillStyle = i ? t.dim : t.ink;
      ctx.fillText(l, Math.round(x) + 9, Math.round(y) + 13 + i * 16);
    });
  }

  // -------------------------------------------------------------------------
  // Finding things
  // -------------------------------------------------------------------------

  /** Middle of a part, or of the longest track of a net with its layer. Null if neither is on the board. */
  placeOf({ part = null, net = null }) {
    const p = part && this.partNamed(part);
    if (p) { const b = this._boxOf(p.corners); return { at: [b.x + b.w / 2, b.y + b.h / 2], layer: null }; }
    const long = (t) => Math.hypot(t.to[0] - t.from[0], t.to[1] - t.from[1]);
    const n = net ? this.board?.schematic_nets.indexOf(net) ?? -1 : -1;
    if (n < 0) return null;
    const best = this.board.tracks.reduce((a, t) => (t.net === n && (!a || long(t) > long(a)) ? t : a), null);
    return best && { at: [(best.from[0] + best.to[0]) / 2, (best.from[1] + best.to[1]) / 2], layer: best.layer };
  }

  partNamed(reference) { return this.board?.parts.find((p) => p.reference === reference); }

  /** What is at a point of the window: a pad's part, a track, a part, or the net of a zone. */
  hitTest(sx, sy) {
    const { board, layer } = this;
    if (!board) return null;
    const at = this.screenToWorld(sx, sy);
    const reach = 3 / this.cam.scale;
    const pad = board.pads.find((p) => p.layers.includes(layer) && p.shapes.some((s) => inside(s, at)));
    if (pad) return { part: pad.reference, pin: pad.number, net: pad.net, at };
    let best = null;
    board.tracks.forEach((t, i) => {
      if (t.layer !== layer) return;
      const d = offLine(at, t.from, t.to) - this.widthOf(t) / 2;
      if (d < reach && (!best || d < best.d)) best = { d, i };
    });
    if (best) return { track: best.i, net: board.tracks[best.i].net, at };
    const via = board.vias.find((v) => Math.hypot(v.at[0] - at[0], v.at[1] - at[1]) < v.size / 2 + reach);
    if (via) return { via: true, net: via.net, at };
    const back = layer > 0 && layer === board.layers.length - 1;
    const parts = board.parts.filter((p) => p.back === back && inside(p.corners, at)).map((p) => ({ p, b: this._boxOf(p.corners) }));
    parts.sort((a, b) => a.b.w * a.b.h - b.b.w * b.b.h);
    if (parts.length) return { part: parts[0].p.reference, net: null, at };
    for (const [key, path] of this._fills) {
      const [net, l] = key.split('|').map(Number);
      if (l === layer && this._isIn(path, at)) return { zone: true, net, at };
    }
    return null;
  }

  _isIn(path, [x, y]) {
    this.oCtx.save();
    this.oCtx.setTransform(1, 0, 0, 1, 0, 0);
    const hit = this.oCtx.isPointInPath(path, x, y, 'evenodd');
    this.oCtx.restore();
    return hit;
  }

  setRuler(on) {
    this.ruler.set(on);
    this.hovered = null;
    this.canvas.style.cursor = on ? 'crosshair' : '';
    this._overlaySoon();
  }

  select({ part = null, net = null, tracks = null }) {
    if (this.selected.net !== net) this._baseCam = null;
    this.selected = { part, net, tracks };
    this.mark = null;
    this.way = null;
    this._soon();
  }

  /** Where the selection is in the window, for placing the inspector. */
  selectionBox() {
    const { part, tracks } = this.selected;
    const points = part ? this.partNamed(part)?.corners : tracks?.flatMap((i) => [this.board.tracks[i].from, this.board.tracks[i].to]);
    return points?.length ? this._boxOf(points.map((p) => this.worldToScreen(p))) : null;
  }

  // -------------------------------------------------------------------------
  // Moving
  // -------------------------------------------------------------------------

  _clamp(scale) {
    const [x0, y0, x1, y1] = this.bounds || [0, 0, 100, 100];
    const fit = Math.min(this.width / (x1 - x0 || 1), this.height / (y1 - y0 || 1));
    return Math.max(fit * 0.3, Math.min(400, scale));
  }

  _goTo(cam, instant = false) {
    cancelAnimationFrame(this._glide);
    const to = { ...cam, scale: this._clamp(cam.scale) };
    if (instant || document.body.classList.contains('reduced-motion')) { this.cam = to; this._baseCam = null; this._soon(); return; }
    const [from, start] = [{ ...this.cam }, performance.now()];
    const step = (now) => {
      const k = Math.min(1, (now - start) / GLIDE_MS);
      const e = 1 - (1 - k) ** 3;
      const scale = from.scale * (to.scale / from.scale) ** e;
      this.cam = { x: from.x + (to.x - from.x) * e, y: from.y + (to.y - from.y) * e, scale };
      this._settleSoon();
      this.render();
      this.renderOverlay();
      if (k < 1) this._glide = requestAnimationFrame(step);
    };
    this._glide = requestAnimationFrame(step);
  }

  fitToView(instant = false) {
    if (!this.board || !this.width) { this._fitted = true; return; }
    const [x0, y0, x1, y1] = this.bounds;
    const scale = Math.min((this.width - this.rightInset - 60) / (x1 - x0 || 1), (this.height - 110) / (y1 - y0 || 1));
    this._goTo({ x: (x0 + x1) / 2 + this.rightInset / 2 / scale, y: (y0 + y1) / 2 + 22 / scale, scale }, instant);
    this._fitted = true;
  }

  /** Show a place, close enough to see it. */
  showPlace([x, y], span = 14) {
    this._fitted = false;
    const scale = Math.max(this.cam.scale, Math.min(this.width, this.height) / span);
    this._goTo({ x, y, scale });
  }

  /** Move only if the selection is out of sight or too small to see. */
  bringIntoView() {
    const b = this.selectionBox();
    if (!b) return;
    const right = this.width - this.rightInset;
    const seen = b.x > 8 && b.y > 8 && b.x + b.w < right - 8 && b.y + b.h < this.height - 60;
    if (seen && Math.max(b.w, b.h) > 16) return;
    const [x, y] = this.screenToWorld(b.x + b.w / 2, b.y + b.h / 2);
    this.showPlace([x, y], Math.max(14, (Math.max(b.w, b.h) / this.cam.scale) * 1.6));
  }

  zoomToSelected() {
    const b = this.selectionBox();
    if (!b) return;
    const [x, y] = this.screenToWorld(b.x + b.w / 2, b.y + b.h / 2);
    this._fitted = false;
    this._goTo({ x, y, scale: this.cam.scale * Math.min(this.width / (b.w * 2.5 || 1), this.height / (b.h * 2.5 || 1)) });
  }

  zoomBy(factor, sx = this.width / 2, sy = this.height / 2) {
    cancelAnimationFrame(this._glide);
    const [x, y] = this.screenToWorld(sx, sy);
    const scale = this._clamp(this.cam.scale * factor);
    this.cam = { x: x - (sx - this.width / 2) / scale, y: y - (sy - this.height / 2) / scale, scale };
    this._fitted = false;
    this._settleSoon();
    this._soon();
  }

  setSpaceHeld(held) {
    if (held === this.spaceHeld) return;
    this.spaceHeld = held;
    if (held) this._spaceUsed = false;
    this.canvas.style.cursor = held ? 'grab' : '';
  }

  cancelDrag() {
    if (!this._pan?.moved) return false;
    this.cam = this._pan.cam;
    this._pan = null;
    this._soon();
    return true;
  }

  _bind() {
    const cv = this.canvas;
    const at = (e) => { const r = cv.getBoundingClientRect(); return [e.clientX - r.left, e.clientY - r.top]; };
    cv.addEventListener('pointerdown', (e) => {
      if (e.button === 2 || !this.board) return;
      const [x, y] = at(e);
      cancelAnimationFrame(this._glide);
      this._pan = { x, y, cam: { ...this.cam }, moved: false, click: e.button === 0 && !this.spaceHeld };
      if (this.spaceHeld) this._spaceUsed = true;
      cv.setPointerCapture(e.pointerId);
    });
    cv.addEventListener('pointermove', (e) => {
      const [x, y] = at(e);
      this._pointerScreen = { sx: x, sy: y };
      if (this.ruler.on && !this._pan?.moved && this.board) { this.ruler.move(x, y, e.shiftKey); cv.style.cursor = 'crosshair'; }
      const p = this._pan;
      if (p) {
        if (!p.moved && Math.hypot(x - p.x, y - p.y) < CLICK_SLOP_PX) return;
        p.moved = true;
        this._fitted = false;
        this.cam = { ...this.cam, x: p.cam.x - (x - p.x) / this.cam.scale, y: p.cam.y - (y - p.y) / this.cam.scale };
        cv.style.cursor = 'grabbing';
        this._soon();
        return;
      }
      this._hoverSoon ??= oncePerFrame(() => {
        if (!this._pointerScreen) return;
        if (this.ruler.on) { this.renderOverlay(); return; }
        const was = this.hovered;
        this.hovered = this.hitTest(this._pointerScreen.sx, this._pointerScreen.sy);
        if (!this.spaceHeld) cv.style.cursor = this.hovered ? 'pointer' : '';
        if (was || this.hovered) this.renderOverlay();
      });
      this._hoverSoon();
    });
    const end = (e) => {
      const p = this._pan;
      this._pan = null;
      cv.style.cursor = this.spaceHeld ? 'grab' : this.ruler.on ? 'crosshair' : '';
      if (p && !p.moved && p.click && e.type === 'pointerup' && this.ruler.on) { this.ruler.click(...at(e), e.shiftKey); this._overlaySoon(); return; }
      if (p && !p.moved && p.click && e.type === 'pointerup') this.cb.onPick(this.hitTest(...at(e)), e);
    };
    cv.addEventListener('pointerup', end);
    cv.addEventListener('pointercancel', end);
    cv.addEventListener('pointerleave', () => { this._pointerScreen = null; this.hovered = null; this._overlaySoon(); });
    cv.addEventListener('wheel', (e) => {
      if (!this.board) return;
      e.preventDefault();
      const [x, y] = at(e);
      if (this.trackpadPanMode && !e.ctrlKey && !e.metaKey) {
        const { dx, dy } = wheelPixels(e);
        this.cam = { ...this.cam, x: this.cam.x + dx / this.cam.scale, y: this.cam.y + dy / this.cam.scale };
        this._fitted = false;
        this._soon();
      } else this.zoomBy(wheelZoomFactor(e), x, y);
    }, { passive: false });
    cv.addEventListener('dblclick', (e) => { if (!this.ruler.on && !this.hitTest(...at(e))) this.fitToView(); });
  }
}
