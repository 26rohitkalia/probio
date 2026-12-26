import test from 'node:test';
import assert from 'node:assert/strict';
import { fixText } from '../ui/fix_list.js';

test('the list as text separates what Probio writes from what is left to do', () => {
  const text = fixText('Amp', [{ name: 'Value of R1', was: '10k', will: '4.7k' }], [
    { text: 'Move C3', was: '5 nH', will: '2 nH', from: 'Switching Loop', done: true }, { text: 'Add a via', from: 'Board Temperature' }]);
  assert.equal(text, '# Fixes: Amp\n\nWritten by Probio:\n- Value of R1: 10k → 4.7k\n\nTo do in KiCad:\n- [x] Move C3 (5 nH → 2 nH, Switching Loop)\n- [ ] Add a via (Board Temperature)');
});
