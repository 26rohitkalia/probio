// Parts that are not simulated as themselves are marked wherever a result is read.
check('nothing is flagged when every part has its model', $('#status-models').classList.contains('hidden'));

window.__modelNotes = [
  { component: 3, reference: 'M1', part: 'IRFZ44N', left_out: false, reason: 'simulated as a generic small N-channel MOSFET' },
  { component: 2, reference: 'C1', part: 'X', left_out: true, reason: 'no model for this part' },
];
$('#btn-run').click();
await wait(400);
check('status bar counts them', $('#status-models').textContent === '≈ 1 approximated · 1 left out', $('#status-models').textContent);

$('#status-models').click();
await wait(100);
const list = $('#model-notes-list').innerText;
check('review panel says why, left-out parts first', list.indexOf('C1') < list.indexOf('M1') && list.includes('N-channel'), list);

const label = canvas._layoutLabels(canvas._baseCtx).find((l) => l.comp?.reference === 'M1');
check('the part is marked on the schematic', label.refText === 'M1 ≈');
click(...partAt('M1'));
await wait(100);
check('the inspector explains and offers a fix', $('.insp-note')?.textContent.includes('N-channel MOSFET') && !!$('#insp-import-model'));
await screenshot('models');

window.__modelNotes = [];
$('#btn-run').click();
await wait(400);
check('marks go away with the problem', canvas.modelNotes.size === 0 && $('#status-models').classList.contains('hidden'));
