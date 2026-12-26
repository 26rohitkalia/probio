// Track Impedance: the verdict, a target and rise time of one's own, trying a width, and the board.
const root = $('#instrument-root');
const text = (selector) => root.querySelector(selector)?.innerText ?? '';
const calls = () => window.__calls.filter(([c]) => c === 'judge_impedance');
const asked = () => calls().at(-1)?.[1].question;
const open = async () => {
  if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
  await pause(30);
  openTile('line');
  await wait(300);
};
const type = async (input, value) => { input.value = value; input.dispatchEvent(new Event('change', { bubbles: true })); await wait(300); };
const cells = Array.from({ length: 60 * 30 }, (_, i) => (Math.floor(i / 60) === 12 && i % 60 > 9 && i % 60 < 31 ? 3 : 0));
window.__widths = {};
window.__impedance = (q) => {
  if (q.net === 'nc') throw 'nc has no tracks on the board';
  const isPair = !q.net || q.net === 'USB_DP';
  const isFixed = window.__widths[0] === 0.31;
  const target = q.targetOhm ?? (isPair ? 90 : null);
  const z = isFixed ? 90 : 109;
  const section = (layer, length_mm, ohm, gap_mm) => ({ layer, layer_name: ['F.Cu', 'B.Cu'][layer], width: isFixed ? 0.31 : 0.2, length_mm, ohm, height_mm: ohm ? 0.21 : null, gap_mm, picoseconds: 6 * length_mm, at: [20, 12] });
  return [{
    net: isPair ? 'USB_DP' : q.net, partner: isPair ? 'USB_DM' : null, verdict: isFixed ? 'good' : 'bad', headline: isFixed ? 'USB_DP and USB_DM have 90 Ω' : `They have 109 Ω, not ${target} Ω`,
    because: 'With edges of 1.0 ns, tracks longer than about 28 mm send them back where the impedance changes. This is 52 mm.', todo: isFixed ? '' : 'Make both 0.31 mm wide on F.Cu for 90 Ω.',
    target_ohm: target, ohm: [z, z + 0.4], length_mm: 52.34, picoseconds: 312, short_mm: 27.9, edge_s: q.edgeS ?? 1e-9, is_edge_assumed: !q.edgeS, loss_db: 0.31, loss_range_db: [0.29, 0.36], series_ohm: null,
    sections: [section(0, 46, z, isPair ? 0.15 : null), section(1, 6.3, null, null)],
    fixes: isFixed || !target ? [] : [{ text: `Make both 0.31 mm wide on F.Cu for ${target} Ω`, width: 0.31, layer: 0, sources: [0, 1], blocked_by: null }, { text: `Make both 0.40 mm wide on B.Cu for ${target} Ω`, width: 0.4, layer: 1, sources: [2], blocked_by: 'a via of GND' }],
    path: [{ kind: 'pad', name: 'U1.5', mm: 0, ohm: null, stub_mm: null, at: [10, 12], layer: 0 }, { kind: 'track', name: 'F.Cu', mm: 46, ohm: z, stub_mm: null, at: [20, 12], layer: 0 }, { kind: 'via', name: 'F.Cu to B.Cu', mm: 1.5, ohm: null, stub_mm: 0.4, at: [30, 12], layer: 0 }, { kind: 'track', name: 'B.Cu', mm: 6.3, ohm: null, stub_mm: null, at: [30, 12], layer: 1 }, { kind: 'pad', name: 'J1.2', mm: 0, ohm: null, stub_mm: null, at: [30, 12], layer: 0 }],
    map: { origin: [0, 0], pitch: 1, columns: 60, layers: [[0, cells]] }, notes: ['Solved from the cross-section.'],
  }, [{ net: 'USB_DP', partner: 'USB_DM', length_mm: 52.34 }, { net: 'SCK', partner: null, length_mm: 80 }]];
};
window.__pairs = (q) => ({ net: 'USB_DP', partner: 'USB_DM', kind: 'usb_high', kind_name: 'USB high speed', verdict: 'good', headline: 'It stays open', eye: 0.95, is_kind_guess: true, because: '', todo: '', length_mm: [52, 52], skew_ps: 0, together: 1, common: 0, cable_file: null, checks: [], vias: [], fixes: [], traces: [], pairs: [], notes: [], q });
await open();
check('without a board it says what it needs', /works from the layout/.test(text('.inst-message')) && !asked(), text('.inst-message'));
const square = ([x, y], s) => [[x - s, y - s], [x + s, y - s], [x + s, y + s], [x - s, y + s]];
window.__board = {
  file: '/p/t.kicad_pcb', hash: '7', layers: ['F.Cu', 'B.Cu'], nets: ['/USB_DP', '/USB_DM'], schematic_nets: ['USB_DP', 'USB_DM'],
  edges: [[[0, 0], [60, 0]], [[60, 30], [60, 0]], [[60, 30], [0, 30]], [[0, 0], [0, 30]]],
  tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.2, source: 0 }, { net: 1, layer: 0, from: [10, 12.4], to: [30, 12.4], width: 0.2, source: 1 }],
  pads: [{ reference: 'R2', number: '1', net: 0, layers: [0], at: [30, 12], hole: 0, shapes: [square([30, 12], 0.1)] }], vias: [], fills: [], parts: [{ reference: 'R2', back: false, corners: square([30, 12], 2) }],
};
$('#btn-run').click();
await wait(500);
await open();
check('it opens with an answer', asked().net === null && /109 Ω, not 90 Ω/.test(text('#li-verdict')) && /52\.34 mm/.test(text('#li-facts')) && /312 ps/.test(text('#li-facts')), text('.inst-result'));
check('pairs come first and together', $('#li-net').options[0].text === 'USB_DP and USB_DM · 52 mm' && $('#li-net').options[1].text === 'SCK · 80 mm' && $('#li-net').value === 'USB_DP');
check('what is assumed is a hint, not a value', $('#li-edge').value === '' && $('#li-edge').placeholder === '1 ns?' && $('#li-target').value === '90 Ω', $('#li-edge').placeholder);
check('stretches with their cross-section', /F\.Cu/.test(text('#li-sections')) && /0\.15 mm/.test(text('#li-sections')) && /No return/i.test(text('#li-sections')) && /Apart/.test(text('#li-sections')), text('#li-sections'));
check('a width that does not fit says why, and can’t be tried', /A via of GND is in the way/.test(text('#li-fixes')) && root.querySelectorAll('[data-try]').length === 1, text('#li-fixes'));
check('nothing is cut off', [...root.querySelectorAll('.inst-card *')].every((e) => e.scrollWidth <= e.clientWidth + 1 || !e.clientWidth || e.tagName === 'INPUT' || e.tagName === 'SELECT' || getComputedStyle(e).display === 'inline'));
await screenshot('impedance');
check('the path is shown from pad to pad', [...root.querySelectorAll('[data-step] b')].map((e) => e.textContent).join() === 'U1.5,109 Ω,Via,No plane,J1.2' && /Stub 0\.4 mm/.test(text('#sg-path')), text('#sg-path'));
check('the pair is named once for all sides', text('#sg-name') === 'USB_DP and USB_DM', text('#sg-name'));
const asks = (c) => window.__calls.filter(([k]) => k === c);
check('the other sides are evaluated for the same net', asks('judge_crosstalk').at(-1)[1].question.net === 'USB_DP' && asks('judge_pairs').at(-1)[1].question.net === 'USB_DP', JSON.stringify(asks('judge_pairs').at(-1)));
const pairsAsked = asks('judge_pairs').length;
$('#sg-tab-pair').click();
await wait(200);
check('a side that has its answer is not asked again', asks('judge_pairs').length === pairsAsked && /stays open/.test(text('#dp-verdict')) && /Pass/.test(text('#sg-tab-pair')), text('.signal-body'));
key('ArrowRight', {}, $('#sg-tab-mem'));
await wait(200);
check('arrows change the side', $('#sg-tab-line').getAttribute('aria-selected') === 'true' && document.activeElement === $('#sg-tab-line') && !!$('#li-net'));

