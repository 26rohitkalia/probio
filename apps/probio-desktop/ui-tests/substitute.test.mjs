import assert from 'node:assert/strict';
import { test } from 'node:test';

import { judgeSubstitute, ratingsOf } from '../ui/substitute.js';

const changes = (more) => ({ limits: [], new_findings: [], gone_findings: [], voltages: [], currents: [], ...more });
const load = (more) => ({ volts: 5, amps: 0.1, watts: 0.5, most_volts: 50, most_amps: null, most_watts: null, ...more });
const head = (report) => judgeSubstitute({ changes: changes(), after: load(), failed: null, stand_in: null, ...report }, 'X1', 'C1')[1];

test('the worst that is known decides', () => {
  assert.equal(head({}), 'Fits');
  assert.equal(head({ after: load({ most_volts: null }) }), 'Works so far');
  assert.equal(head({ failed: 'singular matrix', after: null }), 'No solution');
  assert.equal(head({ after: load({ most_volts: 4 }) }), 'Don’t use');
  assert.equal(head({ after: load({ most_volts: 6 }) }), 'Fits');
  assert.equal(head({ changes: changes({ limits: [[{ what: 'Ripple' }, true, false]] }) }), 'Don’t use');
  assert.equal(head({ changes: changes({ limits: [[{ what: 'Ripple' }, false, false]] }) }), 'Fits');
  assert.equal(head({ stand_in: 'generic NPN transistor' }), 'Can’t tell');
  // Too much is too much, whichever model it ran with.
  assert.equal(head({ stand_in: 'generic NPN transistor', after: load({ most_amps: 0.05 }) }), 'Don’t use');
  assert.equal(head({ changes: changes({ new_findings: [{ severity: 'WARNING', reference: 'U1', headline: 'x' }] }) }), 'Look closer');
});

test('each kind of part is asked for what limits it', () => {
  assert.deepEqual(['R1', 'C2', 'L3', 'FB1', 'Q1'].map((p) => ratingsOf(p).map(([k]) => k).join()), ['watts', 'volts,ohms', 'amps,ohms', 'amps,ohms', 'volts,amps,watts']);
});
