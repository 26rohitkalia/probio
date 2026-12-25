// Every instrument in the launcher: one layout, one kind of plot, one kind of message.
const root = $('#instrument-root');
const calls = (name) => __calls.filter(([c]) => c === name).map(([, a]) => a);
const open = async (kind) => {
  if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
  await pause(30);
  $(`[data-inst="${kind}"]`).click();
  await wait(250);
};
const run = async (values = {}) => {
  for (const [id, v] of Object.entries(values)) root.querySelector(`#${id}`).value = v;
  root.querySelector('.inst-form').requestSubmit();
  await wait(120);
};
const drawn = (id) => {
  const c = document.getElementById(id);
  const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
  let n = 0;
  for (let i = 0; i < d.length; i += 4) if (Math.max(d[i], d[i + 1], d[i + 2]) - Math.min(d[i], d[i + 1], d[i + 2]) > 70) n++;
  return n > 200;
};
const text = (selector) => root.querySelector(selector).innerText;
const message = () => root.querySelector('.inst-message');

window.__soa = [
  { reference: 'R1', peak_v: 5, peak_i: 0.005, peak_p_w: 0.025, max_stress_pct: 25, status: 'SAFE' },
  { reference: 'M1', peak_v: 12, peak_i: 0.4, peak_p_w: 0.9, max_stress_pct: 130, status: 'OVER-STRESS' },
];
$('#btn-run').click();
await wait(500);

const kinds = [...document.querySelectorAll('[data-inst]')].map((b) => b.dataset.inst);
for (const kind of kinds) {
  await open(kind);
  const name = $(`[data-inst="${kind}"] .inst-tile-name`).textContent;
  const titles = [...root.querySelectorAll('h3')].map((h) => h.textContent.trim());
  const styled = [...root.querySelectorAll('[style]')].filter((e) => e.getAttribute('style').trim() && !e.closest('.inst-chip, .noise-bar') && e.tagName !== 'CANVAS').length;
  check(`${name} uses the shared layout`, titles.includes(name) && !styled && $('#active-instrument-tab').textContent === name && !/libngspice|WarmWorker|Real /.test(root.innerText), `${titles} / ${styled} inline styles`);
  await screenshot(`inst-${kind}`);
}

await open('bode');
check('the response is drawn with its bandwidth', drawn('bode-mag') && drawn('bode-phase') && text('#bode-facts').includes('1 kHz'), text('#bode-facts'));
const plain = $('#bode-mag').toDataURL();
root.querySelector('[data-baseline="keep"]').click();
await run({ 'bode-f1': '100k' });
const withBase = $('#bode-mag').toDataURL();
const show = root.querySelector('[data-baseline="show"]');
check('a kept baseline is named and drawn behind the next run', show.innerText.startsWith('Baseline: V(') && withBase !== plain, show.innerText);
show.click();
check('and can be hidden', $('#bode-mag').toDataURL() !== withBase && show.getAttribute('aria-pressed') === 'false');
await run({ 'bode-f0': '1Meg', 'bode-f1': '10' });
check('a backwards range is explained, not run', calls('run_bode_spice').length === 3 && message().textContent.includes('below the stop'));

await open('fft');
check('a spectrum lists its harmonics', drawn('fft-plot') && text('#fft-harmonics').includes('2nd harmonic, 2 kHz') && text('#fft-harmonics').includes('−12.0 dBc'.replace('−', '-')), text('#fft-harmonics'));
check('the record time is read with its unit', calls('run_fft_spice').at(-1).stopS === state.stopS, JSON.stringify(calls('run_fft_spice').at(-1)));
await run({ 'fft-stop': 'soon' });
check('a value that is not a number is explained', message().textContent.includes('must be a number') && calls('run_fft_spice').length === 2);

await open('xy');
await run({ 'xy-x': 'vgate', 'xy-y': 'vout' });
check('one signal is drawn against another', drawn('xy-plot') && text('#xy-facts').includes('120 mV to 12 V'), text('#xy-facts'));
await screenshot('inst-xy');
await open('eye');
check('the bit rate of an eye is detected', drawn('eye-plot') && text('#eye-note').startsWith('Detected') && text('#eye-facts').includes('Jitter'), text('#eye-note'));
await run({ 'eye-rate': '10' });
check('a run too short for an eye says so', message().textContent.includes('too short'), message().textContent);

await open('pdn');
check('supply impedance passes', text('#pdn-verdict').includes('Below target') && drawn('pdn-plot'));
await run({ 'pdn-ztarget': '1' });
check('and fails', text('#pdn-verdict').includes('Above target') && text('#pdn-verdict').includes('4.05 Ω'), text('#pdn-verdict'));

