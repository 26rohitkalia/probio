// Stress findings say the same thing in every place they are shown.
window.__soa = [
  { reference: 'R1', peak_v: 5, peak_i: 0.005, peak_p_w: 0.025, max_stress_pct: 85, status: 'DERATING WARN' },
  { reference: 'M1', peak_v: 12, peak_i: 0.4, peak_p_w: 0.9, max_stress_pct: 130, status: 'OVER-STRESS' },
];
$('#btn-run').click();
await wait(600);
$('[data-rail="review"]').click();
await wait(300);
const rows = [...document.querySelectorAll('#review-physics-list .hrow strong')];
check('an overstressed part is listed first and in red', rows[0].textContent === 'M1' && rows[0].classList.contains('t-bad') && rows[1].classList.contains('t-warn'));
check('the tab counts what the panel counts', $('#lint-count').textContent === '2' && $('#review-phys-count').textContent === '2');
check('complete parts are not blamed for stress', $('#audit-badge').textContent === 'Ready', $('#audit-badge').textContent);
$('[data-dock="linter"]').click();
check('the tab explains each one', $('#dock-body-linter').innerText.includes('130% of its limit') && $('#dock-body-linter').innerText.includes('900 mW'), $('#dock-body-linter').innerText);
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
check('no script errors', !__errs.length, __errs.join('\n'));
