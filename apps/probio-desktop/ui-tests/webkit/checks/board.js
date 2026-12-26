// The board in place of the schematic: linked selection, colours, and trying track widths.
/** A board for the open circuit: parts in a row, a zone for ground, and a track for every other net. */
const makeBoard = (hash) => {
  const doc = state.schematic;
  const parts = doc.components.filter((c) => !c.reference.startsWith('#'));
  const nets = doc.nets.map((n) => n.name);
  const square = ([x, y], w, h) => [[x - w / 2, y - h / 2], [x + w / 2, y - h / 2], [x + w / 2, y + h / 2], [x - w / 2, y + h / 2]];
  const pads = parts.flatMap((c, i) => doc.pins.filter((p) => p.component === c.id && p.net != null).map((p, k) => {
    const at = [8 + i * 9, 10 + k * 4];
    return { reference: c.reference, number: p.number, net: p.net, layers: [0], at, hole: 0, shapes: [square(at, 1.6, 1.2)] };
  }));
  const tracks = nets.flatMap((_, net) => {
    const on = pads.filter((p) => p.net === net);
    return doc.nets[net].is_ground ? [] : on.slice(1).map((p, i) => ({ net, layer: 0, from: on[i].at, to: p.at, width: 0.3 }));
  }).map((t, source) => ({ ...t, source }));
  const w = 8 + parts.length * 9;
  const ground = doc.nets.findIndex((n) => n.is_ground);
  return {
    file: '/p/t.kicad_pcb', hash, has_stackup: true, stackup: [{ name: 'F.Cu', thickness_mm: 0.035, gap_mm: 1.51, permittivity: 4.5 }, { name: 'B.Cu', thickness_mm: 0.035, gap_mm: null }],
  layers: ['F.Cu', 'B.Cu'], nets: nets.map((n) => `/${n}`), schematic_nets: nets,
    edges: [[[0, 0], [w, 0]], [[w, 30], [w, 0]], [[w, 30], [0, 30]], [[0, 0], [0, 30]]],
    tracks, pads, vias: [{ net: ground, at: [4, 26], size: 0.8, drill: 0.4 }],
    fills: [{ net: ground, layer: 1, outline: [[1, 1], [w - 1, 1], [w - 1, 29], [1, 29]] }],
    parts: parts.map((c, i) => ({ reference: c.reference, back: false, corners: square([8 + i * 9, 12], 4, 8) })),
  };
};
const vdd = state.schematic.nets.findIndex((n) => n.name === 'vdd');
window.__flow = (b) => {
  const numbers = [];
  const own = b.tracks.map((t, i) => [t, i]).filter(([t]) => t.net === vdd);
  for (const [, i] of own) numbers.push(i, 0, -0.03, 1.5, 22);
  const at = numbers.length;
  for (let r = 0; r < 30; r++) for (let c = 0; c < 60; c++) numbers.push(20 * Math.exp(-((c - 20) ** 2 + (r - 12) ** 2) / 90));
  return {
    hash: b.hash, numbers, nets: [{ net: vdd, source: 'V2', tracks_at: 0, tracks: own.length, zones: [] }],
    heat: { origin: [0, 0], pitch: 1, columns: 60, rows: 30, at, parts: [['R2', 0.4, 18]] },
  };
};

check('without a board there is no switch', $('#view-board').classList.contains('hidden'));
key('g');
check('and its key says why', /no board/.test($('#status-msg')?.textContent || document.body.textContent));
window.__board = makeBoard('1');
window.__findings = [{ reference: 'R2', severity: 'INFO', headline: 'Far away', explanation: 'x', rule: 'far-capacitor', basis: 'calculated', fix: '', place: [30, 12] }];
$('#btn-run').click();
await wait(500);
check('a board brings the switch', !$('#view-board').classList.contains('hidden'));
const [mx, my] = partAt('R1');
click(mx, my);
await wait(200);
key('g');
await wait(400);
const pane = $('#pane-schematic');
const view = window.__t.boardView;
const board = view.canvas;
check('G shows the board', pane.classList.contains('shows-board') && view.on);
check('with the same part selected', board.selected.part === 'R1' && state.selectedComp?.reference === 'R1', board.selected);
await screenshot('board-copper');
const press = (x, y) => {
  const r = board.canvas.getBoundingClientRect();
  for (const type of ['pointermove', 'pointerdown', 'pointerup']) board.canvas.dispatchEvent(new PointerEvent(type, { bubbles: true, pointerId: 1, button: 0, clientX: r.left + x, clientY: r.top + y }));
};
const r2 = window.__board.pads.find((p) => p.reference === 'R2');
press(...board.worldToScreen(r2.at));
await wait(300);
check('a click on a pad selects its part', state.selectedComp?.reference === 'R2');
key('g');
await wait(400);
check('and it is still selected on the schematic', canvas.selectedCompId === part('R2').id && !canvas.covered);
key('g');
await wait(300);

for (const mode of ['volts', 'amps', 'heat']) {
  $(`[data-board-mode="${mode}"]`).click();
  await wait(200);
  check(`${mode} has a scale`, board.max > 0 && !$('#board-scale').classList.contains('hidden'), $('#board-scale').textContent);
  await screenshot(`board-${mode}`);
}
check('heat says that it is an estimate', /Estimate/.test($('#board-scale').textContent));

