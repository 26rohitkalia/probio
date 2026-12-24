import test from 'node:test';
import assert from 'node:assert/strict';
import { dropHtml, parseAmps } from '../ui/chip_loads.js';

const parse = (t, d) => { const m = /^([\d.]+)\s*(m?)$/.exec(t); return m ? Number(m[1]) * (m[2] ? 1e-3 : 1) : d; };

test('currents can be written with or without a unit', () => {
  assert.equal(parseAmps('120 mA', parse), 0.12);
  assert.equal(parseAmps('0.5', parse), 0.5);
  assert.equal(parseAmps('  ', parse), null);
  assert.ok(Number.isNaN(parseAmps('lots', parse)));
});

test('a loss too small to measure is not shown', () => {
  assert.equal(dropHtml({ volts: -5e-5 }), '');
  assert.match(dropHtml({ volts: -0.0125 }), /−12\.5/);
});