window.__slow = 15;
$('[data-inst="mc"]').click();
for (let i = 0; i < 100 && !(/ of 35 runs done/.test(message()?.textContent) && drawn('mc-hist')); i++) await pause(10);
check('Monte Carlo shows its progress', /\d+ of 35 runs done/.test(message().textContent) && root.querySelector('.inst-result').classList.contains('partial') && drawn('mc-hist') && !root.querySelector('#mc-facts').offsetParent, message().textContent);
for (let i = 0; i < 60 && !message().classList.contains('hidden'); i++) await pause(50);
window.__slow = 0;
check('then the verdict, the runs and each part', text('#mc-verdict').includes('97.1% pass') && text('#mc-verdict').includes('RMS of V(') && drawn('mc-waves') && root.querySelectorAll('#mc-parts tbody tr').length === 2 && message().classList.contains('hidden'), text('#mc-verdict'));
root.querySelector('#mc-parts [data-ref="R1"]').click();
await wait(300);
check('a part in a table leads to the schematic', state.selectedComp?.reference === 'R1');

await open('pvt');
check('corners count what fails', text('#pvt-verdict').includes('3 of 27 fail') && root.querySelectorAll('#pvt-corners tbody tr').length === 27 && text('#pvt-corners').includes('Slow'), text('#pvt-verdict'));

await open('fmea');
check('faults without a solution say so', text('#fmea-verdict').includes('2 critical') && text('#fmea-faults').includes('No solution'), text('#fmea-verdict'));

await open('opt');
check('finding values waits for a goal', !calls('find_values').length && message().textContent.includes('Say what a net should be'));
await run();
check('and asks for what is missing', message().textContent.includes('such as 3.3 V') && !calls('find_values').length, message().textContent);
const pick = (sel, value) => { const el = root.querySelector(sel); el.value = value; el.dispatchEvent(new Event('input', { bubbles: true })); el.dispatchEvent(new Event('change', { bubbles: true })); };
pick('#fv-add', 'R2');
pick('[data-goal="text"]', '3.3 V');
$('#fv-more').click();
pick('[data-i="1"] [data-goal="measure"]', 'bw');
pick('[data-i="1"] [data-goal="kind"]', 'min');
pick('[data-i="1"] [data-goal="text"]', '10 kHz');
await run();
const asked = calls('find_values')[0];
check('several parts and goals can be asked for', asked.parts.length === 2 && asked.goals.length === 2 && Math.abs(asked.goals[0].min - 3.135) < 1e-9 && asked.goals[1].min === 1e4 && asked.goals[1].max === null && asked.goals[1].analysis === 'ac', JSON.stringify(asked));
check('the ways are compared with now', text('#fv-verdict').includes('2 ways') && root.querySelectorAll('#fv-choices tbody tr').length === 3 && text('#fv-choices').includes('Fewest changes') && text('#fv-choices').includes('Least power'), text('#fv-choices'));
await screenshot('find-values');
window.__missed = true;
await run();
check('a miss is not called found', text('#fv-verdict').includes('Out of reach'));
window.__missed = false;
await run();
root.querySelectorAll('[data-use]')[1].click();
await wait(500);
check('using one sets all its values', state.valueOverrides.get(part('R1').id) === '10k' && state.valueOverrides.get(part('R2').id) === '4.7k' && state.viewMode === 'bench');
key('z', { metaKey: true });
await wait(400);

window.__battery = { battery: { amp_hours: 2, always_amps: 0, net: null }, modes: [] };
state.simSummary.supplies = [{ part: 'U3', net: '+3V3', amps: 0.001 }];
await open('battery');
check('battery life lists what each chip draws', root.querySelectorAll('.mode-table tr').length === 3 && root.querySelector('[data-mode="0"][data-cell="0"]').placeholder.startsWith('1 mA') && !calls('run_battery_life').length);
const mode = (i, cell, value) => { root.querySelector(`[data-mode="${i}"][data-cell="${cell}"]`).value = value; };
mode(1, 0, 'lots');
await run();
check('a current must be a number', message().textContent.includes('U3 in Awake') && !calls('run_battery_life').length, message().textContent);
mode(0, 0, '10 µA');
mode(1, 0, '120 mA');
$('#bl-more').click();
check('adding a mode keeps what was typed', root.querySelector('[data-mode="1"][data-cell="0"]').value.startsWith('120'));
$('#bl-less').click();
window.__batteryInputs = ['vdd', 'vusb'];
await run();
check('battery life names what takes the charge', text('#bl-verdict').includes('days') && text('#bl-verdict').includes('Sleep takes') && text('#bl-notes').includes('what U2 takes itself'), text('#bl-verdict') + text('#bl-notes'));
await screenshot('battery-life');
$('#bl-net').value = 'vusb';
$('#bl-net').dispatchEvent(new Event('change'));
await wait(200);
check('another input can be the battery', calls('run_battery_life').at(-1).battery.net === 'vusb');
await open('battery');
check('the modes are kept', root.querySelector('[data-mode="1"][data-cell="0"]').value.startsWith('120'));

