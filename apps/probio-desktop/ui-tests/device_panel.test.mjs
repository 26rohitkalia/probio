import test from 'node:test';
import assert from 'node:assert/strict';
import { deviceHtml, senseText, stepOf, withSetting } from '../ui/device_panel.js';

test('a setting joins the others of the symbol', () => {
  assert.equal(withSetting('', 'temp', 30), 'temp=30');
  assert.equal(withSetting('temp=20 humidity=50', 'temp', -5), 'humidity=50 temp=-5');
  assert.equal(withSetting('file="a b.csv" TEMP=1', 'temp', 2), 'file="a b.csv" temp=2');
});

test('sliders move in round steps', () => {
  assert.equal(stepOf({ min: -40, max: 125 }), 1);
  assert.equal(stepOf({ min: 0, max: 100 }), 0.5);
  assert.equal(stepOf({ min: -16, max: 16 }), 0.2);
  assert.equal(senseText({ value: 54000, unit: 'lx' }), '54,000 lx');
  assert.equal(senseText({ value: 0.30000000000000004, unit: 'g' }), '0.3 g');
});

const chip = { reference: 'U2', part: 'LM75B', facts: [], senses: [], screen: null, color: null, address: 0x48, calls: 0, other_addresses: [0x49], powered: true };

test('it says who was called instead', () => {
  assert.match(deviceHtml(chip), /Nobody called 0x48, its address\. The program called 0x49/);
  assert.match(deviceHtml({ ...chip, calls: 1 }), /Called once at 0x48/);
  assert.match(deviceHtml({ ...chip, powered: false }), /no supply/);
  assert.equal(deviceHtml(null), '');
});
