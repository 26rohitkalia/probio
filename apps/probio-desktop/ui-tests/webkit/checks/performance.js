// Drawing must stay quick enough for a slow computer. The target is a 2015 MacBook Air: about three
// times slower than the Mac these budgets were set on, with 16.7 ms to draw each frame.
// Budgets are scaled by a plain CPU loop, so a slower or busy test machine doesn't fail them.
Object.defineProperty(window, 'devicePixelRatio', { get: () => 1, configurable: true }); // the Air's screen is not Retina

/** Time per call in the best of three batches: a slow one is something else on the machine, a slow three are ours. */
const average = (f, n) => {
  let best = Infinity;
  for (let k = 0; k < 3; k++) {
    const t = performance.now();
    for (let i = 0; i < n; i++) f(i);
    best = Math.min(best, (performance.now() - t) / n);
  }
  return best;
};
const finish = (ctx) => ctx.getImageData(0, 0, 1, 1); // wait for the drawing itself, not just the request
let sink = 0;
const yardstick = average(() => { for (let i = 0; i < 3e6; i++) sink = (sink * 31 + i) | 0; }, 5);
const slowness = Math.max(1, yardstick / 27);
const within = (what, ms, budget) => check(`${what} within ${budget} ms (${ms.toFixed(1)}, machine ×${slowness.toFixed(1)})`, ms <= budget * slowness);

await loadFixture('esp'); // 225 parts, 609 wires
canvas.stopAnimations();
canvas.resize();
canvas.targetCam = { ...canvas.cam };
const drawSheet = () => { canvas.renderStatic(); canvas.renderOverlay(); finish(canvas.sCtx); };
drawSheet();
let redraws = 0;
const paint = canvas._renderBaseCache;
canvas._renderBaseCache = function counted(...a) { redraws++; return paint.apply(this, a); };
let pans = 0;
within('panning a large sheet', average(() => {
  canvas.cam.x += (Math.floor(pans++ / 40) % 2 ? -5 : 5) / canvas.cam.scale; // 200 px there and back
  canvas.targetCam = { ...canvas.cam };
  drawSheet();
}, 40), 3);
check(`a 200 px pan slides the drawn sheet instead of redrawing it (${redraws} redraws)`, redraws === 0);
within('redrawing a large sheet', average(() => { canvas._base = null; drawSheet(); }, 8), 12);
canvas._stretchZoom = true;
canvas.targetCam = { ...canvas.cam, scale: canvas.cam.scale * 9 }; // as in the middle of a zoom
within('zooming a large sheet on a slow machine', average((i) => {
  canvas.cam.scale *= i % 8 < 4 ? 1.03 : 1 / 1.03;
  drawSheet();
}, 32), 3);
canvas.targetCam = { ...canvas.cam };
drawSheet();
check('the sheet is sharp again when the zoom ends', canvas._base.scale === canvas.cam.scale);
canvas._stretchZoom = false;
for (const late of [40, 40]) { canvas._redrewWhileZooming = true; canvas._noteZoomFrame(late); }
check('late zoom frames switch to stretching', canvas._stretchZoom);
canvas._stretchZoom = false;
delete canvas._renderBaseCache;

// A sheet slid into place must look exactly like one drawn there.
canvas._base = null;
canvas.renderStatic();
const at = canvas.cam.x;
canvas.cam.x = at + 100 / canvas.cam.scale;
canvas.targetCam = { ...canvas.cam };
canvas.renderStatic();
const pixels = () => canvas.sCtx.getImageData(0, 0, canvas.width, canvas.height).data;
const slid = pixels();
canvas._base = null;
canvas.renderStatic();
const drawn = pixels();
let differ = 0;
for (let i = 0; i < slid.length; i += 4) if (Math.abs(slid[i] - drawn[i]) > 40) differ++;
check(`a slid sheet matches a redrawn one (${differ} px differ)`, differ < slid.length / 4 / 500);

await loadFixture('rc');
scope.resize();
const n = 1_000_000;
const x = new Float64Array(n);
const y = new Float64Array(n);
for (let i = 0; i < n; i++) { x[i] = (i / (n - 1)) * 2e-3; y[i] = Math.sin(i / 25000); }
y[600_123] = 4; // one sample wide
scope.rawPlot = { ...scope.rawPlot, x, traces: new Map([...scope.rawPlot.traces.keys()].map((k) => [k, y.slice()])) };
[scope.xMin, scope.xMax] = [0, 2e-3];
const drawScope = () => { scope._projectFromActiveData(); scope.renderStatic(); scope.renderOverlay(); finish(scope.sCtx); };
drawScope();
within('panning million-point waveforms', average(drawScope, 10), 6);
const { verts } = scope.visibleTraces[0];
const yr = scope._paneYRange(scope.visibleTraces[0].pane);
const pane = scope.paneLayout()[0];
const spikeY = ((yr.yMax - 4) / (yr.yMax - yr.yMin)) * pane.h;
let top = Infinity;
for (let i = 1; i < verts.length; i += 2) top = Math.min(top, verts[i]);
check('a spike one sample wide is still drawn', Math.abs(top - spikeY) < 0.01);

let draws = 0;
const project = scope._projectFromActiveData;
scope._projectFromActiveData = function counted(...a) { draws++; return project.apply(this, a); };
for (let i = 0; i < 20; i++) scope._refreshAfterZoomOrPan();
await nextFrame();
await nextFrame();
check(`20 pointer events in one frame draw once (${draws})`, draws === 1);
delete scope._projectFromActiveData;
