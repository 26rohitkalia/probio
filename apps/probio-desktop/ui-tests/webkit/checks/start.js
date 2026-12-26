// The first launch: from opening a project to its first finding.
const card = $('#start-card');
const { start, boardView: view } = window.__t;
check('it is not shown again to those who have started', card.classList.contains('hidden'));
start.open();
await wait(50);
check('the card says what happens and that nothing is written', /Open a KiCad project/.test(card.innerText) && /unchanged/.test(card.innerText), card.innerText);
await screenshot('start');
window.__picked = null;
card.querySelector('[data-open]').click();
await wait(100);
check('closing the file dialog changes nothing', start.isOpen && !!card.querySelector('[data-open]'));
window.__picked = '/p/gone.kicad_sch';
card.querySelector('[data-open]').click();
await wait(300);
check('a file that can’t be read leads back to the start', start.isOpen && !!card.querySelector('[data-open]'));

window.__board = { file: '/p/rc.kicad_pcb', hash: '7', has_stackup: true, stackup: [], layers: ['F.Cu', 'B.Cu'], nets: ['/vout'], schematic_nets: ['vout'], edges: [[[0, 0], [60, 0]], [[60, 30], [60, 0]], [[60, 30], [0, 30]], [[0, 0], [0, 30]]], tracks: [{ net: 0, layer: 0, from: [10, 12], to: [30, 12], width: 0.4, source: 0 }], pads: [], vias: [], fills: [], parts: [] };
const row = (area, verdict, headline, net) => ({ area, part: null, net, verdict, headline, because: 'It moves by 620 mV.', todo: 'Keep them apart.' });
let go;
window.__review = async (area) => {
  if (area === 'pairs') await new Promise((done) => { go = done; });
  return { area, name: area, left_out: [], judged: area === 'crosstalk' ? [row(area, 'bad', 'SCK disturbs vout', 'vout')] : area === 'heat' ? [row(area, 'risky', 'Something warm', 'vin')] : [] };
};
window.__picked = '/p/rc.kicad_sch';
card.querySelector('[data-open]').click();
await wait(700);
check('it says which step it is at', card.querySelector('[aria-current]')?.textContent === 'Evaluate the layout' && card.querySelectorAll('.done').length === 2, card.innerText);
await screenshot('start-steps');
go();
await wait(900);
check('and ends at the most severe finding, on the board', !start.isOpen && view.on && /SCK disturbs vout/.test($('#finding-card').innerText) && !$('#finding-card').classList.contains('hidden'), $('#finding-card').innerText);
await screenshot('start-finding');
start.open();
card.querySelector('[data-close]').click();
check('the example can be kept', !start.isOpen);
check('no script errors', !window.__errs?.length, window.__errs);
