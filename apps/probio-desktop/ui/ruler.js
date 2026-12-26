/** Distances on the board, between any two points or the pads, vias and tracks they are at. */

const SNAP_PX = 9;

/** The nearest place worth measuring from: the middle of a pad or via, the end of a track, a corner of the board. */
export function snap(board, [x, y], layer, reach) {
  let best = null;
  const offer = (at, what) => {
    const d = Math.hypot(at[0] - x, at[1] - y);
    if (d <= reach && (!best || d < best.d - 1e-9)) best = { d, at, what };
  };
  for (const p of board.pads) if (p.layers.includes(layer)) offer(p.at, `${p.reference} pin ${p.number}`);
  for (const v of board.vias) offer(v.at, 'via');
  for (const t of board.tracks) if (t.layer === layer) { offer(t.from, 'track'); offer(t.to, 'track'); }
  for (const e of board.edges) for (const p of e) offer(p, 'board edge');
  return best ? { at: best.at, what: best.what } : { at: [x, y], what: '' };
}

/** `to` moved onto the nearest of eight directions from `from`. */
export function straight(from, to) {
  const [dx, dy] = [to[0] - from[0], to[1] - from[1]];
  const angle = Math.round(Math.atan2(dy, dx) / (Math.PI / 4)) * (Math.PI / 4);
  const [cos, sin] = [Math.cos(angle), Math.sin(angle)];
  const along = dx * cos + dy * sin;
  return [from[0] + along * cos, from[1] + along * sin];
}

const mm = (v) => `${v.toFixed(3).replace(/(\.\d\d)0$/, '$1')} mm`;

/** Lines that say how far apart two points are. */
export function measured({ from, to, names = ['', ''] }) {
  const [dx, dy] = [Math.abs(to[0] - from[0]), Math.abs(to[1] - from[1])];
  const d = Math.hypot(dx, dy);
  const ends = names.filter(Boolean).join(' to ');
  return [mm(d), `${(d / 0.0254).toFixed(1)} mil`, ...(dx > 0.0005 && dy > 0.0005 ? [`X ${mm(dx)} · Y ${mm(dy)}`] : []), ...(ends ? [ends] : [])];
}

export function createRuler(canvas) {
  let on = false;
  let from = null;  // { at, what }
  let to = null;
  let isFixed = false;
  let isStraight = false;

  const find = (sx, sy) => {
    const at = canvas.screenToWorld(sx, sy);
    const near = snap(canvas.board, at, canvas.layer, SNAP_PX / canvas.cam.scale);
    return isStraight && from && !isFixed ? { at: straight(from.at, near.at), what: '' } : near;
  };

  return {
    get on() { return on; },
    /** What is measured, or null. */
    get result() { return from && to ? { from: from.at, to: to.at, names: [from.what, to.what], isFixed } : null; },
    set(next) { on = next; from = to = null; isFixed = false; },
    move(sx, sy, shift) {
      isStraight = shift;
      if (isFixed) return;
      to = find(sx, sy);
    },
    click(sx, sy, shift) {
      isStraight = shift;
      if (!from || isFixed) { isFixed = false; from = null; from = find(sx, sy); to = from; } else { to = find(sx, sy); isFixed = true; }
    },
    /** Forget the measurement. False if there was none. */
    clear() {
      if (!from) return false;
      from = to = null;
      isFixed = false;
      return true;
    },
    draw(ctx, t, note) {
      if (!on || !to) return;
      const b = canvas.worldToScreen(to.at);
      const a = from ? canvas.worldToScreen(from.at) : b;
      ctx.strokeStyle = t.select;
      ctx.lineCap = 'butt';
      ctx.lineWidth = 1.5;
      ctx.beginPath();
      const length = Math.hypot(b[0] - a[0], b[1] - a[1]);
      if (length > 1) {
        const [nx, ny] = [-(b[1] - a[1]) / length, (b[0] - a[0]) / length];
        ctx.moveTo(...a); ctx.lineTo(...b);
        for (const [x, y] of [a, b]) { ctx.moveTo(x - nx * 6, y - ny * 6); ctx.lineTo(x + nx * 6, y + ny * 6); }
      }
      for (const [end, [x, y]] of [[from, a], [to, b]]) if (end?.what) { ctx.moveTo(x + 5, y); ctx.arc(x, y, 5, 0, Math.PI * 2); }
      ctx.stroke();
      if (from) note(measured({ from: from.at, to: to.at, names: [from.what, to.what] }), b);
      else if (to.what) note([to.what], b);
    },
  };
}
