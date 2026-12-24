// The small things people expect to work the way they do everywhere else.
canvas.fitToView(true);
await wait(100);
const value = (ref) => state.valueOverrides.get(part(ref).id) ?? part(ref).value;
const editor = $('#inline-val-editor');
const input = editor.querySelector('input');
const enter = (el) => key('Enter', {}, el);
const runs = () => __calls.filter(([c]) => c === 'run_simulation').length;
const undo = async () => { key('z', { metaKey: true }); await wait(500); };
window.__copied = [];
Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: async (t) => { __copied.push(t); } } });

// Typing over a part, sums, and refusing nonsense
click(...partAt('R1'));
const before = value('R1');
key('4');
check('typing a number on a part starts editing it', !editor.classList.contains('hidden') && document.activeElement === input && input.value === '4', input.value);
input.value = 'abc';
enter(input);
await wait(150);
check('a value it can’t use is refused, and stays open to fix', !editor.classList.contains('hidden') && value('R1') === before && $('#toast-stack').innerText.includes('abc'), $('#toast-stack').innerText);
await screenshot('habits-refused');
input.value = '10k/3';
enter(input);
await wait(500);
check('a sum is worked out', editor.classList.contains('hidden') && value('R1') === '3.333k', value('R1'));
key('*');
input.value = '*2';
enter(input);
await wait(500);
check('and can start from the value in use', value('R1') === '6.666k', value('R1'));
const field = $('#insp-val-input');
field.focus();
field.value = 'abc';
enter(field);
await wait(100);
check('the inspector refuses nonsense too', $('#insp-val-input').value === '6.666k' && $('#insp-val-input').classList.contains('refused'), $('#insp-val-input').value);
document.activeElement.blur();

// Looking back
key('\\');
await wait(60);
check('holding \\ shows the circuit before the change', canvas.valueOverrides.get(part('R1').id) === '3.333k' && scope.peekTraces?.length && !$('#peek-note').classList.contains('hidden'), $('#peek-note').textContent);
await screenshot('habits-peek');
keyUp('\\');
check('letting go returns', canvas.valueOverrides.get(part('R1').id) === '6.666k' && !scope.peekTraces && $('#peek-note').classList.contains('hidden'));
await undo();
await undo();
check('undo steps back through both edits', value('R1') === before, value('R1'));

// Moving between parts
click(...partAt('R1'));
key('Tab');
check('Tab goes to the next part by name', state.selectedComp?.reference === 'R2', state.selectedComp?.reference);
key('Tab', { shiftKey: true });
check('Shift Tab goes back', state.selectedComp?.reference === 'R1');
const from = partAt('R1');
key('ArrowRight');
check('an arrow key goes to a part that way', state.selectedComp?.reference !== 'R1' && partAt(state.selectedComp.reference)[0] > from[0], state.selectedComp?.reference);
click(60, 60);
const tab = key('Tab');
check('with nothing selected Tab is left alone', tab === true && !state.selectedComp);

// Copying and right-clicking
click(...partAt('R2'));
key('c', { metaKey: true });
await wait(20);
check('⌘C copies the part’s value', __copied.at(-1) === value('R2') && !!$('#copied-note'), __copied);
$('#insp-stat-v').click();
await wait(20);
check('clicking a reading copies it', __copied.at(-1) === $('#insp-stat-v').textContent, __copied);
await screenshot('habits-copied');
const [cx, cy] = partAt('C1');
surface.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: canvasRect().left + cx, clientY: canvasRect().top + cy }));
check('right-click selects the part', state.selectedComp?.reference === 'C1');
key('Escape');

// Undo reaches probes, expressions and added signals
const probes = () => [...state.probedNets].join();
const all = probes();
const card = () => $('#scope-legend .ch-card');
const first = card().dataset.chipTrace;
card().focus();
key('Backspace', {}, card());
await wait(300);
check('Backspace removes the selected channel', !state.probedNets.has(first), probes());
await undo();
check('and undo brings it back where it was', probes() === all, probes());
const sum = $('#scope-math-input');
sum.value = 'V(vin) - V(vout)';
$('#scope-math-add').click();
await wait(100);
check('an expression is plotted', scope.mathDefs.length === 1);
await undo();
check('undo removes it', scope.mathDefs.length === 0 && !$('#scope-legend [data-is-math="1"]'));
key('z', { metaKey: true, shiftKey: true });
await wait(200);
check('redo plots it again', scope.mathDefs.length === 1);
await undo();

// A kept waveform stays on the scale it is drawn against
const pane = scope.paneLayout()[0];
const kept = scope.snapshotTraces()[0];
scope.setPaneYRange(pane.paneId, -10, 30);
scope.xMax /= 2;
scope._projectFromActiveData();
const on = scope._onCurrentAxes(kept, pane, scope._paneYRange(pane.paneId));
const heights = (verts, a, b) => verts.filter((_, i) => i % 2).map((v) => v * a + b);
const old = heights(kept.verts, on.ay, on.by);
const fresh = heights(scope.visibleTraces[0].verts, 1, 0);
check('a kept waveform follows the axes', Math.abs(Math.max(...old) - Math.max(...fresh)) < 0.5 && Math.abs(Math.min(...old) - Math.min(...fresh)) < 0.5 && Math.abs(on.ax - 2) < 1e-6, [on, Math.max(...old), Math.max(...fresh)]);
scope.resetZoomAll();
await wait(300);

// The span box
const span = $('#sim-range-input');
let ran = runs();
span.focus();
span.value = '4m';
span.blur();
await wait(400);
check('clicking away from a new span reruns', state.stopS === 4e-3 && runs() === ran + 1, runs() - ran);
ran = runs();
span.focus();
span.blur();
await wait(100);
check('but not if it is the same', runs() === ran);
span.focus();
span.value = 'soon';
span.blur();
check('an unreadable span is refused', span.value === '4m' && span.classList.contains('refused') && state.stopS === 4e-3, span.value);
document.body.focus();

// What moved, on hover
window.__gain = { vout: 0.5 };
click(...partAt('R1'));
key('5');
input.value = '5k';
enter(input);
await wait(700);
const reading = $('#insp-stat-v').textContent;
check('readings settle on the new number', /\d/.test(reading) && !$('#insp-stat-v')._reading, reading);
state.referenceRun && $('#dock-tabs [data-dock="changes"]').click();
await wait(200);
const changed = document.querySelector('#changes-panel [data-changed]');
if (changed) {
  changed.closest('tr').dispatchEvent(new PointerEvent('pointerenter'));
  await wait(60);
  check('pointing at a change marks it and shows both waveforms', !!canvas.externalHighlight && !$('#change-preview').classList.contains('hidden'), changed.textContent);
  await screenshot('habits-change');
  changed.closest('tr').dispatchEvent(new PointerEvent('pointerleave'));
  check('and leaves nothing behind', !canvas.externalHighlight && $('#change-preview').classList.contains('hidden'));
} else check('a change is listed', false, $('#changes-panel').innerText);

// Long jobs
const progress = (done, detail = '') => __listeners['sim-progress']({ payload: { task: 'Monte Carlo', current: 1, total: 9, detail, done } });
const clock = performance.now.bind(performance);
progress(false);
performance.now = () => clock() + 6000;
progress(true);
check('a long job says when it is done', __notified?.length === 1 && __notified[0].title.includes('Monte Carlo'), window.__notified);
performance.now = clock;
progress(false);
progress(true);
check('a short one does not', __notified.length === 1);
check('no script errors', !__errs.length, __errs.join('\n'));
