/**
 * Probium UI Main Controller — Zero-Build Native ES Module (`ADR-0002`).
 * Features:
 * - Real-time `sim-progress` event listener driving live emerald progress rail
 * - Interactive Time-Playback Scrubber (`Space` Play/Pause, 0% idle CPU when paused!)
 *   synchronizing live SPICE net voltages, wire glows, and MOSFET/Diode ON/OFF state badges
 *   on the schematic in lockstep with the Oscilloscope playhead spine
 * - 100% Real `libngspice` Instruments (Bode, FFT, MC+Tornado, 27-Corner PVT, Curve Tracer,
 *   FMEA, E24 Goal-Seek, SOA+Tj(t), B–H, Deck, Notes)
 * - Native macOS Open File Dialog (`pick_kicad_file`) + Lossless KiCad CST Diff & Sync Gate
 */

import { SchematicCanvas } from './schematic_canvas.js';
import { ScopeCanvas, JEWEL_PALETTE, formatEngUnit } from './scope_canvas.js';
import { renderInstrumentView, escapeHtml } from './instruments.js';

const invoke = (cmd, args = {}) => {
  if (window.__TAURI__ && window.__TAURI__.core) {
    return window.__TAURI__.core.invoke(cmd, args);
  }
  return Promise.reject(new Error('Tauri IPC unavailable'));
};

const listenEvent = (name, handler) => {
  if (window.__TAURI__ && window.__TAURI__.event) {
    window.__TAURI__.event.listen(name, handler);
  }
};

const state = {
  projectTitle: 'RC Filter + NMOS Stage',
  isDemo: true,
  schematic: null,
  issues: [],
  analysis: 'tran',
  stopS: 2.0e-3,
  probedNets: new Set(['vgate', 'vout', 'vin']),
  valueOverrides: new Map(),
  faults: new Map(),
  selectedComp: null,
  knobComp: null,
  knobBaseVal: 1000,
  simSummary: null,
  history: [],
  splitView: true,
  activeTab: 'schematic',
  activeInstrument: null,
  drawerTab: 'console',
  drawerOpen: false,
  modalKind: null,
  undoStack: [],
  redoStack: [],
  // Interactive Time-Playback state (strictly paused = 0% idle CPU!)
  playing: false,
  playFrac: 0.35,
  playTimer: null,
};

// DOM references
const elDemoSelect = document.getElementById('demo-select');
const elBtnRun = document.getElementById('btn-run');
const elBtnSplit = document.getElementById('btn-split');
const elBtnDiff = document.getElementById('btn-diff-sync');
const elUnsyncedCount = document.getElementById('unsynced-count');
const elPaneSch = document.getElementById('pane-schematic');
const elPaneScope = document.getElementById('pane-waveforms');
const elPaneInst = document.getElementById('pane-instrument');
const elSplitDiv = document.getElementById('split-divider');
const elFocusCard = document.getElementById('focus-card');
const elCursorHud = document.getElementById('cursor-hud');
const elScopeLegend = document.getElementById('scope-legend');
const elInspector = document.getElementById('inspector-body');
const elStatusMsg = document.getElementById('status-msg');
const elStatusStats = document.getElementById('status-stats');
const elDrawer = document.getElementById('bottom-drawer');
const elDrawerContent = document.getElementById('drawer-content');
const elModalScrim = document.getElementById('modal-scrim');
const elModalTitle = document.getElementById('modal-title');
const elModalBody = document.getElementById('modal-body');
const elInstDropdown = document.getElementById('instruments-dropdown');
const elProgRail = document.getElementById('progress-rail');
const elProgTask = document.getElementById('progress-task');
const elProgFill = document.getElementById('progress-fill');
const elProgDetail = document.getElementById('progress-detail');
const elPlayBtn = document.getElementById('btn-play-time');
const elPlaySlider = document.getElementById('playback-slider');
const elPlayTime = document.getElementById('playback-time');
const elPlayPills = document.getElementById('playback-state-pills');

// Wire live SPICE progress event listener
let _progHideTimer = null;
listenEvent('sim-progress', (ev) => {
  const p = ev.payload || {};
  clearTimeout(_progHideTimer);
  elProgRail.classList.add('active');
  elProgTask.textContent = p.task || 'SPICE';
  const pct = p.total > 0 ? Math.min(100, Math.round((p.current / p.total) * 100)) : 50;
  elProgFill.style.width = `${pct}%`;
  elProgDetail.textContent = `${p.detail || ''} (${pct}%)`;
  setStatus(`${p.task}: ${p.detail}`);
  if (p.done) {
    _progHideTimer = setTimeout(() => {
      elProgRail.classList.remove('active');
    }, 900);
  }
});

// Initialize Two-Layer GPU Canvas2D surfaces
const schCanvas = new SchematicCanvas(
  document.getElementById('sch-canvas-wrap'),
  document.getElementById('sch-static'),
  document.getElementById('sch-overlay'),
  {
    onSelectComponent: (comp) => selectComponent(comp),
    onHoverComponent: (comp, sx, sy) => updateFocusCard(comp, sx, sy),
    onToggleProbe: (netName) => toggleProbe(netName),
    onDoubleClickComponent: (comp) => {
      selectComponent(comp);
      const inp = document.getElementById('insp-val-input');
      if (inp) { inp.focus(); inp.select(); }
    },
    onAltScrollTune: async (comp, steps) => {
      const cur = state.valueOverrides.get(comp.id) ?? comp.value;
      try {
        const nextVal = await invoke('step_e24_value', { current: cur, steps });
        await applyLocalEdit(comp, nextVal, true);
      } catch (_) {}
    },
  }
);

const scopeCanvas = new ScopeCanvas(
  document.getElementById('scope-canvas-wrap'),
  document.getElementById('scope-static'),
  document.getElementById('scope-overlay'),
  {
    fetchVerticesBin: async (traceName, mode, xMin, xMax, yMin, yMax, widthPx, heightPx, maxBuckets) => {
      const buf = await invoke('get_trace_vertices_bin', {
        traceName, mode, xMin, xMax, yMin, yMax, widthPx, heightPx, maxBuckets,
      });
      return new Float32Array(buf);
    },
    onHoverX: async (xVal) => {
      try {
        const ro = await invoke('sample_cursor_readout', { x: xVal });
        renderCursorHud(ro);
        // Hovering Scope also previews live circuit state on the schematic in real time!
        if (state.simSummary && !state.playing) {
          const span = Math.max(1e-12, state.simSummary.x_max - state.simSummary.x_min);
          const f = Math.max(0, Math.min(1, (xVal - state.simSummary.x_min) / span));
          await applyTimeFrame(f, false);
        }
      } catch (_) {}
    },
  }
);

function setStatus(msg) {
  elStatusMsg.textContent = msg;
}

