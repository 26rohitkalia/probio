// Memory, a side of Signals: lanes with their delays, the nets of one of them, the eye, and what is said about the parts.
const root = $('#instrument-root');
const text = (selector) => root.querySelector(selector)?.innerText ?? '';
const asked = () => window.__calls.filter(([c]) => c === 'judge_memory').at(-1)?.[1].question;
const said = () => window.__calls.filter(([c]) => c === 'set_assumption').map(([, a]) => a);
const type = async (el, value) => { el.value = value; el.dispatchEvent(new Event('change', { bubbles: true })); await wait(200); };
const given = (part, key) => window.__assumptions.find((r) => r.part === part && key in r)?.[key] ?? null;
const bit = (name, ps, late, margin_ps) => ({ net: `DDR_${name}`, name, ps, late_ps: late, mm: ps / 7, vias: 2, add_mm: Math.max(0, (190 - ps) / 7), margin_ps });
window.__memory = ({ part, net }) => {
  if (net && !net.startsWith('DDR_')) throw `${net} belongs to no memory`;
  const kind = given('U7', 'memory_kind');
  const rate = given('U7', 'memory_rate');
  const file = given('U14', 'ibis_file');
  const isOther = kind === 'other';
  const eyed = net ?? 'DDR_DQ5';
  const lanes = [0, 1].map((n) => ({
    name: `Lane ${n}`, strobe: [bit(`DQS${n}_P`, 181, null, null), bit(`DQS${n}_N`, 182, null, null)], strobe_ps: 181.5, strobe_skew_ps: 1, after_clock_ps: n ? -50 : -26, spread_ps: n ? 23 : 70,
    bits: Array.from({ length: 8 }, (_, i) => bit(`DQ${8 * n + i}`, 123 + 8 * i, -58 + 8 * i, isOther ? null : [207 - 10 * i, (n ? 120 : 105) + 9 * i])),
  }));
  const wave = (k) => Array.from({ length: 65 }, (_, i) => [(i / 32 - 1) * 0.625, 0.75 + (k % 2 ? 0.35 : -0.35) * Math.tanh(6 * Math.cos((Math.PI * (i / 32 - 1)) / (1 + (k % 3)))) ]);
  return {
    net: eyed, verdict: 'open', headline: isOther ? 'DQ5 of lane 0 arrives 58 ps before its strobe' : 'Least margin 105 ps, on DQ5 of lane 0', because: 'A bit lasts 625 ps.', todo: file ? '' : 'Set the IBIS file of U14.',
    controller: 'U14', memory: part ?? 'U7', groups: [['U7', 'U14'], ['U8', 'U14']], kind: kind ?? 'ddr3', kind_name: 'DDR3', is_kind_guess: !kind, rate: rate ?? 1600, is_rate_guess: !rate, ui_ps: 625,
    odt_ohm: 60, is_odt_guess: true, strobe_error_ps: given('U7', 'strobe_error_seconds') == null ? null : given('U7', 'strobe_error_seconds') * 1e12, has_files: [!!file, false],
    models: file ? [['dq_34', 'DQ, 34 Ω'], ['dq_40', 'DQ, 40 Ω']] : [], is_unchosen: !!file && !given('U14', 'driver_model'), lanes,
    address: [{ name: 'Address and control', strobe: [bit('CK_P', 207, null, null), bit('CK_N', 208, null, null)], strobe_ps: 207, strobe_skew_ps: 1, after_clock_ps: null, spread_ps: 55, bits: [bit('A0', 153, -54, [459, 351]), bit('CAS', 157, -50, [456, 354])] }],
    eye: isOther ? null : { net: eyed, name: eyed.slice(4), traces: Array.from({ length: 24 }, (_, k) => wave(k)), clear: [[-0.16, 0.6], [0.145, 0.9]], reference_v: 0.75, corner: 'typical' },
    notes: ['Not validated against a measured board. No verdict is given'],
  };
};
window.__board = {
  file: '/p/t.kicad_pcb', hash: '7', layers: ['F.Cu'], nets: ['/SCK'], schematic_nets: ['SCK'], edges: [[[0, 0], [60, 0]]],
  tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.2, source: 0 }], pads: [], vias: [], fills: [], parts: [],
};
state.schematic.nets = [...state.schematic.nets, { id: 9999, name: 'DDR_DQ5', is_ground: false }];
$('#btn-run').click();
await wait(400);
$('[data-rail="instruments"]').click();
await wait(50);
openTile('mem');
await wait(400);
check('the first memory is shown, without a verdict', /Least margin 105 ps/.test(text('#mm-verdict')) && /Undetermined/.test(text('#sg-tab-mem')), text('.signal-body'));
check('what is assumed has a question mark', $('#mm-kind').options[0].text === 'DDR3?' && $('#mm-rate').options[0].text === '1600 MT/s?' && $('#mm-odt').options[0].text === '60 Ω?');
check('every memory can be chosen', $('#mm-part').options.length === 2 && $('#mm-part').options[1].text === 'U8 on U14');
check('lanes with what they are apart', /Lane 0/.test(text('#mm-lanes')) && /−26 ps/.test(text('#mm-lanes')) && /70 ps/.test(text('#mm-lanes')) && /Address and control/.test(text('#mm-lanes')), text('#mm-lanes'));
check('the lane of the worst net is open', $('[data-lane="Lane 0"]').getAttribute('aria-pressed') === 'true' && /DQ5/.test(text('#mm-bits')) && /105 ps/.test(text('#mm-bits')), text('#mm-bits'));
check('marks stay in their bar', [...root.querySelectorAll('.late-bar i')].every((i) => { const [a, b] = [i.getBoundingClientRect(), i.parentElement.getBoundingClientRect()]; return a.left >= b.left - 1 && a.right <= b.right + 1; }));
check('nothing is cut off', [...root.querySelectorAll('.inst-card *')].every((e) => e.scrollWidth <= e.clientWidth + 1 || !e.clientWidth || e.tagName === 'INPUT' || e.tagName === 'SELECT' || getComputedStyle(e).display === 'inline'), [...root.querySelectorAll('.inst-card *')].filter((e) => e.scrollWidth > e.clientWidth + 1 && e.clientWidth && getComputedStyle(e).display !== 'inline').map((e) => e.className || e.tagName).join());
await screenshot('memory');
root.querySelector('.signal-body').scrollIntoView({ block: 'end' });
$('#mm-notes').scrollIntoView({ block: 'end' });
await wait(200);
await screenshot('memory-eye');
$('[data-lane="Lane 1"]').click();
await wait(50);
check('another lane opens without a new answer', /DQ12/.test(text('#mm-bits')) && !/DQ5\b/.test(text('#mm-bits')));
root.querySelector('[data-eye="DDR_DQ12"]').click();
await wait(250);
check('the eye of any net can be asked for', asked().net === 'DDR_DQ12' && asked().part === 'U7' && /^DQ12 at U7/.test(text('#mm-eye-fig figcaption')), text('#mm-eye-fig figcaption'));
$('[data-lane="Address and control"]').click();
check('addresses are timed by the clock', /After the clock/i.test(text('#mm-bits')) && !root.querySelector('[data-eye]'), text('#mm-bits'));
await type($('#mm-rate'), '1333');
check('the rate belongs to the memory', said().at(-1).part === 'U7' && said().at(-1).figures.memory_rate === 1333, JSON.stringify(said().at(-1)));
await type($('#mm-error'), '80p');
check('so does the error of the controller', Math.abs(said().at(-1).figures.strobe_error_seconds - 80e-12) < 1e-20 && /80 ps/.test($('#mm-error').value), $('#mm-error').value);
window.__ibisFile = 'models/fpga.ibs';
$('#mm-from').click();
await wait(250);
check('a file belongs to its part, and its settings can be chosen', said().at(-1).part === 'U14' && $('#mm-from').textContent === 'fpga.ibs' && $('#mm-model').options.length === 3 && $('#mm-model').options[0].text === 'Not selected');
await type($('#mm-kind'), 'other');
check('of another kind only delays are shown', $('#mm-eye-fig').classList.contains('hidden') && /58 ps before/.test(text('#mm-verdict')));
check('no script errors', !__errs.length, __errs.join('\n'));
