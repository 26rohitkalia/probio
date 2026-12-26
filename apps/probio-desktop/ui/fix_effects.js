/**
 * What a proposed fix does elsewhere. Asked for one fix at a time, as it runs every check that the change can reach.
 */

import { badge, escapeHtml } from './instrument_kit.js';

const TONE = { clear: 'ok', costs: 'warn', breaks: 'err', unknown: '' };
const WORD = { clear: 'None found', costs: 'Costs margin', breaks: 'Not recommended', unknown: 'Not checked' };

export const effectsBadge = (e) => (e ? `<span title="${escapeHtml(e.headline)}">${badge(TONE[e.verdict] ?? '', WORD[e.verdict] ?? '')}</span>` : '');

export const effectsButton = (fix, i) => (fix.proposal
  ? `<button type="button" class="btn-ghost btn-small" data-effects="${i}" aria-expanded="false" title="Runs every check this change can reach, before and after it">Side Effects</button>` : '');

/** Everything known about them. */
export function effectsHtml(e) {
  const rows = e.effects.map((f) => `<li>${badge(f.breaks ? 'err' : 'warn', f.breaks ? 'Fails' : 'Less margin')}
    <span><span class="t-ink">${escapeHtml(f.check)}, ${escapeHtml(f.what)}</span><br>${escapeHtml(f.was)} → <span class="t-ink">${escapeHtml(f.will)}</span></span></li>`).join('');
  return `<div class="fix-effects-body">
    <div>${badge(TONE[e.verdict] ?? '', WORD[e.verdict] ?? '')}${e.checked.length ? ` <span class="t-dim">Solved again: ${escapeHtml(e.checked.join(', '))}</span>` : ''}</div>
    ${rows ? `<ul>${rows}</ul>` : ''}
    ${e.not_checked.map((n) => `<p class="t-warn">Not checked: ${escapeHtml(n)}</p>`).join('')}
  </div>`;
}

/** `fixes` belong to the buttons by index. `known(fix, effects)` hears each answer. */
export function wireEffects(root, api, fixes, known = () => {}) {
  root.querySelectorAll('[data-effects]').forEach((b) => b.addEventListener('click', async (ev) => {
    ev.stopPropagation();
    const row = b.closest('tr') ?? b.parentElement;
    const open = row.nextElementSibling?.classList.contains('fix-effects') ? row.nextElementSibling : null;
    if (open) { open.remove(); b.setAttribute('aria-expanded', 'false'); return; }
    const fix = fixes[b.dataset.effects];
    const below = document.createElement(row.tagName);
    below.className = 'fix-effects';
    const cell = row.cells ? below.insertCell() : below;
    if (row.cells) cell.colSpan = row.cells.length;
    cell.innerHTML = '<p class="inst-note" role="status">Running the checks it can reach…</p>';
    row.after(below);
    b.setAttribute('aria-expanded', 'true');
    try {
      fix.effects ??= await api.fixEffects(fix.proposal);
      cell.innerHTML = effectsHtml(fix.effects);
      known(fix, fix.effects);
    } catch (err) {
      cell.innerHTML = `<p class="inst-note" role="status">${escapeHtml(String(err))}</p>`;
    }
  }));
}
