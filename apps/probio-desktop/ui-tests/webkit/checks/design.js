// Chips drawn in units, nets that cross sheets, sheet boxes, changes between runs, and writing back.
const inspector = () => $('#inspector-body')?.innerText ?? $('#dock-right').innerText;
const names = () => canvas.view.components.filter((c) => c.part === 'IC2').map((c) => c.reference).sort().join();

await loadFixture('mixer');
await screenshot('design-top');
const box = canvas.view.symbols[0];
check('a sheet pin knows its net', box.pins.every((p) => p.net != null) && canvas.view.symbols.every((b) => b.pins[0].net === box.pins[0].net));
const [ic2] = state.schematic.components.filter((c) => c.reference === 'IC2A');
canvas.stressBadges = [{ compId: ic2.id, reference: 'IC2A', severity: 'err', label: '130%' }];
canvas.renderOverlay();
await screenshot('design-sheet-mark');
const holder = canvas.view.symbols.find((b) => ic2.sheet_path === b.path);
click(...canvas.worldToScreen(holder.x + holder.w / 2, holder.y + holder.h / 2));
check('a sheet box names the part in trouble inside', $('#status-msg').textContent.includes('check IC2A'), $('#status-msg').textContent);
canvas.stressBadges = [];

// Chips
canvas.setSheet(ic2.sheet_path);
await wait(500);
check('units have their own names', names() === 'IC2A,IC2B', names());
click(...partAt('IC2A'));
await wait(200);
check('the inspector links the other unit', !!$('[data-unit]') && inspector().includes('IC2B'), inspector().slice(0, 200));
await screenshot('design-units');
$('[data-unit]').click();
await wait(400);
check('and goes to it', state.selectedComp.reference === 'IC2B');
const value = $('#insp-val-input');
value.value = 'NE5532';
value.dispatchEvent(new Event('change', { bubbles: true }));
key('Enter', {}, value);
await wait(500);
const edited = [...state.valueOverrides].map(([id]) => state.schematic.components.find((c) => c.id === id).reference).sort().join();
check('a new value goes to the whole chip', edited === 'IC2A,IC2B' && $('#unsynced-count').textContent === '1', [edited, $('#unsynced-count').textContent]);
key('z', { metaKey: true });
await wait(400);
check('and undo takes it back from both', state.valueOverrides.size === 0);
check('a library name shows its value', canvas._layoutLabels(canvas.staticCanvas.getContext('2d')).some((l) => l.valueText === '10K'));
click(...partAt('R4'));
await wait(200);
check('copies of a sheet are named before the edit', inspector().includes('4 copies of this sheet'), inspector().slice(0, 500));

// Nets
key('Escape'); key('Escape');
const out = state.schematic.nets.find((n) => n.id === box.pins[0].net);
canvas.setSheet('/');
await wait(300);
canvas.selectNet(out.name);
await wait(300);
const places = [...document.querySelectorAll('[data-net-sheet]')];
check('a net lists every sheet it reaches', places.length === 5 && inspector().includes('On 5 sheets'), inspector().slice(0, 300));
await screenshot('design-net');
places[1].click();
await wait(500);
check('choosing one opens that sheet with the net still selected', canvas.sheetPath === places[1].dataset.netSheet && canvas.selectedNetName === out.name && state.selectedNet === out.name);
check('the list stays for the next one', document.querySelectorAll('[data-net-sheet]').length === 5);
$('[data-net-part]').click();
await wait(400);
check('a pin leads to its part', !!state.selectedComp && state.selectedNet === null);
canvas.selectNet(out.name);
await wait(200);
key('Escape');
await wait(200);
check('Esc closes the net', !canvas.selectedNetName && $('#dock-right').classList.contains('collapsed'), [canvas.selectedNetName, $('#dock-right').className]);

// Changes
await loadFixture('rc');
$('[data-dock="changes"]').click();
await wait(200);
check('an untouched circuit has no changes', $('#changes-panel').innerText.includes('No significant change') && $('#changes-count').classList.contains('hidden'), $('#changes-panel').innerText);
window.__gain = { vout: 0.4 };
window.__soa = [{ reference: 'M1', max_stress_pct: 130, status: 'OVER-STRESS', peak_v: 1, peak_i: 1, peak_p_w: 1 }];
click(...partAt('R1'));
await wait(200);
$('#insp-e24-up').click();
await wait(700);
const cells = () => [...document.querySelectorAll('#changes-panel tbody tr')].map((r) => r.innerText.replace(/\s+/g, ' '));
check('an edit lists what moved', cells().length === 1 && /^vout Peak to peak .*−/.test(cells()[0]) && $('#changes-count').textContent === '1', [cells(), $('#changes-panel').innerText]);
check('and marks it on the schematic', canvas.marks?.nets.has('vout'));
await screenshot('design-changes');
$('#changes-from-here').click();
check('any run can be the one to compare with', $('#changes-panel').innerText.includes('the run you chose') && !canvas.marks);
$('[data-dock="scope"]').click();
check('marks go with the tab', canvas.marks === null);

// Writing back
window.__kicadOpen = 'schematic';
key('Enter', { altKey: true });
await wait(300);
if (!$('#diff-apply')) { $('#btn-diff').click(); await wait(300); }
check('an open KiCad is called out before writing', !!$('#diff-open') && $('#diff-apply').textContent === 'Write anyway');
await screenshot('design-diff');
$('#diff-cancel').click();
check('no script errors', !__errs.length, __errs.join('\n'));
