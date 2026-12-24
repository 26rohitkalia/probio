import assert from 'node:assert/strict';
import { test } from 'node:test';

import { compareAt, findShift, probeMistake, readCapture } from '../ui/capture.js';

const rows = (n, row) => Array.from({ length: n }, (_, i) => row(i)).join('\n');
const near = (a, b, by = 1e-9) => assert.ok(Math.abs(a - b) <= by, `${a} is not ${b}`);

test('files of different makers', () => {
  const cases = {
    rigol: `X,CH1,CH2,Start,Increment\nSequence,Volt,Volt,-1.0e-03,2.0e-06\n${rows(50, (i) => `${i},${i / 10},1.5,,`)}`,
    tektronix: `Record Length,2.5e+03,,-0.001,0.0,\nSample Interval,2e-06,,-0.000998,0.1,\nVertical Units,V,,-0.000996,0.2,\n${rows(47, (i) => `,,,${(-1e-3 + (i + 3) * 2e-6).toFixed(9)},${(i + 3) / 10},`)}`,
    keysight: `x-axis,1,2\nsecond,Volt,Volt\n${rows(50, (i) => `${-1e-3 + i * 2e-6},${i / 10},1.5`)}`,
    siglent: `Record Length,Analog:50\nSample Interval,Analog:2e-6\nSource,CH1\nSecond,Volt\n${rows(50, (i) => `${-1e-3 + i * 2e-6},${i / 10}`)}`,
    pico: `Time,Channel A,Channel B\n(ms),(mV),(V)\n\n${rows(50, (i) => `${-1 + i * 2e-3},${i * 100},1.5`)}`,
    digilent: `#Digilent WaveForms Oscilloscope Acquisition\r\n#Date Time: 2026-01-01\r\n\r\nTime (s),Channel 1 (V),Channel 2 (V)\r\n${rows(50, (i) => `${-1e-3 + i * 2e-6},${i / 10},1.5\r`)}`,
    german: `"in s";"C1 in V"\n${rows(50, (i) => `${(-1e-3 + i * 2e-6).toFixed(9)};${(i / 10).toFixed(3)}`.replaceAll('.', ','))}`,
  };
  for (const [maker, text] of Object.entries(cases)) {
    const { x, channels } = readCapture(text);
    assert.equal(x.length, 50, maker);
    near(x[0], -1e-3);
    near(x[49], -1e-3 + 98e-6);
    near(channels[0].y[49], 4.9, 1e-6);
    assert.equal(channels[0].unit, 'V', maker);
    assert.equal(channels.length, ['tektronix', 'siglent', 'german'].includes(maker) ? 1 : 2, maker);
  }
  assert.deepEqual(readCapture(cases.pico).channels.map((c) => c.name), ['Channel A', 'Channel B']);
  assert.equal(readCapture(cases.rigol).channels[0].name, 'CH1');
  assert.equal(readCapture(cases.german).channels[0].name, 'C1');
});

test('what is not a waveform says so', () => {
  for (const text of ['', 'hello', 'a,b\nc,d\n', rows(20, () => '1,2'), `X,CH1\n${rows(30, (i) => `${i},2`)}`]) assert.throws(() => readCapture(text), (e) => typeof e === 'string');
});

const grid = (n, from, to, f) => { const x = Float64Array.from({ length: n }, (_, i) => from + ((to - from) * i) / (n - 1)); return { x, y: x.map(f) }; };
const step = (t) => (t < 0 ? 0 : 5 * (1 - Math.exp(-t / 1e-4)));

test('a capture is laid over the simulation', () => {
  const sim = grid(3000, 0, 2e-3, (t) => step(t - 5e-4));
  const cap = grid(2500, -4e-4, 1e-3, (t) => step(t) + 0.02 * Math.sin(t * 9e6));
  const shift = findShift(sim, cap);
  near(shift, 5e-4, 2e-6);
  const is = compareAt(sim, cap, shift);
  assert.ok(is.rms < 0.05 && Math.abs(is.gain - 1) < 0.02, JSON.stringify(is));
  assert.equal(findShift(sim, grid(100, 0, 1e-3, () => 3.3)), null);
  assert.equal(compareAt(sim, cap, 1), null);
});

test('a repeating signal moves by less than a period, and a much longer one still fits', () => {
  const wave = (t) => Math.sin(2 * Math.PI * 1e3 * t);
  near(Math.abs(findShift(grid(2000, 0, 5e-3, wave), grid(2000, 0, 5e-3, (t) => wave(t + 2e-4)))), 2e-4, 3e-6);
  near(findShift(grid(2000, 0, 2e-3, wave), grid(2000, -5e-4, 1.5e-3, (t) => wave(t + 5e-4))), 5e-4, 3e-6);
  const sim = grid(2000, 0, 1e-3, (t) => step(t - 2e-4));
  near(findShift(sim, grid(50000, -0.02, 0.02, step)), 2e-4, 6e-6);
});

test('a wrong probe setting is recognised', () => {
  assert.equal(probeMistake(0.098), 10);
  assert.equal(probeMistake(10.4), 0.1);
  assert.equal(probeMistake(1.1), null);
  assert.equal(probeMistake(null), null);
});
