/**
 * What a chip that isn't simulated draws from its supplies, and what the board's copper loses on
 * the way to each pin. The user knows the first from the datasheet; the second follows from it.
 */

import { escapeHtml } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

/** The supplies of one part, as the last run reported them. */
export function suppliesOf(summary, comp) {
  return (summary?.supplies || []).filter((s) => s.part === comp.part);
}

/** `120 mA`, `120m` and `0.12` are the same; an empty field forgets the load. NaN: not a current. */
export function parseAmps(text, parse) {
  const t = text.trim().replace(/a$/i, '').trim();
  if (!t) return null;
  const amps = parse(t, NaN);
  return amps >= 0 ? amps : NaN;
}

export function loadsHtml(supplies) {
  if (!supplies.length) return '';
  return `<section class="insp-sec open" data-sec="draws">
    <button class="insp-sec-head" type="button"><span>Draws</span><span class="insp-aside">from the datasheet</span></button>
    <div class="insp-sec-body">
      ${supplies.map((s) => `<label class="load-row"><span class="mono ellipsis">${escapeHtml(s.net)}</span>
        <input class="eng-input" data-load-net="${escapeHtml(s.net)}" placeholder="not known" spellcheck="false" value="${s.amps == null ? '' : escapeHtml(formatEngUnit(s.amps, 'A'))}" /></label>`).join('')}
      <div class="t-xs t-dim">Used by the simulation, for regulator heat and the voltage lost in the board.</div>
    </div>
  </section>`;
}

/** Pin id to the voltage there, relative to where its net is fed. */
export function dropsByPin(summary) {
  return new Map((summary?.copper || []).map((d) => [d.pin, d]));
}

/** Nothing for less than a tenth of a millivolt, which no one could measure on a board. */
export function dropHtml(drop) {
  if (!drop || Math.abs(drop.volts) < 1e-4) return '';
  const sign = drop.volts < 0 ? '−' : '+';
  return `<span class="mono t-dim pin-drop" title="In the board's copper, from where this net is fed">${sign}${escapeHtml(formatEngUnit(Math.abs(drop.volts), 'V'))}</span>`;
}