await type($('#li-target'), '100 ohm');
check('a target of one’s own', asked().targetOhm === 100 && $('#li-target').value === '100 Ω', JSON.stringify(asked()));
await type($('#li-edge'), '500p');
check('and a rise time', Math.abs(asked().edgeS - 5e-10) < 1e-16 && /500 ps/.test($('#li-edge').value), $('#li-edge').value);
const before = calls().length;
await type($('#li-edge'), 'fast');
check('nonsense is marked and not asked', $('#li-edge').getAttribute('aria-invalid') === 'true' && calls().length === before);
await type($('#li-edge'), '');
await type($('#li-target'), '');
check('empty goes back', asked().edgeS === null && asked().targetOhm === null && $('#li-target').value === '90 Ω');
await type($('#li-net'), 'SCK');
check('a single net has no target of its own', asked().net === 'SCK' && $('#li-target').value === '' && $('#li-target').placeholder === 'Any' && !/Gap/i.test(text('#li-sections')), text('#li-sections'));
await type($('#li-net'), 'USB_DP');

root.querySelector('[data-show]').click();
await wait(400);
const view = window.__t.boardView;
check('it can be seen on the board', view.on && !!view.canvas.loop && /109 Ω/.test($('#board-scale').innerText) && /Furthest off/.test($('#board-scale').innerText), $('#board-scale').innerText);
await screenshot('impedance-board');
key('Escape');
await wait(100);
await open();
root.querySelector('[data-place="0"]').click();
await wait(300);
check('and one stretch of it', view.on && String(view.canvas.mark) === '20,12');
await open();
root.querySelector('[data-try="0"]').click();
await wait(700);
check('Try it makes both tracks wider and asks again', window.__widths[0] === 0.31 && window.__widths[1] === 0.31 && /have 90 Ω/.test(text('#li-verdict')) && !text('#li-fixes'), JSON.stringify(window.__widths) + text('#li-verdict'));
check('nothing was written to KiCad', !window.__calls.some(([c]) => /write|save_board|sync/.test(c)), window.__calls.map(([c]) => c).join(' '));
document.activeElement.blur();
key('z', { metaKey: true });
await wait(600);
check('and undo takes it back', !Object.keys(window.__widths).length, JSON.stringify(window.__widths));
state.signals.net = 'nc';
await open();
check('a net without tracks leaves the others', /nc can’t be evaluated/.test(text('#li-notes')) && /109 Ω/.test(text('#li-verdict')) && $('#li-net').options.length === 2, text('#li-notes'));
window.__impedanceFails = 'The board has no tracks';
root.querySelector('.inst-form').requestSubmit();
await wait(200);
check('an error is said', text('.inst-message') === 'The board has no tracks', text('.inst-message'));
check('no script errors', !__errs.length, __errs.join('\n'));
