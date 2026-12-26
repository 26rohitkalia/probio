/** The layers of the board, drawn as a section through it. */

import { escapeHtml } from './instrument_kit.js';

/** Part of the board that a net must cover on a layer to count as its plane. */
const PLANE_SHARE = 0.4;

const areaOf = (points) => Math.abs(points.reduce((sum, [x, y], i) => {
  const [x1, y1] = points[(i + 1) % points.length];
  return sum + x * y1 - x1 * y;
}, 0)) / 2;

/** What each layer is used for: `{ plane, share }` with the net that covers most of it, or `{ tracks }`. */
export function layerUses(board, boardArea) {
  const covered = board.layers.map(() => new Map());
  for (const f of board.fills) covered[f.layer].set(f.net, (covered[f.layer].get(f.net) || 0) + areaOf(f.outline));
  const tracks = board.layers.map(() => 0);
  for (const t of board.tracks) tracks[t.layer] += 1;
  return covered.map((nets, i) => {
    const [net, area] = [...nets].sort((a, b) => b[1] - a[1])[0] || [null, 0];
    const share = boardArea > 0 ? Math.min(1, area / boardArea) : 0;
    return share >= PLANE_SHARE ? { plane: board.schematic_nets[net] ?? board.nets[net], share } : { tracks: tracks[i] };
  });
}

const micrometres = (mm) => `${Math.round(mm * 1000)} µm`;
const millimetres = (mm) => `${+mm.toFixed(mm < 0.1 ? 3 : 2)} mm`;
/** Pixels for a gap: the thin ones stay visible beside the thick ones. */
export const gapHeight = (mm) => Math.round(Math.max(18, Math.min(40, 18 + 14 * Math.log10(Math.max(0.05, mm) / 0.05))));

/** `shown` is the layer in view. */
export function stackupHtml(board, uses, shown) {
  const layers = board.stackup || [];
  const last = layers.length - 1;
  const total = layers.reduce((sum, l) => sum + l.thickness_mm + (l.gap_mm ?? 0), 0);
  const rows = layers.map((l, i) => {
    const use = uses[i];
    const text = use.plane ? `${use.plane} plane, ${Math.round(use.share * 100)} %` : use.tracks ? `${use.tracks} track${use.tracks === 1 ? '' : 's'}` : 'No tracks';
    const tone = i === 0 ? 'front' : i === last ? 'back' : 'inner';
    const gap = l.gap_mm == null ? '' : `<div class="stack-gap" style="height:${gapHeight(l.gap_mm)}px"><i></i><span class="mono">${millimetres(l.gap_mm)}</span><span class="mono">${l.permittivity ? `εr ${+l.permittivity.toFixed(2)}` : ''}</span></div>`;
    return `<button type="button" class="stack-layer${i === shown ? ' on' : ''}" data-layer="${i}" aria-pressed="${i === shown}"><i class="${tone}${use.plane ? ' plane' : ''}"></i><span>${escapeHtml(l.name)}</span><span class="stack-use" title="${escapeHtml(text)}">${escapeHtml(text)}</span><span class="mono">${micrometres(l.thickness_mm)}</span></button>${gap}`;
  }).join('');
  return `<div class="row-apart"><strong>Stackup</strong><span class="mono">${millimetres(total)}</span><button type="button" class="icon-btn icon-btn-sm" data-close title="Close (Esc)" aria-label="Close">×</button></div>
    <div class="stack">${rows}</div>
    ${board.has_stackup ? '' : `<span class="t-warn">The board file has no stackup of its own. ${layers.length > 1 ? 'Equal spacing' : 'A standard thickness'} is assumed, and impedance, crosstalk and heat depend on it. Enter it in KiCad under Board Setup › Physical Stackup.</span>`}`;
}