function syncTraceColors() {
  schCanvas.traceColors.clear();
  const list = [...state.probedNets];
  list.forEach((name, idx) => {
    schCanvas.traceColors.set(name, JEWEL_PALETTE[idx % JEWEL_PALETTE.length]);
  });
  schCanvas.probedNets = new Set(state.probedNets);
  schCanvas.valueOverrides = new Map(state.valueOverrides);
  schCanvas.faults = new Map(state.faults);
}

function updateLayoutVisibility() {
  const isInst = state.activeTab === 'instrument';
  elPaneInst.classList.toggle('hidden', !isInst);
  document.getElementById('playback-bar').style.display = isInst ? 'none' : 'flex';
  if (isInst) {
    elPaneSch.classList.add('hidden');
    elPaneScope.classList.add('hidden');
    elSplitDiv.classList.add('hidden');
  } else if (state.splitView) {
    elPaneSch.classList.remove('hidden');
    elPaneScope.classList.remove('hidden');
    elSplitDiv.classList.remove('hidden');
  } else {
    elPaneSch.classList.toggle('hidden', state.activeTab !== 'schematic');
    elPaneScope.classList.toggle('hidden', state.activeTab !== 'waveforms');
    elSplitDiv.classList.add('hidden');
  }
  elBtnSplit.classList.toggle('active', state.splitView && !isInst);

  document.querySelectorAll('#doc-tabs .doc-tab').forEach((btn) => {
    btn.classList.toggle('active', btn.dataset.tab === state.activeTab);
  });

  queueMicrotask(() => {
    schCanvas.resize();
    scopeCanvas.resize();
  });
}

// ============================================================================
// Synchronized Time-Playback & Live Schematic State Visualization
// ============================================================================
async function applyTimeFrame(frac, syncSlider = true) {
  state.playFrac = Math.max(0, Math.min(1, frac));
  if (syncSlider) elPlaySlider.value = String(Math.round(state.playFrac * 1000));
  scopeCanvas.playheadFrac = state.playFrac;
  scopeCanvas.renderOverlay();

  try {
    const frame = await invoke('sample_time_frame', { frac: state.playFrac });
    elPlayTime.textContent = `t = ${frame.x_formatted}`;
    schCanvas.nodeVoltages = new Map(Object.entries(frame.net_voltages || {}));
    schCanvas.componentStates.clear();
    const pills = [];
    for (const c of frame.components || []) {
      schCanvas.componentStates.set(c.reference, c);
      if (c.state_tag.startsWith('ON') || c.state_tag === 'CUTOFF' || c.state_tag === 'FWD·ON' || c.state_tag === 'CHRG' || c.state_tag === 'DISCH') {
        const isOn = c.state_tag.startsWith('ON') || c.state_tag === 'FWD·ON' || c.state_tag === 'CHRG';
        pills.push(`<span class="state-pill" style="color:${isOn ? 'var(--emerald-bright)' : 'var(--ink-3)'};border-color:${isOn ? 'var(--seam-emerald)' : 'var(--seam)'}">${escapeHtml(c.reference)}: ${escapeHtml(c.state_tag)}</span>`);
      }
    }
    elPlayPills.innerHTML = pills.slice(0, 3).join('');
    schCanvas.renderOverlay();
  } catch (_) {}
}

function stopPlayback() {
  state.playing = false;
  clearTimeout(state.playTimer);
  state.playTimer = null;
  elPlayBtn.textContent = '▶ Play States';
  elPlayBtn.classList.remove('active');
}

function togglePlayback() {
  if (!state.simSummary) return;
  if (state.playing) {
    stopPlayback();
    return;
  }
  state.playing = true;
  elPlayBtn.textContent = '⏸ Pause';
  elPlayBtn.classList.add('active');
  const tick = async () => {
    if (!state.playing) return;
    const next = (state.playFrac + 0.015) % 1.0;
    await applyTimeFrame(next, true);
    if (state.playing) {
      state.playTimer = setTimeout(tick, 48); // Bounded playback step — stops immediately on pause!
    }
  };
  tick();
}

elPlayBtn.addEventListener('click', () => { elPlayBtn.blur(); togglePlayback(); });
elPlaySlider.addEventListener('input', (e) => {
  stopPlayback();
  applyTimeFrame(Number(e.target.value) / 1000, false);
});

async function loadDemoById(demoId) {
  stopPlayback();
  setStatus(`Loading ${demoId}…`);
  const payload = await invoke('load_demo', { demoId });
  applyLoadedProject(payload);
  await runSimulation();
}

async function loadLocalProject(path) {
  stopPlayback();
  setStatus(`Opening ${path}…`);
  try {
    const payload = await invoke('load_project', { path });
    applyLoadedProject(payload);
    await runSimulation();
  } catch (err) {
    setStatus(`Open failed: ${err}`);
  }
}

function applyLoadedProject(payload) {
  state.projectTitle = payload.title;
  state.isDemo = payload.is_demo;
  state.schematic = payload.schematic;
  state.issues = payload.issues || [];
  state.analysis = payload.default_analysis || 'tran';
  state.stopS = payload.default_stop_s || 2e-3;
  state.probedNets = new Set(payload.default_probes || []);
  state.valueOverrides.clear();
  state.faults.clear();
  state.undoStack = [];
  state.redoStack = [];
  state.selectedComp = null;

  document.querySelectorAll('#analysis-seg .seg-btn').forEach((b) => {
    b.classList.toggle('active', b.dataset.analysis === state.analysis);
  });

  const tunable = state.schematic.components.find((c) => c.reference.startsWith('R') || c.reference.startsWith('C'));
  bindBenchKnob(tunable || null);

  syncTraceColors();
  schCanvas.setDocument(state.schematic);
  document.getElementById('tool-bias').classList.toggle('active', schCanvas.biasMap);
  document.getElementById('btn-bias-toggle').classList.toggle('active', schCanvas.biasMap);
  renderAuditPanel();
  renderProbePanel();
  updateUnsyncedBadge();
  if (tunable) selectComponent(tunable);
}

function bindBenchKnob(comp) {
  state.knobComp = comp;
  const lbl = document.getElementById('knob-target-label');
  const ro = document.getElementById('knob-val-readout');
  const slider = document.getElementById('bench-knob-slider');
  if (!comp) {
    lbl.textContent = 'None';
    ro.textContent = '—';
    return;
  }
  lbl.textContent = comp.reference;
  ro.textContent = state.valueOverrides.get(comp.id) ?? comp.value;
  slider.value = '0';
  state.knobBaseVal = parseSimpleNumeric(comp.value);
}

function parseSimpleNumeric(s) {
  const m = String(s).trim().match(/^([0-9.]+)\s*([pnuµmkM]?)/);
  if (!m) return 1000;
  const num = parseFloat(m[1]);
  const mult = { p: 1e-12, n: 1e-9, u: 1e-6, 'µ': 1e-6, m: 1e-3, '': 1, k: 1e3, M: 1e6 }[m[2]] || 1;
  return num * mult;
}

