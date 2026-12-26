// What the checks find says the same thing in every place it is shown.
window.__soa = [
  { reference: 'R1', peak_v: 5, peak_i: 0.005, peak_p_w: 0.025, max_stress_pct: 85, status: 'DERATING WARN' },
  { reference: 'M1', peak_v: 12, peak_i: 0.4, peak_p_w: 0.9, max_stress_pct: 130, status: 'OVER-STRESS' },
];
window.__findings = [
  { rule: 'stress', severity: 'ERROR', reference: 'M1', headline: '130% of its power limit', explanation: 'It reaches 900 mW. Its limit is 690 mW.', basis: 'simulated', fix: 'Lower the current.' },
  { rule: 'stress', severity: 'WARN', reference: 'R1', headline: '85% of its power limit', explanation: 'It takes 25 mW.', basis: 'assumed', fix: '' },
  { rule: 'rating-conflict', severity: 'INFO', reference: 'C9', headline: 'Rated twice', explanation: 'They disagree.', basis: 'calculated', fix: '' },
];
window.__verdict = { level: 'problem', headline: '1 problem and 1 risk', detail: 'U4 is not simulated, so what it drives is not checked.' };
window.__coverage = [{ title: 'Capacitor polarity', checked: 3, skipped: ['C1: no voltage rating on the schematic'] }];
$('#btn-run').click();
await wait(600);
$('[data-dock="linter"]').click();
await wait(300);
const tab = $('#dock-body-linter');
check('the verdict comes first', tab.innerText.trim().startsWith('1 problem and 1 risk') && tab.innerText.includes('U4 is not simulated'), tab.innerText);
check('the status bar gives the verdict too', $('#status-verdict').textContent === '1 problem and 1 risk' && getComputedStyle($('#status-verdict')).display !== 'none');
check('the tab counts what needs doing, not notes', $('#lint-count').textContent === '2', $('#lint-count').textContent);
check('complete parts are not blamed for stress', $('#audit-badge').textContent === 'Ready', $('#audit-badge').textContent);
check('each finding gives its evidence, how it is known, and a fix', ['900 mW', 'Simulated', 'Assumed', 'Lower the current'].every((t) => tab.innerText.includes(t)), tab.innerText);
check('what was not checked can be opened', !tab.querySelector('details').open && tab.querySelector('details').textContent.includes('no voltage rating'));
tab.querySelector('details').open = true;
$('#btn-run').click();
await wait(600);
check('it stays open after another run', tab.querySelector('details').open);
check('findings can be reached with the keyboard', tab.querySelector('.linter-row').tabIndex === 0);
$('[data-dock="scope"]').click();
$('#status-verdict').click();
check('the verdict in the status bar opens the tab', !tab.classList.contains('hidden'));
check('a run with an overstressed part is marked', !!document.querySelector('.cand-row .st-dot.err'));
await nextFrame();
const labels = [...canvas._labels.placed.keys()].length;
const badges = canvas._stressBadgeRects;
const items = canvas._layoutLabels(canvas.staticCanvas.getContext('2d'));
const hit = items.filter((it) => (it.spot.rects || []).some((r) => {
  const x = r.x - canvas.cam.x * canvas.cam.scale + canvas.width / 2;
  const y = r.y - canvas.cam.y * canvas.cam.scale + canvas.height / 2;
  return badges.some((b) => x < b.x + b.w - 1 && x + r.w > b.x + 1 && y < b.y + b.h - 1 && y + r.h > b.y + 1);
}));
check('no label covers a stress badge', labels && badges.length === 2 && !hit.length, hit.map((h) => h.id).join());
await screenshot('checks');

// Trying what a finding proposes
$('[data-dock="linter"]').click();
const trouble = { rule: 'led-current', severity: 'WARN', reference: 'M1', headline: '90 mA through an LED', explanation: 'Most take 20 mA.', basis: 'assumed', fix: 'Use a larger series resistor.', remedy: [{ part: 'R1', value: '6.2k' }, { part: 'R2', value: '1k' }] };
window.__findings = [trouble];
$('#btn-run').click();
await wait(500);
const offer = () => tab.querySelector('[data-try]');
check('a finding offers the values that would settle it', offer().textContent === 'Try R1 at 6.2k, R2 at 1k', offer().textContent);
await screenshot('checks-fix');
tab.querySelector('[data-effects]').click();
await wait(200);
check('and what they do elsewhere', /None found/.test(tab.querySelector('.fix-effects').innerText) && window.__calls.some(([c, a]) => c === 'fix_effects' && a.proposal.kind === 'values' && a.proposal.changes.length === 2), tab.querySelector('.fix-effects')?.innerText);
const undoable = state.undoStack.length;
window.__findings = [];
offer().click();
await wait(600);
check('they are set and simulated, not written', state.valueOverrides.get(part('R1').id) === '6.2k' && state.valueOverrides.get(part('R2').id) === '1k' && !offer());
check('and it says if that was enough', $('#toast-stack').innerText.includes('R1 at 6.2k, R2 at 1k settles it'), $('#toast-stack').innerText);
check('as one step', state.undoStack.length === undoable + 1);
key('z', { metaKey: true });
await wait(500);
check('which undo takes back', !state.valueOverrides.size, [...state.valueOverrides]);
check('no script errors', !__errs.length, __errs.join('\n'));