await open('capture');
check('a capture is asked for', root.innerText.includes('Open the CSV'));
const drop = async (name, csv) => {
  const files = new DataTransfer();
  files.items.add(new File([csv], name));
  const input = root.querySelector('#cap-file');
  Object.defineProperty(input, 'files', { value: files.files, configurable: true });
  input.dispatchEvent(new Event('change'));
  await wait(400);
};
await drop('notes.csv', 'just,text');
check('a wrong file says why', message().innerText.includes('notes.csv: This does not look like'), message().innerText);
const plotNow = scope.fullPlot;
const gateSeen = plotNow.traces.get('vgate');
const every = Math.max(1, Math.floor(plotNow.x.length / 1500));
const seen = Array.from(plotNow.x).filter((_, i) => i % every === 0).map((t, i) => `${t - 5e-4},${gateSeen[i * every] / 10 + 0.01 * Math.sin(i * 7)}`);
await drop('SDS0001.csv', `Time (s),CH1 (V)\n${seen.join('\n')}`);
root.querySelector('#cap-sig').value = 'vgate';
await run();
check('a ×10 probe read as ×1 is recognised', text('#cap-verdict').includes('Try multiplying by 10'), text('#cap-verdict'));
await run({ 'cap-gain': '10' });
check('a capture is laid over the simulation', text('#cap-verdict').includes('Agrees') && /by (499|500)/.test(text('#cap-notes')) && drawn('cap-plot'), text('#cap-verdict') + text('#cap-notes'));
check('and measured beside it', text('#cap-table').includes('Peak to peak') && text('#cap-table').includes('Frequency'), text('#cap-table'));
await screenshot('capture');

await open('rise');
check('supplies are listed as they come up', drawn('up-plot') && text('#up-verdict').includes('All up') && text('#up-notes').includes('U3 gets vdd, then +3V3'), text('#up-verdict') + text('#up-notes'));
await screenshot('power-up');
await run({ 'up-stop': '2 ms' });
check('one that is not up says so', text('#up-verdict').includes('Still rising'), text('#up-verdict'));

await open('abuse');
check('abuse waits to be asked', !calls('run_abuse').length);
await run();
check('abuse says who is hurt and what it can not know', text('#ab-verdict').includes('1 of 4 hurt') && text('#ab-tests').includes('No solution') && text('#ab-notes').includes('estimates'), text('#ab-verdict'));
await screenshot('abuse');

await open('swap');
const partC = [...root.querySelector('#sw-part').options].find((o) => /^C\d/.test(o.value)).value;
root.querySelector('#sw-part').value = partC;
root.querySelector('#sw-part').dispatchEvent(new Event('change'));
check('a capacitor is asked for its voltage', !!root.querySelector('#sw-volts') && !root.querySelector('#sw-watts') && !calls('try_substitute').length);
await run({ 'sw-value': '47n', 'sw-volts': '10' });
check('a part that is too weak is refused, and why', text('#sw-verdict').includes('Don’t use') && text('#sw-verdict').includes('takes 10') && text('#sw-findings').includes('C1'), text('#sw-verdict') + text('#sw-findings'));
await screenshot('substitute');
await run({ 'sw-volts': '' });
check('what is not given is not promised', text('#sw-verdict').includes('Works so far') && text('#sw-verdict').includes('voltage is not known') && text('#sw-changes').includes('vout'), text('#sw-notes'));

