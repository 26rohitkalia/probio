/**
 * Helpers that keep drawing cheap on slow machines.
 */

/**
 * Run `draw` at most once per screen refresh, however many times it is asked for. Pointer and wheel
 * events can arrive several times per frame, and only the last one is ever seen.
 */
export function oncePerFrame(draw) {
  let id = null;
  const request = () => {
    if (id == null) id = requestAnimationFrame(() => { id = null; draw(); });
  };
  /** Draw now if a draw is waiting. */
  request.flush = () => {
    if (id == null) return;
    cancelAnimationFrame(id);
    id = null;
    draw();
  };
  return request;
}

/** Remember the colours `read` takes from the stylesheet until the theme changes: reading them costs more than drawing. */
export function themeCached(read) {
  let key = null;
  let value = null;
  return () => {
    const root = document.documentElement;
    const now = `${root.dataset.theme}|${document.body.className}`;
    if (now !== key || !value) {
      value = read(getComputedStyle(root));
      key = now;
    }
    return value;
  };
}
