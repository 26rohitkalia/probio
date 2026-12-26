// Importing a model library: which part, which pins, and whether the model can be simulated.
window.__library = {
  file: 'parts.lib', stored: 'models/parts.lib', in_project: true,
  parts: [
    { name: 'FET', kind: 'SUBCKT', pins: ['DRAIN', 'GATE', 'SOURCE'], optional: [], about: 'Pins: drain gate source\n' },
    { name: 'ROM', kind: 'SUBCKT', pins: ['1', '2'], optional: ['DPWR'], about: ' 1 is the output\n' },
  ],
};
window.__partCheck = {
  FET: { name: 'FET', problem: null, ignored: ['ibvl'] },
  ROM: { name: 'ROM', problem: "`ROM` can't be simulated, line 7 of parts.lib: a `ROM` is not translated", ignored: [] },
};
const choose = async (select, value) => { select.value = value; select.dispatchEvent(new Event('change', { bubbles: true })); await wait(60); };
click(...partAt('M1'));
await wait(120);
const importLibrary = async () => { window.__listeners['tauri://drag-drop']({ payload: { paths: ['/p/parts.lib'] } }); await wait(250); };
await importLibrary();
check('the dialog opens at the selected part', $('#lib-comp')?.selectedOptions[0]?.textContent.startsWith('M1'), $('#lib-comp')?.selectedOptions[0]?.textContent);
check('pins with the same function are paired', $('#lib-pins')?.innerText.includes('Same function') && !$('#lib-pins').innerText.includes('Not assigned'), $('#lib-pins')?.innerText);
check('what has no effect is said', $('#lib-check').textContent.includes('IBVL'), $('#lib-check').textContent);
check('the remarks of the maker stay away while they are not needed', $('#lib-about').hidden);
check('it can be used', !$('#lib-use').disabled);
await screenshot('library');

const selects = () => [...document.querySelectorAll('#lib-pins select')];
const [drain, gate] = selects().map((s) => s.value);
await choose(selects()[0], gate);
check('a pin that is taken changes places', selects()[1].value === drain, selects().map((s) => s.value).join());
check('a gate on the drain is noticed', $('#lib-problem').textContent.includes('Check the assignment'), $('#lib-problem').textContent);
await choose(selects()[0], drain);
check('and the warning goes with it', $('#lib-problem').textContent === '');

await choose($('#lib-model'), '1');
check('the reason and its line are shown', $('#lib-check').textContent.includes('line 7'));
check('numbered pins are left to the user, with the remarks', !$('#lib-about').hidden && selects().every((s) => s.value === ''), $('#lib-pins').innerText);
check('a model that fails can’t be used', $('#lib-use').disabled);
await screenshot('library-refused');

await choose($('#lib-model'), '0');
$('#lib-use').click();
await wait(400);
check('the fields are KiCad’s', window.__mapping?.library === 'models/parts.lib' && /^\d+=(DRAIN|GATE|SOURCE)( \d+=(DRAIN|GATE|SOURCE)){2}$/.test(window.__mapping.simPins), JSON.stringify(window.__mapping));
check('they wait to be written', state.propertyPatches.get(window.__mapping.componentId)?.get('Sim.Library') === 'models/parts.lib');

window.__libraryError = 'parts.lib is encrypted';
await importLibrary();
check('an encrypted file says so', document.body.innerText.includes('parts.lib is encrypted'));
