/**
 * Lowest and highest sample of any stretch of a waveform, without visiting every sample in it.
 *
 * A plot is ~1000 pixels wide, so a million-point trace is drawn as the min and max of each pixel
 * column. The index keeps the position of the min and max of every block of 16, 128, 1024… samples;
 * a column is then a handful of blocks plus its uneven ends. The result is exact: no spike is lost.
 */

const BLOCK = 16;
const FANOUT = 8;
/** Below this many visible samples a plain scan is already quick, so no index is built. */
const INDEX_FROM = 20_000;

const indexes = new WeakMap(); // Float64Array -> levels

function buildLevels(y) {
  const levels = [];
  let size = BLOCK;
  let below = null;
  do {
    const n = Math.floor(y.length / size);
    const lo = new Int32Array(n);
    const hi = new Int32Array(n);
    for (let b = 0; b < n; b++) {
      let l = -1, h = -1, lv = Infinity, hv = -Infinity;
      if (!below) {
        for (let i = b * size, end = i + size; i < end; i++) {
          const v = y[i];
          if (v - v !== 0) continue; // NaN or infinite
          if (v < lv) { lv = v; l = i; }
          if (v > hv) { hv = v; h = i; }
        }
      } else {
        for (let c = b * FANOUT, end = c + FANOUT; c < end; c++) {
          const i = below.lo[c];
          if (i < 0) continue;
          const j = below.hi[c];
          if (y[i] < lv) { lv = y[i]; l = i; }
          if (y[j] > hv) { hv = y[j]; h = j; }
        }
      }
      lo[b] = l;
      hi[b] = h;
    }
    below = { size, lo, hi };
    levels.push(below);
    size *= FANOUT;
  } while (y.length / size >= 2);
  return levels;
}

/** Only typed arrays are indexed: finished runs never change, while the live buffer is a plain array that does. */
export function envelopeIndex(y, visibleCount) {
  if (!(y instanceof Float64Array) || visibleCount < INDEX_FROM) return null;
  let levels = indexes.get(y);
  if (!levels) indexes.set(y, (levels = buildLevels(y)));
  return levels;
}

/** Positions of the min and max finite sample in [from, to), written to `out` as [lo, hi] (-1 if none). */
export function rangeExtremes(y, levels, from, to, out) {
  let l = -1, h = -1, lv = Infinity, hv = -Infinity;
  let i = from;
  while (i < to) {
    let used = null;
    if (levels && i % BLOCK === 0) {
      for (let k = 0; k < levels.length; k++) {
        const { size } = levels[k];
        if (i % size !== 0 || i + size > to) break;
        used = levels[k];
      }
    }
    if (used) {
      const b = i / used.size;
      const a = used.lo[b];
      if (a >= 0) {
        const c = used.hi[b];
        if (y[a] < lv) { lv = y[a]; l = a; }
        if (y[c] > hv) { hv = y[c]; h = c; }
      }
      i += used.size;
    } else {
      const v = y[i];
      if (v - v === 0) {
        if (v < lv) { lv = v; l = i; }
        if (v > hv) { hv = v; h = i; }
      }
      i++;
    }
  }
  out[0] = l;
  out[1] = h;
}

/**
 * First sample at or right of each pixel column, for `cols + 1` column edges. `edgeX(c)` gives the
 * x value at edge `c`. Every trace of a run shares its x axis, so this is worked out once per view.
 */
export function columnStarts(x, from, to, cols, edgeX) {
  const starts = new Int32Array(cols + 1);
  let lo = from;
  for (let c = 0; c <= cols; c++) {
    const v = edgeX(c);
    let hi = to;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (x[mid] < v) lo = mid + 1;
      else hi = mid;
    }
    starts[c] = lo;
  }
  return starts;
}