// A breakpoint on the circuit, in the inspector of a chip.
const chip = state.schematic.components.find((c) => c.reference === 'M1');
const chipFields = { ...chip.properties };
chip.properties = { ...chip.properties, 'Sim.Device': 'MCU' };
const cpu = { reference: 'M1', variant: 'ATmega328P', arch: 'AVR8', f_cpu_hz: 16e6, cycles_executed: 32000, pc_word: 90, vcc_v: 5, in_reset: false, adc_last: 512, adc_bits: 10, uart_tx: 'OK\n', pc_symbol: null, pin_states: { PB5: 'OUT·H' }, registers: { R16: 1, SP: 2303, PC: 180 } };
const seenAt = (t_s, R16) => ({ t_s, pc: 180, pc_symbol: 'adc_isr+0x4', in_reset: false, adc_last: 511, uart_tail: 'OK\n', pin_states: { PB5: 'OUT·H' }, registers: { R16, SP: 2303, PC: 180 } });
window.__mcu = cpu;
window.__moments = [seenAt(5e-4, 1), seenAt(1.5e-3, 7)];
$('#btn-run').click();
await wait(400);
$('[data-view="split"]')?.click(); await wait(300); canvas.fitToView(false); await wait(300); click(...partAt('M1'));
await wait(100);
const watch = () => $('#mcu-watch');
check('a chip can be looked at when a net does something', watch().innerText.includes('Look at it when') && $('#mcu-watch-level').value === '2.50', watch().innerText);
$('#mcu-watch-net').value = 'vout';
$('#mcu-watch-way').value = 'down';
$('#mcu-watch-level').value = '6';
$('#mcu-watch-set').click();
await wait(500);
check('it says what ran then', window.__watch.net === 'vout' && window.__watch.rising === false && watch().innerText.includes('adc_isr+0x4') && watch().innerText.includes('1 of 73'), watch().innerText);
$('#mcu-moment-next').click();
await wait(150);
check('the next time moves the playhead', Math.abs(state.playFrac - 0.75) < 0.01 && watch().innerText.includes('2 of 73') && watch().querySelector('.mcu-regs .t-ok')?.textContent === '0x7', [state.playFrac, watch().innerText]);
watch().scrollIntoView({ block: 'center' });
await screenshot('mcu-watch');
$('#mcu-watch-off').click();
await wait(100);
check('and it can be turned off', window.__watch === null && !$('#mcu-moment-go'));
window.__mcu = { ...cpu, pc_symbol: 'main+0x1a', fault: 'it read 4 bytes from the odd address 0x1, at 0x8000112', not_simulated: ['DMA', 'Watchdog'], mistakes: ['TIM3 has no clock'] };
$('#btn-run').click();
await wait(500);
check('a crash of the firmware is shown, and what it uses that is not simulated', $('#mcu-fault').innerText.includes('odd address') && $('#mcu-missing').innerText.includes('DMA; Watchdog') && $('#mcu-mistakes').innerText.includes('TIM3') && $('#inspector, .inspector, body').innerText.includes('CRASHED'), $('#mcu-fault')?.innerText);
$('#mcu-fault').scrollIntoView({ block: 'center' });
await screenshot('mcu-crash');
// A chip without a program does nothing, says so, and offers one.
window.__mcu = null;
window.__modelNotes = [{ component: chip.id, reference: 'M1', part: 'x', left_out: true, reason: 'no program loaded, so its pins do nothing' }];
$('#btn-run').click();
await wait(400);
check('a blank chip says so and offers a program', $('#mcu-blank')?.innerText.includes('No program loaded') && $('#insp-load-hex') && $('#insp-run-example') && !$('#mcu-watch'), $('#mcu-blank')?.innerText);
$('#mcu-blank').scrollIntoView({ block: 'center' });
await screenshot('mcu-blank');
$('#insp-run-example').click();
await wait(400);
check('the example runs, and KiCad can be told about it', state.mcuFirmwareNames.get(chip.id) === 'Example program' && state.propertyPatches.get(chip.id)?.get('Sim.Firmware') === 'probio:example', [...state.propertyPatches]);
window.__modelNotes = [{ ...window.__modelNotes[0], reason: 'Probio can\'t run programs for this chip, so its pins do nothing' }];
$('#btn-run').click();
await wait(400);
check('a chip that can’t run programs doesn’t ask for one', $('#mcu-blank') && !$('#insp-load-hex'));
state.propertyPatches.clear();
state.mcuFirmwareNames.clear();
state.mcuFirmwarePaths.clear();
window.__modelNotes = null;
chip.properties = chipFields;
window.__mcu = null;

// A chip the program talks to: what it measures can be set, and what it did is shown.
const lit = Array.from({ length: 1024 }, (_, i) => ((i >> 4) % 16 < 8 && i % 16 < 8 ? 'F0' : '00')).join('');
const sensor = { reference: 'M1', part: 'BME280', powered: true, address: 0x76, calls: 12, other_addresses: [], color: null, screen: { width: 128, height: 64, dots: lit },
  facts: [['Time', '2026-01-01 00:00:00']], senses: [{ key: 'temp', name: 'Temperature', unit: '°C', value: 25, min: -40, max: 125 }] };
