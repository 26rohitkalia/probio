// Design Review: rows come in one by one, worst first, and each leads to its tool.
const root = $('#instrument-root');
const rows = () => [...root.querySelectorAll('#rv-rows .linter-row')].map((r) => r.innerText);
const asked = () => window.__calls.filter(([c]) => c === 'review_layout').length;
const open = async (ms = 400) => {
  if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
  await pause(30);
  $('[data-inst="review"]').click();
  await wait(ms);
};
const one = (area, verdict, headline, more = {}) => ({ area, part: null, net: null, verdict, headline, because: `${headline}, and why.`, todo: verdict === 'good' ? '' : 'Do this.', ...more });
const said = {
  pairs: [[], ['No pair is routed on the board']],
  crosstalk: [[one('crosstalk', 'bad', 'vin disturbs vout', { net: 'vout' })], []],
  emissions: [[one('emissions', 'good', 'Nothing stands out')], []],
  heat: [[one('heat', 'risky', 'R1 gets to 90 °C', { part: 'R1' })], []],
  switching: [[], ['No switching regulator or half bridge was found']],
  supplies: [[one('supplies', 'open', 'U1 on V33: Not routed yet', { part: 'U1', net: 'V33' })], []],
};
let release = null;
window.__review = async (area) => {
  if (release === null) await new Promise((r) => { release = r; });
  if (window.__reviewFails === area) throw 'The board can’t be read';
  return { area, name: area, judged: said[area][0], left_out: said[area][1] };
};

$('#btn-run').click();
await wait(500);
await open();
check('without a board it reviews the simulation, and says so', asked() === 0 && /there is no board yet/.test($('#rv-verdict').innerText), $('#rv-verdict')?.innerText);
window.__board = {
  file: '/p/t.kicad_pcb', hash: '7', layers: ['F.Cu', 'B.Cu'], nets: ['/vout'], schematic_nets: ['vout'], edges: [[[0, 0], [60, 0]]],
  tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.2, source: 0 }], pads: [], vias: [], fills: [], parts: [],
};
$('#btn-run').click();
await wait(500);
await open(150);
check('it says what it is doing', /Differential Pairs, 1 of 6/.test(root.querySelector('.inst-message').innerText), root.querySelector('.inst-message').innerText);
release();
await wait(500);
const heads = rows();
check('the worst comes first', /vin disturbs vout/.test(heads.find((h) => !/Checks|Limits/.test(h))) && heads.findIndex((h) => h.includes('R1 gets')) > heads.findIndex((h) => h.includes('vin disturbs')), heads);
check('what can’t be told is not called fine', heads.at(-1).includes('Not routed yet') && /Can’t tell/i.test(heads.at(-1)));
check('what is fine is folded away', $('#rv-fine summary').innerText === 'Fine: 1' && !$('#rv-fine').open);
check('and so is what was not judged', /Not judged: 2/.test($('#rv-left summary').innerText));
check('the verdict counts', /1 problem/i.test($('#rv-verdict').innerText), $('#rv-verdict').innerText);
await screenshot('review');

const before = asked();
await open();
check('nothing changed, nothing is solved again', asked() === before && rows().length === heads.length);
let opened = null;
window.__crosstalk = (q) => { opened = q.net; throw 'enough'; };
[...root.querySelectorAll('.linter-row')].find((r) => r.innerText.includes('vin disturbs')).click();
await wait(300);
check('a line leads to its tool, for the same net', state.activeInstrument === 'xtalk' && opened === 'vout', opened);

window.__reviewFails = 'heat';
await open();
root.querySelector('.inst-form').requestSubmit();
await wait(500);
check('one that fails doesn’t end the others', asked() === before + 6 && /Not judged: 3/.test($('#rv-left summary').innerText), $('#rv-left summary').innerText);
check('no script errors', !__errs.length, __errs.join('\n'));
