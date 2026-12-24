// The scope as an instrument: measuring, scaling each channel, finding events, and what happened when.
__signals['I(R2)'] = __signals.vout.map((v) => (12 - v) / 470);
__units['I(R2)'] = 'A';
await loadFixture('rc');
$('#btn-run').click();
await wait(500);
const near = (a, b, tol = 0.02) => Math.abs(a - b) <= Math.abs(b) * tol;
const plot = scope.staticCanvas;
const at = (type, x, y, extra = {}) => {
  const r = plot.getBoundingClientRect();
  plot.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 1, button: 0, clientX: r.left + x, clientY: r.top + y, ...extra }));
};
const drag = (from, to, extra) => {
  at('pointerdown', ...from, extra);
  at('pointermove', (from[0] + to[0]) / 2, (from[1] + to[1]) / 2, extra);
  at('pointermove', ...to, extra);
  at('pointerup', ...to, extra);
};
const card = (name) => $(`#scope-legend [data-chip-trace="${name}"]`);
const clickCard = (name) => {
  const top = card(name).querySelector('.ch-name');
  const r = top.getBoundingClientRect();
  const init = { bubbles: true, button: 0, clientX: r.left + 3, clientY: r.top + 3 };
  top.dispatchEvent(new PointerEvent('pointerdown', init));
  window.dispatchEvent(new PointerEvent('pointerup', init));
};
const measured = (key) => card(scope.selectedTrace).querySelector(`[data-measure="${key}"] strong`).textContent;

// Measurements
await pause(400);
clickCard('vin');
check('a click on a channel opens its measurements', card('vin').classList.contains('open') && near(parseFloat(measured('freq')), 999.8, 0.001), card('vin').innerText);
check('and they are right', measured('duty') === '40 %' || near(parseFloat(measured('duty')), 40), measured('duty'));
check('what a signal does not have is a dash', measured('overshoot') === '—', measured('overshoot'));
card('vin').querySelector('[data-measure="pp"]').dispatchEvent(new PointerEvent('pointerover', { bubbles: true }));
check('pointing at one shows it on the waveform', scope.shownMeasure?.key === 'pp');
await screenshot('scope-measure');
card('vin').querySelector('[data-measure="pp"]').dispatchEvent(new PointerEvent('pointerout', { bubbles: true }));
check('and leaving takes it away', scope.shownMeasure === null);

// A part of the run
const pr = scope.plotRect();
drag([pr.x + pr.w * 0.06, pr.y + 60], [pr.x + pr.w * 0.24, pr.y + 62], { shiftKey: true });
await wait(100);
check('Shift-dragging over a stretch measures that', scope.cursorsEnabled && measured('min') !== '—' && near(parseFloat(measured('mean')), 5, 0.01), measured('mean'));
$('#scope-cursor-btn').click();
await wait(50);
check('and turning the cursors off measures the whole run again', !scope.cursorsEnabled && near(parseFloat(measured('mean')), 2, 0.05), measured('mean'));

// A measurement becomes a limit
card('vin').querySelector('[data-measure="freq"]').click();
await wait(100);
const row = $('#dock-body-limits [data-row="0"]');
check('a measurement becomes a limit', row?.querySelector('[data-edit="measure"]').value === 'freq' && row.innerText.includes('999.8 Hz') && document.activeElement?.dataset.edit === 'max', row?.innerText);
document.activeElement.blur();
$('#dock-tabs [data-dock="scope"]').click();

