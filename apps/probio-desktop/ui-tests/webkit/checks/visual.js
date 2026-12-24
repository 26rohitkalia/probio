let [x, y] = partAt('R1');
click(x, y);
$('[data-rail=instruments]').click();
await wait(300);
const vis = [...document.querySelectorAll('button,select,input:not([type=checkbox]):not([type=range])')].filter(
  (e) => e.offsetParent && !e.matches('.ch-dot,.ch-x,.status-q-btn,.proj-select,.insp-sec-head,.link-btn,.el-load-btn,.status-verdict'),
);
const hs = {};
vis.forEach((e) => {
  const h = Math.round(e.getBoundingClientRect().height);
  (hs[h] = hs[h] || []).push(e.id || e.className);
});
check(
  'two control heights',
  Object.keys(hs).every((h) => ['24', '28', '26'].includes(h)),
  Object.fromEntries(Object.entries(hs).map(([k, v]) => [k, v.slice(0, 6)])),
);
const fsz = {};
document.querySelectorAll('body *').forEach((e) => {
  if (e.offsetParent && [...e.childNodes].some((n) => n.nodeType === 3 && n.data.trim())) {
    const f = getComputedStyle(e).fontSize;
    fsz[f] = (fsz[f] || 0) + 1;
  }
});
check('four text sizes', Object.keys(fsz).length <= 4, fsz);
const hud = $('#playback-bar').getBoundingClientRect(),
  pl = scope.staticCanvas.getBoundingClientRect();
check('playback bar clear of plot', hud.top >= pl.bottom - 1 && isCrisp());
await screenshot('c4_main');
$('#btn-theme-quick').click();
$('#btn-theme-quick').click();
$('[data-rail=review]').click();
await wait(200);
await screenshot('c4_light');
$('#btn-theme-quick').click();
$('[data-rail=review]').click();
$('[data-view=split]').click();
$('#scope-math-btn').click();
$('#scope-decode-btn').click();
$('#scope-more-btn').click();
await wait(200);
await screenshot('c4_split');
$('[data-view=analysis]').click();
await wait(100);
[...document.querySelectorAll('[data-rail=instruments]')][0].click();
$('[data-inst=bh]').click();
await wait(300);
await screenshot('c4_inst');
$('[data-view=bench]').click();
selectClear: {
  click(60, 60);
}
$('#tool-fit-sch').click();
await wait(500);
$('[data-view=split]').click();
check('layout switch re-fits', canvas._fitCam === canvas.targetCam);
await wait(100);
await screenshot('c4_split2');
key('?', { shiftKey: true });
await wait(200);
await screenshot('c4_help');
