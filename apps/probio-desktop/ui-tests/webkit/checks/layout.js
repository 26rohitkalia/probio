if (!sessionStorage.phase) {
}
const D = (el, x0, y0, x1, y1) => {
  for (const [t, x, y] of [
    ['pointerdown', x0, y0],
    ['pointermove', x1, y1],
    ['pointerup', x1, y1],
  ])
    el.dispatchEvent(new PointerEvent(t, { bubbles: true, pointerId: 1, clientX: x, clientY: y }));
};
const pf = () => JSON.parse(localStorage['probio.ui'] || '{}');
$('[data-rail=instruments]').click();
D($('#sash-left'), 312, 300, 344, 300);
D($('#split-divider'), 600, 560, 600, 476);
$('#btn-theme-quick').click();
await wait(200);
check(
  'saved',
  pf().leftWidth === 300 && pf().theme === 'graphite' && pf().activeRail === 'instruments' && pf().leftOpen === true && pf().scopeHeight === 400,
  pf(),
);
key('k', { metaKey: true });
await wait(20);
const inp = $('#cmdk-input');
inp.value = 'light';
inp.dispatchEvent(new Event('input'));
key('ArrowDown', {}, inp);
check('preview is not saved', pf().theme === 'graphite');
key('Escape', {}, inp);
await wait(150);
check('still graphite', pf().theme === 'graphite');
// simulate restart
const f = document.createElement('iframe');
f.src = '/index.html';
f.style.cssText = 'position:fixed;inset:0;width:1440px;height:900px;z-index:9999;border:0';
document.body.append(f);
await wait(2000);
const d = f.contentDocument,
  t = f.contentWindow.__t;
check(
  'restored after restart',
  d.documentElement.dataset.theme === 'graphite' &&
    !d.querySelector('#dock-left').classList.contains('collapsed') &&
    d.querySelector('#dock-left').offsetWidth === 300 &&
    d.querySelector('#pane-waveforms').offsetHeight === 400 &&
    d.querySelector('#rail-pane-instruments').classList.contains('active'),
  [d.querySelector('#dock-left').offsetWidth, d.querySelector('#pane-waveforms').offsetHeight],
);
const b = t.schCanvas;
check('restored view is fitted', b._fitCam === b.targetCam && b.width === d.querySelector('#sch-canvas-wrap').offsetWidth);
// split fraction
f.remove();
$('[data-view=split]').click();
const r = $('#center-col').getBoundingClientRect();
D($('#split-divider'), r.left + 500, 300, r.left + r.width * 0.6, 300);
$('[data-view=bench]').click();
$('[data-view=split]').click();
check('split ratio kept', Math.abs($('#pane-schematic').offsetWidth / r.width - 0.6) < 0.01, pf().splitFraction);
$('#split-divider').dispatchEvent(new MouseEvent('dblclick'));
check('double-click resets split', pf().splitFraction === undefined && Math.abs($('#pane-schematic').offsetWidth / r.width - 0.5) < 0.02);
