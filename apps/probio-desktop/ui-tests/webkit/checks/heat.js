// Board Temperature: the hottest place, heat that the user gives, and what would cool it.
const root = $('#instrument-root');
const text = (selector) => root.querySelector(selector)?.innerText ?? '';
const asked = () => window.__calls.filter(([c]) => c === 'run_board_heat').at(-1)?.[1];
const submit = async () => { root.querySelector('.inst-form').requestSubmit(); await wait(250); };
const open = async () => {
  if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
  await pause(30);
  $('[data-inst="heat"]').click();
  await wait(300);
};
const type = async (input, value) => { input.value = value; input.dispatchEvent(new Event('change', { bubbles: true })); await wait(250); };
const w = 60;
const hill = (top, wide) => Array.from({ length: 60 * 30 }, (_, i) => top * Math.exp(-(((i % 60) - 20) ** 2 + (Math.floor(i / 60) - 12) ** 2) / wide));
const map = (top, wide) => ({ origin: [0, 0], pitch: 1, columns: 60, layers: [[0, hill(top, wide)], [1, hill(top * 0.8, wide)]] });
const line = (part, watts, board_c, inside_c, is_given = false) => ({ part, watts, is_given, board_c, inside_c, limit_c: 125 });
const report = (a) => ({
  verdict: 'bad', headline: 'R2 gets to about 141 °C', because: 'It turns 1.00 W into heat. The board under it gets to 109 °C, and its inside is 32 °C warmer.', todo: 'Add copper around it, or reduce its dissipation.',
  air_c: a.airC, watts: 1.4, copper_watts: 0.12,
  parts: [line('R2', a.watts.R2 ?? 1, 109, 141, a.watts.R2 != null), line('M1', 0.28, 71, null), line('Q9', 2, null, 149)],
  tracks: [{ index: 0, net: '/vdd', layer: 'F.Cu', width: 0.8, amps: 2.2, c: 64, at: [20, 9] }],
  unknown: ['U7'].filter((u) => a.watts[u] == null), map: map(84, 60), middle: [20, 12],
});
const fixes = [
  { text: '390 mm² more of GND on F.Cu and B.Cu, with 8 vias of 0.3 mm at R2', c: 82, verdict: 'good', outline: [[[12, 6], [28, 6], [28, 18], [12, 18]]], layer: 0, map: map(40, 200) },
  { text: '8 vias of 0.3 mm at R2, to GND', c: 118, verdict: 'risky', outline: [[[19, 11], [21, 11], [21, 13], [19, 13]]], layer: 0, map: map(66, 90) },
];
window.__heat = (a) => [report(a), fixes];
const seconds = Array.from({ length: 60 }, (_, i) => 0.002 * 1.26 ** i);
const place = (name, highest_c, limit_after_s, more = {}) => ({ name, is_track: false, is_inside: true, highest_c, settled_c: 141, limit_c: 125, limit_after_s, limit_earliest_s: limit_after_s && limit_after_s * 0.7, settles_s: 240, ...more });
window.__heatTime = (pulse) => ({
  verdict: pulse.onS ? 'good' : 'bad', pulse,
  headline: pulse.onS ? 'R2 peaks at about 58 °C after one pulse of 1 s' : 'R2 reaches 125 °C after about 95 s',
  because: 'It dissipates 1.00 W while on. 66 s at the earliest, within the expected error.',
  places: [place('R2', pulse.onS ? 58 : 141, 95), place('/vdd', 64, null, { is_track: true, is_inside: false, limit_c: 105 })],
  seconds, c: seconds.map((t) => 25 + 30 * (1 - Math.exp(-t)) + 86 * (1 - Math.exp(-t / 90))), not_followed: [],
});
const square = ([x, y], s) => [[x - s, y - s], [x + s, y - s], [x + s, y + s], [x - s, y + s]];
window.__board = {
  file: '/p/t.kicad_pcb', hash: '7', layers: ['F.Cu', 'B.Cu'], nets: ['/vdd'], schematic_nets: ['vdd'],
  edges: [[[0, 0], [w, 0]], [[w, 30], [w, 0]], [[w, 30], [0, 30]], [[0, 0], [0, 30]]],
  tracks: [{ net: 0, layer: 0, from: [10, 9], to: [30, 9], width: 0.8, source: 0 }], pads: [{ reference: 'R2', number: '1', net: 0, layers: [0], at: [20, 12], hole: 0, shapes: [square([20, 12], 0.7)] }], vias: [],
  fills: [], parts: [{ reference: 'R2', back: false, corners: square([20, 12], 2) }],
};
$('#btn-run').click();
await wait(500);
await open();
check('it asks with usual surroundings', asked().airC === 25 && asked().limitC === 125 && !Object.keys(asked().watts).length, JSON.stringify(asked()));
check('the hottest part comes first', /R2 gets to about 141/.test(text('#bt-verdict')) && /1\.4 W/.test(text('#bt-facts')) && /141 °C/.test(text('#bt-facts')), text('#bt-facts'));
check('what is not known is said', /Package not known/.test(text('#bt-parts')) && /Stands free/.test(text('#bt-parts')) && /U7/.test(text('#bt-parts')), text('#bt-parts'));
check('changes show before and after', /141 °C → 82 °C/.test(text('#bt-fixes')) && /Near limit/.test(text('#bt-fixes')), text('#bt-fixes'));
check('tracks show where they get to', /\/vdd\s+F\.Cu\s+0\.8 mm\s+2\.2 A\s+64 °C/.test(text('#bt-tracks')), text('#bt-tracks'));
check('time to the limit is told', /R2 reaches 125 °C after about 95 s/.test(text('#bt-time-verdict')) && /95 s/.test(text('#bt-time table')) && /Never/.test(text('#bt-time table')) && /4 min/.test(text('#bt-time table')), text('#bt-time'));
check('constant load unless a pulse is given', asked().pulse.onS === null && asked().pulse.periodS === null, JSON.stringify(asked().pulse));
await screenshot('heat');
$('#bt-pulse').value = '500m';
$('#bt-period').value = '5';
await submit();
check('a pulse is asked for', asked().pulse.onS === 0.5 && asked().pulse.periodS === 5 && /peaks at about 58/.test(text('#bt-time-verdict')) && /Peak/.test(text('#bt-time table')), JSON.stringify(asked().pulse));
$('#bt-pulse').value = 'long';
const asks = window.__calls.length;
await submit();
check('a pulse that is no time is not asked for', window.__calls.length === asks && /pulse width/i.test(text('.inst-message')), text('.inst-message'));
$('#bt-pulse').value = '';
$('#bt-period').value = '';
await submit();