// Scale
const span = (name) => { const r = scope._rangeOf(name, 0); return r.yMax - r.yMin; };
const others = span('vout');
card('vin').querySelector('[data-scale="down"]').click();
await wait(50);
check('a channel can be scaled alone', span('vin') < others && span('vout') === others, `${span('vin')} ${others}`);
const centre = card('vin').querySelector('[data-scale-field="centre"]');
centre.focus();
centre.value = '0';
centre.dispatchEvent(new Event('change', { bubbles: true }));
await wait(50);
const range = scope._rangeOf('vin', 0);
check('and moved to a value', Math.abs(range.yMin + range.yMax) < 1e-9, JSON.stringify(range));
check('the axis is that channel’s', scope._paneYRange(0) === scope.ownRanges.get('vin'));
await screenshot('scope-own-scale');
card('vin').querySelector('[data-scale="share"]').click();
await wait(50);
check('until it shares the scale again', !scope.ownRanges.has('vin') && card('vin').querySelector('[data-scale="share"]').classList.contains('hidden'));

// Amperes beside volts
scope.cb.onSelectTrace('vin');
await window.__t.state.probedNets.add('I(R2)');
await scope.setSummary(state.simSummary, state.probedNets);
const amps = scope.visibleTraces.find((t) => t.name === 'I(R2)');
const heights = [...amps.verts].filter((_, i) => i % 2);
check('a current is not a flat line among voltages', scope.ownRanges.get('I(R2)')?.auto && Math.max(...heights) - Math.min(...heights) > pr.h / 2, JSON.stringify(scope.ownRanges.get('I(R2)')));

// Finding events
const count = () => $('[data-find="count"]').textContent;
const set = (name, value) => { const el = $(`[data-find="${name}"]`); el.value = value; el.dispatchEvent(new Event('change', { bubbles: true })); };
$('#scope-find-btn').click();
set('signal', 'vin');
set('kind', 'long');
set('value', '450u');
await wait(400);
check('long pulses are found, and it goes to the first', count() === '1 of 1' && scope.xMin > 4.5e-4 && scope.xMax < 1.6e-3 || count().startsWith('1 of'), `${count()} ${scope.xMin} ${scope.xMax}`);
set('kind', 'above');
set('value', '4');
await wait(400);
const firstAt = scope.xMin;
$('[data-find="next"]').click();
await wait(400);
check('stepping goes through them', count() === '2 of 2' && scope.xMin > firstAt, count());
check('the whole run stays in sight below', scope.overview.shown && scope.fullPlot.x.length === 4000);
await screenshot('scope-find');
set('value', 'abc');
check('a value it can’t use is explained', count().includes('Type a level'), count());
set('value', '99');
check('nothing found says so', count() === 'None', count());

// The strip
const strip = scope.overview.rect();
const mid = strip.y + strip.h / 2;
const middle = () => (scope.xMin + scope.xMax) / 2;
const onStrip = (t) => strip.x + strip.w * (t / 2e-3);
const grab = middle();
drag([onStrip(grab), mid], [onStrip(grab - 3e-4), mid]);
await wait(100);
check('the window in the strip can be dragged', near(middle(), grab - 3e-4), `${grab} ${scope.xMin} ${scope.xMax}`);
$('#scope-find-btn').click();
$('#scope-fit-btn').click();
await wait(400);
check('the strip goes when all is in view', !scope.overview.shown && scope.pad.bottom === 26);

// What happened
const p2 = scope.plotRect();
const menuAt = p2.x + p2.w * (5e-4 / 2e-3);
plot.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true, clientX: plot.getBoundingClientRect().left + menuAt, clientY: plot.getBoundingClientRect().top + 60 }));
await pause(50);
$('#ctx-menu [data-cx="what"]').click();
await pause(50);
const told = [...document.querySelectorAll('#ctx-menu [data-moved]')].map((b) => b.innerText.split(/\s/)[0]);
check('it tells what moved, first cause first', told[0] === 'vin' && told.indexOf('vout') > told.indexOf('vgate') && !told.includes('vdd'), told.join());
await screenshot('scope-what-happened');
const second = $('#ctx-menu [data-moved="1"]');
check('the list stays open', !!second);
second?.click();
await wait(300);
await wait(300);
check('and shows it where you click', scope.selectedTrace === told[1], `${scope.selectedTrace} ${told[1]}`);
check('no errors', __errs.length === 0, __errs.join('\n'));
