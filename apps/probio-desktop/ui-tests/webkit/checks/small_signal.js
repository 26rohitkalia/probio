// Loop gain, noise and DC sweep.
const root = $('#instrument-root');
const calls = (name) => __calls.filter(([c]) => c === name).map(([, a]) => a);
const open = async (kind) => {
  $('[data-rail="instruments"]').click();
  await pause(50);
  if ($('#dock-left').classList.contains('collapsed')) $('[data-rail="instruments"]').click();
  $(`[data-inst="${kind}"]`).click();
  await wait(300);
};
const change = (selector, value) => {
  const el = root.querySelector(selector);
  el.value = value;
  el.dispatchEvent(new Event('change', { bubbles: true }));
};
/** Whether a plot has a line in it, going by strongly coloured pixels. */
const drawn = (id) => {
  const c = document.getElementById(id);
  const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
  let n = 0;
  for (let i = 0; i < d.length; i += 4) if (Math.max(d[i], d[i + 1], d[i + 2]) - Math.min(d[i], d[i + 1], d[i + 2]) > 90) n++;
  return n > 200;
};

await open('loop');
check('loop gain runs on opening', calls('run_loop_gain_spice').length === 1);
check('the pin to open the loop at is named', root.querySelector('#loop-point').textContent.includes('M1 pin 1 (G), vgate'), root.querySelector('#loop-point').textContent);
check('it says what the margin means', $('#loop-verdict').innerText.includes('Stable') && $('#loop-verdict').innerText.includes('66° of phase margin'), $('#loop-verdict').innerText);
check('both plots are drawn', drawn('loop-mag') && drawn('loop-phase'));
await screenshot('loop-gain');
const mag = $('#loop-mag');
const before = mag.toDataURL();
const r = mag.getBoundingClientRect();
mag.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, clientX: r.left + r.width / 2, clientY: r.top + 40 }));
check('pointing at a plot reads it out', mag.toDataURL() !== before);
mag.dispatchEvent(new PointerEvent('pointerleave'));
check('and it clears again', mag.toDataURL() === before);

root.querySelector('#loop-f0').value = '1k';
root.querySelector('#loop-f1').value = '10';
root.querySelector('.inst-form').requestSubmit();
await wait(100);
check('a backwards range is explained, not run', calls('run_loop_gain_spice').length === 1 && root.querySelector('.inst-message').textContent.includes('below the stop'));

window.__inputs = { sources: [], resistors: ['R1'], has_op_amps: false, loop_points: [
  { component: 7, reference: 'U2', pin: '5', pin_name: 'FB', net: '/FB', converter: true },
  { component: 8, reference: 'U3', pin: '4', pin_name: 'FB', net: '/FB2', converter: false },
] };
window.__converter = { reference: 'U2', clock_hz: 597e3, load_amps: 1.75, rated_amps: 3.5, output_volts: 5, crossover_hz: [14e3, 30e3], margin_deg: [51, 80] };
await open('loop');
check('a converter asks for its load only', !$('.loop-converter').classList.contains('hidden') && $('.loop-chip').classList.contains('hidden'));
check('its margin is a range', /51° to 80°/.test($('#loop-verdict').innerText) && /14.* to 30/.test($('#loop-facts').innerText), $('#loop-verdict').innerText + $('#loop-facts').innerText);
check('and how sure that is', /eight loops measured/.test($('#loop-note').innerText), $('#loop-note').innerText);
await screenshot('loop-converter');
change('#loop-point', '1');
check('an unknown chip asks for its figures', !$('.loop-chip').classList.contains('hidden'));
root.querySelector('#loop-amp').value = '60u';
root.querySelector('#loop-amps').value = '2';
root.querySelector('.inst-form').requestSubmit();
await wait(200);
{
  const { given } = calls('run_loop_gain_spice').at(-1);
  check('which reach the solver', Math.abs(given.ampSiemens - 60e-6) < 1e-12 && given.loadAmps === 2 && given.clockHz === null, JSON.stringify(given));
}
await screenshot('loop-unknown-chip');
window.__converter.margin_deg = [20, 60];
root.querySelector('.inst-form').requestSubmit();
await wait(200);
check('a poor worst case is no pass', $('#loop-verdict').innerText.includes('Little margin'), $('#loop-verdict').innerText);
window.__converter = null;

window.__inputs = { sources: [], resistors: ['R1'], loop_points: [], has_op_amps: false };
await open('loop');
check('a circuit without a loop says so', root.innerText.includes('no loop to open'));
await open('noise');
check('noise without a source says so', root.innerText.includes('This circuit has none'));
window.__inputs = null;

await open('noise');
check('noise names the biggest cause first', root.querySelector('.noise-part').innerText.includes('R1') && root.querySelector('.noise-part').innerText.includes('75.0%'));
check('noise totals are shown', root.querySelector('#noise-facts').innerText.includes('640 nV'), root.querySelector('#noise-facts').innerText);
check('ideal op-amps are owned up to', root.innerText.includes('add no noise of their own'));
check('the noise plot is drawn', drawn('noise-plot'));
await screenshot('noise');
root.querySelector('#noise-in').value = 'V2';
root.querySelector('.inst-form').requestSubmit();
await wait(100);
check('an error replaces the old result', root.querySelector('.inst-message').textContent.includes('input source') && root.querySelector('.inst-result').classList.contains('hidden'));
root.querySelector('#noise-in').value = 'V1';
root.querySelector('.inst-form').requestSubmit();
await wait(100);
root.querySelector('[data-ref="R1"]').click();
await wait(400);
check('a contributor leads to the part', state.selectedComp?.reference === 'R1');

await open('dcsweep');
let last = calls('run_dc_sweep_spice').at(-1);
check('a sweep starts with the probed nets', last.nets.join() === [...state.probedNets].join() && last.points === 101, JSON.stringify(last));
check('currents have no plot until asked for', $('#dc-amps-fig').classList.contains('hidden') && drawn('dc-volts'));
change('#dc-add', 'part:R1');
await wait(150);
check('adding a current plots it', !$('#dc-amps-fig').classList.contains('hidden') && drawn('dc-amps') && calls('run_dc_sweep_spice').at(-1).parts.join() === 'R1');
await screenshot('dc-sweep');
change('#dc-var', 'temperature:');
await wait(150);
last = calls('run_dc_sweep_spice').at(-1);
check('temperature is swept over the industrial range', last.variable.kind === 'temperature' && last.start === -40 && last.stop === 125, JSON.stringify(last));
const n = root.querySelectorAll('.inst-chip').length;
root.querySelector('[data-drop="I(R1)"]').click();
await wait(150);
check('a curve can be removed', root.querySelectorAll('.inst-chip').length === n - 1 && $('#dc-amps-fig').classList.contains('hidden'));
check('no script errors', !__errs.length, __errs.join('\n'));