const i = window.__board.tracks.findIndex((t) => t.net === vdd);
const t = window.__board.tracks[i];
const middle = [(t.from[0] * 3 + t.to[0]) / 4, (t.from[1] * 3 + t.to[1]) / 4];
board.hovered = null;
press(...board.worldToScreen(middle));
await wait(400);
check('a click on a track selects its net', state.selectedNet === 'vdd', [state.selectedNet, view.track]);
check('and shows its current', /1\.5/.test($('[data-sec="track"]')?.textContent || ''), $('[data-sec="track"]')?.textContent);
await screenshot('board-track');
$('#track-enough').click();
await wait(500);
check('the suggested width is tried', Object.values(window.__widths).every((w) => w === 0.8) && board.widthOf(t) === 0.8, window.__widths);
check('and counts as an edit', $('#unsynced-count').textContent === '1');
const field = $('#track-width');
field.value = 'wide';
field.dispatchEvent(new Event('change'));
await wait(100);
check('a word is refused', $('#track-width').value === '0.8 mm', $('#track-width').value);
$('#track-width').value = '2';
$('#track-width').dispatchEvent(new Event('change'));
await wait(500);
check('too wide is said', /Too wide/.test($('[data-sec="track"]').textContent));
key('z', { metaKey: true });
await wait(400);
key('z', { metaKey: true });
await wait(400);
check('undo takes both back', !Object.keys(window.__widths).length && $('#unsynced-count').textContent === '0', window.__widths);

// Moving slides the picture, and draws it again only once at the end.
board.fitToView(true);
await wait(300);
const before = board.drawn;
const r = board.canvas.getBoundingClientRect();
for (let k = 0; k < 20; k++) {
  board.canvas.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, ctrlKey: true, deltaY: -4, clientX: r.left + 300, clientY: r.top + 200 }));
  await nextFrame();
}
await pause(400);
check('zooming draws the board once', board.drawn - before <= 2, board.drawn - before);
key('f');
await wait(500);
$('#board-layer').click();
$('.stack-layer[data-layer="1"]').click();
await wait(200);
check('the other layer can be looked at', board.layer === 1 && $('#board-layer').textContent.trim() === 'B.Cu');
await screenshot('board-back');

key('g');
await wait(300);
$('#tab-btn-linter, [data-dock="linter"], #dock-tab-linter')?.click();
const row = $('[data-place]');
check('a finding about a place says so', /On the board/.test(row?.textContent || ''));
row.click();
await wait(500);
check('and goes there', view.on && board.mark?.[0] === 30 && Math.abs(board.cam.x - 30) < 0.1, board.cam);
await screenshot('board-finding');

view.show(true);
press(...board.worldToScreen(middle));
await wait(300);
window.__board = makeBoard('2');
$('#btn-run').click();
await wait(600);
check('a board saved in KiCad is drawn again', board.board.hash === '2');

// Simulating with its copper.
const wires = (which) => $(`#wires-seg [data-wires="${which}"]`);
const runs = () => window.__calls.filter(([c]) => c === 'run_simulation').length;
check('a project with a board can be simulated with its copper', !$('#wires-seg').classList.contains('hidden') && wires('ideal').classList.contains('on'));
window.__wiring = { nets: [{ net: 'vdd', from: 'V2', places: [{ part: 'R2', milliohms: 4.2, nanohenries: 6.31 }], picofarads: 3.4 }], not_routed: ['out: R9'], grid_mm: 0.2, stackup_from_board: false, capacitors: [{ part: 'C1', nominal_f: 1e-5, farads: 4.2e-6 }] };
const runsBefore = runs();
wires('board').click();
await wait(700);
check('the switch tells the simulator and runs once', window.__wires === true && runs() === runsBefore + 1, [window.__wires, runs() - runsBefore]);
check('it says what was assumed', /not routed.*R9.*no stackup/.test($('#status-msg').textContent), $('#status-msg').textContent);
window.__t.showNetInInspector?.('vdd');
await wait(200);
const inspector = $('#dock-right').textContent;
check('a net shows what its copper is worth', /Copper from V2/.test(inspector) && /R2/.test(inspector) && /6\.31 ?nH/.test(inspector), inspector.slice(0, 400));
await screenshot('board-wires');
check('ceramics at supplies are counted', /1 ceramic at supplies at effective capacitance/.test($('#status-msg').textContent));
canvas.cb.onSelectComponent(part('C1'));
await wait(200);
check('a ceramic shows what is left of it', /Effective capacitance 4\.20? ?µF of 10(\.0)? ?µF/.test($('#dock-right').textContent), $('#dock-right').textContent.slice(0, 1500));
wires('board').click();
await wait(200);
check('pressing it again does nothing', runs() === runsBefore + 1);
wires('ideal').click();
await wait(600);
check('ideal wires are back', window.__wires === false && !/Copper from/.test($('#dock-right').textContent));
wires('board').click();
await wait(500);

window.__board = null;
$('#btn-run').click();
await wait(600);
check('without its board wires are ideal', $('#wires-seg').classList.contains('hidden') && window.__wires === false);
check('without its board the schematic is back', !view.on && $('#view-board').classList.contains('hidden'));
check('no script errors', !__errs.length, __errs.join('\n'));
