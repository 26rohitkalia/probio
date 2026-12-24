const valueSteps = () => state.undoStack.filter((u) => u.kind === 'value');
canvas.fitToView(true);
await wait(50);
const insp = () => !$('#dock-right').classList.contains('collapsed');
const blank = [60, 60];
let [x, y] = partAt('R1');
click(x, y);
check('click selects part', state.selectedComp?.reference === 'R1' && insp());
pointer('pointerdown', ...blank);
pointer('pointermove', 120, 90);
check('pan shows grabbing', surface.style.cursor === 'grabbing');
pointer('pointerup', 120, 90);
check('pan keeps selection + inspector', state.selectedComp?.reference === 'R1' && insp());
pointer('pointerdown', ...blank);
pointer('pointermove', 200, 190);
const cb = { ...canvas.cam };
key('Escape');
check('Esc cancels pan, keeps selection', !canvas._draggingPan && canvas.cam.x !== cb.x && state.selectedComp);
pointer('pointerup', 200, 190);
click(...blank);
check('blank click deselects', !state.selectedComp && !insp());
// wire
const wire = (n) => {
  const w = state.schematic.wires
    .filter((w) => w.net === state.schematic.nets.find((k) => k.name === n).id)
    .sort((a, b) => Math.hypot(b.x1 - b.x2, b.y1 - b.y2) - Math.hypot(a.x1 - a.x2, a.y1 - a.y2))[0];
  return canvas.worldToScreen(w.x1 * 0.6 + w.x2 * 0.4, w.y1 * 0.6 + w.y2 * 0.4);
};
const n0 = state.probedNets.size;
let [wx, wy] = wire('vdd');
click(wx, wy);
check('select mode: wire click only selects net', state.probedNets.size === n0 && canvas.selectedNetName === 'vdd', $('#status-msg').textContent);
await screenshot('c2_net');
doubleClick(wx, wy);
await wait(150);
check('double-click probes wire', state.probedNets.has('vdd'));
key('Delete');
await wait(150);
check('Delete removes probe', !state.probedNets.has('vdd'), $('#toast-stack').textContent);
[...document.querySelectorAll('.toast-action')].pop().click();
await wait(150);
check('toast Undo restores it', state.probedNets.has('vdd'));
key('Backspace');
await wait(100);
key('v');
[wx, wy] = wire('vdd');
click(wx, wy);
await wait(100);
check('probe mode click probes', canvas.mode === 'probe' && state.probedNets.has('vdd'));
key('Escape');
check('Esc leaves probe mode', canvas.mode === 'select');
// keys
key('v', { metaKey: true });
check('⌘V ignored', canvas.mode === 'select');
key('f', { metaKey: true });
await wait(50);
check(
  '⌘F find part',
  state.modalKind === 'cmdk' && $('#modal-title').textContent.includes('Find Part') && $('#app-shell').inert,
  $('#cmdk-list').children.length,
);
await screenshot('c2_find');
key(' ', { code: 'Space' });
key('b');
check('dialog owns keys', !state.playing && !canvas.biasMap);
key('Escape', {}, $('#cmdk-input'));
await wait(150);
check('Esc closes dialog, app live again', !state.modalKind && !$('#app-shell').inert);
key('k', { metaKey: true });
await wait(20);
const inp = $('#cmdk-input');
inp.value = 'light';
inp.dispatchEvent(new Event('input'));
key('ArrowDown', {}, inp);
const during = document.documentElement.dataset.theme;
$('#modal-scrim').click();
await wait(150);
check('click-away reverts previewed theme', during === 'light' && document.documentElement.dataset.theme === 'obsidian', during);
key('Dead', { altKey: true, code: 'KeyE' });
check('⌥E ledger', state.energyLedgerOpen);
key('Dead', { altKey: true, code: 'KeyE' });
const z0 = canvas.targetCam.scale;
key('=', { metaKey: true });
check('⌘= zooms', canvas.targetCam.scale > z0);
key('0', { metaKey: true });
await wait(400);
// space
pointer('pointermove', 300, 300);
key(' ', { code: 'Space' });
check('space-hold: grab', surface.style.cursor === 'grab' && !state.playing);
[x, y] = partAt('R1');
const c0 = canvas.cam.x;
pointer('pointerdown', x, y);
pointer('pointermove', x + 50, y);
pointer('pointerup', x + 50, y);
keyUp(' ', { code: 'Space' });
check('space-drag pans over a part, no play', canvas.cam.x !== c0 && !state.playing && !state.selectedComp);
key(' ', { code: 'Space' });
keyUp(' ', { code: 'Space' });
check('space tap plays', state.playing);
key(' ', { code: 'Space' });
keyUp(' ', { code: 'Space' });
check('tap again stops', !state.playing);
// value drag + Esc / undo
canvas.fitToView(true);
const lab = () => {
  const c = part('R1');
  return canvas._valueLabelRects.find((r) => r.cid === c.id);
};
let l = lab();
let lx = l.x + l.w / 2,
  ly = l.y + l.h / 2;
pointer('pointerdown', lx, ly);
for (let i = 1; i <= 6; i++) {
  pointer('pointermove', lx + i * 14.5, ly);
  await wait(20);
}
await wait(250);
const mid = state.valueOverrides.get(1);
key('Escape');
await wait(300);
check('Esc reverts value drag, no undo entry', mid && mid !== '1k' && !state.valueOverrides.has(1) && !valueSteps().length, mid);
pointer('pointerup', lx, ly);
l = lab();
lx = l.x + l.w / 2;
ly = l.y + l.h / 2;
pointer('pointerdown', lx, ly);
for (let i = 1; i <= 3; i++) {
  pointer('pointermove', lx + i * 14.5, ly);
  await wait(600);
}
pointer('pointerup', lx, ly);
await wait(200);
check('slow drag = one undo step', valueSteps().length === 1 && valueSteps()[0].prev === '1k', [
  valueSteps().length,
  state.valueOverrides.get(1),
]);
key('z', { metaKey: true });
await wait(200);
check('undo restores', !state.valueOverrides.has(1));
// inline edit
[x, y] = partAt('R2');
doubleClick(x, y);
await wait(50);
const iv = $('#ive-input');
iv.value = '680';
iv.blur();
if (!state.valueOverrides.size) iv.dispatchEvent(new Event('blur'));
await wait(200);
check('click-away saves inline edit', state.valueOverrides.get(part('R2').id) === '680');
await screenshot('c2_edit');
doubleClick(x, y);
await wait(50);
iv.value = '1';
key('Escape', {}, iv);
await wait(100);
check('Esc discards, keeps selection', state.valueOverrides.get(part('R2').id) === '680' && state.selectedComp?.reference === 'R2');
pointer('pointerdown', ...blank);
pointer('pointermove', 150, 150);
surface.dispatchEvent(new PointerEvent('pointercancel'));
check('pointercancel ends drag', !canvas._draggingPan && !canvas._panStart);
// scope esc
const sv = scope.staticCanvas,
  sr = sv.getBoundingClientRect();
const S = (t, x, y) => sv.dispatchEvent(new PointerEvent(t, { bubbles: true, pointerId: 1, button: 0, clientX: sr.left + x, clientY: sr.top + y }));
const x0 = scope.xMin;
S('pointerdown', 500, 80);
S('pointermove', 600, 80);
const moved = scope.xMin !== x0;
key('Escape');
check('Esc cancels scope pan', moved && scope.xMin === x0 && !scope._dragTarget);
key('?', { shiftKey: true });
await wait(250);
await screenshot('c2_help');