async function runSimulation() {
  if (!state.schematic) return;
  stopPlayback();
  elBtnRun.disabled = true;
  setStatus('Simulating in isolated libngspice worker…');
  const overridesObj = {};
  for (const [id, v] of state.valueOverrides.entries()) overridesObj[id] = v;
  const faultsObj = {};
  for (const [id, f] of state.faults.entries()) faultsObj[id] = f;

  try {
    const summary = await invoke('run_simulation', {
      args: {
        analysis: state.analysis,
        stop_s: state.stopS,
        f_start_hz: 10.0,
        f_stop_hz: 1e6,
        value_overrides: overridesObj,
        faults: faultsObj,
        scope_probe_nets: [],
        gshunt: null,
      },
    });
    await applySimulationSummary(summary, false);
  } catch (err) {
    setStatus(`Simulation error: ${err}`);
    elDrawer.classList.add('open');
    state.drawerOpen = true;
    elDrawerContent.textContent = `SIMULATION ERROR:\n${err}`;
  } finally {
    elBtnRun.disabled = false;
  }
}

async function applySimulationSummary(summary, isWarm) {
  state.simSummary = summary;
  schCanvas.nodeVoltages = new Map(Object.entries(summary.node_dc_voltages || {}));
  syncTraceColors();
  schCanvas.renderStatic();
  await scopeCanvas.setSummary(summary, state.probedNets);
  renderScopeLegend();
  renderWatchStrip();
  renderDrawerContent();
  // Immediately inspect a live mid-pulse time slice so active ON/OFF badges & voltages light up!
  await applyTimeFrame(state.playFrac, true);

  document.getElementById('warm-ms-badge').textContent = `${summary.elapsed_ms.toFixed(1)} ms`;
  document.getElementById('lint-count').textContent = `(${summary.lint_findings.length})`;
  elStatusStats.textContent = `${summary.point_count} pts · ${summary.elapsed_ms.toFixed(1)} ms`;
  setStatus(isWarm ? `Warm alterparam re-sim (${summary.elapsed_ms.toFixed(1)} ms)` : `Completed ${summary.plot_name} in ${summary.elapsed_ms.toFixed(1)} ms`);

  if (!isWarm) {
    state.history.unshift({
      id: state.history.length + 1,
      time: new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' }),
      analysis: state.analysis.toUpperCase(),
      ms: summary.elapsed_ms.toFixed(1),
      pts: summary.point_count,
    });
    if (state.history.length > 8) state.history.pop();
    renderHistoryPanel();
  }

  if (state.activeTab === 'instrument' && state.activeInstrument && ['fft', 'soa', 'deck'].includes(state.activeInstrument)) {
    renderInstrumentView(state.activeInstrument, document.getElementById('instrument-root'), state, instApi);
  }
}

async function applyLocalEdit(comp, newVal, tryWarm) {
  const prev = state.valueOverrides.get(comp.id) ?? comp.value;
  if (prev === newVal) return;
  state.undoStack.push({ comp, prev, next: newVal });
  state.redoStack = [];

  if (newVal === comp.value) state.valueOverrides.delete(comp.id);
  else state.valueOverrides.set(comp.id, newVal);

  syncTraceColors();
  updateUnsyncedBadge();
  schCanvas.renderStatic();
  schCanvas.renderOverlay();
  if (state.selectedComp && state.selectedComp.id === comp.id) selectComponent(comp);
  if (state.knobComp && state.knobComp.id === comp.id) {
    document.getElementById('knob-val-readout').textContent = newVal;
  }

  if (tryWarm && state.simSummary) {
    try {
      const summary = await invoke('warm_tune_component', { reference: comp.reference, newValue: newVal });
      await applySimulationSummary(summary, true);
      return;
    } catch (_) {}
  }
  await runSimulation();
}

function updateUnsyncedBadge() {
  const n = state.valueOverrides.size;
  elUnsyncedCount.textContent = String(n);
  elBtnDiff.classList.toggle('btn-amber', n > 0);
}

async function toggleProbe(netName) {
  if (state.probedNets.has(netName)) state.probedNets.delete(netName);
  else state.probedNets.add(netName);
  syncTraceColors();
  schCanvas.renderStatic();
  schCanvas.renderOverlay();
  renderProbePanel();
  if (state.simSummary) {
    await scopeCanvas.setSummary(state.simSummary, state.probedNets);
    renderScopeLegend();
    renderWatchStrip();
  }
}

function selectComponent(comp) {
  state.selectedComp = comp;
  schCanvas.selectedCompId = comp ? comp.id : null;
  schCanvas.renderOverlay();
  if (comp && (comp.reference.startsWith('R') || comp.reference.startsWith('C') || comp.reference.startsWith('L'))) {
    bindBenchKnob(comp);
  }
  renderInspector(comp);
}

function updateFocusCard(comp, sx, sy) {
  if (!comp) {
    elFocusCard.classList.remove('visible');
    return;
  }
  const val = state.valueOverrides.get(comp.id) ?? comp.value;
  const live = schCanvas.componentStates.get(comp.reference);
  document.getElementById('fc-ref').textContent = comp.reference;
  document.getElementById('fc-val').textContent = val;
  const liveTxt = live
    ? `${live.state_tag} · V=${live.v_across.toFixed(2)}V · I=${(live.i_amps * 1000).toFixed(1)}mA · P=${(live.power_w * 1000).toFixed(1)}mW`
    : `${comp.lib_id}`;
  document.getElementById('fc-meta').textContent = liveTxt;

  const wrapRect = document.getElementById('pane-schematic').getBoundingClientRect();
  const left = Math.min(Math.max(12, sx + 18), Math.max(12, wrapRect.width - 250));
  const top = Math.min(Math.max(44, sy - 14), Math.max(44, wrapRect.height - 96));
  elFocusCard.style.left = `${left}px`;
  elFocusCard.style.top = `${top}px`;
  elFocusCard.classList.add('visible');
}

function renderAuditPanel() {
  const el = document.getElementById('step-audit-list');
  const badge = document.getElementById('audit-badge');
  if (!state.issues.length) {
    badge.textContent = 'Ready';
    badge.className = 'step-badge ok';
    el.innerHTML = `<div style="color:var(--emerald-bright);font-size:11px">✓ All components pass 16-class schema check.</div>`;
    return;
  }
  const blocking = state.issues.filter((i) => i.severity === 'RequiredBeforeRun').length;
  badge.textContent = blocking ? `${blocking} Blocking` : `${state.issues.length} Info`;
  badge.className = `step-badge ${blocking ? 'err' : 'warn'}`;
  el.innerHTML = state.issues
    .slice(0, 6)
    .map((iss) => `
      <div class="list-row" data-jump-comp="${iss.component}">
        <span class="mono" style="font-weight:700;color:${iss.severity === 'RequiredBeforeRun' ? 'var(--crimson)' : 'var(--amber)'}">${escapeHtml(iss.reference)}</span>
        <span style="color:var(--ink-2);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1">${escapeHtml(iss.field)}</span>
      </div>`)
    .join('');
  el.querySelectorAll('[data-jump-comp]').forEach((row) => {
    row.addEventListener('click', () => {
      const comp = state.schematic.components[Number(row.dataset.jumpComp)];
      if (comp) selectComponent(comp);
    });
  });
}

