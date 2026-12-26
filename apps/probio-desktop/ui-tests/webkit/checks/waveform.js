// Waveform, a side of Signals: without a file there is no verdict, with one there is, and a resistor can be tried.
const root = $('#instrument-root');
const text = (selector) => root.querySelector(selector)?.innerText ?? '';
const asked = () => window.__calls.filter(([c]) => c === 'judge_waveform').at(-1)?.[1].question;
const said = () => window.__calls.filter(([c]) => c === 'set_assumption').map(([, a]) => a);
const type = async (el, value) => { el.value = value; el.dispatchEvent(new Event('change', { bubbles: true })); await wait(150); };
const given = (about, key) => window.__assumptions.find((r) => (about.net ? r.net === about.net : r.part === about.part) && key in r)?.[key] ?? null;
const pin = (part, more = {}) => ({ part, pin: '7', file: null, model: null, choices: [], is_unchosen: false, problem: null, ...more });
window.__waveform = (q) => {
  if (q.net === 'nc') throw 'nc connects no two chips';
  const net = q.net ?? 'SCK';
  const file = given({ part: 'U1' }, 'ibis_file');
  const model = given({ net }, 'driver_model');
  const tried = q.seriesOhm != null;
  const verdict = !file || !model ? 'open' : tried ? 'good' : 'bad';
  const receiver = (part, over) => ({ at: pin(part), verdict: tried ? 'good' : over > 0.5 ? 'bad' : 'good', finding: tried ? '' : 'returns 0.23 V between the thresholds', thresholds: [0.8, 2], is_threshold_assumed: false, over_v: tried ? 0.1 : over, under_v: 0.2, back_v: tried ? 0 : 0.23, delay_ns: 0.756, corner: 'typical' });
  const wave = (k) => Array.from({ length: 200 }, (_, i) => [i * 0.05, i < 100 ? 3.3 * (1 - Math.exp(-i / (3 + k)) * Math.cos(i / 4)) : 3.3 * Math.exp(-(i - 100) / (3 + k)) * Math.cos((i - 100) / 4)]);
  return {
    net, beyond: null, verdict, headline: !file ? 'The driver of SCK is not known' : !model ? 'The driver setting of U1 is not known' : tried ? 'Clean at all receivers of SCK' : 'U2 pin 7 returns 0.23 V between the thresholds',
    because: 'On a clock this can count as a second edge.', todo: !file ? 'Set the IBIS file of U1.' : 'Add 30 Ω in series next to U1.',
    driver: pin('U1', file ? { file: 'chip.ibs', model: model ?? 'io_slow', choices: [['io_slow', 'GPIO, slow'], ['io_fast', 'GPIO, fast']], is_unchosen: !model } : {}),
    drive: file ? 'two_edges' : 'ramp', file_error: file ? 0.0048 : null, driver_ohm: [17.9, null], rise_ns: 0.219, supply_v: 3.3, drivers: ['U1', 'U2'],
    receivers: [receiver('U2', 2.22), receiver('U3', 0.3)], worst: 0, traces: ['typical', 'slow', 'fast'].map((corner, k) => ({ corner, points: wave(k) })),
    series_ohm: q.seriesOhm, windows: [], fix: verdict === 'bad' ? { ohm: 30, text: 'Add 30 Ω in series next to U1', verdict: 'good', over_v: 0.1, back_v: 0 } : null,
    notes: ['Typical, slow and fast corners are solved. Supply and ground of the chips are ideal'],
  };
};
window.__board = {
  file: '/p/t.kicad_pcb', hash: '7', layers: ['F.Cu'], nets: ['/SCK'], schematic_nets: ['SCK'], edges: [[[0, 0], [60, 0]]],
  tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.2, source: 0 }], pads: [], vias: [], fills: [], parts: [],
};
state.schematic.nets = [...state.schematic.nets, { id: 9999, name: 'SCK', is_ground: false }, { id: 9998, name: 'nc', is_ground: false }];
$('#btn-run').click();
await wait(400);
$('[data-rail="instruments"]').click();
await wait(50);
openTile('wave');
await wait(400);
check('without a file there is no verdict, and it says whose is missing', /Set the IBIS file of U1/.test(text('#wf-verdict')) && /Undetermined/.test(text('#sg-tab-wave')) && $('#wf-model').disabled, text('.signal-body'));
check('what is assumed has a question mark', /U1 pin 7\?/.test(text('#wf-facts')) && $('#wf-driver').options[0].text === 'U1?', text('#wf-facts'));

window.__ibisFile = 'models/chip.ibs';
$('#wf-file').click();
await wait(250);
check('the file belongs to the part', said().at(-1).part === 'U1' && said().at(-1).figures.ibis_file === 'models/chip.ibs' && $('#wf-file').textContent === 'chip.ibs', JSON.stringify(said().at(-1)));
check('a choice that was not made is said', $('#wf-model').options[0].text === 'Not selected' && $('#wf-model').options.length === 3 && !$('#wf-model').disabled, $('#wf-model').innerText);
await type($('#wf-model'), 'io_fast');
check('with the setting there is a verdict', said().at(-1).net === 'SCK' && said().at(-1).figures.driver_model === 'io_fast' && /returns 0\.23 V/.test(text('#wf-verdict')) && /Fail/.test(text('#sg-tab-wave')), text('#wf-verdict'));
check('receivers with what they see', /U2\.7/.test(text('#wf-receivers')) && /2\.2 V/.test(text('#wf-receivers')) && /756 ps/.test(text('#wf-receivers')) && root.querySelectorAll('[data-ibis]').length === 2, text('#wf-receivers'));
check('how well the model holds', /Within 0\.5 %/.test(text('#wf-facts')) && /18 Ω, —/.test(text('#wf-facts')), text('#wf-facts'));
check('nothing is cut off', [...root.querySelectorAll('.inst-card *')].every((e) => e.scrollWidth <= e.clientWidth + 1 || !e.clientWidth || e.tagName === 'INPUT' || e.tagName === 'SELECT' || getComputedStyle(e).display === 'inline'));
await screenshot('waveform');
root.querySelector('[data-try]').click();
await wait(200);
check('a resistor can be tried', asked().seriesOhm === 30 && /Clean/.test(text('#wf-verdict')) && /With 30 Ω in series/.test(text('#wf-tried')), text('#wf-tried'));
root.querySelector('[data-back]').click();
await wait(200);
check('and taken out again', asked().seriesOhm === null && !text('#wf-tried'));
await type($('#wf-hertz'), '25M');
check('a frequency belongs to the net', said().at(-1).figures.hertz === 25e6 && /25 MHz/.test($('#wf-hertz').value), $('#wf-hertz').value);
await type($('#wf-hertz'), 'fast');
check('nonsense is marked', $('#wf-hertz').getAttribute('aria-invalid') === 'true');
await type($('#wf-driver'), 'U2');
check('another driver forgets the setting', said().at(-1).figures.driven_by === 'U2' && said().at(-1).figures.driver_model === null);
await type($('#wf-net'), 'nc');
check('a net without receivers says so', /connects no two chips/.test(text('.inst-message')), text('.inst-message'));
check('no script errors', !__errs.length, __errs.join('\n'));
