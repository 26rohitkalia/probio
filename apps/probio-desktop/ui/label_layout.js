/**
 * Places schematic text so labels never cover each other or another part.
 * Pure geometry: rects are { x, y, w, h } in any one pixel space.
 *
 * item = { id, candidates: [{ rects: [rect…], … }], owner?, required? }
 *   candidates  preferred position first
 *   owner       obstacle id the label belongs to, which it may touch
 *   candidates[n].drawn   where the user put it, which wires don't count against
 *   required    always shown, in the least crowded spot, even if nothing is free
 * Items are placed in order, so earlier ones win the space.
 */
const CELL = 64;
const WIRE_COST = 3; // crossing a wire is worse than using the next candidate or two

const overlaps = (a, b) => a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;

function createGrid() {
  const cells = new Map();
  const eachCell = (r, fn) => {
    for (let cx = Math.floor(r.x / CELL); cx <= Math.floor((r.x + r.w) / CELL); cx++) {
      for (let cy = Math.floor(r.y / CELL); cy <= Math.floor((r.y + r.h) / CELL); cy++) fn(`${cx},${cy}`);
    }
  };
  return {
    add(rect, id) {
      const entry = { rect, id };
      eachCell(rect, (k) => { if (cells.has(k)) cells.get(k).push(entry); else cells.set(k, [entry]); });
    },
    hits(rect, ignoreId) {
      const found = new Set();
      eachCell(rect, (k) => {
        for (const e of cells.get(k) || []) if ((ignoreId == null || e.id !== ignoreId) && overlaps(rect, e.rect)) found.add(e);
      });
      return found.size;
    },
  };
}

/** Map of item id -> chosen candidate index. Items with no free position are left out. */
export function placeLabels(items, obstacles = [], wires = []) {
  const solid = createGrid();
  const lines = createGrid();
  for (const o of obstacles) solid.add(o.rect, o.id);
  for (const w of wires) lines.add(w, null);

  const placed = new Map();
  for (const item of items) {
    let best = -1;
    let bestCost = Infinity;
    for (let i = 0; i < item.candidates.length; i++) {
      let blocked = 0;
      let cost = i;
      for (const r of item.candidates[i].rects) {
        blocked += solid.hits(r, item.owner);
        if (!item.candidates[i].drawn) cost += lines.hits(r) * WIRE_COST;
      }
      if (blocked && !item.required) continue;
      cost += blocked * 1000;
      if (cost < bestCost) { best = i; bestCost = cost; }
      if (bestCost <= i) break; // nothing later can beat it
    }
    if (best < 0) continue;
    placed.set(item.id, best);
    for (const r of item.candidates[best].rects) solid.add(r, `label:${item.id}`);
  }
  return placed;
}