function renderProbePanel() {
  const el = document.getElementById('step-probe-list');
  const nets = (state.schematic ? state.schematic.nets : []).filter((n) => !n.is_ground && !n.name.startsWith('Net_'));
  document.getElementById('probe-count-badge').textContent = String(state.probedNets.size);
  el.innerHTML = nets
    .map((n) => {
      const active = state.probedNets.has(n.name);
      const col = schCanvas.traceColors.get(n.name) || '#4F6057';
      return `<div class="list-row ${active ? 'selected' : ''}" data-probe-net="${escapeHtml(n.name)}">
        <span style="display:flex;align-items:center;gap:7px">
          <span class="swatch" style="background:${col}"></span>
          <span class="mono">V(${escapeHtml(n.name)})</span>
        </span>
        <span style="font-size:10px;color:${active ? 'var(--emerald-bright)' : 'var(--ink-4)'}">${active ? 'ON' : 'OFF'}</span>
      </div>`;
    })
    .join('');
  el.querySelectorAll('[data-probe-net]').forEach((row) => {
    row.addEventListener('click', () => toggleProbe(row.dataset.probeNet));
  });
}

function renderHistoryPanel() {
  const el = document.getElementById('step-history-list');
  document.getElementById('history-badge').textContent = String(state.history.length);
  el.innerHTML = state.history
    .map((h) => `<div class="list-row">
      <span class="mono" style="color:var(--ink-1)">#${h.id} ${h.analysis}</span>
      <span class="mono" style="color:var(--ink-3)">${h.ms} ms</span>
    </div>`)
    .join('');
}

function renderScopeLegend() {
  if (!state.simSummary) { elScopeLegend.innerHTML = ''; return; }
  elScopeLegend.innerHTML = scopeCanvas.visibleTraces
    .map((tr) => {
      const isM = scopeCanvas.muted.has(tr.name);
      const isS = scopeCanvas.solo === tr.name;
      return `<div class="signal-chip ${isM ? 'muted' : ''} ${isS ? 'solo' : ''}" data-trace="${escapeHtml(tr.name)}">
        <div class="sc-top">
          <span class="sc-name"><span class="swatch" style="background:${tr.color}"></span><span class="mono">${escapeHtml(tr.name)}</span></span>
          <span class="sc-actions">
            <button class="sc-mini ${isS ? 'on-s' : ''}" data-solo="${escapeHtml(tr.name)}" title="DAW Solo">S</button>
            <button class="sc-mini ${isM ? 'on-m' : ''}" data-mute="${escapeHtml(tr.name)}" title="Mute">M</button>
          </span>
        </div>
        <div class="sc-stats mono">
          <span>Max ${escapeHtml(tr.summary.max_formatted)}</span>
          <span>Vpp ${escapeHtml(tr.summary.vpp_formatted)}</span>
        </div>
      </div>`;
    })
    .join('');

  elScopeLegend.querySelectorAll('[data-solo]').forEach((btn) => {
    btn.addEventListener('click', (e) => { e.stopPropagation(); scopeCanvas.toggleSolo(btn.dataset.solo); renderScopeLegend(); });
  });
  elScopeLegend.querySelectorAll('[data-mute]').forEach((btn) => {
    btn.addEventListener('click', (e) => { e.stopPropagation(); scopeCanvas.toggleMute(btn.dataset.mute); renderScopeLegend(); });
  });
}

function renderWatchStrip() {
  const strip = document.getElementById('watch-strip');
  if (!state.simSummary || !scopeCanvas.visibleTraces.length) {
    strip.classList.remove('has-items');
    return;
  }
  strip.classList.add('has-items');
  strip.innerHTML = scopeCanvas.visibleTraces
    .slice(0, 5)
    .map((tr) => `<span class="watch-chip mono">
      <span class="swatch" style="background:${tr.color}"></span>
      <strong>${escapeHtml(tr.name)}</strong>
      <span style="color:var(--ink-3)">RMS</span> ${escapeHtml(tr.summary.rms_formatted)}
      <span style="color:var(--ink-3)">Vpp</span> ${escapeHtml(tr.summary.vpp_formatted)}
    </span>`)
    .join('');
}

function renderCursorHud(ro) {
  const parts = ro.values
    .filter(([name]) => state.probedNets.size === 0 || state.probedNets.has(name))
    .slice(0, 3)
    .map(([name, _v, fmt]) => `${escapeHtml(name)} ${escapeHtml(fmt)}`)
    .join(' · ');
  elCursorHud.innerHTML = `<span style="color:var(--emerald-bright);font-weight:700">${escapeHtml(ro.x_formatted)}</span> · <span style="color:var(--ink-1)">${parts}</span>`;
}

