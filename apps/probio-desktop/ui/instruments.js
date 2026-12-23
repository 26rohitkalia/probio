/**
 * Flagship Real-SPICE Instrument Views (`SRS §3.8`):
 * Every analytical instrument runs REAL `libngspice` decks via `probio-sim-worker`,
 * streaming live `sim-progress` events and rendering crisp Canvas2D visualizations:
 *   - Bode / AC Analyzer (dual Mag + Phase plots from real `.ac` sweep)
 *   - FFT Spectrum & THD (Hann window spectrum + harmonic -dBc markers)
 *   - Monte Carlo & OAT Tornado (real SPICE trials + 24 overlaid spaghetti curves + Histogram + Cpk)
 *   - 27-Corner PVT Matrix (real SPICE `.temp` × supply × process corners)
 *   - Automated FMEA Sweep (real SPICE OPEN/SHORT faults + 1-click `[Inject Fault]`)
 *   - MOSFET Curve Tracer (real nested `.dc Vds` family across 6 `Vgs` steps)
 *   - E24 Goal-Seek Optimizer (real SPICE-in-the-loop convergence + 1-click `[Apply E24]`)
 *   - SOA Stress & Electro-Thermal Dynamic Tj(t) (real pin-to-pin SPICE V/I/W)
 *   - Magnetic B–H Loop, SPICE Netlist Deck, and Lab Notebook
 */

