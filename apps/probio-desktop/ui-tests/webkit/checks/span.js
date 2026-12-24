// A new span, with everything someone may do right after typing it.
const span = $('#sim-range-input');
const calls = (name) => __calls.filter(([c]) => c === name).length;
const type = (text) => { span.focus(); span.value = text; };

// Clicking Run: the press takes the focus from the box, which starts the run; the click must not stop it.
const { invoke } = __TAURI__.core;
__TAURI__.core.invoke = async (c, a) => { if (c === 'run_simulation') await pause(300); return invoke(c, a); };
type('4m');
const run = $('#btn-run');
run.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
span.blur();
run.click();
await wait(700);
check('typing a span and clicking Run runs once', calls('stop_simulation') === 0 && state.stopS === 4e-3 && !state.simRunning && state.latestRun?.setup.covers === 'tran|0.004', [calls('stop_simulation'), state.latestRun?.setup.covers]);
run.click();
await pause(100);
run.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true }));
run.click();
await wait(500);
check('a click during a run still stops it', calls('stop_simulation') === 1);
__TAURI__.core.invoke = invoke;

// Live
$('#btn-live-mode').click();
await wait(500);
let held = false;
__TAURI__.core.invoke = async (c, a) => { if (c === 'step_live_chunk' && !held) { held = true; await pause(150); held = 'done'; } return invoke(c, a); };
while (held !== true) await pause(5); // change it while an update is on its way
type('1m');
span.blur();
await wait(300);
const chunks = calls('step_live_chunk');
await wait(600);
check('in Live a new span carries on live', state.liveState === 'running' && scope.liveWindowSpan === 1e-3 && calls('step_live_chunk') > chunks, [state.liveState, scope.liveWindowSpan, calls('step_live_chunk') - chunks]);
check('without a separate run', !__calls.some(([c, a]) => c === 'run_simulation' && a?.args?.stop_s === 1e-3));
key('.', { metaKey: true });
await wait(200);

// A sweep that failed must not lend its start time to the next one.
const progress = (current, done) => __listeners['sim-progress']({ payload: { task: 'Corners', current, total: 9, detail: '', done } });
progress(3, false);
const clock = performance.now.bind(performance);
performance.now = () => clock() + 60000;
progress(1, false);
progress(9, true);
performance.now = clock;
check('a failed job does not make the next look long', !window.__notified?.length, window.__notified);
check('no script errors', !__errs.length, __errs.join('\n'));
