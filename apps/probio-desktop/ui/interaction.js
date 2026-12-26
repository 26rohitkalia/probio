/**
 * Pure interaction rules shared by the workbench: camera math, wheel normalisation, keyboard map, saved layout.
 * No DOM access here, so every rule is covered by `node --test apps/probio-desktop/ui-tests/*.test.mjs`.
 */

// ---------------------------------------------------------------------------
// Camera: screen = (world - cam) * scale + viewport / 2
// ---------------------------------------------------------------------------
export const MIN_SCALE = 0.2;
export const MAX_SCALE = 28;
/** Pointer travel (px) below which a press counts as a click, not a drag. */
export const CLICK_SLOP_PX = 4;

export const clampScale = (s) => Math.max(MIN_SCALE, Math.min(MAX_SCALE, s));

/** World point currently under a screen point, remembered so a zoom can keep it there. */
export function zoomAnchor(cam, sx, sy, width, height) {
  return {
    sx,
    sy,
    wx: (sx - width / 2) / cam.scale + cam.x,
    wy: (sy - height / 2) / cam.scale + cam.y,
  };
}

/** Camera that shows `anchor` at its original screen point for any `scale`. */
export function cameraAtAnchor(anchor, scale, width, height) {
  return {
    x: anchor.wx - (anchor.sx - width / 2) / scale,
    y: anchor.wy - (anchor.sy - height / 2) / scale,
    scale,
  };
}

/** Camera that keeps drawn content still on screen when its viewport moves or resizes (e.g. a drawer opens). */
export function pinCamera(cam, prev, next) {
  return {
    x: cam.x + (next.left + next.width / 2 - prev.left - prev.width / 2) / cam.scale,
    y: cam.y + (next.top + next.height / 2 - prev.top - prev.height / 2) / cam.scale,
    scale: cam.scale,
  };
}

// ---------------------------------------------------------------------------
// Wheel & trackpad
// ---------------------------------------------------------------------------
/** Wheel delta in CSS pixels whatever unit the device reports (pixel, line or page). */
export function wheelPixels(e) {
  const unit = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? 400 : 1;
  return { dx: (e.deltaX || 0) * unit, dy: (e.deltaY || 0) * unit };
}

/** Zoom factor proportional to travel. Pinch arrives as ctrl+wheel with much smaller deltas. */
export function wheelZoomFactor(e) {
  const dy = Math.max(-120, Math.min(120, wheelPixels(e).dy));
  return Math.exp(-dy * (e.ctrlKey ? 0.01 : 0.0022));
}

/** Turns a stream of small wheel deltas into whole steps, so one gesture never fires dozens of edits. */
export function createStepAccumulator(pxPerStep = 40) {
  let acc = 0;
  return (dy) => {
    if (acc !== 0 && Math.sign(dy) !== Math.sign(acc)) acc = 0;
    acc += dy;
    const steps = Math.trunc(acc / pxPerStep);
    acc -= steps * pxPerStep;
    return steps === 0 ? 0 : -steps; // wheel up (negative delta) = increase
  };
}

// ---------------------------------------------------------------------------
// Keyboard map
// ---------------------------------------------------------------------------
const COMMAND_KEYS = {
  '.': 'stop', enter: 'run', o: 'open', b: 'toggle-left', i: 'toggle-right', k: 'palette', f: 'find-part',
  ',': 'settings', 1: 'view-bench', '\\': 'view-split', 3: 'view-analysis',
  '=': 'zoom-in', '+': 'zoom-in', '-': 'zoom-out', _: 'zoom-out', 0: 'zoom-fit',
};
const PLAIN_KEYS = {
  g: 'toggle-board', m: 'ruler', pageup: 'layer-up', pagedown: 'layer-down', k: 'show-in-kicad', b: 'toggle-bias', l: 'toggle-flow', v: 'probe-mode', f: 'fit', z: 'zoom-selection', w: 'toggle-wipe',
  '[': 'pop-zoom', '\\': 'peek', '?': 'shortcuts', delete: 'remove', backspace: 'remove',
};