import { JEWEL_PALETTE } from './scope_canvas.js';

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

  // 1. REAL SPICE AC BODE ANALYZER
  if (kind === 'bode') {
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>Bode / AC Small-Signal Analyzer (Real libngspice .ac)</span>
          <div style="display:flex;gap:6px;align-items:center">
            <span id="bode-meta" class="step-badge ok mono">Ready</span>
            <button id="btn-run-bode" class="btn-run" style="height:24px">▶ Run .ac Sweep</button>
          </div>
        </h3>
        <div class="inst-grid-2">
          <div class="knob-box mono">
            <div class="knob-row"><span>−3 dB Bandwidth</span><strong id="bode-bw" style="color:var(--emerald-bright)">—</strong></div>
            <div class="knob-row"><span>Unity-Gain Crossover</span><strong id="bode-ugf">—</strong></div>
          </div>
          <div class="knob-box mono">
            <div class="knob-row"><span>Phase Margin</span><strong id="bode-pm" style="color:var(--emerald-bright)">—</strong></div>
            <div class="knob-row"><span>Gain Margin</span><strong id="bode-gm">—</strong></div>
          </div>
        </div>
        <div class="inst-grid-2">
          <div>
            <div style="font-size:10.5px;color:var(--ink-3);margin-bottom:4px">Magnitude |H(jω)| (dB vs log Hz)</div>
            <canvas id="bode-mag-cv" class="inst-canvas"></canvas>
          </div>
          <div>
            <div style="font-size:10.5px;color:var(--ink-3);margin-bottom:4px">Unwrapped Phase ∠H(jω) (deg vs log Hz)</div>
            <canvas id="bode-phase-cv" class="inst-canvas"></canvas>
          </div>
        </div>
      </div>`;

    const execBode = async () => {
      const btn = document.getElementById('btn-run-bode');
      btn.disabled = true;
      btn.textContent = 'Solving .ac…';
      try {
        const res = await api.runBodeSpice(10.0, 1e6);
        document.getElementById('bode-meta').textContent = `V(${res.trace_name}) · ${res.freqs_hz.length} pts · ${res.elapsed_ms.toFixed(0)} ms`;
        document.getElementById('bode-bw').textContent = res.stability.cutoff_minus_3db_hz ? `${res.stability.cutoff_minus_3db_hz.toFixed(1)} Hz` : '—';
        document.getElementById('bode-ugf').textContent = res.stability.gain_crossover_hz ? `${res.stability.gain_crossover_hz.toFixed(1)} Hz` : '—';
        document.getElementById('bode-pm').textContent = res.stability.phase_margin_deg != null ? `${res.stability.phase_margin_deg.toFixed(1)}°` : '—';
        document.getElementById('bode-gm').textContent = res.stability.gain_margin_db != null ? `${res.stability.gain_margin_db.toFixed(1)} dB` : '—';
        const logF = res.freqs_hz.map((f) => Math.log10(Math.max(1e-3, f)));
        drawLineCanvas('bode-mag-cv', logF, res.mag_db, '#38BDF8', 'log Hz', 'dB');
        drawLineCanvas('bode-phase-cv', logF, res.phase_deg, '#A78BFA', 'log Hz', '°');
      } catch (err) {
        document.getElementById('bode-meta').textContent = `Error: ${err}`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Run .ac Sweep';
      }
    };
    document.getElementById('btn-run-bode').addEventListener('click', execBode);
    await execBode();
    return;
  }

  // 2. REAL SPICE HIGH-RES FFT SPECTRUM & DISTORTION
  if (kind === 'fft') {
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>FFT Spectrum &amp; Distortion Analyzer (Real libngspice .tran + 2048-pt FFT)</span>
          <div style="display:flex;gap:6px;align-items:center">
            <select id="fft-win-sel" class="pill-select" style="height:24px">
              <option value="hann" selected>Hann Window</option>
              <option value="blackman">Blackman-Harris</option>
              <option value="flattop">Flat-Top</option>
              <option value="rect">Rectangular</option>
            </select>
            <button id="btn-run-fft" class="btn-run" style="height:24px">▶ Run FFT in SPICE</button>
          </div>
        </h3>
        <canvas id="fft-canvas" class="inst-canvas" style="height:240px"></canvas>
        <div id="fft-metrics"></div>
      </div>`;
    const execFft = async () => {
      const btn = document.getElementById('btn-run-fft');
      const win = document.getElementById('fft-win-sel').value;
      btn.disabled = true;
      btn.textContent = 'Running fine .tran…';
      try {
        const res = await api.runFftSpice(win);
        const f = res.fft;
        const harms = f.harmonics_dbc || [];
        document.getElementById('fft-metrics').innerHTML = `
          <div class="inst-grid-2">
            <div class="knob-box mono">
              <div class="knob-row"><span>Fundamental f0</span><strong>${f.fundamental_hz.toFixed(1)} Hz</strong></div>
              <div class="knob-row"><span>THD</span><strong style="color:var(--emerald-bright)">${f.thd_pct.toFixed(2)} %</strong></div>
              <div class="knob-row"><span>SFDR</span><strong>${f.sfdr_db.toFixed(1)} dB</strong></div>
            </div>
            <div class="knob-box mono">
              <div class="knob-row"><span>SNR</span><strong>${f.snr_db.toFixed(1)} dB</strong></div>
              <div class="knob-row"><span>ENOB</span><strong>${f.enob.toFixed(2)} bits</strong></div>
              <div class="knob-row"><span>libngspice Runtime</span><span>${res.elapsed_ms.toFixed(0)} ms · V(${escapeHtml(res.trace_name)})</span></div>
            </div>
          </div>
          ${harms.length ? `<div class="knob-box mono" style="margin-top:8px;font-size:11px"><div style="color:var(--ink-3);margin-bottom:4px">Harmonic Spurs (dBc)</div><div style="display:flex;gap:14px;flex-wrap:wrap">${harms.map(([ord, hz, dbc]) => `<span>H${ord} (${hz.toFixed(0)} Hz): <strong style="color:var(--amber)">${dbc.toFixed(1)} dBc</strong></span>`).join('')}</div></div>` : ''}`;
        drawLineCanvas('fft-canvas', f.freqs_hz, f.mag_db, '#38BDF8', 'Hz', 'dB');
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Run FFT in SPICE';
      }
    };
    document.getElementById('btn-run-fft').addEventListener('click', execFft);
    document.getElementById('fft-win-sel').addEventListener('change', execFft);
    await execFft();
    return;
  }

  // 2b. REAL SPICE PDN TARGET IMPEDANCE Z(f) (100 Hz – 100 MHz 1A AC Injection)
  if (kind === 'pdn') {
    const nets = (state.schematic ? state.schematic.nets : []).filter((n) => !n.is_ground && !n.name.startsWith('Net_'));
    const netOpts = nets.map((n) => `<option value="${escapeHtml(n.name)}" ${n.name === 'vout' ? 'selected' : ''}>${escapeHtml(n.name)}</option>`).join('');
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>PDN Target Impedance Z(f) (Real libngspice 1 A AC Injection · 100 Hz – 100 MHz)</span>
          <div style="display:flex;gap:6px;align-items:center">
            <select id="pdn-rail-sel" class="pill-select" style="height:24px">${netOpts || '<option value="vout">vout</option>'}</select>
            <button id="btn-run-pdn" class="btn-run" style="height:24px">▶ Sweep Z(f)</button>
          </div>
        </h3>
        <canvas id="pdn-canvas" class="inst-canvas" style="height:260px"></canvas>
        <div id="pdn-metrics"></div>
      </div>`;
    const execPdn = async () => {
      const btn = document.getElementById('btn-run-pdn');
      const rail = document.getElementById('pdn-rail-sel').value;
      btn.disabled = true;
      btn.textContent = 'Sweeping Z(f)…';
      try {
        const res = await api.runPdnSpice(rail, 50.0);
        const logF = res.freqs_hz.map((f) => Math.log10(Math.max(1, f)));
        drawLineCanvas('pdn-canvas', logF, res.z_mag_ohm, '#2DD4BF', 'log Hz', 'Ω');
        document.getElementById('pdn-metrics').innerHTML = `
          <div class="knob-box mono">
            <div class="knob-row"><span>Rail Probed (1 A AC)</span><strong>${escapeHtml(res.rail_net)}</strong></div>
            <div class="knob-row"><span>Peak Impedance |Z_max|</span><strong style="color:var(--emerald-bright)">${res.peak_z_ohm.toFixed(2)} Ω @ ${res.peak_freq_hz.toFixed(0)} Hz</strong></div>
            <div class="knob-row"><span>libngspice Runtime</span><span>${res.elapsed_ms.toFixed(0)} ms (${res.freqs_hz.length} freq pts)</span></div>
          </div>`;
      } catch (err) {
        document.getElementById('pdn-metrics').innerHTML = `<div style="color:var(--crimson)">${escapeHtml(err)}</div>`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Sweep Z(f)';
      }
    };
    document.getElementById('btn-run-pdn').addEventListener('click', execPdn);
    document.getElementById('pdn-rail-sel').addEventListener('change', execPdn);
    await execPdn();
    return;
  }

  // 3. REAL SPICE MONTE CARLO & OAT TORNADO SENSITIVITY
  if (kind === 'mc') {
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>Monte Carlo &amp; Tornado Sensitivity (Real libngspice Trials)</span>
          <div style="display:flex;gap:6px;align-items:center">
            <select id="mc-runs-sel" class="pill-select" style="height:24px">
              <option value="20">20 SPICE Runs</option>
              <option value="35" selected>35 SPICE Runs</option>
              <option value="60">60 SPICE Runs</option>
            </select>
            <button id="btn-run-mc" class="btn-run" style="height:24px">▶ Run SPICE MC</button>
          </div>
        </h3>
        <div id="mc-results-host"><div style="color:var(--ink-3);padding:12px">Click <strong>▶ Run SPICE MC</strong> (or wait for initial sweep…) to run randomized component tolerances directly in libngspice.</div></div>
      </div>`;

    const execMc = async () => {
      const btn = document.getElementById('btn-run-mc');
      const runs = Number(document.getElementById('mc-runs-sel').value);
      btn.disabled = true;
      btn.textContent = `Running ${runs} SPICE trials…`;
      try {
        const b = await api.runMonteCarlo(runs);
        const y = b.mc.yield_summary;
        const rows = b.tornado
          .map((t) => `<tr><td class="mono" style="font-weight:700">${escapeHtml(t.reference)}</td><td class="mono">${t.metric_at_low.toFixed(3)} V</td><td class="mono">${t.metric_at_high.toFixed(3)} V</td><td class="mono" style="color:var(--emerald-bright)">${(t.span * 1000).toFixed(1)} mV</td></tr>`)
          .join('');
        document.getElementById('mc-results-host').innerHTML = `
          <div class="inst-grid-2">
            <div class="inst-card">
              <h3><span>Overlaid SPICE Waveforms (${b.spaghetti_runs.length} Real Runs)</span><span class="step-badge ok mono">${b.elapsed_ms.toFixed(0)} ms</span></h3>
              <canvas id="mc-spaghetti-cv" class="inst-canvas"></canvas>
            </div>
            <div class="inst-card">
              <h3><span>${escapeHtml(b.metric_label)} Histogram</span><span class="step-badge ok mono">Yield ${y.yield_pct.toFixed(1)}%</span></h3>
              <canvas id="mc-hist-cv" class="inst-canvas"></canvas>
            </div>
          </div>
          <div class="inst-grid-2" style="margin-top:10px">
            <div class="knob-box mono">
              <div class="knob-row"><span>Mean / σ</span><strong>${y.mean.toFixed(3)} V / ±${(y.sigma * 1000).toFixed(1)} mV</strong></div>
              <div class="knob-row"><span>Cp / Cpk (±10% Spec)</span><strong style="color:var(--emerald-bright)">${y.cp ? y.cp.toFixed(2) : '—'} / ${y.cpk ? y.cpk.toFixed(2) : '—'}</strong></div>
              <div class="knob-row"><span>Top-Leverage BOM Part</span><strong style="color:var(--amber)">${escapeHtml(b.mc.top_leverage_part || '—')}</strong></div>
            </div>
            <div class="knob-box">
              <table class="data-table">
                <thead><tr><th>Part</th><th>−Tol</th><th>+Tol</th><th>Swing</th></tr></thead>
                <tbody>${rows}</tbody>
              </table>
            </div>
          </div>`;
        drawSpaghettiCanvas('mc-spaghetti-cv', b.spaghetti_x, b.spaghetti_runs, '#2CF296');
        drawHistogramCanvas('mc-hist-cv', b.mc.samples, '#00E676');
      } catch (err) {
        document.getElementById('mc-results-host').innerHTML = `<div style="color:var(--crimson)">SPICE MC failed: ${escapeHtml(err)}</div>`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Run SPICE MC';
      }
    };
    document.getElementById('btn-run-mc').addEventListener('click', execMc);
    await execMc();
    return;
  }

  // 4. REAL SPICE 27-CORNER PVT MATRIX
  if (kind === 'pvt') {
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>27-Corner PVT Verification Matrix (Real libngspice .temp × Supply × Process)</span>
          <button id="btn-run-pvt" class="btn-run" style="height:24px">▶ Run 27 SPICE Corners</button>
        </h3>
        <div id="pvt-host"><div style="color:var(--ink-3)">Running 27 real SPICE corners…</div></div>
      </div>`;
    const execPvt = async () => {
      const btn = document.getElementById('btn-run-pvt');
      btn.disabled = true;
      btn.textContent = 'Solving 27 corners…';
      try {
        const res = await api.runPvt();
        const rows = res.corners
          .map((c) => `<tr>
            <td class="mono" style="font-weight:700">${escapeHtml(c.process)}</td>
            <td class="mono">${c.supply_v.toFixed(0)}% Vdd</td>
            <td class="mono">${c.temp_c.toFixed(0)} °C</td>
            <td class="mono">${c.metric.toFixed(3)} V</td>
            <td><span class="step-badge ${c.pass ? 'ok' : 'err'}">${c.pass ? 'PASS' : 'FAIL'}${c.is_worst ? ' ★ Worst' : ''}</span></td>
          </tr>`)
          .join('');
        document.getElementById('pvt-host').innerHTML = `
          <div style="font-size:11px;color:var(--ink-2);margin-bottom:6px">Measured <strong>V(${escapeHtml(res.target_trace)}) RMS</strong> across 27 real libngspice runs in <strong class="mono">${res.elapsed_ms.toFixed(0)} ms</strong>.</div>
          <table class="data-table">
            <thead><tr><th>Process</th><th>Supply</th><th>Temp (.temp)</th><th>SPICE RMS</th><th>Status (±15%)</th></tr></thead>
            <tbody>${rows}</tbody>
          </table>`;
      } catch (err) {
        document.getElementById('pvt-host').innerHTML = `<div style="color:var(--crimson)">${escapeHtml(err)}</div>`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Run 27 SPICE Corners';
      }
    };
    document.getElementById('btn-run-pvt').addEventListener('click', execPvt);
    await execPvt();
    return;
  }

  // 5. REAL SPICE MULTI-DEVICE CURVE TRACER (MOSFET, BJT, DIODE, ZENER, LED)
  if (kind === 'curve') {
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>Multi-Device Curve Tracer (Real libngspice .dc Sweep)</span>
          <div style="display:flex;gap:6px;align-items:center">
            <select id="ct-model-sel" class="pill-select" style="height:24px">
              <optgroup label="MOSFETs (Id vs Vds)">
                <option value="2N7002">2N7002 (60V Logic NMOS)</option>
                <option value="BSS138">BSS138 (50V Low-Vth NMOS)</option>
                <option value="IRF540N">IRF540N (100V Power NMOS)</option>
                <option value="IRLML2502">IRLML2502 (20V Ultra-Low Vth)</option>
              </optgroup>
              <optgroup label="BJTs (Ic vs Vce)">
                <option value="2N2222">2N2222 (40V NPN)</option>
                <option value="2N3904">2N3904 (40V NPN)</option>
                <option value="2N3906">2N3906 (40V PNP)</option>
              </optgroup>
              <optgroup label="Diodes / Zener / LED (I-V)">
                <option value="1N4148">1N4148 (Switching Diode)</option>
                <option value="1N5819">1N5819 (40V Schottky)</option>
                <option value="BZX84C5V1">BZX84C5V1 (5.1V Zener Breakdown)</option>
                <option value="LED_GREEN">LED_GREEN (Emerald LED)</option>
              </optgroup>
            </select>
            <button id="btn-run-ct" class="btn-run" style="height:24px">▶ Trace in SPICE</button>
          </div>
        </h3>
        <canvas id="ct-canvas" class="inst-canvas" style="height:300px"></canvas>
        <div id="ct-legend" class="mono" style="display:flex;gap:12px;flex-wrap:wrap;font-size:11px"></div>
      </div>`;

    const execCt = async () => {
      const btn = document.getElementById('btn-run-ct');
      const model = document.getElementById('ct-model-sel').value;
      btn.disabled = true;
      btn.textContent = 'Sweeping .dc…';
      try {
        const res = await api.runCurveTracer(model);
        drawMultiCurveCanvas(
          'ct-canvas',
          res.curves.map((c, idx) => ({
            xs: c.x_v,
            ys: c.y_ma,
            color: JEWEL_PALETTE[idx % JEWEL_PALETTE.length],
            label: c.step_label,
          })),
          res.x_label,
          res.y_label
        );
        document.getElementById('ct-legend').innerHTML = res.curves
          .map((c, idx) => `<span style="display:inline-flex;align-items:center;gap:5px"><span class="swatch" style="background:${JEWEL_PALETTE[idx % JEWEL_PALETTE.length]}"></span>${escapeHtml(c.step_label)}</span>`)
          .join('') + `<span style="color:var(--ink-3);margin-left:auto">${escapeHtml(res.device_kind)} · ${res.elapsed_ms.toFixed(0)} ms in libngspice</span>`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Trace in SPICE';
      }
    };
    document.getElementById('btn-run-ct').addEventListener('click', execCt);
    document.getElementById('ct-model-sel').addEventListener('change', execCt);
    await execCt();
    return;
  }

  // 6. REAL SPICE AUTOMATED FMEA FAULT SWEEP
  if (kind === 'fmea') {
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>Automated FMEA — OPEN / SHORT Fault Sweep (Real libngspice)</span>
          <button id="btn-run-fmea" class="btn-run" style="height:24px">▶ Run FMEA Sweep</button>
        </h3>
        <div id="fmea-host"><div style="color:var(--ink-3)">Sweeping OPEN and SHORT faults across all circuit components…</div></div>
      </div>`;
    const execFmea = async () => {
      const btn = document.getElementById('btn-run-fmea');
      btn.disabled = true;
      btn.textContent = 'Injecting faults…';
      try {
        const res = await api.runFmea();
        const rows = res.rows
          .map((r) => `<tr>
            <td class="mono" style="font-weight:700">${escapeHtml(r.reference)}</td>
            <td><span class="step-badge ${r.fault === 'OPEN' ? 'warn' : 'err'}">${escapeHtml(r.fault)}</span></td>
            <td class="mono">${r.nominal_metric.toFixed(2)} V</td>
            <td class="mono">${r.faulted_metric.toFixed(2)} V</td>
            <td class="mono" style="color:${r.delta_pct >= 50 ? 'var(--crimson)' : 'var(--amber)'}">${r.delta_pct.toFixed(1)}%</td>
            <td><span class="step-badge ${r.severity === 'CRITICAL' ? 'err' : r.severity === 'MAJOR' ? 'warn' : 'ok'}">${escapeHtml(r.severity)}</span></td>
            <td><button class="btn-ghost" style="height:20px;font-size:10px" data-inject-cid="${r.component_id}" data-inject-mode="${escapeHtml(r.fault)}">Inject Live</button></td>
          </tr>`)
          .join('');
        document.getElementById('fmea-host').innerHTML = `
          <div style="font-size:11px;color:var(--ink-2);margin-bottom:6px">Evaluated <strong>${res.rows.length} real SPICE fault scenarios</strong> on <strong>V(${escapeHtml(res.target_trace)}) Vpp</strong> in <strong class="mono">${res.elapsed_ms.toFixed(0)} ms</strong>.</div>
          <table class="data-table">
            <thead><tr><th>Part</th><th>Fault</th><th>Nominal</th><th>Faulted</th><th>Δ Deviation</th><th>Severity</th><th>Action</th></tr></thead>
            <tbody>${rows}</tbody>
          </table>`;
        document.querySelectorAll('[data-inject-cid]').forEach((b) => {
          b.addEventListener('click', () => {
            api.injectFaultAndView(Number(b.dataset.injectCid), b.dataset.injectMode);
          });
        });
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Run FMEA Sweep';
      }
    };
    document.getElementById('btn-run-fmea').addEventListener('click', execFmea);
    await execFmea();
    return;
  }

  // 7. REAL SPICE E24 GOAL-SEEK OPTIMIZER
  if (kind === 'opt') {
    const passives = (state.schematic ? state.schematic.components : []).filter(
      (c) => c.reference.startsWith('R') || c.reference.startsWith('C') || c.reference.startsWith('L')
    );
    const optsHtml = passives
      .map((c) => `<option value="${escapeHtml(c.reference)}">${escapeHtml(c.reference)} (now ${escapeHtml(c.value)})</option>`)
      .join('');
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>E24 Goal-Seek Optimizer (Real libngspice in the Loop)</span>
          <button id="btn-run-opt" class="btn-run" style="height:24px">▶ Optimize in SPICE</button>
        </h3>
        <div class="inst-grid-2">
          <div class="field-group">
            <label class="field-label"><span>Tunable Component</span></label>
            <select id="opt-comp-sel" class="pill-select" style="height:28px">${optsHtml}</select>
          </div>
          <div class="field-group">
            <label class="field-label"><span>Target V(out) RMS (Volts)</span></label>
            <input id="opt-target-v" class="eng-input" value="2.80" />
          </div>
        </div>
        <div id="opt-host"><div style="color:var(--ink-3);padding:8px">Choose a component and target voltage, then click <strong>▶ Optimize in SPICE</strong>.</div></div>
      </div>`;

    document.getElementById('btn-run-opt').addEventListener('click', async () => {
      const btn = document.getElementById('btn-run-opt');
      const ref = document.getElementById('opt-comp-sel').value;
      const targetV = parseFloat(document.getElementById('opt-target-v').value) || 2.5;
      btn.disabled = true;
      btn.textContent = 'Optimizing in SPICE…';
      try {
        const res = await api.runGoalSeek(ref, targetV);
        document.getElementById('opt-host').innerHTML = `
          <div class="inst-grid-2">
            <div class="knob-box mono">
              <div class="knob-row"><span>Continuous Optimum</span><strong>${escapeHtml(res.best_formatted)}</strong></div>
              <div class="knob-row"><span>Snapped E24 Value</span><strong style="color:var(--emerald-bright)">${escapeHtml(res.snapped_formatted)}</strong></div>
              <div class="knob-row"><span>Achieved V(${escapeHtml(res.target_trace)}) RMS</span><strong>${res.achieved_v.toFixed(3)} V (err ${(res.error_v * 1000).toFixed(1)} mV)</strong></div>
              <div class="knob-row"><span>SPICE Runtime</span><span>${res.elapsed_ms.toFixed(0)} ms (${res.history.length} iterations)</span></div>
              <button id="btn-apply-e24" class="btn-run" style="margin-top:6px;justify-content:center">Apply E24 (${escapeHtml(res.snapped_formatted)}) to ${escapeHtml(res.reference)}</button>
            </div>
            <canvas id="opt-conv-cv" class="inst-canvas"></canvas>
          </div>`;
        drawLineCanvas(
          'opt-conv-cv',
          res.history.map((_, i) => i),
          res.history.map(([, v]) => v),
          '#2CF296',
          'iter',
          'V'
        );
        document.getElementById('btn-apply-e24').addEventListener('click', () => {
          api.applyOptimizedValue(res.reference, res.snapped_formatted);
        });
      } catch (err) {
        document.getElementById('opt-host').innerHTML = `<div style="color:var(--crimson)">${escapeHtml(err)}</div>`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Optimize in SPICE';
      }
    });
    return;
  }

  // 8. REAL SPICE KIRCHHOFF SOA STRESS & FOSTER RC ELECTRO-THERMAL Tj(t) IN libngspice
  if (kind === 'soa') {
    const soa = (sim && sim.soa) || [];
    const compOpts = soa.map((r) => `<option value="${escapeHtml(r.reference)}">${escapeHtml(r.reference)} (${(r.peak_p_w * 1000).toFixed(1)} mW)</option>`).join('');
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
          <h3><span>Transient SOA Stress Auditor (Real libngspice V_AM#branch)</span><span class="step-badge ok mono">${soa.length} Parts</span></h3>
          <table class="data-table">
            <thead><tr><th>RefDes</th><th>Vpeak</th><th>Ipeak</th><th>Ppeak</th><th>Stress</th><th>Status</th></tr></thead>
            <tbody>${rows || '<tr><td colspan="6" style="color:var(--ink-3)">Run TRAN to compute real SPICE SOA stress.</td></tr>'}</tbody>
          </table>
        </div>
        <div class="inst-card">
          <h3>
            <span>Electro-Thermal Tj(t) (Real libngspice Foster RC)</span>
            <span id="tj-peak-badge" class="step-badge ok mono">—</span>
          </h3>
          <div style="display:flex;gap:6px;flex-wrap:wrap">
            <select id="tj-comp-sel" class="pill-select" style="height:24px;flex:1">${compOpts || '<option value="R2">R2</option>'}</select>
            <select id="tj-pkg-sel" class="pill-select" style="height:24px"><option value="SOT-23">SOT-23</option><option value="TO-220">TO-220</option></select>
            <select id="tj-amb-sel" class="pill-select" style="height:24px"><option value="25">25 °C</option><option value="55">55 °C</option><option value="85">85 °C</option></select>
            <button id="btn-run-tj" class="btn-run" style="height:24px">▶ Solve Tj(t)</button>
          </div>
          <canvas id="tj-canvas" class="inst-canvas"></canvas>
        </div>
      </div>`;

    const execTj = async () => {
      const btn = document.getElementById('btn-run-tj');
      const ref = document.getElementById('tj-comp-sel').value;
      const pkg = document.getElementById('tj-pkg-sel').value;
      const amb = parseFloat(document.getElementById('tj-amb-sel').value) || 25;
      btn.disabled = true;
      btn.textContent = 'Solving…';
      try {
        const res = await api.runElectroThermal(ref, pkg, amb);
        const badge = document.getElementById('tj-peak-badge');
        badge.textContent = `Peak ${res.trajectory.peak_tj_c.toFixed(2)} °C (${res.elapsed_ms.toFixed(0)} ms SPICE)`;
        badge.className = `step-badge ${res.trajectory.thermal_runaway ? 'err' : 'ok'} mono`;
        drawLineCanvas('tj-canvas', res.time_s.map((t) => t * 1000), res.trajectory.tj_c, '#FB923C', 'ms', '°C');
      } catch (err) {
        document.getElementById('tj-peak-badge').textContent = `Err: ${err}`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Solve Tj(t)';
      }
    };
    document.getElementById('btn-run-tj').addEventListener('click', execTj);
    if (soa.length) await execTj();
    return;
  }

  // 9. REAL SPICE NONLINEAR MAGNETIC CORE B–H LOOP (.tran in libngspice!)
  if (kind === 'bh') {
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3><span>Nonlinear Magnetic Core B–H Hysteresis (Real libngspice .tran)</span><span id="bh-loss-badge" class="step-badge ok mono">—</span></h3>
        <div class="knob-box">
          <div class="knob-row"><span>Core Air Gap (lg)</span><strong id="bh-gap-val" class="mono">0.20 mm</strong></div>
          <input id="bh-gap-slider" class="knob-slider" type="range" min="0" max="200" value="20" />
        </div>
        <canvas id="bh-canvas" class="inst-canvas" style="height:280px"></canvas>
      </div>`;
    let bhBusy = false;
    const updateBh = async () => {
      if (bhBusy) return;
      bhBusy = true;
      try {
        const gapMm = Number(document.getElementById('bh-gap-slider').value) / 100;
        document.getElementById('bh-gap-val').textContent = `${gapMm.toFixed(2)} mm`;
        const res = await api.computeBhLoop(260, gapMm);
        const loop = res.loop_data;
        document.getElementById('bh-loss-badge').textContent = `P_core = ${loop.core_loss_w.toFixed(3)} W @ 100 kHz · ${res.elapsed_ms.toFixed(0)} ms libngspice`;
        drawXYCanvas('bh-canvas', loop.h_a_per_m, loop.b_tesla, '#2CF296', 'H (A/m)', 'B (T)');
      } finally {
        bhBusy = false;
      }
    };
    document.getElementById('bh-gap-slider').addEventListener('change', updateBh);
    await updateBh();
    return;
  }

  if (kind === 'deck') {
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3><span>Sanitized SPICE Netlist Deck (NFR-SEC-01 Verified)</span><span class="step-badge ok mono">Exact Deck Sent to libngspice</span></h3>
        <pre class="mono" style="background:var(--p0-canvas);border:1px solid var(--seam);border-radius:6px;padding:12px;overflow:auto;color:var(--ink-2);font-size:11.5px;line-height:1.5">${escapeHtml((sim && sim.spice_deck) || '* Run simulation to view generated SPICE deck')}</pre>
      </div>`;
    return;
  }

  if (kind === 'notes') {
    const saved = localStorage.getItem('probio-notes-md') || `# Lab Notebook — ${state.projectTitle}\n\n- Design goal: verify switching edges, peak ripple, and SOA margin.\n- Live libngspice metrics: V(vout) max={{vout.max}}, rms={{vout.rms}}, vpp={{vout.vpp}}\n`;
    const interpolate = (txt) => {
      const traces = (state.simSummary && state.simSummary.traces) || [];
      return txt.replace(/\{\{([a-zA-Z0-9_#-]+)\.(max|min|rms|vpp)\}\}/g, (match, net, stat) => {
        const tr = traces.find((t) => t.name.toLowerCase() === net.toLowerCase());
        if (!tr) return match;
        return tr[`${stat}_formatted`] || match;
      });
    };
    rootEl.innerHTML = `
      <div class="inst-card" style="flex:1">
        <h3><span>Living Lab Notebook (probio-notes.md)</span><span class="step-badge ok mono">Live SPICE Interpolation</span></h3>
        <textarea id="notes-editor" class="mono" style="flex:1;min-height:190px;background:var(--p0-canvas);color:var(--ink-1);border:1px solid var(--seam-strong);border-radius:6px;padding:12px;font-size:12px;resize:vertical">${escapeHtml(saved)}</textarea>
        <div style="font-size:10.5px;color:var(--ink-3);margin-top:6px">Live Resolved Preview (from latest libngspice run)</div>
        <pre id="notes-preview" class="mono" style="background:var(--p0-canvas);border:1px solid var(--seam);border-radius:6px;padding:10px;white-space:pre-wrap;color:var(--emerald-bright);font-size:11.5px;margin:0">${escapeHtml(interpolate(saved))}</pre>
      </div>`;
    document.getElementById('notes-editor').addEventListener('input', (e) => {
      localStorage.setItem('probio-notes-md', e.target.value);
      const pv = document.getElementById('notes-preview');
      if (pv) pv.textContent = interpolate(e.target.value);
    });
  }
}

function setupCanvas(id, defaultH = 220) {
  const cv = document.getElementById(id);
  if (!cv) return null;
  const rect = cv.getBoundingClientRect();
  const w = Math.max(240, rect.width || 420);
  const h = Math.max(140, rect.height || defaultH);
  const dpr = window.devicePixelRatio || 1;
  cv.width = Math.round(w * dpr);
  cv.height = Math.round(h * dpr);
  const ctx = cv.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.fillStyle = '#070908';
  ctx.fillRect(0, 0, w, h);
  return { ctx, w, h };
}

function drawLineCanvas(id, xs, ys, color, xUnit, yUnit) {
  if (!xs.length || !ys.length) return;
  const s = setupCanvas(id);
  if (!s) return;
  const { ctx, w, h } = s;
  const pad = { l: 48, r: 14, t: 14, b: 24 };
  const pw = w - pad.l - pad.r, ph = h - pad.t - pad.b;
  const xMin = xs[0], xMax = xs[xs.length - 1] || xMin + 1;
  let yMin = Math.min(...ys), yMax = Math.max(...ys);
  if (Math.abs(yMax - yMin) < 1e-6) { yMin -= 1; yMax += 1; }

  ctx.strokeStyle = '#18211C';
  for (let i = 0; i <= 4; i++) {
    const py = Math.round(pad.t + (i / 4) * ph) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad.l, py); ctx.lineTo(pad.l + pw, py); ctx.stroke();
  }
  ctx.strokeStyle = '#24322B';
  ctx.strokeRect(pad.l + 0.5, pad.t + 0.5, pw, ph);

  ctx.strokeStyle = color;
  ctx.lineWidth = 1.9;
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
  ctx.fillText(`${xMax.toFixed(1)} ${xUnit}`, w - 68, h - 6);
}

function drawSpaghettiCanvas(id, xs, runs, color) {
  if (!xs.length || !runs.length) return;
  const s = setupCanvas(id);
  if (!s) return;
  const { ctx, w, h } = s;
  const pad = { l: 44, r: 12, t: 12, b: 20 };
  const pw = w - pad.l - pad.r, ph = h - pad.t - pad.b;
  const xMin = xs[0], xMax = xs[xs.length - 1] || 1;
  let yMin = Infinity, yMax = -Infinity;
  for (const r of runs) {
    for (const v of r) { if (v < yMin) yMin = v; if (v > yMax) yMax = v; }
  }
  if (!Number.isFinite(yMin) || Math.abs(yMax - yMin) < 1e-6) { yMin = 0; yMax = 5; }

  ctx.strokeStyle = '#24322B';
  ctx.strokeRect(pad.l + 0.5, pad.t + 0.5, pw, ph);

  ctx.strokeStyle = color;
  ctx.lineWidth = 1.1;
  ctx.globalAlpha = 0.35;
  for (const r of runs) {
    ctx.beginPath();
    for (let i = 0; i < r.length; i++) {
      const px = pad.l + ((xs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
      const py = pad.t + ph - ((r[i] - yMin) / (yMax - yMin)) * ph;
      if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
    }
    ctx.stroke();
  }
  ctx.globalAlpha = 1;
  ctx.fillStyle = '#7A8B82';
  ctx.font = '10px "SF Mono", monospace';
  ctx.fillText(`${yMax.toFixed(2)} V`, 4, pad.t + 8);
  ctx.fillText(`${yMin.toFixed(2)} V`, 4, pad.t + ph);
}

function drawMultiCurveCanvas(id, curves, xLabel, yLabel) {
  if (!curves.length) return;
  const s = setupCanvas(id, 300);
  if (!s) return;
  const { ctx, w, h } = s;
  const pad = { l: 58, r: 16, t: 16, b: 28 };
  const pw = w - pad.l - pad.r, ph = h - pad.t - pad.b;
  let xMin = Infinity, xMax = -Infinity, yMin = Infinity, yMax = -Infinity;
  for (const c of curves) {
    for (const v of c.xs) { if (v < xMin) xMin = v; if (v > xMax) xMax = v; }
    for (const v of c.ys) { if (v < yMin) yMin = v; if (v > yMax) yMax = v; }
  }
  if (!Number.isFinite(yMin) || !Number.isFinite(yMax) || Math.abs(yMax - yMin) < 1e-9) {
    yMin = 0; yMax = 10;
  } else if (yMin > 0) {
    yMin = 0;
  }

  ctx.strokeStyle = '#18211C';
  for (let i = 0; i <= 5; i++) {
    const py = Math.round(pad.t + (i / 5) * ph) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad.l, py); ctx.lineTo(pad.l + pw, py); ctx.stroke();
  }
  // Draw explicit zero axes when the sweep spans negative values (e.g., Zener reverse breakdown)
  ctx.strokeStyle = '#2F4238';
  if (xMin < 0 && xMax > 0) {
    const zx = Math.round(pad.l + ((0 - xMin) / (xMax - xMin)) * pw) + 0.5;
    ctx.beginPath(); ctx.moveTo(zx, pad.t); ctx.lineTo(zx, pad.t + ph); ctx.stroke();
  }
  if (yMin < 0 && yMax > 0) {
    const zy = Math.round(pad.t + ph - ((0 - yMin) / (yMax - yMin)) * ph) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad.l, zy); ctx.lineTo(pad.l + pw, zy); ctx.stroke();
  }
  ctx.strokeStyle = '#24322B';
  ctx.strokeRect(pad.l + 0.5, pad.t + 0.5, pw, ph);

  for (const c of curves) {
    ctx.strokeStyle = c.color;
    ctx.lineWidth = 2.0;
    ctx.beginPath();
    for (let i = 0; i < c.ys.length; i++) {
      const px = pad.l + ((c.xs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
      const py = pad.t + ph - ((c.ys[i] - yMin) / Math.max(1e-12, yMax - yMin)) * ph;
      if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
    }
    ctx.stroke();
  }

  ctx.fillStyle = '#7A8B82';
  ctx.font = '10px "SF Mono", monospace';
  ctx.fillText(`${yMax.toFixed(1)} ${yLabel}`, 4, pad.t + 8);
  ctx.fillText(`${yMin.toFixed(1)}`, 4, pad.t + ph);
  ctx.fillText(`${xMin.toFixed(1)}`, pad.l, h - 8);
  ctx.fillText(`${xMax.toFixed(1)} ${xLabel}`, w - 76, h - 8);
}

function drawHistogramCanvas(id, samples, color) {
  if (!samples.length) return;
  const s = setupCanvas(id);
  if (!s) return;
  const { ctx, w, h } = s;
  const bins = 20;
  const lo = Math.min(...samples), hi = Math.max(...samples);
  const counts = new Array(bins).fill(0);
  for (const v of samples) {
    const idx = Math.min(bins - 1, Math.floor(((v - lo) / Math.max(1e-12, hi - lo)) * bins));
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
  ctx.fillStyle = '#7A8B82';
  ctx.font = '10px "SF Mono", monospace';
  ctx.fillText(lo.toFixed(3), pad, h - 6);
  ctx.fillText(hi.toFixed(3), w - pad - 34, h - 6);
}

function drawXYCanvas(id, xs, ys, color, xLabel, yLabel) {
  if (!xs.length) return;
  const s = setupCanvas(id, 280);
  if (!s) return;
  const { ctx, w, h } = s;
  const pad = 34;
  const pw = w - pad * 2, ph = h - pad * 2;
  const xMin = Math.min(...xs), xMax = Math.max(...xs);
  const yMin = Math.min(...ys), yMax = Math.max(...ys);

  ctx.strokeStyle = '#24322B';
  ctx.beginPath();
  ctx.moveTo(pad, pad + ph * 0.5); ctx.lineTo(pad + pw, pad + ph * 0.5);
  ctx.moveTo(pad + pw * 0.5, pad); ctx.lineTo(pad + pw * 0.5, pad + ph);
  ctx.stroke();

  ctx.strokeStyle = color;
  ctx.lineWidth = 2.2;
  ctx.beginPath();
  for (let i = 0; i <= xs.length; i++) {
    const k = i % xs.length;
    const px = pad + ((xs[k] - xMin) / Math.max(1e-9, xMax - xMin)) * pw;
    const py = pad + ph - ((ys[k] - yMin) / (yMax - yMin)) * ph;
    if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
  }
  ctx.stroke();

  ctx.fillStyle = '#7A8B82';
  ctx.font = '10px "SF Mono", monospace';
  ctx.fillText(yLabel, pad + pw * 0.5 + 6, pad + 10);
  ctx.fillText(xLabel, pad + pw - 42, pad + ph * 0.5 - 6);
}
