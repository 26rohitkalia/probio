// Fixes collected from the tools, reviewed together, and what Probio writes itself beside them.
const root = $('#instrument-root');
const open = async (kind) => {
  if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
  await pause(30);
  $(`[data-inst="${kind}"]`).click();
  await wait(300);
};
window.__board = { file: '/p/t.kicad_pcb', hash: '7', has_stackup: true, stackup: [], layers: ['F.Cu', 'B.Cu'], nets: ['/vout'], schematic_nets: ['vout'], edges: [[[0, 0], [60, 0]], [[60, 30], [60, 0]], [[60, 30], [0, 30]], [[0, 0], [0, 30]]], tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.4, source: 0 }], pads: [], vias: [], fills: [], parts: [] };
const change = { kind: 'apart', net: 'SCK', value: 0.8 };
window.__crosstalk = (q) => ({
  net: 'vout', verdict: 'bad', headline: 'SCK disturbs vout', because: '', todo: '', volts: 0.62, limit_v: 0.4, held_ohm: 1e4, held_by: 'R1', neighbours: [],
  fixes: [{ text: 'Keep SCK 0.80 mm away from vout', change, volts: 0.3, verdict: 'risky' }], tried: q.tried.map(() => 'Keep'), others: [], wave: [], map: null, notes: [],
});
const row = (area, verdict, headline, net) => ({ area, part: null, net, verdict, headline, because: '', todo: '' });
window.__review = (area, tried) => ({
  area, name: area, left_out: [], judged: area !== 'crosstalk' ? [] : [row(area, tried?.crosstalk.length ? 'good' : 'bad', tried?.crosstalk.length ? 'vout stays quiet' : 'SCK disturbs vout', 'vout')],
});
$('#btn-run').click();
await wait(300);
const tab = $('#dock-tab-fixes');
check('the tab is hidden while there is nothing in it', tab.classList.contains('hidden'));
await open('review');
await wait(300);
await open('xtalk');
const add = root.querySelector('[data-keep]');
add.click();
check('a fix is added from its tool', add.textContent === 'Added' && !tab.classList.contains('hidden') && $('#fixes-count').textContent === '1');
await screenshot('fix-buttons');
const r1 = part('R1');
canvas.cb.onSelectComponent(r1, 0, 0);
await wait(100);
const input = $('#insp-val-input');
input.value = '4.7k';
input.dispatchEvent(new Event('change', { bubbles: true }));
key('Enter', {}, input);
await wait(400);
tab.click();
await wait(100);
const panel = $('#fixes-panel');
check('changed values are listed beside it', /Value of R1/.test(panel.innerText) && /4\.7k/.test(panel.innerText) && /620 mV → 300 mV/.test(panel.innerText) && $('#fixes-count').textContent === '2', panel.innerText);
await screenshot('fix-list');
panel.querySelector('[data-do="review"]').click();
await wait(600);
const asked = window.__calls.filter(([c]) => c === 'review_layout').at(-1)[1];
check('the review takes them as made', asked.tried?.crosstalk[0].net === 'SCK' && $('#rv-with').checked, asked);
check('and says what they change', /Compared with the design without them: 1 resolved/.test($('#rv-change').innerText) && /SCK disturbs/.test($('#rv-gone').textContent), $('#rv-change').innerText);
await screenshot('review-with-fixes');
$('#rv-with').click();
await wait(500);
check('without them the design is as it was', root.querySelectorAll('#rv-rows .linter-row').length === 1 && $('#rv-change').classList.contains('hidden'), $('#rv-change').innerText);
tab.click();
panel.querySelector('[data-done]').click();
check('a fix that was made is ticked off', $('#fixes-count').textContent === '1' && panel.querySelector('.is-done'));
panel.querySelector('[data-drop-edit]').click();
await wait(400);
check('a value goes back to what the file says', !state.valueOverrides.size && !panel.querySelector('[data-drop-edit]'));
panel.querySelector('[data-drop]').click();
check('an empty list says how to fill it', /No fixes collected/.test(panel.innerText));
check('no script errors', !window.__errors?.length, window.__errors);
