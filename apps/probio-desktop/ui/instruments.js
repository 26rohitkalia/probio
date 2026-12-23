/**
 * Flagship Instrument Views (`SRS §3.8`):
 * Bode/FRA, FFT Spectrum, Monte Carlo + Tornado + Yield Cpk, 27-Corner PVT Matrix,
 * SOA Stress + Foster RC Tj(t), Magnetic B–H Hysteresis Loop, SPICE Netlist, and Lab Notebook.
 */

export function escapeHtml(str) {
  return String(str ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

export async function renderInstrumentView(kind, rootEl, state, api) {
  const sim = state.simSummary;
  if (kind === 'bode') {
    const bode = sim && sim.bode;
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3><span>Bode Stability &amp; Loop Margin Analyzer</span><span class="step-badge ok mono">${sim && sim.is_complex ? 'Live AC' : 'Switch to AC Bode & Run'}</span></h3>
        <div class="inst-grid-2">
          <div class="knob-box">
            <div class="knob-row"><span>Unity-Gain Crossover</span><strong class="mono">${bode && bode.unity_gain_freq_hz ? bode.unity_gain_freq_hz.toFixed(1) + ' Hz' : '—'}</strong></div>
            <div class="knob-row"><span>Phase Margin</span><strong class="mono" style="color:var(--emerald-bright)">${bode && bode.phase_margin_deg != null ? bode.phase_margin_deg.toFixed(1) + '°' : '—'}</strong></div>
            <div class="knob-row"><span>Gain Margin</span><strong class="mono">${bode && bode.gain_margin_db != null ? bode.gain_margin_db.toFixed(1) + ' dB' : '—'}</strong></div>
            <div class="knob-row"><span>−3 dB Bandwidth</span><strong class="mono">${bode && bode.bandwidth_3db_hz ? bode.bandwidth_3db_hz.toFixed(1) + ' Hz' : '—'}</strong></div>
          </div>
          <div class="knob-box" style="justify-content:center">
            <p style="color:var(--ink-2)">Select <strong>AC Bode</strong> in the titlebar and click <strong>▶ Run</strong> to sweep complex frequency transfer functions and view unwrapped phase &amp; magnitude in the Oscilloscope.</p>
          </div>
        </div>
      </div>`;
    return;
  }

  if (kind === 'fft') {
    const fft = sim && sim.fft;
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3><span>FFT Spectrum &amp; Distortion Analyzer (Hann Window)</span><span class="step-badge ok mono">${fft ? `f0 = ${fft.fundamental_hz.toFixed(1)} Hz` : 'Run TRAN first'}</span></h3>
        <canvas id="fft-canvas" class="inst-canvas"></canvas>
        <div class="inst-grid-2">
          <div class="knob-box mono">
            <div class="knob-row"><span>THD</span><strong style="color:var(--emerald-bright)">${fft ? fft.thd_pct.toFixed(2) + ' %' : '—'}</strong></div>
            <div class="knob-row"><span>SFDR</span><strong>${fft ? fft.sfdr_db.toFixed(1) + ' dB' : '—'}</strong></div>
          </div>
          <div class="knob-box mono">
            <div class="knob-row"><span>SNR</span><strong>${fft ? fft.snr_db.toFixed(1) + ' dB' : '—'}</strong></div>
            <div class="knob-row"><span>ENOB</span><strong>${fft ? fft.enob.toFixed(2) + ' bits' : '—'}</strong></div>
          </div>
        </div>
      </div>`;
    if (fft) drawLineCanvas('fft-canvas', fft.freqs_hz, fft.mag_db, '#38BDF8', 'Hz', 'dB');
    return;
  }

  if (kind === 'mc') {
    rootEl.innerHTML = `<div class="inst-card"><h3><span>Running Monte Carlo &amp; Tornado Sensitivity…</span></h3></div>`;
    const bundle = await api.runMonteCarlo(250);
    const y = bundle.mc.yield_summary;
    const rows = bundle.tornado
      .map((b) => `<tr><td class="mono">${escapeHtml(b.reference)}</td><td class="mono">${b.metric_at_low.toFixed(2)}</td><td class="mono">${b.metric_at_high.toFixed(2)}</td><td class="mono" style="color:var(--emerald-bright)">${b.span.toFixed(2)}</td></tr>`)
      .join('');
    rootEl.innerHTML = `
      <div class="inst-grid-2">
        <div class="inst-card">
          <h3><span>Manufacturing Yield &amp; Cpk (250 Runs)</span><span class="step-badge ok mono">Yield ${y.yield_pct.toFixed(1)}%</span></h3>
          <canvas id="mc-canvas" class="inst-canvas"></canvas>
          <div class="knob-box mono">
            <div class="knob-row"><span>Mean / σ</span><strong>${y.mean.toFixed(2)} / ±${y.sigma.toFixed(2)}</strong></div>
            <div class="knob-row"><span>Cp / Cpk</span><strong style="color:var(--emerald-bright)">${y.cp ? y.cp.toFixed(2) : '—'} / ${y.cpk ? y.cpk.toFixed(2) : '—'}</strong></div>
            <div class="knob-row"><span>Top-Leverage BOM Part</span><strong style="color:var(--amber)">${escapeHtml(bundle.mc.top_leverage_part || '—')}</strong></div>
          </div>
        </div>
        <div class="inst-card">
          <h3><span>OAT Tornado Sensitivity Ranking</span></h3>
          <table class="data-table">
            <thead><tr><th>Part</th><th>−Tol</th><th>+Tol</th><th>Total Swing</th></tr></thead>
            <tbody>${rows}</tbody>
          </table>
        </div>
      </div>`;
    drawHistogramCanvas('mc-canvas', bundle.mc.samples, '#00E676');
    return;
  }

  if (kind === 'pvt') {
    const corners = await api.runPvt();
    const rows = corners
      .map((c) => `<tr>
        <td class="mono">${escapeHtml(c.process)}</td>
        <td class="mono">${c.supply_v.toFixed(2)} V</td>
        <td class="mono">${c.temp_c.toFixed(0)} °C</td>
        <td class="mono">${c.metric.toFixed(3)} V</td>
        <td><span class="step-badge ${c.pass ? 'ok' : 'err'}">${c.pass ? 'PASS' : 'FAIL'}${c.is_worst ? ' ★ Worst' : ''}</span></td>
      </tr>`)
      .join('');
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3><span>27-Corner PVT Verification Matrix (Process × Supply × Temp)</span><span class="step-badge ok mono">27 Corners</span></h3>
        <table class="data-table">
          <thead><tr><th>Process</th><th>Supply</th><th>Temp</th><th>Measured</th><th>Status</th></tr></thead>
          <tbody>${rows}</tbody>
        </table>
      </div>`;
    return;
  }

  if (kind === 'soa') {
    const soa = (sim && sim.soa) || [];
    const tj = sim && sim.thermal_tj;
    const rows = soa
      .map((r) => `<tr>
        <td class="mono" style="font-weight:700">${escapeHtml(r.reference)}</td>
        <td class="mono">${r.peak_v.toFixed(2)} V</td>
        <td class="mono">${(r.peak_i * 1000).toFixed(2)} mA</td>
        <td class="mono">${(r.peak_p_w * 1000).toFixed(1)} mW</td>
        <td class="mono">${r.max_stress_pct.toFixed(1)}%</td>
        <td><span class="step-badge ${r.status === 'SAFE' ? 'ok' : r.status === 'OVER-STRESS' ? 'err' : 'warn'}">${escapeHtml(r.status)}</span></td>
      </tr>`)
      .join('');
    rootEl.innerHTML = `
      <div class="inst-grid-2">
        <div class="inst-card">
          <h3><span>Transient SOA Stress Auditor</span><span class="step-badge ok mono">${soa.length} Parts</span></h3>
          <table class="data-table">
            <thead><tr><th>RefDes</th><th>Vpeak</th><th>Ipeak</th><th>Ppeak</th><th>Stress</th><th>Status</th></tr></thead>
            <tbody>${rows || '<tr><td colspan="6" style="color:var(--ink-3)">Run TRAN to compute SOA stress.</td></tr>'}</tbody>
          </table>
        </div>
        <div class="inst-card">
          <h3><span>Electro-Thermal Dynamic Tj(t) (Foster RC)</span><span class="step-badge ${tj && tj.thermal_runaway ? 'err' : 'ok'} mono">${tj ? `Peak ${tj.peak_tj_c.toFixed(1)} °C` : '—'}</span></h3>
          <canvas id="tj-canvas" class="inst-canvas"></canvas>
        </div>
      </div>`;
    if (tj && sim) {
      const xs = tj.tj_c.map((_, idx) => idx);
      drawLineCanvas('tj-canvas', xs, tj.tj_c, '#FB923C', 'step', '°C');
    }
    return;
  }

  if (kind === 'bh') {
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3><span>Chan Nonlinear Magnetic Core B–H Hysteresis Loop</span><span id="bh-loss-badge" class="step-badge ok mono">—</span></h3>
        <div class="knob-box">
          <div class="knob-row"><span>Core Air Gap (lg)</span><strong id="bh-gap-val" class="mono">0.20 mm</strong></div>
          <input id="bh-gap-slider" class="knob-slider" type="range" min="0" max="200" value="20" />
        </div>
        <canvas id="bh-canvas" class="inst-canvas" style="height:280px"></canvas>
      </div>`;
    const updateBh = async () => {
      const gapMm = Number(document.getElementById('bh-gap-slider').value) / 100;
      document.getElementById('bh-gap-val').textContent = `${gapMm.toFixed(2)} mm`;
      const loop = await api.computeBhLoop(260, gapMm);
      document.getElementById('bh-loss-badge').textContent = `P_core = ${loop.core_loss_w.toFixed(3)} W @ 100 kHz`;
      drawXYCanvas('bh-canvas', loop.h_a_per_m, loop.b_tesla, '#2CF296', 'H (A/m)', 'B (T)');
    };
    document.getElementById('bh-gap-slider').addEventListener('input', updateBh);
    await updateBh();
    return;
  }

  if (kind === 'deck') {
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3><span>Sanitized SPICE Netlist Deck (NFR-SEC-01 Verified)</span><span class="step-badge ok mono">Read-Only Preview</span></h3>
        <pre class="mono" style="background:var(--p0-canvas);border:1px solid var(--seam);border-radius:6px;padding:12px;overflow:auto;color:var(--ink-2);font-size:11.5px;line-height:1.5">${escapeHtml((sim && sim.spice_deck) || '* Run simulation to view generated SPICE deck')}</pre>
      </div>`;
    return;
  }

  if (kind === 'notes') {
    const saved = localStorage.getItem('probio-notes-md') || `# Lab Notebook — ${state.projectTitle}\n\n- Design goal: verify switching edges, peak ripple, and SOA margin.\n- Live metric snapshot: \`{{vout.max}}\`\n`;
    rootEl.innerHTML = `
      <div class="inst-card" style="flex:1">
        <h3><span>Living Lab Notebook (probio-notes.md)</span><span class="step-badge ok mono">Auto-Saved</span></h3>
        <textarea id="notes-editor" class="mono" style="flex:1;min-height:280px;background:var(--p0-canvas);color:var(--ink-1);border:1px solid var(--seam-strong);border-radius:6px;padding:12px;font-size:12px;resize:vertical">${escapeHtml(saved)}</textarea>
      </div>`;
    document.getElementById('notes-editor').addEventListener('input', (e) => {
      localStorage.setItem('probio-notes-md', e.target.value);
    });
  }
}

function drawLineCanvas(id, xs, ys, color, xUnit, yUnit) {
  const cv = document.getElementById(id);
  if (!cv || !xs.length || !ys.length) return;
  const rect = cv.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  cv.width = Math.max(200, Math.round(rect.width * dpr));
  cv.height = Math.max(120, Math.round(rect.height * dpr));
  const ctx = cv.getContext('2d');
  const w = rect.width || 400, h = rect.height || 200;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.fillStyle = '#070908';
  ctx.fillRect(0, 0, w, h);

  const pad = { l: 46, r: 14, t: 14, b: 24 };
  const pw = w - pad.l - pad.r, ph = h - pad.t - pad.b;
  const xMin = xs[0], xMax = xs[xs.length - 1] || xMin + 1;
  let yMin = Math.min(...ys), yMax = Math.max(...ys);
  if (Math.abs(yMax - yMin) < 1e-6) { yMin -= 1; yMax += 1; }

  ctx.strokeStyle = '#1B2520';
  ctx.strokeRect(pad.l, pad.t, pw, ph);
  ctx.strokeStyle = color;
  ctx.lineWidth = 1.8;
  ctx.beginPath();
  for (let i = 0; i < ys.length; i++) {
    const px = pad.l + ((xs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
    const py = pad.t + ph - ((ys[i] - yMin) / (yMax - yMin)) * ph;
    if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
  }
  ctx.stroke();

  ctx.fillStyle = '#7A8B82';
  ctx.font = '10px "SF Mono", monospace';
  ctx.fillText(`${yMax.toFixed(1)} ${yUnit}`, 4, pad.t + 8);
  ctx.fillText(`${yMin.toFixed(1)} ${yUnit}`, 4, pad.t + ph);
  ctx.fillText(`${xMax.toFixed(0)} ${xUnit}`, w - 58, h - 6);
}

function drawHistogramCanvas(id, samples, color) {
  const cv = document.getElementById(id);
  if (!cv || !samples.length) return;
  const rect = cv.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  cv.width = Math.max(200, Math.round(rect.width * dpr));
  cv.height = Math.max(120, Math.round(rect.height * dpr));
  const ctx = cv.getContext('2d');
  const w = rect.width || 400, h = rect.height || 200;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.fillStyle = '#070908';
  ctx.fillRect(0, 0, w, h);

  const bins = 22;
  const lo = Math.min(...samples), hi = Math.max(...samples);
  const counts = new Array(bins).fill(0);
  for (const s of samples) {
    const idx = Math.min(bins - 1, Math.floor(((s - lo) / Math.max(1e-12, hi - lo)) * bins));
    counts[idx]++;
  }
  const maxC = Math.max(...counts, 1);
  const pad = 22;
  const bw = (w - pad * 2) / bins;
  ctx.fillStyle = color;
  for (let i = 0; i < bins; i++) {
    const bh = (counts[i] / maxC) * (h - pad * 2);
    ctx.fillRect(pad + i * bw + 1, h - pad - bh, Math.max(2, bw - 3), bh);
  }
}

function drawXYCanvas(id, xs, ys, color, xLabel, yLabel) {
  const cv = document.getElementById(id);
  if (!cv || !xs.length) return;
  const rect = cv.getBoundingClientRect();
  const dpr = window.devicePixelRatio || 1;
  cv.width = Math.max(200, Math.round(rect.width * dpr));
  cv.height = Math.max(120, Math.round(rect.height * dpr));
  const ctx = cv.getContext('2d');
  const w = rect.width || 400, h = rect.height || 240;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.fillStyle = '#070908';
  ctx.fillRect(0, 0, w, h);

  const pad = 34;
  const pw = w - pad * 2, ph = h - pad * 2;
  const xMin = Math.min(...xs), xMax = Math.max(...xs);
  const yMin = Math.min(...ys), yMax = Math.max(...ys);

  // Origin axes
  ctx.strokeStyle = '#24322B';
  ctx.beginPath();
  ctx.moveTo(pad, pad + ph * 0.5);
  ctx.lineTo(pad + pw, pad + ph * 0.5);
  ctx.moveTo(pad + pw * 0.5, pad);
  ctx.lineTo(pad + pw * 0.5, pad + ph);
  ctx.stroke();

  // Hysteresis loop
  ctx.strokeStyle = color;
  ctx.lineWidth = 2.2;
  ctx.beginPath();
  for (let i = 0; i <= xs.length; i++) {
    const k = i % xs.length;
    const px = pad + ((xs[k] - xMin) / Math.max(1e-9, xMax - xMin)) * pw;
    const py = pad + ph - ((ys[k] - yMin) / Math.max(1e-9, yMax - yMin)) * ph;
    if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
  }
  ctx.stroke();

  ctx.fillStyle = '#7A8B82';
  ctx.font = '10px "SF Mono", monospace';
  ctx.fillText(yLabel, pad + pw * 0.5 + 6, pad + 10);
  ctx.fillText(xLabel, pad + pw - 42, pad + ph * 0.5 - 6);
}