chip.properties = {};
window.__devices = [sensor];
$('#btn-run').click();
await wait(500);
const panel = () => $('#insp-device');
check('a sensor shows what it measures and who called it', panel()?.innerText.includes('25 °C') && panel().innerText.includes('Called 12 times at 0x76') && panel().innerText.includes('2026-01-01'), panel()?.innerText);
const pixel = (x, y) => panel().querySelector('canvas').getContext('2d').getImageData(x, y, 1, 1).data[0];
check('its display is drawn', pixel(0, 0) > 200 && pixel(127, 0) < 20 && pixel(0, 8) < 20, [pixel(0, 0), pixel(127, 0), pixel(0, 8)]);
panel().scrollIntoView({ block: 'center' });
await screenshot('device-panel');
const slider = panel().querySelector('[data-sense="temp"]');
slider.value = '30';
slider.dispatchEvent(new Event('input', { bubbles: true }));
check('the number follows the slider at once', panel().innerText.includes('30 °C'));
window.__devices = [{ ...sensor, calls: 13, senses: [{ ...sensor.senses[0], value: 30 }] }];
await wait(700);
check('and it is simulated and kept for KiCad', calls('set_sense').at(-1)?.value === 30 && panel().innerText.includes('Called 13 times') && panel().contains(slider) && state.propertyPatches.get(chip.id)?.get('Sim.Params') === 'temp=30', panel().innerText);
state.propertyPatches.clear();
state.senses.clear();
window.__devices = [];
chip.properties = chipFields;

window.__power = [{ net: 'vdd', named: true, volts: 12, amps: 0.12, parent: null, from: 'source', part: null, heat: null, limit: null, takes: [], unknown: [] }, { net: 'vout', named: true, volts: 5, amps: 0.1, parent: 0, from: 'passed', part: 'R2', heat: 0.7, limit: null, takes: [], unknown: [] }];
await window.__t.state.simSummary && (window.__t.state.simSummary.power = window.__power);
localStorage.removeItem('probio.bringup');
await open('bringup');
const reading = (name, value) => {
  const input = [...root.querySelectorAll('.bu-row input')].find((i) => i.getAttribute('aria-label').startsWith(name));
  if (input.type === 'checkbox') input.checked = value; else input.value = value;
  input.dispatchEvent(new Event('change', { bubbles: true }));
};
check('bring-up says where to start and what to expect', text('[data-standing]').includes('0 of') && root.innerText.includes('11.4 V to 12.6 V') && root.querySelectorAll('.bu-row [data-ref]').length > 2, root.innerText);
reading('Voltage of vout', '2.1 V');
check('a wrong reading points up the tree', text('[data-standing]').includes('Stop here') && text('[data-standing]').includes('Measure vdd first'), text('[data-standing]'));
reading('Voltage of vdd', '12.02');
check('then at the part that makes it', text('[data-standing]').includes('look at R2 itself'), text('[data-standing]'));
await screenshot('bring-up');
await open('abuse');
await open('bringup');
check('readings are kept', root.querySelectorAll('.bu-mark .step-badge').length === 2);
root.querySelector('[data-restart]').click();
check('and can be cleared', !root.querySelector('.bu-mark .step-badge'));
window.__power = [];

await open('soa');
check('the hottest part comes first', root.querySelector('#tj-comp-sel').value === 'M1' && text('#tj-facts').includes('54.5 °C') && drawn('tj-plot') && root.innerText.includes('Over its limit'), text('#tj-facts'));

await open('curve');
check('device curves are drawn and named', drawn('ct-plot') && root.querySelectorAll('.inst-chip').length === 3 && text('#ct-plot-fig figcaption') === '|Id| against Vds', text('#ct-plot-fig figcaption'));

await open('bh');
check('a core without an inductor uses the field given', calls('compute_bh_loop').at(-1).hPeak === 260 && drawn('bh-plot'));
await run({ 'bh-gap': '-1' });
check('a negative gap is refused', message().textContent.includes('at least zero'), message().textContent);

await open('notes');
check('notes show readings and leave unknown ones alone', text('#notes-preview').includes('5 V') && text('#notes-preview').includes('{{nothing.max}}'), text('#notes-preview'));

$('[data-rail="instruments"]').click();
await open('bode');
const dark = $('#bode-mag').toDataURL();
const theme = document.documentElement.dataset.theme;
$('#btn-theme-quick').click();
$('#btn-theme-quick').click();
await wait(100);
check('plots follow the theme', document.documentElement.dataset.theme !== theme && $('#bode-mag').toDataURL() !== dark);
await screenshot('inst-bode-other-theme');
check('no script errors', !__errs.length, __errs.join('\n'));
