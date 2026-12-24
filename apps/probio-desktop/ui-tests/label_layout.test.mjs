import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const src = readFileSync(new URL('../ui/label_layout.js', import.meta.url), 'utf8');
const { placeLabels } = await import(`data:text/javascript,${encodeURIComponent(src)}`);
const at = (x, y, w = 40, h = 12) => ({ rects: [{ x, y, w, h }] });

test('uses the preferred position when it is free', () => {
  assert.equal(placeLabels([{ id: 'a', candidates: [at(0, 0), at(0, 50)] }]).get('a'), 0);
});

test('labels step aside for parts and for each other, but may touch their own part', () => {
  const part = { id: 1, rect: { x: 0, y: 0, w: 50, h: 20 } };
  const got = placeLabels([
    { id: 'own', owner: 1, candidates: [at(0, 0, 20)] },
    { id: 'other', candidates: [at(25, 0), at(0, 60)] },
    { id: 'late', candidates: [at(10, 62), at(100, 62)] },
  ], [part]);
  assert.deepEqual([...got], [['own', 0], ['other', 1], ['late', 1]]);
});

test('a label with nowhere to go is hidden unless it is required', () => {
  const wall = [{ id: 'w', rect: { x: -100, y: -100, w: 500, h: 500 } }];
  const got = placeLabels([{ id: 'skip', candidates: [at(0, 0)] }, { id: 'keep', required: true, candidates: [at(0, 0)] }], wall);
  assert.equal(got.has('skip'), false);
  assert.equal(got.get('keep'), 0);
});

test('crossing a wire is avoided when a clear spot is close by', () => {
  assert.equal(placeLabels([{ id: 'a', candidates: [at(0, 0), at(0, 30)] }], [], [{ x: -50, y: 5, w: 200, h: 1 }]).get('a'), 1);
});

test('dense boards: nothing placed overlaps, and it stays fast', () => {
  const items = Array.from({ length: 1500 }, (_, i) => {
    const x = (i % 50) * 30, y = Math.floor(i / 50) * 20;
    return { id: i, candidates: [at(x, y), at(x, y + 13), at(x - 42, y), at(x + 12, y - 14)] };
  });
  const t0 = performance.now();
  const got = placeLabels(items);
  assert.ok(performance.now() - t0 < 250);
  const rects = [...got].map(([id, c]) => items[id].candidates[c].rects[0]);
  for (let i = 0; i < rects.length; i++) for (let j = i + 1; j < rects.length; j++) {
    const a = rects[i], b = rects[j];
    assert.ok(!(a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h));
  }
  assert.ok(got.size > 300);
});
