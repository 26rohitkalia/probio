/**
 * Project-Agnostic Real-SPICE Instrument Views (`SRS §3.8`):
 * Every analytical instrument exposes explicit target net, input net, metric, range, tolerance,
 * and device selectors, and executes 100% real `libngspice` decks via `probio-sim-worker`.
 * Zero hardcoded demo nets, zero hardcoded packages, zero `Math.min(...arr)` stack overflows!
 */

import { isUnnamedNet } from './interaction.js';
import { FONT_MONO, FONT_MONO_STRONG } from './canvas_type.js';
import { JEWEL_PALETTE, formatEngUnit } from './scope_canvas.js';

// Persistent Ghost Baseline (`W`) store for Bode, FFT, and PDN comparison overlays!
const _instBaselines = {
  bode: null,
  fft: null,
  pdn: null,
  showGhost: { bode: true, fft: true, pdn: true },
};

export function escapeHtml(str) {
  return String(str ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&#39;');
}

function getSchematicNets(state) {
  const raw = (state.schematic && state.schematic.nets) || [];
  const named = raw.filter((n) => !n.is_ground && !isUnnamedNet(n.name));
  const unnamed = raw.filter((n) => !n.is_ground && isUnnamedNet(n.name));
  return named.length ? [...named, ...unnamed] : raw.filter((n) => !n.is_ground);
}

function defaultTargetNet(state) {
  const nets = getSchematicNets(state);
  if (!nets.length) return '';
  for (const p of state.probedNets || []) {
    if (nets.some((n) => n.name === p)) return p;
  }
  return nets[0].name;
}

function netSelectOptions(state, selected) {
  const nets = getSchematicNets(state);
  if (!nets.length) return '<option value="">(no nets)</option>';
  return nets
    .map((n) => `<option value="${escapeHtml(n.name)}" ${n.name === selected ? 'selected' : ''}>${escapeHtml(n.name)}</option>`)
    .join('');
}

function metricSelectOptions(selected = 'rms') {
  return [
    ['rms', 'RMS'],
    ['vpp', 'Vpp'],
    ['max', 'Max'],
    ['min', 'Min'],
    ['avg', 'DC / Avg'],
  ]
    .map(([v, l]) => `<option value="${v}" ${v === selected ? 'selected' : ''}>${l}</option>`)
    .join('');
}

export function parseEngNumber(raw, fallback) {
  if (raw == null) return fallback;
  const s = String(raw).trim().replace(/µ|μ/g, 'u');
  if (!s) return fallback;
  const meg = s.match(/^([+-]?[0-9]*\.?[0-9]+(?:[eE][+-]?[0-9]+)?)\s*[mM][eE][gG]/);
  if (meg) return parseFloat(meg[1]) * 1e6;
  const m = s.match(/^([+-]?[0-9]*\.?[0-9]+(?:[eE][+-]?[0-9]+)?)\s*([fFpPnNuUmMkKGgTt]?)/);
  if (!m) return fallback;
  const num = parseFloat(m[1]);
  if (!Number.isFinite(num)) return fallback;
  const pfx = m[2];
  const scale = {
    f: 1e-15, F: 1e-15, p: 1e-12, P: 1e-12, n: 1e-9, N: 1e-9,
    u: 1e-6, U: 1e-6, m: 1e-3, '': 1, k: 1e3, K: 1e3, M: 1e6, g: 1e9, G: 1e9, t: 1e12, T: 1e12,
  }[pfx] ?? 1;
  return num * scale;
}

function arrayMinMax(arr) {
  let min = Infinity;
  let max = -Infinity;
  for (let i = 0; i < arr.length; i++) {
    const v = arr[i];
    if (!Number.isFinite(v)) continue;
    if (v < min) min = v;
    if (v > max) max = v;
  }
  if (!Number.isFinite(min) || !Number.isFinite(max)) return [0, 1];
  return [min, max];
}

export async function renderInstrumentView(kind, rootEl, state, api) {
  const sim = state.simSummary;
  const defNet = defaultTargetNet(state);
  const compCount = (state.schematic && state.schematic.components.length) || 0;

  // 1. REAL SPICE AC BODE ANALYZER — H(jω) = V(out) / V(in) with full frequency & net controls
  if (kind === 'bode') {
    const netOpts = netSelectOptions(state, defNet);
    const inOpts = `<option value="none">Direct V(out) (1V AC src)</option>` + netSelectOptions(state, '');
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>Bode / AC Small-Signal Analyzer (Real libngspice .ac)</span>
          <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap">
            <select id="bode-out-sel" class="pill-select" style="height:var(--ctl-h)" title="Output net">${netOpts}</select>
            <select id="bode-in-sel" class="pill-select" style="height:var(--ctl-h)" title="Reference input net for H(jω)=V(out)/V(in)">${inOpts}</select>
            <input id="bode-f0" class="eng-input mono" style="width:62px;height:var(--ctl-h);padding:0 8px" value="10" title="Start Hz" />
            <input id="bode-f1" class="eng-input mono" style="width:68px;height:var(--ctl-h);padding:0 8px" value="1Meg" title="Stop Hz" />
            <span id="bode-meta" class="step-badge ok mono">Ready</span>
            <button id="btn-bode-pin" class="sc-btn" style="height:var(--ctl-h)" title="Pin current Bode curves as Ghost Baseline">Pin Base</button>
            <button id="btn-bode-ghost" class="sc-btn ${_instBaselines.showGhost.bode ? 'on' : ''}" style="height:var(--ctl-h)" title="Toggle Ghost Baseline Overlay (W)">Ghost</button>
            <button id="btn-run-bode" class="btn-run" style="height:var(--ctl-h)">▶ Run .ac</button>
          </div>
        </h3>
        <div class="inst-grid-2">
          <div class="knob-box mono">
            <div class="knob-row"><span>−3 dB Bandwidth</span><strong id="bode-bw" style="color:var(--accent-text)">—</strong></div>
            <div class="knob-row"><span>Unity-Gain Crossover</span><strong id="bode-ugf">—</strong></div>
          </div>
          <div class="knob-box mono">
            <div class="knob-row"><span>Phase Margin</span><strong id="bode-pm" style="color:var(--accent-text)">—</strong></div>
            <div class="knob-row"><span>Gain Margin</span><strong id="bode-gm">—</strong></div>
          </div>
        </div>
        <div class="inst-grid-2">
          <div>
            <div style="font-size:var(--fs-xs);color:var(--ink-3);margin-bottom:4px">Magnitude |H(jω)| (dB vs Frequency)</div>
            <canvas id="bode-mag-cv" class="inst-canvas"></canvas>
          </div>
          <div>
            <div style="font-size:var(--fs-xs);color:var(--ink-3);margin-bottom:4px">Unwrapped Phase ∠H(jω) (deg vs Frequency)</div>
            <canvas id="bode-phase-cv" class="inst-canvas"></canvas>
          </div>
        </div>
      </div>`;

    const execBode = async () => {
      const btn = document.getElementById('btn-run-bode');
      const outNet = document.getElementById('bode-out-sel').value || null;
      const inNet = document.getElementById('bode-in-sel').value;
      const f0 = parseEngNumber(document.getElementById('bode-f0').value, 10);
      const f1 = parseEngNumber(document.getElementById('bode-f1').value, 1e6);
      btn.disabled = true;
      btn.textContent = 'Solving .ac…';
      try {
        const res = await api.runBodeSpice({
          outputNet: outNet,
          inputNet: inNet === 'none' ? null : inNet,
          fStartHz: f0,
          fStopHz: f1,
        });
        const tfLabel = res.input_ref_name
          ? `V(${res.trace_name})/V(${res.input_ref_name})`
          : `V(${res.trace_name})`;
        document.getElementById('bode-meta').textContent = `${tfLabel} · ${res.freqs_hz.length} pts · ${res.elapsed_ms.toFixed(0)} ms`;
        document.getElementById('bode-bw').textContent = res.stability.cutoff_minus_3db_hz ? formatEngUnit(res.stability.cutoff_minus_3db_hz, 'Hz') : '—';
        document.getElementById('bode-ugf').textContent = res.stability.gain_crossover_hz ? formatEngUnit(res.stability.gain_crossover_hz, 'Hz') : '—';
        document.getElementById('bode-pm').textContent = res.stability.phase_margin_deg != null ? `${res.stability.phase_margin_deg.toFixed(1)}°` : '—';
        document.getElementById('bode-gm').textContent = res.stability.gain_margin_db != null ? `${res.stability.gain_margin_db.toFixed(1)} dB` : '—';
        const logF = res.freqs_hz.map((f) => Math.log10(Math.max(1e-3, f)));
        const drawBode = () => {
          const g = _instBaselines.showGhost.bode ? _instBaselines.bode : null;
          drawLineCanvas('bode-mag-cv', logF, res.mag_db, '#38BDF8', 'Hz', 'dB', {
            xLog10: true,
            ghostXs: g ? g.logF : null,
            ghostYs: g ? g.mag_db : null,
          });
          drawLineCanvas('bode-phase-cv', logF, res.phase_deg, '#A78BFA', 'Hz', '°', {
            xLog10: true,
            ghostXs: g ? g.logF : null,
            ghostYs: g ? g.phase_deg : null,
          });
        };
        drawBode();
        const pinBtn = document.getElementById('btn-bode-pin');
        if (pinBtn) pinBtn.onclick = () => {
          _instBaselines.bode = { logF: [...logF], mag_db: [...res.mag_db], phase_deg: [...res.phase_deg] };
          drawBode();
        };
        const ghostBtn = document.getElementById('btn-bode-ghost');
        if (ghostBtn) ghostBtn.onclick = () => {
          _instBaselines.showGhost.bode = !_instBaselines.showGhost.bode;
          ghostBtn.classList.toggle('on', _instBaselines.showGhost.bode);
          drawBode();
        };
      } catch (err) {
        document.getElementById('bode-meta').textContent = `Error: ${err}`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Run .ac';
      }
    };
    document.getElementById('btn-run-bode').addEventListener('click', execBode);
    await execBode();
    return;
  }

  // 2. REAL SPICE HIGH-RES FFT SPECTRUM & DISTORTION
  if (kind === 'fft') {
    const netOpts = netSelectOptions(state, defNet);
    const defaultStopStr = formatEngUnit(state.stopS || 2e-3, '').replace(/\s+/g, '');
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>FFT Spectrum &amp; Distortion Analyzer (Real libngspice .tran + 2048-pt FFT)</span>
          <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap">
            <select id="fft-net-sel" class="pill-select" style="height:var(--ctl-h)" title="Target net">${netOpts}</select>
            <select id="fft-win-sel" class="pill-select" style="height:var(--ctl-h)">
              <option value="hann" selected>Hann</option>
              <option value="blackman">Blackman-Harris</option>
              <option value="flattop">Flat-Top</option>
              <option value="rect">Rectangular</option>
            </select>
            <input id="fft-stop" class="eng-input mono" style="width:68px;height:var(--ctl-h);padding:0 8px" value="${escapeHtml(defaultStopStr)}" title="Window stop time (s)" />
            <button id="btn-fft-pin" class="sc-btn" style="height:var(--ctl-h)" title="Pin current FFT spectrum as Ghost Baseline">Pin Base</button>
            <button id="btn-fft-ghost" class="sc-btn ${_instBaselines.showGhost.fft ? 'on' : ''}" style="height:var(--ctl-h)" title="Toggle Ghost Baseline Overlay (W)">Ghost</button>
            <button id="btn-run-fft" class="btn-run" style="height:var(--ctl-h)">▶ Run FFT</button>
          </div>
        </h3>
        <canvas id="fft-canvas" class="inst-canvas" style="height:240px"></canvas>
        <div id="fft-metrics"></div>
      </div>`;
    const execFft = async () => {
      const btn = document.getElementById('btn-run-fft');
      const win = document.getElementById('fft-win-sel').value;
      const targetNet = document.getElementById('fft-net-sel').value || null;
      const stopS = parseEngNumber(document.getElementById('fft-stop').value, state.stopS || 2e-3);
      btn.disabled = true;
      btn.textContent = 'Running fine .tran…';
      try {
        const res = await api.runFftSpice({ targetNet, window: win, stopS, settlingFrac: 0.1 });
        const f = res.fft;
        const harms = f.harmonics_dbc || [];
        document.getElementById('fft-metrics').innerHTML = `
          <div class="inst-grid-2">
            <div class="knob-box mono">
              <div class="knob-row"><span>Fundamental f0</span><strong>${formatEngUnit(f.fundamental_hz, 'Hz')}</strong></div>
              <div class="knob-row"><span>THD</span><strong style="color:var(--accent-text)">${f.thd_pct.toFixed(2)} %</strong></div>
              <div class="knob-row"><span>SFDR</span><strong>${f.sfdr_db.toFixed(1)} dB</strong></div>
            </div>
            <div class="knob-box mono">
              <div class="knob-row"><span>SNR</span><strong>${f.snr_db.toFixed(1)} dB</strong></div>
              <div class="knob-row"><span>ENOB</span><strong>${f.enob.toFixed(2)} bits</strong></div>
              <div class="knob-row"><span>libngspice Runtime</span><span>${res.elapsed_ms.toFixed(0)} ms · V(${escapeHtml(res.trace_name)})</span></div>
            </div>
          </div>
          ${harms.length ? `<div class="knob-box mono" style="margin-top:8px;font-size:var(--fs-xs)"><div style="color:var(--ink-3);margin-bottom:4px">Harmonic Spurs (dBc)</div><div style="display:flex;gap:14px;flex-wrap:wrap">${harms.map(([ord, hz, dbc]) => `<span>H${ord} (${formatEngUnit(hz, 'Hz')}): <strong style="color:var(--amber)">${dbc.toFixed(1)} dBc</strong></span>`).join('')}</div></div>` : ''}`;
        // Plot log-frequency spectrum (skipping DC bin 0) so low fundamentals aren't squashed into 1 px!
        const logF = [];
        const dbVals = [];
        for (let i = 1; i < f.freqs_hz.length; i++) {
          if (f.freqs_hz[i] > 0) {
            logF.push(Math.log10(f.freqs_hz[i]));
            dbVals.push(f.mag_db[i]);
          }
        }
        const drawFft = () => {
          const g = _instBaselines.showGhost.fft ? _instBaselines.fft : null;
          drawLineCanvas('fft-canvas', logF, dbVals, '#38BDF8', 'Hz', 'dB', {
            xLog10: true,
            ghostXs: g ? g.logF : null,
            ghostYs: g ? g.dbVals : null,
          });
        };
        drawFft();
        const pinBtn = document.getElementById('btn-fft-pin');
        if (pinBtn) pinBtn.onclick = () => {
          _instBaselines.fft = { logF: [...logF], dbVals: [...dbVals] };
          drawFft();
        };
        const ghostBtn = document.getElementById('btn-fft-ghost');
        if (ghostBtn) ghostBtn.onclick = () => {
          _instBaselines.showGhost.fft = !_instBaselines.showGhost.fft;
          ghostBtn.classList.toggle('on', _instBaselines.showGhost.fft);
          drawFft();
        };
      } catch (err) {
        document.getElementById('fft-metrics').innerHTML = `<div style="color:var(--crimson)">${escapeHtml(err)}</div>`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Run FFT';
      }
    };
    document.getElementById('btn-run-fft').addEventListener('click', execFft);
    await execFft();
    return;
  }

  // 3. REAL SPICE PDN TARGET IMPEDANCE Z(f) (Log-Log with dashed Z_target mask!)
  if (kind === 'pdn') {
    const netOpts = netSelectOptions(state, defNet);
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>PDN Target Impedance Z(f) (Real libngspice 1 A AC Injection · Log-Log)</span>
          <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap">
            <select id="pdn-rail-sel" class="pill-select" style="height:var(--ctl-h)">${netOpts}</select>
            <input id="pdn-ztarget" class="eng-input mono" style="width:64px;height:var(--ctl-h);padding:0 8px" value="10" title="Z_target (Ω)" />
            <input id="pdn-f0" class="eng-input mono" style="width:56px;height:var(--ctl-h);padding:0 8px" value="100" title="Start Hz" />
            <input id="pdn-f1" class="eng-input mono" style="width:72px;height:var(--ctl-h);padding:0 8px" value="100Meg" title="Stop Hz" />
            <button id="btn-pdn-pin" class="sc-btn" style="height:var(--ctl-h)" title="Pin current PDN Z(f) as Ghost Baseline">Pin Base</button>
            <button id="btn-pdn-ghost" class="sc-btn ${_instBaselines.showGhost.pdn ? 'on' : ''}" style="height:var(--ctl-h)" title="Toggle Ghost Baseline Overlay (W)">Ghost</button>
            <button id="btn-run-pdn" class="btn-run" style="height:var(--ctl-h)">▶ Sweep Z(f)</button>
          </div>
        </h3>
        <canvas id="pdn-canvas" class="inst-canvas" style="height:260px"></canvas>
        <div id="pdn-metrics"></div>
      </div>`;
    const execPdn = async () => {
      const btn = document.getElementById('btn-run-pdn');
      const rail = document.getElementById('pdn-rail-sel').value;
      const zTarget = Math.max(1e-4, parseEngNumber(document.getElementById('pdn-ztarget').value, 10));
      const f0 = parseEngNumber(document.getElementById('pdn-f0').value, 100);
      const f1 = parseEngNumber(document.getElementById('pdn-f1').value, 100e6);
      btn.disabled = true;
      btn.textContent = 'Sweeping Z(f)…';
      try {
        const res = await api.runPdnSpice({ railNet: rail, zTargetOhm: zTarget, fStartHz: f0, fStopHz: f1 });
        const logF = res.freqs_hz.map((f) => Math.log10(Math.max(1e-3, f)));
        const logZ = res.z_mag_ohm.map((z) => Math.log10(Math.max(1e-6, z)));
        const drawPdn = () => {
          const g = _instBaselines.showGhost.pdn ? _instBaselines.pdn : null;
          drawLineCanvas('pdn-canvas', logF, logZ, '#2DD4BF', 'Hz', 'Ω', {
            xLog10: true,
            yLog10: true,
            refLineY: Math.log10(zTarget),
            refLineLabel: `Z_target ${formatEngUnit(zTarget, 'Ω')}`,
            ghostXs: g ? g.logF : null,
            ghostYs: g ? g.logZ : null,
          });
        };
        drawPdn();
        const pinBtn = document.getElementById('btn-pdn-pin');
        if (pinBtn) pinBtn.onclick = () => {
          _instBaselines.pdn = { logF: [...logF], logZ: [...logZ] };
          drawPdn();
        };
        const ghostBtn = document.getElementById('btn-pdn-ghost');
        if (ghostBtn) ghostBtn.onclick = () => {
          _instBaselines.showGhost.pdn = !_instBaselines.showGhost.pdn;
          ghostBtn.classList.toggle('on', _instBaselines.showGhost.pdn);
          drawPdn();
        };
        document.getElementById('pdn-metrics').innerHTML = `
          <div class="knob-box mono">
            <div class="knob-row"><span>Rail Probed (1 A AC)</span><strong>${escapeHtml(res.rail_net)}</strong></div>
            <div class="knob-row"><span>Peak Impedance |Z_max|</span><strong style="color:${res.pass ? 'var(--accent-text)' : 'var(--crimson)'}">${formatEngUnit(res.peak_z_ohm, 'Ω')} @ ${formatEngUnit(res.peak_freq_hz, 'Hz')} (${res.pass ? 'PASS' : 'EXCEEDS TARGET'})</strong></div>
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
    await execPdn();
    return;
  }

  // 4. REAL SPICE MONTE CARLO & OAT TORNADO SENSITIVITY
  if (kind === 'mc') {
    const netOpts = netSelectOptions(state, defNet);
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>Monte Carlo &amp; Tornado Sensitivity (Real libngspice Trials)</span>
          <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap">
            <select id="mc-net-sel" class="pill-select" style="height:var(--ctl-h)" title="Target net">${netOpts}</select>
            <select id="mc-metric-sel" class="pill-select" style="height:var(--ctl-h)" title="Measured metric">${metricSelectOptions('rms')}</select>
            <input id="mc-tol-pct" class="eng-input mono" style="width:52px;height:var(--ctl-h);padding:0 8px" value="10" title="Spec tolerance ±%" />
            <select id="mc-runs-sel" class="pill-select" style="height:var(--ctl-h)">
              <option value="20">20 Runs</option>
              <option value="35" selected>35 Runs</option>
              <option value="60">60 Runs</option>
            </select>
            <button id="btn-run-mc" class="btn-run" style="height:var(--ctl-h)">▶ Run SPICE MC</button>
          </div>
        </h3>
        <div id="mc-results-host"><div style="color:var(--ink-3);padding:12px">Choose target net, metric, and spec tolerance, then click <strong>▶ Run SPICE MC</strong>.</div></div>
      </div>`;

    const execMc = async () => {
      const btn = document.getElementById('btn-run-mc');
      const runs = Number(document.getElementById('mc-runs-sel').value);
      const targetNet = document.getElementById('mc-net-sel').value || null;
      const metric = document.getElementById('mc-metric-sel').value;
      const specTolPct = parseFloat(document.getElementById('mc-tol-pct').value) || 10;
      btn.disabled = true;
      btn.textContent = `Running ${runs} parallel SPICE trials…`;
      const liveSamples = [];
      const host = document.getElementById('mc-results-host');
      host.innerHTML = `
        <div class="inst-card">
          <h3><span>Live Monte Carlo Histogram (Parallel WarmWorkerPool)</span><span id="mc-live-count" class="step-badge ok mono">0 / ${runs}</span></h3>
          <canvas id="mc-live-hist-cv" class="inst-canvas"></canvas>
        </div>`;
      const liveCountEl = document.getElementById('mc-live-count');
      let unlisten = null;
      if (window.__TAURI__?.event?.listen) {
        unlisten = await window.__TAURI__.event.listen('mc-trial-progress', (ev) => {
          const p = ev.payload;
          if (!p || !Number.isFinite(p.sample)) return;
          liveSamples.push(p.sample);
          if (liveCountEl) liveCountEl.textContent = `${p.completed} / ${p.total}`;
          if (liveSamples.length >= 2) drawHistogramCanvas('mc-live-hist-cv', liveSamples, '#00E676');
        }).catch(() => null);
      }
      try {
        const b = await api.runMonteCarlo({ runs, targetNet, metric, specTolPct, stopS: state.stopS });
        if (typeof unlisten === 'function') unlisten();
        const y = b.mc.yield_summary;
        const rows = b.tornado
          .map((t) => `<tr><td class="mono" style="font-weight:600">${escapeHtml(t.reference)}</td><td class="mono">${formatEngUnit(t.metric_at_low, 'V')}</td><td class="mono">${formatEngUnit(t.metric_at_high, 'V')}</td><td class="mono" style="color:var(--accent-text)">${formatEngUnit(t.span, 'V')}</td></tr>`)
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
              <div class="knob-row"><span>Mean / σ</span><strong>${formatEngUnit(y.mean, 'V')} / ±${formatEngUnit(y.sigma, 'V')}</strong></div>
              <div class="knob-row"><span>Cp / Cpk (±${b.spec_tol_pct.toFixed(1)}% Spec)</span><strong style="color:var(--accent-text)">${y.cp ? y.cp.toFixed(2) : '—'} / ${y.cpk ? y.cpk.toFixed(2) : '—'}</strong></div>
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
        if (typeof unlisten === 'function') unlisten();
        document.getElementById('mc-results-host').innerHTML = `<div style="color:var(--crimson)">SPICE MC failed: ${escapeHtml(err)}</div>`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Run SPICE MC';
      }
    };
    document.getElementById('btn-run-mc').addEventListener('click', execMc);
    if (compCount <= 16) await execMc();
    return;
  }

  // 5. REAL SPICE 27-CORNER PVT MATRIX (Silicon .model FF/TT/SS × Supply × .temp)
  if (kind === 'pvt') {
    const netOpts = netSelectOptions(state, defNet);
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>27-Corner PVT Matrix (Real libngspice Silicon FF/TT/SS × Supply × .temp)</span>
          <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap">
            <select id="pvt-net-sel" class="pill-select" style="height:var(--ctl-h)">${netOpts}</select>
            <select id="pvt-metric-sel" class="pill-select" style="height:var(--ctl-h)">${metricSelectOptions('rms')}</select>
            <input id="pvt-tol-pct" class="eng-input mono" style="width:52px;height:var(--ctl-h);padding:0 8px" value="15" title="Spec pass/fail ±%" />
            <button id="btn-run-pvt" class="btn-run" style="height:var(--ctl-h)">▶ Run 27 Corners</button>
          </div>
        </h3>
        <div id="pvt-host"><div style="color:var(--ink-3);padding:12px">Select target net, metric, and pass/fail tolerance, then click <strong>▶ Run 27 Corners</strong>.</div></div>
      </div>`;
    const execPvt = async () => {
      const btn = document.getElementById('btn-run-pvt');
      const targetNet = document.getElementById('pvt-net-sel').value || null;
      const metric = document.getElementById('pvt-metric-sel').value;
      const specTolPct = parseFloat(document.getElementById('pvt-tol-pct').value) || 15;
      btn.disabled = true;
      btn.textContent = 'Solving 27 corners in parallel…';
      const pvtHost = document.getElementById('pvt-host');
      pvtHost.innerHTML = `
        <div id="pvt-live-status" style="font-size:var(--fs-xs);color:var(--ink-2);margin-bottom:6px">Streaming corners from WarmWorkerPool…</div>
        <table class="data-table">
          <thead><tr><th>Process (.model)</th><th>Supply</th><th>Temp (.temp)</th><th>SPICE Value</th><th>Status (±${specTolPct.toFixed(0)}%)</th></tr></thead>
          <tbody id="pvt-live-tbody"></tbody>
        </table>`;
      const liveTbody = document.getElementById('pvt-live-tbody');
      const liveStatus = document.getElementById('pvt-live-status');
      let streamedCount = 0;
      let unlistenPvt = null;
      if (window.__TAURI__?.event?.listen) {
        unlistenPvt = await window.__TAURI__.event.listen('pvt-corner-progress', (ev) => {
          const c = ev.payload;
          if (!c || !liveTbody) return;
          streamedCount++;
          if (liveStatus) liveStatus.textContent = `Solved ${streamedCount} / 27 real libngspice corners…`;
          const tr = document.createElement('tr');
          const cells = [
            { text: c.process, cls: 'mono', bold: true },
            { text: `${c.supply_v.toFixed(0)}% Vdd`, cls: 'mono' },
            { text: `${c.temp_c.toFixed(0)} °C`, cls: 'mono' },
            { text: formatEngUnit(c.metric, 'V'), cls: 'mono' },
          ];
          for (const cell of cells) {
            const td = document.createElement('td');
            td.className = cell.cls;
            if (cell.bold) td.style.fontWeight = '700';
            td.textContent = cell.text;
            tr.appendChild(td);
          }
          const tdS = document.createElement('td');
          const sp = document.createElement('span');
          sp.className = `step-badge ${c.pass ? 'ok' : 'err'}`;
          sp.textContent = c.pass ? 'PASS' : 'FAIL';
          tdS.appendChild(sp);
          tr.appendChild(tdS);
          liveTbody.appendChild(tr);
        }).catch(() => null);
      }
      try {
        const res = await api.runPvt({ targetNet, metric, specTolPct, stopS: state.stopS });
        if (typeof unlistenPvt === 'function') unlistenPvt();
        const rows = res.corners
          .map((c) => `<tr>
            <td class="mono" style="font-weight:600">${escapeHtml(c.process)}</td>
            <td class="mono">${c.supply_v.toFixed(0)}% Vdd</td>
            <td class="mono">${c.temp_c.toFixed(0)} °C</td>
            <td class="mono">${formatEngUnit(c.metric, 'V')}</td>
            <td><span class="step-badge ${c.pass ? 'ok' : 'err'}">${c.pass ? 'PASS' : 'FAIL'}${c.is_worst ? ' ★ Worst' : ''}</span></td>
          </tr>`)
          .join('');
        document.getElementById('pvt-host').innerHTML = `
          <div style="font-size:var(--fs-xs);color:var(--ink-2);margin-bottom:6px">Measured <strong>${escapeHtml(res.metric_label)}</strong> across ${res.corners.length} real libngspice corners in <strong class="mono">${res.elapsed_ms.toFixed(0)} ms</strong>.</div>
          <table class="data-table">
            <thead><tr><th>Process (.model)</th><th>Supply</th><th>Temp (.temp)</th><th>SPICE Value</th><th>Status (±${res.spec_tol_pct.toFixed(0)}%)</th></tr></thead>
            <tbody>${rows}</tbody>
          </table>`;
      } catch (err) {
        if (typeof unlistenPvt === 'function') unlistenPvt();
        document.getElementById('pvt-host').innerHTML = `<div style="color:var(--crimson)">${escapeHtml(err)}</div>`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Run 27 Corners';
      }
    };
    document.getElementById('btn-run-pvt').addEventListener('click', execPvt);
    if (compCount <= 16) await execPvt();
    return;
  }

  // 6. REAL SPICE MULTI-DEVICE CURVE TRACER (Schematic devices FIRST + curated library!)
  if (kind === 'curve') {
    const devices = await api.listCurveTracerDevices().catch(() => []);
    const devOpts = devices.length
      ? devices.map((d) => `<option value="${escapeHtml(d.model_name)}">${escapeHtml(d.label)}</option>`).join('')
      : '<option value="2N7002">2N7002</option>';
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>Multi-Device Curve Tracer (Real libngspice .dc Sweep)</span>
          <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap">
            <select id="ct-model-sel" class="pill-select" style="height:var(--ctl-h);max-width:290px">${devOpts}</select>
            <input id="ct-vmax" class="eng-input mono" style="width:58px;height:var(--ctl-h);padding:0 8px" value="12" title="Max sweep voltage (V)" />
            <button id="btn-run-ct" class="btn-run" style="height:var(--ctl-h)">▶ Trace in SPICE</button>
          </div>
        </h3>
        <canvas id="ct-canvas" class="inst-canvas" style="height:300px"></canvas>
        <div id="ct-legend" class="mono" style="display:flex;gap:12px;flex-wrap:wrap;font-size:var(--fs-xs)"></div>
      </div>`;

    const execCt = async () => {
      const btn = document.getElementById('btn-run-ct');
      const model = document.getElementById('ct-model-sel').value;
      const vMax = parseFloat(document.getElementById('ct-vmax').value);
      btn.disabled = true;
      btn.textContent = 'Sweeping .dc…';
      try {
        const res = await api.runCurveTracer({ modelName: model, vMax: Number.isFinite(vMax) ? vMax : null });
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
      } catch (err) {
        document.getElementById('ct-legend').innerHTML = `<span style="color:var(--crimson)">${escapeHtml(err)}</span>`;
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

  // 7. REAL SPICE AUTOMATED FMEA FAULT SWEEP
  if (kind === 'fmea') {
    const netOpts = netSelectOptions(state, defNet);
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>Automated FMEA — OPEN / SHORT Fault Sweep (Real libngspice)</span>
          <div style="display:flex;gap:6px;align-items:center;flex-wrap:wrap">
            <select id="fmea-net-sel" class="pill-select" style="height:var(--ctl-h)">${netOpts}</select>
            <select id="fmea-metric-sel" class="pill-select" style="height:var(--ctl-h)"><option value="auto" selected>Auto (Vpp / DC RMS)</option>${metricSelectOptions('')}</select>
            <button id="btn-run-fmea" class="btn-run" style="height:var(--ctl-h)">▶ Run FMEA Sweep</button>
          </div>
        </h3>
        <div id="fmea-host"><div style="color:var(--ink-3);padding:12px">Click <strong>▶ Run FMEA Sweep</strong> to evaluate OPEN and SHORT faults across all components in libngspice.</div></div>
      </div>`;
    const execFmea = async () => {
      const btn = document.getElementById('btn-run-fmea');
      const targetNet = document.getElementById('fmea-net-sel').value || null;
      const metric = document.getElementById('fmea-metric-sel').value;
      btn.disabled = true;
      btn.textContent = 'Injecting faults…';
      try {
        const res = await api.runFmea({ targetNet, metric, stopS: state.stopS });
        const rows = res.rows
          .map((r) => `<tr>
            <td class="mono" style="font-weight:600">${escapeHtml(r.reference)}</td>
            <td><span class="step-badge ${r.fault === 'OPEN' ? 'warn' : 'err'}">${escapeHtml(r.fault)}</span></td>
            <td class="mono">${formatEngUnit(r.nominal_metric, 'V')}</td>
            <td class="mono">${formatEngUnit(r.faulted_metric, 'V')}</td>
            <td class="mono" style="color:${r.delta_pct >= 50 ? 'var(--crimson)' : 'var(--amber)'}">${r.delta_pct.toFixed(1)}%</td>
            <td><span class="step-badge ${r.severity === 'CRITICAL' ? 'err' : r.severity === 'MAJOR' ? 'warn' : 'ok'}">${escapeHtml(r.severity)}</span></td>
            <td><button class="btn-ghost" style="height:20px;font-size:var(--fs-xs)" data-inject-cid="${r.component_id}" data-inject-mode="${escapeHtml(r.fault)}">Inject Live</button></td>
          </tr>`)
          .join('');
        document.getElementById('fmea-host').innerHTML = `
          <div style="font-size:var(--fs-xs);color:var(--ink-2);margin-bottom:6px">Evaluated <strong>${res.rows.length} real SPICE fault scenarios</strong> on <strong>${escapeHtml(res.metric_label)}</strong> in <strong class="mono">${res.elapsed_ms.toFixed(0)} ms</strong>.</div>
          <table class="data-table">
            <thead><tr><th>Part</th><th>Fault</th><th>Nominal</th><th>Faulted</th><th>Δ Deviation</th><th>Severity</th><th>Action</th></tr></thead>
            <tbody>${rows}</tbody>
          </table>`;
        document.querySelectorAll('[data-inject-cid]').forEach((b) => {
          b.addEventListener('click', () => {
            api.injectFaultAndView(Number(b.dataset.injectCid), b.dataset.injectMode);
          });
        });
      } catch (err) {
        document.getElementById('fmea-host').innerHTML = `<div style="color:var(--crimson)">${escapeHtml(err)}</div>`;
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Run FMEA Sweep';
      }
    };
    document.getElementById('btn-run-fmea').addEventListener('click', execFmea);
    if (compCount <= 14) await execFmea();
    return;
  }

  // 8. REAL SPICE E24 GOAL-SEEK OPTIMIZER (allows 0 V target, any net, any metric!)
  if (kind === 'opt') {
    const passives = (state.schematic ? state.schematic.components : []).filter(
      (c) => !c.reference.startsWith('#') && !c.exclude_from_sim && /^[RCL]/i.test(c.reference) && !/^LED|^LD/i.test(c.reference)
    );
    const optsHtml = passives
      .map((c) => `<option value="${escapeHtml(c.reference)}">${escapeHtml(c.reference)} (now ${escapeHtml(c.value)})</option>`)
      .join('');
    const netOpts = netSelectOptions(state, defNet);
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3>
          <span>E24 Goal-Seek Optimizer (Real libngspice in the Loop)</span>
          <button id="btn-run-opt" class="btn-run" style="height:var(--ctl-h)">▶ Optimize in SPICE</button>
        </h3>
        <div class="inst-grid-2">
          <div class="field-group">
            <label class="field-label"><span>Tunable Component</span></label>
            <select id="opt-comp-sel" class="pill-select" style="height:var(--ctl-h)">${optsHtml || '<option value="">(no passives)</option>'}</select>
          </div>
          <div class="field-group">
            <label class="field-label"><span>Target Net &amp; Metric</span></label>
            <div style="display:flex;gap:6px">
              <select id="opt-net-sel" class="pill-select" style="height:var(--ctl-h);flex:1">${netOpts}</select>
              <select id="opt-metric-sel" class="pill-select" style="height:var(--ctl-h)">${metricSelectOptions('rms')}</select>
            </div>
          </div>
        </div>
        <div class="field-group" style="max-width:260px">
          <label class="field-label"><span>Target Value (Volts — 0 allowed)</span></label>
          <input id="opt-target-v" class="eng-input mono" value="2.50" />
        </div>
        <div id="opt-host"><div style="color:var(--ink-3);padding:8px">Choose a component, target net/metric, and desired value, then click <strong>▶ Optimize in SPICE</strong>.</div></div>
      </div>`;

    document.getElementById('btn-run-opt').addEventListener('click', async () => {
      const btn = document.getElementById('btn-run-opt');
      const ref = document.getElementById('opt-comp-sel').value;
      const targetNet = document.getElementById('opt-net-sel').value || null;
      const metric = document.getElementById('opt-metric-sel').value;
      const parsedTarget = parseEngNumber(document.getElementById('opt-target-v').value, NaN);
      if (!Number.isFinite(parsedTarget)) {
        document.getElementById('opt-host').innerHTML = `<div style="color:var(--crimson)">Enter a valid numeric target voltage (e.g. 0, 1.8, 3.3).</div>`;
        return;
      }
      btn.disabled = true;
      btn.textContent = 'Optimizing in SPICE…';
      try {
        const res = await api.runGoalSeek({ reference: ref, targetNet, metric, targetV: parsedTarget, stopS: state.stopS });
        document.getElementById('opt-host').innerHTML = `
          <div class="inst-grid-2">
            <div class="knob-box mono">
              <div class="knob-row"><span>Continuous Optimum</span><strong>${escapeHtml(res.best_formatted)}</strong></div>
              <div class="knob-row"><span>Snapped E24 Value</span><strong style="color:var(--accent-text)">${escapeHtml(res.snapped_formatted)}</strong></div>
              <div class="knob-row"><span>Achieved ${escapeHtml(res.metric_label)}</span><strong>${formatEngUnit(res.achieved_v, 'V')} (err ${formatEngUnit(res.error_v, 'V')})</strong></div>
              <div class="knob-row"><span>SPICE Runtime</span><span>${res.elapsed_ms.toFixed(0)} ms (${res.history.length} iters)</span></div>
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

  // 9. REAL SPICE KIRCHHOFF SOA STRESS & FOOTPRINT-AWARE FOSTER RC ELECTRO-THERMAL Tj(t)
  if (kind === 'soa') {
    const soa = (sim && sim.soa) || [];
    const compOpts = soa.map((r) => `<option value="${escapeHtml(r.reference)}">${escapeHtml(r.reference)} (${formatEngUnit(r.peak_p_w, 'W')})</option>`).join('');
    const rows = soa
      .map((r) => `<tr>
        <td class="mono" style="font-weight:600">${escapeHtml(r.reference)}</td>
        <td class="mono">${formatEngUnit(r.peak_v, 'V')}</td>
        <td class="mono">${formatEngUnit(r.peak_i, 'A')}</td>
        <td class="mono">${formatEngUnit(r.peak_p_w, 'W')}</td>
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
            <select id="tj-comp-sel" class="pill-select" style="height:var(--ctl-h);flex:1">${compOpts || '<option value="">(run TRAN first)</option>'}</select>
            <select id="tj-pkg-sel" class="pill-select" style="height:var(--ctl-h)" title="Auto-detects KiCad Footprint or pick package">
              <option value="auto" selected>Auto (Footprint)</option>
              <option value="0402">0402 SMD</option>
              <option value="0603">0603 SMD</option>
              <option value="0805">0805 SMD</option>
              <option value="1206">1206 SMD</option>
              <option value="SOT-23">SOT-23</option>
              <option value="SOIC-8">SOIC-8</option>
              <option value="DPAK">DPAK / TO-252</option>
              <option value="TO-220">TO-220</option>
              <option value="TO-247">TO-247</option>
            </select>
            <input id="tj-amb-in" class="eng-input mono" style="width:54px;height:var(--ctl-h);padding:0 8px" value="25" title="Ambient °C" />
            <button id="btn-run-tj" class="btn-run" style="height:var(--ctl-h)">▶ Solve Tj(t)</button>
          </div>
          <canvas id="tj-canvas" class="inst-canvas"></canvas>
        </div>
      </div>`;

    const execTj = async () => {
      const ref = document.getElementById('tj-comp-sel').value;
      if (!ref) return;
      const btn = document.getElementById('btn-run-tj');
      const pkg = document.getElementById('tj-pkg-sel').value;
      const amb = parseFloat(document.getElementById('tj-amb-in').value);
      btn.disabled = true;
      btn.textContent = 'Solving…';
      try {
        const res = await api.runElectroThermal({ reference: ref, package: pkg, tAmbientC: Number.isFinite(amb) ? amb : 25 });
        const badge = document.getElementById('tj-peak-badge');
        badge.textContent = `Peak ${res.trajectory.peak_tj_c.toFixed(2)} °C (${res.package} · ${res.elapsed_ms.toFixed(0)} ms)`;
        badge.className = `step-badge ${res.trajectory.thermal_runaway ? 'err' : 'ok'} mono`;
        drawLineCanvas('tj-canvas', res.time_s, res.trajectory.tj_c, '#FB923C', 's', '°C', { xEng: true });
      } catch (err) {
        setBadge('tj-peak-badge', `Error: ${err}`, 'err');
      } finally {
        btn.disabled = false;
        btn.textContent = '▶ Solve Tj(t)';
      }
    };
    document.getElementById('btn-run-tj').addEventListener('click', execTj);
    if (soa.length) await execTj();
    return;
  }

  // 10. REAL SPICE NONLINEAR MAGNETIC CORE B–H LOOP (linked to schematic inductors OR custom params!)
  if (kind === 'bh') {
    const inductors = (state.schematic ? state.schematic.components : []).filter(
      (c) => /^L[0-9_]/i.test(c.reference) && !c.exclude_from_sim
    );
    const lOpts = inductors.map((c) => `<option value="${escapeHtml(c.reference)}">Drive from ${escapeHtml(c.reference)} (${escapeHtml(c.value)})</option>`).join('')
      + `<option value="manual" ${inductors.length ? '' : 'selected'}>Manual Core Excitation</option>`;
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3><span>Nonlinear Magnetic Core B–H Hysteresis (Real libngspice .tran)</span><span id="bh-loss-badge" class="step-badge ok mono">—</span></h3>
        <div style="display:flex;gap:6px;flex-wrap:wrap;align-items:center">
          <select id="bh-ind-sel" class="pill-select" style="height:var(--ctl-h)">${lOpts}</select>
          <input id="bh-hpeak" class="eng-input mono" style="width:66px;height:var(--ctl-h);padding:0 8px" value="260" title="H_peak (A/m)" />
          <input id="bh-freq" class="eng-input mono" style="width:68px;height:var(--ctl-h);padding:0 8px" value="100k" title="Frequency (Hz)" />
          <input id="bh-bs" class="eng-input mono" style="width:52px;height:var(--ctl-h);padding:0 8px" value="0.42" title="Bs (T)" />
          <button id="btn-run-bh" class="btn-run" style="height:var(--ctl-h)">▶ Solve B–H</button>
        </div>
        <div class="knob-box">
          <div class="knob-row"><span>Core Air Gap (lg — physical permeability shear)</span><strong id="bh-gap-val" class="mono">0.20 mm</strong></div>
          <input id="bh-gap-slider" class="studio-range" type="range" min="0" max="200" value="20" />
        </div>
        <canvas id="bh-canvas" class="inst-canvas" style="height:270px"></canvas>
      </div>`;
    let bhBusy = false;
    const updateBh = async () => {
      if (bhBusy) return;
      bhBusy = true;
      try {
        const gapMm = Number(document.getElementById('bh-gap-slider').value) / 100;
        const indRef = document.getElementById('bh-ind-sel').value;
        const hPeak = parseEngNumber(document.getElementById('bh-hpeak').value, 260);
        const freqHz = parseEngNumber(document.getElementById('bh-freq').value, 100e3);
        const bsTesla = parseFloat(document.getElementById('bh-bs').value) || 0.42;
        document.getElementById('bh-gap-val').textContent = `${gapMm.toFixed(2)} mm`;
        const res = await api.computeBhLoop({
          hPeak,
          airGapMm: gapMm,
          freqHz,
          bsTesla,
          inductorRef: indRef === 'manual' ? null : indRef,
        });
        const loop = res.loop_data;
        const srcTxt = res.derived_from_inductor ? `from ${res.derived_from_inductor} (${res.h_peak_used.toFixed(0)} A/m)` : `${res.h_peak_used.toFixed(0)} A/m`;
        setBadge('bh-loss-badge', `P_core = ${formatEngUnit(loop.core_loss_w, 'W')} @ ${formatEngUnit(res.freq_hz_used, 'Hz')} · ${srcTxt} · ${res.elapsed_ms.toFixed(0)} ms`);
        drawXYCanvas('bh-canvas', loop.h_a_per_m, loop.b_tesla, '#2CF296', 'H (A/m)', 'B (T)');
      } catch (err) {
        setBadge('bh-loss-badge', `Error: ${err}`, 'err');
      } finally {
        bhBusy = false;
      }
    };
    document.getElementById('bh-gap-slider').addEventListener('change', updateBh);
    document.getElementById('btn-run-bh').addEventListener('click', updateBh);
    await updateBh();
    return;
  }

  if (kind === 'deck') {
    rootEl.innerHTML = `
      <div class="inst-card">
        <h3><span>Sanitized SPICE Netlist Deck (NFR-SEC-01 Verified)</span><span class="step-badge ok mono">Exact Deck Sent to libngspice</span></h3>
        <pre class="mono" style="background:var(--p0-canvas);border:1px solid var(--seam);border-radius:6px;padding:12px;overflow:auto;color:var(--ink-2);font-size:var(--fs-sm);line-height:1.5">${escapeHtml((sim && sim.spice_deck) || '* Run simulation to view generated SPICE deck')}</pre>
      </div>`;
    return;
  }

  if (kind === 'notes') {
    const nb = await api.readLabNotebook().catch(() => ({ content: `# Lab Notebook — ${state.projectTitle}\n`, backing_path: null }));
    const interpolate = (txt) => {
      const traces = (state.simSummary && state.simSummary.traces) || [];
      return txt.replace(/\{\{([^}.]+)\.(max|min|rms|vpp)\}\}/g, (match, net, stat) => {
        const clean = net.trim().toLowerCase();
        const tr = traces.find((t) => t.name.toLowerCase() === clean);
        if (!tr) return match;
        return tr[`${stat}_formatted`] || match;
      });
    };
    rootEl.innerHTML = `
      <div class="inst-card" style="flex:1">
        <h3>
          <span>Living Lab Notebook (${escapeHtml(nb.backing_path || 'Session Memory')})</span>
          <span id="notes-save-badge" class="step-badge ok mono">Live SPICE Interpolation</span>
        </h3>
        <textarea id="notes-editor" class="mono" style="flex:1;min-height:190px;background:var(--p0-canvas);color:var(--ink-1);border:1px solid var(--seam-strong);border-radius:6px;padding:12px;font-size:var(--fs-sm);resize:vertical">${escapeHtml(nb.content)}</textarea>
        <div style="font-size:var(--fs-xs);color:var(--ink-3);margin-top:6px">Live Resolved Preview (from latest libngspice run)</div>
        <pre id="notes-preview" class="mono" style="background:var(--p0-canvas);border:1px solid var(--seam);border-radius:6px;padding:10px;white-space:pre-wrap;color:var(--accent-text);font-size:var(--fs-sm);margin:0">${escapeHtml(interpolate(nb.content))}</pre>
      </div>`;
    let saveTimer = null;
    document.getElementById('notes-editor').addEventListener('input', (e) => {
      const val = e.target.value;
      const pv = document.getElementById('notes-preview');
      if (pv) pv.textContent = interpolate(val);
      clearTimeout(saveTimer);
      saveTimer = setTimeout(async () => {
        const msg = await api.writeLabNotebook(val).catch((err) => `Save failed: ${err}`);
        const b = document.getElementById('notes-save-badge');
        if (b) b.textContent = msg;
      }, 350);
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
  const cs = getComputedStyle(document.documentElement);
  const tok = (k, fb) => cs.getPropertyValue(k).trim() || fb;
  const colors = {
    bg: tok('--scope-bg', '#090C11'),
    grid: tok('--scope-grid', 'rgba(255,255,255,0.06)'),
    border: tok('--rule-strong', 'rgba(255,255,255,0.14)'),
    axis: tok('--ink-3', '#7A8699'),
    zero: tok('--rule-strong', 'rgba(255,255,255,0.22)'),
    accent: tok('--accent', '#10E88A'),
  };
  ctx.fillStyle = colors.bg;
  ctx.fillRect(0, 0, w, h);
  return { ctx, w, h, colors };
}

function drawLineCanvas(id, xs, ys, color, xUnit, yUnit, opts = {}) {
  if (!xs.length || !ys.length) return;
  const s = setupCanvas(id);
  if (!s) return;
  const { ctx, w, h, colors } = s;
  const pad = { l: 62, r: 16, t: 14, b: 26 };
  const pw = w - pad.l - pad.r, ph = h - pad.t - pad.b;
  const [xMin, xMaxRaw] = arrayMinMax(xs);
  const xMax = xMaxRaw > xMin ? xMaxRaw : xMin + 1;
  let [yMin, yMax] = arrayMinMax(ys);
  if (opts.refLineY != null && Number.isFinite(opts.refLineY)) {
    yMin = Math.min(yMin, opts.refLineY);
    yMax = Math.max(yMax, opts.refLineY);
  }
  if (opts.ghostYs && opts.ghostYs.length) {
    const [gyMin, gyMax] = arrayMinMax(opts.ghostYs);
    yMin = Math.min(yMin, gyMin);
    yMax = Math.max(yMax, gyMax);
  }
  if (Math.abs(yMax - yMin) < 1e-9) { yMin -= 1; yMax += 1; }

  ctx.save();
  ctx.strokeStyle = colors.grid;
  ctx.setLineDash([2, 4]);
  for (let i = 1; i < 4; i++) {
    const py = Math.round(pad.t + (i / 4) * ph) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad.l, py); ctx.lineTo(pad.l + pw, py); ctx.stroke();
  }
  for (let i = 1; i < 5; i++) {
    const px = Math.round(pad.l + (i / 5) * pw) + 0.5;
    ctx.beginPath(); ctx.moveTo(px, pad.t); ctx.lineTo(px, pad.t + ph); ctx.stroke();
  }
  ctx.restore();
  ctx.strokeStyle = colors.border;
  ctx.strokeRect(pad.l + 0.5, pad.t + 0.5, pw, ph);

  if (opts.refLineY != null && Number.isFinite(opts.refLineY)) {
    const ry = pad.t + ph - ((opts.refLineY - yMin) / (yMax - yMin)) * ph;
    ctx.save();
    ctx.strokeStyle = '#F87171';
    ctx.setLineDash([5, 4]);
    ctx.lineWidth = 1.4;
    ctx.beginPath();
    ctx.moveTo(pad.l, ry);
    ctx.lineTo(pad.l + pw, ry);
    ctx.stroke();
    if (opts.refLineLabel) {
      ctx.fillStyle = '#F87171';
      ctx.font = FONT_MONO_STRONG;
      ctx.fillText(opts.refLineLabel, pad.l + 8, ry - 5);
    }
    ctx.restore();
  }

  if (opts.ghostXs && opts.ghostYs && opts.ghostXs.length && opts.ghostYs.length) {
    ctx.save();
    ctx.strokeStyle = color;
    ctx.globalAlpha = 0.42;
    ctx.setLineDash([5, 4]);
    ctx.lineWidth = 1.4;
    ctx.beginPath();
    const gn = Math.min(opts.ghostXs.length, opts.ghostYs.length);
    for (let i = 0; i < gn; i++) {
      const px = pad.l + ((opts.ghostXs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
      const py = pad.t + ph - ((opts.ghostYs[i] - yMin) / (yMax - yMin)) * ph;
      if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
    }
    ctx.stroke();
    ctx.restore();
  }

  ctx.save();
  ctx.beginPath();
  for (let i = 0; i < ys.length; i++) {
    const px = pad.l + ((xs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
    const py = pad.t + ph - ((ys[i] - yMin) / (yMax - yMin)) * ph;
    if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
  }
  ctx.lineTo(pad.l + pw, pad.t + ph);
  ctx.lineTo(pad.l, pad.t + ph);
  ctx.closePath();
  ctx.fillStyle = color;
  ctx.globalAlpha = 0.06;
  ctx.fill();
  ctx.restore();

  ctx.strokeStyle = color;
  ctx.lineWidth = 1.85;
  ctx.lineJoin = 'round';
  ctx.beginPath();
  for (let i = 0; i < ys.length; i++) {
    const px = pad.l + ((xs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
    const py = pad.t + ph - ((ys[i] - yMin) / (yMax - yMin)) * ph;
    if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
  }
  ctx.stroke();

  const fmtY = (v) => opts.yLog10 ? formatEngUnit(Math.pow(10, v), yUnit) : `${v.toFixed(1)} ${yUnit}`;
  const fmtX = (v) => opts.xLog10 ? formatEngUnit(Math.pow(10, v), xUnit) : opts.xEng ? formatEngUnit(v, xUnit) : `${v.toFixed(1)} ${xUnit}`;
  ctx.fillStyle = colors.axis;
  ctx.font = FONT_MONO;
  ctx.fillText(fmtY(yMax), 4, pad.t + 9);
  ctx.fillText(fmtY((yMax + yMin) * 0.5), 4, pad.t + ph * 0.5 + 3);
  ctx.fillText(fmtY(yMin), 4, pad.t + ph);
  ctx.fillText(fmtX(xMin), pad.l, h - 7);
  ctx.textAlign = 'right';
  ctx.fillText(fmtX(xMax), w - pad.r, h - 7);
  ctx.textAlign = 'left';
}

function drawSpaghettiCanvas(id, xs, runs, color) {
  if (!xs.length || !runs.length) return;
  const s = setupCanvas(id);
  if (!s) return;
  const { ctx, w, h, colors } = s;
  const pad = { l: 58, r: 14, t: 14, b: 22 };
  const pw = w - pad.l - pad.r, ph = h - pad.t - pad.b;
  const [xMin, xMaxRaw] = arrayMinMax(xs);
  const xMax = xMaxRaw > xMin ? xMaxRaw : xMin + 1;
  let yMin = Infinity, yMax = -Infinity;
  for (const r of runs) {
    for (let i = 0; i < r.length; i++) {
      const v = r[i];
      if (v < yMin) yMin = v;
      if (v > yMax) yMax = v;
    }
  }
  if (!Number.isFinite(yMin) || Math.abs(yMax - yMin) < 1e-9) { yMin = 0; yMax = 5; }

  ctx.save();
  ctx.strokeStyle = colors.grid;
  ctx.setLineDash([2, 4]);
  for (let i = 1; i < 4; i++) {
    const py = Math.round(pad.t + (i / 4) * ph) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad.l, py); ctx.lineTo(pad.l + pw, py); ctx.stroke();
  }
  ctx.restore();
  ctx.strokeStyle = colors.border;
  ctx.strokeRect(pad.l + 0.5, pad.t + 0.5, pw, ph);

  ctx.strokeStyle = color;
  ctx.lineWidth = 1.15;
  ctx.globalAlpha = 0.36;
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
  ctx.fillStyle = colors.axis;
  ctx.font = FONT_MONO;
  ctx.fillText(formatEngUnit(yMax, 'V'), 4, pad.t + 9);
  ctx.fillText(formatEngUnit(yMin, 'V'), 4, pad.t + ph);
}

function drawMultiCurveCanvas(id, curves, xLabel, yLabel) {
  if (!curves.length) return;
  const s = setupCanvas(id, 300);
  if (!s) return;
  const { ctx, w, h, colors } = s;
  const pad = { l: 62, r: 16, t: 16, b: 28 };
  const pw = w - pad.l - pad.r, ph = h - pad.t - pad.b;
  let xMin = Infinity, xMax = -Infinity, yMin = Infinity, yMax = -Infinity;
  for (const c of curves) {
    for (let i = 0; i < c.xs.length; i++) { if (c.xs[i] < xMin) xMin = c.xs[i]; if (c.xs[i] > xMax) xMax = c.xs[i]; }
    for (let i = 0; i < c.ys.length; i++) { if (c.ys[i] < yMin) yMin = c.ys[i]; if (c.ys[i] > yMax) yMax = c.ys[i]; }
  }
  if (!Number.isFinite(yMin) || !Number.isFinite(yMax) || Math.abs(yMax - yMin) < 1e-9) {
    yMin = 0; yMax = 10;
  } else if (yMin > 0) {
    yMin = 0;
  }

  ctx.save();
  ctx.strokeStyle = colors.grid;
  ctx.setLineDash([2, 4]);
  for (let i = 1; i < 5; i++) {
    const py = Math.round(pad.t + (i / 5) * ph) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad.l, py); ctx.lineTo(pad.l + pw, py); ctx.stroke();
  }
  ctx.restore();
  ctx.strokeStyle = colors.zero;
  if (xMin < 0 && xMax > 0) {
    const zx = Math.round(pad.l + ((0 - xMin) / (xMax - xMin)) * pw) + 0.5;
    ctx.beginPath(); ctx.moveTo(zx, pad.t); ctx.lineTo(zx, pad.t + ph); ctx.stroke();
  }
  if (yMin < 0 && yMax > 0) {
    const zy = Math.round(pad.t + ph - ((0 - yMin) / (yMax - yMin)) * ph) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad.l, zy); ctx.lineTo(pad.l + pw, zy); ctx.stroke();
  }
  ctx.strokeStyle = colors.border;
  ctx.strokeRect(pad.l + 0.5, pad.t + 0.5, pw, ph);

  for (const c of curves) {
    ctx.strokeStyle = c.color;
    ctx.lineWidth = 2.0;
    ctx.lineJoin = 'round';
    ctx.beginPath();
    for (let i = 0; i < c.ys.length; i++) {
      const px = pad.l + ((c.xs[i] - xMin) / Math.max(1e-12, xMax - xMin)) * pw;
      const py = pad.t + ph - ((c.ys[i] - yMin) / Math.max(1e-12, yMax - yMin)) * ph;
      if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
    }
    ctx.stroke();
  }

  ctx.fillStyle = colors.axis;
  ctx.font = FONT_MONO;
  ctx.fillText(`${yMax.toFixed(1)} ${yLabel}`, 4, pad.t + 9);
  ctx.fillText(`${yMin.toFixed(1)}`, 4, pad.t + ph);
  ctx.fillText(`${xMin.toFixed(1)}`, pad.l, h - 8);
  ctx.textAlign = 'right';
  ctx.fillText(`${xMax.toFixed(1)} ${xLabel}`, w - pad.r, h - 8);
  ctx.textAlign = 'left';
}

function drawHistogramCanvas(id, samples, color) {
  if (!samples.length) return;
  const s = setupCanvas(id);
  if (!s) return;
  const { ctx, w, h, colors } = s;
  const bins = 20;
  const [lo, hi] = arrayMinMax(samples);
  const counts = new Array(bins).fill(0);
  for (let i = 0; i < samples.length; i++) {
    const idx = Math.min(bins - 1, Math.floor(((samples[i] - lo) / Math.max(1e-12, hi - lo)) * bins));
    counts[idx]++;
  }
  const [, maxC] = arrayMinMax(counts);
  const denom = Math.max(1, maxC);
  const pad = 24;
  const bw = (w - pad * 2) / bins;

  ctx.save();
  ctx.strokeStyle = colors.grid;
  ctx.setLineDash([2, 4]);
  for (let i = 1; i < 4; i++) {
    const py = Math.round(pad + (i / 4) * (h - pad * 2)) + 0.5;
    ctx.beginPath(); ctx.moveTo(pad, py); ctx.lineTo(w - pad, py); ctx.stroke();
  }
  ctx.restore();

  ctx.fillStyle = color;
  ctx.globalAlpha = 0.85;
  for (let i = 0; i < bins; i++) {
    const bh = (counts[i] / denom) * (h - pad * 2);
    if (bh <= 0.5) continue;
    ctx.fillRect(pad + i * bw + 1.5, h - pad - bh, Math.max(2, bw - 3), bh);
  }
  ctx.globalAlpha = 1;
  ctx.strokeStyle = colors.border;
  ctx.beginPath();
  ctx.moveTo(pad, h - pad + 0.5);
  ctx.lineTo(w - pad, h - pad + 0.5);
  ctx.stroke();

  ctx.fillStyle = colors.axis;
  ctx.font = FONT_MONO;
  ctx.fillText(lo.toFixed(3), pad, h - 6);
  ctx.textAlign = 'right';
  ctx.fillText(hi.toFixed(3), w - pad, h - 6);
  ctx.textAlign = 'left';
}

function drawXYCanvas(id, xs, ys, color, xLabel, yLabel) {
  if (!xs.length || !ys.length) return;
  const s = setupCanvas(id, 270);
  if (!s) return;
  const { ctx, w, h, colors } = s;
  const pad = 34;
  const pw = w - pad * 2, ph = h - pad * 2;
  const [xMin, xMax] = arrayMinMax(xs);
  const [yMin, yMax] = arrayMinMax(ys);
  const xSpan = Math.max(1e-9, xMax - xMin);
  const ySpan = Math.max(1e-9, yMax - yMin);

  ctx.strokeStyle = colors.border;
  ctx.strokeRect(pad + 0.5, pad + 0.5, pw, ph);
  ctx.strokeStyle = colors.zero;
  ctx.beginPath();
  ctx.moveTo(pad, pad + ph * 0.5); ctx.lineTo(pad + pw, pad + ph * 0.5);
  ctx.moveTo(pad + pw * 0.5, pad); ctx.lineTo(pad + pw * 0.5, pad + ph);
  ctx.stroke();

  ctx.strokeStyle = color;
  ctx.lineWidth = 2.1;
  ctx.lineJoin = 'round';
  ctx.beginPath();
  for (let i = 0; i <= xs.length; i++) {
    const k = i % xs.length;
    const px = pad + ((xs[k] - xMin) / xSpan) * pw;
    const py = pad + ph - ((ys[k] - yMin) / ySpan) * ph;
    if (i === 0) ctx.moveTo(px, py); else ctx.lineTo(px, py);
  }
  ctx.stroke();

  ctx.fillStyle = colors.axis;
  ctx.font = FONT_MONO;
  ctx.fillText(yLabel, pad + pw * 0.5 + 6, pad + 12);
  ctx.textAlign = 'right';
  ctx.fillText(xLabel, pad + pw - 6, pad + ph * 0.5 - 6);
  ctx.textAlign = 'left';
}

function setBadge(id, text, tone = 'ok') {
  const el = document.getElementById(id);
  if (!el) return;
  el.textContent = text;
  el.classList.remove('ok', 'warn', 'err');
  el.classList.add(tone);
}