const ARROW_KEYS = { arrowleft: 'part-left', arrowright: 'part-right', arrowup: 'part-up', arrowdown: 'part-down' };

/**
 * Action id for a key press, or null when the app should leave the key alone.
 * Rules: Esc always works · an open dialog owns the keyboard · text fields keep typing keys ·
 * single-letter shortcuts never fire with ⌘/⌃/⌥ held.
 */
export function shortcutFor(e, { inInput = false, modalOpen = false, onControl = false } = {}) {
  if (e.isComposing) return null;
  const key = String(e.key).toLowerCase();
  if (key === 'escape') return 'escape';
  if (modalOpen) return null;
  if (key === 'f5') return 'run';

  if (e.metaKey || e.ctrlKey) {
    if (e.altKey) return null;
    if (key === 'z') return inInput ? null : e.shiftKey ? 'redo' : 'undo';
    if (key === 'c' && !e.shiftKey) return inInput ? null : 'copy';
    if (e.shiftKey && key === 'd') return 'bypass';
    if (e.shiftKey && key === 's') return 'snapshot';
    if (e.shiftKey && key !== '+' && key !== '_') return null;
    return COMMAND_KEYS[key] || null;
  }
  if (e.altKey) {
    // `code`, not `key`: macOS turns ⌥E into a dead accent key.
    if (key === 'enter') return 'review-diff';
    if (!inInput && (key === 'arrowup' || key === 'backspace')) return 'sheet-up';
    return e.code === 'KeyE' && !inInput ? 'energy' : null;
  }
  if (inInput) return null;
  if (e.code === 'Space') return onControl ? null : 'space'; // a focused button keeps its own Space
  if (key === 'tab') return onControl ? null : e.shiftKey ? 'previous-part' : 'next-part';
  if (ARROW_KEYS[key]) return e.shiftKey ? null : ARROW_KEYS[key];
  if (/^[\d.+\-*/]$/.test(key)) return 'type-value';
  return PLAIN_KEYS[key] || null;
}

// ---------------------------------------------------------------------------
// Saved layout & preferences
// ---------------------------------------------------------------------------
export const PREFS_KEY = 'probio.ui';
const oneOf = (...vals) => (v) => vals.includes(v);
const between = (lo, hi) => (v) => Number.isFinite(v) && v >= lo && v <= hi;
const bool = (v) => typeof v === 'boolean';
const PREF_RULES = {
  theme: oneOf('obsidian', 'graphite', 'light'),
  uiScale: oneOf(0.9, 1, 1.15),
  viewMode: oneOf('bench', 'split', 'analysis'),
  activeRail: oneOf('probes', 'instruments', 'review', 'runs', 'calc'),
  leftOpen: bool,
  leftWidth: between(200, 420),
  rightWidth: between(200, 420),
  scopeHeight: between(150, 4000),
  splitFraction: between(0.22, 0.78),
  inspectorPinned: bool,
  channelsCollapsed: bool,
  trackpadPan: bool,
  voltageColors: bool,
  reducedMotion: bool,
  highContrast: bool,
};

/** Nets KiCad gave no name, on the top sheet (`Net_4`) or a sub-sheet (`CH1_Net_4`). */
export const isUnnamedNet = (name) => /(^|_)Net_\d+(_\d+)?$/.test(name);

/** Saved preferences with unknown or out-of-range values dropped, so a bad entry can't break the layout. */
export function loadPrefs(storage) {
  let raw = {};
  try { raw = JSON.parse(storage.getItem(PREFS_KEY)) || {}; } catch (_) {}
  const out = {};
  for (const [k, ok] of Object.entries(PREF_RULES)) if (ok(raw[k])) out[k] = raw[k];
  return out;
}

export function savePrefs(storage, patch) {
  const next = { ...loadPrefs(storage), ...patch };
  try { storage.setItem(PREFS_KEY, JSON.stringify(next)); } catch (_) {}
  return next;
}
