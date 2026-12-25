// Radiated Emissions: the verdict, signals the user fills in, cables, and changes that are tried.
const root = $('#instrument-root');
const text = (selector) => root.querySelector(selector)?.innerText ?? '';
const asked = () => window.__calls.filter(([c]) => c === 'study_emissions').at(-1)?.[1].question;
const open = async () => {
  if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
  await pause(30);
  $('[data-inst="emc"]').click();
  await wait(300);
};
const type = async (input, value) => { input.value = value; input.dispatchEvent(new Event('change', { bubbles: true })); await wait(250); };
const figureOf = (net, key) => [...root.querySelectorAll('[data-figure]')].find((i) => i.dataset.net === net && i.dataset.figure === key);
const fix = (kind, words, level_db, verdict, outline = []) => ({ text: words, change: { kind, net: 'SCK', edge_s: kind === 'edge' ? 5e-9 : null }, level_db, limit_db: 40, verdict, at: [20, 12], layer: 0, outline });
const signal = (net, level_db, more = {}) => ({ net, volts: 3.3, hertz: 8e6, edge_s: 1e-9, origin: 'simulated', assumed: ['edge'], level_db, limit_db: 40, at_hertz: 192e6, layout_db: 24, length_mm: 60, causes: [
  { text: 'it crosses a gap in the plane, and its return current goes 62 mm around it', share: 0.95, at: [20, 12], layer: 0 }, { text: '60 mm over a plane', share: 0.05, at: [12, 12], layer: 0 }], ...more });
const cells = Array.from({ length: 60 * 30 }, (_, i) => (Math.floor(i / 60) === 12 && i % 60 > 9 && i % 60 < 31 ? 3 : 0));
window.__emission = (q) => {
  const closed = q.tried.some((t) => t.kind === 'bridge');
  const on = (part) => q.cables?.includes(part) ?? true;
  return {
    verdict: closed ? 'good' : 'bad', headline: closed ? 'Nothing stands out' : 'SCK may radiate too much', because: 'At 192 MHz it gives at most 64 dBµV/m 3 m away, 24 dB over CISPR 32 class B.', todo: '',
    nets: [signal('SCK', closed ? 31 : 64), signal('vdd_sw', 28, { origin: 'converter' }), ...Object.entries(q.signals).filter(([n, g]) => g.hertz && n !== 'SCK').map(([n, g]) => signal(n, 20, { hertz: g.hertz, origin: 'given', assumed: ['voltage', 'edge'] }))],
    unknown: ['MCLK'].filter((n) => !q.signals[n]?.hertz), cables: ['J1', 'J2'].map((part) => ({ part, is_on: on(part) })),
    curve: Array.from({ length: 40 }, (_, i) => { const f = 30e6 * 10 ** (i * 1.52 / 39); return [f, i < 2 ? -60 : 40 + 20 * Math.sin(i / 6), f > 230e6 ? 47 : 40]; }),
    fixes: closed ? [] : [fix('bridge', 'Give the return current of SCK a way across', 31, 'good', [[[18, 10], [22, 10], [22, 14], [18, 14]]]), fix('edge', 'Slow the edges of SCK to 5 ns', 55, 'bad')],
    tried: q.tried.map((t) => (t.kind === 'bridge' ? 'Give the return current of SCK a way across' : 'Slow')), map: { origin: [0, 0], pitch: 1, columns: 60, layers: [[0, cells]] }, middle: [20, 12],
    notes: ['It is no test.'],
  };
};
await open();
check('without a board it says what it needs', /works from the layout/.test(text('.inst-message')) && !asked(), text('.inst-message'));
const square = ([x, y], s) => [[x - s, y - s], [x + s, y - s], [x + s, y + s], [x - s, y + s]];
window.__board = {
  file: '/p/t.kicad_pcb', hash: '7', layers: ['F.Cu', 'B.Cu'], nets: ['/vdd'], schematic_nets: ['vdd'],
  edges: [[[0, 0], [60, 0]], [[60, 30], [60, 0]], [[60, 30], [0, 30]], [[0, 0], [0, 30]]],
  tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.4, source: 0 }], pads: [{ reference: 'R2', number: '1', net: 0, layers: [0], at: [30, 12], hole: 0, shapes: [square([30, 12], 0.7)] }], vias: [],
  fills: [], parts: [{ reference: 'R2', back: false, corners: square([30, 12], 2) }],
};
$('#btn-run').click();
await wait(500);
await open();
check('it starts with nothing changed and all cables', asked().standard === 'cispr_b' && asked().cables === null && !asked().tried.length && !Object.keys(asked().signals).length, JSON.stringify(asked()));
check('the net to blame comes first', /SCK may radiate too much/.test(text('#em-verdict')) && /64 dBµV\/m/.test(text('#em-facts')) && /24 dB/.test(text('#em-facts')), text('#em-facts'));
check('with its reason', /Why SCK/i.test(text('#em-causes')) && /It crosses a gap/.test(text('#em-causes')) && /95 %/.test(text('#em-causes')), text('#em-causes'));
check('what is assumed is a hint, not a value', figureOf('SCK', 'rise_seconds').value === '' && /^1 ns\?$/.test(figureOf('SCK', 'rise_seconds').placeholder) && /8/.test(figureOf('SCK', 'hertz').value), figureOf('SCK', 'rise_seconds').placeholder);
check('a clock nobody knows is asked for', figureOf('MCLK', 'hertz')?.placeholder === 'How fast?');
check('nothing is cut off', [...root.querySelectorAll('.inst-card *')].every((e) => e.scrollWidth <= e.clientWidth + 1 || !e.clientWidth || e.tagName === 'INPUT' || e.tagName === 'SELECT' || getComputedStyle(e).display === 'inline'));
await screenshot('emission');
await type(figureOf('MCLK', 'hertz'), '12 MHz');
check('and taken', asked().signals.MCLK.hertz === 12e6 && /Yours/.test(text('#em-nets')), JSON.stringify(asked().signals));
await type(figureOf('SCK', 'rise_seconds'), '5n');
check('a rise time too', Math.abs(asked().signals.SCK.edgeS - 5e-9) < 1e-15);
const before = window.__calls.length;
await type(figureOf('SCK', 'volts'), 'x');
check('nonsense is marked and not asked', figureOf('SCK', 'volts').getAttribute('aria-invalid') === 'true' && window.__calls.length === before);
await type(figureOf('SCK', 'rise_seconds'), '');
check('empty goes back', !asked().signals.SCK, JSON.stringify(asked().signals));
const add = $('#em-add');
const other = add.options[1].value;
await type(add, other);
check('another net can be added', document.activeElement.dataset.net === other && document.activeElement.dataset.figure === 'hertz', other);

