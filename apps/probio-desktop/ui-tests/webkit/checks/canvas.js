check('boot: 10 components, sim loaded', state.schematic?.components.length === 10 && !!state.simSummary);
const m0 = inWindow(110, 76);
$('[data-rail=probes]').click();
await nextFrame();
await nextFrame();
check('drawer: canvas crisp 2 frames after open', isCrisp(), [surface.width / devicePixelRatio, canvasRect().width]);
let m1 = inWindow(110, 76);
check('drawer: content did not move', Math.hypot(m1[0] - m0[0], m1[1] - m0[1]) < 1, [m0, m1]);
$('[data-rail=probes]').click();
await wait(50);
check('drawer closed crisp', isCrisp());
// zoom anchored each frame
const [ax, ay] = [1000, 120];
const w0 = canvas.screenToWorld(ax, ay);
let drift = 0;
for (let i = 0; i < 12; i++) {
  wheel(ax, ay, { deltaY: -40, ctrlKey: false, metaKey: true });
  await nextFrame();
  const s = canvas.worldToScreen(...w0);
  drift = Math.max(drift, Math.hypot(s[0] - ax, s[1] - ay));
}
for (let i = 0; i < 20; i++) {
  await nextFrame();
  const s = canvas.worldToScreen(...w0);
  drift = Math.max(drift, Math.hypot(s[0] - ax, s[1] - ay));
}
check('zoom: cursor drift <0.5px', drift < 0.5, { drift, scale: canvas.cam.scale });
const s0 = canvas.cam.scale;
wheel(500, 200, { deltaX: 30, deltaY: 10 });
check('two-finger scroll pans, no zoom', canvas.cam.scale === s0);
canvas.fitToView(true);
// wheel over value label must not edit
const lr = canvas._valueLabelRects?.[0];
const lx = lr ? lr.x + lr.w / 2 : 0,
  ly = lr ? lr.y + lr.h / 2 : 0;
for (let i = 0; i < 10; i++) wheel(lx, ly, { deltaY: -30 });
await wait(200);
check('plain scroll over value does not edit', state.valueOverrides.size === 0, !!lr);
canvas.fitToView(true);
const lr2 = canvas._valueLabelRects[0];
for (let i = 0; i < 8; i++) wheel(lr2.x + lr2.w / 2, lr2.y + lr2.h / 2, { deltaY: -10, altKey: true });
await wait(250);
check('⌥scroll 80px = exactly 2 E24 steps', [...state.valueOverrides.values()][0], [...state.valueOverrides]);
key('z', { metaKey: true });
await wait(150);
// inspector
const before = inWindow(110, 76),
  w1 = canvasRect().width;
let [x, y] = partAt('R1');
click(x, y);
await wait(300);
const after = inWindow(110, 76);
check('select: canvas does not move or resize', canvasRect().width === w1 && Math.hypot(after[0] - before[0], after[1] - before[1]) < 0.01);
const over = (ref) => {
  const d = $('#dock-right').getBoundingClientRect(),
    [cx, cy] = partAt(ref),
    r = canvasRect();
  const X = cx + r.left,
    Y = cy + r.top;
  return X > d.left && X < d.right && Y > d.top && Y < d.bottom;
};
check('inspector open and part visible', !$('#dock-right').classList.contains('collapsed') && !over('R1'));
await screenshot('c1_insp');
[x, y] = partAt('V2');
click(x, y);
await wait(100);
check('rightmost part not covered', !over('V2'), $('#dock-right').className);
$('#btn-pin-right').click();
await wait(100);
check('pinned docks & crisp', isCrisp() && $('#dock-right').parentElement.id === 'workbench');
$('#btn-pin-right').click();
await wait(60);
$('[data-view=split]').click();
await wait(100);
check('split crisp', isCrisp());
await screenshot('c1_split');
$('[data-view=bench]').click();
await wait(60);
check('bench crisp', isCrisp());
const same = () => scope.visibleTraces.every((t) => t.color === canvas.traceColors.get(t.name));
check('schematic and scope agree on colours', scope.visibleTraces.length === 3 && same());
const vo = canvas.traceColors.get('vout');
$('[data-unprobe="vgate"]').click();
await wait(250);
check('removing a probe keeps other colours', canvas.traceColors.get('vout') === vo && same() && scope.visibleTraces.length === 2);
await screenshot('c1_end');
