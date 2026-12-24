/**
 * Colours on the schematic that answer a question, with a card that says which one: what a change
 * did, or which parts matter. One answer at a time.
 */

import { escapeHtml } from './instrument_kit.js';

/** `el` is the card. `onClose` runs when the user closes it, not when something else takes its place. */
export function createMarks(canvas, el) {
  let shown = null;

  /** `{ key, title, note, nets, parts, least, most, onClose }`, where `nets` and `parts` map a name to 0…1. */
  function show(marks) {
    shown = marks;
    canvas.marks = marks && { nets: marks.nets ?? new Map(), parts: marks.parts ?? new Map() };
    canvas.renderOverlay();
    el.classList.toggle('hidden', !marks);
    if (!marks) return;
    el.innerHTML = `<div class="row-apart gap-8"><strong>${escapeHtml(marks.title)}</strong><button type="button" class="el-close" title="Clear the colours (Esc)">×</button></div>
      <div class="board-ramp marks-ramp"></div>
      <div class="row-apart"><span>${escapeHtml(marks.least ?? 'Less')}</span><span>${escapeHtml(marks.most ?? 'More')}</span></div>
      ${marks.note ? `<span>${escapeHtml(marks.note)}</span>` : ''}`;
    el.querySelector('.el-close').addEventListener('click', close);
  }

  /** Take away the marks of one kind, or any. */
  function clear(key = null) {
    if (shown && (key == null || shown.key === key)) show(null);
  }

  /** Closed by the user. False if there was nothing to close. */
  function close() {
    if (!shown) return false;
    const { onClose } = shown;
    show(null);
    onClose?.();
    return true;
  }

  return { show, clear, close, get key() { return shown?.key ?? null; } };
}
