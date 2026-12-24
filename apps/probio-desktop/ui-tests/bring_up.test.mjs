import assert from 'node:assert/strict';
import { test } from 'node:test';

import { bringUpSteps, currentLimit, marksOf, probePoint, stepTone } from '../ui/bring_up.js';

const part = (id, part, lib_id) => ({ id, part, reference: part, lib_id, dnp: false });
const schematic = {
  nets: [{ id: 0, name: '+12V' }, { id: 1, name: '+3V3' }],
  components: [part(0, 'J1', 'Connector:Barrel'), part(1, 'U1', 'Regulator:AP'), part(2, 'C10', 'Device:C_Polarized'), part(3, 'C2', 'Device:C'), part(4, '#PWR1', 'power:+3V3')],
  pins: [[0, '1', 0], [1, '1', 0], [1, '2', 1], [2, '1', 1], [3, '2', 1], [4, '1', 1]].map(([component, number, net]) => ({ component, number, net })),
};
const supply = (net, more) => ({ net, named: true, volts: 0, amps: 0, parent: null, from: 'name', part: null, heat: null, limit: null, takes: [], unknown: [], ...more });
const power = [supply('+12V', { volts: 12, amps: 0.03 }), supply('+3V3', { volts: 3.3, amps: 0.1, parent: 0, from: 'regulator', part: 'U1', heat: 0.87 })];

test('the list goes from shorts to supplies, each with what to expect and where', () => {
  const steps = bringUpSteps({ power, schematic, limits: [] });
  assert.deepEqual([...new Set(steps.map((s) => s.group))], ['Before power', 'First power', 'Supplies']);
  assert.match(steps[0].text, /C10, U1$/);
  const rail = steps.find((s) => s.id === 'volts:+3V3');
  assert.deepEqual(rail.at, { part: 'C2', pin: '2' });
  assert.equal(rail.parent, 'volts:+12V');
  assert.ok(Math.abs(rail.expect.low - 3.135) < 1e-9 && Math.abs(rail.expect.high - 3.465) < 1e-9);
  assert.ok(steps.some((s) => s.id === 'heat:U1'));
  assert.match(steps.find((s) => s.id === 'limit:+12V').text, /12 V.*100 mA/);
});

test('a limit of the user replaces the guess, and others become signals to look at', () => {
  const limits = [[{ name: 'Rail', expression: 'V(+3V3)', min: 3.2, max: 3.4 }, null], [{ name: 'Ripple', expression: 'vpp(V(+3V3))', max: 0.05, min: null }, { pass: true }], [{ name: 'PM', expression: 'pm(V(out))', min: 45, max: null }, null]];
  const steps = bringUpSteps({ power, schematic, limits });
  assert.equal(steps.find((s) => s.id === 'volts:+3V3').expect.high, 3.4);
  assert.deepEqual(steps.filter((s) => s.group === 'Signals').map((s) => [s.text, s.at?.part]), [['Ripple', 'C2']]);
});

test('what nobody knows is not expected', () => {
  const steps = bringUpSteps({ power: [{ ...power[0], unknown: ['U9'] }, supply('-VAA', { volts: 28000, from: 'unknown' })], schematic, limits: [] });
  assert.ok(!steps.some((s) => s.id.includes('-VAA')));
  assert.equal(steps.find((s) => s.id === 'amps:+12V').expect.high, null);
  assert.match(steps.find((s) => s.id === 'limit:+12V').note, /Allow more for U9/);
});

test('readings are judged, and kept for each project', () => {
  const [step] = bringUpSteps({ power, schematic, limits: [] }).filter((s) => s.id === 'volts:+3V3');
  assert.deepEqual(['3.31 V', '3310m', '2.1', '', 'x'].map((value) => stepTone(step, { value })), ['ok', 'ok', 'err', '', '']);
  const kept = {};
  const storage = { getItem: (k) => kept[k] ?? null, setItem: (k, v) => { kept[k] = v; } };
  marksOf(storage, 'a').save({ x: { done: true } });
  marksOf(storage, 'b').save({ y: { value: '1' } });
  assert.deepEqual(marksOf(storage, 'a').load(), { x: { done: true } });
  marksOf(storage, 'a').save({});
  assert.deepEqual([marksOf(storage, 'a').load(), marksOf(storage, 'b').load()], [{}, { y: { value: '1' } }]);
  assert.equal(probePoint(schematic, 'nope'), null);
  assert.deepEqual([0.001, 0.03, 0.05, 0.26, 3].map(currentLimit).map((v) => Number(v.toPrecision(3))), [0.02, 0.1, 0.1, 1, 10]);
});