await type(root.querySelector('[data-watts="U7"]'), '800m');
check('heat can be given', asked().watts.U7 === 0.8, JSON.stringify(asked().watts));
await type(root.querySelector('[data-watts="R2"]'), '2 W');
check('and takes the place of the simulation', asked().watts.R2 === 2 && /Yours/.test(text('#bt-parts')), text('#bt-parts'));
const before = window.__calls.length;
await type(root.querySelector('[data-watts="R2"]'), 'hot');
check('nonsense is marked and not asked', root.querySelector('[data-watts="R2"]').getAttribute('aria-invalid') === 'true' && window.__calls.length === before);
await type(root.querySelector('[data-watts="R2"]'), '');
check('empty goes back to the simulation', !('R2' in asked().watts), JSON.stringify(asked().watts));
const add = $('#bt-add');
const other = add.options[1].value;
add.value = other;
add.dispatchEvent(new Event('change', { bubbles: true }));
await wait(60);
check('another part can be added', document.activeElement.dataset.watts === other, other);
$('#bt-limit').value = 'x';
await submit();
check('a wrong limit is refused', /must be a number/.test(text('.inst-message')), text('.inst-message'));
$('#bt-limit').value = '125';
await submit();

root.querySelector('[data-try="1"]').click();
await wait(500);
const view = window.__t.boardView;
const scale = $('#board-scale');
check('Try it goes to the board with the change', view.on && view.canvas.loop.outline && scale.querySelector('.loop-option.on').innerText.includes('390 mm²'), scale.innerText);
check('all pictures have the same colours', Math.abs(view.canvas.loop.max - 84) < 1 && /Air, 25 °C/.test(scale.innerText) && /109 °C/.test(scale.innerText), `${view.canvas.loop.max} ${scale.innerText}`);
await screenshot('heat-after');
scale.querySelector('[data-loop="0"]').click();
await wait(200);
check('and back to how it is', !view.canvas.loop.outline && Math.abs(view.canvas.loop.max - 84) < 1);
await screenshot('heat-before');
key('Escape');
await wait(150);
await open();
window.__heat = (a) => [{ ...report(a), verdict: 'open', headline: 'No heat source known', because: 'Nothing in the last run gives off heat that matters.', todo: '', parts: [], tracks: [], unknown: [], map: null, middle: null, watts: 0, copper_watts: 0 }, []];
await submit();
check('a board without heat says so', /No heat source known/.test(text('#bt-verdict')) && !root.querySelector('[data-show]') && !!$('#bt-add'), text('#bt-verdict'));
window.__heatFails = 'Stopped';
await submit();
check('stopping says so', text('.inst-message') === 'Stopped', text('.inst-message'));
check('no script errors', !__errs.length, __errs.join('\n'));
