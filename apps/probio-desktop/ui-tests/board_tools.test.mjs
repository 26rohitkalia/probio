import test from 'node:test';
import assert from 'node:assert/strict';
import { measured, snap, straight } from '../ui/ruler.js';
import { gapHeight, layerUses } from '../ui/stackup.js';

const board = {
  layers: ['F.Cu', 'B.Cu'], nets: ['GND', '3V3'], schematic_nets: [null, '+3V3'],
  pads: [{ reference: 'U1', number: '4', layers: [0], at: [1, 1] }], vias: [], tracks: [{ layer: 1, from: [1.1, 1], to: [5, 1] }], edges: [[[0, 0], [10, 0]]],
  fills: [{ net: 1, layer: 1, outline: [[0, 0], [10, 0], [10, 6], [0, 6]] }, { net: 0, layer: 0, outline: [[0, 0], [2, 0], [2, 2]] }],
};

test('the ruler holds on to what is near on the layer in view', () => {
  assert.deepEqual(snap(board, [1.2, 1.1], 0, 0.5), { at: [1, 1], what: 'U1 pin 4' });
  assert.deepEqual(snap(board, [1.2, 1.1], 1, 0.5), { at: [1.1, 1], what: 'track' });
  assert.deepEqual(snap(board, [7, 5], 0, 0.5), { at: [7, 5], what: '' });
});

test('distances are given in both units, with X and Y where they differ', () => {
  assert.deepEqual(measured({ from: [0, 0], to: [3, 4], names: ['via', ''] }), ['5.00 mm', '196.9 mil', 'X 3.00 mm · Y 4.00 mm', 'via']);
  assert.deepEqual(measured({ from: [0, 0], to: [0.127, 0] }), ['0.127 mm', '5.0 mil']);
  const [x, y] = straight([0, 0], [3, 2.6]);
  assert.ok(Math.abs(x - y) < 1e-12);
});

test('a net that covers most of a layer is its plane', () => {
  assert.deepEqual(layerUses(board, 100), [{ tracks: 0 }, { plane: '+3V3', share: 0.6 }]);
  assert.ok(gapHeight(1.5) > gapHeight(0.1) && gapHeight(0.05) >= 18);
});
