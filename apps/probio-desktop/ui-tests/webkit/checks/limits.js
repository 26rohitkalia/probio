// Pass/fail limits: set from the scope, judged on every run, drawn on the traces.
const panel = $('#dock-body-limits');
const saved = () => __calls.filter(([c]) => c === 'save_limits').map(([, a]) => a.limits);
const cell = (row, name) => panel.querySelector(`[data-row="${row}"] [data-edit="${name}"]`);
const enter = (row, name, value) => {
  const el = cell(row, name);
  el.focus();
  el.value = value;
  el.dispatchEvent(new Event('change', { bubbles: true }));
};
const status = (row) => panel.querySelector(`[data-row="${row}"] [data-status]`).textContent;
const run = async () => { $('#btn-run').click(); await wait(400); };
const setLimitOn = async (trace) => {
  $('#dock-tabs [data-dock="scope"]').click();
  const card = $(`[data-chip-trace="${trace}"]`);
  const r = card.getBoundingClientRect();
  card.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: r.left + 5, clientY: r.top + 5 }));
  await pause(50);
  $('#ctx-menu [data-cx="limits"]').click();
  await pause(50);
};

$('#dock-tabs [data-dock="limits"]').click();
await wait(50);
check('an empty list explains itself', panel.innerText.includes('No limits yet'));
check('nothing in the status bar without limits', $('#status-limits').classList.contains('hidden'));

window.__offered = [{ name: 'Ripple', expression: 'vpp(V(vdd))', min: null, max: 50, unit: 'mV', analysis: 'tran' }];
window.dispatchEvent(new Event('focus'));
await wait(100);
check('limits of a block are offered', panel.innerText.includes('A limit came with a block'), panel.innerText);
await screenshot('limits-offer');
panel.querySelector('[data-take]').click();
await wait(150);
check('and taken', saved().at(-1)[0].max === 0.05 && !panel.querySelector('[data-take]'), saved());
panel.querySelector('[data-remove]').click();
await wait(150);
window.__offered = [];
window.dispatchEvent(new Event('focus'));
await wait(100);
__calls.length = 0;

await setLimitOn('vout');
check('"Set Limits" opens a new row on that signal, ready to type', document.activeElement === cell(0, 'max') && cell(0, 'signal').value === 'vout');
check('a row without numbers is not saved', saved().length === 0);
enter(0, 'max', '15');
await wait(100);
check('one number saves it', saved().length === 1 && saved()[0][0].max === 15 && saved()[0][0].analysis === 'tran' && !('id' in saved()[0][0]), JSON.stringify(saved()[0]));
check('it is judged on the last run at once', status(0) === 'Pass' && $('#status-limits').textContent === 'Limit passes', status(0));

// Two quick edits: the second is made before the first has been saved.
enter(0, 'min', '1');
enter(0, 'max', '10');
await wait(200);
check('quick edits are both kept', saved().at(-1)[0].min === 1 && saved().at(-1)[0].max === 10, JSON.stringify(saved().at(-1)));
check('a broken limit is marked where it breaks', status(0) === 'Fail' && cell(0, 'max').classList.contains('limit-broken') && cell(0, 'min').classList.contains('limit-broken'));
check('the status bar counts failures', $('#status-limits').textContent === '1 of 1 limits fail' && $('#limits-count').textContent === '0/1');

await setLimitOn('vgate');
enter(1, 'max', '5.5 V');
await wait(100);
enter(1, 'measure', 'max');
await wait(100);
check('another measure keeps the numbers and renames itself', saved().at(-1)[1].expression === 'max(V(vgate))' && saved().at(-1)[1].max === 5.5 && cell(1, 'name').value === 'V(vgate) maximum', JSON.stringify(saved().at(-1)[1]));
await screenshot('limits');
enter(1, 'max', 'banana');
await wait(100);
check('a word is refused and the number stays', cell(1, 'max').value === '5.5 V' && saved().at(-1)[1].max === 5.5, cell(1, 'max').value);
enter(1, 'max', '');
await wait(100);
check('a limit can’t lose its last number', cell(1, 'max').value === '5.5 V', cell(1, 'max').value);

$('#dock-tabs [data-dock="scope"]').click();
await wait(200);
check('limits are drawn on the scope', scope.limitLines.length === 3 && scope._limitsOf('vout').length === 2);
await screenshot('limits-scope');

$('#dock-tabs [data-dock="limits"]').click();
cell(1, 'name').focus();
cell(1, 'name').value = 'half typed';
await run();
check('a run does not interrupt typing', document.activeElement === cell(1, 'name') && cell(1, 'name').value === 'half typed');
cell(1, 'name').value = cell(1, 'name').defaultValue;
cell(1, 'name').blur();

panel.querySelector('[data-row="0"] [data-remove]').click();
await wait(100);
check('removing leaves the other', saved().at(-1).length === 1 && $('#limits-count').textContent === '1/1');
[...document.querySelectorAll('.toast-action')].at(-1).click();
await wait(100);
check('and can be undone', saved().at(-1).length === 2 && saved().at(-1)[0].expression === 'V(vout)');

window.__limitsError = 'probio.toml was changed outside Probio.';
enter(0, 'max', '20');
await wait(150);
check('a failed save says why and shows what is really saved', $('#toast-stack').innerText.includes('changed outside') && cell(0, 'max').value === '10 V', cell(0, 'max').value);
window.__limitsError = null;

await loadFixture('rc');
check('another circuit does not inherit them', !panel.querySelector('[data-row]') && $('#status-limits').classList.contains('hidden') && scope.limitLines.length === 0);
check('no script errors', !__errs.length, __errs.join('\n'));
