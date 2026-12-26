import test from 'node:test';
import assert from 'node:assert/strict';
import { matchPins, pinProblem, simPins } from '../ui/library_import.js';

const pin = (number, name, net) => ({ number, name, net });
const pairs = (rows) => rows.map((r) => `${r.name}=${r.pin?.number ?? ''}`).join(' ');

test('pins are paired by name, then by function, and never by their place', () => {
  const opamp = [pin('1', 'OUT'), pin('2', '-'), pin('3', '+'), pin('4', 'V-'), pin('8', 'V+')];
  const rows = matchPins(['INP', 'INN', 'VCC', 'VEE', 'OUT'], opamp);
  assert.equal(pairs(rows), 'INP=3 INN=2 VCC=8 VEE=4 OUT=1');
  assert.deepEqual(rows.map((r) => r.by), ['function', 'function', 'function', 'function', 'name']);
  assert.equal(simPins(rows, opamp), '1=OUT 2=INN 3=INP 4=VEE 8=VCC');
  const numbered = matchPins(['1', '2', '3'], [pin('1', 'G'), pin('2', 'D'), pin('3', 'S')]);
  assert.ok(numbered.every((r) => !r.pin));
  assert.equal(pinProblem(numbered, 3), 'Assign pins 1, 2, 3 of the model.');
});

test('inverted pins and pins drawn twice are understood', () => {
  assert.equal(pairs(matchPins(['OEBAR', 'CLR_BAR'], [pin('1', '~{OE}'), pin('2', '~{CLR}')])), 'OEBAR=1 CLR_BAR=2');
  assert.equal(pairs(matchPins(['OE'], [pin('1', '~{OE}')])), 'OE=');
  const drains = [pin('1', 'S', 'GND'), pin('4', 'G', 'GATE'), pin('5', 'D', 'SW'), pin('6', 'D', 'SW')];
  assert.equal(pairs(matchPins(['D', 'G', 'S'], drains)), 'D=5 G=4 S=1');
  // Two channels with the same names can't be told apart.
  assert.equal(pairs(matchPins(['D'], [pin('5', 'D', 'A'), pin('6', 'D', 'B')])), 'D=');
});

test('a gate on the drain is noticed', () => {
  const rows = [{ name: 'DRAIN', pin: pin('1', 'G'), by: 'user' }, { name: 'GATE', pin: pin('2', 'D'), by: 'user' }, { name: 'DPWR', pin: null, by: null }];
  assert.match(pinProblem(rows, 2), /^DRAIN of the model is on G \(pin 1\)/);
  assert.equal(pinProblem([{ name: 'X1', pin: pin('1', 'G'), by: 'user' }], 1), '');
});
