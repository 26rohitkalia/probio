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
const way = { mm: 5, nets: [0, 1], points: [{ at: [10, 12], back: false }, { at: [15, 14], back: false }, { at: [20, 12], back: false }] };
const said = {
  distances: [[], ['No nets with 60 V or more between them']],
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
check('without a board it reviews the simulation, and says so', asked() === 0 && /No board file/.test($('#rv-verdict').innerText), $('#rv-verdict')?.innerText);
window.__board = {
  file: '/p/t.kicad_pcb', hash: '7', layers: ['F.Cu', 'B.Cu'], nets: ['/vout'], schematic_nets: ['vout'], edges: [[[0, 0], [60, 0]]],
  tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.2, source: 0 }], pads: [], vias: [], fills: [], parts: [],
};
$('#btn-run').click();
await wait(500);
await open(150);
check('it says what it is doing', /Creepage and Clearance, 1 of 7/.test(root.querySelector('.inst-message').innerText), root.querySelector('.inst-message').innerText);
release();
await wait(500);
const heads = rows();
check('the worst comes first', /vin disturbs vout/.test(heads.find((h) => !/Checks|Limits/.test(h))) && heads.findIndex((h) => h.includes('R1 gets')) > heads.findIndex((h) => h.includes('vin disturbs')), heads);
check('what is undetermined does not pass', heads.at(-1).includes('Not routed yet') && /Undetermined/i.test(heads.at(-1)));
check('what is fine is folded away', $('#rv-fine summary').innerText === 'Pass: 1' && !$('#rv-fine').open);
check('and so is what was not judged', /Not evaluated: 3/.test($('#rv-left summary').innerText));
check('the verdict counts', /1 problem/i.test($('#rv-verdict').innerText), $('#rv-verdict').innerText);
await screenshot('review');

const before = asked();
await open();
check('nothing changed, nothing is solved again', asked() === before && rows().length === heads.length);
let opened = null;
window.__crosstalk = (q) => { opened = q.net; throw 'enough'; };
[...root.querySelectorAll('.linter-row')].find((r) => r.innerText.includes('vin disturbs')).click();
await wait(300);
check('a line leads to its tool, for the same net', state.activeInstrument === 'signals' && state.signals.aspect === 'xtalk' && opened === 'vout', opened);

window.__reviewFails = 'heat';
await open();
root.querySelector('.inst-form').requestSubmit();
await wait(500);
check('one that fails doesn’t end the others', asked() === before + 7 && /Not evaluated: 4/.test($('#rv-left summary').innerText), $('#rv-left summary').innerText);

// Accepting, comparing, and the pins on the canvas.
delete window.__reviewFails;
root.querySelector('.inst-form').requestSubmit();
await wait(500);
const total = rows().length;
const rowWith = (text) => [...root.querySelectorAll('.linter-row')].find((r) => r.innerText.includes(text));
rowWith('R1 gets').querySelector('[data-do="accept"]').click();
const reason = rowWith('R1 gets').querySelector('.accept-form input');
check('accepting asks for a reason in place', document.activeElement === reason && state.activeInstrument === 'review');
rowWith('R1 gets').querySelector('form').requestSubmit();
check('an empty reason is refused', !window.__accepted?.length);
reason.value = 'Rated for 155 °C';
rowWith('R1 gets').querySelector('form').requestSubmit();
await wait(200);
check('an accepted finding leaves the list with its reason', rows().length === total - 1 && $('#rv-accepted summary').innerText === 'Accepted: 1' && /155 °C/.test($('#rv-accepted').textContent), rows());
said.heat[0][0].because = 'Another figure.';
said.crosstalk[0] = [one('crosstalk', 'risky', 'gate disturbs vout', { net: 'vout' })];
root.querySelector('.inst-form').requestSubmit();
await wait(500);
check('it returns when it changed', rows().some((r) => r.includes('R1 gets') && /Changed since it was accepted: Rated/.test(r)), rows());
check('the review is compared with the one before', /1 new, 1 resolved/.test($('#rv-change').innerText) && /New/.test(rowWith('gate disturbs').innerText) && /vin disturbs/.test($('#rv-gone').textContent), $('#rv-change').innerText);
root.querySelector('.inst-form').requestSubmit();
await wait(500);
check('the same result again keeps the comparison', /1 new, 1 resolved/.test($('#rv-change').innerText), $('#rv-change').innerText);
await screenshot('review-changes');

