await screenshot('d_rc');
const chk = (n) => {
  const L = [];
  const ox = 0;
  const items = canvas._layoutLabels(canvas._baseCtx);
  const rs = items.flatMap((i) => i.spot.rects);
  let c = 0;
  for (let i = 0; i < rs.length; i++)
    for (let j = i + 1; j < rs.length; j++) {
      const a = rs[i],
        b = rs[j];
      if (a.x < b.x + b.w - 0.01 && b.x < a.x + a.w - 0.01 && a.y < b.y + b.h - 0.01 && b.y < a.y + a.h - 0.01) c++;
    }
  check(n + ': no overlapping labels', c === 0, { labels: rs.length, overlaps: c });
};
chk('rc');
check('SVG export works', canvas.exportSvg().includes('<polyline') || canvas.exportSvg().includes('<rect'));
for (const d of ['esp', 'hub', 'amp']) {
  await loadFixture(d);
  chk(d);
  check(d + ' svg', canvas.exportSvg().length > 5000);
  const t0 = performance.now();
  for (let i = 0; i < 20; i++) canvas._panTo(canvas.cam.x + 0.01, canvas.cam.y);
  const perPan = (performance.now() - t0) / 20;
  check(`${d}: panning keeps up with the display`, perPan < 16, perPan);
  await screenshot('d_' + d);
  canvas.zoomBy(d === 'amp' ? 1.8 : 3, d === 'esp' ? 620 : canvasRect().width / 2, 200);
  await wait(500);
  chk(d + ' zoomed');
  await screenshot('d_' + d + '_z');
}
$('#tool-bias').click();
await wait(100);
await screenshot('d_bias');
check('headings and frames are kept', canvas.view.notes.length > 0 && canvas._notesShown(canvas._baseCtx).length > 0);
check('names stay where KiCad has them', canvas._layoutLabels(canvas._baseCtx).filter((l) => l.spot.drawn).length > 10);
$('#btn-theme-quick').click();
$('#btn-theme-quick').click();
await wait(100);
await screenshot('d_light');
