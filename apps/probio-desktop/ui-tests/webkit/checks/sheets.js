const crumbs = () => $('#sheet-crumbs').innerText.replace(/\s+/g, ' ').trim();
check('single sheet: no breadcrumb', $('#sheet-crumbs').classList.contains('hidden'));
await openProject('/p/mixer.kicad_sch');
check('mixer opens with 4 sheet boxes', canvas.view.symbols.length === 4 && !$('#sheet-crumbs').classList.contains('hidden'), crumbs());
await screenshot('h_root');
const ch = canvas.view.symbols.find((b) => b.name === 'CH1');
const box = () => canvas.worldToScreen(ch.x + ch.w / 2, ch.y + ch.h / 2);
let [x, y] = box();
pointer('pointermove', x, y);
check('hover marks the box', canvas.hoveredSheet === ch && surface.style.cursor === 'pointer');
click(x, y);
check('single click only explains', canvas.sheetPath === '/' && $('#status-msg').textContent.includes('double-click'));
doubleClick(x, y);
await wait(100);
check('double-click opens CH1', canvas.sheetPath === ch.path && canvas.view.components.length > 10 && canvas.view.wires.length > 10, [
  crumbs(),
  canvas.view.components.length,
]);
await screenshot('h_ch1');
const inner = canvas.view.components.find((c) => /^R\d/.test(c.reference));
[x, y] = [...canvas.worldToScreen(inner.x, inner.y)];
click(x, y);
await wait(50);
check('parts on a sub-sheet are selectable', state.selectedComp === inner, inner.reference);
canvas.zoomBy(2);
await wait(900);
const cam = { ...canvas.targetCam };
key('ArrowUp', { altKey: true });
check('⌥↑ goes up, selection cleared', canvas.sheetPath === '/' && !state.selectedComp);
$('#crumb-menu').click();
await wait(30);
check('sheet menu lists all', document.querySelectorAll('[data-go]').length === 5);
[...document.querySelectorAll('[data-go]')].find((b) => b.dataset.go === ch.path).click();
check('view of each sheet is kept', Math.abs(canvas.cam.x - cam.x) < 1e-6 && canvas.cam.scale === cam.scale);
// saving a sheet as a KiCad block
const menuAt = async (px, py) => {
  pointer('pointermove', px, py);
  const r = surface.getBoundingClientRect();
  surface.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + px, clientY: r.top + py }));
  await pause(50);
};
key('ArrowUp', { altKey: true });
await wait(150);
await menuAt(...box());
check('a sheet box offers to open and save it', $('#ctx-menu').innerText.includes('CH1') && $('#ctx-menu [data-cx="block"]') && $('#ctx-menu [data-cx="open"]'), $('#ctx-menu').innerText);
$('#ctx-menu [data-cx="block"]').click();
await wait(100);
check('the block starts with the name of the sheet', $('#block-name').value === 'CH1');
await screenshot('save-block');
$('#block-form').requestSubmit();
await wait(100);
const savedBlock = __calls.filter(([c]) => c === 'save_design_block').at(-1)[1];
check('that sheet is saved, and KiCad has to be told once', savedBlock.sheet === ch.path && $('.block-path').textContent.endsWith('Probio.kicad_blocks'), savedBlock);
await screenshot('saved-block');
$('#block-done').click();
await wait(300);
window.__libraries = { known: [{ name: 'Mine', folder: '/l/Mine.kicad_blocks' }], new: null };
await menuAt(...box());
$('#ctx-menu [data-cx="block"]').click();
await wait(100);
$('#block-form').requestSubmit();
await wait(100);
check('an existing block is not replaced unasked', $('#block-save').textContent === 'Replace' && $('#block-message').innerText.includes('already has'));
$('#block-save').click();
await wait(400);
check('then it is', __calls.filter(([c]) => c === 'save_design_block').at(-1)[1].replace === true && !state.modalKind);
doubleClick(...box());
await wait(100);
// probing a net on a sub sheet, reveal
const lab = canvas.view.labels[0];
const net = canvas.view.wires.map((w) => state.schematic.nets.find((n) => n.id === w.net)).find((n) => n && !n.is_ground && n.name.startsWith('CH1'));
const other = state.schematic.components.find((c) => c.sheet_path !== '/' && c.sheet_path !== ch.path && /^R\d/.test(c.reference));
key('f', { metaKey: true });
await wait(30);
let inp = $('#cmdk-input');
inp.value = other.reference;
inp.dispatchEvent(new Event('input'));
key('ArrowDown', {}, inp);
check('find previews on the right sheet', canvas.sheetPath === other.sheet_path, other.reference);
key('Escape', {}, inp);
await wait(150);
check('Esc returns to where you were', canvas.sheetPath === ch.path, [canvas.sheetPath, ch.path, other.sheet_path]);
key('f', { metaKey: true });
await wait(30);
inp = $('#cmdk-input');
inp.value = other.reference;
inp.dispatchEvent(new Event('input'));
key('Enter', {}, inp);
await wait(300);
check('find jumps to it', canvas.sheetPath === other.sheet_path && state.selectedComp === other);
// session: edit on this sheet, probe, then restart
await window.__TAURI__.core.invoke('noop').catch(() => {});
$('[data-rail=probes]').click();
const ses = () => JSON.parse(localStorage['probio.session']);
[x, y] = canvas.worldToScreen(other.x, other.y);
doubleClick(x, y);
await wait(50);
$('#ive-input').value = '3k3';
key('Enter', {}, $('#ive-input'));
await wait(250);
const view = ses().recents[0].view;
check('session saved', view.sheet === other.sheet_path && view.edits.length === 1 && view.edits[0].to === '3k3', view.edits);
let f = await restartApp();
let t = f.contentWindow.__t;
check(
  'restart reopens project, sheet, edit',
  t.state.projectTitle === 'mixer' && t.schCanvas.sheetPath === other.sheet_path && t.state.valueOverrides.get(other.id) === '3k3',
  [t.state.projectTitle, f.contentWindow.__errs],
);
check('fitted', t.schCanvas._fitCam === t.schCanvas.targetCam);
check(
  'menu shows it selected under Recent',
  f.contentDocument.querySelector('#demo-select').value === 'path:/p/mixer.kicad_sch' &&
    !!f.contentDocument.querySelector('optgroup[label="Recent projects"]'),
);
f.remove();
// missing file
const before = state.projectTitle;
await openProject('/p/gone.kicad_sch');
check(
  'missing file: stays on current project, says why',
  state.projectTitle === before && $('#toast-stack').textContent.includes('No such file') && $('#demo-select').value === 'path:/p/mixer.kicad_sch',
  $('#demo-select').value,
);
const s2 = ses();
s2.last = { path: '/p/gone.kicad_sch' };
s2.recents.unshift({ path: '/p/gone.kicad_sch', title: 'gone', view: {} });
localStorage['probio.session'] = JSON.stringify(s2);
f = await restartApp();
check(
  'missing last project falls back to a demo',
  f.contentWindow.__t.state.isDemo &&
    !!f.contentWindow.__t.state.schematic &&
    f.contentDocument.querySelector('#toast-stack').textContent.includes('Remove from recents'),
  f.contentWindow.__errs,
);
f.remove();
await openProject('/p/hier.kicad_sch');
await screenshot('h_hier');
