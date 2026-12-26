/**
 * The Checks tab: what is wrong or risky in the circuit, how that is known, and what was not
 * checked. The findings come from the simulation, see `probio-sim/src/checks`.
 */

import { effectsButton, wireEffects } from './fix_effects.js';
import { escapeHtml } from './instrument_kit.js';

const SEVERITY = { ERROR: ['err', 'Problem'], WARN: ['warn', 'Risk'], INFO: ['', 'Note'] };
const TONE = { problem: 'err', risk: 'warn', clear: 'ok', unknown: '' };
const BASIS = {
  simulated: ['Simulated', 'Measured in this simulation'],
  calculated: ['Calculated', 'Worked out from the values and connections on the schematic'],
  assumed: ['Assumed', 'Uses a typical value. The schematic does not give one'],
};

/** Notes are worth reading but ask for nothing, so they are not counted. */
export function countToAct(findings) {
  return (findings || []).filter((f) => f.severity !== 'INFO').length;
}

/** The answer for the whole board. Limits the user set count as much as what Probio finds. */
export function boardVerdict(verdict, limits) {
  if (!verdict) return null;
  const failed = limits ? limits.checked - limits.passed : 0;
  if (!failed) return { ...verdict, tone: TONE[verdict.level] ?? '' };
  const missed = `${failed} of ${limits.checked} limits ${failed === 1 ? 'fails' : 'fail'}`;
  const rest = verdict.level === 'problem' || verdict.level === 'risk' ? `, ${verdict.headline.replace(/^No problems, /, '')}` : '';
  return { level: 'problem', tone: 'err', headline: missed + rest, detail: verdict.detail };
}

/** `R1 at 243k`, or `C1 and C2 at 30p`. */
export function describeChanges(changes) {
  const [first] = changes;
  if (changes.length > 1 && changes.every((c) => c.value === first.value)) {
    return `${changes.slice(0, -1).map((c) => c.part).join(', ')} and ${changes.at(-1).part} at ${first.value}`;
  }
  return changes.map((c) => `${c.part} at ${c.value}`).join(', ');
}

const asFix = (f) => ({ proposal: f.remedy?.length ? { kind: 'values', changes: f.remedy } : null });

function findingHtml(f, index, comp, hasBoard, canCheck) {
  const [tone, word] = SEVERITY[f.severity] || SEVERITY.INFO;
  const [basis, meaning] = BASIS[f.basis] || BASIS.simulated;
  return `<div class="linter-row" ${comp ? `data-linter-cid="${comp.id}" ${f.place && hasBoard ? `data-place="${f.place}"` : ''} tabindex="0" role="button"` : ''}>
    <div class="linter-row-head">
      <span class="tag-flat ${tone}">${word}</span>
      <strong class="mono">${escapeHtml(f.reference)}</strong>
      <span class="t-strong t-medium grow">${escapeHtml(f.headline)}</span>
      ${f.place && hasBoard ? '<span class="t-dim">On the board</span>' : ''}
      <span class="t-dim" title="${meaning}">${basis}</span>
    </div>
    <div class="linter-row-body">${escapeHtml(f.explanation)}</div>
    ${f.fix ? `<div class="linter-row-body linter-fix">${escapeHtml(f.fix)}</div>` : ''}
    ${f.remedy?.length ? `<div class="fix-buttons"><button type="button" class="btn-flat btn-small" data-try="${index}" title="Set it here and simulate again. Your KiCad files stay as they are">Try ${escapeHtml(describeChanges(f.remedy))}</button>${canCheck ? effectsButton(asFix(f), index) : ''}</div>` : ''}
  </div>`;
}

function coverageHtml(coverage) {
  const skipped = coverage.reduce((n, c) => n + c.skipped.length, 0);
  return `<details class="check-coverage">
    <summary>What was checked${skipped ? `, and ${skipped} ${skipped === 1 ? 'thing' : 'things'} that could not be` : ''}</summary>
    ${coverage.map((c) => `<div class="check-kind"><span class="mono">${c.checked}</span><span>${escapeHtml(c.title)}${
    c.skipped.map((s) => `<br><span class="t-warn">Not checked: ${escapeHtml(s)}</span>`).join('')}</span></div>`).join('')}
  </details>`;
}

/** `find` gives the part on the schematic a finding is about; `point` and `go` show it there; `fix` tries what it proposes, and `api` says what that does elsewhere. */
export function renderChecks(host, summary, limits, { find, point, go, fix, hasBoard, api }) {
  const verdict = boardVerdict(summary.verdict, limits);
  const findings = summary.lint_findings || [];
  const wasOpen = host.querySelector('.check-coverage')?.open;
  host.innerHTML = `<div class="linter-list" id="linter-pre">
    ${verdict ? `<div class="check-verdict ${verdict.tone}" role="status"><strong>${escapeHtml(verdict.headline)}</strong>${
    verdict.detail ? `<span>${escapeHtml(verdict.detail)}</span>` : ''}</div>` : ''}
    ${findings.map((f, i) => findingHtml(f, i, find(f.reference), hasBoard, !!api?.fixEffects)).join('')}
    ${summary.coverage?.length ? coverageHtml(summary.coverage) : ''}
  </div>`;
  if (wasOpen) host.querySelector('.check-coverage')?.setAttribute('open', '');
  host.querySelectorAll('[data-linter-cid]').forEach((row) => {
    const id = Number(row.dataset.linterCid);
    const place = row.dataset.place?.split(',').map(Number);
    row.addEventListener('mouseenter', () => point(id));
    row.addEventListener('mouseleave', () => point(null));
    row.addEventListener('click', () => go(id, place));
    row.addEventListener('keydown', (ev) => {
      if (ev.target !== row || (ev.key !== 'Enter' && ev.key !== ' ')) return;
      ev.preventDefault();
      go(id, place);
    });
  });
  if (api) wireEffects(host, api, findings.map(asFix));
  host.querySelectorAll('[data-try]').forEach((b) => b.addEventListener('click', (ev) => {
    ev.stopPropagation();
    fix(findings[Number(b.dataset.try)]);
  }));
}
