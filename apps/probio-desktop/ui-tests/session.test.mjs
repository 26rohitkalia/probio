import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const src = readFileSync(new URL('../ui/session.js', import.meta.url), 'utf8');
const s = await import(`data:text/javascript,${encodeURIComponent(src)}`);
const memory = () => { const m = new Map(); return { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, v) }; };
const board = {
  nets: [{ name: 'vin' }, { name: 'CH1_out' }],
  components: [
    { id: 0, uuid: 'u', reference: 'R1_1', value: '1k' },
    { id: 1, uuid: 'u', reference: 'R1_2', value: '1k' },
    { id: 2, uuid: 'c', reference: 'C1', value: '10n' },
  ],
  sub_sheets: [{ path: '/a' }],
};

test('recent projects are newest first, unique, capped, and keep their saved view', () => {
  const m = memory();
  for (let i = 0; i < 12; i++) s.markOpened(m, { path: `/p${i}`, title: `P${i}` });
  s.saveView(m, '/p10', { sheet: '/a' });
  s.markOpened(m, { path: '/p10', title: 'P10' });
  const { last, recents } = s.loadSession(m);
  assert.equal(recents.length, s.MAX_RECENTS);
  assert.deepEqual(recents[0], { path: '/p10', title: 'P10', view: { sheet: '/a' } });
  assert.equal(recents.filter((r) => r.path === '/p10').length, 1);
  assert.deepEqual(last, { path: '/p10' });
  s.markOpened(m, { demo: 'buck' });
  assert.deepEqual(s.loadSession(m).last, { demo: 'buck' });
  s.markOpened(m, { path: '/p10', title: 'P10' });
  assert.equal(s.forgetProject(m, '/p10').last, null);
});

test('damaged storage reads as an empty session', () => {
  const m = memory();
  for (const bad of ['{', 'null', '[]', '{"recents":[{"path":3}],"last":7}']) {
    m.setItem(s.SESSION_KEY, bad);
    assert.deepEqual(s.loadSession(m), { last: null, recents: [] });
  }
});

test('edits return to the right copy of a part, unless the file changed underneath them', () => {
  const got = s.restoreView({ edits: [
    { uuid: 'u', reference: 'R1_2', from: '1k', to: '2k' },
    { uuid: 'c', reference: 'C1', from: '22n', to: '33n' },
    { uuid: 'gone', reference: 'R9', from: '1', to: '2' },
  ] }, board);
  assert.deepEqual(got.edits, [{ id: 1, value: '2k' }]);
  assert.equal(got.droppedEdits, 2);
});

test('probes, sheet and analysis are checked against the current schematic', () => {
  const ok = s.restoreView({ probes: ['CH1_out', 'old'], sheet: '/a', analysis: 'ac', stopS: -1 }, board);
  assert.deepEqual([ok.probes, ok.sheet, ok.analysis, ok.stopS], [['CH1_out'], '/a', 'ac', undefined]);
  assert.deepEqual(s.restoreView({ probes: [] }, board).probes, []);
  assert.equal(s.restoreView({ probes: ['old'], sheet: '/x' }, board).probes, null);
  assert.equal(s.restoreView(undefined, board).sheet, '/');
});

test('what a sensor measures comes back with the project', () => {
  const got = s.restoreView({ senses: [
    { uuid: 'u', reference: 'R1_2', values: { temp: 30, lux: 'x' } },
    { uuid: 'gone', reference: 'U9', values: { temp: 1 } },
  ] }, board);
  assert.deepEqual(got.senses, [{ id: 1, values: { temp: 30 } }]);
});

test('the program of a chip comes back with the project, if the chip is still there', () => {
  const got = s.restoreView({ firmware: [
    { uuid: 'u', reference: 'R1_2', path: '/fw/blink.elf' },
    { uuid: 'gone', reference: 'U9', path: '/fw/other.elf' },
    { uuid: 'u', reference: 'R1_2' },
  ] }, board);
  assert.deepEqual(got.firmware, [{ id: 1, path: '/fw/blink.elf' }]);
  assert.deepEqual(s.restoreView(undefined, board).firmware, []);
});