const real = window.__review;
let go;
window.__review = (area) => (area === 'heat' ? new Promise((_, fail) => { go = fail; }) : real(area));
root.querySelector('.inst-form').requestSubmit();
await wait(300);
root.querySelector('.btn-run').click();
go('Stopped');
await wait(200);
check('a stopped review keeps what it has, and says how far it got', /4 of 7 layout areas/.test($('#rv-verdict').innerText) && rows().length > 0 && $('#rv-done').classList.contains('hidden'), $('#rv-verdict').innerText);
window.__review = real;
root.querySelector('.inst-form').requestSubmit();
await wait(500);

$('[data-view="bench"]').click();
$('#view-schematic').click();
await wait(300);
const pins = () => [...document.querySelectorAll('.pin')];
check('findings are pinned on the schematic', pins().length > 0 && !$('#tool-findings').classList.contains('hidden'), pins().map((p) => p.innerText));
$('#view-board').click();
await wait(400);
check('and on the board, where its net runs', pins().length === 1, pins().map((p) => p.title));
const spot = pins()[0].getBoundingClientRect();
pins()[0].click();
await wait(200);
check('a pin opens its finding', !$('#finding-card').classList.contains('hidden') && /gate disturbs vout/.test($('#finding-card').innerText), $('#finding-card').innerText);
await screenshot('review-pins');
$('#board-static').dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, clientX: spot.x + 60, clientY: spot.y, deltaX: 40, deltaY: 0 }));
await wait(200);
check('pins follow the board', Math.abs(pins()[0].getBoundingClientRect().x - spot.x + 40) < 2, [pins()[0].getBoundingClientRect().x, spot.x]);
const at = $('#finding-card .mono').innerText;
$('#finding-card [data-step="1"]').click();
await wait(300);
check('the card steps through them', $('#finding-card .mono').innerText !== at, at);
key('Escape');
key('Escape');
await wait(100);
check('Escape closes the card', $('#finding-card').classList.contains('hidden'));
$('#tool-findings').click();
check('the pins can be hidden', !pins().length && !$('#tool-findings').classList.contains('on'));

// Creepage: the way over the board, the distances to enter, and the rule for KiCad
said.distances = [[one('distances', 'bad', 'Isolation across T1: 5.00 mm creepage, 6.40 mm required', { part: 'T1', net: 'vin', way })], []];
state.projectPath ||= '/p/t.kicad_sch';
await open();
root.querySelector('.inst-form').requestSubmit();
await wait(500);
check('without a distance there is no rule to write', $('#rv-rules').classList.contains('hidden'));
const amber = () => {
  const c = $('#board-overlay');
  const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
  let n = 0;
  for (let i = 0; i < d.length; i += 4) n += d[i] > 200 && d[i + 1] > 100 && d[i + 1] < 200 && d[i + 2] < 80 && d[i + 3] > 200;
  return n;
};
rowWith('Isolation across T1').querySelector('[data-do="show"]').click();
await wait(400);
check('its way is drawn on the board', amber() > 300, amber());
await screenshot('review-creepage');
$('#finding-card [data-open]').click();
await wait(300);
const field = root.querySelector('[data-key="isolation_creepage_mm"]');
check('its tool is where the distance is entered', state.activeInstrument === 'given' && !!field);
field.value = '6.4';
field.dispatchEvent(new Event('change', { bubbles: true }));
await wait(200);
check('in millimetres', root.querySelector('[data-key="isolation_creepage_mm"]').value === '6.4 mm', root.querySelector('[data-key="isolation_creepage_mm"]').value);
await open(600);
check('then the rule can be written', !$('#rv-rules').classList.contains('hidden'));
$('#rv-rules').click();
await wait(100);
check('and is', window.__calls.some(([c]) => c === 'write_distance_rules') && /1 rule written/.test($('#toast-stack').innerText), $('#toast-stack').innerText);
check('no script errors', !__errs.length, __errs.join('\n'));
