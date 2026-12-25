import test from 'node:test';
import assert from 'node:assert/strict';
import { closedOutlines, rampColors, readFlow, valueAt } from '../ui/board_canvas.js';
import { parseWidth, widthsOf, withEdit } from '../ui/board_view.js';
import { placesOf } from '../ui/board_wires.js';

test('an outline is joined from lines in any order and direction', () => {
  const square = [[[0, 0], [10, 0]], [[10, 10], [10, 0]], [[10, 10], [0, 10]], [[0, 0], [0, 10]]];
  const [loop, ...rest] = closedOutlines([...square, [[2, 2], [3, 3]]]);
  assert.equal(rest.length, 0);
  assert.equal(loop.length, 5);
});

test('widths are read in millimetres and mils', () => {
  assert.equal(parseWidth('0.6'), 0.6);
  assert.equal(parseWidth(' 0,6 mm'), 0.6);
  assert.equal(parseWidth('10 mil'), 0.254);
  for (const bad of ['wide', '', '0', '100', '-1', '3 V']) assert.ok(Number.isNaN(parseWidth(bad)), bad);
});

test('a later width takes tracks over from an earlier one', () => {
  const one = withEdit([], [1, 2, 3], 0.5);
  const two = withEdit(one, [3, 4], 0.8);
  assert.deepEqual([...widthsOf(two)], [[1, 0.5], [2, 0.5], [3, 0.8], [4, 0.8]]);
  assert.deepEqual(withEdit(two, [1, 2, 3, 4], null), []);
  assert.equal(one.length, 1);
});

test('the colours go from the first stop to the last', () => {
  const c = rampColors(['#000000', '#800000', '#ff0000']);
  assert.deepEqual([c[0], c.at(-1)], [[0, 0, 0], [255, 0, 0]]);
  assert.ok(c.every((v, i) => !i || v[0] >= c[i - 1][0]));
});

test('the flow of a run is read from its message', () => {
  const header = { hash: '7', nets: [{ net: 3, source: 'J1', tracks_at: 0, tracks: 1, zones: [{ layer: 0, origin: [1, 1], pitch: 2, columns: 2, rows: 1, volts_at: 5, density_at: 7 }] }], heat: null };
  const text = new TextEncoder().encode(JSON.stringify(header));
  const start = (8 + text.length + 7) & ~7;
  const buffer = new ArrayBuffer(start + 9 * 4);
  new DataView(buffer).setUint32(4, text.length, true);
  new Uint8Array(buffer).set(text, 8);
  new Float32Array(buffer, start).set([12, 0, -0.5, 2, 9, 0.25, NaN, 1, 2]);
  const flow = readFlow(buffer);
  assert.deepEqual(flow.tracks.get(12), { from: 0, to: -0.5, rms: 2, warming: 9 });
  assert.equal(valueAt(flow.zones[0].volts, [2, 2]), 0.25);
  assert.ok(Number.isNaN(valueAt(flow.zones[0].volts, [4, 2])) && Number.isNaN(valueAt(flow.zones[0].volts, [9, 2])));
  assert.equal(flow.sources.get(3), 'J1');
});

test('the places of a net are listed by what their copper is worth', () => {
  const at = (part, milliohms, nanohenries) => ({ part, milliohms, nanohenries });
  const report = { nets: [{ net: 'vdd', from: 'U1', picofarads: 12, places: [at('R1', 9, null), at('C1', 2, 3), at('R2', 20, null), at('C2', 1, 8)] }] };
  assert.deepEqual(placesOf(report, 'vdd').places.map((p) => p.part), ['C2', 'C1', 'R2', 'R1']);
  assert.equal(report.nets[0].places[0].part, 'R1');
  assert.equal(placesOf(report, 'gnd'), null);
  assert.equal(placesOf(null, 'vdd'), null);
});
