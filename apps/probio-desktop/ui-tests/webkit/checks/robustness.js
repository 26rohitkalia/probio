// race: switch project while a simulation is still running
const inv = window.__TAURI__.core.invoke;
let hold = null;
window.__TAURI__.core.invoke = async (c, a) => {
  if (c === 'run_simulation' && hold) {
    const h = hold;
    hold = null;
    await h;
    const r = await inv(c, a);
    r.plot_name = 'STALE';
    return r;
  }
  return inv(c, a);
};
let rel;
hold = new Promise((r) => (rel = r));
$('#btn-run').click();
await wait(50);
const wasRunning = state.simRunning;
window.__doc = 'buck';
const s = $('#demo-select');
s.value = 'buck';
s.dispatchEvent(new Event('change'));
await wait(400);
const plotBefore = state.simSummary?.plot_name;
rel();
await wait(300);
check('stale result must not land on the new project', state.simSummary?.plot_name !== 'STALE', {
  wasRunning,
  plotBefore,
  after: state.simSummary?.plot_name,
});
// stop shown as failure?
window.__TAURI__.core.invoke = async (c, a) => {
  if (c === 'run_simulation') {
    await wait(100);
    throw 'simulation cancelled by user';
  }
  return inv(c, a);
};
$('#btn-run').click();
await wait(20);
key('.', { metaKey: true });
await wait(250);
check(
  'stopping is not reported as an error',
  $('#spice-err-banner').classList.contains('hidden'),
  $('#spice-err-banner').textContent.trim().replace(/\s+/g, ' ').slice(0, 120),
);
window.__TAURI__.core.invoke = inv;
state.simRunning = false;
// invalid value typed inline
await loadFixture('rc');
const [x, y] = partAt('R1');
doubleClick(x, y);
$('#ive-input').value = 'banana';
key('Enter', {}, $('#ive-input'));
await wait(250);
check('nonsense value is refused', !state.valueOverrides.size, [...state.valueOverrides]);
// instruments: every one opens without uncaught errors
const n0 = window.__errs.length;
$('[data-rail=instruments]').click();
for (const b of ['bode', 'fft', 'pdn', 'mc', 'pvt', 'fmea', 'soa', 'curve', 'opt', 'bh', 'deck', 'notes']) {
  $(`[data-inst=${b}]`).click();
  await wait(120);
  if (!$('#instrument-root').textContent.trim()) check('EMPTY ' + b);
}
check('12 instruments open cleanly', window.__errs.length === n0, window.__errs.slice(n0));
// an unreadable or impossible time span is ignored, and the field shows the one in use
for (const bad of ['-5', 'xyz']) {
  $('#sim-range-input').value = bad;
  $('#sim-range-input').dispatchEvent(new Event('blur'));
  check(`time span "${bad}" is ignored`, state.stopS === 2e-3 && $('#sim-range-input').value === '2m', $('#sim-range-input').value);
}
// sync shows new value afterwards
await loadFixture('rc');
await wait(100);
{
  const [x, y] = partAt('R1');
  doubleClick(x, y);
}
$('#ive-input').value = '2k2';
key('Enter', {}, $('#ive-input'));
await wait(250);
check('good value still applies', state.valueOverrides.get(1) === '2k2');
key('Enter', { altKey: true });
await wait(100);
await screenshot('g_diff');
$('#diff-apply').click();
await wait(400);
check('after sync the canvas keeps the new value', part('R1').value === '2k2' && !state.valueOverrides.size && state.selectedComp === part('R1'));
key('z', { metaKey: true });
await wait(250);
check('undo after sync restores the old value', state.valueOverrides.get(1) === '1k', [...state.valueOverrides]);
window.__stale = 1;
key('Enter', { altKey: true });
await wait(100);
check('blocked sync explains itself', !state.modalKind && $('#toast-stack').textContent.includes('external modification'));
