import test from 'node:test';
import assert from 'node:assert/strict';
import { signalInputs, supplyRows } from '../ui/circuit_summary.js';

test('a supply nobody feeds comes first', () => {
  const rows = supplyRows([
    { net: '+12V', volts: 12, from: 'name' },
    { net: 'VCC', volts: null, from: 'unknown' },
    { net: 'VBUS', volts: null, from: 'unknown' },
    { net: 'VDD', volts: null, from: 'schematic' },
  ], { '+12V': 12, VCC: 1e-9, VBUS: 4.9, VDD: 0 });
  assert.deepEqual(rows.map((r) => [r.net, r.dead]), [['VCC', true], ['+12V', false], ['VBUS', false], ['VDD', false]]);
  assert.equal(rows[2].volts, 4.9);
});

test('inputs are offered before other nets, and supplies never', () => {
  const nets = ['GND', '+5V', 'Net_4', 'VREF', 'AUDIO_IN', 'TAP', 'MAIN'].map((name, id) => ({ id, name, is_ground: name === 'GND' }));
  const schematic = { nets, components: [{ id: 1, reference: 'J1', lib_id: 'Connector:Conn_01x02' }], pins: [{ component: 1, net: 5 }, { component: 1, net: 0 }] };
  assert.deepEqual(signalInputs(schematic, [{ net: '+5V' }]), ['AUDIO_IN', 'TAP', 'MAIN', 'VREF', 'Net_4']);
});
