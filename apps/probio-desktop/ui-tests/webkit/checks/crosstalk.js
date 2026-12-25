// Crosstalk: the net that suffers most, figures of one's own, changes that are tried, and the board.
const root = $('#instrument-root');
const text = (selector) => root.querySelector(selector)?.innerText ?? '';
const calls = () => window.__calls.filter(([c]) => c === 'judge_crosstalk');
const asked = () => calls().at(-1)?.[1].question;
const open = async () => {
  if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
  await pause(30);
  $('[data-inst="xtalk"]').click();
  await wait(300);
};
const type = async (input, value) => { input.value = value; input.dispatchEvent(new Event('change', { bubbles: true })); await wait(300); };
const second = state.schematic.nets.map((n) => n.name).find((n) => !['vin', 'vout'].includes(n) && !/gnd|^0$/i.test(n));
const cells = Array.from({ length: 60 * 30 }, (_, i) => (Math.floor(i / 60) === 12 && i % 60 > 9 && i % 60 < 31 ? 0.2 : 0));
window.__crosstalk = (q) => {
  const net = q.net ?? 'vout';
  const isAlone = net === 'vin';
  const limit = q.limitV ?? 0.4;
  const v = q.tried.length ? 0.09 : 0.62;
  const verdict = isAlone || v < limit / 2 ? 'good' : v < limit ? 'risky' : 'bad';
  const beside = (name, volts, edge) => ({ net: name, volts, swing_v: q.swingV ?? 3.3, edge_s: q.edgeS ?? edge, assumed: q.edgeS ? ['swing'] : ['swing', 'edge'], beside_mm: 41.2, gap_mm: 0.2, layer: 0, layer_name: 'F.Cu', at: [20, 12], is_unclear: false });
  return {
    net, verdict, headline: isAlone ? `Nothing disturbs ${net}` : verdict === 'good' ? `${net} stays quiet` : `SCK disturbs ${net}`,
    because: isAlone ? 'No net with edges runs close beside it.' : 'An edge of SCK moves it by 600 mV at its end, where 400 mV is allowed. They run 41 mm together, 0.20 mm apart. R1 holds it with 10 kΩ.', todo: '',
    volts: isAlone ? 0 : v, limit_v: limit, held_ohm: 1e4, held_by: 'R1', neighbours: isAlone ? [] : [beside('SCK', v - 0.02, 1e-9), beside('MOSI', -0.02, 1e-9)],
    fixes: verdict === 'good' ? [] : [{ text: `Put 1000 pF to ground at the end of ${net}`, change: { kind: 'capacitor', net, value: 1e-9 }, volts: 0.09, verdict: 'good' }, { text: `Keep SCK 0.80 mm away from ${net}`, change: { kind: 'apart', net: 'SCK', value: 0.8 }, volts: 0.3, verdict: 'risky' }],
    tried: q.tried.map((t) => (t.kind === 'capacitor' ? 'Put 1000 pF to ground' : 'Keep')), others: [{ net, by: 'SCK', volts: v, verdict }, { net: second, by: 'MOSI', volts: 0.21, verdict: 'risky' }],
    wave: isAlone ? [] : Array.from({ length: 80 }, (_, i) => [i * 1e-10, 3.3 * Math.min(1, i / 20), v * Math.exp(-(((i - 14) / 8) ** 2))]),
    map: isAlone ? null : { origin: [0, 0], pitch: 1, columns: 60, layers: [[0, cells]] }, notes: ['Tracks on the same layer are counted.'],
  };
};
await open();
check('without a board it says what it needs', /works from the layout/.test(text('.inst-message')) && !asked(), text('.inst-message'));
const square = ([x, y], s) => [[x - s, y - s], [x + s, y - s], [x + s, y + s], [x - s, y + s]];
window.__board = {
  file: '/p/t.kicad_pcb', hash: '7', layers: ['F.Cu', 'B.Cu'], nets: ['/vout'], schematic_nets: ['vout'],
  edges: [[[0, 0], [60, 0]], [[60, 30], [60, 0]], [[60, 30], [0, 30]], [[0, 0], [0, 30]]],
  tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.4, source: 0 }], pads: [{ reference: 'R2', number: '1', net: 0, layers: [0], at: [30, 12], hole: 0, shapes: [square([30, 12], 0.7)] }], vias: [],
  fills: [], parts: [{ reference: 'R2', back: false, corners: square([30, 12], 2) }],
};
$('#btn-run').click();
await wait(500);
await open();
check('it opens with the worst net', asked().net === null && !asked().tried.length && /SCK disturbs vout/.test(text('#xt-verdict')) && /620 mV/.test(text('#xt-facts')) && /R1, 10 k/.test(text('#xt-facts')), text('.inst-result'));
check('neighbours with what is assumed about them', /SCK/.test(text('#xt-beside')) && /3\.3 V\?/.test(text('#xt-beside')) && /1 ns\?/.test(text('#xt-beside')) && /−20 mV/.test(text('#xt-beside')), text('#xt-beside'));
check('others on the board', text('#xt-others').includes(second) && !/vout/.test(text('#xt-others')), text('#xt-others'));
check('nothing is cut off', [...root.querySelectorAll('.inst-card *')].every((e) => e.scrollWidth <= e.clientWidth + 1 || !e.clientWidth || e.tagName === 'INPUT' || e.tagName === 'SELECT' || getComputedStyle(e).display === 'inline'));
await screenshot('crosstalk');
await type($('#xt-edge'), '500p');
check('a rise time of one’s own', Math.abs(asked().edgeS - 5e-10) < 1e-16 && /500 ps/.test($('#xt-edge').value) && asked().net === null);
await type($('#xt-limit'), '50m');
check('a limit stays with its net', asked().limitV === 0.05 && asked().net === 'vout' && /50 mV/.test(text('#xt-facts')), JSON.stringify(asked()));
const before = calls().length;
await type($('#xt-swing'), '-1');
check('nonsense is marked and not asked', $('#xt-swing').getAttribute('aria-invalid') === 'true' && calls().length === before);
root.querySelector(`[data-net="${second}"]`).click();
await wait(300);
check('another net has its own limit', asked().net === second && asked().limitV === null && $('#xt-net').value === second && $('#xt-limit').value === '', JSON.stringify(asked()));
root.querySelector('[data-try="0"]').click();
await wait(300);
check('Try it asks again with the change', asked().tried[0].kind === 'capacitor' && /stays quiet/.test(text('#xt-verdict')) && /Trying: Put/.test(text('#xt-tried')), text('#xt-tried'));
root.querySelector('[data-back]').click();
await wait(300);
check('and back', !asked().tried.length && !text('#xt-tried'));
root.querySelector('[data-show]').click();
await wait(400);
const view = window.__t.boardView;
check('it can be seen on the board', view.on && !!view.canvas.loop && /620 mV/.test($('#board-scale').innerText), $('#board-scale').innerText);
key('Escape');
await open();
await type($('#xt-net'), 'vin');
check('a net that nothing disturbs shows only that', /Nothing disturbs vin/.test(text('#xt-verdict')) && !text('#xt-facts') && $('#xt-wave-fig').classList.contains('hidden') && !root.querySelector('[data-show]'), text('.inst-result'));
window.__crosstalkFails = 'vin has no tracks on the board';
root.querySelector('.inst-form').requestSubmit();
await wait(200);
check('an error is said, and another net can be chosen', text('.inst-message') === 'vin has no tracks on the board' && $('#xt-net').options.length > 2);
check('no script errors', !__errs.length, __errs.join('\n'));
