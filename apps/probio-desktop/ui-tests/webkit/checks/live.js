// Live: samples arrive in small binary updates, and the full report only about once a second.
const updates = () => __calls.filter(([c]) => c === 'step_live_chunk').map(([, a]) => a.args);
$('#btn-live-mode').click();
await wait(1700);
const sent = updates();
check(`Live keeps updating (${sent.length} updates)`, state.liveState === 'running' && sent.length >= 5);
check('the first update brings a full report', sent[0].report === true);
const reports = sent.filter((a) => a.report).length;
check(`later reports are about a second apart (${reports} of ${sent.length})`, reports >= 2 && reports <= 3);
check('time moves on without gaps', sent.every((a, i) => i === 0 || a.t_start_s > sent[i - 1].t_start_s));
check('the scope draws the new samples', scope.ring.x.length > 100 && scope.visibleTraces.length > 0 && scope.visibleTraces.every((t) => t.verts.length > 4));
check('samples stay in time order', scope.ring.x.every((x, i) => i === 0 || x > scope.ring.x[i - 1]));
check('the last netlist and log stay available between reports', state.simSummary.spice_deck === '* deck' && state.simSummary.console_log === 'ok');
check('channels show their readings', document.querySelectorAll('#scope-legend .ch-card, .ch-card').length === scope.visibleTraces.length);

$('#btn-live-freeze').click();
await wait(300);
const paused = updates().length;
await wait(400);
check('Pause stops the updates', updates().length === paused);
$('#btn-live-mode').click();
await wait(200);