function renderInspector(comp) {
  if (!comp) {
    elInspector.innerHTML = `<div style="color:var(--ink-3);padding:8px">Click any component on the schematic to inspect values, models, and fault states.</div>`;
    return;
  }
  const curVal = state.valueOverrides.get(comp.id) ?? comp.value;
  const isUnsynced = state.valueOverrides.has(comp.id);
  const fault = state.faults.get(comp.id) || 'NORMAL';
  const tol = (comp.properties && comp.properties.Tolerance) || '1%';
  const pwr = (comp.properties && comp.properties.Power_Rating) || '0.25W';

  elInspector.innerHTML = `
    <div class="step-card" style="padding:10px;display:flex;flex-direction:column;gap:9px">
      <div style="display:flex;justify-content:space-between;align-items:center">
        <div>
          <strong style="font-size:14px">${escapeHtml(comp.reference)}</strong>
          ${isUnsynced ? '<span class="unsynced-dot" title="Modified locally — press ⌥↵ to Diff & Sync"></span>' : ''}
          <div style="font-size:10.5px;color:var(--ink-3)">${escapeHtml(comp.lib_id)}</div>
        </div>
        <span class="step-badge mono">${escapeHtml(comp.uuid.slice(0, 8))}</span>
      </div>

      <div class="field-group">
        <label class="field-label"><span>Value (SI / RKM / Math)</span><span class="mono" style="color:var(--emerald-bright)">⌥+Scroll E24</span></label>
        <input id="insp-val-input" class="eng-input" value="${escapeHtml(curVal)}" />
      </div>

      <div style="display:flex;gap:5px">
        <button id="insp-e24-dn" class="btn-ghost mono" style="flex:1;justify-content:center">− E24</button>
        <button id="insp-e24-up" class="btn-ghost mono" style="flex:1;justify-content:center">+ E24</button>
        <button id="insp-reset" class="btn-ghost" title="Revert to KiCad baseline">↺</button>
      </div>

      <div style="display:grid;grid-template-columns:1fr 1fr;gap:6px">
        <div class="knob-box"><span style="color:var(--ink-3);font-size:10px">Tolerance</span><strong class="mono">${escapeHtml(tol)}</strong></div>
        <div class="knob-box"><span style="color:var(--ink-3);font-size:10px">Power Rating</span><strong class="mono">${escapeHtml(pwr)}</strong></div>
      </div>

      <div class="field-group">
        <span class="field-label"><span>Non-Destructive Fault Injection</span></span>
        <div class="seg-group" style="width:100%">
          <button class="seg-btn ${fault === 'NORMAL' ? 'active' : ''}" data-fault="NORMAL" style="flex:1">Normal</button>
          <button class="seg-btn ${fault === 'OPEN' ? 'active' : ''}" data-fault="OPEN" style="flex:1">OPEN</button>
          <button class="seg-btn ${fault === 'SHORT' ? 'active' : ''}" data-fault="SHORT" style="flex:1">SHORT</button>
        </div>
      </div>
    </div>

    <div class="step-card" style="padding:10px;display:flex;flex-direction:column;gap:7px">
      <span class="field-label"><span>Curated SPICE Model Search</span><span class="mono">16 Verified</span></span>
      <input id="model-search-input" class="eng-input" placeholder="e.g. nmos 60v, schottky 40v" />
      <div id="model-search-results" style="display:flex;flex-direction:column;gap:4px"></div>
    </div>`;

  const inp = document.getElementById('insp-val-input');
  inp.addEventListener('keydown', async (e) => {
    if (e.key === 'Enter' && e.altKey) {
      e.preventDefault();
      await applyLocalEdit(comp, inp.value.trim(), true);
      openDiffGate();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      await applyLocalEdit(comp, inp.value.trim(), true);
    }
  });

  document.getElementById('insp-e24-dn').addEventListener('click', async () => {
    const next = await invoke('step_e24_value', { current: inp.value, steps: -1 }).catch(() => null);
    if (next) await applyLocalEdit(comp, next, true);
  });
  document.getElementById('insp-e24-up').addEventListener('click', async () => {
    const next = await invoke('step_e24_value', { current: inp.value, steps: 1 }).catch(() => null);
    if (next) await applyLocalEdit(comp, next, true);
  });
  document.getElementById('insp-reset').addEventListener('click', async () => {
    await applyLocalEdit(comp, comp.value, true);
  });

  elInspector.querySelectorAll('[data-fault]').forEach((btn) => {
    btn.addEventListener('click', async () => {
      const m = btn.dataset.fault;
      if (m === 'NORMAL') state.faults.delete(comp.id);
      else state.faults.set(comp.id, m);
      syncTraceColors();
      schCanvas.renderStatic();
      schCanvas.renderOverlay();
      renderInspector(comp);
      await runSimulation();
    });
  });

  const mInp = document.getElementById('model-search-input');
  const runModelSearch = async () => {
    const models = await invoke('search_models', { query: mInp.value || '' });
    document.getElementById('model-search-results').innerHTML = models
      .slice(0, 5)
      .map((m) => `<div class="list-row" data-pick-model="${escapeHtml(m.name)}">
        <div>
          <strong class="mono">${escapeHtml(m.name)}</strong>
          <div style="font-size:10px;color:var(--ink-3)">${escapeHtml(m.summary)}</div>
        </div>
      </div>`)
      .join('');
    document.querySelectorAll('[data-pick-model]').forEach((row) => {
      row.addEventListener('click', () => applyLocalEdit(comp, row.dataset.pickModel, false));
    });
  };
  mInp.addEventListener('input', runModelSearch);
  runModelSearch();
}

function renderDrawerContent() {
  if (!state.simSummary) return;
  if (state.drawerTab === 'console') {
    elDrawerContent.textContent = state.simSummary.console_log || 'ngspice completed cleanly with zero warnings.';
  } else if (state.drawerTab === 'measurements') {
    elDrawerContent.textContent = state.simSummary.traces
      .map((t) => `${t.name.padEnd(16)} min=${t.min_formatted.padEnd(11)} max=${t.max_formatted.padEnd(11)} rms=${t.rms_formatted.padEnd(11)} vpp=${t.vpp_formatted}`)
      .join('\n');
  } else {
    const f = state.simSummary.lint_findings;
    elDrawerContent.textContent = f.length
      ? f.map((x) => `[${x.severity}] ${x.reference}: ${x.headline}\n    ${x.explanation}`).join('\n\n')
      : '✓ Plain-English Circuit Linter: zero DC anomalies detected.';
  }
}

function openModal(kind, title, html) {
  state.modalKind = kind;
  elModalTitle.textContent = title;
  elModalBody.innerHTML = html;
  elModalScrim.classList.add('open');
  elModalScrim.setAttribute('aria-hidden', 'false');
}

function closeModal() {
  state.modalKind = null;
  elModalScrim.classList.remove('open');
  elModalScrim.setAttribute('aria-hidden', 'true');
}

async function openDiffGate() {
  const patches = [];
  if (state.schematic) {
    for (const [cid, newVal] of state.valueOverrides.entries()) {
      const comp = state.schematic.components[cid];
      if (comp) patches.push({ symbol_uuid: comp.uuid, property_name: 'Value', new_value: newVal });
    }
  }
  if (!patches.length) {
    openModal('diff', 'KiCad Lossless CST Diff & Sync Gate', `
      <p style="color:var(--ink-2)">No un-synced local value overrides pending. Tune any component with <strong>⌥+Scroll</strong>, the <strong>Live Bench Knob</strong>, or the <strong>Properties Inspector</strong> first.</p>`);
    return;
  }
  const preview = await invoke('preview_kicad_diff', { patches });
  const diffHtml = preview.diff
    .map((l) => `<div class="diff-line ${l.kind === 'Added' ? 'add' : l.kind === 'Removed' ? 'rem' : 'ctx'}">${l.kind === 'Added' ? '+' : l.kind === 'Removed' ? '-' : ' '} ${escapeHtml(l.text)}</div>`)
    .join('');

  openModal('diff', 'KiCad Lossless CST Diff & Sync Gate', `
    <div style="font-size:11px;color:var(--ink-2)">Target: <span class="mono">${escapeHtml(preview.target_file)}</span> · Backup stored strictly in <span class="mono">.probio/backups/</span></div>
    <div style="background:var(--p0-canvas);border:1px solid var(--seam);border-radius:6px;padding:8px;max-height:280px;overflow:auto">${diffHtml}</div>
    <div style="display:flex;justify-content:flex-end;gap:8px">
      <button id="diff-cancel" class="btn-ghost">Cancel</button>
      <button id="diff-apply" class="btn-run">Write Surgical CST Patch</button>
    </div>`);
  document.getElementById('diff-cancel').addEventListener('click', closeModal);
  document.getElementById('diff-apply').addEventListener('click', async () => {
    const msg = await invoke('apply_kicad_diff', { patches });
    state.valueOverrides.clear();
    updateUnsyncedBadge();
    syncTraceColors();
    schCanvas.renderStatic();
    closeModal();
    setStatus(msg);
  });
}

