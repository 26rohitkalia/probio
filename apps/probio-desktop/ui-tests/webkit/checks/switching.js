// Switching Loop: the answer, its reasons, and each change shown on the board.
const root = $('#instrument-root');
const text = (selector) => root.querySelector(selector)?.innerText ?? '';
const open = async () => {
  if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
  await pause(30);
  $('[data-inst="switching"]').click();
  await wait(300);
};

await open();
check('a circuit without a stage says so', text('.inst-message').includes('No switching regulator'), text('.inst-card'));

const cells = (columns, rows, on) => Array.from({ length: columns * rows }, (_, i) => (on(i % columns, Math.floor(i / columns)) ? 1.2 : 0));
const ring = (w, h) => (c, r) => c >= 4 && r >= 4 && c < 4 + w && r < 4 + h && !(c >= 6 && r >= 6 && c < 2 + w && r < 2 + h);
const map = (w, h) => ({ origin: [6, 4], pitch: 0.5, columns: 60, layers: [[0, cells(60, 40, ring(w, h))], [1, cells(60, 40, (c, r) => r === 20 && c > 4 && c < 30)]] });
const stage = { name: 'U1', kind: 'step_down', rail: 1, switch: 2, back: 0, upper: 'U1', lower: 'D1', shunt: null, capacitors: ['C1', 'C2'] };
const report = (a) => ({
  stage, verdict: 'risky',
  copper: { nanohenries: 5.63, in_vias: 0.1, capacitors_nh: 0.4, capacitors: [{ part: 'R2', nanohenries: 6.2, share: 0.7 }, { part: 'C2', nanohenries: 9, share: 0.3 }], pieces: [{ net: 'vdd', nanohenries: 3.2 }, { net: 'GND', nanohenries: 2.4 }], milliohms: 12, grid_mm: 0.2, map: map(44, 24), middle: [20, 12] },
  missing: null, switches: { edge_ns: a.edgeNs ? [a.edgeNs, a.edgeNs] : [2, 8], node_pf: [50, 300], bodies_nh: [1, 3], edge_assumed: !a.edgeNs, node_assumed: true },
  ringing: a.volts ? { megahertz: [110, 285], peak_volts: [a.volts * 1.1, a.volts * 1.83], rail_volts: a.volts } : null, rating: null, target_nh: 1.5,
  headline: 'May ring too high', because: 'Its copper is 5.6 nH, 3.2 nH of it on vdd.', todo: 'Bring its copper under 1.5 nH.', snubber: [12, 9e-10],
});
const fix = (kind, what, nanohenries, w, h, verdict, texts, layer = 0) => ({ kind, what, beside: 'U1', nanohenries, ringing: { megahertz: [150, 400], peak_volts: [24.6, 33], rail_volts: 24 }, verdict, outline: [[[9, 8], [11, 8], [11, 10], [9, 10]], [[12, 8], [14, 8], [14, 10], [12, 10]]], layer, map: map(w, h), text: texts });
window.__stages = [{ name: 'U1', kind: 'step_down', rail: 'vdd', volts: 24 }, { name: 'Q2', kind: 'half_bridge', rail: 'vbus', volts: null }];
window.__loop = (a) => [report(a), [fix('move_capacitor', 'C1', 1.39, 14, 10, 'good', 'Move C1 next to U1 and D1'), fix('add_plane', 'B.Cu', 3.1, 30, 18, 'risky', 'Unbroken ground on B.Cu under it', 1)]];

