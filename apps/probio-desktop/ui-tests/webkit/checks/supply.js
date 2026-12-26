// Supply Impedance: the answer at a chip, its capacitors, what to add, and the simulated net.
const root = $('#instrument-root');
const text = (selector) => root.querySelector(selector)?.innerText ?? '';
const asked = () => window.__calls.filter(([c]) => c === 'run_supply_impedance').at(-1)?.[1];
const submit = async () => { root.querySelector('.inst-form').requestSubmit(); await wait(250); };
const open = async () => {
  if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
  await pause(30);
  $('[data-inst="pdn"]').click();
  await wait(300);
};

await open();
check('without a chip on a supply it simulates a net', $('#pdn-at').value === 'simulated' && /Below target/.test(text('#pdn-verdict')) && !$('#pdn-volts').offsetParent, text('#pdn-verdict'));

const cells = (columns, rows, on) => Array.from({ length: columns * rows }, (_, i) => (on(i % columns, Math.floor(i / columns)) ? 1.2 : 0));
const ring = (w, h) => (c, r) => c >= 4 && r >= 4 && c < 4 + w && r < 4 + h && !(c >= 6 && r >= 6 && c < 2 + w && r < 2 + h);
const map = (w, h) => ({ origin: [6, 4], pitch: 0.5, columns: 60, layers: [[0, cells(60, 40, ring(w, h))], [1, cells(60, 40, (c, r) => r === 20 && c > 4 && c < 30)]] });
const hertz = Array.from({ length: 120 }, (_, i) => 1e4 * 10 ** (i / 30));
const z = (farads, nh) => hertz.map((f) => Math.hypot(0.01, 2 * Math.PI * f * nh * 1e-9 - 1 / (2 * Math.PI * f * farads)));
const cap = (part, nominal_f, farads, nanohenries, share, spare = false, estimated = false) => ({ part, kind: 'class_two', nominal_f, farads, case: '0603', ohm: 0.01, ohm_assumed: true, nanohenries, estimated, millimetres: 4, share, spare });
const report = (a) => ({
  net: a.net, part: a.part, volts: a.volts, verdict: 'risky', headline: 'Above the target', because: `${a.part} sees 1.1 Ω at 50 MHz, 1.7 times the target.`, todo: 'Put capacitors closer to U3.',
  target_ohm: a.volts * a.share / a.amps, band_hz: [1e5, a.upToHz], capacitors: [cap('R2', 1e-5, [5e-6, 8.2e-6], 4.4, 0.44), cap('C2', 1e-7, [1e-7, 1e-7], 4.2, 0.5), cap('C9', 1e-7, [1e-7, 1e-7], 21, 0.06, true, true)],
  unrouted: ['C7'], source: 'J1', hertz, ohms: z(5e-6, 3.5), ohms_nominal: z(1e-5, 3.5), weakest: { hertz: 5e7, ohms: 1.1, times: 1.7 }, holds_to_hz: 2.9e7, plane_pf: 76, planes_to_hz: 1e9, planes_resonate_hz: 3.8e8, grid_mm: 0.2, map: map(20, 12), middle: [10, 9],
});
const fix = (verdict, ohms) => ({ text: 'Add 2 × 100 nF next to U3', farads: [1e-7, 1e-7], outline: [[[9, 8], [11, 8], [11, 10], [9, 10]]], layer: 0, ohms: z(5e-6, 1.5), weakest: { hertz: 5e7, ohms, times: ohms / 0.66 }, verdict, map: map(10, 8) });
window.__loads = [{ net: 'vbus', part: 'U1', volts: null, capacitors: 1, pins: 1 }, { net: '+3V3', part: 'U3', volts: 3.3, capacitors: 3, pins: 4 }];
window.__supply = (a) => [report(a), [fix('good', 0.6)]];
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
check('it starts with a supply whose voltage is known', $('#pdn-volts').value === '3.3 V' && asked().part === 'U3' && asked().volts === 3.3 && !$('#pdn-ztarget').offsetParent, JSON.stringify(asked()));
check('what it asks for is in SI units', Math.abs(asked().share - 0.05) < 1e-12 && Math.abs(asked().amps - 0.25) < 1e-12 && asked().upToHz === 5e7, JSON.stringify(asked()));
check('the answer comes first', /Above the target/.test(text('#pdn-verdict')) && /660 mΩ/.test(text('#pdn-facts')) && /1\.1 Ω at 50 MHz/.test(text('#pdn-facts')), text('#pdn-facts'));
check('capacitors show what is left of them', /5 µF – 8\.2 µF of 10 µF/.test(text('#pdn-parts')) && /≈ 21 nH/.test(text('#pdn-parts')) && /Spare here/.test(text('#pdn-parts')), text('#pdn-parts'));
check('what was assumed or left out is said', /not included: C7/.test(text('#pdn-notes')) && /J1 feeds.*20 mΩ and 100 nH/.test(text('#pdn-notes')), text('#pdn-notes'));
check('the change shows before and after', /1\.1 Ω → 600 mΩ/.test(text('#pdn-fixes')) && /Pass/.test(text('#pdn-fixes')), text('#pdn-fixes'));
check('what the planes do is said', /Planes resonate from\s*380 MHz/i.test(text('#pdn-facts')) && /solved as cavities/.test(text('#pdn-notes')), text('#pdn-facts'));
await screenshot('supply');

