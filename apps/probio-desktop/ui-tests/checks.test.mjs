import test from 'node:test';
import assert from 'node:assert/strict';
import { boardVerdict, countToAct } from '../ui/checks.js';

test('a failed limit outranks a clean check', () => {
  const clear = { level: 'clear', headline: 'No problems found', detail: '' };
  assert.equal(boardVerdict(clear, { checked: 3, passed: 3 }).headline, 'No problems found');
  const v = boardVerdict(clear, { checked: 3, passed: 2 });
  assert.equal(v.headline, '1 of 3 limits fails');
  assert.equal(v.tone, 'err');
  const risk = { level: 'risk', headline: 'No problems, 2 risks', detail: '' };
  assert.equal(boardVerdict(risk, { checked: 3, passed: 1 }).headline, '2 of 3 limits fail, 2 risks');
});

test('notes ask for nothing', () => {
  assert.equal(countToAct([{ severity: 'ERROR' }, { severity: 'INFO' }, { severity: 'WARN' }]), 2);
  assert.equal(countToAct(undefined), 0);
});