const w = 60;
const square = ([x, y], s) => [[x - s, y - s], [x + s, y - s], [x + s, y + s], [x - s, y + s]];
window.__board = {
  file: '/p/t.kicad_pcb', hash: '7', layers: ['F.Cu', 'B.Cu'], nets: ['/vdd'], schematic_nets: ['vdd'],
  edges: [[[0, 0], [w, 0]], [[w, 30], [w, 0]], [[w, 30], [0, 30]], [[0, 0], [0, 30]]],
  tracks: [{ net: 0, layer: 0, from: [10, 9], to: [30, 9], width: 0.8, source: 0 }], pads: [{ reference: 'R2', number: '1', net: 0, layers: [0], at: [10, 9], hole: 0, shapes: [square([10, 9], 0.7)] }], vias: [],
  fills: [], parts: [{ reference: 'R2', back: false, corners: square([10, 9], 2) }],
};
$('#btn-run').click();
await wait(500);
await open();
check('the answer comes first', /May ring too high/.test(text('#sw-verdict')) && /under 1\.5 nH/.test(text('#sw-verdict')), text('#sw-verdict'));
check('the voltage of the rail is filled in and asked for', $('#sw-volts').value === '24 V' && window.__calls.filter(([c]) => c === 'run_switching_loop').at(-1)[1].volts === 24, $('#sw-volts').value);
check('ringing is called an estimate', /estimate/i.test(text('#sw-facts')) && /26 – 44 V/.test(text('#sw-facts')), text('#sw-facts'));
check('assumptions are listed', /Assumed.*switches in 2 – 8 ns.*50 – 300 pF/.test(text('#sw-notes')), text('#sw-notes'));
check('each change shows before and after', /Move C1 next to U1 and D1/.test(text('#sw-fixes')) && /5\.6 nH → 1\.4 nH/.test(text('#sw-fixes')), text('#sw-fixes'));
check('copper and capacitors are ranked', /vdd\s+3\.2 nH/.test(text('#sw-parts')) && /70%/.test(text('#sw-parts')), text('#sw-parts'));
await screenshot('switching');

$('#sw-edge').value = '5 ns';
root.querySelector('.inst-form').requestSubmit();
await wait(200);
check('a figure from the datasheet replaces the assumption', Math.abs(window.__calls.filter(([c]) => c === 'run_switching_loop').at(-1)[1].edgeNs - 5) < 1e-9 && !/switches in/.test(text('#sw-notes')), text('#sw-notes'));
$('#sw-edge').value = '-3';
root.querySelector('.inst-form').requestSubmit();
await wait(150);
check('nonsense is refused', /above zero/.test(text('.inst-message')), text('.inst-message'));
$('#sw-edge').value = '';
root.querySelector('.inst-form').requestSubmit();
await wait(200);

root.querySelector('[data-try="1"]').click();
await wait(500);
const view = window.__t.boardView;
const board = view.canvas;
const scale = $('#board-scale');
check('Try it goes to the board with the change', view.on && board.loop.max > 0 && scale.querySelector('.loop-option.on').innerText.includes('Move C1'), scale.innerText);
check('and says that nothing is written', /Nothing is written to KiCad/.test(scale.innerText));
await screenshot('switching-after');
scale.querySelector('[data-loop="0"]').click();
await wait(200);
check('one click compares with the board as it is', scale.querySelector('.loop-option.on').innerText.includes('5.6 nH') && !board.loop.outline, scale.innerText);
await screenshot('switching-before');
scale.querySelector('[data-loop="2"]').click();
await wait(200);
check('a plane is shown on its own layer', board.layer === 1);
await screenshot('switching-plane');
key('Escape');
await wait(150);
check('Esc puts it away', !board.loop && scale.classList.contains('hidden') && view.on);

await open();
$('#sw-stage').value = 'Q2';
$('#sw-stage').dispatchEvent(new Event('change', { bubbles: true }));
await wait(250);
check('another stage starts from its own voltage', $('#sw-volts').value === '' && /Enter the voltage/.test(text('#sw-notes')), text('#sw-notes'));
window.__loop = (a) => [{ ...report(a), copper: null, ringing: null, verdict: 'open', headline: 'Keep this loop under 1.5 nH', because: 'There is no board yet.', todo: 'Put a ceramic capacitor right at U1.' }, []];
root.querySelector('.inst-form').requestSubmit();
await wait(200);
check('before a layout it gives a target', /Keep this loop under 1\.5 nH/.test(text('#sw-verdict')) && !root.querySelector('[data-show]'), text('#sw-verdict'));
window.__loopFails = 'Stopped';
root.querySelector('.inst-form').requestSubmit();
await wait(150);
check('stopping says so', text('.inst-message') === 'Stopped', text('.inst-message'));
check('no script errors', !__errs.length, __errs.join('\n'));
