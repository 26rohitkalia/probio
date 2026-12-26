// What the circuit can be asked: why a voltage, what matters, what breaking a part does, where the power goes.
window.__why = {
  vout: { complete: true, moves: [0, 12], steps: [
    { net: 'vout', volts: 6.1, text: 'R2 joins it to vdd (12 V). With 5.9 mA through it, 5.9 V is lost on the way.', parts: ['R2'] },
    { net: 'vdd', volts: 12, text: 'Nothing on the schematic makes this supply, so it is taken to be what its name says: 12 V.', parts: [] },
  ] },
};
window.__matters = { net: 'vout', measure: 'average', nominal: 6.1, parts: [
  { reference: 'R2', metric_at_low: 6, metric_at_high: 6.12, span: 0.12, tolerance_pct: 1 },
  { reference: 'C1', metric_at_low: 6.08, metric_at_high: 6.11, span: 0.03, tolerance_pct: 10 },
  { reference: 'R1', metric_at_low: 6.1, metric_at_high: 6.1, span: 1e-9, tolerance_pct: 1 },
] };
const row = (o) => ({ named: true, parent: null, part: null, heat: null, limit: null, takes: [], unknown: [], from: 'regulator', ...o });
window.__power = [
  row({ net: 'vdd', volts: 12, amps: 0.16, from: 'source', part: 'V1' }),
  row({ net: 'vout', volts: 3.3, amps: 0.5, parent: 2, part: 'U2', heat: 0.85, limit: [0.6, 'rating'], unknown: ['U3'] }),
  row({ net: 'vin', volts: 5, amps: 0.15, parent: 0, part: 'M1', heat: 1.05, limit: [0.14, 'heat'], takes: ['R1', 'R2', 'R3', 'R4'].map((part) => ({ part, amps: 0.02 })) }),
];
await loadFixture('rc');
await wait(300);
const inspector = $('#inspector-content') ?? $('#dock-right');

canvas.showNet('vout');
canvas.selectNet('vout');
await wait(300);
const why = () => $('[data-answer="why"]')?.innerText.trim() ?? '';
check('a net says why it is at its voltage', /^Why .*\?/.test(why()) && why().includes('5.9 V is lost') && why().includes('about its average'), why());
check('parts in a sentence lead to them', $('[data-answer="why"] [data-answer-part="R2"]') && !$('[data-answer="why"] [data-answer-part="vdd"]'));
$('[data-answer-part="R2"]').dispatchEvent(new PointerEvent('pointerenter'));
check('pointing at one marks it', canvas.externalHighlight?.compId === part('R2').id, canvas.externalHighlight);
$('[data-answer-part="R2"]').dispatchEvent(new PointerEvent('pointerleave'));
await screenshot('answers-why');

$('[data-answer="matters"] .insp-sec-head').click();
await wait(100);
check('nothing is solved before it is asked for', !__calls.some((c) => (c.cmd ?? c[0]) === 'find_parts_that_matter'));
$('#answer-matters').click();
await wait(400);
const effects = () => [...document.querySelectorAll('.effect')].map((e) => e.dataset.answerPart);
check('parts are listed by effect, without those that have none', effects().join() === 'R2,C1', effects());
check('and coloured on the schematic', canvas.marks?.parts.get('R2') === 1 && canvas.marks.parts.get('C1') === 0.25 && !canvas.marks.parts.has('R1'));
check('the card says what the colours mean', $('#sch-marks').innerText.includes('Sensitivity of vout'));
await screenshot('answers-matters');
$('#sch-marks .el-close').click();
check('it can be closed', !canvas.marks && $('#sch-marks').classList.contains('hidden'));

window.__gain = { vout: 0.4 };
click(...partAt('R1'));
await wait(200);
check('a part offers to be broken', $('#insp-fault-note').innerText.startsWith('Open or short'), $('#insp-fault-note').innerText);
$('[data-fault="OPEN"]').click();
await wait(700);
check('breaking it says what changed', /^1 net changed\./.test($('#insp-fault-note').innerText), $('#insp-fault-note').innerText);
check('and shows it', canvas.marks?.nets.has('vout') && $('#sch-marks').innerText.includes('Effect of R1 open'), $('#sch-marks').innerText);
await screenshot('answers-break');
key('Escape');
await wait(150);
key('Escape');
await wait(150);
check('Esc clears the colours after the selection', !canvas.marks);
click(...partAt('R1'));
await wait(200);
$('[data-fault="NORMAL"]').click();
window.__gain = null;
await wait(700);
check('repairing it leaves nothing marked', !canvas.marks && $('#insp-fault-note').innerText.startsWith('Open or short'));

key('Escape');
await wait(100);
key('e', { altKey: true, code: 'KeyE' });
await wait(200);
const rows = [...document.querySelectorAll('.pt-row')];
check('supplies are a tree', rows.map((r) => `${r.dataset.supplyNet}:${getComputedStyle(r).getPropertyValue('--depth').trim()}`).join() === 'vdd:0,vin:1,vout:2', rows.map((r) => r.dataset.supplyNet));
check('with what each regulator has to spare', rows[1].innerText.includes('107% of the 140 mA') && rows[1].innerText.includes('thermal limit') && rows[2].innerText.includes('83%'), rows[1].innerText);
check('small loads are summed', rows[1].innerText.includes('others 20 mA'), rows[1].innerText);
check('and what is not counted is said', rows[2].innerText.includes('Without U3'));
await screenshot('answers-power');
rows[2].click();
await wait(200);
check('a supply leads to its net', state.selectedNet === 'vout');
check('no script errors', !__errs.length, __errs.join('\n'));
