/**
 * The findings of the last design review: numbered pins on the board and the schematic, a card for the
 * selected one, and the comparison with the review before.
 */

import { badge, escapeHtml } from './instrument_kit.js';

export const LEVEL = { bad: ['err', 'Problem'], risky: ['warn', 'Risk'], open: ['', 'Undetermined'], good: ['ok', 'Pass'] };
const RANK = { bad: 0, risky: 1, open: 2, good: 3 };
const HISTORY_KEY = 'probio.reviews';
const MAX_PROJECTS = 8;
const PIN_PX = 22;

export const byRank = (a, b) => RANK[a.verdict] - RANK[b.verdict];

/** What a finding is called in `probio.toml`. */
export const asFinding = (r) => ({ source: r.from, headline: r.headline, because: r.because, verdict: r.verdict });

/** The same for a finding whatever its figures. A number that is part of a name stays. */
export const findingKey = (r) => `${r.from}|${r.headline.split(/\s+/).map((w) => (/^[^\p{L}\d]*-?[\d.]+[^\p{L}\d]*$/u.test(w) ? '#' : w)).join(' ')}`;

/**
 * What changed between two reviews. `sources` are the tools that were evaluated: a finding of one that
 * was not evaluated both times is neither new nor resolved.
 */
export function compareReviews(before, now) {
  const empty = { fresh: new Set(), worse: new Set(), resolved: [] };
  if (!before) return empty;
  const was = new Map(before.rows.map((r) => [findingKey(r), r]));
  const is = new Map(now.rows.map((r) => [findingKey(r), r]));
  return {
    fresh: new Set([...is].filter(([k, r]) => !was.has(k) && before.sources.includes(r.from)).map(([k]) => k)),
    worse: new Set([...is].filter(([k, r]) => was.has(k) && RANK[r.verdict] < RANK[was.get(k).verdict]).map(([k]) => k)),
    resolved: [...was].filter(([k, r]) => !is.has(k) && now.sources.includes(r.from)).map(([, r]) => r),
  };
}

const signature = (review) => JSON.stringify([...review.sources].sort().concat(review.rows.map((r) => findingKey(r) + r.verdict).sort()));

/**
 * Keep a finished review of a project and give back the one to compare it with: the last that found
 * something else.
 */
export function keepReview(storage, project, { rows, sources }) {
  const now = { rows: rows.filter((r) => r.verdict !== 'good').map(({ from, headline, verdict }) => ({ from, headline, verdict })), sources };
  let all = {};
  try { all = JSON.parse(storage.getItem(HISTORY_KEY)) || {}; } catch (_) {}
  const { [project]: known, ...rest } = all;
  const before = !known ? null : signature(known.now) === signature(now) ? known.before : known.now;
  const kept = Object.fromEntries([[project, { before, now }], ...Object.entries(rest)].slice(0, MAX_PROJECTS));
  try { storage.setItem(HISTORY_KEY, JSON.stringify(kept)); } catch (_) {}
  return compareReviews(before, now);
}

/** What another review of the same design would change. Nothing is kept. */
export function compareWithKept(storage, project, { rows, sources }) {
  let known = null;
  try { known = JSON.parse(storage.getItem(HISTORY_KEY))?.[project]; } catch (_) {}
  return compareReviews(known?.now, { rows: rows.filter((r) => r.verdict !== 'good'), sources });
}

/** Pins that would cover each other become one. `places` are `{ n, x, y }` in pixels, in the order of their numbers. */
export function groupPins(places, reach = PIN_PX) {
  const groups = [];
  for (const p of places) {
    const near = groups.find((g) => Math.abs(g.x - p.x) < reach && Math.abs(g.y - p.y) < reach);
    if (near) near.members.push(p.n); else groups.push({ x: p.x, y: p.y, members: [p.n] });
  }
  return groups;
}

/** A field for the reason, in place of the actions of a finding. */
export function askReason(el, accept, cancel) {
  el.innerHTML = `<form class="accept-form"><input class="eng-input" aria-label="Reason" placeholder="Reason, such as “Rated for 105 °C”" maxlength="300" /><button class="btn-flat accent btn-small">Accept</button><button type="button" class="btn-ghost btn-small" data-cancel>Cancel</button></form>`;
  const form = el.querySelector('form');
  const input = form.querySelector('input');
  input.focus({ preventScroll: true });
  form.addEventListener('click', (e) => e.stopPropagation());
  form.addEventListener('keydown', (e) => { e.stopPropagation(); if (e.key === 'Escape') cancel(); });
  form.addEventListener('submit', (e) => {
    e.preventDefault();
    if (input.value.trim()) accept(input.value.trim()); else input.focus();
  });
  form.querySelector('[data-cancel]').addEventListener('click', cancel);
}

/**
 * `hooks`: `placeOnBoard(row)` and `placeOnSheet(row)` give a place in pixels of the canvas or null, `boardShown()`,
 * `go(row)` shows what a row is about, `open(row)` its tool, `accept(row, reason)`, `isCurrent()`.
 */
