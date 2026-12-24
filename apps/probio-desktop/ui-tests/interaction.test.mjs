import test from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

// Loaded as a data URL so the shipped `ui/` folder needs no package.json to be treated as ESM.
const src = readFileSync(new URL('../ui/interaction.js', import.meta.url), 'utf8');
const ix = await import(`data:text/javascript,${encodeURIComponent(src)}`);

const W = 1000, H = 600;
const toScreen = (c, x, y) => [(x - c.x) * c.scale + W / 2, (y - c.y) * c.scale + H / 2];
const near = (a, b) => assert.ok(Math.abs(a - b) < 1e-6, `${a} != ${b}`);
const press = (key, mods = {}) => ({ key, code: '', ...mods });

test('the point under the cursor stays put at every step of a zoom', () => {
  const a = ix.zoomAnchor({ x: 12, y: -4, scale: 5 }, 900, 80, W, H);
  for (const scale of [5, 6.3, 9, 20, 0.4]) {
    const [sx, sy] = toScreen(ix.cameraAtAnchor(a, scale, W, H), a.wx, a.wy);
    near(sx, 900); near(sy, 80);
  }
});

test('content stays still on screen when a drawer resizes the canvas', () => {
  const cam = { x: 3, y: 7, scale: 4 };
  const prev = { left: 44, top: 44, width: 1396, height: 500 };
  const next = { left: 312, top: 44, width: 1128, height: 460 };
  const after = ix.pinCamera(cam, prev, next);
  const client = (c, r) => [(20 - c.x) * c.scale + r.width / 2 + r.left, (9 - c.y) * c.scale + r.height / 2 + r.top];
  client(cam, prev).forEach((v, i) => near(v, client(after, next)[i]));
});

test('zoom scales with travel: many small deltas equal one large one', () => {
  const many = Array.from({ length: 20 }, () => ix.wheelZoomFactor({ deltaY: -5 })).reduce((a, b) => a * b, 1);
  near(many, ix.wheelZoomFactor({ deltaY: -100 }));
  assert.ok(ix.wheelZoomFactor({ deltaY: -1 }) < 1.01);
  assert.ok(ix.wheelZoomFactor({ deltaY: 5, ctrlKey: true }) < 1);
});

test('wheel steps accumulate and reset when direction flips', () => {
  const step = ix.createStepAccumulator(40);
  assert.deepEqual([-15, -15, -15].map(step), [0, 0, 1]);
  assert.equal(step(10), 0);
  assert.equal(step(30), -1);
});

test('single-letter shortcuts ignore modified presses', () => {
  assert.equal(ix.shortcutFor(press('v')), 'probe-mode');
  assert.equal(ix.shortcutFor(press('v', { metaKey: true })), null);
  assert.equal(ix.shortcutFor(press('f')), 'fit');
  assert.equal(ix.shortcutFor(press('f', { metaKey: true })), 'find-part');
  assert.equal(ix.shortcutFor(press('l', { ctrlKey: true })), null);
});

test('text fields, dialogs and focused buttons keep their keys', () => {
  assert.equal(ix.shortcutFor(press('b'), { inInput: true }), null);
  assert.equal(ix.shortcutFor(press('Backspace'), { inInput: true }), null);
  assert.equal(ix.shortcutFor(press('z', { metaKey: true }), { inInput: true }), null);
  assert.equal(ix.shortcutFor(press(' ', { code: 'Space' }), { modalOpen: true }), null);
  assert.equal(ix.shortcutFor(press(' ', { code: 'Space' }), { onControl: true }), null);
  assert.equal(ix.shortcutFor(press('Escape'), { modalOpen: true, inInput: true }), 'escape');
});

test('Mac dead key, zoom, undo and delete are mapped', () => {
  assert.equal(ix.shortcutFor(press('Dead', { altKey: true, code: 'KeyE' })), 'energy');
  assert.equal(ix.shortcutFor(press('=', { metaKey: true })), 'zoom-in');
  assert.equal(ix.shortcutFor(press('+', { metaKey: true, shiftKey: true })), 'zoom-in');
  assert.equal(ix.shortcutFor(press('0', { metaKey: true })), 'zoom-fit');
  assert.equal(ix.shortcutFor(press('Z', { metaKey: true, shiftKey: true })), 'redo');
  assert.equal(ix.shortcutFor(press('Delete')), 'remove');
  assert.equal(ix.shortcutFor(press('ArrowUp', { altKey: true })), 'sheet-up');
  assert.equal(ix.shortcutFor(press('Backspace', { altKey: true }), { inInput: true }), null);
});

test('a selected part is edited, left and copied from the keyboard', () => {
  assert.equal(ix.shortcutFor(press('4')), 'type-value');
  assert.equal(ix.shortcutFor(press('+', { shiftKey: true })), 'type-value');
  assert.equal(ix.shortcutFor(press('ArrowLeft')), 'part-left');
  assert.equal(ix.shortcutFor(press('ArrowLeft'), { inInput: true }), null);
  assert.equal(ix.shortcutFor(press('Tab', { shiftKey: true })), 'previous-part');
  assert.equal(ix.shortcutFor(press('Tab'), { onControl: true }), null);
  assert.equal(ix.shortcutFor(press('c', { metaKey: true })), 'copy');
  assert.equal(ix.shortcutFor(press('c', { metaKey: true }), { inInput: true }), null);
  assert.equal(ix.shortcutFor(press('\\')), 'peek');
  assert.equal(ix.shortcutFor(press('\\', { metaKey: true })), 'view-split');
});

test('preferences round-trip and bad values are dropped', () => {
  const m = new Map();
  const store = { getItem: (k) => m.get(k) ?? null, setItem: (k, v) => m.set(k, v) };
  assert.deepEqual(ix.loadPrefs(store), {});
  ix.savePrefs(store, { theme: 'light', leftWidth: 300 });
  ix.savePrefs(store, { viewMode: 'split', leftWidth: 9999, junk: 1 });
  assert.deepEqual(ix.loadPrefs(store), { theme: 'light', viewMode: 'split' });
  m.set(ix.PREFS_KEY, '{broken');
  assert.deepEqual(ix.loadPrefs(store), {});
});

test('unnamed nets are recognised on any sheet', () => {
  for (const n of ['Net_4', 'CH1_Net_12', 'CH1_Filter_Net_3_2']) assert.ok(ix.isUnnamedNet(n), n);
  for (const n of ['vout', 'CH1_OUT', 'Network_1', 'Net_']) assert.ok(!ix.isUnnamedNet(n), n);
});
