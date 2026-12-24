/** Every supply under the one it is made from: what it gives, what makes it, and what that part has to spare. */

import { escapeHtml } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

/** Supplies in reading order, each with its depth: a supply is followed by those made from it. */
export function inOrder(supplies) {
  const out = [];
  const add = (parent, depth) => supplies.forEach((s, i) => {
    if (s.parent !== parent) return;
    out.push({ ...s, depth });
    add(i, depth + 1);
  });
  add(null, 0);
  return out;
}

const FROM = { name: 'taken from its name', unknown: 'nothing seems to feed it' };

export function powerTreeHtml(supplies, { canEdit = true } = {}) {
  // A net that nothing feeds floats wherever the solver leaves it, even at kilovolts.
  const highest = Math.max(1, ...supplies.filter((s) => s.from !== 'unknown').map((s) => Math.abs(s.volts)));
  const volts = (s) => (s.from === 'unknown' && Math.abs(s.volts) > 2 * highest ? '—' : formatEngUnit(s.volts, 'V', 3));
  const amps = (a) => formatEngUnit(a, 'A', 3);
  return inOrder(supplies).map((s) => {
    const name = s.named ? s.net : `After ${s.part ?? 'a part'}`;
    const [most, by] = s.limit ?? [];
    const used = most ? s.amps / most : null;
    const facts = [
      s.part && (s.from === 'passed' ? `through ${s.part}` : s.part),
      s.heat > 1e-3 && `${formatEngUnit(s.heat, 'W', 3)} of heat`,
      FROM[s.from],
    ].filter(Boolean).join(' · ');
    const rest = s.takes.slice(3).reduce((sum, t) => sum + t.amps, 0);
    const takes = s.takes.slice(0, 3).map((t) => `${t.part} ${amps(t.amps)}`).concat(rest > 0 ? [`others ${amps(rest)}`] : []);
    return `<button type="button" class="pt-row" style="--depth:${s.depth}" data-supply-net="${escapeHtml(s.net)}" ${s.part ? `data-supply-part="${escapeHtml(s.part)}"` : ''}>
      <span class="pt-head"><strong class="mono ellipsis">${escapeHtml(name)}</strong><span class="mono">${escapeHtml(volts(s))}</span><span class="mono pt-amps">${escapeHtml(amps(s.amps))}</span></span>
      ${facts ? `<span class="pt-facts">${escapeHtml(facts)}</span>` : ''}
      ${used == null ? '' : `<span class="pt-bar ${used > 1 ? 'bad' : used > 0.8 ? 'warn' : ''}"><i style="width:${Math.min(100, used * 100).toFixed(1)}%"></i></span>
      <span class="pt-facts">${Math.round(used * 100)}% of the ${escapeHtml(amps(most))} it can give${by === 'heat' ? ' before it gets too hot' : ''}</span>`}
      ${takes.length ? `<span class="pt-facts">To ${escapeHtml(takes.join(', '))}</span>` : ''}
      ${s.unknown.length ? `<span class="pt-facts t-warn">${canEdit ? `Without ${escapeHtml(s.unknown.join(', '))}: enter what ${s.unknown.length === 1 ? 'it draws' : 'they draw'}` : `Not counting ${escapeHtml(s.unknown.join(', '))}`}</span>` : ''}
    </button>`;
  }).join('');
}
