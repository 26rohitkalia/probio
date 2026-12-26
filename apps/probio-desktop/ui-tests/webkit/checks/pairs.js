// Differential Pairs: the worst pair, what it carries, its checks, a width that is tried, and the eye.
const root = $('#instrument-root');
const text = (selector) => root.querySelector(selector)?.innerText ?? '';
const calls = () => window.__calls.filter(([c]) => c === 'judge_pairs');
const asked = () => calls().at(-1)?.[1].question;
const open = async () => {
  if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
  await pause(30);
  openTile('pair');
  await wait(300);
};
const choose = async (input, value) => { input.value = value; input.dispatchEvent(new Event('change', { bubbles: true })); await wait(300); };
const row = (net, partner, kind, name, verdict, eye) => ({ net, partner, kind, kind_name: name, verdict, headline: `${net} and ${partner} are ${verdict}`, eye });
const pulse = (t) => Math.max(0, 1 - Math.abs(t) * 0.8);
const traces = Array.from({ length: 32 }, (_, p) => Array.from({ length: 81 }, (_, k) => [k * 5e-11, [0, 1, 2, 3, 4].reduce((v, n) => v + ((p >> n) & 1 ? 1 : -1) * pulse(k / 40 - 1 + n - 2), 0)]));
window.__pairs = (q) => {
  if (q.net === 'vin') throw 'vin is not half of a pair with tracks';
  const usb = row('USB_DP', 'USB_DM', q.kind ?? 'usb_high', q.kind === 'usb_full' ? 'USB full speed' : 'USB high speed', q.kind === 'usb_full' ? 'good' : 'risky', 0.91);
  const can = row('CANH', 'CANL', 'can', 'CAN', 'good', 0.99);
  const r = q.net === 'CANH' ? can : usb;
  const off = r.verdict === 'risky';
  return {
    ...r, is_kind_guess: !q.kind, because: 'At the far end the eye stays 91 % open in the worst case.', todo: off ? 'Make both 0.36 mm wide on F.Cu for 90 Ω.' : '',
    length_mm: [42.1, 42.5], skew_ps: 2.3, together: 0.93, common: 0.012, cable_file: q.cableFile ?? null,
    vias: [0, 1].map((h) => ({ net: ['USB_DP', 'USB_DM'][h], at: [20, 12], layers: [0, 1], stub_mm: 1.2, notch_ghz: 18, is_left_out: false, window: q.in3d ? { unknowns: 80634, loss_db: [0.67, 4.2 - h], why_not: null } : null })),
    checks: [{ name: 'Impedance', value: '118 to 131 Ω', limit: '90 Ω ± 10 %', verdict: r.verdict, text: 'Between the two halves', at: [[20, 12], 0] }, { name: 'Eye', value: '91 % open', limit: '75 %', verdict: 'good', text: 'Share of the full swing at the far end, for the worst bit pattern', at: null }, { name: 'Length match', value: '0.40 mm', limit: '', verdict: 'good', text: 'USB_DM is longer, by 2 ps', at: null }],
    fixes: off ? [{ text: 'Make both 0.36 mm wide on F.Cu for 90 Ω', sources: [0], width: 0.36, blocked_by: null }] : [],
    traces, pairs: [usb, can], notes: ['The limits are those of TI SPRAAR7.'],
  };
};
await open();
check('without a board it says what it needs', /works from the layout/.test(text('.inst-message')) && !asked(), text('.inst-message'));
const square = ([x, y], s) => [[x - s, y - s], [x + s, y - s], [x + s, y + s], [x - s, y + s]];
window.__board = {
  file: '/p/t.kicad_pcb', hash: '7', layers: ['F.Cu', 'B.Cu'], nets: ['/vout'], schematic_nets: ['vout'],
  edges: [[[0, 0], [60, 0]], [[60, 30], [60, 0]], [[60, 30], [0, 30]], [[0, 0], [0, 30]]],
  tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.2, source: 0 }], pads: [{ reference: 'R2', number: '1', net: 0, layers: [0], at: [30, 12], hole: 0, shapes: [square([30, 12], 0.7)] }], vias: [],
  fills: [], parts: [{ reference: 'R2', back: false, corners: square([30, 12], 2) }],
};
$('#btn-run').click();
await wait(500);
await open();
check('it opens with the worst pair and its kind as a guess', asked().net === null && asked().kind === null && /USB_DP and USB_DM/.test(text('#dp-verdict')) && $('#dp-kind').selectedOptions[0].text === 'USB high speed?', text('.inst-result'));
check('each check with what is asked for', /118 to 131/.test(text('#dp-checks')) && /90 Ω ± 10 %/.test(text('#dp-checks')) && /Outside/.test(text('#dp-checks')) && root.querySelectorAll('[data-place]').length === 1, text('#dp-checks'));
const cv = $('#dp-eye');
const pixels = cv.getContext('2d').getImageData(0, 0, cv.width, cv.height).data;
check('the eye is drawn', cv.width > 100 && pixels.some((v, i) => i % 4 === 3 && v > 0));
check('nothing is cut off', [...root.querySelectorAll('.inst-card *')].every((e) => e.scrollWidth <= e.clientWidth + 1 || !e.clientWidth || e.tagName === 'INPUT' || e.tagName === 'SELECT' || getComputedStyle(e).display === 'inline'));
await screenshot('pairs');
await choose($('#dp-kind'), 'usb_full');
check('what it carries can be said', asked().kind === 'usb_full' && asked().net === 'USB_DP' && $('#dp-kind').value === 'usb_full' && !root.querySelector('[data-try]'), JSON.stringify(asked()));
root.querySelector('[data-net="CANH"]').click();
await wait(300);
check('another pair keeps its own kind', asked().net === 'CANH' && asked().kind === null && /CANH and CANL/.test(text('#dp-verdict')), JSON.stringify(asked()));
await choose($('#dp-net'), 'USB_DP');
check('and the first remembers what was said', asked().kind === 'usb_full');
await choose($('#dp-kind'), '');
check('back to the guess', asked().kind === null && !!root.querySelector('[data-try]'));
await choose($('#dp-vias'), '3d');
check('vias can be solved in 3D', asked().in3d === true && asked().net === 'USB_DP' && $('#dp-vias').value === '3d' && /Up to 4\.2 dB/.test(text('#dp-facts')), text('#dp-facts'));
await choose($('#dp-net'), 'CANH');
check('but only for the pair it was asked for', asked().in3d === false && $('#dp-vias').value === '');
await choose($('#dp-net'), 'USB_DP');
$('#dp-cable').click();
await wait(200);
check('no file chosen changes nothing', asked().cableFile === null && $('#dp-cable').textContent === 'Add File…');
window.__cableFile = 'cables/usb_2m.s4p';
$('#dp-cable').click();
await wait(300);
check('a cable from a file is part of the question', asked().cableFile === 'cables/usb_2m.s4p' && $('#dp-cable').textContent === 'usb_2m.s4p', JSON.stringify(asked()));
await screenshot('pairs_cable');
$('#dp-cable-off').click();
await wait(300);
check('and can be removed', asked().cableFile === null && $('#dp-cable-off').classList.contains('hidden'));
const before = calls().length;
root.querySelector('[data-try]').click();
await wait(400);
const view = window.__t.boardView;
check('Try it changes the width and asks again', calls().length === before + 1 && view.edits?.size !== 0, String(calls().length - before));
root.querySelector('[data-place]').click();
await wait(400);
check('Show opens the board at the place', view.on);
key('Escape');
await open();
state.pairs.net = 'vin';
root.querySelector('.inst-form').requestSubmit();
await wait(300);
check('a net that is no pair says so and shows one', /not half of a pair.*instead/.test(text('#dp-notes')) && asked().net === null, text('#dp-notes'));
window.__pairsFail = 'No pair is routed on the board';
root.querySelector('.inst-form').requestSubmit();
await wait(200);
check('a board without one says so', text('.inst-message') === 'No pair is routed on the board');
check('no script errors', !__errs.length, __errs.join('\n'));
