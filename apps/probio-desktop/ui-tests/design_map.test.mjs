import test from 'node:test';
import assert from 'node:assert/strict';
import { isOtherUnit, isWithin, marksInside, netPlaces } from '../ui/design_map.js';
import { compareRuns, keepRun } from '../ui/run_compare.js';

const part = (id, reference, extra = {}) => ({ id, reference, part: reference, unit: 1, sheet_path: '/', ...extra });

test('only drawn units of one numbered chip belong together', () => {
  const a = part(0, 'IC2A', { part: 'IC2' });
  assert.ok(isOtherUnit(part(1, 'IC2B', { part: 'IC2', unit: 2 }), a));
  assert.ok(!isOtherUnit(a, a));
  assert.ok(!isOtherUnit(part(2, 'IC2A_2', { part: 'IC2' }), a), 'a repeated reference is a mistake, not a unit');
  assert.ok(!isOtherUnit(part(3, 'U?B', { part: 'U?', unit: 2 }), part(4, 'U?A', { part: 'U?' })));
});

test('a net is followed to every sheet it reaches', () => {
  const schematic = {
    components: [part(0, 'R10'), part(1, 'R2'), part(2, '#PWR1'), part(3, 'C1', { sheet_path: '/a/b' })],
    pins: [0, 1, 2, 3].map((component) => ({ component, number: '1', name: '~', net: component === 9 ? 1 : 7 })),
    wires: [{ net: 7 }], labels: [],
    sub_sheets: [{ path: '/a', name: 'A', wires: [{ net: 7 }], labels: [] }, { path: '/a/b', name: 'B', wires: [], labels: [] }, { path: '/c', name: 'C', wires: [{ net: 3 }], labels: [] }],
  };
  const places = netPlaces(schematic, { id: 7 });
  assert.deepEqual(places.map((p) => p.path), ['/', '/a', '/a/b']);
  assert.deepEqual(places[0].pins.map((p) => p.comp.reference), ['R2', 'R10'], 'in number order, without power symbols');
  assert.equal(places[1].pins.length, 0);
});

test('a sheet box answers for everything inside it, at any depth', () => {
  const sheets = { 1: '/a', 2: '/a/b', 3: '/ab' };
  const badges = [{ compId: 1, severity: 'warn' }, { compId: 2, severity: 'err' }, { compId: 3, severity: 'err' }];
  const { count, severity } = marksInside('/a', badges, (id) => sheets[id]);
  assert.deepEqual([count, severity], [2, 'err']);
  assert.ok(!isWithin('/ab', '/a'));
});

const run = (nets, soa = []) => keepRun({
  traces: Object.entries(nets).map(([name, [mean, vpp]]) => ({ name, unit_symbol: 'V', measurements: { mean, vpp } })), soa,
}, {});

test('changes are listed biggest first, and noise is not a change', () => {
  const before = run({ out: [5, 0.1], rail: [12, 0], ref: [2.5, 0], tiny: [1e-6, 0], gone: [1, 0] });
  const now = run({ out: [5, 1.1], rail: [9, 0], ref: [2.51, 0], tiny: [9e-6, 0], added: [3, 0] });
  const rows = compareRuns(before, now);
  assert.deepEqual(rows.map((r) => [r.name, r.what]), [['rail', 'Average'], ['out', 'Peak to peak']]);
  assert.equal(compareRuns(before, before).length, 0);
});

test('a part pushed past its limit comes before everything else', () => {
  const soa = (pct) => [{ reference: 'Q1', max_stress_pct: pct, status: pct > 100 ? 'OVER-STRESS' : 'SAFE' }, { reference: 'R1', max_stress_pct: pct / 50, status: 'SAFE' }];
  const rows = compareRuns(run({ a: [5, 0] }, soa(98)), run({ a: [0, 0] }, soa(101)));
  assert.deepEqual(rows.map((r) => [r.name, r.alarm]), [['Q1', true], ['a', false]]);
});

test('an operating point is compared by its levels', () => {
  const at = (v) => keepRun({ traces: [], node_dc_voltages: { x: v } }, {});
  assert.equal(compareRuns(at(1), at(2))[0].what, 'Average');
});
