// What a proposed fix does elsewhere, beside the fix and in the list.
const root = $('#instrument-root');
window.__board = { file: '/p/t.kicad_pcb', hash: '7', has_stackup: true, stackup: [], layers: ['F.Cu', 'B.Cu'], nets: ['/vout'], schematic_nets: ['vout'], edges: [[[0, 0], [60, 0]], [[60, 30], [60, 0]], [[60, 30], [0, 30]], [[0, 0], [0, 30]]], tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.4, source: 0 }], pads: [], vias: [], fills: [], parts: [] };
const fix = (text, proposal) => ({ text, change: { kind: 'slow', net: text, value: 1e-8 }, proposal, volts: 0.3, verdict: 'risky' });
window.__crosstalk = (q) => ({
  net: 'vout', verdict: 'bad', headline: 'SCK disturbs vout', because: '', todo: '', volts: 0.62, limit_v: 0.4, held_ohm: 1e4, held_by: 'R1', neighbours: [],
  fixes: [fix('Slow the edges of SCK to 50 ns', { kind: 'edge', net: 'SCK', seconds: 5e-8 }), fix('Slow the edges of SCK to 10 ns', { kind: 'edge', net: 'SCK', seconds: 1e-8 }), fix('Slow the edges of SCK to 9 ns', { kind: 'broken' })],
  tried: q.tried.map(() => 'Slow'), others: [], wave: [], map: null, notes: [],
});
window.__effects = (p) => {
  if (p.kind === 'broken') throw 'The board has changed since this was proposed';
  return p.seconds > 2e-8
    ? { verdict: 'breaks', headline: 'Not recommended. Fails Rise time of SCK', effects: [{ check: 'Rise time', what: 'SCK', was: '1.0 ns edge, 5 % of a half period', will: '50.0 ns edge, 250 % of a half period', breaks: true }, { check: 'Loop gain', what: 'U1', was: '62° of phase margin', will: '44° of phase margin', breaks: false }], checked: ['Rise time', 'Loop gain'], not_checked: ['Losses of U2, which rise with the time that its edges take'] }
    : { verdict: 'clear', headline: 'No side effects found', effects: [], checked: ['Rise time'], not_checked: [] };
};
$('#btn-run').click();
await wait(300);
if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
await pause(30);
openTile('xtalk');
await wait(300);
const asked = () => window.__calls.filter(([c]) => c === 'fix_effects').length;
const buttons = () => [...root.querySelectorAll('[data-effects]')];
check('nothing is run before somebody asks', buttons().length === 3 && !asked());
buttons()[0].click();
await wait(200);
const shown = () => root.querySelector('.fix-effects');
check('what breaks and what costs margin is said under the fix', /Not recommended/.test(shown().innerText) && /Fails/.test(shown().innerText) && /250 %/.test(shown().innerText) && /Less margin/.test(shown().innerText) && /Not checked: Losses/.test(shown().innerText), shown()?.innerText);
check('the button says that it is open', buttons()[0].getAttribute('aria-expanded') === 'true');
const table = root.querySelector('#xt-fixes');
check('and nothing sticks out of the panel', table.scrollWidth <= root.clientWidth + 1, [table.scrollWidth, root.clientWidth]);
await screenshot('fix-effects');
buttons()[0].click();
check('it closes again', !shown() && buttons()[0].getAttribute('aria-expanded') === 'false');
buttons()[0].click();
await wait(100);
check('and is not run twice', asked() === 1 && !!shown());
buttons()[2].click();
await wait(200);
check('what can not be answered is said', [...root.querySelectorAll('.fix-effects')].some((r) => /board has changed/.test(r.innerText)));
root.querySelectorAll('[data-keep]')[0].click();
root.querySelectorAll('[data-keep]')[1].click();
await wait(200);
$('#dock-tab-fixes').click();
await wait(100);
const panel = $('#fixes-panel');
check('the list knows them, also for one that nobody opened', asked() === 3 && /Not recommended/.test(panel.innerText) && /None found/.test(panel.innerText), [asked(), panel.innerText]);
await screenshot('fix-list-effects');
check('no script errors', !window.__errs?.length, window.__errs);
