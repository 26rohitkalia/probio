// The KiCad next to the window: following what is open and selected there, and showing things in it.
const doc = state.schematic;
const nets = doc.nets.map((n) => n.name);
const vdd = nets.indexOf('vdd');
const board = (hash) => ({
  file: '/p/t.kicad_pcb', hash, layers: ['F.Cu', 'B.Cu'], nets: nets.map((n) => `/${n}`), schematic_nets: nets,
  edges: [[[0, 0], [40, 0]]], pads: [], vias: [], fills: [],
  tracks: [{ net: vdd, layer: 0, from: [2, 2], to: [30, 2], width: 0.3, source: 0 }],
  parts: ['R1', 'R2'].map((reference, i) => ({ reference, back: false, corners: [[i * 9, 4], [i * 9 + 4, 4], [i * 9 + 4, 8], [i * 9, 8]] })),
});
const status = () => $('#status-msg')?.textContent || '';
const back = async (beside) => { window.__beside = beside; window.dispatchEvent(new Event('focus')); await wait(250); };

key('k');
check('without a board, K says why', /no board/.test(status()), status());
window.__board = board('1');
$('#btn-run').click();
await wait(500);
state.projectPath = '/p/t.kicad_sch';
const view = window.__t.boardView;

key('k');
check('with nothing selected, K says what to do', /Select a part or a net/.test(status()), status());
click(...partAt('R1'));
await wait(150);
key('k');
await wait(100);
check('K shows the part in KiCad', JSON.stringify(window.__shown) === '[{"parts":["R1"],"nets":[]}]', window.__shown);
check('and says so', /R1 is selected in KiCad/.test(status()), status());

await back({ api_off: true });
check('a KiCad that can’t be followed says how to change that', /API on/.test(status()), status());
await back({ linked: true, parts: ['R1'] });
check('coming back changes nothing then', state.selectedComp?.reference === 'R1');
await back({ linked: true, parts: ['R2'] });
check('a part picked in KiCad is picked here', state.selectedComp?.reference === 'R2');
click(...partAt('R1'));
await wait(150);
await back({ linked: true, parts: ['R2'] });
check('but only once, so that a choice made here stays', state.selectedComp?.reference === 'R1');
await back({ linked: true, nets: ['vdd'] });
check('a track picked there shows its net', state.selectedNet === 'vdd' && !state.selectedComp, state.selectedNet);
await back({ linked: true, parts: ['R1', 'R2'] });
check('several parts leave the selection alone', state.selectedNet === 'vdd');
await back({ linked: true, parts: ['H1'] });
check('and so does a part that is not on the schematic', state.selectedNet === 'vdd');

const runs = () => __calls.filter(([c]) => c === 'run_simulation').length;
const before = runs();
window.__board = board('2');
await back({ linked: true, changed: true, unsaved: true });
await wait(400);
check('a board changed in KiCad is judged without saving it', runs() === before + 1, [before, runs()]);
check('and marked as not saved', $('#view-board').classList.contains('unsaved') && /unsaved board/.test($('#view-board').title));
await back({ linked: true, unsaved: false });
check('until it is saved', !$('#view-board').classList.contains('unsaved') && runs() === before + 1);

window.__kicadSays = 'Open the board in KiCad first';
click(...partAt('R1'));
await wait(150);
key('k');
await wait(200);
check('what KiCad can’t do is said', document.body.textContent.includes('Open the board in KiCad first'));
delete window.__kicadSays;

// Widths go into the board that is open, not into its file.
view.show(true);
await wait(300);
await view.tryWidth([0], 0.8, 'vdd');
await wait(300);
window.__intoOpen = true;
key('Enter', { altKey: true });
await wait(300);
check('tracks change in the open board', /open in KiCad, as one step/.test($('#diff-live')?.textContent), $('#modal-body')?.textContent?.slice(0, 200));
check('without a warning to close it', !$('#diff-open'));
await screenshot('kicad-live');
$('#diff-apply').click();
await wait(500);
check('and count as written', view.edits.length === 0 && $('#view-board').classList.contains('unsaved'));