function openCommandPalette() {
  const items = [
    { label: 'Run Simulation', hint: '⌘↵', run: () => runSimulation() },
    { label: 'Play / Pause Circuit States', hint: 'Space', run: () => togglePlayback() },
    { label: 'Toggle 50/50 Split View', hint: '⌘\\', run: () => { state.splitView = !state.splitView; state.activeTab = 'schematic'; updateLayoutVisibility(); } },
    { label: 'Open KiCad File… (macOS Finder)', hint: 'File', run: () => pickAndOpenKicad() },
    { label: 'Open KiCad Diff & Sync Gate', hint: '⌥↵', run: () => openDiffGate() },
    { label: 'SPICE Instrument: Bode / AC Sweep', hint: '.ac', run: () => openInstrument('bode', 'Bode / AC') },
    { label: 'SPICE Instrument: PDN Target Impedance Z(f)', hint: 'Z(f)', run: () => openInstrument('pdn', 'PDN Z(f)') },
    { label: 'SPICE Instrument: Monte Carlo & Tornado', hint: 'MC', run: () => openInstrument('mc', 'Monte Carlo') },
    { label: 'SPICE Instrument: 27-Corner PVT Matrix', hint: 'PVT', run: () => openInstrument('pvt', 'PVT Matrix') },
    { label: 'SPICE Instrument: Multi-Device Curve Tracer', hint: '.dc', run: () => openInstrument('curve', 'Curve Tracer') },
    { label: 'SPICE Instrument: Automated FMEA Sweep', hint: 'FMEA', run: () => openInstrument('fmea', 'FMEA Sweep') },
    { label: 'SPICE Instrument: E24 Goal-Seek Optimizer', hint: 'OPT', run: () => openInstrument('opt', 'Goal-Seek') },
    { label: 'SPICE Instrument: FFT Spectrum & THD', hint: 'FFT', run: () => openInstrument('fft', 'FFT Spectrum') },
    { label: 'SPICE Instrument: SOA Stress & Thermal Tj(t)', hint: 'SOA', run: () => openInstrument('soa', 'SOA & Thermal') },
    { label: 'SPICE Instrument: Nonlinear Magnetic B–H Core', hint: 'B–H', run: () => openInstrument('bh', 'Magnetic B–H') },
    { label: 'Load Demo: Buck Converter (12 V → 5 V)', hint: 'Demo', run: () => { elDemoSelect.value = 'buck-12v-5v'; loadDemoById('buck-12v-5v'); } },
    { label: 'Load Demo: 2nd-Order RLC Active Filter', hint: 'Demo', run: () => { elDemoSelect.value = 'rlc-bode'; loadDemoById('rlc-bode'); } },
  ];

  openModal('cmdk', 'Command Palette (⌘K)', `
    <input id="cmdk-input" class="eng-input" placeholder="Type command, SPICE instrument, or circuit…" />
    <div id="cmdk-list" style="display:flex;flex-direction:column;gap:4px"></div>`);
  const inp = document.getElementById('cmdk-input');
  const listEl = document.getElementById('cmdk-list');
  const render = () => {
    const q = inp.value.toLowerCase();
    const filt = items.filter((it) => it.label.toLowerCase().includes(q));
    listEl.innerHTML = filt
      .map((it, i) => `<div class="list-row" data-ci="${i}"><span>${escapeHtml(it.label)}</span><span class="kbd">${escapeHtml(it.hint)}</span></div>`)
      .join('');
    listEl.querySelectorAll('[data-ci]').forEach((row) => {
      row.addEventListener('click', () => { closeModal(); filt[Number(row.dataset.ci)].run(); });
    });
  };
  inp.addEventListener('input', render);
  render();
  inp.focus();
}

async function openSettingsModal() {
  const env = await invoke('get_environment').catch(() => ({}));
  openModal('settings', 'Settings & Toolchain Doctor (⌘,)', `
    <div class="knob-box mono" style="font-size:11px;gap:6px">
      <div class="knob-row"><span>libngspice</span><span style="color:var(--emerald-bright)">${escapeHtml(env.libngspice_path || 'Not found')}</span></div>
      <div class="knob-row"><span>kicad-cli</span><span>${escapeHtml(env.kicad_cli_path || 'Native parser')}</span></div>
      <div class="knob-row"><span>sim-worker</span><span>${escapeHtml(env.worker_bin_path || 'Auto')}</span></div>
    </div>
    <label class="list-row"><span>Reduced Motion (0 ms transitions)</span><input id="set-rm" type="checkbox" ${document.body.classList.contains('reduced-motion') ? 'checked' : ''} /></label>
    <label class="list-row"><span>High Contrast Seams &amp; Typography</span><input id="set-hc" type="checkbox" ${document.body.classList.contains('high-contrast') ? 'checked' : ''} /></label>
    <label class="list-row"><span>Compact Row Density</span><input id="set-cd" type="checkbox" ${document.body.classList.contains('compact-density') ? 'checked' : ''} /></label>`);
  document.getElementById('set-rm').addEventListener('change', (e) => document.body.classList.toggle('reduced-motion', e.target.checked));
  document.getElementById('set-hc').addEventListener('change', (e) => document.body.classList.toggle('high-contrast', e.target.checked));
  document.getElementById('set-cd').addEventListener('change', (e) => document.body.classList.toggle('compact-density', e.target.checked));
}

function openShortcutsModal() {
  openModal('shortcuts', 'Canonical Probium Keyboard Shortcuts (?)', `
    <table class="data-table mono">
      <tbody>
        <tr><td>⌘↵ / F5</td><td>Run SPICE Simulation</td></tr>
        <tr><td>Space</td><td>Play / Pause Live Circuit State Animation</td></tr>
        <tr><td>⌘\\</td><td>Toggle 50/50 Split View (Schematic + Scope)</td></tr>
        <tr><td>⌥+Scroll</td><td>Live E24 Warm-Worker Component Tune</td></tr>
        <tr><td>V / B / L / F</td><td>Probe Mode / Bias Map / Signal Flow / Auto-Fit</td></tr>
        <tr><td>W / [</td><td>Baseline Wipe Curtain / Pop Zoom History</td></tr>
        <tr><td>⌥↵</td><td>Open Lossless KiCad CST Diff &amp; Sync Gate</td></tr>
        <tr><td>⌘K / ⌘, / ?</td><td>Command Palette / Settings / Shortcuts</td></tr>
        <tr><td>⌘Z / ⇧⌘Z</td><td>Universal Undo / Redo</td></tr>
        <tr><td>Esc</td><td>9-Level Strict Peel Stack</td></tr>
      </tbody>
    </table>`);
}

