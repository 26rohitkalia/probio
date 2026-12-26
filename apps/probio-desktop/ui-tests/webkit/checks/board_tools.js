// The stackup and the ruler of the board.
const square = ([x, y], s) => [[x - s, y - s], [x + s, y - s], [x + s, y + s], [x - s, y + s]];
const all = [[0, 0], [60, 0], [60, 30], [0, 30]];
const layer = (name, thickness_mm, gap_mm = null, permittivity = null) => ({ name, thickness_mm, gap_mm, permittivity, loss_tangent: null });
window.__board = {
  file: '/p/t.kicad_pcb', hash: '7', layers: ['F.Cu', 'In1.Cu', 'In2.Cu', 'B.Cu'], nets: ['/vout', 'GND'], schematic_nets: ['vout', null], has_stackup: true,
  stackup: [layer('F.Cu', 0.035, 0.1, 4.2), layer('In1.Cu', 0.0175, 1.24, 4.6), layer('In2.Cu', 0.0175, 0.1, 4.2), layer('B.Cu', 0.035)],
  edges: [[[0, 0], [60, 0]], [[60, 30], [60, 0]], [[60, 30], [0, 30]], [[0, 0], [0, 30]]],
  tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.4, source: 0 }], pads: [{ reference: 'R2', number: '1', net: 0, layers: [0], at: [40, 20], hole: 0, shapes: [square([40, 20], 0.7)] }], vias: [],
  fills: [{ net: 1, layer: 1, outline: all }], parts: [{ reference: 'R2', back: false, corners: square([40, 20], 2) }],
};
$('#btn-run').click();
await wait(300);
$('#view-board').click();
await wait(400);
const board = window.__t.boardView.canvas;
$('#board-layer').click();
const card = $('#board-scale');
const rows = () => [...card.querySelectorAll('.stack-layer')];
check('the stackup lists the layers with what is between them', rows().length === 4 && /1\.55 mm/.test(card.innerText) && /1\.24 mm/.test(card.innerText) && /εr 4\.2/.test(card.innerText) && /35 µm/.test(rows()[0].innerText), card.innerText);
check('and what each is used for', /GND plane, 100 %/.test(rows()[1].innerText) && /1 track/.test(rows()[0].innerText) && /No tracks/.test(rows()[3].innerText), rows().map((r) => r.innerText));
rows()[2].click();
await wait(100);
check('a layer in it is the layer in view', board.layer === 2 && rows()[2].classList.contains('on') && $('#board-layer').innerText.trim() === 'In2.Cu');
key('PageUp'); key('PageUp'); key('PageUp');
await wait(100);
check('Page Up goes to the layer above, and stops at the top', board.layer === 0 && rows()[0].classList.contains('on'), board.layer);
await screenshot('stackup');

key('m');
check('M takes the ruler', board.ruler.on && $('#board-ruler').classList.contains('on'));
const r = board.canvas.getBoundingClientRect();
const send = (type, [x, y], extra = {}) => board.canvas.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 1, button: 0, clientX: r.left + x, clientY: r.top + y, ...extra }));
const press = (at, extra) => { send('pointermove', at, extra); send('pointerdown', at, extra); send('pointerup', at, extra); };
const near = (p, d = 4) => { const [x, y] = board.worldToScreen(p); return [x + d, y - d]; };
press(near([10, 12]));
send('pointermove', near([40, 20]));
await wait(60);
let m = board.ruler.result;
check('it holds on to track ends and pads', m && m.from.join() === '10,12' && m.to.join() === '40,20' && m.names.join() === 'track,R2 pin 1', m);
press(near([40, 20]));
send('pointermove', near([50, 28]));
check('a second click fixes it', board.ruler.result.isFixed && board.ruler.result.to.join() === '40,20');
await wait(60);
await screenshot('ruler');
check('it selects nothing', !state.selectedComp);
key('Escape');
check('Escape clears the measurement first', board.ruler.on && !board.ruler.result);
press(near([20, 25], 0));
send('pointermove', near([31, 25.8], 0), { shiftKey: true });
m = board.ruler.result;
check('Shift keeps it straight', Math.abs(m.to[1] - m.from[1]) < 1e-9 && m.to[0] - m.from[0] > 9, m);
key('Escape'); key('Escape');
check('then puts the ruler away', !board.ruler.on && card.querySelector('.stack'));
key('Escape');
check('then closes the stackup', !card.querySelector('.stack') || card.classList.contains('hidden'));

window.__board = { ...window.__board, hash: '8', has_stackup: false };
$('#btn-run').click();
await wait(500);
$('#board-layer').click();
check('a stackup that is only assumed says so', /no stackup of its own/.test(card.innerText), card.innerText);
check('no script errors', !window.__errors?.length, window.__errors);