$('#pdn-step').value = '1 A';
await submit();
check('a larger step asks for a lower target', /165 mΩ|170 mΩ/.test(text('#pdn-facts')), text('#pdn-facts'));
$('#pdn-share').value = '0';
await submit();
check('nonsense is refused', /above zero/.test(text('.inst-message')), text('.inst-message'));
$('#pdn-share').value = '5 %';
await submit();

root.querySelector('[data-try="1"]').click();
await wait(500);
const view = window.__t.boardView;
const scale = $('#board-scale');
check('Try it goes to the board with the change', view.on && view.canvas.loop.outline && /Supply \+3V3 at U3/.test(scale.innerText) && scale.querySelector('.loop-option.on').innerText.includes('Add 2 × 100 nF'), scale.innerText);
check('and says that nothing is written', /not written to KiCad/.test(scale.innerText));
await screenshot('supply-after');
key('Escape');
await wait(150);

await open();
$('#pdn-at').value = '0';
$('#pdn-at').dispatchEvent(new Event('change', { bubbles: true }));
await wait(200);
check('an unknown voltage is asked for', /voltage of vbus is not known/.test(text('.inst-message')), text('.inst-message'));
$('#pdn-at').value = 'simulated';
$('#pdn-at').dispatchEvent(new Event('change', { bubbles: true }));
await wait(300);
check('the simulated net is one choice away', /target is 10 Ω/.test(text('#pdn-verdict')) && !text('#pdn-parts') && !!$('#pdn-ztarget').offsetParent, text('#pdn-verdict'));
window.__supply = (a) => [{ ...report(a), capacitors: [], map: null, middle: null, unrouted: [], verdict: 'bad', headline: 'No capacitor on +3V3', because: 'Nothing holds it up.', todo: 'Put 100 nF right at U3.' }, []];
$('#pdn-at').value = '1';
$('#pdn-at').dispatchEvent(new Event('change', { bubbles: true }));
await wait(300);
check('a supply without capacitors says so', /No capacitor on \+3V3/.test(text('#pdn-verdict')) && !$('#pdn-plot').offsetParent && !root.querySelector('[data-show]'), text('#pdn-verdict'));
window.__supplyFails = 'Stopped';
await submit();
check('stopping says so', text('.inst-message') === 'Stopped', text('.inst-message'));
check('no script errors', !__errs.length, __errs.join('\n'));
