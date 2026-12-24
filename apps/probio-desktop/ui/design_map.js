/** Questions about the whole design, across sheets and across the units of a chip. */

/** `c` is another drawn unit of the chip `comp` belongs to. Parts not numbered yet (`U?`) never are. */
export function isOtherUnit(c, comp) {
  return !!c.part && c.part === comp.part && c.unit !== comp.unit && !/[?#]/.test(c.part);
}

/** The sheet is `path` itself or lies somewhere inside it. */
export const isWithin = (sheet, path) => path === '/' || sheet === path || String(sheet).startsWith(`${path}/`);

/**
 * Every sheet a net reaches, top sheet first, then by name: `{ path, name, pins: [{ comp, number, name }], drawn }`.
 * `drawn` is false where the net only touches a pin and has no wire of its own.
 */
export function netPlaces(schematic, net) {
  const views = [{ path: '/', name: 'Top sheet', wires: schematic.wires, labels: schematic.labels }, ...[...(schematic.sub_sheets || [])].sort((a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }))];
  const byId = new Map(schematic.components.map((c) => [c.id, c]));
  const pins = new Map();
  for (const pin of schematic.pins) {
    if (pin.net !== net.id) continue;
    const comp = byId.get(pin.component);
    if (!comp || String(comp.part || comp.reference).startsWith('#')) continue;
    const path = comp.sheet_path || '/';
    if (!pins.has(path)) pins.set(path, []);
    pins.get(path).push({ comp, id: pin.id, number: pin.number, name: pin.name });
  }
  return views
    .map((v) => ({
      path: v.path,
      name: v.name,
      drawn: (v.wires || []).some((w) => w.net === net.id) || (v.labels || []).some((l) => l.net === net.id),
      pins: (pins.get(v.path) || []).sort((a, b) => a.comp.reference.localeCompare(b.comp.reference, undefined, { numeric: true })),
    }))
    .filter((p) => p.drawn || p.pins.length);
}

/** What a sheet box should warn about: the marks of every part inside it, at any depth. */
export function marksInside(path, badges, sheetOf) {
  const inside = badges.filter((b) => isWithin(sheetOf(b.compId), path));
  return { count: inside.length, severity: inside.some((b) => b.severity === 'err') ? 'err' : 'warn', badges: inside };
}

const centre = (c) => [(c.bbox_min[0] + c.bbox_max[0]) / 2, (c.bbox_min[1] + c.bbox_max[1]) / 2];

/** The part an arrow key goes to: near, and more ahead than to the side. `dir` is [1, 0] for right, [0, 1] for down. */
export function partToward(parts, from, [dx, dy]) {
  const [x, y] = centre(from);
  let best = null;
  let least = Infinity;
  for (const c of parts) {
    if (c.id === from.id) continue;
    const [cx, cy] = centre(c);
    const ahead = (cx - x) * dx + (cy - y) * dy;
    const aside = Math.abs((cx - x) * dy) + Math.abs((cy - y) * dx);
    if (ahead <= 0 || aside > ahead * 2) continue;
    const cost = ahead + aside * 2;
    if (cost < least) { least = cost; best = c; }
  }
  return best;
}

/** The next part by name (R2 after R1, R10 after R9), wrapping round. */
export function partAfter(parts, from, step = 1) {
  const sorted = [...parts].sort((a, b) => a.reference.localeCompare(b.reference, 'en', { numeric: true }));
  const at = sorted.findIndex((c) => c.id === from.id);
  return sorted[(at + step + sorted.length) % sorted.length] ?? null;
}