root.querySelector('[data-cable="J2"]').click();
await wait(250);
check('a connector can go without a cable', JSON.stringify(asked().cables) === '["J1"]' && root.querySelector('[data-cable="J2"]').getAttribute('aria-pressed') === 'false');
const limits = $('#em-standard');
await type(limits, 'fcc_a');
check('limits can be chosen', asked().standard === 'fcc_a');

root.querySelector('[data-place="1"]').click();
await wait(500);
const view = window.__t.boardView;
check('a change can be seen on the board', view.on && view.canvas.loop.outline && /9 dB under/.test($('#board-scale').innerText) && /24 dB over/.test($('#board-scale').innerText), $('#board-scale').innerText);
await screenshot('emission-board');
key('Escape');
await wait(150);
await open();
check('what was said is still there', asked().signals.MCLK.hertz === 12e6 && asked().standard === 'fcc_a' && $('#em-standard').value === 'fcc_a');
root.querySelector('[data-try="0"]').click();
await wait(250);
check('Try it asks again with the change', asked().tried[0].kind === 'bridge' && /Nothing stands out/.test(text('#em-verdict')) && /Trying: Give/.test(text('#em-tried')), text('#em-tried'));
root.querySelector('[data-back]').click();
await wait(250);
check('and back', !asked().tried.length && /too much/.test(text('#em-verdict')) && !text('#em-tried'));
window.__emissionFails = 'There is nothing on the board yet';
root.querySelector('.inst-form').requestSubmit();
await wait(200);
check('an error is said', text('.inst-message') === 'There is nothing on the board yet');
check('no script errors', !__errs.length, __errs.join('\n'));
