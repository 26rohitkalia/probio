/** Sums typed into a value box: `10k/3`, `2*4.7k`, `+10%`. Anything else is left exactly as typed. */

const SCALE = { f: 1e-15, p: 1e-12, n: 1e-9, u: 1e-6, m: 1e-3, k: 1e3, K: 1e3, M: 1e6, meg: 1e6, G: 1e9, T: 1e12 };
const SUFFIXES = [[1e12, 'T'], [1e9, 'G'], [1e6, 'Meg'], [1e3, 'k'], [1, ''], [1e-3, 'm'], [1e-6, 'u'], [1e-9, 'n'], [1e-12, 'p'], [1e-15, 'f']];

/** One amount: `4.7k`, `4k7`, `100nF`, `1e-6`. */
const AMOUNT = /^(?:(\d+)([RrkKMmunpG])(\d+)|(\d+\.?\d*|\.\d+)([eE][+-]?\d+)?\s*([mM][eE][gG]|[fpnumkKMGTPNU])?)([oO]hms?|[ΩFHVA])?(?![\w.%])/;

/** `100n/50`: a capacitor and its voltage. With spaces, `100n / 50` is a division. The core reads values the same way. */
const RATED = /^[\d.]+[pnuµμ]\d*F?\/(4|6\.3|10|16|25|35|50|63|100|200|250|400|450|500|630|1000|2000)$/i;

/** Reads the amount `text` starts with, as `{ value, length, unit }`, or null. */
function readAmount(text) {
  const m = AMOUNT.exec(text.replace(/[µμ]/g, 'u'));
  if (!m) return null;
  const [all, whole, letter, part, number, exponent, prefix, unit = ''] = m;
  const scaleOf = (p) => (!p || /^r$/i.test(p) ? 1 : /^meg$/i.test(p) ? SCALE.meg : SCALE[p] ?? SCALE[p.toLowerCase()]);
  const value = whole !== undefined ? Number(`${whole}.${part}`) * scaleOf(letter) : Number(number + (exponent || '')) * scaleOf(prefix);
  return Number.isFinite(value) ? { value, length: all.length, unit } : null;
}

/** The result of a sum of amounts, or null if `text` is not exactly that. */
function evaluate(text) {
  let rest = text.trim();
  let units = '';
  const eat = (pattern) => {
    const m = pattern.exec(rest);
    if (m) rest = rest.slice(m[0].length).trimStart();
    return m?.[0].trim();
  };
  const factor = () => {
    const sign = eat(/^[+-]/);
    if (sign) return sign === '-' ? -factor() : factor();
    if (eat(/^\(/)) {
      const inner = sum();
      return eat(/^\)/) ? inner : NaN;
    }
    const amount = readAmount(rest);
    if (!amount) return NaN;
    rest = rest.slice(amount.length).trimStart();
    units += amount.unit;
    return amount.value;
  };
  const product = () => {
    let v = factor();
    for (let op; (op = eat(/^[*/×÷]/)); ) v = /[*×]/.test(op) ? v * factor() : v / factor();
    return v;
  };
  const sum = () => {
    let v = product();
    for (let op; (op = eat(/^[+-]/)); ) v = op === '+' ? v + product() : v - product();
    return v;
  };
  const value = sum();
  return rest === '' && Number.isFinite(value) ? { value, units } : null;
}

/** Four digits with the usual suffix: enough that no part's tolerance notices. */
export function writeValue(value) {
  const abs = Math.abs(value);
  if (abs === 0) return '0';
  const [scale, suffix] = SUFFIXES.find(([s]) => abs >= s * 0.99995) || SUFFIXES.at(-1);
  return `${Number((value / scale).toPrecision(4))}${suffix}`;
}

/**
 * The value `text` works out to, or null if it is not a sum. `current` is what the box held:
 * `+10%`, `-5%`, `*2` and `/3` start from it, and keep its unit and ratings (`100nF 50V`).
 */
export function workOut(text, current = '') {
  const typed = String(text).trim();
  const percent = /^(.*?)(\s*)([+-])\s*(\d+\.?\d*|\.\d+)\s*%$/.exec(typed);
  // `10k-1%` is how a tolerance is written; `10k - 1%` and `10k+10%` are sums.
  if (percent && percent[1] && percent[3] === '-' && !percent[2]) return null;
  const relative = percent ? !percent[1] : /^[*/×÷]/.test(typed);
  const start = relative ? readAmount(String(current).trim()) : null;
  if (relative && !start) return null;

  let value;
  let tail = '';
  if (percent) {
    const base = start || evaluate(percent[1]);
    if (!base) return null;
    value = base.value * (1 + (percent[3] === '-' ? -1 : 1) * Number(percent[4]) / 100);
  } else {
    if (!relative && !/[*/×÷()]|[^eE\s+-]\s*[+-]/.test(typed)) return null; // a plain value
    // `10uF/16V` is a part with its rating, not a division.
    if (/\d\s*[a-zµμ]*\/\d[\d.]*\s*k?[VWA]/i.test(typed)) return null;
    if (RATED.test(typed)) return null;
    const done = evaluate(relative ? `${start.value}${typed}` : typed);
    if (!done) return null;
    value = done.value;
  }
  if (!Number.isFinite(value)) return null;
  if (start) tail = start.unit + String(current).trim().slice(start.length);
  return writeValue(value) + tail;
}
