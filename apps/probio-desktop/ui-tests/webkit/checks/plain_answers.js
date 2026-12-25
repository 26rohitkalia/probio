// Instruments and panels say plainly when there is nothing to measure or nothing wrong.
await loadFixture('rc');
$('#btn-run').click();
await wait(500);
const root = $('#instrument-root');
const open = async (name) => {
  key('k', { metaKey: true });
  await pause(150);
  $('#cmdk-input').value = name;
  $('#cmdk-input').dispatchEvent(new Event('input', { bubbles: true }));
  await pause(150);
  key('Enter', {}, $('#cmdk-input'));
  await wait(500);
};
window.__inputs = { sources: [], resistors: ['R1'], has_op_amps: false, loop_points: [] };
await open('Frequency Response');
check('without a signal there is no response to show', root.textContent.includes('nothing feeds one in') && !root.textContent.includes('dB'), root.textContent);
root.querySelector('[data-add-signal]')?.click();
await pause(200);
check('a signal can be added from there', !!$('#vfg-net'));
$('#vfg-cancel')?.click();
await open('Noise');
check('noise asks for a signal too', !!root.querySelector('[data-add-signal]'), root.textContent);
window.__inputs = null;

// An instrument that is slow to open must not draw over the one opened after it.
const { invoke } = window.__TAURI__.core;
window.__TAURI__.core.invoke = async (name, args) => { if (name === 'analysis_inputs') await pause(400); return invoke(name, args); };
$('[data-rail="instruments"]').click();
await pause(100);
$('[data-inst="noise"]').click();
await pause(50);
$('[data-inst="deck"]').click();
await wait(700);
check('a late instrument stays out of the way', !root.querySelector('#noise-out') && root.childElementCount === 1, root.textContent.slice(0, 80));
window.__TAURI__.core.invoke = invoke;

state.schematic.assumed_ground = 'PRI0';
window.__dc = { vin: 0, vgate: 0, vout: 0, vdd: 0 };
state.issues = ['R1', 'R2'].flatMap((reference, component) => ['Tolerance', 'Power_Rating'].map((field) => ({ component, reference, field, severity: 'RequiredForMcSoa', message: `${reference} has no ${field}` })));
$('[data-rail="review"]').click();
$('#btn-run').click();
await wait(600);
const panel = $('#rail-pane-review').textContent;
check('says which net is zero', panel.includes('PRI0') && panel.includes('Taken as 0 V'), panel);
check('missing ratings are counted, not listed', panel.includes('2 parts without a tolerance') && !panel.includes('Power_Rating') && $('#audit-badge').textContent === 'Ready', panel);
const add = $('[data-add-supply]');
check('a circuit without a supply offers one', !!add);
add?.click();
await pause(200);
check('and asks for the net', $('#vsup-net')?.options.length > 0);
$('#vsup-cancel')?.click();
check('no errors', !__errs.length, __errs.join());