export function createFindings({ layer, cardEl, button }, hooks) {
  let rows = [];
  let chosen = null; // its number, from 1
  let visible = true;
  let drawnFor = '';

  const rowOf = (n) => rows[n - 1];

  function paintPins() {
    drawnFor = '';
    position();
  }

  /** Called after the canvas in view was drawn. */
  function position() {
    const onBoard = hooks.boardShown();
    const places = visible ? rows.map((r, i) => ({ n: i + 1, at: onBoard ? hooks.placeOnBoard(r) : hooks.placeOnSheet(r) })).filter((p) => p.at).map(({ n, at: [x, y] }) => ({ n, x: Math.round(x), y: Math.round(y) })) : [];
    const key = JSON.stringify([places, chosen, onBoard]);
    if (key === drawnFor) return;
    drawnFor = key;
    const groups = groupPins(places);
    while (layer.children.length > groups.length) layer.lastElementChild.remove();
    while (layer.children.length < groups.length) layer.append(Object.assign(document.createElement('button'), { type: 'button' }));
    groups.forEach((g, i) => {
      const el = layer.children[i];
      const first = rowOf(g.members[0]);
      const on = g.members.includes(chosen);
      el.className = `pin ${LEVEL[first.verdict][0]}${on ? ' on' : ''}`;
      el.style.transform = `translate(${g.x}px, ${g.y}px)`;
      el.textContent = on ? chosen : g.members[0];
      if (g.members.length > 1) el.append(Object.assign(document.createElement('sup'), { textContent: `+${g.members.length - 1}` }));
      el.title = g.members.length > 1 ? `${g.members.length} findings here` : first.headline;
      el.setAttribute('aria-label', `Finding ${g.members.join(', ')}: ${first.headline}`);
      el.onclick = () => {
        const at = g.members.indexOf(chosen);
        select(g.members[(at + 1) % g.members.length], { move: false });
      };
    });
  }

  function paintCard() {
    const r = chosen && rowOf(chosen);
    cardEl.classList.toggle('hidden', !r);
    if (!r) return;
    const [tone, word] = LEVEL[r.verdict];
    cardEl.innerHTML = `<div class="row-apart gap-8"><span class="finding-where">${badge(tone, word)}<span>${escapeHtml(r.from)}</span></span>
        <span class="finding-steps"><button type="button" class="icon-btn icon-btn-sm" data-step="-1" title="Previous finding" aria-label="Previous finding">‹</button><span class="mono">${chosen}/${rows.length}</span><button type="button" class="icon-btn icon-btn-sm" data-step="1" title="Next finding" aria-label="Next finding">›</button><button type="button" class="icon-btn icon-btn-sm" data-close title="Close (Esc)" aria-label="Close">×</button></span></div>
      <strong>${escapeHtml(r.headline)}</strong>
      ${r.because ? `<span>${escapeHtml(r.because)}</span>` : ''}
      ${r.todo ? `<span class="t-ink">${escapeHtml(r.todo)}</span>` : ''}
      ${hooks.isCurrent() ? '' : '<span class="t-warn">The design was simulated again since this review.</span>'}
      <div class="finding-actions"><button type="button" class="btn-ghost btn-small" data-open>${r.kind === 'given' ? 'Enter Distances' : `Open ${escapeHtml(r.kind || !r.part ? r.from : 'Part')}`}</button><button type="button" class="btn-ghost btn-small" data-accept>Accept…</button></div>`;
    cardEl.querySelectorAll('[data-step]').forEach((b) => b.addEventListener('click', () => step(Number(b.dataset.step))));
    cardEl.querySelector('[data-close]').addEventListener('click', close);
    cardEl.querySelector('[data-open]').addEventListener('click', () => hooks.open(r));
    cardEl.querySelector('[data-accept]').addEventListener('click', () => askReason(cardEl.querySelector('.finding-actions'), (reason) => hooks.accept(r, reason), paintCard));
  }

  function paintButton() {
    button.classList.toggle('hidden', !rows.length);
    button.classList.toggle('on', visible);
    button.setAttribute('aria-pressed', String(visible));
    button.querySelector('b').textContent = rows.length;
  }

  function select(n, { move = true } = {}) {
    if (!rowOf(n)) return;
    visible = true;
    chosen = n;
    if (move) hooks.go(rowOf(n));
    paintButton();
    paintCard();
    paintPins();
  }

  function step(by) { select(((chosen - 1 + by + rows.length) % rows.length) + 1); }

  /** False if no card was open. */
  function close() {
    if (!chosen) return false;
    chosen = null;
    paintCard();
    paintPins();
    return true;
  }

  button.addEventListener('click', () => {
    visible = !visible;
    if (!visible) close();
    paintButton();
    paintPins();
  });

  return {
    /** The open findings of a finished review, in the order of their numbers. */
    set(next) {
      const was = chosen && findingKey(rowOf(chosen));
      rows = next;
      // The next one takes the place of one that was accepted.
      const same = rows.findIndex((r) => findingKey(r) === was);
      chosen = was ? (same >= 0 ? same + 1 : rows.length ? Math.min(chosen, rows.length) : null) : null;
      paintButton();
      paintCard();
      paintPins();
    },
    select, step, close, position, refresh() { paintCard(); paintPins(); },
    get rows() { return rows; },
    get chosen() { return chosen; },
  };
}
