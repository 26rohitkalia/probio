/**
 * What Probio remembers about projects between launches: the last one open, a recent list, and per project
 * the probes, analysis, sheet and unsynced edits. Pure functions over a `localStorage`-like store.
 */
export const SESSION_KEY = 'probio.session';
export const MAX_RECENTS = 8;

const isText = (v) => typeof v === 'string' && v.length > 0;
const positive = (v) => (Number.isFinite(v) && v > 0 ? v : undefined);

export function loadSession(storage) {
  let raw = null;
  try { raw = JSON.parse(storage.getItem(SESSION_KEY)); } catch (_) {}
  const recents = (Array.isArray(raw?.recents) ? raw.recents : [])
    .filter((r) => isText(r?.path) && isText(r?.title))
    .map(({ path, title, view }) => ({ path, title, view: view && typeof view === 'object' ? view : {} }));
  const last = isText(raw?.last?.path) ? { path: raw.last.path } : isText(raw?.last?.demo) ? { demo: raw.last.demo } : null;
  return { last, recents };
}

function store(storage, session) {
  try { storage.setItem(SESSION_KEY, JSON.stringify(session)); } catch (_) {}
  return session;
}

/** Record that a built-in circuit (`{ demo }`) or a project (`{ path, title }`) is now open. */
export function markOpened(storage, { demo, path, title }) {
  const s = loadSession(storage);
  if (!path) return store(storage, { ...s, last: { demo } });
  const known = s.recents.find((r) => r.path === path);
  const recents = [{ path, title, view: known?.view ?? {} }, ...s.recents.filter((r) => r.path !== path)].slice(0, MAX_RECENTS);
  return store(storage, { last: { path }, recents });
}

export function saveView(storage, path, view) {
  const s = loadSession(storage);
  return store(storage, { ...s, recents: s.recents.map((r) => (r.path === path ? { ...r, view } : r)) });
}

export function forgetProject(storage, path) {
  const s = loadSession(storage);
  return store(storage, { last: s.last?.path === path ? null : s.last, recents: s.recents.filter((r) => r.path !== path) });
}

/** The parts of a saved view that still make sense for the schematic as it is now. */
export function restoreView(view, schematic) {
  const nets = new Set(schematic.nets.map((n) => n.name));
  const probes = (Array.isArray(view?.probes) ? view.probes : []).filter((n) => nets.has(n));
  const edits = [];
  let droppedEdits = 0;
  for (const e of Array.isArray(view?.edits) ? view.edits : []) {
    // Copies of a reused sheet share a uuid, so the reference is needed too.
    const part = schematic.components.find((c) => c.uuid === e.uuid && (c.reference === e.reference || c.part === e.reference));
    // An edit only applies to the value it was made on. If the file changed since, the file wins.
    if (part && part.value === e.from && isText(e.to)) edits.push({ id: part.id, value: e.to });
    else droppedEdits += 1;
  }
  return {
    // null: nothing usable was saved, keep the project's defaults. An empty list is a real choice.
    probes: Array.isArray(view?.probes) && (probes.length || !view.probes.length) ? probes : null,
    analysis: ['tran', 'ac', 'op'].includes(view?.analysis) ? view.analysis : undefined,
    stopS: positive(view?.stopS),
    acStartHz: positive(view?.acStartHz),
    acStopHz: positive(view?.acStopHz),
    wires: view?.wires === true,
    sheet: (schematic.sub_sheets || []).some((v) => v.path === view?.sheet) ? view.sheet : '/',
    // Signals and supplies added for the simulation, where the net still exists.
    added: (Array.isArray(view?.added) ? view.added : []).filter((s) => isText(s?.id) && nets.has(s.net_name) && s.element?.kind),
    edits,
    droppedEdits,
    firmware: (Array.isArray(view?.firmware) ? view.firmware : []).flatMap((f) => {
      const chip = schematic.components.find((c) => c.uuid === f?.uuid && c.reference === f.reference);
      return chip && isText(f.path) ? [{ id: chip.id, path: f.path }] : [];
    }),
    senses: (Array.isArray(view?.senses) ? view.senses : []).flatMap((s) => {
      const chip = schematic.components.find((c) => c.uuid === s?.uuid && c.reference === s.reference);
      const values = Object.entries(s?.values || {}).filter(([, v]) => Number.isFinite(v));
      return chip && values.length ? [{ id: chip.id, values: Object.fromEntries(values) }] : [];
    }),
    widths: isText(view?.widths?.hash) && Array.isArray(view.widths.edits) ? view.widths : undefined,
  };
}
