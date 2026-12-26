// Loaded in front of every file in checks/. The whole thing runs as one async function inside the real page.
const results = [];
const { state, schCanvas: canvas, scopeCanvas: scope } = window.__t;
const $ = (selector) => document.querySelector(selector);

/** Record one expectation. `detail` is printed with it. */
const check = (name, passed, detail) => results.push({ name, passed: !!passed, detail });
const screenshot = (name) => webkit.messageHandlers.screenshot.postMessage(name);

/** Open an instrument by its tile, or a side of Signals by its tab. */
const openTile = (kind) => {
  const isSide = ['line', 'wave', 'xtalk', 'pair', 'mem'].includes(kind);
  $(`[data-inst="${isSide ? 'signals' : kind}"]`).click();
  const tab = isSide && $(`#sg-tab-${kind}`);
  if (tab && tab.getAttribute('aria-selected') !== 'true') tab.click();
};
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
/** Wait at least `ms`, then until the schematic camera has stopped moving, so slow machines don't fail checks. */
const wait = async (ms) => {
  await pause(ms);
  for (let i = 0; i < 60; i++) {
    const { cam, targetCam: to } = canvas;
    if (Math.abs(cam.x - to.x) + Math.abs(cam.y - to.y) + Math.abs(cam.scale - to.scale) < 1e-9) return;
    await pause(50);
  }
};
const nextFrame = () => new Promise((resolve) => requestAnimationFrame(resolve));

const surface = canvas.staticCanvas;
const canvasRect = () => surface.getBoundingClientRect();
const pointer = (type, x, y, extra = {}) => {
  const r = canvasRect();
  surface.dispatchEvent(new PointerEvent(type, { bubbles: true, cancelable: true, pointerId: 1, button: 0, clientX: r.left + x, clientY: r.top + y, ...extra }));
};
const click = (x, y, extra) => { pointer('pointerdown', x, y, extra); pointer('pointerup', x, y, extra); };
const doubleClick = (x, y) => surface.dispatchEvent(new MouseEvent('dblclick', { bubbles: true, clientX: canvasRect().left + x, clientY: canvasRect().top + y }));
const wheel = (x, y, extra) => {
  const r = canvasRect();
  surface.dispatchEvent(new WheelEvent('wheel', { bubbles: true, cancelable: true, clientX: r.left + x, clientY: r.top + y, ...extra }));
};
const key = (name, extra = {}, target = document.body) => target.dispatchEvent(new KeyboardEvent('keydown', { key: name, bubbles: true, cancelable: true, ...extra }));
const keyUp = (name, extra = {}, target = document.body) => target.dispatchEvent(new KeyboardEvent('keyup', { key: name, bubbles: true, cancelable: true, ...extra }));

const part = (reference) => state.schematic.components.find((c) => c.reference === reference);
/** Centre of a part, in canvas pixels. */
const partAt = (reference) => {
  const c = part(reference);
  return canvas.worldToScreen((c.bbox_min[0] + c.bbox_max[0]) / 2, (c.bbox_min[1] + c.bbox_max[1]) / 2);
};
/** Where a schematic point is in the window. */
const inWindow = (wx, wy) => {
  const [x, y] = canvas.worldToScreen(wx, wy);
  return [x + canvasRect().left, y + canvasRect().top];
};
/** The bitmap matches its on-screen size, so nothing is stretched. */
const isCrisp = () => {
  const r = canvasRect();
  return Math.abs(surface.width / devicePixelRatio - r.width) < 1.01 && Math.abs(surface.height / devicePixelRatio - r.height) < 1.01;
};

/** Load a fixture (`doc_<name>.json`) as a built-in circuit, with made-up voltages on its nets. */
const loadFixture = async (name) => {
  window.__doc = name;
  $('#demo-select').value = 'buck';
  $('#demo-select').dispatchEvent(new Event('change'));
  await wait(500);
  if (name !== 'rc') {
    canvas.nodeVoltages = new Map(state.schematic.nets.map((n, i) => [n.name, n.is_ground ? 0 : [3.3, 5, 1.8, -5, 12, 0.4][i % 6]]));
    canvas._baseCacheKey = '';
    canvas.renderStatic();
    canvas.renderOverlay();
  }
};
/** Open a project by path, through the project menu. */
const openProject = async (path) => {
  const menu = $('#demo-select');
  if (![...menu.options].some((o) => o.value === `path:${path}`)) menu.append(new Option(path, `path:${path}`));
  menu.value = `path:${path}`;
  menu.dispatchEvent(new Event('change'));
  await wait(500);
};
/** Start a second copy of the app on the same storage, as after a restart. */
const restartApp = async () => {
  const frame = document.createElement('iframe');
  frame.src = '/index.html';
  frame.style.cssText = 'position:fixed;inset:0;width:1440px;height:900px;z-index:9999;border:0';
  document.body.append(frame);
  for (let i = 0; i < 60 && !frame.contentWindow.__t?.state.schematic; i++) await pause(100);
  await pause(600);
  return frame;
};