const instApi = {
  runBodeSpice: (fStartHz, fStopHz) => invoke('run_bode_spice', { fStartHz, fStopHz }),
  runFftSpice: (window) => invoke('run_fft_spice', { window, stopS: 4.0e-3 }),
  runPdnSpice: (railNet, zTargetOhm) => invoke('run_pdn_cmd', { railNet, zTargetOhm }),
  runMonteCarlo: (runs) => invoke('run_monte_carlo_suite', { runs }),
  runPvt: () => invoke('run_pvt_suite'),
  runCurveTracer: (modelName) => invoke('run_curve_tracer_spice', { modelName }),
  runElectroThermal: (reference, packageName, tAmbientC) =>
    invoke('run_electro_thermal_cmd', { reference, package: packageName, tAmbientC }),
  runFmea: () => invoke('run_fmea_spice'),
  runGoalSeek: (reference, targetV) => invoke('run_goal_seek_spice', { reference, targetV }),
  computeBhLoop: (hPeak, airGapMm) => invoke('compute_bh_loop', { hPeak, airGapMm }),
  injectFaultAndView: async (compId, mode) => {
    state.faults.clear();
    state.faults.set(compId, mode);
    state.activeTab = 'schematic';
    state.splitView = true;
    updateLayoutVisibility();
    syncTraceColors();
    schCanvas.renderStatic();
    schCanvas.renderOverlay();
    await runSimulation();
  },
  applyOptimizedValue: async (reference, newVal) => {
    const comp = state.schematic && state.schematic.components.find((c) => c.reference === reference);
    if (!comp) return;
    state.activeTab = 'schematic';
    state.splitView = true;
    updateLayoutVisibility();
    await applyLocalEdit(comp, newVal, false);
  },
};

function openInstrument(kind, title) {
  stopPlayback();
  elInstDropdown.classList.remove('open');
  state.activeInstrument = kind;
  state.activeTab = 'instrument';
  const tabEl = document.getElementById('active-instrument-tab');
  tabEl.style.display = 'inline-flex';
  tabEl.textContent = title;
  updateLayoutVisibility();
  renderInstrumentView(kind, document.getElementById('instrument-root'), state, instApi);
}

async function pickAndOpenKicad() {
  try {
    const chosen = await invoke('pick_kicad_file');
    if (chosen) {
      await loadLocalProject(chosen);
    }
  } catch (err) {
    setStatus(`File picker error: ${err}`);
  }
}

// ============================================================================
// UI Event Bindings, Resizers & Canonical 9-Level Esc Stack
// ============================================================================
elDemoSelect.addEventListener('change', () => loadDemoById(elDemoSelect.value));
elBtnRun.addEventListener('click', () => { elBtnRun.blur(); runSimulation(); });
elBtnSplit.addEventListener('click', () => {
  state.splitView = !state.splitView;
  if (state.activeTab === 'instrument') state.activeTab = 'schematic';
  updateLayoutVisibility();
});
elBtnDiff.addEventListener('click', openDiffGate);
document.getElementById('btn-cmdk').addEventListener('click', openCommandPalette);
document.getElementById('btn-settings').addEventListener('click', openSettingsModal);
document.getElementById('btn-shortcuts').addEventListener('click', openShortcutsModal);
document.getElementById('btn-modal-close').addEventListener('click', closeModal);
elModalScrim.addEventListener('click', (e) => { if (e.target === elModalScrim) closeModal(); });
document.getElementById('btn-open-local').addEventListener('click', pickAndOpenKicad);

document.querySelectorAll('#analysis-seg .seg-btn').forEach((btn) => {
  btn.addEventListener('click', () => {
    state.analysis = btn.dataset.analysis;
    document.querySelectorAll('#analysis-seg .seg-btn').forEach((b) => b.classList.toggle('active', b === btn));
    runSimulation();
  });
});

document.querySelectorAll('#doc-tabs .doc-tab').forEach((btn) => {
  btn.addEventListener('click', () => {
    const t = btn.dataset.tab;
    if (t === 'instruments-trigger') {
      elInstDropdown.classList.toggle('open');
      return;
    }
    elInstDropdown.classList.remove('open');
    state.activeTab = t;
    if (t === 'schematic' || t === 'waveforms') state.splitView = false;
    updateLayoutVisibility();
  });
});

elInstDropdown.querySelectorAll('[data-inst]').forEach((btn) => {
  btn.addEventListener('click', () => openInstrument(btn.dataset.inst, btn.firstChild.textContent));
});

let _knobBusy = false;
document.getElementById('bench-knob-slider').addEventListener('input', async (e) => {
  if (!state.knobComp || _knobBusy) return;
  const norm = Number(e.target.value) / 100;
  const val = state.knobBaseVal * Math.pow(10, norm);
  const formatted = formatEngUnit(val, '').trim();
  _knobBusy = true;
  try {
    await applyLocalEdit(state.knobComp, formatted, true);
  } finally {
    _knobBusy = false;
  }
});

document.getElementById('tool-select').addEventListener('click', () => {
  schCanvas.mode = 'select';
  document.getElementById('tool-select').classList.add('active');
  document.getElementById('tool-probe').classList.remove('active');
});
document.getElementById('tool-probe').addEventListener('click', () => {
  schCanvas.mode = 'probe';
  document.getElementById('tool-probe').classList.add('active');
  document.getElementById('tool-select').classList.remove('active');
});
const toggleBias = () => {
  schCanvas.biasMap = !schCanvas.biasMap;
  document.getElementById('tool-bias').classList.toggle('active', schCanvas.biasMap);
  document.getElementById('btn-bias-toggle').classList.toggle('active', schCanvas.biasMap);
  schCanvas.renderOverlay();
};
document.getElementById('tool-bias').addEventListener('click', toggleBias);
document.getElementById('btn-bias-toggle').addEventListener('click', toggleBias);
document.getElementById('btn-flow-toggle').addEventListener('click', () => {
  schCanvas.signalFlow = !schCanvas.signalFlow;
  document.getElementById('btn-flow-toggle').classList.toggle('active', schCanvas.signalFlow);
  schCanvas.renderOverlay();
});
document.getElementById('tool-fit-sch').addEventListener('click', () => schCanvas.fitToView());
document.getElementById('btn-fit').addEventListener('click', () => {
  schCanvas.fitToView();
  if (state.simSummary) scopeCanvas.setSummary(state.simSummary, state.probedNets);
});
document.getElementById('scope-fit-btn').addEventListener('click', () => {
  if (state.simSummary) scopeCanvas.setSummary(state.simSummary, state.probedNets);
});
document.getElementById('scope-cursor-btn').addEventListener('click', (e) => {
  scopeCanvas.cursorsEnabled = !scopeCanvas.cursorsEnabled;
  e.currentTarget.classList.toggle('active', scopeCanvas.cursorsEnabled);
  scopeCanvas.renderOverlay();
});
document.getElementById('scope-wipe-btn').addEventListener('click', (e) => {
  scopeCanvas.wipeEnabled = !scopeCanvas.wipeEnabled;
  e.currentTarget.classList.toggle('active', scopeCanvas.wipeEnabled);
  scopeCanvas.renderOverlay();
});
document.getElementById('scope-pop-zoom').addEventListener('click', () => scopeCanvas.popZoom());
document.getElementById('btn-popout').addEventListener('click', () => {
  invoke('open_popout_window', { tab: state.activeTab }).catch(() => {});
});

document.getElementById('btn-collapse-left').addEventListener('click', () => {
  document.getElementById('dock-left').classList.toggle('dock-collapsed');
  queueMicrotask(() => { schCanvas.resize(); scopeCanvas.resize(); });
});
document.getElementById('btn-collapse-right').addEventListener('click', () => {
  document.getElementById('dock-right').classList.toggle('dock-collapsed');
  queueMicrotask(() => { schCanvas.resize(); scopeCanvas.resize(); });
});

function wireSash(sashId, cssVar, side, defaultPx) {
  const sash = document.getElementById(sashId);
  sash.addEventListener('dblclick', () => {
    document.documentElement.style.setProperty(cssVar, `${defaultPx}px`);
    queueMicrotask(() => { schCanvas.resize(); scopeCanvas.resize(); });
  });
  sash.addEventListener('pointerdown', (e) => {
    sash.classList.add('dragging');
    sash.setPointerCapture(e.pointerId);
    const onMove = (ev) => {
      const w = side === 'left' ? ev.clientX : window.innerWidth - ev.clientX;
      const clamped = Math.max(168, Math.min(420, w));
      document.documentElement.style.setProperty(cssVar, `${clamped}px`);
      schCanvas.resize();
      scopeCanvas.resize();
    };
    const onUp = () => {
      sash.classList.remove('dragging');
      sash.removeEventListener('pointermove', onMove);
      sash.removeEventListener('pointerup', onUp);
    };
    sash.addEventListener('pointermove', onMove);
    sash.addEventListener('pointerup', onUp);
  });
}
wireSash('sash-left', '--dock-left-w', 'left', 256);
wireSash('sash-right', '--dock-right-w', 'right', 274);

document.querySelectorAll('[data-drawer-open]').forEach((btn) => {
  btn.addEventListener('click', () => {
    const tab = btn.dataset.drawerOpen;
    if (state.drawerOpen && state.drawerTab === tab) {
      state.drawerOpen = false;
      elDrawer.classList.remove('open');
    } else {
      state.drawerTab = tab;
      state.drawerOpen = true;
      elDrawer.classList.add('open');
      renderDrawerContent();
    }
    queueMicrotask(() => { schCanvas.resize(); scopeCanvas.resize(); });
  });
});
document.querySelectorAll('[data-drawer]').forEach((btn) => {
  btn.addEventListener('click', () => {
    state.drawerTab = btn.dataset.drawer;
    document.querySelectorAll('[data-drawer]').forEach((b) => b.classList.toggle('active', b === btn));
    renderDrawerContent();
  });
});
document.getElementById('btn-close-drawer').addEventListener('click', () => {
  state.drawerOpen = false;
  elDrawer.classList.remove('open');
  queueMicrotask(() => { schCanvas.resize(); scopeCanvas.resize(); });
});

window.addEventListener('keydown', async (e) => {
  if (e.isComposing) return;
  const inInput = e.target.tagName === 'INPUT' || e.target.tagName === 'TEXTAREA' || e.target.tagName === 'SELECT';

  if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') { e.preventDefault(); runSimulation(); return; }
  if (e.key === 'F5') { e.preventDefault(); runSimulation(); return; }
  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'k') { e.preventDefault(); openCommandPalette(); return; }
  if ((e.metaKey || e.ctrlKey) && e.key === ',') { e.preventDefault(); openSettingsModal(); return; }
  if ((e.metaKey || e.ctrlKey) && e.key === '\\') { e.preventDefault(); elBtnSplit.click(); return; }
  if (e.altKey && e.key === 'Enter') { e.preventDefault(); openDiffGate(); return; }

  if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'z' && !inInput) {
    e.preventDefault();
    if (e.shiftKey) {
      const entry = state.redoStack.pop();
      if (entry) { await applyLocalEdit(entry.comp, entry.next, true); setStatus(`Redid: ${entry.comp.reference} → ${entry.next}`); }
    } else {
      const entry = state.undoStack.pop();
      if (entry) {
        if (entry.prev === entry.comp.value) state.valueOverrides.delete(entry.comp.id);
        else state.valueOverrides.set(entry.comp.id, entry.prev);
        state.redoStack.push(entry);
        syncTraceColors();
        updateUnsyncedBadge();
        schCanvas.renderStatic();
        if (state.selectedComp && state.selectedComp.id === entry.comp.id) selectComponent(entry.comp);
        setStatus(`Undid: ${entry.comp.reference} → ${entry.prev}`);
        runSimulation();
      }
    }
    return;
  }

  if (e.key === 'Escape') {
    if (state.playing) { stopPlayback(); return; }
    if (state.modalKind) { closeModal(); return; }
    if (elInstDropdown.classList.contains('open')) { elInstDropdown.classList.remove('open'); return; }
    if (elFocusCard.classList.contains('visible')) { elFocusCard.classList.remove('visible'); return; }
    if (schCanvas.mode !== 'select') { document.getElementById('tool-select').click(); return; }
    if (scopeCanvas.wipeEnabled) { document.getElementById('scope-wipe-btn').click(); return; }
    if (state.selectedComp) { selectComponent(null); return; }
    return;
  }

  if (inInput) return;
  if (e.code === 'Space') { e.preventDefault(); togglePlayback(); return; }
  const k = e.key.toLowerCase();
  if (k === 'b') toggleBias();
  else if (k === 'l') document.getElementById('btn-flow-toggle').click();
  else if (k === 'v') document.getElementById('tool-probe').click();
  else if (k === 'f') document.getElementById('btn-fit').click();
  else if (k === 'w') document.getElementById('scope-wipe-btn').click();
  else if (k === '[') scopeCanvas.popZoom();
  else if (e.key === '?') openShortcutsModal();
});

window.addEventListener('resize', () => {
  schCanvas.resize();
  scopeCanvas.resize();
});

(async function boot() {
  try {
    const env = await invoke('get_environment');
    document.getElementById('status-engine').textContent = env.libngspice_path ? 'libngspice-44' : 'degraded';
  } catch (_) {}
  updateLayoutVisibility();
  await loadDemoById('rc-mosfet');
})();
