/**
 * Probio workbench controller (native ES modules, no build step).
 * Wires the schematic, scope, inspector, instruments and dialogs together.
 * Interaction rules (camera, wheel, keys, saved layout) live in interaction.js; visual rules in tokens.css.
 */

import { deviceHtml, deviceOf, updateDevice, wireDevice, withSetting } from './device_panel.js';
import { createChannelDetails, detailsHtml } from './channel_details.js';
import { createScopeFind } from './scope_find.js';
import { whatMoved } from './waveform_analysis.js';
import { SchematicCanvas } from './schematic_canvas.js';
import { ScopeCanvas, activeTracePalette, decodeBinaryPlotBuffer, formatEngUnit } from './scope_canvas.js';
import { signalInputs, supplyRows } from './circuit_summary.js';
import { isUnnamedNet, loadPrefs, savePrefs, shortcutFor } from './interaction.js';
import { forgetProject, loadSession, markOpened, restoreView, saveView } from './session.js';
import { isOtherUnit, marksInside, netPlaces, partAfter, partToward } from './design_map.js';
import { compareRuns, keepRun, stretches, thumbnail } from './run_compare.js';
import { INSTRUMENT_GROUPS, instrumentName } from './instrument_catalog.js';
import { renderInstrumentView, withReadings } from './instruments.js';
import { escapeHtml, getSchematicNets, parseEngNumber, repaintPlots, table } from './instrument_kit.js';
import { boardVerdict, countToAct, describeChanges, renderChecks } from './checks.js';
import { dropHtml, dropsByPin, loadsHtml, parseAmps, suppliesOf } from './chip_loads.js';
import { createAssumptions } from './assumptions.js';
import { createLimitsPanel, scopeLimitLines, tally } from './limits.js';
import { workOut } from './value_math.js';
import { createBoardView } from './board_view.js';
import { createBoardWires } from './board_wires.js';
import { createKicadLink } from './kicad_link.js';
import { createCircuitAnswers, effects } from './circuit_answers.js';
import { createMarks } from './circuit_marks.js';
import { asFinding, createFindings } from './findings.js';
import { createFixList } from './fix_list.js';
import { createStart, isFirstLaunch } from './start.js';
import { closePickList, installPickLists } from './pick_list.js';
import { reviewIsCurrent } from './review_view.js';
import { powerTreeHtml } from './power_tree.js';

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

// Layout and preferences survive a restart. Pop-out windows read them but never write.
const isPopout = new URLSearchParams(window.location.search).has('popout');
let layoutRestored = false; // nothing is saved until the saved layout has been applied
function remember(patch) {
  if (layoutRestored && !isPopout) savePrefs(localStorage, patch);
}

const THEMES = ['obsidian', 'graphite', 'light'];

const state = {
  demos: [],
  themeIdx: 0,
  projectTitle: '',
  projectPath: null,
  demoId: null,
  isDemo: true,
  schematic: null,
  issues: [],
  readiness: null,
  analysis: 'tran',
  stopS: 2.0e-3,
  acStartHz: 10.0,
  acStopHz: 1e6,
  uic: false,
  showUnnamedNets: false,
  probedNets: new Set(),
  netColorSlots: new Map(), // probed net -> palette index
  pinnedCallouts: [],
  valueOverrides: new Map(),
  propertyPatches: new Map(), // cid -> Map<propName, value> (e.g. Sim.Name, Sim.Pins from Pin Mapper)
  faults: new Map(),
  mcuFirmwareNames: new Map(),
  mcuFirmwarePaths: new Map(), // where each came from, for the next time the project is opened
  potWipers: new Map(),
  senses: new Map(), // cid -> { temp: 30 }, what sensors measure
  switchStates: new Map(),
  diffProbes: [],
  virtualStimuli: [],
  decodeActive: false,
  selectedComp: null,
  focusLockedComp: null,
  knobBaseVal: 1000,
  inspOpen: { mcu: true, params: true, bypass: true, meta: true, model: null }, // model null = auto by component class
  simSummary: null,
  history: [],
  pinnedCandidateId: null,
  viewMode: 'bench', // 'bench' | 'split' | 'analysis'
  dockTab: 'scope',  // 'scope' | 'instrument' | 'limits' | 'linter' | 'changes' | 'console'
  activeInstrument: null,
  activeRail: 'probes',
  inspectorPinned: false,
  splitFraction: null, // schematic share of Split view, null = 50/50
  channelsCollapsed: false,
  modalKind: null,
  undoStack: [], // { name, undo(), redo(), ... }, newest last
  redoStack: [],
  before: null, // the circuit and plot as they were before the last change
  simRunning: false,
  runToken: 0, // bumped by every run, stop and project load; a result with an older token is dropped
  liveMode: false,
  liveState: 'stopped', // 'stopped' | 'running' | 'frozen'
  liveSimTimeS: 0,
  liveLoopToken: 0,
  liveNodeVoltages: {},
  liveTimer: null,
  gshunt: null,
  energyLedgerOpen: false,
  loadRefs: new Set(),
  uiScale: 1,
  playing: false,
  playFrac: 0.35,
  playTimer: null,
  calcKind: 'rc_filter',
};

// DOM references
const elDemoSelect = document.getElementById('demo-select');
const elProjDirtyDot = document.getElementById('proj-dirty-dot');
const elSimRange = document.getElementById('sim-range-input');
const elBtnUic = document.getElementById('btn-uic-toggle');
const elBtnLiveMode = document.getElementById('btn-live-mode');
const elBtnLiveFreeze = document.getElementById('btn-live-freeze');
const elBtnRun = document.getElementById('btn-run');
const elBtnRunLabel = document.getElementById('btn-run-label');
const elRunProgFill = document.getElementById('run-progress-fill');
const elBtnDiff = document.getElementById('btn-diff-sync');
const elUnsyncedCount = document.getElementById('unsynced-count');
const elCenterCol = document.getElementById('center-col');
const elPaneSch = document.getElementById('pane-schematic');
const elPaneScope = document.getElementById('pane-waveforms');
const elSplitDiv = document.getElementById('split-divider');
const elFocusCard = document.getElementById('focus-card');
const elCursorHud = document.getElementById('cursor-hud');
const elScopeLegend = document.getElementById('scope-legend');
const elScopeControls = document.getElementById('scope-controls');
const elScopeMoreMenu = document.getElementById('scope-more-menu');
const elInspector = document.getElementById('inspector-body');
const elInspTitle = document.getElementById('insp-header-title');
const elStatusMsg = document.getElementById('status-msg');
const elStatusStats = document.getElementById('status-stats');
const elStatusActivity = document.getElementById('status-activity');
const elStatusDot = document.getElementById('status-dot');
const elReadTimeVal = document.getElementById('read-time-val');
const elReadSolveVal = document.getElementById('read-solve-val');
const elModalScrim = document.getElementById('modal-scrim');
const elModalTitle = document.getElementById('modal-title');
const elModalBody = document.getElementById('modal-body');
const elPlayBar = document.getElementById('playback-bar');
const elPlayBtn = document.getElementById('btn-play-time');
const elPlaySlider = document.getElementById('playback-slider');
const elPlayPills = document.getElementById('playback-state-pills');
const elCtxMenu = document.getElementById('ctx-menu');
const elInlineEditor = document.getElementById('inline-val-editor');
const elInlineInput = document.getElementById('ive-input');
const elEnergyLedger = document.getElementById('energy-ledger');
const elSpiceErrBanner = document.getElementById('spice-err-banner');
const elStatusCoords = document.getElementById('status-coords');
const elDropScrim = document.getElementById('drop-scrim');

function restoreCanvasFocus() {
  if (document.activeElement && document.activeElement !== document.body && typeof document.activeElement.blur === 'function') {
    document.activeElement.blur();
  }
}

let _ctxCloseTimer = null;
function hideContextMenu(immediate = false) {
  if (_ctxCloseTimer) { clearTimeout(_ctxCloseTimer); _ctxCloseTimer = null; }
  if (elCtxMenu.classList.contains('hidden')) return;
  if (immediate) {
    elCtxMenu.classList.remove('closing');
    elCtxMenu.classList.add('hidden');
    elCtxMenu.innerHTML = '';
    return;
  }
  elCtxMenu.classList.add('closing');
  _ctxCloseTimer = setTimeout(() => {
    _ctxCloseTimer = null;
    elCtxMenu.classList.remove('closing');
    elCtxMenu.classList.add('hidden');
    elCtxMenu.innerHTML = '';
  }, 110);
}

function showContextMenu(x, y, html, wireFn) {
  if (_ctxCloseTimer) { clearTimeout(_ctxCloseTimer); _ctxCloseTimer = null; }
  elCtxMenu.classList.remove('closing');
  closeTopMenus(true);
  elCtxMenu.innerHTML = html;
  elCtxMenu.classList.remove('hidden');
  elCtxMenu.style.left = `${Math.max(8, Math.min(window.innerWidth - 224, x))}px`;
  elCtxMenu.style.top = `${Math.max(8, Math.min(window.innerHeight - 260, y))}px`;
  if (wireFn) wireFn(elCtxMenu);
  const r = elCtxMenu.getBoundingClientRect();
  if (r.right > window.innerWidth - 8) elCtxMenu.style.left = `${Math.max(8, window.innerWidth - r.width - 8)}px`;
  if (r.bottom > window.innerHeight - 8) elCtxMenu.style.top = `${Math.max(8, window.innerHeight - r.height - 8)}px`;
}

function applyUiScale(scale) {
  state.uiScale = scale;
  remember({ uiScale: scale });
  document.documentElement.style.zoom = String(scale);
  syncMenuCheckmarks();
}

/** Smart 1-2-5 numeric nudge with Shift (10×) and Alt (0.1×) modifiers & seamless unit rollover! */
function nudge125Value(val, dir, { shift = false, alt = false } = {}) {
  const v = Math.abs(val) > 1e-18 ? val : 1e-6;
  const sign = v < 0 ? -1 : 1;
  const abs = Math.abs(v);
  const exp = Math.floor(Math.log10(abs));
  const base = Math.pow(10, exp);
  const mant = abs / base;
  if (shift) {
    return sign * (dir > 0 ? abs * 10 : abs / 10);
  }
  if (alt) {
    const step = base * 0.1;
    return sign * Math.max(1e-15, Number((abs + dir * step).toPrecision(4)));
  }
  const ladder = [1, 2, 5, 10];
  let idx = 0;
  for (let i = 0; i < ladder.length; i++) {
    if (mant >= ladder[i] * 0.999) idx = i;
  }
  if (dir > 0) {
    const nextIdx = idx + 1;
    return sign * (nextIdx >= ladder.length ? 2 * base * 10 : ladder[nextIdx] * base);
  }
  if (mant > ladder[idx] * 1.01) return sign * ladder[idx] * base;
  return sign * (idx === 0 ? 5 * base * 0.1 : ladder[idx - 1] * base);
}

function attachNumericNudge(inputEl, { onCommit, useE24 = false } = {}) {
  if (!inputEl) return;
  const stepHandler = async (dir, ev) => {
    const raw = inputEl.value.trim();
    if (!raw || raw.includes('..')) return;
    if (useE24) {
      const steps = ev.shiftKey ? dir * 12 : dir;
      const next = await invoke('step_e24_value', { current: raw, steps }).catch(() => null);
      if (next) {
        inputEl.value = next;
        if (onCommit) onCommit(next);
      }
      return;
    }
    const cur = parseEngNumber(raw, NaN);
    if (!Number.isFinite(cur) || cur <= 0) return;
    const nextNum = nudge125Value(cur, dir, { shift: ev.shiftKey, alt: ev.altKey });
    const formatted = formatSpiceSafeVal(nextNum);
    inputEl.value = formatted;
    if (onCommit) onCommit(formatted);
  };
  inputEl.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowUp' || e.key === 'ArrowDown') {
      e.preventDefault();
      stepHandler(e.key === 'ArrowUp' ? 1 : -1, e);
    }
  });
  inputEl.addEventListener('wheel', (e) => {
    if (document.activeElement !== inputEl) return;
    e.preventDefault();
    stepHandler(e.deltaY < 0 ? 1 : -1, e);
  }, { passive: false });
}

function setActivity(text, busy) {
  elStatusActivity.textContent = text;
  elStatusActivity.style.color = busy ? 'var(--amber)' : '';
  elStatusDot.className = `st-dot ${busy ? 'warn' : ''}`;
}

function setStatus(msg) {
  elStatusMsg.textContent = msg;
}

// Non-intrusive Studio Toast Feedback Stack (auto-dismiss + optional inline Undo action)
let _canvasPotTimer = null;
function showToast(message, { tone = 'ok', actionLabel = null, onAction = null, durationMs = 2600 } = {}) {
  const stack = document.getElementById('toast-stack');
  if (!stack || !message) return;
  while (stack.children.length >= 3) stack.firstElementChild.remove();
  const el = document.createElement('div');
  el.className = `studio-toast ${tone}`;
  const span = document.createElement('span');
  span.textContent = message;
  el.appendChild(span);
  if (actionLabel && onAction) {
    const btn = document.createElement('button');
    btn.className = 'toast-action';
    btn.textContent = actionLabel;
    btn.addEventListener('click', () => { dismiss(); onAction(); });
    el.appendChild(btn);
  }
  let dismissed = false;
  const dismiss = () => {
    if (dismissed) return;
    dismissed = true;
    el.classList.add('closing');
    setTimeout(() => el.remove(), 140);
  };
  stack.appendChild(el);
  setTimeout(dismiss, durationMs);
}

// Custom Studio Tooltip System (350ms open delay, 0ms instant-switch between neighbors, parses `(⌘K)` keycaps)
(function initStudioTooltips() {
  const tipEl = document.getElementById('studio-tooltip');
  if (!tipEl) return;
  let showTimer = null;
  let warmUntil = 0;
  let activeEl = null;

  function renderTip(el) {
    const raw = el.getAttribute('data-tip') || '';
    if (!raw) return;
    const m = /^(.*?)\s+\(([^()]{1,12})\)\s*$/.exec(raw);
    if (m && /[⌘⌥⇧⌃]|^F\d+$|^Esc$|^[A-Z?\[\]]$/.test(m[2].trim())) {
      tipEl.innerHTML = `<span>${escapeHtml(m[1].trim())}</span><span class="tip-kbd">${escapeHtml(m[2].trim())}</span>`;
    } else {
      tipEl.textContent = raw;
    }
    tipEl.classList.remove('hidden');
    const r = el.getBoundingClientRect();
    const tw = tipEl.offsetWidth || 160;
    const th = tipEl.offsetHeight || 26;
    let x = Math.round(r.left + r.width * 0.5 - tw * 0.5);
    let y = Math.round(r.bottom + 7);
    if (y + th > window.innerHeight - 10) y = Math.round(r.top - th - 7);
    x = Math.max(8, Math.min(window.innerWidth - tw - 8, x));
    y = Math.max(8, y);
    tipEl.style.left = `${x}px`;
    tipEl.style.top = `${y}px`;
    warmUntil = performance.now() + 450;
  }

  function hideTip() {
    clearTimeout(showTimer);
    showTimer = null;
    activeEl = null;
    tipEl.classList.add('hidden');
  }

  document.addEventListener('pointerover', (e) => {
    const target = e.target?.closest?.('[title], [data-tip]');
    if (!target) { hideTip(); return; }
    if (target.hasAttribute('title')) {
      const t = target.getAttribute('title');
      if (t) target.setAttribute('data-tip', t);
      target.removeAttribute('title');
    }
    if (!target.getAttribute('data-tip') || target === activeEl) return;
    clearTimeout(showTimer);
    activeEl = target;
    const delay = performance.now() < warmUntil ? 0 : 350;
    if (delay === 0) renderTip(target);
    else showTimer = setTimeout(() => { if (activeEl === target) renderTip(target); }, delay);
  }, true);

  document.addEventListener('pointerout', (e) => {
    if (!activeEl) return;
    const next = e.relatedTarget?.closest?.('[title], [data-tip]');
    if (next === activeEl) return;
    hideTip();
  }, true);
  document.addEventListener('pointerdown', hideTip, true);
  window.addEventListener('blur', hideTip);
})();

let _moreMenuCloseTimer = null;
function closeTopMenus(immediate = false) {
  document.getElementById('scope-more-btn')?.classList.remove('on');
  if (!elScopeMoreMenu || elScopeMoreMenu.classList.contains('hidden')) return;
  if (_moreMenuCloseTimer) { clearTimeout(_moreMenuCloseTimer); _moreMenuCloseTimer = null; }
  if (immediate) {
    elScopeMoreMenu.classList.remove('closing');
    elScopeMoreMenu.classList.add('hidden');
    return;
  }
  elScopeMoreMenu.classList.add('closing');
  _moreMenuCloseTimer = setTimeout(() => {
    _moreMenuCloseTimer = null;
    elScopeMoreMenu.classList.remove('closing');
    elScopeMoreMenu.classList.add('hidden');
  }, 110);
}

let _segThumbRaf = null;
function scheduleSyncSegmentedThumbs(root = document) {
  if (_segThumbRaf != null) cancelAnimationFrame(_segThumbRaf);
  _segThumbRaf = requestAnimationFrame(() => {
    _segThumbRaf = null;
    syncSegmentedThumbs(root);
  });
}

function syncSegmentedThumbs(root = document) {
  const containers = root.querySelectorAll('.seg, .view-switch');
  containers.forEach((seg) => {
    const active = seg.querySelector('button.on');
    if (!active || active.offsetWidth === 0) return;
    let thumb = seg.querySelector(':scope > .seg-thumb');
    if (!thumb) {
      thumb = document.createElement('span');
      thumb.className = 'seg-thumb';
      thumb.setAttribute('aria-hidden', 'true');
      seg.prepend(thumb);
      seg.classList.add('has-thumb');
    }
    thumb.style.width = `${active.offsetWidth}px`;
    thumb.style.transform = `translateX(${active.offsetLeft}px)`;
  });
}

/**
 * Show a reading. After a run (`from` is what it was) it counts to the new number and is tinted for a moment;
 * while a waveform plays it just changes.
 */
function showReading(el, to, unit, from = NaN) {
  const text = (v) => formatEngUnit(v, unit, 3);
  const next = text(to);
  const start = el._reading ?? from; // carry on from a count still under way
  cancelAnimationFrame(el._readingRaf);
  el._reading = null;
  if (!Number.isFinite(from) || !Number.isFinite(to) || text(start) === next) {
    if (el.textContent !== next) el.textContent = next;
    return;
  }
  el.classList.remove('val-flash');
  void el.offsetWidth;
  el.classList.add('val-flash');
  if (document.hidden || document.body.classList.contains('reduced-motion')) { el.textContent = next; return; }
  const t0 = performance.now();
  const step = (now) => {
    const p = Math.min(1, Math.max(0, now - t0) / 220);
    if (p === 1) { el._reading = null; el.textContent = next; return; }
    el._reading = start + (to - start) * (1 - (1 - p) ** 3);
    el.textContent = text(el._reading);
    el._readingRaf = requestAnimationFrame(step);
  };
  step(t0);
}

/** Refuse what is in a text box: shake it and leave the text selected, ready to be typed over. */
function shakeInput(el) {
  el.classList.remove('refused');
  void el.offsetWidth;
  el.classList.add('refused');
  el.addEventListener('animationend', () => el.classList.remove('refused'), { once: true });
}

/** Copy text and say so next to where it came from (`at` is a rectangle in the window). */
async function copyText(text, at) {
  try {
    await navigator.clipboard.writeText(text);
  } catch (_) {
    // Without clipboard permission the older way still works from a key press or click.
    const box = Object.assign(document.createElement('textarea'), { value: text, className: 'off-screen' });
    document.body.append(box);
    box.select();
    const done = document.execCommand('copy');
    box.remove();
    if (!done) { setStatus('Couldn’t copy'); return; }
  }
  sayCopied(text, at);
}

function sayCopied(text, at) {
  setStatus(`Copied ${text}`);
  document.getElementById('copied-note')?.remove();
  if (!at) return;
  const note = Object.assign(document.createElement('div'), { id: 'copied-note', textContent: 'Copied' });
  document.body.append(note);
  note.style.left = `${Math.max(4, Math.min(innerWidth - note.offsetWidth - 4, at.left + at.width / 2 - note.offsetWidth / 2))}px`;
  note.style.top = `${Math.max(4, at.top - note.offsetHeight - 4)}px`;
  setTimeout(() => note.remove(), 900);
}

function syncMenuCheckmarks() {
  const leftOpen = !document.getElementById('dock-left').classList.contains('collapsed');
  const rightOpen = !document.getElementById('dock-right').classList.contains('collapsed');
  document.getElementById('sash-left')?.classList.toggle('hidden', !leftOpen);
  document.getElementById('sash-right')?.classList.toggle('hidden', !rightOpen || document.getElementById('dock-right').classList.contains('floating'));

  document.querySelectorAll('#activity-rail .rail-btn[data-rail]').forEach((b) => {
    b.classList.toggle('on', leftOpen && b.dataset.rail === state.activeRail);
  });

  const ckUic = document.getElementById('ck-uic');
  if (ckUic) ckUic.textContent = state.uic ? '✓' : '';
  const ckWipe = document.getElementById('ck-wipe');
  if (ckWipe) ckWipe.textContent = scopeCanvas.wipeEnabled ? '✓' : '';
  const ckCh = document.getElementById('ck-channels');
  if (ckCh) ckCh.textContent = state.channelsCollapsed ? '' : '✓';
  document.getElementById('btn-pin-right')?.classList.toggle('on', state.inspectorPinned);
  remember({
    leftOpen, activeRail: state.activeRail, inspectorPinned: state.inspectorPinned, channelsCollapsed: state.channelsCollapsed,
  });
}

function applyTheme(name) {
  const idx = THEMES.indexOf(name);
  state.themeIdx = idx >= 0 ? idx : 0;
  document.documentElement.dataset.theme = THEMES[state.themeIdx];
  if (state.modalKind !== 'cmdk') remember({ theme: THEMES[state.themeIdx] }); // palette previews are not a choice
  syncMenuCheckmarks();
  syncTraceColors();
  repaintPlots();
  schCanvas.renderStatic();
  schCanvas.renderOverlay();
  boardView.canvas?.setMode(boardView.canvas.mode);
  if (state.simSummary) {
    scopeCanvas.refreshVertices(state.probedNets).then(renderScopeLegend);
  } else {
    scopeCanvas.renderStatic();
    scopeCanvas.renderOverlay();
  }
}

function syncRunBeacon(progressFrac = 0) {
  elBtnRun.classList.remove('running', 'live-frozen');
  const liveOn = state.liveState !== 'stopped';
  elBtnLiveMode.classList.toggle('on', liveOn);
  elBtnLiveMode.classList.toggle('btn-live-active', state.liveState === 'running');
  const liveLbl = document.getElementById('btn-live-label');
  if (liveLbl) liveLbl.textContent = liveOn ? 'Stop Live' : 'Live';

  if (state.liveState === 'running') {
    elBtnLiveFreeze.classList.remove('hidden');
    elBtnLiveFreeze.textContent = '⏸ Pause';
    elBtnLiveFreeze.classList.remove('on');
  } else if (state.liveState === 'frozen') {
    elBtnLiveFreeze.classList.remove('hidden');
    elBtnLiveFreeze.textContent = '▶ Resume';
    elBtnLiveFreeze.classList.add('on');
  } else {
    elBtnLiveFreeze.classList.add('hidden');
  }

  if (state.simRunning) {
    elBtnRun.classList.add('running');
    elBtnRunLabel.textContent = '■ Stop';
    elRunProgFill.style.transform = `scaleX(${Math.max(0.15, Math.min(1, progressFrac))})`;
  } else {
    elBtnRunLabel.textContent = '▶ Run';
    elRunProgFill.style.transform = 'scaleX(0)';
  }

  // Show Trigger/Roll controls during Live, and compact batch scrub bar during batch TRAN
  document.getElementById('scope-trig-grp')?.classList.toggle('hidden', !liveOn);
  document.getElementById('scope-batch-scrub')?.classList.toggle('hidden', liveOn || state.analysis === 'op');
  syncMenuCheckmarks();
}

/** Switch to a newer version of the open schematic, keeping probes, camera and selection. */
function adoptSchematic({ schematic, issues, readiness }) {
  state.schematic = schematic;
  state.issues = issues || [];
  state.readiness = readiness || null;
  schCanvas.updateDocument(schematic);
  renderSheetCrumbs();
  syncTraceColors();
  schCanvas.invalidateStaticCache();
  if (state.selectedComp) selectComponent(schematic.components.find((c) => c.uuid === state.selectedComp.uuid && c.reference === state.selectedComp.reference) || null);
  schCanvas.renderStatic();
  schCanvas.renderOverlay();
  renderPhysicsReview();
  renderProbePanel();
}

listenEvent('kicad-schematic-reloaded', async (ev) => {
  const payload = ev.payload;
  if (!payload || !payload.schematic) return;
  // Preserve active probes, diff probes, scope zoom/lanes, virtual stimuli, camera & cursor position!
  const savedXMin = scopeCanvas.xMin;
  const savedXMax = scopeCanvas.xMax;
  const savedUserZoom = scopeCanvas.userZoomedX;
  const savedPlayFrac = state.playFrac;
  adoptSchematic(payload);
  setStatus(`${payload.title} changed in KiCad. Reloading…`);
  await runSimulation({ silentHistory: true, afterKicadSave: true });
  if (savedUserZoom && savedXMax > savedXMin) {
    scopeCanvas.xMin = savedXMin;
    scopeCanvas.xMax = savedXMax;
    scopeCanvas.userZoomedX = true;
    scopeCanvas._projectFromActiveData();
    scopeCanvas.renderStatic();
    scopeCanvas.renderOverlay();
  }
  if (Number.isFinite(savedPlayFrac)) applyTimeFrame(savedPlayFrac, true);
});

listenEvent('sim-progress', (ev) => {
  const p = ev.payload || {};
  const frac = p.total > 0 ? Math.min(1, p.current / p.total) : 0.5;
  const pct = Math.round(frac * 100);
  if (state.simRunning) elRunProgFill.style.transform = `scaleX(${Math.max(0.15, frac)})`;
  setStatus(p.done ? `${p.task} done` : p.total === 100 ? `${p.task}: ${p.current} %` : p.total > 2 ? `${p.task}: ${p.current} of ${p.total}` : `${p.task}…`);
  elStatusMsg.title = p.detail || '';
  setActivity(p.done ? 'Idle' : `Solving (${pct}%)`, !p.done);
  const instTabBtn = document.getElementById('active-instrument-tab');
  if (instTabBtn && p.task && !/^Simulation$/i.test(p.task)) {
    instTabBtn.classList.toggle('tab-running', !p.done);
  }
});

// Value scrubs run one at a time: each step must start from the value the previous one produced.
let _valueScrubQueue = Promise.resolve();
let _scrubOrigin = null; // { comp, value } when the current value drag began; also marks its undo entry
function queueValueScrub(job) {
  _valueScrubQueue = _valueScrubQueue.then(job).catch(() => {});
  return _valueScrubQueue;
}

let start = null; // the card of the first launch
let fixes = null; // the collected fixes, see `fix_list.js`
let findings = null; // the pins of the design review, once there is a board view to draw them on

const schCanvas = new SchematicCanvas(
  document.getElementById('sch-canvas-wrap'),
  document.getElementById('sch-static'),
  document.getElementById('sch-overlay'),
  {
    onDrawn: () => findings?.position(),
    onSelectComponent: (comp, sx, sy) => {
      selectComponent(comp);
      if (comp) {
        state.focusLockedComp = comp;
        updateFocusCard(comp, sx, sy, true);
      } else {
        state.focusLockedComp = null;
        elFocusCard.classList.remove('visible', 'locked');
      }
      document.getElementById('btn-clear-spotlight').classList.toggle('hidden', schCanvas.spotlightCompId == null);
    },
    onHoverComponent: (comp, sx, sy) => {
      syncChannelHoverForComponent(comp);
      if (state.focusLockedComp) return;
      updateFocusCard(comp, sx, sy, false);
    },
    onToggleProbe: (netName) => toggleProbe(netName),
    onOpenSheet: (path) => openSheet(path),
    onSelectSheet: (box) => {
      const { badges } = marksInside(box.path, schCanvas.stressBadges, (id) => compById(id)?.sheet_path || '/');
      const problems = badges.length ? ` · check ${badges.map((b) => b.reference).join(', ')}` : '';
      setStatus(`Sheet ${box.name}${problems} · double-click to open`);
    },
    onSelectNet: (netName) => {
      selectComponent(null);
      if (!netName) return;
      schCanvas.clearSpotlight();
      showNetInInspector(netName);
      const v = schCanvas.nodeVoltages.get(netName);
      const hint = state.probedNets.has(netName) ? 'Delete removes its probe' : 'double-click to probe, or V for Probe mode';
      setStatus(`Net ${netName}${Number.isFinite(v) ? ` · ${formatEngUnit(v, 'V')}` : ''} · ${hint}`);
    },
    onScrubBegin: (comp) => {
      _scrubOrigin = { comp, value: state.valueOverrides.get(comp.id) ?? comp.value };
    },
    onScrubCancel: (comp) => {
      const origin = _scrubOrigin;
      if (origin?.comp !== comp) return;
      queueValueScrub(async () => {
        state.undoStack = state.undoStack.filter((u) => u.gesture !== origin);
        await applyLocalEdit(comp, origin.value, true, { skipHistory: true });
        setStatus(`${comp.reference} back to ${origin.value}`);
      });
    },
    onDoubleClickComponent: (comp, screenX, screenY) => {
      selectComponent(comp);
      if (isSwitchComponent(comp)) {
        toggleInteractiveSwitch(comp);
      } else {
        openInlineValueEditor(comp, screenX, screenY);
      }
    },
    onUnpinCard: (cid) => {
      state.pinnedCallouts = state.pinnedCallouts.filter((x) => x !== cid);
      renderPinnedCalloutsPanel();
      if (state.selectedComp && state.selectedComp.id === cid) renderInspector(state.selectedComp);
    },
    onCursorMove: (wx, wy, netName, voltage) => {
      if (wx == null || wy == null) {
        elStatusCoords.textContent = '';
        return;
      }
      const vTxt = voltage != null && Number.isFinite(voltage) ? ` · ${netName} (${formatEngUnit(voltage, 'V')})` : (netName ? ` · ${netName}` : '');
      elStatusCoords.textContent = `${wx.toFixed(1)}, ${wy.toFixed(1)} mm${vTxt}`;
    },
    onContextMenu: (comp, netName, clientX, clientY) => {
      if (comp && comp.id !== state.selectedComp?.id) selectComponent(comp);
      openSchematicContextMenu(comp, netName, clientX, clientY);
    },
    onHoverNet: (netName) => {
      scopeCanvas.setHoverGhostNet(netName);
    },
    onCreateDiffProbe: (netA, netB) => {
      const expr = `V(${netA}) - V(${netB})`;
      const res = addMath(expr, 0, { netA, netB });
      if (res.ok) {
        setStatus(`Attached differential probe ${expr}`);
        showToast(`Attached differential probe ${expr}`);
      } else {
        setStatus(`Diff probe unavailable: ${res.error || 'run simulation first'}`);
      }
    },
    onExternalDragMove: (payload) => handleSchematicExternalDragMove(payload),
    onExternalDragCancel: () => clearSchematicExternalDrag(),
    onExternalDragDrop: (payload) => handleSchematicExternalDragDrop(payload),
    getPotWiper: (comp) => getPotWiper(comp),
    onToggleSwitchCanvas: (comp) => toggleInteractiveSwitch(comp),
    onDragPotWiper: (comp, wiper, commit = false) => {
      state.potWipers.set(comp.id, wiper);
      const pctEl = document.getElementById('insp-pot-pct');
      const slEl = document.getElementById('insp-pot-slider');
      if (state.selectedComp?.id === comp.id) {
        if (pctEl) pctEl.textContent = `${Math.round(wiper * 100)}%`;
        if (slEl) slEl.value = String(Math.round(wiper * 100));
      }
      invoke('set_pot_wiper', { componentId: comp.id, wiper }).catch(() => {});
      clearTimeout(_canvasPotTimer);
      _canvasPotTimer = setTimeout(() => {
        if (!state.liveMode || state.liveState !== 'running') runSimulation();
      }, commit ? 20 : 90);
    },
    onAttachCurrentClamp: (comp) => {
      const expr = `I(${comp.reference})`;
      const res = addMath(expr);
      if (res.ok) {
        setStatus(`Attached live current clamp ${expr}`);
      } else {
        setStatus(`Current clamp ${expr}: ${res.error}`);
      }
    },
    onAttachPowerClamp: (comp) => {
      const st = schCanvas.componentStates.get(comp.reference);
      const expr = st && st.net_pos && st.net_neg && st.net_neg !== 'GND' && st.net_neg !== '0'
        ? `(V(${st.net_pos}) - V(${st.net_neg})) * I(${comp.reference})`
        : st && st.net_pos
          ? `V(${st.net_pos}) * I(${comp.reference})`
          : `I(${comp.reference})`;
      const res = addMath(expr);
      if (res.ok) {
        setStatus(`Attached instantaneous power trace P(${comp.reference}) = ${expr}`);
      } else {
        setStatus(`Power clamp P(${comp.reference}): ${res.error}`);
      }
    },
    onScrubValueStep: (comp, steps, series) => { const gesture = schCanvas._scrubbingValue ? _scrubOrigin : null; queueValueScrub(async () => {
      const cur = state.valueOverrides.get(comp.id) ?? comp.value;
      const nextVal = await invoke('step_e24_value', { current: cur, steps, series: series || 'E24' });
      scopeCanvas.captureGhostTrail(1600);
      await applyLocalEdit(comp, nextVal, true, { coalesce: true, gesture });
    }); },
    onClickStressBadge: (badge) => {
      if (!badge || !state.simSummary) return;
      const comp = compById(badge.compId);
      if (comp) selectComponent(comp);
      const tViol = badge.violationTimeS;
      if (tViol != null && Number.isFinite(tViol) && state.simSummary.x_max > state.simSummary.x_min) {
        const fullSpan = state.simSummary.x_max - state.simSummary.x_min;
        const frac = Math.max(0, Math.min(1, (tViol - state.simSummary.x_min) / fullSpan));
        const halfWin = Math.max(fullSpan * 0.08, 1e-6);
        scopeCanvas.focusTimeWindow(tViol - halfWin, tViol + halfWin);
        applyTimeFrame(frac, true);
        setStatus(`Jumped to ${badge.reference} peak stress (${badge.reason}) at t = ${formatEngUnit(tViol, 's', 4)}`);
      }
    },
    onClickStimulusBadge: (stim, clientX, clientY) => {
      showContextMenu(clientX, clientY, `
        <div class="ctx-head">Added to ${escapeHtml(stim.net_name)}</div>
        <button class="t-bad ctx-item" data-cx="rem"><span>Remove ${escapeHtml(stim.label)}</span></button>`, (menu) => {
        menu.querySelector('[data-cx="rem"]').addEventListener('click', () => {
          hideContextMenu();
          changeStimulus(stim.id, null);
          setStatus(`Removed ${stim.label} from ${stim.net_name}. ⌘Z brings it back`);
        });
      });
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
    fetchRawWindow: async (xMin, xMax) => {
      try {
        return await invoke('get_plot_raw_traces_bin', {
          maxPoints: 1_000_000,
          xMin: xMin ?? null,
          xMax: xMax ?? null,
        });
      } catch (_) {
        return invoke('get_plot_raw_traces', {
          maxPoints: 2200,
          xMin: xMin ?? null,
          xMax: xMax ?? null,
        });
      }
    },
    onNeedMoreLiveData: () => {
      requestNextLiveChunk();
    },
    onScopeReadout: (ro) => {
      const tEl = document.getElementById('scope-tdiv-val');
      const vEl = document.getElementById('scope-vdiv-val');
      const dEl = document.getElementById('scope-delta-badge');
      const trigB = document.getElementById('scope-trig-badge');
      if (tEl && ro.timePerDiv) tEl.textContent = ro.timePerDiv;
      if (vEl && ro.yPerDiv) vEl.textContent = ro.yLocked ? `${ro.yPerDiv}*` : ro.yPerDiv;
      // Refresh live per-channel V/div readouts inside the Left Channel Strip with zero innerHTML thrash
      elScopeLegend.querySelectorAll('.ch-card[data-chip-trace]').forEach((card) => {
        const scEl = card.querySelector('.ch-scale');
        if (scEl && scopeCanvas.getChannelYPerDiv) {
          scEl.textContent = scopeCanvas.getChannelYPerDiv(card.dataset.chipTrace);
        }
      });
      channelDetails.paint();
      if (dEl) {
        dEl.classList.toggle('hidden', !ro.deltaText);
        if (ro.deltaText) dEl.textContent = ro.deltaText;
      }
      if (trigB && ro.liveActive) {
        const isTrig = ro.liveModeKind === 'trig';
        trigB.textContent = isTrig ? (ro.triggerLocked ? `TRIG ${ro.triggerSource || ''}`.trim() : 'AUTO') : 'ROLL';
        trigB.className = `tag-flat ${isTrig && ro.triggerLocked ? 'ok' : ''}`;
      }
      if (ro.hoverText) {
        elCursorHud.textContent = ro.hoverText;
        elCursorHud.style.color = 'var(--ink-1)';
      } else {
        elCursorHud.textContent = 'Drag axes · Wheel zoom';
        elCursorHud.style.color = 'var(--ink-3)';
      }
    },
    onSelectTrace: (name) => selectChannel(name),
    onCursorsPlaced: () => {
      document.getElementById('scope-cursor-btn').classList.add('on');
      channelDetails.paint();
    },
    onContextMenu: (clientX, clientY, paneId, at) => {
      openScopePlotContextMenu(clientX, clientY, paneId, at);
    },
    onScrubPlayhead: (globalFrac) => {
      if (state.playing) stopPlayback();
      applyTimeFrame(globalFrac, true);
    },
    onHoverTrace: (traceName) => {
      syncExternalTraceHover(traceName);
    },
    onProtocolFrameInspect: (note) => {
      elCursorHud.textContent = note;
      elCursorHud.style.color = 'var(--accent-text)';
      setStatus(`Protocol Frame: ${note}`);
    },
  }
);

function compById(cid) {
  if (!state.schematic || cid == null) return null;
  const direct = state.schematic.components[cid];
  if (direct && direct.id === cid) return direct;
  return state.schematic.components.find((c) => c.id === cid) || null;
}

function isPassiveTunable(comp) {
  if (!comp) return false;
  const ref = comp.reference || '';
  return /^[RCL]\d/i.test(ref) && !/^LED|^LD/i.test(ref);
}

function defaultModelQueryFor(comp) {
  if (!comp) return '';
  const ref = (comp.reference || '').toUpperCase();
  const lib = (comp.lib_id || '').toUpperCase();
  if (lib.includes('PMOS')) return 'pmos';
  if (lib.includes('NMOS') || ref.startsWith('M')) return 'nmos';
  if (lib.includes('PNP')) return 'pnp';
  if (lib.includes('NPN') || ref.startsWith('Q')) return 'npn';
  if (lib.includes('ZENER')) return 'zener';
  if (lib.includes('LED') || ref.startsWith('LED')) return 'led';
  if (ref.startsWith('D')) return 'diode';
  if (lib.includes('LM78') || lib.includes('REG') || lib.includes('LDO')) return 'ldo';
  if (ref.startsWith('U')) return 'opamp';
  return '';
}

function formatSpiceSafeVal(val) {
  const abs = Math.abs(val);
  if (abs >= 1e9) return `${Number((val / 1e9).toPrecision(3))}G`;
  if (abs >= 1e6) return `${Number((val / 1e6).toPrecision(3))}Meg`;
  if (abs >= 1e3) return `${Number((val / 1e3).toPrecision(3))}k`;
  if (abs >= 1 || abs === 0) return `${Number(val.toPrecision(3))}`;
  if (abs >= 1e-3) return `${Number((val / 1e-3).toPrecision(3))}m`;
  if (abs >= 1e-6) return `${Number((val / 1e-6).toPrecision(3))}u`;
  if (abs >= 1e-9) return `${Number((val / 1e-9).toPrecision(3))}n`;
  return `${Number((val / 1e-12).toPrecision(3))}p`;
}

function syncRangeInputFromState() {
  if (state.analysis === 'ac') {
    elSimRange.value = `${formatSpiceSafeVal(state.acStartHz)}..${formatSpiceSafeVal(state.acStopHz)}`;
  } else if (state.analysis === 'op') {
    elSimRange.value = 'DC .op';
    elSimRange.disabled = true;
    return;
  } else {
    elSimRange.value = formatSpiceSafeVal(state.stopS);
  }
  elSimRange.disabled = false;
}

/** Take the span typed in the toolbar. Returns false, changing nothing, if it can't be read. */
function applyRangeInputToState() {
  const raw = elSimRange.value.trim();
  if (state.analysis === 'ac') {
    const [f0, f1] = raw.split(/\.\.|,|to/i).map((part) => parseEngNumber(part, NaN));
    if (!(f0 > 0 && f1 > f0)) return false;
    state.acStartHz = f0;
    state.acStopHz = f1;
  } else if (state.analysis === 'tran') {
    const t = parseEngNumber(workOut(raw, formatSpiceSafeVal(state.stopS)) ?? raw, NaN);
    if (!(t > 0 && Number.isFinite(t))) return false;
    state.stopS = t;
  }
  return true;
}

/** Enter in the span box, or clicking away from it: run over the new span. */
function commitRange({ always = false } = {}) {
  const span = () => (state.analysis === 'ac' ? `${state.acStartHz}..${state.acStopHz}` : state.stopS);
  const before = span();
  const understood = applyRangeInputToState();
  const typed = elSimRange.value.trim();
  syncRangeInputFromState();
  if (!understood) {
    shakeInput(elSimRange);
    showToast(`“${typed}” isn’t a ${state.analysis === 'ac' ? 'frequency range, such as 10..100k' : 'time, such as 2m or 500u'}. Kept ${elSimRange.value}.`, { tone: 'err', durationMs: 4500 });
  } else if (state.liveState === 'running') {
    if (span() !== before) startLiveBench();
  } else if (state.liveState === 'stopped' && (always || span() !== before)) {
    runSimulation();
  }
}

function syncTraceColors() {
  const pal = activeTracePalette();
  // A net keeps its colour slot while probed, so removing one probe never recolours the others.
  for (const name of [...state.netColorSlots.keys()]) if (!state.probedNets.has(name)) state.netColorSlots.delete(name);
  for (const name of state.probedNets) {
    if (state.netColorSlots.has(name)) continue;
    const used = new Set(state.netColorSlots.values());
    let slot = 0;
    while (used.has(slot)) slot++;
    state.netColorSlots.set(name, slot);
  }
  schCanvas.traceColors.clear();
  scopeCanvas.netColors.clear();
  for (const [name, slot] of state.netColorSlots) {
    const color = scopeCanvas.traceCustomColors.get(name) || pal[slot % pal.length];
    schCanvas.traceColors.set(name, color);
    scopeCanvas.netColors.set(name, color);
  }
  schCanvas.probedNets = new Set(state.probedNets);
  schCanvas.pinnedCallouts = new Set(state.pinnedCallouts);
  schCanvas.valueOverrides = new Map(state.valueOverrides);
  schCanvas.faults = new Map(state.faults);
}

function applySplitFraction() {
  const f = state.viewMode === 'split' ? state.splitFraction : null;
  elPaneSch.style.flex = f ? `0 0 ${(f * 100).toFixed(1)}%` : '';
  elPaneScope.style.flex = f ? '1 1 0' : '';
}

function setViewMode(mode) {
  state.viewMode = mode;
  remember({ viewMode: mode });
  elCenterCol.classList.toggle('mode-split', mode === 'split');
  elCenterCol.classList.toggle('mode-analysis', mode === 'analysis');
  applySplitFraction();
  document.querySelectorAll('#view-switch button').forEach((b) => {
    b.classList.toggle('on', b.dataset.view === mode);
  });
  placeInspector();
  syncSegmentedThumbs();
  schCanvas.resize({ recenter: true });
}

function setDockTab(tab) {
  state.dockTab = tab;
  document.querySelectorAll('#dock-tabs button[data-dock]').forEach((b) => {
    b.classList.toggle('on', b.dataset.dock === tab);
  });
  document.getElementById('dock-body-scope').classList.toggle('hidden', tab !== 'scope');
  document.getElementById('dock-body-instrument').classList.toggle('hidden', tab !== 'instrument');
  document.getElementById('dock-body-limits').classList.toggle('hidden', tab !== 'limits');
  document.getElementById('dock-body-linter').classList.toggle('hidden', tab !== 'linter');
  document.getElementById('dock-body-changes').classList.toggle('hidden', tab !== 'changes');
  document.getElementById('dock-body-fixes').classList.toggle('hidden', tab !== 'fixes');
  document.getElementById('dock-body-console').classList.toggle('hidden', tab !== 'console');
  fixes?.render();
  elScopeLegend.classList.toggle('hidden', tab !== 'scope');
  elScopeControls.classList.toggle('hidden', tab !== 'scope');
  const decodeOn = document.getElementById('scope-decode-btn')?.classList.contains('on');
  const mathOn = document.getElementById('scope-math-btn')?.classList.contains('on');
  document.getElementById('scope-decode-bar')?.classList.toggle('hidden', tab !== 'scope' || !decodeOn);
  document.getElementById('scope-math-bar')?.classList.toggle('hidden', tab !== 'scope' || !mathOn);
  renderChanges();
}

/** What each bypass state is called, after the part's name. */
const FAULT_NAMES = { NORMAL: 'in circuit', OPEN: 'open', SHORT: 'shorted' };

const RAIL_TITLES = {
  probes: 'Nets',
  instruments: 'Instruments',
  review: 'Circuit',
  runs: 'Runs',
  calc: 'Calculators',
};

function selectRailPanel(panel, { toggleIfOpen = false } = {}) {
  const dock = document.getElementById('dock-left');
  const isOpen = !dock.classList.contains('collapsed');
  if (toggleIfOpen && isOpen && state.activeRail === panel) {
    dock.classList.add('collapsed');
    syncMenuCheckmarks();
    return;
  }
  state.activeRail = panel;
  dock.classList.remove('collapsed');
  const titleEl = document.getElementById('left-drawer-title');
  if (titleEl) titleEl.textContent = RAIL_TITLES[panel] || panel;
  syncMenuCheckmarks();
  document.querySelectorAll('.rail-pane').forEach((p) => {
    p.classList.toggle('active', p.id === `rail-pane-${panel}`);
  });
  if (panel === 'calc') renderCalculatorUI();
  if (panel === 'instruments') renderInstrumentLauncher();
}

function renderInstrumentLauncher() {
  const host = document.getElementById('inst-launcher-grid');
  if (!host) return;
  const tile = (it) => `
    <button class="inst-tile ${state.activeInstrument === it.kind && state.dockTab === 'instrument' ? 'active' : ''}" data-inst="${it.kind}" title="${escapeHtml(it.desc)}">
      <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">${it.icon}</svg>
      <span class="inst-tile-name">${escapeHtml(it.name)}</span>
      <span class="inst-tile-tag">${escapeHtml(it.tag)}</span>
    </button>`;
  host.innerHTML = INSTRUMENT_GROUPS.map((g, i) => `
    <section aria-labelledby="inst-group-${i}"><h3 class="inst-group" id="inst-group-${i}">${escapeHtml(g.name)}</h3>${g.items.map(tile).join('')}</section>`).join('');
  host.querySelectorAll('[data-inst]').forEach((b) => {
    b.addEventListener('click', () => {
      openInstrument(b.dataset.inst);
      renderInstrumentLauncher();
    });
  });
}

// ============================================================================
// Synchronized Sweep Playback & TRUE Continuous Rolling Live Bench (120Hz Beads!)
// ============================================================================
// Pre-bound zero-thrash DOM pool for hot cursor/scrub/animation loops (ZERO innerHTML rebuilds!)
const _playPillPool = [];
function _updatePlayPillsZeroThrash(items) {
  const count = Math.min(3, items.length);
  while (_playPillPool.length < count) {
    const sp = document.createElement('span');
    elPlayPills.appendChild(sp);
    _playPillPool.push(sp);
  }
  for (let i = 0; i < _playPillPool.length; i++) {
    const sp = _playPillPool[i];
    if (i < count) {
      const it = items[i];
      sp.className = it.isOn ? 'tag-flat ok' : 'tag-flat';
      sp.textContent = it.text;
      sp.style.display = '';
    } else {
      sp.style.display = 'none';
    }
  }
}

let _countNextFrame = false; // the next frame shows a new run, not another moment of the same one
function applyFramePayload(frame) {
  if (!frame) return;
  endPeek();
  const afterRun = _countNextFrame;
  _countNextFrame = false;
  const partBefore = afterRun && state.selectedComp ? schCanvas.componentStates.get(state.selectedComp.reference) : null;
  const netBefore = afterRun && state.selectedNet ? _netReading : null;
  elReadTimeVal.textContent = frame.x_formatted;
  schCanvas.nodeVoltages.clear();
  const netObj = frame.net_voltages || {};
  for (const k in netObj) schCanvas.nodeVoltages.set(k, netObj[k]);
  state.liveNodeVoltages = netObj;
  schCanvas.componentStates.clear();
  const pills = [];
  for (const c of frame.components || []) {
    schCanvas.componentStates.set(c.reference, c);
    if (
      c.state_tag.startsWith('ON') || c.state_tag === 'CUTOFF' ||
      c.state_tag === 'FWD·ON' || c.state_tag === 'ZENER·BRK' ||
      c.state_tag === 'SAT' || c.state_tag === 'ACTIVE' ||
      c.state_tag === 'CHRG' || c.state_tag === 'DISCH'
    ) {
      const isOn = c.state_tag.startsWith('ON') || c.state_tag === 'FWD·ON' ||
        c.state_tag === 'ZENER·BRK' || c.state_tag === 'SAT' ||
        c.state_tag === 'ACTIVE' || c.state_tag === 'CHRG';
      pills.push({ isOn, text: `${c.reference}: ${c.state_tag}` });
    }
  }
  _updatePlayPillsZeroThrash(pills);
  schCanvas.renderStatic();
  schCanvas.renderOverlay();
  if (state.selectedComp) updateInspectorLiveStats(state.selectedComp, partBefore);
  else if (state.selectedNet) updateNetLiveStat(netBefore);
  if (state.energyLedgerOpen) renderEnergyLedger();
}

let _frameInFlight = null;
async function applyTimeFrame(frac, syncSlider = true) {
  if (!Number.isFinite(frac)) return;
  state.playFrac = Math.max(0, Math.min(1, frac));
  if (syncSlider) elPlaySlider.value = String(Math.round(state.playFrac * 1000));
  scopeCanvas.playheadFrac = state.playFrac;
  scopeCanvas.renderOverlay();

  // Dragging asks for frames faster than a slow machine answers: only ever wait for the newest one.
  if (_frameInFlight) return _frameInFlight;
  _frameInFlight = (async () => {
    try {
      let shown = null;
      while (shown !== state.playFrac) {
        const frac = state.playFrac;
        applyFramePayload(await invoke('sample_time_frame', { frac }));
        shown = frac;
      }
    } catch (_) {} finally {
      _frameInFlight = null;
    }
  })();
  return _frameInFlight;
}

let _netReading = null; // { net, volts } last shown in the inspector
function updateNetLiveStat(before = null) {
  const el = state.selectedNet && document.getElementById('net-now');
  const volts = el && schCanvas.nodeVoltages.get(state.selectedNet);
  if (!Number.isFinite(volts)) return;
  showReading(el, volts, 'V', before?.net === state.selectedNet ? before.volts : NaN);
  _netReading = { net: state.selectedNet, volts };
}

function updateInspectorLiveStats(comp, before = null) {
  const st = schCanvas.componentStates.get(comp.reference);
  for (const [id, key, unit] of [['v', 'v_across', 'V'], ['i', 'i_amps', 'A'], ['p', 'power_w', 'W']]) {
    const el = document.getElementById(`insp-stat-${id}`);
    if (!el) return;
    if (st) showReading(el, st[key], unit, before?.[key]);
    else el.textContent = '—';
  }
}

function stopPlayback() {
  state.playing = false;
  clearTimeout(state.playTimer);
  state.playTimer = null;
  schCanvas.setFlowActive(state.liveState === 'running');
  elPlayBtn.textContent = '▶';
  elPlayBtn.classList.remove('on');
  if (state.liveState !== 'running' && !state.simRunning) setActivity('Idle', false);
}

function togglePlayback() {
  if (state.liveState !== 'stopped') {
    toggleLiveFreeze();
    return;
  }
  if (!state.simSummary || state.analysis === 'op') return;
  if (state.playing) {
    stopPlayback();
    return;
  }
  state.playing = true;
  schCanvas.setFlowActive(true);
  elPlayBtn.textContent = '⏸';
  elPlayBtn.classList.add('on');
  setActivity('Playing States', true);
  const tick = async () => {
    if (!state.playing) return;
    const next = (state.playFrac + 0.012) % 1.0;
    await applyTimeFrame(next, true);
    if (state.playing) state.playTimer = setTimeout(tick, 42);
  };
  tick();
}

let _liveChunkInFlight = false;
let _liveReportAt = 0; // when the last full report arrived

async function requestNextLiveChunk() {
  if (_liveChunkInFlight || state.liveState !== 'running') return;
  const token = state.liveLoopToken;
  _liveChunkInFlight = true;

  const windowS = Math.max(1e-6, scopeCanvas.liveWindowSpan || state.stopS || 2e-3);
  const isFirst = state.liveSimTimeS === 0;
  // First chunk fills 2× window so Trig mode immediately locks an edge & Roll mode has smooth runway!
  const dtS = isFirst ? windowS * 2.0 : Math.max(1e-7, windowS * 0.5);

  const overridesObj = {};
  for (const [id, v] of state.valueOverrides.entries()) overridesObj[id] = v;
  const faultsObj = {};
  for (const [id, f] of state.faults.entries()) faultsObj[id] = f;

  try {
    const report = isFirst || performance.now() - _liveReportAt > 1000;
    const samples = decodeBinaryPlotBuffer(await invoke('step_live_chunk', {
      args: {
        report,
        dt_s: dtS,
        t_start_s: state.liveSimTimeS,
        window_s: windowS,
        value_overrides: overridesObj,
        faults: faultsObj,
        scope_probe_nets: [],
        gshunt: state.gshunt,
        uic: state.uic,
      },
    }));
    const chunk = samples.live;
    if (state.liveState !== 'running' || state.liveLoopToken !== token) return;

    state.liveSimTimeS = chunk.t_end_s;
    // Updates without a report leave the last one (stress, lint, netlist, log) in place.
    state.simSummary = { ...state.simSummary, ...chunk.summary };
    syncTraceColors();
    scopeCanvas.appendLiveChunk(samples, chunk.summary, state.probedNets);
    limitsPanel.setResults(chunk.summary.limits);
    if (report) {
      _liveReportAt = performance.now();
      renderScopeLegend(); // readings that change several times a second can't be read
      renderSuggestedProbes();
    }
    applyFramePayload(chunk.latest_frame);
    elReadSolveVal.textContent = `${chunk.summary.elapsed_ms.toFixed(1)} ms`;
    elStatusStats.textContent = `${chunk.summary.point_count} pts · t=${formatEngUnit(chunk.t_end_s, 's')}`;
    const modeLabel = scopeCanvas.liveModeKind === 'trig'
      ? (scopeCanvas.triggerLocked ? 'Triggered (LOCK)' : 'Triggered (AUTO)')
      : 'Strip-Chart Roll';
    setStatus(`Live ${modeLabel} · t = ${formatEngUnit(chunk.t_end_s, 's')} (${chunk.summary.elapsed_ms.toFixed(1)} ms)`);

    // In Trig mode, pace fresh continuous updates smoothly (~140ms); in Roll mode, the 60/120fps rAF clock pulls on demand!
    if (state.liveState === 'running' && state.liveLoopToken === token && scopeCanvas.liveModeKind === 'trig') {
      clearTimeout(state.liveTimer);
      state.liveTimer = setTimeout(() => requestNextLiveChunk(), 140);
    }
  } catch (err) {
    if (state.liveLoopToken !== token) return;
    state.liveState = 'stopped';
    state.liveMode = false;
    scopeCanvas.endLiveSession();
    schCanvas.setFlowActive(false);
    syncRunBeacon(0);
    setActivity('Idle', false);
    showSpiceErrorBanner(err);
  } finally {
    _liveChunkInFlight = false;
    if (state.liveLoopToken !== token) requestNextLiveChunk(); // Live was restarted meanwhile, and its first request turned away
  }
}

/** One-Click Continuous Live Oscilloscope (Triggered Lock or Smooth 120fps Roll!) */
async function startLiveBench(resumeFromFrozen = false) {
  if (!state.schematic) return;
  stopPlayback();
  applyRangeInputToState();
  hideSpiceErrorBanner();
  endPeek();
  state.before = null;
  keepReferenceWaves();
  if (state.analysis === 'op' || state.analysis === 'ac') {
    state.analysis = 'tran';
    document.querySelectorAll('#analysis-seg button').forEach((b) => b.classList.toggle('on', b.dataset.analysis === 'tran'));
    syncSegmentedThumbs();
    syncRangeInputFromState();
  }
  state.liveMode = true;
  state.liveState = 'running';
  const token = ++state.liveLoopToken;
  if (!resumeFromFrozen) {
    state.liveSimTimeS = 0;
    scopeCanvas.beginLiveSession(state.stopS || 2e-3);
  } else {
    scopeCanvas.resumeLiveClock();
  }
  schCanvas.setFlowActive(true);
  syncRunBeacon(0.35);
  setActivity('Live Scope', true);
  setStatus('Live. Space pauses, ⌘. stops');
  if (state.liveLoopToken === token) requestNextLiveChunk();
}

function toggleLiveFreeze() {
  if (state.liveState === 'stopped') return;
  if (state.liveState === 'running') {
    state.liveState = 'frozen';
    state.liveLoopToken++;
    clearTimeout(state.liveTimer);
    state.liveTimer = null;
    scopeCanvas.pauseLiveClock();
    schCanvas.setFlowActive(false);
    syncRunBeacon(0);
    setActivity('Paused', false);
    setStatus(`Live paused at ${formatEngUnit(state.liveSimTimeS, 's')}. Space resumes`);
  } else if (state.liveState === 'frozen') {
    startLiveBench(true);
  }
}

async function stopActiveSimOrLive() {
  state.runToken++;
  stopPlayback();
  const wasLive = state.liveState !== 'stopped';
  const wasRunning = state.simRunning;
  state.liveState = 'stopped';
  state.liveMode = false;
  state.liveSimTimeS = 0;
  state.liveLoopToken++;
  clearTimeout(state.liveTimer);
  state.liveTimer = null;
  scopeCanvas.endLiveSession();
  schCanvas.setFlowActive(false);
  if (wasRunning || wasLive) await invoke('stop_simulation').catch(() => {});
  state.simRunning = false;
  syncRunBeacon(0);
  setActivity('Idle', false);
  setStatus(wasLive ? 'Live stopped' : 'Simulation stopped');
}

elPlayBtn.addEventListener('click', () => { elPlayBtn.blur(); togglePlayback(); });
elPlaySlider.addEventListener('input', (e) => {
  if (state.playing) stopPlayback();
  if (state.liveState === 'running') toggleLiveFreeze();
  applyTimeFrame(Number(e.target.value) / 1000, false);
});

// ============================================================================
// Project Loading & Real Simulation
// ============================================================================
const folderOf = (path) => path.split(/[\\/]/).slice(-2, -1)[0] || '';

/** Project menu: recent projects first, then the built-in circuits, with the open one selected. */
function populateProjectSelector() {
  const { recents } = loadSession(localStorage);
  const option = (value, label, on) => `<option value="${escapeHtml(value)}" ${on ? 'selected' : ''}>${escapeHtml(label)}</option>`;
  const recentHtml = recents.map((r) => option(`path:${r.path}`, `${r.title} — ${folderOf(r.path)}`, r.path === state.projectPath)).join('');
  const demoHtml = state.demos.map((d) => option(d.id, d.name, !state.projectPath && d.id === state.demoId)).join('');
  elDemoSelect.innerHTML = `${recentHtml ? `<optgroup label="Recent projects">${recentHtml}</optgroup>` : ''}<optgroup label="Built-in circuits">${demoHtml}</optgroup>`;
  document.getElementById('proj-label').textContent = state.projectTitle || 'Probio';
}

async function loadDemoById(demoId) {
  if (start?.isOpen) start.close();
  await stopActiveSimOrLive();
  const token = state.runToken;
  setStatus(`Loading ${demoId}…`);
  const payload = await invoke('load_demo', { demoId });
  if (state.runToken !== token) return;
  limitsPanel.reset();
  state.demoId = demoId;
  if (!isPopout) markOpened(localStorage, { demo: demoId });
  applyLoadedProject(payload);
  if (!state.liveMode) await runSimulation();
}

/** Open a KiCad project with the probes, sheet and edits it was left with. Returns false if it can't be read. */
async function loadLocalProject(path, onRead = null) {
  await stopActiveSimOrLive();
  setStatus(`Opening ${path}…`);
  const token = state.runToken;
  let payload;
  try {
    payload = await invoke('load_project', { path });
  } catch (err) {
    if (state.runToken !== token) return true; // something else was opened meanwhile
    populateProjectSelector(); // the menu already shows the project that failed
    setStatus(`Open failed: ${err}`);
    const known = loadSession(localStorage).recents.some((r) => r.path === path);
    showToast(`Can’t open ${path.split(/[\\/]/).pop()}: ${err}`, {
      tone: 'err',
      durationMs: 8000,
      ...(known && { actionLabel: 'Remove from recents', onAction: () => { forgetProject(localStorage, path); populateProjectSelector(); } }),
    });
    return false;
  }
  if (state.runToken !== token) return true;
  const key = payload.path || path;
  const saved = loadSession(localStorage).recents.find((r) => r.path === key)?.view;
  if (!isPopout) markOpened(localStorage, { path: key, title: payload.title });
  if (!onRead && start?.isOpen) start.close();
  onRead?.();
  applyLoadedProject(payload, saved && Object.keys(saved).length ? restoreView(saved, payload.schematic) : null);
  await Promise.all([limitsPanel.load(), loadChipLoads(), openBoard(saved?.widths)]);
  for (const entry of saved ? restoreView(saved, payload.schematic).added : []) {
    state.virtualStimuli = await invoke('set_virtual_stimulus', { entry }).catch(() => state.virtualStimuli);
  }
  schCanvas.virtualStimuli = state.virtualStimuli;
  for (const { id, path: file } of saved ? restoreView(saved, payload.schematic).firmware : []) {
    await flashChip(compById(id), file).catch((err) => showToast(`${compById(id).reference} has no program: ${err}`, { tone: 'err', durationMs: 7000 }));
  }
  for (const { id, values } of saved ? restoreView(saved, payload.schematic).senses : []) {
    for (const [key, value] of Object.entries(values)) await setSense(compById(id), key, value);
  }
  if (!state.liveMode) await runSimulation();
  else setStatus(`Loaded ${payload.title} · press F5 to start Live`);
  // On first sight of a project, say what it lacks before its flat lines puzzle anyone.
  if (!saved && circuitNeedsAttention()) selectRailPanel('review');
  return true;
}

/** Remember how the open project looks right now, so it can be reopened the same way. */
function rememberProjectView() {
  if (isPopout || !state.projectPath || !state.schematic) return;
  const edits = [];
  for (const [id, to] of state.valueOverrides) {
    const c = compById(id);
    if (c) edits.push({ uuid: c.uuid, reference: c.reference, from: c.value, to });
  }
  saveView(localStorage, state.projectPath, {
    probes: [...state.probedNets],
    analysis: state.analysis,
    stopS: state.stopS,
    acStartHz: state.acStartHz,
    acStopHz: state.acStopHz,
    sheet: schCanvas.sheetPath,
    widths: boardView.saved,
    wires: boardWires.on,
    added: state.virtualStimuli,
    firmware: [...state.mcuFirmwarePaths].map(([id, path]) => ({ uuid: compById(id)?.uuid, reference: compById(id)?.reference, path })),
    senses: [...state.senses].map(([id, values]) => ({ uuid: compById(id)?.uuid, reference: compById(id)?.reference, values })),
    edits,
  });
}

function applyLoadedProject(payload, saved = null) {
  state.projectTitle = payload.title;
  state.projectPath = payload.path;
  state.isDemo = payload.is_demo;
  populateProjectSelector();
  state.schematic = payload.schematic;
  state.issues = payload.issues || [];
  state.readiness = payload.readiness || null;
  state.analysis = saved?.analysis || payload.default_analysis || 'tran';
  state.stopS = saved?.stopS || payload.default_stop_s || 2e-3;
  const asked = payload.schematic.analysis?.kind === 'ac' ? payload.schematic.analysis : null;
  state.acStartHz = saved?.acStartHz || asked?.start_hz || state.acStartHz;
  state.acStopHz = saved?.acStopHz || asked?.stop_hz || state.acStopHz;
  state.probedNets = new Set(saved?.probes || payload.default_probes || []);
  state.pinnedCallouts = [];
  boardView.forget();
  findings.set([]);
  fixes.load();
  boardWires.forget(saved?.wires);
  state.valueOverrides.clear();
  for (const e of saved?.edits || []) state.valueOverrides.set(e.id, e.value);
  state.propertyPatches.clear();
  state.faults.clear();
  marks.clear();
  state.mcuFirmwareNames.clear();
  state.mcuFirmwarePaths.clear();
  mcuWatches.clear();
  state.potWipers.clear();
  state.senses.clear();
  state.switchStates.clear();
  state.diffProbes = [];
  state.virtualStimuli = [];
  schCanvas.diffProbes = [];
  schCanvas.virtualStimuli = [];
  schCanvas.stressBadges = [];
  schCanvas.traceStats.clear();
  state.decodeActive = false;
  scopeCanvas.setDecodedPackets([]);
  const decSum = document.getElementById('decode-summary');
  if (decSum) decSum.textContent = '';
  state.undoStack = [];
  state.redoStack = [];
  endPeek();
  state.before = null;
  state.selectedComp = null;
  state.selectedNet = null;
  state.referenceRun = null;
  state.latestRun = null;
  state.focusLockedComp = null;
  state.simSummary = null;
  given.load();
  clearBoardChecks();
  renderChanges();
  syncModelNotes();
  state.gshunt = null; // a convergence rescue belongs to the circuit it was chosen for
  state.liveNodeVoltages = {};
  scopeCanvas.baselineTraces = null;
  scopeCanvas.clearPreviewGhost();
  elFocusCard.classList.remove('visible', 'locked');
  document.title = `Probio — ${payload.title}`;

  document.querySelectorAll('#analysis-seg button').forEach((b) => {
    b.classList.toggle('on', b.dataset.analysis === state.analysis);
  });
  syncSegmentedThumbs();
  syncRangeInputFromState();

  syncTraceColors();
  schCanvas.setDocument(state.schematic);
  if (saved) schCanvas.setSheet(saved.sheet);
  renderSheetCrumbs();
  document.getElementById('tool-bias').classList.toggle('on', schCanvas.biasMap);
  renderPhysicsReview();
  renderProbePanel();
  renderPinnedCalloutsPanel();
  renderCandidateList();
  updateUnsyncedBadge();
  syncRunBeacon(0);
  // Canvas-first startup: keep Right Inspector hidden until user selects a component (unless pinned)
  if (!state.inspectorPinned) {
    document.getElementById('dock-right').classList.add('collapsed');
    syncMenuCheckmarks();
  }
  selectComponent(null);
  if (saved?.edits.length) showToast(`Restored ${saved.edits.length} unsynced edit${saved.edits.length === 1 ? '' : 's'}`);
  if (saved?.droppedEdits) showToast(`${saved.droppedEdits} unsynced edit${saved.droppedEdits === 1 ? '' : 's'} left out: the schematic changed since`, { tone: 'warn', durationMs: 6000 });
}

function parseKnobValue(s) {
  const str = String(s || '').trim().replace(/µ|μ/g, 'u');
  const rkm = str.match(/^(\d+)([rRkKmMuUnNpP])(\d+)/);
  if (rkm) {
    const base = parseFloat(`${rkm[1]}.${rkm[3]}`);
    const sc = { r: 1, R: 1, k: 1e3, K: 1e3, m: 1e-3, M: 1e6, u: 1e-6, U: 1e-6, n: 1e-9, N: 1e-9, p: 1e-12, P: 1e-12 }[rkm[2]] || 1;
    return base * sc;
  }
  const v = parseEngNumber(str, 1000);
  return v > 0 ? v : 1000;
}

async function runSimulation(opts = {}) {
  if (!state.schematic) return;
  const token = ++state.runToken;
  if (!opts.keepLive) stopPlayback();
  hideSpiceErrorBanner();
  applyRangeInputToState();
  rememberProjectView();
  state.simRunning = true;
  syncRunBeacon(0.25);
  setActivity('Solving…', true);
  setStatus('Simulating…');

  const setup = { ...runSetup(), afterKicadSave: !!opts.afterKicadSave };
  const overridesObj = {};
  for (const [id, v] of state.valueOverrides.entries()) overridesObj[id] = v;
  const faultsObj = {};
  for (const [id, f] of state.faults.entries()) faultsObj[id] = f;
  const icVoltages = (opts.useLiveIc && state.analysis === 'tran') ? (state.liveNodeVoltages || {}) : {};
  const uicFlag = state.uic || (opts.useLiveIc && Object.keys(icVoltages).length > 0);

  try {
    const summary = await invoke('run_simulation', {
      args: {
        analysis: state.analysis,
        stop_s: state.stopS,
        start_s: 0.0,
        max_step_s: null,
        uic: uicFlag,
        f_start_hz: state.acStartHz,
        f_stop_hz: state.acStopHz,
        ac_source_ref: null,
        value_overrides: overridesObj,
        faults: faultsObj,
        scope_probe_nets: [],
        gshunt: opts.gshunt ?? state.gshunt,
        initial_node_voltages: icVoltages,
        initial_inductor_currents: {},
      },
    });
    if (state.runToken !== token) return;
    await applySimulationSummary(summary, !!opts.silentHistory, setup);
  } catch (err) {
    if (state.runToken !== token) return; // stopped or replaced by the user, not a failure
    setStatus(`Simulation error: ${err}`);
    document.getElementById('console-pre').textContent = `SIMULATION ERROR:\n${err}`;
    showSpiceErrorBanner(err);
  } finally {
    if (state.runToken === token) {
      state.simRunning = false;
      syncRunBeacon(0);
      if (state.liveState !== 'running') setActivity('Idle', false);
    }
  }
}

/** What a run was made with: runs can only be compared if they cover the same stretch of time. */
function runSetup() {
  const changes = state.valueOverrides.size + state.propertyPatches.size + state.faults.size + state.potWipers.size + state.senses.size
    + state.switchStates.size + boardView.edits.length + (state.virtualStimuli?.length || 0) + (boardWires.on ? 1 : 0);
  return { changes, covers: `${state.analysis}|${state.stopS}`, analysis: state.analysis };
}

/** Keep the untouched circuit's figures as the reference, and list what has moved since. */
function trackChanges(summary, setup) {
  if (!setup || setup.analysis === 'ac') { state.latestRun = null; renderChanges(); return; }
  state.latestRun = keepRun(summary, setup);
  if (setup.afterKicadSave && state.referenceRun) state.referenceRun.from = 'the circuit before the last save in KiCad';
  else if (!setup.changes) state.referenceRun = { ...state.latestRun, from: 'the circuit as it is in KiCad' };
  renderChanges();
}

/** Small copies of the reference run's waveforms, made only once a later run is about to replace them. */
function keepReferenceWaves() {
  const { referenceRun } = state;
  const { rawPlot } = scopeCanvas;
  if (!referenceRun || referenceRun.waves || !rawPlot || scopeCanvas.liveActive) return;
  const starts = stretches(rawPlot.x);
  referenceRun.waves = new Map([...referenceRun.nets.keys()].map((net) => [net, thumbnail(starts, rawPlot.traces.get(net))]));
}

/** Pointing at a change lights the place up on the schematic, and draws its old waveform behind the new one. */
function previewChange(row, button) {
  const comp = row.kind === 'part' && state.schematic.components.find((c) => c.reference === row.name);
  schCanvas.setExternalHighlight(comp ? { compId: comp.id } : { netName: row.name });
  const now = row.kind === 'net' && thumbnail(stretches(scopeCanvas.rawPlot?.x), scopeCanvas.rawPlot?.traces.get(row.name));
  const before = now && state.referenceRun.waves?.get(row.name);
  if (!before) return;
  const card = document.getElementById('change-preview');
  card.classList.remove('hidden');
  const at = button.getBoundingClientRect();
  const panel = document.getElementById('changes-panel').getBoundingClientRect();
  const figures = button.closest('tr').children[2].getBoundingClientRect(); // sit in the gap before them
  card.style.left = `${Math.max(panel.left + 16, figures.left - card.offsetWidth - 16)}px`;
  card.style.top = `${Math.max(48, Math.min(innerHeight - card.offsetHeight - 32, at.top + at.height / 2 - card.offsetHeight / 2))}px`;
  drawWaves(card.querySelector('canvas'), before, now);
}

function endChangePreview() {
  schCanvas.setExternalHighlight(null);
  document.getElementById('change-preview').classList.add('hidden');
}

/** Two waveforms on one scale: the old one dashed and faint. */
function drawWaves(canvas, before, now) {
  const css = getComputedStyle(document.documentElement);
  const w = canvas.clientWidth;
  const h = canvas.clientHeight;
  canvas.width = w * devicePixelRatio;
  canvas.height = h * devicePixelRatio;
  const ctx = canvas.getContext('2d');
  ctx.scale(devicePixelRatio, devicePixelRatio);
  let bottom = Infinity;
  let top = -Infinity;
  for (const { lo, hi } of [before, now]) {
    for (const v of lo) if (v < bottom) bottom = v;
    for (const v of hi) if (v > top) top = v;
  }
  const y = (v) => 4 + ((top - v) / Math.max(1e-12, top - bottom)) * (h - 8);
  const draw = ({ lo, hi }, color, dash) => {
    ctx.beginPath();
    let started = false;
    for (let i = 0; i < lo.length; i++) {
      if (lo[i] !== lo[i]) continue; // no sample here
      const x = (i / (lo.length - 1)) * w;
      if (started) ctx.lineTo(x, y(hi[i]));
      else ctx.moveTo(x, y(hi[i]));
      started = true;
      if (lo[i] !== hi[i]) ctx.lineTo(x, y(lo[i]));
    }
    ctx.setLineDash(dash);
    ctx.strokeStyle = color;
    ctx.stroke();
  };
  draw(before, css.getPropertyValue('--ink-3'), [4, 3]);
  draw(now, css.getPropertyValue('--accent-text'), []);
}

/** Colour what has moved: while the Changes tab is open, and after a part was opened or shorted to see what that does. */
function markChanges(rows, from) {
  const broken = [...state.faults].map(([id, mode]) => `${compById(id)?.reference} ${FAULT_NAMES[mode]}`);
  const wanted = state.dockTab === 'changes' || (broken.length && !state.faultMarksClosed);
  if (!wanted || !rows.length) { marks.clear('changes'); return; }
  const most = Math.max(...rows.map((r) => r.share));
  const shareOf = (kind) => new Map(rows.filter((r) => r.kind === kind).map((r) => [r.name, r.share / most]));
  marks.show({
    key: 'changes',
    title: broken.length === 1 ? `What ${broken[0]} does` : 'What has changed',
    least: 'Moved a little', most: 'A lot',
    note: `Compared with ${from.from}`,
    nets: shareOf('net'), parts: shareOf('part'),
    onClose: () => { state.faultMarksClosed = true; },
  });
}

/** Under the Open and Short buttons of a part: what breaking it did, in a line. */
function paintFaultNote() {
  const rows = state.changeRows;
  const el = document.getElementById('insp-fault-note');
  if (!el || !state.selectedComp) return;
  const broken = state.faults.has(state.selectedComp.id);
  const count = (kind, one) => { const n = rows.filter((r) => r.kind === kind).length; return n && `${n} ${one}${n === 1 ? '' : 's'}`; };
  const moved = rows && [count('net', 'net'), count('part', 'part')].filter(Boolean).join(' and ');
  const over = rows?.filter((r) => r.alarm).map((r) => r.name) ?? [];
  el.innerHTML = !broken ? 'Break it to see what that does to the rest of the circuit.'
    : !rows ? 'Run Transient or DC to see what this does.'
      : !moved ? 'Nothing else moves noticeably.'
        : `${moved} changed${over.length ? `. ${escapeHtml(over.slice(0, 3).join(', '))} now over ${over.length === 1 ? 'its' : 'their'} limit` : ''}. <button type="button" class="link-btn" id="insp-fault-more">${rows.length === 1 ? 'Show it' : 'Show them all'}</button>`;
  document.getElementById('insp-fault-more')?.addEventListener('click', () => { if (state.viewMode === 'analysis') setViewMode('bench'); setDockTab('changes'); });
}

/** The Changes tab, its count, and the marks on the schematic while it is open. */
function renderChanges() {
  const root = document.getElementById('changes-panel');
  const count = document.getElementById('changes-count');
  const { referenceRun: from, latestRun: now } = state;
  const usable = from && now && from.setup.covers === now.setup.covers;
  const rows = usable ? compareRuns(from, now) : [];
  count.textContent = String(rows.length);
  count.classList.toggle('hidden', !rows.length);
  state.changeRows = usable ? rows : null;
  markChanges(rows, from);
  paintFaultNote();
  endChangePreview();
  if (state.dockTab !== 'changes') return;
  const SHOWN = 60;
  const value = (r, v) => (r.unit === '%' ? `${v.toFixed(0)} %` : formatEngUnit(v, r.unit, 3));
  const by = (r) => {
    const d = r.now - r.before;
    return `${d < 0 ? '−' : '+'}${value(r, Math.abs(d))}`;
  };
  const say = !now ? 'Changes are listed for time and operating-point runs.'
    : !usable ? 'There is nothing to compare this run with yet. Press Compare from Here, change something, and run again.'
      : !rows.length ? `Nothing has moved noticeably from ${from.from}.`
        : `Compared with ${from.from}, biggest change first.`;
  root.innerHTML = `
    <div class="row-apart gap-8">
      <span class="t-soft">${escapeHtml(say)}</span>
      <button class="btn-flat" id="changes-from-here" ${now ? '' : 'disabled'}>Compare from Here</button>
    </div>
    ${rows.length ? table(['Where', 'What', 'Before', 'Now', 'Change'], rows.slice(0, SHOWN).map((r) => [
      `<button class="link-btn mono" data-changed="${escapeHtml(r.name)}" data-kind="${r.kind}">${escapeHtml(r.name)}</button>`,
      escapeHtml(r.what), escapeHtml(value(r, r.before)), `<span class="${r.alarm ? 't-bad' : ''}">${escapeHtml(value(r, r.now))}</span>`, escapeHtml(by(r))])) : ''}
    ${rows.length > SHOWN ? `<div class="t-dim t-sm">and ${rows.length - SHOWN} smaller ones</div>` : ''}`;
  document.getElementById('changes-from-here').addEventListener('click', () => {
    state.referenceRun = { ...state.latestRun, from: 'the run you chose' };
    renderChanges();
  });
  root.querySelectorAll('[data-changed]').forEach((b, i) => {
    const line = b.closest('tr');
    line.addEventListener('pointerenter', () => previewChange(rows[i], b));
    line.addEventListener('pointerleave', endChangePreview);
  });
  root.querySelectorAll('[data-changed]').forEach((b) => b.addEventListener('click', () => (b.dataset.kind === 'net'
    ? revealNet(b.dataset.changed)
    : spotlightComponent(state.schematic.components.find((c) => c.reference === b.dataset.changed)))));
}

async function applySimulationSummary(summary, isWarm, setup = null) {
  const { schematic } = state;
  endPeek();
  keepReferenceWaves();
  state.simSummary = summary;
  answers.onRun();
  marks.clear('matters');
  trackChanges(summary, setup);
  syncModelNotes();
  limitsPanel.setResults(summary.limits);
  schCanvas.nodeVoltages = new Map(Object.entries(summary.node_dc_voltages || {}));
  // Populate per-net Vpp/RMS/Avg stats for hover ghost HUD pills!
  schCanvas.traceStats.clear();
  for (const tr of summary.traces || []) {
    const avgFmt = tr.measurements ? formatEngUnit(tr.measurements.mean, tr.unit_symbol || 'V', 3) : tr.rms_formatted;
    schCanvas.traceStats.set(tr.name, {
      vpp_formatted: tr.vpp_formatted,
      rms_formatted: tr.rms_formatted,
      avg_formatted: avgFmt,
    });
  }
  // Mark the parts that the checks found something on.
  const badges = [];
  const stress = new Map((summary.soa || []).map((s) => [s.reference, s]));
  for (const f of summary.lint_findings || []) {
    if (f.severity === 'INFO') continue;
    const comp = partNamed(f.reference);
    if (!comp || badges.some((b) => b.compId === comp.id)) continue;
    const over = f.rule === 'stress' ? stress.get(f.reference) : null;
    badges.push({
      compId: comp.id,
      reference: f.reference,
      severity: f.severity === 'ERROR' ? 'err' : 'warn',
      label: over ? `${over.max_stress_pct.toFixed(0)}%` : f.severity === 'ERROR' ? 'PROBLEM' : 'RISK',
      reason: f.headline,
      violationTimeS: over?.violation_time_s ?? null,
    });
  }
  schCanvas.stressBadges = badges;
  syncTraceColors();
  schCanvas.invalidateStaticCache();
  schCanvas.renderStatic();
  // Zero-copy binary waveform IPC (`PRBW` -> Float64Array views) with JSON fallback!
  const raw = await invoke('get_plot_raw_traces_bin', { maxPoints: 1_000_000, xMin: null, xMax: null })
    .catch(() => invoke('get_plot_raw_traces', { maxPoints: 1800, xMin: null, xMax: null }).catch(() => null));
  if (state.schematic !== schematic) return; // another project was opened meanwhile
  await scopeCanvas.setSummary(summary, state.probedNets, { rawPlot: raw });
  renderScopeLegend();
  scopeFind.search();
  renderSuggestedProbes();
  renderMathPresets();
  renderPhysicsReview();
  renderConsoleAndLinter();
  refreshDecodeNetSelectors();
  if (state.decodeActive) runScopeProtocolDecode();
  if (summary.verdict) boardView.onRun(summary.board);
  findings.refresh();
  await boardWires.onRun();
  syncRunBeacon(0);
  _countNextFrame = true;
  await applyTimeFrame(state.playFrac, true);
  if (state.selectedComp && (isMcuComponent(state.selectedComp) || isSwitchComponent(state.selectedComp))) {
    renderInspector(state.selectedComp);
  } else if (state.selectedComp && deviceOf(summary, state.selectedComp)) {
    if (document.getElementById('insp-device')) updateDevice(elInspector, deviceOf(summary, state.selectedComp));
    else renderInspector(state.selectedComp);
  } else if (!state.selectedComp && state.selectedNet) renderNetInspector();

  elReadSolveVal.textContent = `${summary.elapsed_ms.toFixed(1)} ms`;
  elStatusStats.textContent = `${summary.point_count} pts · ${summary.elapsed_ms.toFixed(1)} ms`;
  setStatus(isWarm ? `Updated in ${summary.elapsed_ms.toFixed(1)} ms` : `Solved in ${summary.elapsed_ms.toFixed(1)} ms${boardWires.note()}`);

  if (!isWarm) {
    const maxSoa = (summary.soa || []).reduce((m, r) => Math.max(m, r.max_stress_pct || 0), 0);
    const primary = scopeCanvas.visibleTraces[0];
    const cand = {
      id: Date.now(),
      title: `Run #${state.history.length + 1}`,
      starred: false,
      time: new Date().toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' }),
      analysis: state.analysis.toUpperCase(),
      ms: summary.elapsed_ms.toFixed(1),
      maxSoaPct: maxSoa,
      pass: (summary.lint_findings || []).every((f) => f.severity !== 'ERROR'),
      primarySummary: primary ? `${primary.name}: ${primary.summary.max_formatted}` : `${summary.traces.length} traces`,
      tracesSnapshot: scopeCanvas.snapshotTraces(),
    };
    state.history.unshift(cand);
    if (state.history.length > 14) state.history.pop();
    renderCandidateList();
  }

  const waiting = document.querySelector('#instrument-root [data-add-signal]'); // for a signal, which may be there now
  if (state.dockTab === 'instrument' && state.activeInstrument && (waiting || ['soa', 'deck', 'notes', 'xy', 'eye'].includes(state.activeInstrument))) {
    renderInstrumentView(state.activeInstrument, document.getElementById('instrument-root'), state, instApi);
  }
}

/** Every drawn unit of the chip `comp` belongs to, itself first. They share one value and one package. */
function unitsOf(comp) {
  const others = (state.schematic?.components || []).filter((c) => isOtherUnit(c, comp));
  return [comp, ...others];
}

/** Remember a change so ⌘Z can take it back. */
function record(entry) {
  state.undoStack.push(entry);
  if (state.undoStack.length > 200) state.undoStack.shift();
  state.redoStack = [];
  return entry;
}

/** The Undo button of a message: only takes back what the message was about. */
function undoIfLast(entry) {
  if (state.undoStack.at(-1) === entry) stepHistory(false);
  else setStatus('Something else has changed since. ⌘Z steps back through it');
}

/** Keep the circuit and plot as they are, just before a change, for a look back with \\. */
function keepBefore(what) {
  endPeek();
  if (state.liveState !== 'stopped' || !state.simSummary) { state.before = null; return; }
  state.before = { what, traces: scopeCanvas.snapshotTraces(), circuit: circuitView() };
}

const circuitView = () => ({
  valueOverrides: new Map(schCanvas.valueOverrides), faults: new Map(schCanvas.faults), nodeVoltages: new Map(schCanvas.nodeVoltages),
  componentStates: new Map(schCanvas.componentStates), traceStats: new Map(schCanvas.traceStats), stressBadges: schCanvas.stressBadges,
});

function showCircuitView(view) {
  Object.assign(schCanvas, view);
  schCanvas.invalidateStaticCache();
  schCanvas.renderStatic();
  schCanvas.renderOverlay();
  if (state.selectedComp) updateInspectorLiveStats(state.selectedComp);
}

let _peekReturn = null;
/** While \\ is held: the circuit and plot as they were before the last change. */
function startPeek() {
  if (_peekReturn) return;
  if (!state.before || state.liveState !== 'stopped') { setStatus('Nothing has changed yet to look back from'); return; }
  if (state.playing) stopPlayback();
  _peekReturn = circuitView();
  showCircuitView(state.before.circuit);
  scopeCanvas.setPeek(state.before.traces);
  const note = document.getElementById('peek-note');
  note.textContent = `Before: ${state.before.what}`;
  note.classList.remove('hidden');
}

function endPeek() {
  if (!_peekReturn) return;
  const view = _peekReturn;
  _peekReturn = null;
  showCircuitView(view);
  scopeCanvas.setPeek(null);
  document.getElementById('peek-note').classList.add('hidden');
}

async function applyLocalEdit(comp, newVal, tryWarm, opts = {}) {
  const prev = state.valueOverrides.get(comp.id) ?? comp.value;
  if (prev === newVal) return;
  const now = Date.now();
  const top = state.undoStack.at(-1);
  const sameEdit = !opts.skipHistory && opts.coalesce && top?.kind === 'value' && top.comp.id === comp.id
    && (opts.gesture ? top.gesture === opts.gesture : !top.gesture && now - top.ts < 500);
  if (sameEdit) {
    endPeek();
    top.next = newVal;
    top.ts = now;
    state.redoStack = [];
  } else {
    keepBefore(`${comp.reference} was ${prev}`);
    if (!opts.skipHistory) {
      const entry = { kind: 'value', name: comp.reference, comp, prev, next: newVal, ts: now, gesture: opts.gesture };
      const set = (value) => applyLocalEdit(compById(comp.id) || comp, value, true, { skipHistory: true }); // the schematic may have been reloaded since
      record(Object.assign(entry, { undo: () => set(entry.prev), redo: () => set(entry.next) }));
    }
  }

  for (const unit of unitsOf(comp)) {
    if (newVal === unit.value) state.valueOverrides.delete(unit.id);
    else state.valueOverrides.set(unit.id, newVal);
  }

  syncTraceColors();
  updateUnsyncedBadge();
  schCanvas.renderStatic();
  schCanvas.renderOverlay();
  if (state.selectedComp && state.selectedComp.id === comp.id && !opts.fromSlider) {
    renderInspector(comp);
  } else if (opts.fromSlider) {
    const inp = document.getElementById('insp-val-input');
    if (inp) inp.value = newVal;
  }

  if (state.liveMode && state.liveState === 'running') {
    // Next continuous rolling live chunk picks up the override seamlessly while preserving .ic!
    return;
  }
  if (tryWarm && state.simSummary) {
    const { schematic } = state;
    try {
      const setup = runSetup();
      const summary = await invoke('warm_tune_component', { reference: comp.reference, newValue: newVal });
      if (state.schematic !== schematic) return;
      if (summary) await applySimulationSummary(summary, true, setup);
      return;
    } catch (_) {}
  }
  await runSimulation();
}

/** Give several parts new values in one step that ⌘Z takes back in one. Resolves once it has been simulated. */
async function applyValues(changes) {
  const wanted = changes.map(({ part, value }) => ({ comp: partNamed(part), value })).filter((c) => c.comp);
  const before = wanted.map(({ comp }) => ({ comp, value: state.valueOverrides.get(comp.id) ?? comp.value }));
  const set = (values) => {
    for (const { comp, value } of values) {
      for (const unit of unitsOf(compById(comp.id) || comp)) {
        if (value === unit.value) state.valueOverrides.delete(unit.id);
        else state.valueOverrides.set(unit.id, value);
      }
    }
    syncTraceColors();
    updateUnsyncedBadge();
    schCanvas.renderStatic();
    schCanvas.renderOverlay();
    if (state.selectedComp) renderInspector(state.selectedComp);
    return state.liveMode && state.liveState === 'running' ? null : runSimulation({ silentHistory: true });
  };
  keepBefore(before.map(({ comp, value }) => `${comp.reference} was ${value}`).join(', '));
  const entry = record({ name: describeChanges(changes), undo: () => set(before), redo: () => set(wanted) });
  await set(wanted);
  return entry;
}

/** Try the values a finding proposes, and say whether it is gone. */
async function tryFix(finding) {
  const entry = await applyValues(finding.remedy);
  const left = state.simSummary?.lint_findings?.some((f) => f.rule === finding.rule && f.reference === finding.reference);
  const set = describeChanges(finding.remedy);
  if (left) showToast(`${set} is not enough`, { tone: 'warn', actionLabel: 'Undo', onAction: () => undoIfLast(entry) });
  else if (state.projectPath) showToast(`${set} settles it`, { tone: 'ok', actionLabel: 'Write to KiCad…', onAction: () => openDiffGate() });
  else showToast(`${set} settles it`, { tone: 'ok', actionLabel: 'Undo', onAction: () => undoIfLast(entry) });
}

async function cycleComponentBypass(comp, explicitMode = null, opts = {}) {
  if (!comp) return;
  const prev = state.faults.get(comp.id) || 'NORMAL';
  const next = explicitMode || (prev === 'NORMAL' ? 'OPEN' : prev === 'OPEN' ? 'SHORT' : 'NORMAL');
  if (prev === next) return;

  keepBefore(`${comp.reference} was ${FAULT_NAMES[prev]}`);
  let entry = null;
  if (!opts.skipHistory) {
    const set = (mode) => cycleComponentBypass(compById(comp.id) || comp, mode, { skipHistory: true });
    entry = record({ name: comp.reference, prev: FAULT_NAMES[prev], next: FAULT_NAMES[next], undo: () => set(prev), redo: () => set(next) });
  }

  state.faultMarksClosed = false;
  if (next === 'NORMAL') state.faults.delete(comp.id);
  else state.faults.set(comp.id, next);

  syncTraceColors();
  schCanvas.renderStatic();
  schCanvas.renderOverlay();
  renderPhysicsReview();
  if (state.selectedComp && state.selectedComp.id === comp.id) renderInspector(comp);
  setStatus(`${comp.reference} ${FAULT_NAMES[next]}. ⌘Z undoes it`);
  if (!opts.skipHistory) {
    showToast(`${comp.reference} ${FAULT_NAMES[next]}`, {
      tone: next === 'NORMAL' ? 'ok' : 'warn',
      actionLabel: 'Undo',
      onAction: () => undoIfLast(entry),
    });
  }
  scopeCanvas.captureGhostTrail(1100);

  if (state.liveMode && state.liveState === 'running') {
    return;
  }
  await runSimulation();
}

function togglePinCallout(comp) {
  if (!comp) return;
  const idx = state.pinnedCallouts.indexOf(comp.id);
  if (idx >= 0) {
    state.pinnedCallouts.splice(idx, 1);
    setStatus(`Unpinned ${comp.reference}`);
  } else {
    if (state.pinnedCallouts.length >= 6) state.pinnedCallouts.shift();
    state.pinnedCallouts.push(comp.id);
    setStatus(`Pinned ${comp.reference} (${state.pinnedCallouts.length}/6)`);
  }
  syncTraceColors();
  schCanvas.renderOverlay();
  renderPinnedCalloutsPanel();
  if (state.focusLockedComp && state.focusLockedComp.id === comp.id) {
    document.getElementById('fc-btn-pin').classList.toggle('active', state.pinnedCallouts.includes(comp.id));
  }
  if (state.selectedComp && state.selectedComp.id === comp.id) renderInspector(comp);
}

function updateUnsyncedBadge() {
  let propCount = 0;
  for (const m of state.propertyPatches.values()) propCount += m.size;
  const edited = new Set([...state.valueOverrides.keys()].map((id) => compById(id)?.part ?? id));
  const n = edited.size + propCount + boardView.edits.length;
  elUnsyncedCount.textContent = String(n);
  elBtnDiff.classList.toggle('warn-btn', n > 0);
  rememberProjectView();
  fixes?.render();
  if (elProjDirtyDot) elProjDirtyDot.classList.toggle('hidden', n === 0);
  // Don't clutter the top bar with `Sync 0` on built-in demos that have no disk file yet
  elBtnDiff.classList.toggle('hidden', state.isDemo && n === 0);
}

function toggleProbe(netName) {
  const before = [...state.probedNets];
  const on = !state.probedNets.has(netName);
  const after = on ? [...before, netName] : before.filter((n) => n !== netName);
  record({ name: on ? `probe on ${netName}` : `removing the probe on ${netName}`, undo: () => setProbes(before), redo: () => setProbes(after) });
  return setProbes(after);
}

async function setProbes(nets) {
  state.probedNets = new Set(nets);
  const { solo } = scopeCanvas;
  if (solo && !state.probedNets.has(solo) && !scopeCanvas.mathDefs.some((m) => m.label === solo)) scopeCanvas.toggleSolo(solo); // or nothing would be left in the plot
  rememberProjectView();
  syncTraceColors();
  schCanvas.renderStatic();
  schCanvas.renderOverlay();
  renderProbePanel();
  if (state.selectedNet) renderNetInspector();
  if (state.simSummary) {
    await scopeCanvas.setSummary(state.simSummary, state.probedNets);
    renderScopeLegend();
    renderSuggestedProbes();
  }
}

const mathView = () => ({ defs: [...scopeCanvas.mathDefs], diffProbes: [...state.diffProbes] });

function setMath({ defs, diffProbes }) {
  scopeCanvas.setMathDefs(defs);
  state.diffProbes = diffProbes;
  schCanvas.diffProbes = diffProbes;
  schCanvas.renderOverlay();
  renderMathChipList();
  renderScopeLegend();
}

/** Plot an expression. `between` marks it on the schematic as the difference of two nets. */
function addMath(expr, pane = 0, between = null) {
  const before = mathView();
  const res = scopeCanvas.addMathExpression(expr, pane);
  if (!res.ok) return res;
  const { id, color, label } = res.def;
  const after = { defs: [...scopeCanvas.mathDefs], diffProbes: between ? [...before.diffProbes, { id, ...between, color, label }] : before.diffProbes };
  setMath(after);
  return { ...res, entry: record({ name: expr, undo: () => setMath(before), redo: () => setMath(after) }) };
}

function removeMath(idOrLabel) {
  const before = mathView();
  const def = before.defs.find((m) => m.id === idOrLabel || m.label === idOrLabel);
  if (!def) return;
  if (scopeCanvas.solo === def.label) scopeCanvas.toggleSolo(def.label);
  const after = { defs: before.defs.filter((m) => m !== def), diffProbes: before.diffProbes.filter((d) => d.id !== def.id) };
  setMath(after);
  record({ name: `removing ${def.expr}`, undo: () => setMath(before), redo: () => setMath(after) });
}

/** Add, replace or (with a null `entry`) remove something added to the simulation, then run. `probe` also plots a net. */
async function changeStimulus(id, entry, { probe = null } = {}) {
  const prev = state.virtualStimuli.find((s) => s.id === id) ?? null;
  const nets = [...state.probedNets];
  const withProbe = probe && !state.probedNets.has(probe) ? [...nets, probe] : nets;
  const set = async (stimulus, probes) => {
    state.virtualStimuli = await (stimulus ? invoke('set_virtual_stimulus', { entry: stimulus }) : invoke('remove_virtual_stimulus', { id })).catch(() => state.virtualStimuli);
    schCanvas.virtualStimuli = state.virtualStimuli;
    if (probes.length !== state.probedNets.size) await setProbes(probes);
    schCanvas.renderOverlay();
    await runSimulation();
  };
  record({ name: `${entry ? '' : 'removing '}${(entry ?? prev)?.label} on ${(entry ?? prev)?.net_name}`, undo: () => set(prev, nets), redo: () => set(entry, withProbe) });
  await set(entry, withProbe);
}

/** Say what a chip draws from a supply, or with null that it isn't known. It is kept in `probio.toml`. */
async function changeChipLoad(part, net, was, amps) {
  const set = async (value) => {
    try {
      await invoke('set_chip_load', { part, net, amps: value });
    } catch (e) {
      showToast(String(e), { tone: 'err' });
      return;
    }
    await runSimulation();
    if (state.selectedComp?.part === part) renderInspector(state.selectedComp);
  };
  record({ name: `current of ${part}`, undo: () => set(was), redo: () => set(amps) });
  await set(amps);
}

/** Read what chips draw again. A file that can't be read is reported with the limits. */
const loadChipLoads = () => invoke('load_chip_loads').catch(() => {});

/** What the user knows that no file says. The file it is in is read along with the chip loads. */
const given = createAssumptions(invoke, (err) => showToast(String(err), { tone: 'err' }));

/**
 * Unpinned, the inspector floats over the schematic so selecting a part never moves the canvas.
 * Pinned (or with no schematic on screen) it is a normal docked column.
 */
function placeInspector(comp = state.selectedComp, netAt = null) {
  const dock = document.getElementById('dock-right');
  const floating = !state.inspectorPinned && state.viewMode !== 'analysis';
  const parent = floating ? elPaneSch : document.getElementById('workbench');
  if (dock.parentElement !== parent) parent.append(dock);
  dock.classList.toggle('floating', floating);
  const box = !floating ? null : boardView.on ? boardView.canvas.selectionBox() : comp ? schCanvas._compScreenBox(comp) : netAt && { x: netAt[0], y: netAt[1], w: 0, h: 0 };
  if (box) {
    // Open on whichever side leaves the selected part (and its value label) visible.
    const w = dock.offsetWidth || 284;
    const coveredRight = box.x + box.w + 70 > schCanvas.width - w - 24;
    const coveredLeft = box.x < w + 24;
    const nowLeft = dock.classList.contains('on-left');
    if (coveredRight && coveredLeft) dock.classList.toggle('on-left', box.x + box.w / 2 > schCanvas.width / 2);
    else if (nowLeft ? coveredLeft : coveredRight) dock.classList.toggle('on-left', !nowLeft);
  }
  const open = !dock.classList.contains('collapsed');
  elPaneSch.classList.toggle('insp-right', floating && open && !dock.classList.contains('on-left'));
  schCanvas.rightInset = floating && open && !dock.classList.contains('on-left') ? dock.offsetWidth + 12 : 0;
  schCanvas.renderOverlay();
  if (boardView.canvas) boardView.canvas.rightInset = schCanvas.rightInset;
  elPaneSch.classList.toggle('insp-left', floating && open && dock.classList.contains('on-left'));
}

function selectComponent(comp) {
  state.selectedComp = comp;
  state.selectedNet = null;
  schCanvas.setSelectedComponentId(comp ? comp.id : null);
  boardView.select({ part: comp?.part });
  const dockR = document.getElementById('dock-right');
  if (comp) {
    if (isPassiveTunable(comp)) {
      state.knobBaseVal = parseKnobValue(state.valueOverrides.get(comp.id) ?? comp.value);
    }
    dockR.classList.remove('collapsed');
    elFocusCard.classList.remove('visible', 'locked');
    if (elInspTitle) elInspTitle.textContent = `${comp.reference} · ${(comp.lib_id || '').split(':').pop() || 'Part'}`;
  } else {
    if (!state.inspectorPinned) dockR.classList.add('collapsed');
    if (elInspTitle) elInspTitle.textContent = 'Inspector';
  }
  placeInspector(comp);
  syncMenuCheckmarks();
  renderInspector(comp);
}

/** The inspector for a net: what it reads now and every place it goes. */
function showNetInInspector(netName) {
  const net = state.schematic?.nets.find((n) => n.name === netName);
  if (!net) return;
  state.selectedNet = netName;
  boardView.select({ net: netName });
  document.getElementById('dock-right').classList.remove('collapsed');
  elFocusCard.classList.remove('visible', 'locked');
  if (elInspTitle) elInspTitle.textContent = `${netName} · Net`;
  placeInspector(null, schCanvas._netAnchorScreen(netName));
  renderNetInspector();
}

function renderNetInspector() {
  const net = state.schematic?.nets.find((n) => n.name === state.selectedNet);
  if (!net) return;
  const SHOWN = 14;
  const places = netPlaces(state.schematic, net);
  const v = net.is_ground ? 0 : schCanvas.nodeVoltages.get(net.name);
  const stats = schCanvas.traceStats.get(net.name);
  const probed = state.probedNets.has(net.name);
  const nameOf = (p) => (p.path === '/' ? state.projectTitle : sheetTrail(p.path).slice(1).map((s) => s.name).join(' › '));
  const drops = dropsByPin(state.simSummary);
  const pinHtml = ({ comp, id, number, name }) => `
    <button class="hrow net-pin" data-net-part="${comp.id}">
      <strong class="mono">${escapeHtml(comp.reference)}</strong>
      <span class="ellipsis t-soft grow">pin ${escapeHtml(number)}${name && name !== '~' && name !== number ? ` · ${escapeHtml(name)}` : ''}</span>
      ${dropHtml(drops.get(id))}
    </button>`;
  elInspector.innerHTML = `
    <div class="insp-pad">
      <div class="insp-head">
        <div class="shrinkable grow">
          <div class="insp-title"><span>${escapeHtml(net.name)}</span></div>
          <div class="insp-type">${net.is_ground ? 'Ground' : `On ${places.length} sheet${places.length === 1 ? '' : 's'}`}</div>
        </div>
        ${net.is_ground ? '' : `<button id="net-probe-btn" class="btn-flat ${probed ? 'accent' : ''}">${probed ? 'Probed' : 'Probe'}</button>`}
      </div>
    </div>
    <div class="insp-stats">
      <div class="insp-stat"><span class="eyebrow">Now</span><span class="figure" id="net-now">${Number.isFinite(v) ? escapeHtml(formatEngUnit(v, 'V', 3)) : '—'}</span></div>
      <div class="insp-stat"><span class="eyebrow">Average</span><span class="figure">${escapeHtml(stats?.avg_formatted ?? '—')}</span></div>
      <div class="insp-stat"><span class="eyebrow">Peak to peak</span><span class="figure">${escapeHtml(stats?.vpp_formatted ?? '—')}</span></div>
    </div>
    ${boardView.trackHtml()}
    ${boardWires.html(net.name)}
    ${net.is_ground ? '' : answers.html(net.name, stats?.avg_formatted ?? (Number.isFinite(v) ? formatEngUnit(v, 'V', 3) : ''))}
    ${places.map((p) => `
    <section class="insp-sec open net-place">
      <button class="insp-sec-head" type="button" data-net-sheet="${escapeHtml(p.path)}"><span>${escapeHtml(nameOf(p))}</span><span class="insp-aside">${p.path === schCanvas.sheetPath ? 'open' : 'show'}</span></button>
      <div class="insp-sec-body">
        ${p.pins.length ? p.pins.slice(0, SHOWN).map(pinHtml).join('') : '<div class="t-dim t-sm">Passes through</div>'}
        ${p.pins.length > SHOWN ? `<div class="t-dim t-sm">and ${p.pins.length - SHOWN} more</div>` : ''}
      </div>
    </section>`).join('')}`;
  boardView.wireTrack(elInspector);
  if (!net.is_ground) answers.wire(elInspector);
  document.getElementById('net-probe-btn')?.addEventListener('click', async () => { await toggleProbe(net.name); renderNetInspector(); });
  elInspector.querySelectorAll('[data-net-sheet]').forEach((b) => b.addEventListener('click', () => revealNet(net.name, b.dataset.netSheet)));
  // Look at each end without losing the net: hovering frames the part, a click goes to it.
  elInspector.querySelectorAll('[data-net-part]').forEach((b) => {
    const comp = compById(Number(b.dataset.netPart));
    b.addEventListener('pointerenter', () => schCanvas.setExternalHighlight({ compId: comp.id }));
    b.addEventListener('pointerleave', () => schCanvas.setExternalHighlight(null));
    b.addEventListener('click', () => { schCanvas.setExternalHighlight(null); spotlightComponent(comp); });
  });
}

/** Sheets from the top down to `path`, as `{ path, name }`. */
function sheetTrail(path) {
  const views = state.schematic?.sub_sheets || [];
  const trail = [];
  for (let v = views.find((x) => x.path === path); v; v = views.find((x) => x.path === v.parent)) trail.unshift(v);
  return [{ path: '/', name: state.projectTitle }, ...trail];
}

/** Path shown above the schematic. Hidden for single-sheet projects. */
function renderSheetCrumbs() {
  const el = document.getElementById('sheet-crumbs');
  const views = state.schematic?.sub_sheets || [];
  el.classList.toggle('hidden', !views.length);
  elPaneSch.classList.toggle('has-crumbs', views.length > 0);
  if (!views.length) return;
  const trail = sheetTrail(schCanvas.sheetPath);
  el.innerHTML = trail.map((s, i) => (i < trail.length - 1
    ? `<button class="crumb" data-sheet="${escapeHtml(s.path)}">${escapeHtml(s.name)}</button><span class="crumb-sep">›</span>`
    : `<button class="crumb here" id="crumb-menu" title="All sheets" aria-haspopup="menu">${escapeHtml(s.name)}<svg viewBox="0 0 12 12" fill="none" stroke="currentColor" stroke-width="1.6"><path d="M3 4.5L6 7.5L9 4.5"/></svg></button>`)).join('');
  el.querySelectorAll('[data-sheet]').forEach((b) => b.addEventListener('click', () => openSheet(b.dataset.sheet)));
  document.getElementById('crumb-menu').addEventListener('click', (e) => {
    e.stopPropagation();
    const r = e.currentTarget.getBoundingClientRect();
    const rows = [{ path: '/', name: state.projectTitle, depth: 0 }];
    const add = (parent, depth) => views.filter((v) => v.parent === parent).forEach((v) => { rows.push({ ...v, depth }); add(v.path, depth + 1); });
    add('/', 1);
    showContextMenu(r.left, r.bottom + 4, rows.map((s) => `
      <button class="ctx-item" data-go="${escapeHtml(s.path)}" style="padding-left:${10 + s.depth * 14}px"><span>${escapeHtml(s.name)}</span><span>${s.path === schCanvas.sheetPath ? '✓' : ''}</span></button>`).join(''), (menu) => {
      menu.querySelectorAll('[data-go]').forEach((b) => b.addEventListener('click', () => { hideContextMenu(); openSheet(b.dataset.go); }));
    });
  });
}

/** The canvas that is shown. Both move the same way. */
const activeCanvas = () => (boardView.on ? boardView.canvas : schCanvas);

function openSheet(path) {
  if (!schCanvas.setSheet(path)) return;
  if (state.selectedComp && !schCanvas._onSheet(state.selectedComp)) selectComponent(null);
  state.focusLockedComp = null;
  elFocusCard.classList.remove('visible', 'locked');
  renderSheetCrumbs();
  rememberProjectView();
  setStatus(sheetTrail(path).map((s) => s.name).join(' › '));
}

/** Show where a net is, opening its sheet if needed. */
function revealNet(netName, sheet = null) {
  const path = sheet ?? schCanvas.sheetForNet(netName);
  if (path == null) { setStatus(`${netName} has no wire to show`); return; }
  if (boardView.on && sheet == null) { schCanvas.selectedNetName = netName; state.selectedComp = null; showNetInInspector(netName); return; }
  boardView.show(false);
  if (state.viewMode === 'analysis') setViewMode('bench');
  openSheet(path);
  schCanvas.showNet(netName);
  showNetInInspector(netName);
}

function spotlightComponent(comp) {
  if (!comp) return;
  if (boardView.on && boardView.canvas.partNamed(comp.part)) {
    if (state.viewMode === 'analysis') setViewMode('bench');
    selectComponent(comp);
    boardView.canvas.bringIntoView();
    return;
  }
  boardView.show(false);
  openSheet(comp.sheet_path || '/');
  if (state.viewMode === 'analysis') setViewMode('bench');
  selectComponent(comp);
  schCanvas.focusComponent(comp);
  document.getElementById('btn-clear-spotlight').classList.remove('hidden');
}

function updateFocusCard(comp, sx, sy, locked = false) {
  // Enforce max 1 floating contextual overlay on the schematic (never overlap Inspector, Energy Ledger, or Error Banner!)
  const inspectorOpen = !document.getElementById('dock-right').classList.contains('collapsed');
  const errOpen = !elSpiceErrBanner.classList.contains('hidden');
  if (!comp || inspectorOpen || state.energyLedgerOpen || errOpen) {
    elFocusCard.classList.remove('visible', 'locked');
    return;
  }
  const val = state.valueOverrides.get(comp.id) ?? comp.value;
  const fault = state.faults.get(comp.id);
  const live = schCanvas.componentStates.get(comp.reference);
  document.getElementById('fc-ref').textContent = fault ? `${comp.reference} [${fault}]` : comp.reference;
  document.getElementById('fc-val').textContent = val;
  document.getElementById('fc-meta').textContent = live
    ? `${live.state_tag} · ${formatEngUnit(live.v_across, 'V')} · ${formatEngUnit(live.i_amps, 'A')} · ${formatEngUnit(live.power_w, 'W')}`
    : `${comp.lib_id}`;
  document.getElementById('fc-btn-pin').classList.toggle('active', state.pinnedCallouts.includes(comp.id));
  document.getElementById('fc-btn-bypass').classList.toggle('active', !!fault);

  const wrapRect = elPaneSch.getBoundingClientRect();
  const left = Math.min(Math.max(12, sx + 18), Math.max(12, wrapRect.width - 290));
  const top = Math.min(Math.max(12, sy - 16), Math.max(12, wrapRect.height - 118));
  elFocusCard.style.left = `${left}px`;
  elFocusCard.style.top = `${top}px`;
  elFocusCard.classList.add('visible');
  elFocusCard.classList.toggle('locked', !!locked);
}

document.getElementById('fc-btn-probe').addEventListener('click', () => {
  const c = state.focusLockedComp || state.selectedComp;
  if (!c || !state.schematic) return;
  for (const pid of c.pins || []) {
    const pin = state.schematic.pins[pid];
    const net = pin && pin.net != null ? state.schematic.nets[pin.net] : null;
    if (net && !net.is_ground) { toggleProbe(net.name); break; }
  }
});
document.getElementById('fc-btn-bypass').addEventListener('click', () => cycleComponentBypass(state.focusLockedComp || state.selectedComp));
document.getElementById('fc-btn-pin').addEventListener('click', () => togglePinCallout(state.focusLockedComp || state.selectedComp));
document.getElementById('fc-btn-inspect').addEventListener('click', () => {
  document.getElementById('dock-right').classList.remove('collapsed');
  syncMenuCheckmarks();
  const inp = document.getElementById('insp-val-input');
  if (inp) { inp.focus(); inp.select(); }
});

// ============================================================================
// Left Panels: Physics Review, Probes, Candidates, Offline Calculators
// ============================================================================
/** Mark parts whose simulated behaviour is not the real part's, and say how many next to the results. */
function syncModelNotes() {
  const notes = state.simSummary?.model_notes || [];
  schCanvas.modelNotes = new Map();
  for (const n of notes) {
    const seen = schCanvas.modelNotes.get(n.reference);
    schCanvas.modelNotes.set(n.reference, seen
      ? { left_out: seen.left_out || n.left_out, reason: `${seen.reason}; ${n.reason}` }
      : { left_out: n.left_out, reason: n.reason });
  }
  const all = [...schCanvas.modelNotes.values()];
  const out = all.filter((n) => n.left_out).length;
  const near = all.length - out;
  const el = document.getElementById('status-models');
  el.classList.toggle('hidden', !all.length);
  el.textContent = [near && `≈ ${near} approximated`, out && `${out} left out`].filter(Boolean).join(' · ');
}

/** How the user's own limits stand, for the verdict. */
let limitTally = null;
const limitsPanel = createLimitsPanel({
  host: document.getElementById('dock-body-limits'),
  invoke,
  signals: () => {
    const plotted = scopeCanvas.visibleTraces.map((t) => t.name);
    const others = (state.simSummary?.traces || []).map((t) => t.name).filter((n) => !plotted.includes(n) && !n.includes('#'));
    return [...plotted, ...others];
  },
  analysis: () => state.analysis,
  toast: showToast,
  onChange: (limits, results) => {
    scopeCanvas.setLimitLines(scopeLimitLines(limits, results));
    const { checked, passed } = tally(results);
    limitTally = { checked, passed };
    renderBoardChecks();
    const failing = passed < checked;
    const count = document.getElementById('limits-count');
    count.classList.toggle('hidden', !limits.length);
    count.classList.toggle('err', failing);
    count.textContent = checked ? `${passed}/${checked}` : String(limits.length);
    const status = document.getElementById('status-limits');
    status.classList.toggle('hidden', !checked);
    status.classList.toggle('err', failing);
    status.textContent = failing ? `${checked - passed} of ${checked} limits fail` : checked === 1 ? 'Limit passes' : `All ${checked} limits pass`;
  },
});
/** Show the Limits tab, with a new limit for `signal` ready to fill in. */
function openLimits(signal = null, measure = '', now = '') {
  setDockTab('limits');
  if (signal) limitsPanel.add(signal, measure, now);
}
// Limits can be edited in another window or in an editor meanwhile.
window.addEventListener('focus', () => { if (state.schematic) { limitsPanel.load({ quiet: true }); loadChipLoads(); given.load(); } });

/** Selected by a click on the board, whose parts are whole packages. */
function selectFromBoard(reference) {
  const comp = state.schematic?.components.find((c) => c.part === reference);
  schCanvas.selectedNetName = null;
  if (comp) selectComponent(comp);
  else { selectComponent(null); boardView.canvas.select({ part: reference }); setStatus(`${reference} · not on the schematic`); }
}

const marks = createMarks(schCanvas, document.getElementById('sch-marks'));

const answers = createCircuitAnswers(invoke, {
  chevron: () => CHEV_SVG,
  showNet: revealNet,
  showPart: (reference) => spotlightComponent(partNamed(reference)),
  point: (reference) => schCanvas.setExternalHighlight(reference && partNamed(reference) ? { compId: partNamed(reference).id } : null),
  parts: () => (state.simSummary?.verdict ? (state.schematic?.components || []).filter((c) => !c.exclude_from_sim && /^(R|C|L)\d/i.test(c.reference)).length : 0),
  running: () => state.simRunning || state.liveState !== 'stopped',
  mark: (result) => {
    boardView.show(false);
    marks.show({
      key: 'matters', title: `What moves ${result.net}`, note: 'Within each part’s tolerance', least: 'Less', most: 'Most',
      nets: new Map([[result.net, 1]]), parts: new Map(effects(result).map((p) => [p.reference, p.share])),
    });
  },
});

const boardView = createBoardView(invoke, {
  selectPart: selectFromBoard,
  selectNet: (name) => { state.selectedComp = null; schCanvas.setSelectedComponentId(null); schCanvas.selectedNetName = name; showNetInInspector(name); },
  clear: () => { schCanvas.selectedNetName = null; selectComponent(null); },
  edited: () => updateUnsyncedBadge(),
  loaded: (there) => boardWires.available(there),
  run: () => (state.liveState === 'stopped' ? runSimulation({ silentHistory: true }) : null),
  record,
  say: setStatus,
  warn: (text) => showToast(text, { tone: 'warn', durationMs: 6000 }),
  redraw: () => { if (!state.selectedComp && state.selectedNet) renderNetInspector(); },
  drawn: () => findings?.position(),
  shown: (on) => {
    schCanvas.setCovered(on);
    findings?.position();
    elFocusCard.classList.remove('visible', 'locked');
    if (on) {
      boardView.canvas.trackpadPanMode = schCanvas.trackpadPanMode;
      boardView.select({ part: state.selectedComp?.part, net: state.selectedNet });
      boardView.canvas.bringIntoView();
    } else if (state.selectedComp) {
      openSheet(state.selectedComp.sheet_path || '/');
      schCanvas.bringIntoView(state.selectedComp);
    }
    placeInspector();
    if (state.selectedNet) renderNetInspector();
  },
});

start = createStart(document.getElementById('start-card'), localStorage, {
  pick: () => invoke('pick_kicad_file').catch((err) => { setStatus(`File picker error: ${err}`); return null; }),
  load: loadLocalProject,
  review: async () => {
    findings.set([]);
    const project = state.projectPath;
    const done = openInstrument('review');
    setViewMode('split'); // the card and the board stay in view beside the progress
    await done;
    return state.projectPath === project ? findings.rows : null;
  },
  show: () => { if (boardView.available) boardView.show(true); findings.select(1); },
  version: () => state.hasSimulator !== false,
});

installPickLists();

/** Values and properties that differ from the schematic file, once per chip. */
function listEdits() {
  const values = [...state.valueOverrides].map(([id, value]) => [compById(id), value])
    .filter(([c]) => c && unitsOf(c).every((u) => u.id >= c.id))
    .map(([c, value]) => ({ name: `Value of ${c.part}`, was: c.value, will: value, remove: () => applyValues([{ part: c.reference, value: c.value }]) }));
  const properties = [...state.propertyPatches].flatMap(([id, all]) => [...all].map(([name, value]) => ({ name: `${name} of ${compById(id)?.part ?? id}`, was: '', will: value, remove: () => { all.delete(name); if (!all.size) state.propertyPatches.delete(id); updateUnsyncedBadge(); } })));
  return [...values, ...properties, ...boardView.listEdits()];
}

fixes = createFixList({ panel: document.getElementById('fixes-panel'), tab: document.getElementById('dock-tab-fixes'), countEl: document.getElementById('fixes-count') }, localStorage, {
  project: () => state.projectPath || state.projectTitle,
  title: () => state.projectTitle,
  edits: listEdits,
  show: (f) => { if (f.place && boardView.available) instApi.showPlace(f.place.at, f.place.layer); else showFinding(f); },
  open: openFinding,
  review: () => { state.reviewWithFixes = true; openInstrument('review'); },
  write: openDiffGate,
  copy: copyText,
  isOpen: () => state.dockTab === 'fixes',
});

document.addEventListener('stop-tool', () => invoke('stop_tool').catch(() => {}));

/** Finding pins and their card over whichever canvas is in view. */
findings = createFindings({ layer: document.getElementById('pin-layer'), cardEl: document.getElementById('finding-card'), button: document.getElementById('tool-findings') }, {
  boardShown: () => boardView.on,
  placeOnBoard: (r) => {
    const at = r.place ?? boardView.canvas?.placeOf(r)?.at;
    return at ? boardView.canvas.worldToScreen(at) : null;
  },
  placeOnSheet: (r) => schCanvas.placeOf(r),
  go: showFinding,
  open: openFinding,
  accept: async (r, reason) => {
    try { await invoke('accept_finding', { finding: asFinding(r), reason }); } catch (err) { showToast(String(err), { tone: 'warn' }); return; }
    findings.set(findings.rows.filter((one) => one !== r));
    if (state.activeInstrument === 'review') renderInstrumentView('review', document.getElementById('instrument-root'), state, instApi);
  },
  isCurrent: () => reviewIsCurrent(state, instApi),
});

/** Show what a finding is about, on the canvas in view. */
function showFinding(r) {
  if (state.viewMode === 'analysis') setViewMode('bench');
  const place = boardView.on ? (r.place ? { at: r.place, layer: null } : boardView.canvas.placeOf(r)) : null;
  if (place) { boardView.showPlace(place.at, place.layer, 40); return; }
  const comp = r.part && (partNamed(r.part) ?? state.schematic?.components.find((c) => c.part === r.part));
  if (comp) spotlightComponent(comp); else if (r.net) revealNet(r.net); else openFinding(r);
}

/** Open the tool with the evidence of a finding. */
function openFinding(r) {
  if (r.kind) openInstrument(r.kind, { ...(r.part && { part: r.part }), ...((r.net || r.kind === 'xtalk') && { net: r.net || '' }) });
  else if (r.part) instApi.showPart(r.part);
  else openLimits();
}

const kicadLink = createKicadLink(invoke, {
  changed: async (unsaved) => {
    await boardView.load();
    boardView.markUnsaved(unsaved);
    setStatus(unsaved ? 'Using the board as it is open in KiCad, not saved there yet' : 'The board changed in KiCad');
    if (!state.liveMode && !state.simRunning) await runSimulation({ silentHistory: true });
  },
  unsaved: (unsaved) => boardView.markUnsaved(unsaved),
  pickPart: (reference) => {
    const comp = state.schematic?.components.find((c) => c.part === reference);
    if (!comp || comp.part === state.selectedComp?.part) return;
    // The plots stay in view if that is what is being looked at.
    if (state.viewMode === 'analysis') selectComponent(comp); else spotlightComponent(comp);
    setStatus(`${reference} is selected in KiCad`);
  },
  pickNet: (net) => {
    if (net === state.selectedNet) return;
    if (state.viewMode === 'analysis') { state.selectedComp = null; schCanvas.selectedNetName = net; showNetInInspector(net); } else revealNet(net);
    setStatus(`${net} is selected in KiCad`);
  },
  say: setStatus,
  warn: (text) => showToast(text, { tone: 'warn', durationMs: 6000 }),
});

/** A button in KiCad's board editor that opens the board here. */
async function addKicadButton() {
  try { showToast(await invoke('add_kicad_button')); } catch (err) { showToast(String(err), { tone: 'warn', durationMs: 7000 }); }
}

/** Select in KiCad what is selected here. */
function showSelectionInKicad() {
  if (state.selectedComp) kicadLink.show({ part: state.selectedComp.part });
  else if (state.selectedNet) kicadLink.show({ net: state.selectedNet });
  else setStatus('Select a part or a net first');
}

const boardWires = createBoardWires(invoke, {
  changed: () => { rememberProjectView(); if (!state.liveMode) runSimulation(); },
  synced: () => syncSegmentedThumbs(),
});

/** Get the board of the project ready, with the widths that were being tried when it was last open. */
async function openBoard(saved) {
  const ready = boardView.load();
  boardView.markUnsaved(false);
  ready.then(() => kicadLink.look());
  if (!saved) return;
  await ready;
  if (await boardView.restore(saved)) showToast('Restored the track widths you were trying');
  else showToast('The board changed, so the track widths you tried are gone', { tone: 'warn', durationMs: 6000 });
}

const partNamed = (reference) => state.schematic?.components.find((c) => c.reference === reference);

/** The verdict on the board, in the Checks tab, on its button and in the status bar. */
function renderBoardChecks() {
  const sum = state.simSummary;
  if (!sum?.verdict) return;
  renderChecks(document.getElementById('dock-body-linter'), sum, limitTally, {
    find: partNamed,
    point: (id) => schCanvas.setExternalHighlight(id === null ? null : { compId: id }),
    go: (id, place) => {
      const comp = compById(id);
      if (place && boardView.available) {
        if (state.viewMode === 'analysis') setViewMode('bench');
        if (comp) selectComponent(comp);
        boardView.showPlace(place);
      } else if (comp) spotlightComponent(comp);
    },
    fix: tryFix,
    hasBoard: boardView.available,
  });
  const verdict = boardVerdict(sum.verdict);
  const count = document.getElementById('lint-count');
  count.textContent = String(countToAct(sum.lint_findings));
  count.classList.toggle('err', sum.verdict.level === 'problem');
  const status = document.getElementById('status-verdict');
  status.className = `status-verdict ${verdict.tone}`;
  status.textContent = verdict.headline;
  status.title = verdict.detail || 'Show what was checked';
}

function clearBoardChecks() {
  document.getElementById('dock-body-linter').innerHTML = '<pre class="console-pre" id="linter-pre">Run the simulation to check the circuit.</pre>';
  const count = document.getElementById('lint-count');
  count.textContent = '0';
  count.classList.remove('err');
  document.getElementById('status-verdict').classList.add('hidden');
}

/** Something is missing from the circuit that makes its results meaningless, and the user can add it. */
function circuitNeedsAttention() {
  const sum = state.simSummary;
  return !!sum && (sum.has_signal === false && state.analysis === 'tran' || supplyRows(sum.rails, sum.node_dc_voltages).some((r) => r.dead));
}

/** Where each supply gets its voltage, and whether anything makes the circuit move. */
function renderCircuitPower() {
  const el = document.getElementById('circuit-power-list');
  const sum = state.simSummary;
  if (!sum) { el.innerHTML = '<div class="t-dim">Run a simulation to check.</div>'; return; }
  const volts = (v) => escapeHtml(formatEngUnit(v, 'V'));
  const rows = supplyRows(sum.rails, sum.node_dc_voltages).map((r) => {
    const how = r.dead ? '<b>0 V.</b> Nothing feeds it'
      : r.from === 'name' ? `Held at ${volts(r.volts)}, from its name`
        : r.from === 'added' ? `Held at ${volts(r.volts)}, set by you`
          : r.from === 'part' ? `${volts(r.volts)} from ${escapeHtml(r.part)}, taken to be plugged in`
            : `${volts(r.volts)} from the circuit`;
    const button = r.from === 'schematic' || (r.from === 'unknown' && !r.dead) ? ''
      : `<button class="link-btn" data-supply="${escapeHtml(r.net)}">${r.dead ? 'Set…' : 'Change…'}</button>`;
    return `<div class="hrow model-note"><strong class="mono">${escapeHtml(r.net)}</strong><span class="grow">${how}</span>${button}</div>`;
  });
  if (sum.has_signal === false && state.analysis === 'tran') {
    rows.unshift('<div class="hrow model-note"><strong>Signal</strong><span class="grow"><b>None.</b> Every voltage stays steady</span><button class="link-btn" data-add-signal>Add…</button></div>');
  }
  // Nothing gives it a voltage, and no supply has a name to offer one for.
  const dead = !sum.rails?.length && Object.values(sum.node_dc_voltages || {}).every((v) => Math.abs(v) < 0.01);
  if (dead) rows.push('<div class="hrow model-note"><strong>Supply</strong><span class="grow"><b>None.</b> Nothing on the sheet gives a voltage</span><button class="link-btn" data-add-supply>Add…</button></div>');
  const zero = state.schematic?.assumed_ground;
  if (zero) rows.push(`<div class="hrow model-note"><strong class="mono">${escapeHtml(zero)}</strong><span class="grow">Taken as 0 V, because no net is named GND</span></div>`);
  el.innerHTML = rows.join('') || '<div class="t-dim">Powered and driven by sources on the schematic.</div>';
  el.querySelector('[data-add-supply]')?.addEventListener('click', () => openSupplyModal(null));
  el.querySelectorAll('[data-supply]').forEach((b) => b.addEventListener('click', () => openSupplyModal(b.dataset.supply)));
  el.querySelector('[data-add-signal]')?.addEventListener('click', () => openVirtualFuncGenModal(null));
}

function renderModelNotes() {
  const rows = [...schCanvas.modelNotes].sort((a, b) => b[1].left_out - a[1].left_out);
  document.getElementById('model-notes-count').textContent = String(rows.length);
  document.getElementById('model-notes-list').innerHTML = rows.length
    ? rows.map(([ref, n]) => {
      const comp = state.schematic?.components.find((c) => c.reference === ref);
      return `<div class="hrow model-note" ${comp ? `data-spot-comp="${comp.id}"` : ''}>
        <strong class="mono">${escapeHtml(ref)}</strong>
        <span class="grow"><b>${n.left_out ? 'Left out:' : 'Approximated:'}</b> ${escapeHtml(n.reason)}</span>
        ${comp && /no model for this part|can't tell|not found/.test(n.reason) ? `<button class="link-btn" data-find-model="${comp.id}">Find…</button>` : ''}
      </div>`;
    }).join('')
    : `<div class="t-dim">${state.simSummary ? 'Every part uses its own model.' : 'Run a simulation to check.'}</div>`;
  document.querySelectorAll('[data-find-model]').forEach((b) => b.addEventListener('click', (ev) => {
    ev.stopPropagation();
    const comp = compById(Number(b.dataset.findModel));
    if (!comp) return;
    if (!schCanvas._onSheet(comp)) openSheet(comp.sheet_path || '/');
    schCanvas.focusComponent(comp);
    selectComponent(comp);
    const input = document.getElementById('model-search-input');
    const sec = input?.closest('.insp-sec');
    if (sec && !sec.classList.contains('open')) sec.querySelector('.insp-sec-head').click();
    input?.focus();
  }));
}

function renderPhysicsReview() {
  renderCircuitPower();
  renderModelNotes();
  const rText = document.getElementById('readiness-text');
  const rDot = document.getElementById('readiness-dot');
  const badge = document.getElementById('audit-badge');

  // What a part is simulated as has a section of its own, and ratings nobody writes down are not a fault.
  const quiet = { Tolerance: 'tolerance', Power_Rating: 'power rating' };
  const shown = state.issues.filter((i) => !quiet[i.field] && i.field !== 'Sim.Name');
  const unrated = Object.entries(quiet).map(([field, name]) => [state.issues.filter((i) => i.field === field).length, name]).filter(([n]) => n);
  const blocking = state.issues.filter((i) => i.severity === 'RequiredBeforeRun').length;
  if (state.readiness) {
    rText.textContent = state.readiness.headline;
    rDot.className = `st-dot ${blocking ? 'err' : shown.length ? 'warn' : ''}`;
  } else {
    rText.textContent = 'No project loaded';
    rDot.className = 'st-dot muted';
  }

  const auditEl = document.getElementById('step-audit-list');
  document.getElementById('review-param-count').textContent = shown.length ? `${shown.length} item${shown.length === 1 ? '' : 's'}` : '';
  auditEl.innerHTML = (shown.length
    ? shown
        .map((iss) => `<div class="hrow model-note" data-spot-comp="${iss.component}">
          <strong class="mono ${iss.severity === 'RequiredBeforeRun' ? 't-bad' : 't-warn'}">${escapeHtml(iss.reference)}</strong>
          <span class="t-soft grow">${escapeHtml(iss.message.replace(`${iss.reference}: `, '').replace(`${iss.reference} `, ''))}</span>
        </div>`)
        .join('')
    : '<div class="t-ok t-sm">Every value can be read.</div>')
    + unrated.map(([n, name]) => `<div class="t-dim t-sm">${n} part${n === 1 ? '' : 's'} without a ${name}. Usual ones are assumed.</div>`).join('');

  const bypEl = document.getElementById('review-bypass-list');
  const bypEntries = [...state.faults.entries()];
  document.getElementById('review-bypass-count').textContent = String(bypEntries.length);
  bypEl.innerHTML = bypEntries.length
    ? bypEntries
        .map(([cid, mode]) => {
          const c = compById(cid);
          return `<div class="hrow" data-spot-comp="${cid}">
            <strong class="mono">${escapeHtml(c ? c.reference : `#${cid}`)}</strong>
            <span class="tag-flat ${mode === 'OPEN' ? 'warn' : 'err'}">${FAULT_NAMES[mode] || escapeHtml(mode)}</span>
          </div>`;
        })
        .join('')
    : `<div class="t-dim t-sm">None. ⌘⇧D bypasses the selected part.</div>`;

  const hasErr = blocking > 0;
  const hasWarn = !hasErr && (circuitNeedsAttention() || bypEntries.length > 0);
  badge.textContent = blocking ? `${blocking} to fix` : shown.length ? 'Worth a look' : 'Ready';
  badge.className = `tag-flat ${blocking ? 'err' : shown.length ? 'warn' : 'ok'}`;
  const railDot = document.getElementById('rail-diag-dot');
  if (railDot) {
    railDot.classList.toggle('hidden', !hasErr && !hasWarn);
    railDot.classList.toggle('err', hasErr);
  }

  document.querySelectorAll('#rail-pane-review [data-spot-comp]').forEach((row) => {
    const cid = Number(row.dataset.spotComp);
    row.addEventListener('click', () => {
      const comp = compById(cid);
      if (comp) spotlightComponent(comp);
    });
    row.addEventListener('mouseenter', () => schCanvas.setExternalHighlight({ compId: cid }));
    row.addEventListener('mouseleave', () => schCanvas.setExternalHighlight(null));
  });
}

/** Split a sub-sheet net (`CH1_Filter_mid`) into its own name and the sheet it belongs to. */
function netNameParts(name) {
  const owner = (state.schematic?.sub_sheets || [])
    .map((v) => sheetTrail(v.path).slice(1).map((s) => s.name.replace(/\//g, '_')).join('_'))
    .filter((prefix) => name.startsWith(`${prefix}_`))
    .sort((a, b) => b.length - a.length)[0];
  return owner ? { own: name.slice(owner.length + 1), sheet: owner } : { own: name, sheet: '' };
}

function renderProbePanel() {
  const el = document.getElementById('step-probe-list');
  const allNonGnd = (state.schematic ? state.schematic.nets : []).filter((n) => !n.is_ground);
  const named = allNonGnd.filter((n) => !isUnnamedNet(n.name));
  const nets = (state.showUnnamedNets || named.length === 0) ? allNonGnd : named;
  document.getElementById('probe-count-badge').textContent = `${state.probedNets.size} active`;
  el.innerHTML = nets
    .map((n) => {
      const active = state.probedNets.has(n.name);
      const col = schCanvas.traceColors.get(n.name) || 'var(--ink-4)';
      const { own, sheet } = netNameParts(n.name);
      return `<div class="hrow ${active ? 'on' : ''}" data-probe-net="${escapeHtml(n.name)}">
        <span class="net-row-name" title="${escapeHtml(n.name)}">
          <span class="swatch-dot" style="background:${col}"></span>
          <span class="mono">${escapeHtml(own)}</span>
          ${sheet ? `<span class="net-row-sheet">${escapeHtml(sheet)}</span>` : ''}
        </span>
        <span class="mono" style="font-size:var(--fs-xs);color:${active ? 'var(--accent-text)' : 'var(--ink-4)'}">${active ? 'ON' : 'OFF'}</span>
      </div>`;
    })
    .join('') || '<div class="t-dim t-sm">This circuit has no nets besides ground.</div>';
  el.querySelectorAll('[data-probe-net]').forEach((row) => {
    const netName = row.dataset.probeNet;
    row.addEventListener('click', () => toggleProbe(netName));
    row.addEventListener('contextmenu', (e) => {
      e.preventDefault();
      showContextMenu(e.clientX, e.clientY, `
        <div class="ctx-head">${escapeHtml(netName)}</div>
        <button class="ctx-item" data-cx="show"><span>Show on Schematic</span></button>`, (menu) => {
        menu.querySelector('[data-cx="show"]').addEventListener('click', () => { hideContextMenu(); revealNet(netName); });
      });
    });
    row.addEventListener('mouseenter', () => {
      schCanvas.setExternalHighlight({ netName });
      if (state.probedNets.has(netName)) scopeCanvas.setHoveredTrace(netName);
      else scopeCanvas.setHoverGhostNet(netName);
    });
    row.addEventListener('mouseleave', () => {
      schCanvas.setExternalHighlight(null);
      scopeCanvas.setHoveredTrace(null);
      scopeCanvas.setHoverGhostNet(null);
    });
  });
}

function renderPinnedCalloutsPanel() {
  const el = document.getElementById('pinned-callout-list');
  document.getElementById('pinned-callout-count').textContent = `${state.pinnedCallouts.length}/6`;
  el.innerHTML = state.pinnedCallouts.length
    ? state.pinnedCallouts
        .map((cid) => {
          const c = compById(cid);
          return `<div class="hrow" data-unpin="${cid}">
            <strong class="t-ok mono">${escapeHtml(c ? c.reference : `#${cid}`)}</strong>
            <span class="t-xs t-dim">Remove ✕</span>
          </div>`;
        })
        .join('')
    : `<div class="t-dim t-sm">Select a part and press Pin to keep its readings in view.</div>`;
  el.querySelectorAll('[data-unpin]').forEach((row) => {
    row.addEventListener('click', () => {
      const c = compById(Number(row.dataset.unpin));
      if (c) togglePinCallout(c);
    });
  });
}

let _candHoverTimer = null;
function renderCandidateList() {
  const el = document.getElementById('step-history-list');
  document.getElementById('history-badge').textContent = String(state.history.length);
  if (!state.history.length) {
    el.innerHTML = `<div class="t-dim t-sm">Every run is kept here to compare with.</div>`;
    return;
  }
  el.innerHTML = state.history
    .map((h, idx) => {
      const isPinned = state.pinnedCandidateId === h.id;
      const barPct = Math.min(100, Math.max(8, h.maxSoaPct || 14));
      const barClass = !h.pass ? 'err' : h.maxSoaPct >= 80 ? 'warn' : '';
      return `<div class="cand-row ${isPinned ? 'pinned' : ''}" data-cand-idx="${idx}">
        <div class="cand-top">
          <span class="row gap-7">
            <span class="st-dot ${h.pass ? '' : 'err'}"></span>
            <strong class="mono">${h.starred ? '★ ' : ''}${escapeHtml(h.title)}</strong>
          </span>
          <span class="t-dim t-xs mono">${escapeHtml(h.analysis)} · ${h.ms}ms</span>
        </div>
        <div class="cand-sub mono">
          <span>${escapeHtml(h.primarySummary)}</span>
          <span>stress ${h.maxSoaPct.toFixed(0)}%</span>
        </div>
        <div class="cand-bar"><div class="cand-bar-fill ${barClass}" style="width:${barPct}%"></div></div>
      </div>`;
    })
    .join('');

  el.querySelectorAll('[data-cand-idx]').forEach((card) => {
    const idx = Number(card.dataset.candIdx);
    card.addEventListener('pointerenter', () => {
      clearTimeout(_candHoverTimer);
      _candHoverTimer = setTimeout(() => {
        const item = state.history[idx];
        if (item && item.tracesSnapshot) scopeCanvas.setPreviewGhost(item.tracesSnapshot);
      }, 100);
    });
    card.addEventListener('pointerleave', () => {
      clearTimeout(_candHoverTimer);
      scopeCanvas.clearPreviewGhost();
    });
    card.addEventListener('click', () => {
      const item = state.history[idx];
      if (item && item.tracesSnapshot) {
        state.pinnedCandidateId = item.id;
        scopeCanvas.baselineTraces = item.tracesSnapshot;
        scopeCanvas.wipeEnabled = true;
        document.getElementById('scope-wipe-btn').classList.add('on');
        scopeCanvas.clearPreviewGhost();
        scopeCanvas.renderStatic();
        scopeCanvas.renderOverlay();
        renderCandidateList();
        setStatus(`Comparing with ${item.title}`);
      }
    });
  });
}

function saveDesignSnapshot() {
  if (!state.history.length) return;
  const top = state.history[0];
  top.starred = true;
  top.title = `Snapshot ${top.time}`;
  renderCandidateList();
  setStatus(`Kept the run from ${top.time}`);
}

const CALC_SCHEMAS = {
  rc_filter: [
    { key: 'r_ohm', label: 'R, Ω (0 to find it)', def: '10k' },
    { key: 'c_farad', label: 'C, F (0 to find it)', def: '10n' },
    { key: 'target_fc_hz', label: 'Cutoff, Hz', def: '' },
  ],
  voltage_divider: [
    { key: 'v_in', label: 'Input, V', def: '12' },
    { key: 'v_out', label: 'Output, V', def: '3.3' },
    { key: 'r_total', label: 'Total resistance, Ω', def: '20k' },
  ],
  buck_converter: [
    { key: 'v_in', label: 'Input, V', def: '12' },
    { key: 'v_out', label: 'Output, V', def: '3.3' },
    { key: 'i_out', label: 'Load, A', def: '2' },
    { key: 'f_sw_hz', label: 'Switching frequency, Hz', def: '500k' },
  ],
  opamp_gain: [
    { key: 'target_gain', label: 'Gain', def: '10' },
    { key: 'r_in', label: 'Input resistor, Ω', def: '10k' },
  ],
  pcb_trace: [
    { key: 'current_a', label: 'Current, A', def: '2' },
    { key: 'temp_rise_c', label: 'Temperature rise, °C', def: '10' },
    { key: 'copper_oz', label: 'Copper, oz', def: '1' },
  ],
};

function renderCalculatorUI() {
  const fieldsEl = document.getElementById('calc-fields');
  const schema = CALC_SCHEMAS[state.calcKind] || CALC_SCHEMAS.rc_filter;
  fieldsEl.innerHTML = schema
    .map((f) => `<div class="field">
      <label class="field-head"><span>${escapeHtml(f.label)}</span></label>
      <input class="eng-input calc-inp" data-calc-key="${f.key}" value="${escapeHtml(f.def)}" />
    </div>`)
    .join('');
  fieldsEl.querySelectorAll('.calc-inp').forEach((inp) => {
    inp.addEventListener('input', () => evaluateCalculator());
    attachNumericNudge(inp, { onCommit: () => evaluateCalculator() });
  });
  evaluateCalculator();
}

async function evaluateCalculator() {
  const outEl = document.getElementById('calc-output');
  const params = {};
  document.querySelectorAll('#calc-fields .calc-inp').forEach((inp) => {
    if (inp.value.trim()) params[inp.dataset.calcKey] = inp.value.trim();
  });
  try {
    const res = await invoke('run_design_calculator', { kind: state.calcKind, params });
    let rows = [];
    let applyVal = null;
    if (state.calcKind === 'rc_filter') {
      rows = [
        ['Cutoff fc (E24)', res.cutoff_formatted],
        ['R (E24)', res.r_formatted],
        ['C (E24)', res.c_formatted],
        ['τ = RC', formatEngUnit(res.tau_s, 's')],
      ];
      applyVal = formatSpiceSafeVal(res.r_snapped_e24);
    } else if (state.calcKind === 'voltage_divider') {
      rows = [
        ['Rtop (E24)', res.r_top_formatted],
        ['Rbot (E24)', res.r_bot_formatted],
        ['Vout actual', `${res.v_out_actual.toFixed(3)} V (${res.error_pct >= 0 ? '+' : ''}${res.error_pct.toFixed(2)}%)`],
        ['Iq / Ptot', `${formatEngUnit(res.quiescent_current_a, 'A')} · ${formatEngUnit(res.total_power_w, 'W')}`],
      ];
      applyVal = res.r_top_spice;
    } else if (state.calcKind === 'buck_converter') {
      rows = [
        ['Duty Cycle', `${(res.duty_cycle * 100).toFixed(1)}%`],
        ['L (E24)', res.l_formatted],
        ['Ipeak / ΔIL', `${res.i_peak_a.toFixed(2)} A / ${res.i_ripple_a.toFixed(2)} A`],
        ['Cout (E24)', res.c_out_formatted],
      ];
      applyVal = res.l_spice;
    } else if (state.calcKind === 'opamp_gain') {
      rows = [
        ['Rin (E24)', res.r_in_formatted],
        ['Rfb (E24)', res.r_fb_formatted],
        ['Actual Gain', `${res.actual_gain.toFixed(3)}× (${res.gain_db.toFixed(1)} dB)`],
        ['Error', `${res.error_pct >= 0 ? '+' : ''}${res.error_pct.toFixed(2)}%`],
      ];
      applyVal = res.r_fb_spice;
    } else if (state.calcKind === 'pcb_trace') {
      rows = [
        ['Min Width', `${res.width_mm.toFixed(2)} mm (${res.width_mil.toFixed(1)} mil)`],
        ['R / cm', formatEngUnit(res.resistance_ohm_per_cm, 'Ω')],
        ['Drop / cm', formatEngUnit(res.voltage_drop_v_per_cm, 'V')],
        ['Loss / cm', formatEngUnit(res.power_loss_w_per_cm, 'W')],
      ];
    }
    const applyBtn = applyVal && state.selectedComp
      ? `<button id="btn-calc-apply" class="mt-6 wide btn-flat accent">Apply ${escapeHtml(applyVal)} → ${escapeHtml(state.selectedComp.reference)}</button>`
      : '';
    outEl.innerHTML = rows
      .map(([k, v]) => `<div class="kv-row mono"><span class="t-dim">${escapeHtml(k)}</span><strong class="t-ok">${escapeHtml(v)}</strong></div>`)
      .join('') + applyBtn;
    const btn = document.getElementById('btn-calc-apply');
    if (btn && state.selectedComp && applyVal) {
      btn.addEventListener('click', () => applyLocalEdit(state.selectedComp, applyVal, true));
    }
  } catch (err) {
    outEl.innerHTML = `<span class="t-warn t-sm">${escapeHtml(String(err))}</span>`;
  }
}

// ============================================================================
// Energy & Power Loss Ledger, Inline Value Editor, Context Menus, Math & Rescue
// ============================================================================
function toggleEnergyLedger() {
  state.energyLedgerOpen = !state.energyLedgerOpen;
  if (state.energyLedgerOpen) {
    elFocusCard.classList.remove('visible', 'locked');
    hideSpiceErrorBanner();
  }
  elEnergyLedger.classList.toggle('hidden', !state.energyLedgerOpen);
  syncMenuCheckmarks();
  if (state.energyLedgerOpen) renderEnergyLedger();
}

function renderEnergyLedger() {
  if (!state.energyLedgerOpen || !state.schematic) return;
  let pIn = 0;
  let pLoad = 0;
  let pLoss = 0;
  let storedJ = 0;
  const rows = [];

  for (const comp of state.schematic.components || []) {
    if (comp.reference.startsWith('#') || comp.exclude_from_sim) continue;
    const st = schCanvas.componentStates.get(comp.reference);
    if (!st) continue;
    const refUp = comp.reference.toUpperCase();
    const isSource = refUp.startsWith('V') || refUp.startsWith('I');
    const isCap = refUp.startsWith('C');
    const isInd = refUp.startsWith('L') && !refUp.startsWith('LED') && !refUp.startsWith('LD');
    const isRes = refUp.startsWith('R');
    const valNum = parseEngNumber(state.valueOverrides.get(comp.id) ?? comp.value, 0);

    if (isCap && valNum > 0) storedJ += 0.5 * valNum * st.v_across * st.v_across;
    if (isInd && valNum > 0) storedJ += 0.5 * valNum * st.i_amps * st.i_amps;

    if (isSource) {
      // Source delivers positive power when V*I < 0 in passive sign convention; take |P| for net delivered
      pIn += st.power_w;
      rows.push({ ref: comp.reference, id: comp.id, role: 'source', p: st.power_w, canLoad: false, isLoad: false });
    } else if (!isCap && !isInd) {
      const autoLoad = /^RL\d*$/i.test(comp.reference) || /^LED|^LD/i.test(comp.reference);
      const isLoad = state.loadRefs.has(comp.reference) || (state.loadRefs.size === 0 && autoLoad);
      if (isLoad) pLoad += st.power_w;
      else pLoss += st.power_w;
      rows.push({ ref: comp.reference, id: comp.id, role: isLoad ? 'load' : 'heat', p: st.power_w, canLoad: isRes, isLoad });
    }
  }
  rows.sort((a, b) => b.p - a.p);
  const tree = document.getElementById('el-tree');
  tree.innerHTML = powerTreeHtml(state.simSummary?.power || []);
  tree.querySelectorAll('[data-supply-net]').forEach((b) => {
    const maker = partNamed(b.dataset.supplyPart);
    b.addEventListener('pointerenter', () => schCanvas.setExternalHighlight(maker ? { compId: maker.id } : { netName: b.dataset.supplyNet }));
    b.addEventListener('pointerleave', () => schCanvas.setExternalHighlight(null));
    b.addEventListener('click', () => { schCanvas.setExternalHighlight(null); revealNet(b.dataset.supplyNet); });
  });
  const eff = pIn > 1e-12 && pLoad > 0 ? `${Math.min(100, (pLoad / pIn) * 100).toFixed(1)}%` : '—';
  document.getElementById('el-eff').textContent = eff === '—' ? 'No load' : `η ${eff}`;
  document.getElementById('el-summary').innerHTML = `
    <div class="el-kv"><span>Input</span><b>${escapeHtml(formatEngUnit(pIn, 'W'))}</b></div>
    <div class="el-kv"><span>Load</span><b class="t-ok">${escapeHtml(formatEngUnit(pLoad, 'W'))}</b></div>
    <div class="el-kv"><span>Losses</span><b class="t-warn">${escapeHtml(formatEngUnit(pLoss, 'W'))}</b></div>
    <div class="el-kv"><span>Stored</span><b>${escapeHtml(formatEngUnit(storedJ, 'J'))}</b></div>`;
  document.getElementById('el-parts').innerHTML = rows.slice(0, 8)
    .map((r) => `<div class="el-row" data-el-cid="${r.id}">
      <strong class="mono" style="width:36px">${escapeHtml(r.ref)}</strong>
      <span class="t-dim t-xs grow">${escapeHtml(r.role)}</span>
      <span class="mono">${escapeHtml(formatEngUnit(r.p, 'W'))}</span>
      ${r.canLoad ? `<button class="el-load-btn ${r.isLoad ? 'on' : ''}" data-toggle-load="${escapeHtml(r.ref)}" title="Count this resistor as the load, not a loss">Load</button>` : ''}
    </div>`)
    .join('') || '<div style="color:var(--ink-3);padding:4px">Run the simulation to see where power goes.</div>';

  document.querySelectorAll('#el-parts [data-el-cid]').forEach((row) => {
    row.addEventListener('click', (e) => {
      if (e.target.dataset.toggleLoad) return;
      const c = compById(Number(row.dataset.elCid));
      if (c) spotlightComponent(c);
    });
  });
  document.querySelectorAll('#el-parts [data-toggle-load]').forEach((btn) => {
    btn.addEventListener('click', (e) => {
      e.stopPropagation();
      const ref = btn.dataset.toggleLoad;
      if (state.loadRefs.has(ref)) state.loadRefs.delete(ref);
      else state.loadRefs.add(ref);
      renderEnergyLedger();
    });
  });
}

/** The value typed for a part, with any sum worked out, or null (after saying why) if the part can't use it. */
async function readTypedValue(comp, typed) {
  const current = state.valueOverrides.get(comp.id) ?? comp.value;
  const worked = workOut(typed, current);
  const value = worked ?? typed;
  try {
    await invoke('check_component_value', { componentId: comp.id, newValue: value });
  } catch (err) {
    setStatus(`${comp.reference}: ${err}`);
    const example = isPassiveTunable(comp) ? ` Try ${{ R: '4.7k', C: '100n', L: '10u' }[comp.reference[0].toUpperCase()]}.` : '';
    showToast(`“${typed}” isn’t a value ${comp.reference} can use. Kept ${current}.${example}`, { tone: 'err', durationMs: 4500 });
    return null;
  }
  return { value, sum: worked && `${typed} = ${worked}` };
}

async function applyReadValue(comp, { value, sum }) {
  scopeCanvas.captureGhostTrail(1100);
  await applyLocalEdit(comp, value, true);
  if (sum) setStatus(`${comp.reference}: ${sum}`);
}

let _inlineEditComp = null;
/** Edit a part's value on the schematic. `typed` replaces the value with a first key press, as in a spreadsheet. */
function openInlineValueEditor(comp, screenX, screenY, typed = null) {
  if (!comp) return;
  _inlineEditComp = comp;
  document.getElementById('ive-ref').textContent = comp.reference;
  elInlineInput.value = typed ?? state.valueOverrides.get(comp.id) ?? comp.value;
  elInlineEditor.style.left = `${Math.max(12, Math.min(window.innerWidth - 200, screenX - 60))}px`;
  elInlineEditor.style.top = `${Math.max(48, Math.min(window.innerHeight - 60, screenY - 16))}px`;
  elInlineEditor.classList.remove('hidden');
  elInlineInput.focus();
  if (typed == null) elInlineInput.select();
}

function closeInlineValueEditor() {
  if (elInlineEditor.classList.contains('hidden')) return;
  _inlineEditComp = null;
  elInlineEditor.classList.add('hidden');
  restoreCanvasFocus();
}

/** Save the edit. With `stay`, a value the part can't use keeps the editor open to be corrected. */
async function commitInlineValue({ stay }) {
  const comp = _inlineEditComp;
  if (!comp) return;
  const typed = elInlineInput.value.trim();
  const same = !typed || typed === (state.valueOverrides.get(comp.id) ?? comp.value);
  if (same || !stay) closeInlineValueEditor();
  if (same) return;
  const read = await readTypedValue(comp, typed);
  if (stay && _inlineEditComp !== comp) return; // Esc, or clicked away, while it was being checked
  if (read) {
    if (stay) closeInlineValueEditor();
    await applyReadValue(comp, read);
  } else if (stay) {
    shakeInput(elInlineEditor);
    elInlineInput.select();
  }
}

elInlineInput.addEventListener('keydown', (e) => {
  if (e.key !== 'Enter' && e.key !== 'Escape') return;
  e.preventDefault();
  e.stopPropagation(); // Esc closes only the editor, not the selection behind it
  if (e.key === 'Enter') commitInlineValue({ stay: true });
  else closeInlineValueEditor();
});
elInlineInput.addEventListener('blur', () => commitInlineValue({ stay: false })); // clicking away keeps the edit

function hideSpiceErrorBanner() {
  elSpiceErrBanner.classList.add('hidden');
}

function showSpiceErrorBanner(err) {
  elFocusCard.classList.remove('visible', 'locked');
  if (state.energyLedgerOpen) {
    state.energyLedgerOpen = false;
    elEnergyLedger.classList.add('hidden');
  }
  const raw = String(err || 'Unknown simulation error');
  const low = raw.toLowerCase();
  let title = 'The simulation failed';
  let cause = raw;
  const actions = [];

  const retry = { label: 'Try Again with Leaks', run: () => { state.gshunt = 1e-9; runSimulation({ gshunt: 1e-9 }); } };
  if (low.includes('timestep too small') || low.includes('convergence')) {
    title = 'The simulator could not settle on an answer';
    cause = 'Often a very fast edge, or a coil or capacitor that starts in an impossible state. Starting from zero volts, or giving every net a tiny leak to ground, usually gets past it.';
    actions.push({ label: 'Start from Zero', run: () => { state.uic = true; elBtnUic.classList.add('on'); runSimulation(); } });
    actions.push(retry);
  } else if (low.includes('singular')) {
    title = 'Part of the circuit has no fixed voltage';
    cause = 'Either a net has no path to ground, or two voltage sources or coils are connected straight across each other.';
    actions.push(retry);
  } else if (low.includes('nothing to simulate')) {
    title = 'There is nothing to simulate here';
    cause = 'No part on this drawing is connected to anything yet.';
  }
  actions.push({ label: 'Open Console', run: () => { hideSpiceErrorBanner(); setDockTab('console'); } });
  actions.push({ label: 'Dismiss', run: () => hideSpiceErrorBanner() });

  document.getElementById('seb-title').textContent = title;
  document.getElementById('seb-cause').textContent = cause;
  const actEl = document.getElementById('seb-actions');
  actEl.innerHTML = actions.map((a, i) => `<button class="btn-flat ${i === 0 ? 'accent' : ''}" data-seb-i="${i}">${escapeHtml(a.label)}</button>`).join('');
  actEl.querySelectorAll('[data-seb-i]').forEach((b) => {
    b.addEventListener('click', () => actions[Number(b.dataset.sebI)].run());
  });
  elSpiceErrBanner.classList.remove('hidden');
}

/** Where a part is in the window, or null if it is not in view. */
function partInWindow(comp) {
  const box = schCanvas._compScreenBox(comp);
  const pane = schCanvas.staticCanvas.getBoundingClientRect();
  return box && { left: pane.left + box.x, top: pane.top + box.y, width: box.w, height: box.h };
}

function openSchematicContextMenu(comp, netName, x, y) {
  if (comp) {
    const isPinned = state.pinnedCallouts.includes(comp.id);
    const fault = state.faults.get(comp.id) || 'NORMAL';
    const val = state.valueOverrides.get(comp.id) ?? comp.value;
    showContextMenu(x, y, `
      <div class="ctx-head">${escapeHtml(comp.reference)} · ${escapeHtml(val)}</div>
      <button class="ctx-item" data-cx="inline"><span>Edit Value…</span><span class="kbd">DblClick</span></button>
      <button class="ctx-item" data-cx="pin"><span>${isPinned ? 'Unpin Readings' : 'Pin Readings Here'}</span></button>
      <button class="ctx-item" data-cx="bypass"><span>Bypass: ${FAULT_NAMES[fault]}</span><span class="kbd">⌘⇧D</span></button>
      <button class="ctx-item" data-cx="zoom"><span>Zoom to Selection</span><span class="kbd">Z</span></button>
      ${boardView.available ? '<button class="ctx-item" data-cx="kicad"><span>Show in KiCad</span><span class="kbd">K</span></button>' : ''}
      <hr class="ctx-hr" />
      <button class="ctx-item" data-cx="copy"><span>Copy Value (${escapeHtml(val)})</span></button>`, (menu) => {
      menu.querySelector('[data-cx="inline"]').addEventListener('click', () => { hideContextMenu(); selectComponent(comp); openInlineValueEditor(comp, x, y); });
      menu.querySelector('[data-cx="pin"]').addEventListener('click', () => { hideContextMenu(); togglePinCallout(comp); });
      menu.querySelector('[data-cx="bypass"]').addEventListener('click', () => { hideContextMenu(); cycleComponentBypass(comp); });
      menu.querySelector('[data-cx="zoom"]').addEventListener('click', () => { hideContextMenu(); selectComponent(comp); schCanvas.zoomToSelected(); });
      menu.querySelector('[data-cx="kicad"]')?.addEventListener('click', () => { hideContextMenu(); kicadLink.show({ part: comp.part }); });
      menu.querySelector('[data-cx="copy"]').addEventListener('click', () => { hideContextMenu(); copyText(val, partInWindow(comp)); });
    });
    return;
  }
  if (netName) {
    const isProbed = state.probedNets.has(netName);
    showContextMenu(x, y, `
      <div class="ctx-head">Net: ${escapeHtml(netName)}</div>
      <button class="ctx-item" data-cx="probe"><span>${isProbed ? 'Remove Voltage Probe' : 'Probe Voltage V(' + escapeHtml(netName) + ')'}</span></button>
      <button class="ctx-item" data-cx="why"><span>Why This Voltage?</span></button>
      ${boardView.available ? '<button class="ctx-item" data-cx="kicad"><span>Show in KiCad</span><span class="kbd">K</span></button>' : ''}
      <button class="ctx-item" data-cx="math"><span>Add V(${escapeHtml(netName)}) to Scope Math…</span></button>
      <hr class="ctx-hr" />
      <button class="ctx-item" data-cx="vfg"><span>Add Function Generator…</span></button>
      <button class="ctx-item" data-cx="vload"><span>Add Step Load…</span></button>
      <button class="ctx-item" data-cx="vshort"><span>Short to Ground</span></button>
      <hr class="ctx-hr" />
      <button class="ctx-item" data-cx="fit"><span>Fit Schematic</span><span class="kbd">F</span></button>`, (menu) => {
      menu.querySelector('[data-cx="probe"]').addEventListener('click', () => { hideContextMenu(); toggleProbe(netName); });
      menu.querySelector('[data-cx="why"]').addEventListener('click', () => { hideContextMenu(); revealNet(netName, schCanvas.sheetPath); });
      menu.querySelector('[data-cx="kicad"]')?.addEventListener('click', () => { hideContextMenu(); kicadLink.show({ net: netName }); });
      menu.querySelector('[data-cx="math"]').addEventListener('click', () => {
        hideContextMenu();
        document.getElementById('scope-math-bar').classList.remove('hidden');
        document.getElementById('scope-math-btn').classList.add('on');
        const inp = document.getElementById('scope-math-input');
        inp.value = inp.value ? `${inp.value} - V(${netName})` : `V(${netName})`;
        inp.focus();
      });
      menu.querySelector('[data-cx="vfg"]').addEventListener('click', () => { hideContextMenu(); openVirtualFuncGenModal(netName); });
      menu.querySelector('[data-cx="vload"]').addEventListener('click', () => { hideContextMenu(); openVirtualStepLoadModal(netName); });
      menu.querySelector('[data-cx="vshort"]').addEventListener('click', async () => {
        hideContextMenu();
        const entry = {
          id: `vflt_${netName}_${Date.now()}`,
          net_name: netName,
          label: 'SHORT→GND',
          element: { kind: 'node_fault_switch', net_name: netName, mode: 'short_to_gnd' },
        };
        setStatus(`${netName} shorted to ground`);
        await changeStimulus(entry.id, entry);
      });
      menu.querySelector('[data-cx="fit"]').addEventListener('click', () => { hideContextMenu(); schCanvas.fitToView(false); });
    });
    return;
  }
  const box = schCanvas.hoveredSheet;
  const target = box?.path ?? schCanvas.sheetPath;
  const canSave = canBeBlock(target);
  showContextMenu(x, y, `
    <div class="ctx-head">${box ? escapeHtml(box.name) : 'Schematic Canvas'}</div>
    ${box ? '<button class="ctx-item" data-cx="open"><span>Open Sheet</span><span class="kbd">DblClick</span></button>' : ''}
    ${canSave ? '<button class="ctx-item" data-cx="block"><span>Save as KiCad Block…</span></button>' : ''}
    ${box || canSave ? '<hr class="ctx-hr" />' : ''}
    <button class="ctx-item" data-cx="fit"><span>Fit Schematic</span><span class="kbd">F</span></button>
    <button class="ctx-item" data-cx="energy"><span>${state.energyLedgerOpen ? 'Hide' : 'Show'} Power</span><span class="kbd">⌥E</span></button>
    <button class="ctx-item" data-cx="svg"><span>Export SVG…</span></button>`, (menu) => {
    menu.querySelector('[data-cx="fit"]').addEventListener('click', () => { hideContextMenu(); schCanvas.fitToView(false); });
    menu.querySelector('[data-cx="open"]')?.addEventListener('click', () => { hideContextMenu(); openSheet(target); });
    menu.querySelector('[data-cx="block"]')?.addEventListener('click', () => { hideContextMenu(); openSaveBlock(target); });
    menu.querySelector('[data-cx="energy"]').addEventListener('click', () => { hideContextMenu(); toggleEnergyLedger(); });
    menu.querySelector('[data-cx="svg"]').addEventListener('click', () => { hideContextMenu(); exportSchematicSvg(); });
  });
}

function openTraceChipContextMenu(traceName, x, y, isMath = false) {
  const curPane = scopeCanvas.getTracePane(traceName);
  const pal = activeTracePalette();
  const swatches = pal.map((c) => `<button class="ctx-swatch" data-swatch="${c}" style="background:${c}" title="${c}"></button>`).join('');
  showContextMenu(x, y, `
    <div class="ctx-head">${escapeHtml(traceName)}</div>
    <button class="ctx-item" data-cx="solo"><span>${scopeCanvas.solo === traceName ? 'Unsolo' : 'Solo Trace'}</span></button>
    <button class="ctx-item" data-cx="mute"><span>${scopeCanvas.muted.has(traceName) ? 'Unmute' : 'Mute Trace'}</span></button>
    <div class="ctx-swatches">${swatches}</div>
    <hr class="ctx-hr" />
    <button class="ctx-item" data-cx="p0"><span>${curPane === 0 ? '✓ ' : ''}Pane 1 (Top)</span></button>
    <button class="ctx-item" data-cx="p1"><span>${curPane === 1 ? '✓ ' : ''}Pane 2 (Middle)</span></button>
    <button class="ctx-item" data-cx="p2"><span>${curPane === 2 ? '✓ ' : ''}Pane 3 (Bottom)</span></button>
    <hr class="ctx-hr" />
    ${!isMath ? '<button class="ctx-item" data-cx="show"><span>Show on Schematic</span></button>' : ''}
    ${!isMath ? '<button class="ctx-item" data-cx="limits"><span>Set Limits…</span></button>' : ''}
    ${!isMath ? '<button class="ctx-item" data-cx="trig"><span>Set as Trigger Channel</span></button>' : ''}
    ${!isMath ? '<button class="ctx-item" data-cx="fft"><span>Open in Spectrum…</span></button>' : ''}
    <button class="t-bad ctx-item" data-cx="rem"><span>Remove Trace</span></button>`, (menu) => {
    menu.querySelector('[data-cx="solo"]').addEventListener('click', () => { hideContextMenu(); scopeCanvas.toggleSolo(traceName); renderScopeLegend(); });
    menu.querySelector('[data-cx="mute"]').addEventListener('click', () => { hideContextMenu(); scopeCanvas.toggleMute(traceName); renderScopeLegend(); });
    menu.querySelectorAll('[data-swatch]').forEach((b) => {
      b.addEventListener('click', () => { hideContextMenu(); scopeCanvas.setTraceColor(traceName, b.dataset.swatch); syncTraceColors(); schCanvas.renderStatic(); schCanvas.renderOverlay(); renderScopeLegend(); });
    });
    for (const p of [0, 1, 2]) {
      menu.querySelector(`[data-cx="p${p}"]`).addEventListener('click', () => { hideContextMenu(); scopeCanvas.setTracePane(traceName, p); renderScopeLegend(); });
    }
    menu.querySelector('[data-cx="show"]')?.addEventListener('click', () => { hideContextMenu(); revealNet(traceName); });
    menu.querySelector('[data-cx="limits"]')?.addEventListener('click', () => { hideContextMenu(); openLimits(traceName); });
    const trigBtn = menu.querySelector('[data-cx="trig"]');
    if (trigBtn) trigBtn.addEventListener('click', () => {
      hideContextMenu();
      scopeCanvas.setTriggerConfig({ source: traceName, level: null });
      setStatus(`Trigger source set to ${traceName}`);
    });
    const fftBtn = menu.querySelector('[data-cx="fft"]');
    if (fftBtn) fftBtn.addEventListener('click', () => { hideContextMenu(); openInstrument('fft', { net: traceName }); });
    menu.querySelector('[data-cx="rem"]').addEventListener('click', () => {
      hideContextMenu();
      if (isMath) removeMath(traceName);
      else toggleProbe(traceName);
    });
  });
}

/** What moved around a moment of the run, in the order it began to. A click plots it and shows it on the schematic. */
function openWhatHappened(x, y, at) {
  const plot = scopeCanvas.fullPlot || scopeCanvas.rawPlot;
  const reach = (scopeCanvas.xMax - scopeCanvas.xMin) * 0.05;
  const known = new Map((state.simSummary?.traces || []).filter((t) => !t.name.includes('#')).map((t) => [t.name, t.unit_symbol || 'V']));
  const volts = whatMoved(plot.x, [...plot.traces].filter(([n]) => known.get(n) === 'V'), at, reach, { least: 0.01, most: 14 });
  const amps = whatMoved(plot.x, [...plot.traces].filter(([n]) => known.get(n) === 'A'), at, reach, { least: 1e-3, most: 6 });
  const moved = [...volts, ...amps].sort((a, b) => a.t - b.t).slice(0, 14);
  const first = moved[0]?.t;
  const rows = moved.map((m, i) => {
    const unit = known.get(m.name);
    return `<button class="ctx-item" data-moved="${i}" title="Plot it and show it on the schematic"><span><span class="mono">${escapeHtml(m.name)}</span> <span class="t-dim">${formatEngUnit(m.from, unit, 3)} → ${formatEngUnit(m.from + m.change, unit, 3)}</span></span><span class="kbd">${i ? `+${formatEngUnit(m.t - first, 's', 3)}` : 'first'}</span></button>`;
  }).join('');
  showContextMenu(x, y, `
    <div class="ctx-head">Around ${formatEngUnit(at, 's', 5)}</div>
    <div class="ctx-note">${moved.length ? 'In the order they began to change' : `Nothing changed within ${formatEngUnit(reach, 's', 2)} of it. Zoom out to look wider.`}</div>
    ${rows}`, (menu) => {
    menu.querySelectorAll('[data-moved]').forEach((b) => b.addEventListener('click', async () => {
      hideContextMenu();
      const { name } = moved[Number(b.dataset.moved)];
      if (!state.probedNets.has(name)) await toggleProbe(name);
      selectChannel(name);
      revealNet(name);
    }));
  });
}

function openScopePlotContextMenu(x, y, paneId, at = null) {
  const yr = scopeCanvas._paneYRange(paneId);
  showContextMenu(x, y, `
    <div class="ctx-head">Pane ${paneId + 1}</div>
    ${at != null ? '<button class="ctx-item" data-cx="what"><span>What Happened Here?</span></button><hr class="ctx-hr" />' : ''}
    <button class="ctx-item" data-cx="fit"><span>Fit</span><span class="kbd">DblClick</span></button>
    <button class="ctx-item" data-cx="autoy"><span>Fit Height</span></button>
    <button class="ctx-item" data-cx="many"><span>Set Height Range…</span></button>
    <hr class="ctx-hr" />
    <button class="ctx-item" data-cx="dig"><span>Readout: ${scopeCanvas.sigDigits} digits</span></button>
    <hr class="ctx-hr" />
    <button class="ctx-item" data-cx="csv"><span>Export CSV…</span></button>
    <button class="ctx-item" data-cx="png"><span>Export PNG…</span></button>`, (menu) => {
    menu.querySelector('[data-cx="fit"]').addEventListener('click', () => { hideContextMenu(); scopeCanvas.resetZoomAll(); });
    menu.querySelector('[data-cx="what"]')?.addEventListener('click', (e) => { e.stopPropagation(); openWhatHappened(x, y, at); }); // the click must not close the list it opens
    menu.querySelector('[data-cx="autoy"]').addEventListener('click', () => { hideContextMenu(); scopeCanvas.resetPaneYRange(paneId); });
    menu.querySelector('[data-cx="many"]').addEventListener('click', () => {
      hideContextMenu();
      openModal('manual-y', `Height of Pane ${paneId + 1}`, `
        <div class="funcgen-grid">
          <div class="funcgen-field"><label>Y Min</label><input id="my-min" value="${yr.yMin.toPrecision(4)}" /></div>
          <div class="funcgen-field"><label>Y Max</label><input id="my-max" value="${yr.yMax.toPrecision(4)}" /></div>
        </div>
        <div class="row-end gap-8 mt-6">
          <button id="my-auto" class="btn-flat">Auto</button>
          <button id="my-ok" class="btn-flat accent">Apply</button>
        </div>`);
      document.getElementById('my-auto').addEventListener('click', () => { scopeCanvas.resetPaneYRange(paneId); closeModal(); });
      document.getElementById('my-ok').addEventListener('click', () => {
        const lo = parseEngNumber(document.getElementById('my-min').value, yr.yMin);
        const hi = parseEngNumber(document.getElementById('my-max').value, yr.yMax);
        if (hi > lo) scopeCanvas.setPaneYRange(paneId, lo, hi);
        closeModal();
      });
    });
    menu.querySelector('[data-cx="dig"]').addEventListener('click', () => {
      hideContextMenu();
      const seq = [3, 4, 6, 8];
      const next = seq[(seq.indexOf(scopeCanvas.sigDigits) + 1) % seq.length];
      scopeCanvas.setSigDigits(next);
      setStatus(`Scope precision set to ${next} significant digits`);
    });
    menu.querySelector('[data-cx="csv"]').addEventListener('click', () => { hideContextMenu(); exportScopeCsv(); });
    menu.querySelector('[data-cx="png"]').addEventListener('click', () => { hideContextMenu(); exportScopePng(); });
  });
}

/** Keep something added to the simulation, show it on the schematic and run. */
async function addStimulus(entry, message, opts) {
  closeModal();
  setStatus(message);
  await changeStimulus(entry.id, entry, opts);
}

/** Hold a net at a voltage, or without one, let the user pick which. */
function openSupplyModal(fixedNet) {
  const choices = fixedNet ? [] : signalInputs(state.schematic, []);
  if (!fixedNet && !choices.length) { showToast('This circuit has no net to feed', { tone: 'warn' }); return; }
  const now = state.virtualStimuli.find((s) => s.id === `vsup_${fixedNet}`)?.element.volts
    ?? state.simSummary?.rails?.find((r) => r.net === fixedNet)?.volts;
  openModal('vsupply', fixedNet ? `Supply on ${fixedNet}` : 'Add a Supply', `
    <div class="t-sm t-soft">Only for simulation. Your schematic is not changed.</div>
    <div class="funcgen-grid">
      ${fixedNet ? '' : `<div class="funcgen-field"><label for="vsup-net">Net</label><select id="vsup-net" class="ctl-sm select-flat">${choices.map((n) => `<option>${escapeHtml(n)}</option>`).join('')}</select></div>`}
      <div class="funcgen-field"><label for="vsup-volts">Voltage (V)</label><input id="vsup-volts" value="${now ?? 5}" /></div>
    </div>
    <div class="row-end gap-8 mt-8">
      <button id="vsup-cancel" class="btn-flat">Cancel</button>
      <button id="vsup-apply" class="btn-flat accent">Set and Run</button>
    </div>`);
  const input = document.getElementById('vsup-volts');
  input.focus();
  input.select();
  const apply = () => {
    const volts = parseEngNumber(input.value.trim().replace(/v$/i, ''), NaN);
    if (!Number.isFinite(volts)) { showToast('Type a voltage, such as 5 or 3.3', { tone: 'warn' }); return; }
    const netName = fixedNet || document.getElementById('vsup-net').value;
    addStimulus({
      id: `vsup_${netName}`, net_name: netName, label: `${formatEngUnit(volts, 'V')} supply`, element: { kind: 'supply', net_name: netName, volts },
    }, `${netName} is held at ${formatEngUnit(volts, 'V')}`);
  };
  document.getElementById('vsup-cancel').addEventListener('click', closeModal);
  document.getElementById('vsup-apply').addEventListener('click', apply);
  input.addEventListener('keydown', (e) => { if (e.key === 'Enter') apply(); });
}

/** Add a function generator to a net, or without one, let the user pick where the signal goes in. */
function openVirtualFuncGenModal(fixedNet) {
  const choices = fixedNet ? [] : signalInputs(state.schematic, state.simSummary?.rails);
  if (!fixedNet && !choices.length) { showToast('This circuit has no net to feed a signal into', { tone: 'warn' }); return; }
  openModal('vfg', fixedNet ? `Function Generator on ${fixedNet}` : 'Add a Signal', `
    <div class="t-sm t-soft">Only for simulation. Your schematic is not changed.</div>
    <div class="funcgen-grid">
      ${fixedNet ? '' : `<div class="funcgen-field"><label for="vfg-net">Feed it into</label><select id="vfg-net" class="ctl-sm select-flat">${choices.map((n) => `<option>${escapeHtml(n)}</option>`).join('')}</select></div>`}
      <div class="funcgen-field"><label>Waveform</label>
        <select id="vfg-wave" class="ctl-sm select-flat">
          <option value="sine">Sine</option>
          <option value="square">Square</option>
          <option value="triangle">Triangle</option>
          <option value="chirp">Frequency sweep</option>
          <option value="step">Step</option>
          <option value="prbs">Random bits (PRBS-7)</option>
        </select>
      </div>
      <div class="funcgen-field"><label>Frequency (Hz)</label><input id="vfg-freq" value="1k" /></div>
      <div class="funcgen-field"><label>Offset (V)</label><input id="vfg-off" value="0" /></div>
      <div class="funcgen-field"><label>Amplitude (V, peak)</label><input id="vfg-amp" value="1.0" /></div>
      <div class="funcgen-field hidden" id="vfg-chirp"><label>Sweep up to (Hz)</label><input id="vfg-fstop" value="20k" /></div>
      <div class="funcgen-field"><label>Source resistance (Ω)</label><input id="vfg-rser" value="50" /></div>
    </div>
    <div class="row-end gap-8 mt-8">
      <button id="vfg-cancel" class="btn-flat">Cancel</button>
      <button id="vfg-apply" class="btn-flat accent">Add and Run</button>
    </div>`);
  document.getElementById('vfg-wave').addEventListener('change', (e) => document.getElementById('vfg-chirp').classList.toggle('hidden', e.target.value !== 'chirp'));
  document.getElementById('vfg-cancel').addEventListener('click', closeModal);
  document.getElementById('vfg-apply').addEventListener('click', async () => {
    const netName = fixedNet || document.getElementById('vfg-net').value;
    const wave = document.getElementById('vfg-wave').value;
    const freqHz = parseEngNumber(document.getElementById('vfg-freq').value, 1000);
    const vOffset = parseEngNumber(document.getElementById('vfg-off').value, 0);
    const vAmp = parseEngNumber(document.getElementById('vfg-amp').value, 1.0);
    const fStopHz = parseEngNumber(document.getElementById('vfg-fstop').value, freqHz * 10);
    const rSer = parseEngNumber(document.getElementById('vfg-rser').value, 50);
    const entry = {
      id: `vfg_${netName}`,
      net_name: netName,
      label: `FG ${wave.toUpperCase()} ${formatEngUnit(freqHz, 'Hz')}`,
      element: {
        kind: 'virtual_function_gen',
        net_name: netName,
        waveform: wave,
        v_offset: vOffset,
        v_amp: vAmp,
        freq_hz: freqHz,
        f_stop_hz: fStopHz,
        duty: 0.5,
        r_series_ohm: rSer,
      },
    };
    await addStimulus(entry, `Added a function generator to ${netName}`, { probe: netName });
  });
}

/** A block is one sheet from a file, with no other sheets on it. */
function canBeBlock(path) {
  const view = path === '/' ? state.schematic : state.schematic?.sub_sheets?.find((v) => v.path === path);
  return !!(state.projectPath && view && !view.sheet_symbols?.length);
}

/** Save a sheet where KiCad finds it again, with the limits that are about it. */
async function openSaveBlock(path) {
  if (!canBeBlock(path)) {
    showToast(state.projectPath ? 'This sheet has others on it. Open one of those to save it as a block.' : 'Open a KiCad project first. A built-in circuit has no file to save.', { tone: 'warn' });
    return;
  }
  const libraries = await invoke('design_block_libraries').catch(() => ({ known: [], new: null }));
  const places = [...libraries.known.map((l) => ({ folder: l.folder, label: l.name })), ...(libraries.new ? [{ folder: libraries.new, label: `New library ${libraries.new.split(/[\\/]/).pop()}`, isNew: true }] : [])];
  if (!places.length) { showToast('KiCad has no design block library to save in. Add one there first.', { tone: 'warn' }); return; }
  const name = path === '/' ? state.projectTitle : sheetTrail(path).at(-1).name;
  openModal('block', 'Save as KiCad Block', `
    <div class="t-sm t-soft">Place it in any project with KiCad’s Place Design Blocks. The limits about this sheet go with it.${state.valueOverrides.size ? ' Values you have not written to KiCad yet do not.' : ''}</div>
    <form id="block-form" class="block-form">
      <label>Name<input id="block-name" value="${escapeHtml(name)}" /></label>
      <label>What it does<input id="block-about" placeholder="Shown in KiCad’s list" /></label>
      <label>Library<select id="block-library" class="pill-select">${places.map((p, i) => `<option value="${i}">${escapeHtml(p.label)}</option>`).join('')}</select></label>
      <p id="block-message" class="inst-message hidden" role="status"></p>
      <div class="row-end gap-8 mt-8">
        <button type="button" id="block-cancel" class="btn-flat">Cancel</button>
        <button id="block-save" class="btn-flat accent">Save</button>
      </div>
    </form>`);
  const el = (id) => document.getElementById(`block-${id}`);
  const say = (text) => { el('message').textContent = text; el('message').classList.toggle('hidden', !text); };
  let replace = false;
  const ask = (again) => { replace = again; el('save').textContent = again ? 'Replace' : 'Save'; };
  el('name').select();
  el('cancel').addEventListener('click', () => closeModal());
  for (const id of ['name', 'library']) el(id).addEventListener('input', () => { ask(false); say(''); });
  el('form').addEventListener('submit', async (e) => {
    e.preventDefault();
    const place = places[Number(el('library').value)];
    try {
      const saved = await invoke('save_design_block', { library: place.folder, name: el('name').value, description: el('about').value, sheet: path, replace });
      if (!el('form')) return;
      if (!saved) { ask(true); say(`${place.label} already has a block called ${el('name').value.trim()}.`); return; }
      const count = (n) => (n === 1 ? '1 limit' : `${n} limits`);
      const facts = [saved.limits ? `${count(saved.limits)} went with it.` : '', saved.left_behind.length ? `Not ${saved.left_behind.join(', ')}: ${saved.left_behind.length === 1 ? 'it depends' : 'they depend'} on a part number or on a net without a label.` : ''].filter(Boolean).join(' ');
      if (!place.isNew && !saved.left_behind.length) { closeModal(); showToast(`Saved in ${place.label}. ${facts}`.trim(), { tone: 'ok' }); return; }
      elModalBody.innerHTML = `<div class="t-sm">Saved ${escapeHtml(saved.folder)}. ${escapeHtml(facts)}</div>
        ${place.isNew ? `<div class="t-sm mt-8">KiCad doesn’t know this library yet. In the schematic editor, choose Preferences, Manage Design Block Libraries, and add this folder once:</div><code class="block-path">${escapeHtml(place.folder)}</code>` : ''}
        <div class="row-end gap-8 mt-8">${place.isNew ? '<button id="block-copy" class="btn-flat">Copy Folder</button>' : ''}<button id="block-done" class="btn-flat accent">Done</button></div>`;
      el('copy')?.addEventListener('click', () => copyText(place.folder));
      el('done').addEventListener('click', () => closeModal());
      el('done').focus();
    } catch (err) {
      say(String(err));
    }
  });
}

function openVirtualStepLoadModal(netName) {
  openModal('vload', `Step Load on ${netName}`, `
    <div class="t-sm t-soft">Draws current in pulses, to see how a supply reacts. Your schematic is not changed.</div>
    <div class="funcgen-grid">
      <div class="funcgen-field"><label>I_low (A)</label><input id="vl-ilo" value="10m" /></div>
      <div class="funcgen-field"><label>I_high (A)</label><input id="vl-ihi" value="500m" /></div>
      <div class="funcgen-field"><label>Delay (s)</label><input id="vl-td" value="200u" /></div>
      <div class="funcgen-field"><label>Rise/Fall (s)</label><input id="vl-tr" value="2u" /></div>
      <div class="funcgen-field"><label>Pulse Width (s)</label><input id="vl-pw" value="500u" /></div>
      <div class="funcgen-field"><label>Period (s)</label><input id="vl-per" value="2m" /></div>
    </div>
    <div class="row-end gap-8 mt-8">
      <button id="vl-cancel" class="btn-flat">Cancel</button>
      <button id="vl-apply" class="btn-flat accent">Add and Run</button>
    </div>`);
  document.getElementById('vl-cancel').addEventListener('click', closeModal);
  document.getElementById('vl-apply').addEventListener('click', async () => {
    const iLow = parseEngNumber(document.getElementById('vl-ilo').value, 0.01);
    const iHigh = parseEngNumber(document.getElementById('vl-ihi').value, 0.5);
    const td = parseEngNumber(document.getElementById('vl-td').value, 200e-6);
    const tr = parseEngNumber(document.getElementById('vl-tr').value, 2e-6);
    const pw = parseEngNumber(document.getElementById('vl-pw').value, 500e-6);
    const per = parseEngNumber(document.getElementById('vl-per').value, 2e-3);
    const entry = {
      id: `vload_${netName}`,
      net_name: netName,
      label: `LOAD ${formatEngUnit(iLow, 'A')}→${formatEngUnit(iHigh, 'A')}`,
      element: {
        kind: 'dynamic_step_load',
        net_name: netName,
        i_low_a: iLow,
        i_high_a: iHigh,
        t_delay_s: td,
        t_rise_s: tr,
        t_width_s: pw,
        t_period_s: per,
      },
    };
    await addStimulus(entry, `Added a step load to ${netName}`);
  });
}

function renderSuggestedProbes() {
  const bar = document.getElementById('probe-suggest-bar');
  if (!bar) return;
  if (!state.schematic || state.probedNets.size > 0) {
    bar.classList.add('hidden');
    return;
  }
  const nets = (state.schematic.nets || []).filter((n) => !n.is_ground && !isUnnamedNet(n.name)).slice(0, 5);
  if (!nets.length) { bar.classList.add('hidden'); return; }
  bar.classList.remove('hidden');
  bar.innerHTML = `<span class="eyebrow">Suggested</span>` + nets
    .map((n) => `<button class="sc-btn" data-sug-net="${escapeHtml(n.name)}">+ V(${escapeHtml(n.name)})</button>`)
    .join('');
  bar.querySelectorAll('[data-sug-net]').forEach((b) => {
    b.addEventListener('click', () => toggleProbe(b.dataset.sugNet));
  });
}

function renderMathPresets() {
  const el = document.getElementById('scope-math-presets');
  if (!el || !state.simSummary) return;
  const names = scopeCanvas.visibleTraces.map((t) => t.name).filter(Boolean);
  const presets = [];
  if (names.length >= 2) presets.push(`V(${names[0]}) - V(${names[1]})`);
  if (names.length >= 1) presets.push(`deriv(V(${names[0]}))`);
  const rComp = state.schematic && state.schematic.components.find((c) => /^R\d/i.test(c.reference));
  if (names.length >= 1 && rComp) presets.push(`V(${names[0]}) * I(${rComp.reference})`);
  el.innerHTML = presets.map((p) => `<button class="t-xs sc-btn mono" data-mp="${escapeHtml(p)}">${escapeHtml(p)}</button>`).join('');
  el.querySelectorAll('[data-mp]').forEach((b) => {
    b.addEventListener('click', () => {
      document.getElementById('scope-math-input').value = b.dataset.mp;
      addScopeMathFromInput();
    });
  });
}

function renderMathChipList() {
  const el = document.getElementById('scope-math-list');
  if (!el) return;
  el.innerHTML = scopeCanvas.mathDefs.map((m) =>
    `<span class="tr-chip" style="border:1px solid var(--rule)"><i style="background:${m.color}"></i><strong class="mono">${escapeHtml(m.expr)}</strong><button class="tr-x" style="opacity:1" data-del-math="${escapeHtml(m.id)}">×</button></span>`
  ).join('');
  el.querySelectorAll('[data-del-math]').forEach((b) => {
    b.addEventListener('click', () => removeMath(b.dataset.delMath));
  });
}

function addScopeMathFromInput() {
  const inp = document.getElementById('scope-math-input');
  const paneSel = document.getElementById('scope-math-pane');
  const expr = inp.value.trim();
  if (!expr) return;
  const res = addMath(expr, Number(paneSel.value) || 0);
  if (!res.ok) {
    setStatus(`Math expression error: ${res.error}`);
    return;
  }
  inp.value = '';
  setStatus(`Plotted math trace: ${expr}`);
}

async function exportSchematicSvg() {
  if (!state.schematic) return;
  const svg = schCanvas.exportSvg();
  const base = (state.projectTitle || 'probio').replace(/[^A-Za-z0-9_-]+/g, '_');
  try {
    const saved = await invoke('save_export_file', { defaultName: `${base}_schematic.svg`, content: svg, isBase64: false });
    if (saved) { setStatus(`Exported schematic SVG → ${saved}`); showToast('Exported Schematic SVG'); }
  } catch (err) {
    setStatus(`SVG export failed: ${err}`);
  }
}

async function exportScopeCsv() {
  const raw = scopeCanvas.rawPlot || await invoke('get_plot_raw_traces', { maxPoints: 2000 }).catch(() => null);
  if (!raw || !raw.x || !raw.x.length) { setStatus('Run a simulation before exporting CSV'); return; }
  const entries = raw.traces instanceof Map ? Array.from(raw.traces.entries()) : Object.entries(raw.traces || {});
  const probedEntries = entries.filter(([k]) => state.probedNets.size === 0 || state.probedNets.has(k));
  const cols = probedEntries.length ? probedEntries : entries.slice(0, 8);
  const lines = [`x,${cols.map(([k]) => k).join(',')}`];
  for (let i = 0; i < raw.x.length; i++) {
    lines.push(`${raw.x[i]},${cols.map(([, arr]) => arr[i] ?? '').join(',')}`);
  }
  const base = (state.projectTitle || 'probio').replace(/[^A-Za-z0-9_-]+/g, '_');
  try {
    const saved = await invoke('save_export_file', { defaultName: `${base}_waveforms.csv`, content: lines.join('\n'), isBase64: false });
    if (saved) { setStatus(`Exported Scope CSV → ${saved}`); showToast('Exported Waveforms CSV'); }
  } catch (err) {
    setStatus(`CSV export failed: ${err}`);
  }
}

async function exportScopePng() {
  if (!state.simSummary) { setStatus('Run a simulation before exporting PNG'); return; }
  const dataUrl = scopeCanvas.exportPngDataUrl();
  const b64 = dataUrl.split(',')[1] || '';
  const base = (state.projectTitle || 'probio').replace(/[^A-Za-z0-9_-]+/g, '_');
  try {
    const saved = await invoke('save_export_file', { defaultName: `${base}_scope.png`, content: b64, isBase64: true });
    if (saved) { setStatus(`Exported Scope PNG → ${saved}`); showToast('Exported Oscilloscope PNG'); }
  } catch (err) {
    setStatus(`PNG export failed: ${err}`);
  }
}

/** One file with the schematic, the waveforms and what the checks found, for someone without Probio. */
async function shareResult() {
  const run = state.simSummary;
  if (!run || state.liveMode) { setStatus(state.liveMode ? 'Stop Live and run once to share the result' : 'Run a simulation before sharing its result'); return; }
  const notes = await invoke('read_lab_notebook').catch(() => null);
  try {
    const saved = await invoke('share_result', { args: {
      title: state.projectTitle || 'Circuit',
      checks: { verdict: run.verdict, findings: run.lint_findings, coverage: run.coverage, power: run.power },
      limits: limitsPanel.withResults(),
      probes: [...state.probedNets],
      changes: [...state.valueOverrides].flatMap(([id, value]) => (compById(id) ? [{ part: compById(id).reference, value }] : [])),
      stand_ins: (run.model_notes || []).map((n) => `${n.reference}: ${n.reason}`),
      notes: notes?.written ? withReadings(notes.content, run.traces || []) : '',
    } });
    if (saved) { setStatus(`Saved the result → ${saved}`); showToast('Saved. It opens in any browser', { tone: 'ok' }); }
  } catch (err) {
    setStatus(`Could not save the result: ${err}`);
  }
}

// ============================================================================
// Direct Drag from Schematic -> Scope / Math Bar / Instrument Launcher Tile
// ============================================================================
let _benchDragChip = null;
let _benchDropTargetEl = null;

function _findBenchDropTarget(clientX, clientY, kind) {
  const els = document.elementsFromPoint(clientX, clientY);
  for (const el of els) {
    const instTile = el.closest?.('.inst-tile[data-inst]');
    if (instTile) return { type: 'instrument', el: instTile, kind: instTile.dataset.inst, name: instTile.querySelector('.inst-tile-name')?.textContent || instTile.dataset.inst };
    const mathBar = el.closest?.('#scope-math-bar');
    if (mathBar && !mathBar.classList.contains('hidden')) return { type: 'math', el: mathBar };
    const scopeDrop = el.closest?.('#scope-plot-stage, #scope-channels');
    if (scopeDrop) return { type: 'scope', el: scopeDrop };
  }
  return null;
}

function clearSchematicExternalDrag() {
  if (_benchDragChip) { _benchDragChip.remove(); _benchDragChip = null; }
  if (_benchDropTargetEl) { _benchDropTargetEl.classList.remove('bench-drop-active'); _benchDropTargetEl = null; }
}

function handleSchematicExternalDragMove(payload) {
  const { kind, netName, comp, clientX, clientY } = payload;
  const tag = kind === 'net' ? `V(${netName})` : `${comp.reference}`;
  if (!_benchDragChip) {
    _benchDragChip = document.createElement('div');
    _benchDragChip.className = 'bench-drag-chip';
    document.body.appendChild(_benchDragChip);
  }
  _benchDragChip.style.left = `${clientX}px`;
  _benchDragChip.style.top = `${clientY}px`;

  const hit = _findBenchDropTarget(clientX, clientY, kind);
  if (_benchDropTargetEl && (!hit || hit.el !== _benchDropTargetEl)) {
    _benchDropTargetEl.classList.remove('bench-drop-active');
    _benchDropTargetEl = null;
  }
  let hint = 'Drop on Scope, Math, or Instrument';
  if (hit) {
    _benchDropTargetEl = hit.el;
    _benchDropTargetEl.classList.add('bench-drop-active');
    if (hit.type === 'scope') hint = kind === 'net' ? `Probe ${tag}` : `Attach Current Clamp I(${comp.reference})`;
    else if (hit.type === 'math') hint = `Insert ${kind === 'net' ? tag : `I(${comp.reference})`} into Math`;
    else if (hit.type === 'instrument') hint = `Run ${hit.name} on ${tag}`;
  }
  _benchDragChip.innerHTML = `<span>${escapeHtml(tag)}</span><span class="bench-drag-chip-sub">${escapeHtml(hint)}</span>`;
}

function handleSchematicExternalDragDrop(payload) {
  const { kind, netName, comp, clientX, clientY } = payload;
  const hit = _findBenchDropTarget(clientX, clientY, kind);
  clearSchematicExternalDrag();
  if (!hit) return;

  if (hit.type === 'scope') {
    if (kind === 'net' && netName) {
      if (!state.probedNets.has(netName)) toggleProbe(netName);
      setStatus(`Probing V(${netName})`);
    } else if (kind === 'comp' && comp) {
      const expr = `I(${comp.reference})`;
      const res = addMath(expr);
      if (res.ok) {
        setStatus(`Attached current clamp ${expr}`);
      }
    }
    return;
  }

  if (hit.type === 'math') {
    const token = kind === 'net' ? `V(${netName})` : `I(${comp.reference})`;
    const inp = document.getElementById('scope-math-input');
    if (inp) {
      inp.value = inp.value ? `${inp.value} - ${token}` : token;
      inp.focus();
    }
    setStatus(`Inserted ${token} into Scope Math`);
    return;
  }

  if (hit.type === 'instrument') {
    openInstrument(hit.kind, kind === 'net' ? { net: netName } : { part: comp?.reference });
  }
}

function stripNetNameFromTrace(raw) {
  const m = /^v\((.+)\)$/i.exec(String(raw || '').trim());
  return m ? m[1] : String(raw || '').trim();
}

function syncExternalTraceHover(traceName) {
  elScopeLegend.querySelectorAll('.ch-card').forEach((c) => {
    c.classList.toggle('ch-hover-sync', !!traceName && c.dataset.chipTrace === traceName);
  });
  if (!traceName) {
    schCanvas.setExternalHighlight(null);
    return;
  }
  const net = stripNetNameFromTrace(traceName);
  const compRef = /^[IP]\(([^)]+)\)$/i.exec(traceName)?.[1];
  if (compRef && state.schematic) {
    const c = state.schematic.components.find((x) => x.reference.toLowerCase() === compRef.toLowerCase());
    schCanvas.setExternalHighlight(c ? { compId: c.id } : null);
  } else {
    schCanvas.setExternalHighlight({ netName: net });
  }
}

function syncChannelHoverForComponent(comp) {
  if (!comp) {
    elScopeLegend.querySelectorAll('.ch-card.ch-hover-sync').forEach((c) => c.classList.remove('ch-hover-sync'));
    return;
  }
  const refLower = comp.reference.toLowerCase();
  const connected = new Set();
  if (state.schematic && Array.isArray(state.schematic.nets)) {
    for (const n of state.schematic.nets) {
      if (n.is_ground) continue;
      if ((n.pins || []).some((p) => p.component === comp.id || p.reference === comp.reference)) {
        connected.add(n.name.toLowerCase());
      }
    }
  }
  elScopeLegend.querySelectorAll('.ch-card').forEach((c) => {
    const tr = (c.dataset.chipTrace || '').toLowerCase();
    const match = tr === `i(${refLower})` || tr === `p(${refLower})` || connected.has(stripNetNameFromTrace(tr));
    c.classList.toggle('ch-hover-sync', match);
  });
}

// ============================================================================
// Dedicated Left Channel Strip Cards (Dot=Mute, Body=Solo, Pointer Drag=Reorder/Diff, ×=Remove)
// ============================================================================
/** Ends the panel drag in progress (channel card or divider), if any. Set while dragging. */
let _cancelPanelDrag = null;

let _lastChannelClick = { name: '', at: 0 };

/** Open a channel up to its scale and measurements, or with null close the open one. */
function selectChannel(name) {
  scopeCanvas.selectTrace(name);
  renderScopeLegend();
  if (name) elScopeLegend.querySelector('.ch-card.open')?.scrollIntoView({ block: 'nearest' });
}

const channelDetails = createChannelDetails({
  host: elScopeLegend,
  scope: scopeCanvas,
  toast: showToast,
  addLimit: (name, measure, now) => openLimits(scopeCanvas.mathDefs.find((m) => m.label === name)?.expr ?? name, measure, now),
});

const scopeFind = createScopeFind({
  bar: document.getElementById('scope-find-bar'),
  button: document.getElementById('scope-find-btn'),
  scope: scopeCanvas,
  goTo: ({ t0, t1 }) => {
    // Keep the zoom if the event fits in it, so stepping through a clock feels like turning pages.
    const width = scopeCanvas.xMax - scopeCanvas.xMin;
    const whole = scopeCanvas.summary.x_max - scopeCanvas.summary.x_min;
    const want = width < whole * 0.9 && width > (t1 - t0) * 1.5 && width < (t1 - t0) * 200 ? width : Math.max((t1 - t0) * 2.5, whole * 1e-5);
    const mid = (t0 + t1) / 2;
    scopeCanvas.focusTimeWindow(mid - want / 2, mid + want / 2);
  },
});

function renderScopeLegend() {
  const cntEl = document.getElementById('scope-ch-count');
  if (!state.simSummary) {
    elScopeLegend.innerHTML = '<div class="sc-ch-empty">No probes yet. Double-click a wire, or press V and click one.</div>';
    if (cntEl) cntEl.textContent = '0';
    return;
  }

  const allItems = [];
  for (const tr of scopeCanvas.visibleTraces) {
    const unit = tr.summary?.unit_symbol || 'V';
    const vpp = tr.summary?.vpp_formatted || tr.summary?.max_formatted || '—';
    const avg = tr.summary?.measurements ? formatEngUnit(tr.summary.measurements.mean, unit, 3) : null;
    const freq = tr.summary?.measurements && tr.summary.measurements.freq_hz > 0
      ? formatEngUnit(tr.summary.measurements.freq_hz, 'Hz', 3)
      : null;
    const metric = freq ? `${vpp} · ${freq}` : (vpp !== '0 V' && vpp !== '0.00 V' ? `Vpp ${vpp}` : `Avg ${avg || tr.summary?.max_formatted || '—'}`);
    const vdiv = scopeCanvas.getChannelYPerDiv ? scopeCanvas.getChannelYPerDiv(tr.name, unit) : '';
    allItems.push({
      name: tr.name,
      display: tr.name.includes('(') || tr.name.includes('#') ? tr.name : `V(${tr.name})`,
      color: tr.color,
      metric,
      vdiv,
      isMath: false,
    });
  }
  for (const mt of scopeCanvas.mathTraces) {
    const vdiv = scopeCanvas.getChannelYPerDiv ? scopeCanvas.getChannelYPerDiv(mt.name, mt.unit || '') : '';
    allItems.push({
      name: mt.name,
      display: mt.name,
      color: mt.color,
      metric: mt.metricText || 'Math',
      vdiv,
      isMath: true,
    });
  }

  if (cntEl) cntEl.textContent = String(allItems.length);
  if (!allItems.length) {
    elScopeLegend.innerHTML = '<div class="sc-ch-empty">No probes yet. Double-click a wire, or press V and click one.</div>';
    return;
  }

  const focused = document.activeElement?.closest?.('#scope-legend .ch-card')?.dataset.chipTrace;
  elScopeLegend.innerHTML = allItems.map((it) => {
    const isM = scopeCanvas.muted.has(it.name);
    const isS = scopeCanvas.solo === it.name;
    const isOpen = scopeCanvas.selectedTrace === it.name;
    return `<div class="ch-card ${isM ? 'muted' : ''} ${isS ? 'solo' : ''} ${isOpen ? 'open' : ''}" aria-expanded="${isOpen}" tabindex="0" style="--ch-color:${it.color}" data-chip-trace="${escapeHtml(it.name)}" data-display-name="${escapeHtml(it.display)}" data-is-math="${it.isMath ? '1' : '0'}" title="Click: Measure and scale · Double-click: Solo · Dot: Mute · Drag: Reorder or drop onto another card for V(A)−V(B)">
      <div class="ch-top">
        <button class="ch-dot" data-mute-dot="${escapeHtml(it.name)}" title="${isM ? 'Unmute trace' : 'Mute trace'}"></button>
        <span class="ch-name">${escapeHtml(it.display)}</span>
        <span class="ch-drag" title="Drag to reorder or create diff probe">⋮⋮</span>
        <button class="ch-x" ${it.isMath ? `data-unprobe-math="${escapeHtml(it.name)}"` : `data-unprobe="${escapeHtml(it.name)}"`} title="Remove channel">×</button>
      </div>
      <div class="ch-bot">
        <span class="ch-metric">${escapeHtml(it.metric)}</span>
        <span class="ch-scale">${escapeHtml(it.vdiv)}</span>
      </div>
      ${isOpen ? detailsHtml(it.name) : ''}
    </div>`;
  }).join('');

  channelDetails.paint();

  // A clicked channel stays selected through a redraw, so Delete can act on it.
  if (focused) [...elScopeLegend.children].find((c) => c.dataset.chipTrace === focused)?.focus({ preventScroll: true });

  elScopeLegend.querySelectorAll('[data-mute-dot]').forEach((dot) => {
    dot.addEventListener('click', (e) => {
      e.stopPropagation();
      scopeCanvas.toggleMute(dot.dataset.muteDot);
      renderScopeLegend();
    });
  });

  const stripNetName = (raw) => {
    const m = /^v\((.+)\)$/i.exec(String(raw || '').trim());
    return m ? m[1] : String(raw || '').trim();
  };

  elScopeLegend.querySelectorAll('[data-chip-trace]').forEach((card) => {
    const name = card.dataset.chipTrace;
    const displayName = card.dataset.displayName || name;
    const isMath = card.dataset.isMath === '1';

    card.addEventListener('contextmenu', (e) => {
      e.preventDefault();
      openTraceChipContextMenu(name, e.clientX, e.clientY, isMath);
    });

    card.addEventListener('mouseenter', () => {
      scopeCanvas.setHoveredTrace(name);
      syncExternalTraceHover(name);
    });
    card.addEventListener('mouseleave', () => {
      scopeCanvas.setHoveredTrace(null);
      syncExternalTraceHover(null);
    });

    // Smooth Pointer-Driven Channel Reorder + Drop-Onto-Channel Differential Probe `V(A) − V(B)`
    card.addEventListener('pointerdown', (e) => {
      if (e.button !== 0) return;
      if (e.target.closest('button, .ch-details')) return;
      const startX = e.clientX;
      const startY = e.clientY;
      let dragging = false;
      let ghostEl = null;
      let targetCard = null;
      let dropMode = null; // 'before' | 'after' | 'diff'

      const clearTargets = () => {
        elScopeLegend.querySelectorAll('.ch-card').forEach((c) => {
          c.classList.remove('drop-before', 'drop-after', 'drop-diff');
        });
      };

      const onMove = (ev) => {
        const dist = Math.hypot(ev.clientX - startX, ev.clientY - startY);
        if (!dragging && dist >= 5) {
          dragging = true;
          card.classList.add('ch-dragging');
          ghostEl = document.createElement('div');
          ghostEl.className = 'ch-drag-ghost';
          ghostEl.innerHTML = `<strong>${escapeHtml(displayName)}</strong><span class="ch-drag-ghost-hint">Drag to reorder</span>`;
          document.body.appendChild(ghostEl);
        }
        if (!dragging || !ghostEl) return;
        ghostEl.style.left = `${ev.clientX}px`;
        ghostEl.style.top = `${ev.clientY}px`;

        clearTargets();
        targetCard = null;
        dropMode = null;
        const cards = [...elScopeLegend.querySelectorAll('.ch-card')];
        for (const other of cards) {
          if (other === card) continue;
          const r = other.getBoundingClientRect();
          if (ev.clientY >= r.top - 4 && ev.clientY <= r.bottom + 4 && ev.clientX >= r.left - 24 && ev.clientX <= r.right + 24) {
            targetCard = other;
            const rel = (ev.clientY - r.top) / Math.max(1, r.height);
            const otherIsMath = other.dataset.isMath === '1';
            if (!isMath && !otherIsMath && rel > 0.28 && rel < 0.72) {
              dropMode = 'diff';
              other.classList.add('drop-diff');
              const hint = ghostEl.querySelector('.ch-drag-ghost-hint');
              if (hint) hint.textContent = `Drop → V(${stripNetName(name)}) − V(${stripNetName(other.dataset.chipTrace)})`;
            } else if (rel <= 0.5) {
              dropMode = 'before';
              other.classList.add('drop-before');
              const hint = ghostEl.querySelector('.ch-drag-ghost-hint');
              if (hint) hint.textContent = 'Insert above';
            } else {
              dropMode = 'after';
              other.classList.add('drop-after');
              const hint = ghostEl.querySelector('.ch-drag-ghost-hint');
              if (hint) hint.textContent = 'Insert below';
            }
            break;
          }
        }
        if (!targetCard) {
          const hint = ghostEl.querySelector('.ch-drag-ghost-hint');
          if (hint) hint.textContent = 'Drag to reorder';
        }
      };

      const endDrag = () => {
        window.removeEventListener('pointermove', onMove);
        window.removeEventListener('pointerup', onUp);
        window.removeEventListener('pointercancel', endDrag);
        _cancelPanelDrag = null;
        clearTargets();
        card.classList.remove('ch-dragging');
        if (ghostEl) { ghostEl.remove(); ghostEl = null; }
      };
      const onUp = () => {
        endDrag();

        if (!dragging) {
          // The second click of a double-click undoes the first, and solos.
          const again = performance.now() - _lastChannelClick.at < 350 && _lastChannelClick.name === name;
          _lastChannelClick = { name, at: again ? 0 : performance.now() };
          if (again) scopeCanvas.toggleSolo(name);
          selectChannel(scopeCanvas.selectedTrace === name ? null : name);
          return;
        }
        if (!targetCard || !dropMode) return;
        const targetName = targetCard.dataset.chipTrace;
        if (dropMode === 'diff') {
          const netA = stripNetName(name);
          const netB = stripNetName(targetName);
          if (netA && netB && netA !== netB) {
            const expr = `V(${netA}) - V(${netB})`;
            const res = addMath(expr, 0, { netA, netB });
            if (res.ok) {
              setStatus(`Created differential probe ${expr}`);
              showToast(`Attached differential probe ${expr}`, { actionLabel: 'Undo', onAction: () => undoIfLast(res.entry) });
            }
          }
          return;
        }

        const arr = [...state.probedNets];
        const fromIdx = arr.indexOf(name);
        let toIdx = arr.indexOf(targetName);
        if (fromIdx >= 0 && toIdx >= 0 && fromIdx !== toIdx) {
          arr.splice(fromIdx, 1);
          toIdx = arr.indexOf(targetName);
          arr.splice(dropMode === 'after' ? toIdx + 1 : toIdx, 0, name);
          state.probedNets = new Set(arr);
          syncTraceColors();
          if (scopeCanvas.reorderTraces) scopeCanvas.reorderTraces(arr);
          renderScopeLegend();
        }
      };

      window.addEventListener('pointermove', onMove);
      window.addEventListener('pointerup', onUp);
      window.addEventListener('pointercancel', endDrag);
      _cancelPanelDrag = endDrag;
    });
  });

  elScopeLegend.querySelectorAll('[data-unprobe]').forEach((btn) => {
    btn.addEventListener('click', (e) => {
      e.stopPropagation();
      toggleProbe(btn.dataset.unprobe);
    });
  });
  elScopeLegend.querySelectorAll('[data-unprobe-math]').forEach((btn) => {
    btn.addEventListener('click', (e) => {
      e.stopPropagation();
      removeMath(btn.dataset.unprobeMath);
    });
  });
}

function renderCursorHud(ro) {
  const parts = ro.values
    .filter(([name]) => state.probedNets.size === 0 || state.probedNets.has(name))
    .slice(0, 3)
    .map(([name, _v, fmt]) => `${name} ${fmt}`)
    .join(' · ');
  elCursorHud.textContent = `${ro.x_formatted} · ${parts}`;
}

function renderConsoleAndLinter() {
  if (!state.simSummary) return;
  document.getElementById('console-pre').textContent =
    state.simSummary.console_log || 'The simulation finished without warnings.';
  renderBoardChecks();
}

const CHEV_SVG = `<svg class="insp-chev" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="square"><path d="M3.5 2L6.5 5L3.5 8"/></svg>`;

let _sliderBusy = false;
let _sliderPending = null;
async function flushInspectorSlider(comp, formatted) {
  if (_sliderBusy) { _sliderPending = { comp, formatted }; return; }
  _sliderBusy = true;
  try {
    await applyLocalEdit(comp, formatted, true, { coalesce: true, fromSlider: true });
  } finally {
    _sliderBusy = false;
    if (_sliderPending) {
      const next = _sliderPending;
      _sliderPending = null;
      flushInspectorSlider(next.comp, next.formatted);
    }
  }
}

function parseSourceFuncGen(raw) {
  const s = String(raw || '').trim();
  const up = s.toUpperCase();
  const pIdx = up.indexOf('PULSE(');
  if (pIdx >= 0) {
    const sub = s.slice(pIdx + 6);
    const inner = sub.slice(0, sub.indexOf(')') > 0 ? sub.indexOf(')') : sub.length).trim().split(/[\s,]+/);
    const v1 = inner[0] || '0';
    const v2 = inner[1] || '5';
    const td = inner[2] || '0';
    const tr = inner[3] || '10n';
    const tf = inner[4] || '10n';
    const pw = inner[5] || '500u';
    const per = inner[6] || '1m';
    const perN = parseEngNumber(per, 1e-3);
    const pwN = parseEngNumber(pw, perN * 0.5);
    const freq = perN > 0 ? formatSpiceSafeVal(1 / perN) : '1k';
    const duty = perN > 0 ? Math.round((pwN / perN) * 100) : 50;
    return { kind: 'PULSE', v1, v2, freq, duty, tr, td, pwl: '0 0 500u 5 1m 0' };
  }
  const sIdx = up.indexOf('SIN(');
  if (sIdx >= 0) {
    const sub = s.slice(sIdx + 4);
    const inner = sub.slice(0, sub.indexOf(')') > 0 ? sub.indexOf(')') : sub.length).trim().split(/[\s,]+/);
    return { kind: 'SIN', v1: inner[0] || '0', v2: inner[1] || '5', freq: inner[2] || '1k', duty: 50, tr: '10n', td: inner[3] || '0', pwl: '0 0 500u 5 1m 0' };
  }
  const wIdx = up.indexOf('PWL(');
  if (wIdx >= 0) {
    const sub = s.slice(wIdx + 4);
    const inner = sub.slice(0, sub.indexOf(')') > 0 ? sub.indexOf(')') : sub.length).trim();
    return { kind: 'PWL', v1: '0', v2: '5', freq: '1k', duty: 50, tr: '10n', td: '0', pwl: inner };
  }
  return { kind: 'DC', v1: s.replace(/^dc\s+/i, '') || '5', v2: '5', freq: '1k', duty: 50, tr: '10n', td: '0', pwl: '0 0 500u 5 1m 0' };
}

function buildFuncGenSvg(fg) {
  const w = 240, h = 52;
  let path = '';
  if (fg.kind === 'DC') {
    path = `M 8 24 L ${w - 8} 24`;
  } else if (fg.kind === 'SIN') {
    const pts = [];
    for (let i = 0; i <= 48; i++) {
      const x = 8 + (i / 48) * (w - 16);
      const y = 26 - Math.sin((i / 48) * Math.PI * 4) * 16;
      pts.push(`${i === 0 ? 'M' : 'L'} ${x.toFixed(1)} ${y.toFixed(1)}`);
    }
    path = pts.join(' ');
  } else if (fg.kind === 'PULSE') {
    const duty = Math.max(5, Math.min(95, Number(fg.duty) || 50)) / 100;
    const perW = (w - 16) / 2;
    const hiW = perW * duty;
    path = `M 8 40 L 14 40 L 18 12 L ${(18 + hiW).toFixed(1)} 12 L ${(22 + hiW).toFixed(1)} 40 L ${(8 + perW).toFixed(1)} 40 L ${(12 + perW).toFixed(1)} 12 L ${(12 + perW + hiW).toFixed(1)} 12 L ${(16 + perW + hiW).toFixed(1)} 40 L ${w - 8} 40`;
  } else {
    path = `M 8 40 L 58 14 L 128 24 L 182 10 L ${w - 8} 38`;
  }
  return `<svg class="funcgen-svg" viewBox="0 0 ${w} ${h}" preserveAspectRatio="none">
    <line x1="8" y1="26" x2="${w - 8}" y2="26" stroke="var(--rule)" stroke-dasharray="3 3" stroke-width="1"/>
    <path d="${path}" fill="none" stroke="var(--accent)" stroke-width="1.9" stroke-linejoin="round" stroke-linecap="round"/>
  </svg>`;
}

/** Breakpoints on the circuit: a net passing a level, and what the chip was doing then. */
const mcuWatches = new Map(); // component id -> { net, level_v, rising }
let mcuMoment = 0; // which of the times it happened is shown

function mcuWatchHtml(comp, tel) {
  const w = mcuWatches.get(comp.id);
  const nets = getSchematicNets(state).map((n) => n.name);
  const net = w?.net ?? nets.find((n) => state.probedNets.has(n)) ?? nets[0];
  const level = w ? formatEngUnit(w.level_v, '', 4).trim() : ((tel?.vcc_v > 1 ? tel.vcc_v : 3.3) / 2).toFixed(2);
  const form = `
    <span class="t-dim t-xs">Look at it when</span>
    <div class="mcu-watch">
      <select id="mcu-watch-net" class="pill-select" aria-label="Net">${nets.map((n) => `<option value="${escapeHtml(n)}" ${n === net ? 'selected' : ''}>${escapeHtml(n)}</option>`).join('')}</select>
      <select id="mcu-watch-way" class="pill-select" aria-label="Direction"><option value="up">rises past</option><option value="down" ${w && !w.rising ? 'selected' : ''}>falls past</option></select>
      <input id="mcu-watch-level" class="eng-input" value="${escapeHtml(level)}" aria-label="Volts" title="Volts" />
      <button id="mcu-watch-set" class="btn-flat">${w ? 'Change' : 'Watch'}</button>
      ${w ? '<button id="mcu-watch-off" class="icon-btn-sm" title="Stop watching" aria-label="Stop watching">×</button>' : ''}
    </div>`;
  return `<div class="stack gap-4 mt-2" id="mcu-watch">${form}${w ? mcuMomentHtml(w, tel) : ''}</div>`;
}

function mcuMomentHtml(w, tel) {
  if (state.liveMode) return '<div class="t-xs t-dim">Stop Live and run once to see it.</div>';
  if (!tel) return '<div class="t-xs t-dim">Run over time to see it.</div>';
  const list = tel.moments || [];
  if (!list.length) return `<div class="t-xs t-dim">${escapeHtml(w.net)} never ${w.rising ? 'rose' : 'fell'} past ${escapeHtml(formatEngUnit(w.level_v, 'V', 4))} in the last run.</div>`;
  mcuMoment = Math.min(mcuMoment, list.length - 1);
  const m = list[mcuMoment];
  const before = list[mcuMoment - 1];
  // Registers that differ from the time before are the ones to look at.
  const regs = Object.entries(m.registers).filter(([k]) => k !== 'PC').sort(([a], [b]) => a.localeCompare(b, undefined, { numeric: true }))
    .map(([k, v]) => `<div class="row-apart gap-4"><span class="t-dim">${escapeHtml(k)}</span><span class="${before && before.registers[k] !== v ? 't-ok' : ''}">0x${Number(v >>> 0).toString(16).toUpperCase()}</span></div>`).join('');
  const pins = Object.entries(m.pin_states).sort(([a], [b]) => a.localeCompare(b, undefined, { numeric: true })).map(([pin, mode]) => `${pin} ${mode}`).join(', ');
  const where = m.pc_symbol ?? `0x${m.pc.toString(16).toUpperCase()}`;
  return `
    <div class="row gap-4">
      <button class="icon-btn-sm" id="mcu-moment-prev" title="The time before" aria-label="The time before" ${mcuMoment ? '' : 'disabled'}>‹</button>
      <button class="link-btn grow mono" id="mcu-moment-go" title="Show this moment in the scope">${escapeHtml(formatEngUnit(m.t_s, 's', 5))}, ${mcuMoment + 1} of ${tel.moment_count}</button>
      <button class="icon-btn-sm" id="mcu-moment-next" title="The next time" aria-label="The next time" ${mcuMoment < list.length - 1 ? '' : 'disabled'}>›</button>
    </div>
    <div class="kv-row"><span class="t-dim">${m.in_reset ? 'Held in reset' : m.pc_symbol ? 'Running' : 'Program counter'}</span><strong class="mono" ${m.pc_symbol ? '' : 'title="Load an .elf to see the name of the function"'}>${m.in_reset ? '—' : escapeHtml(where)}</strong></div>
    <div class="kv-row"><span class="t-dim">Last ADC reading</span><strong class="mono">${m.adc_last}</strong></div>
    <div class="mcu-regs mono">${regs}</div>
    <div class="t-xs t-soft">${escapeHtml(pins)}</div>
    ${m.uart_tail ? `<div class="t-xs t-soft">Sent so far: <span class="mono">${escapeHtml(m.uart_tail)}</span></div>` : ''}
    ${mcuMoment === list.length - 1 && tel.moment_count > list.length ? `<div class="t-xs t-dim">Only the first ${list.length} times are kept.</div>` : ''}`;
}

function wireMcuWatch(comp, tel) {
  const at = (id) => document.getElementById(`mcu-${id}`);
  if (!at('watch')) return;
  const set = async (watch) => {
    try {
      await invoke('set_mcu_watch', { componentId: comp.id, watch });
    } catch (err) { setStatus(String(err)); return; }
    if (watch) mcuWatches.set(comp.id, watch); else mcuWatches.delete(comp.id);
    mcuMoment = 0;
    if (watch && !state.liveMode) await runSimulation();
    else if (state.selectedComp?.id === comp.id) renderInspector(comp);
  };
  at('watch-set').addEventListener('click', () => {
    const level = parseEngNumber(at('watch-level').value, NaN);
    if (!Number.isFinite(level)) { showToast(`“${at('watch-level').value}” is not a voltage. Try 1.65 or 500m.`, { tone: 'warn' }); return; }
    set({ net: at('watch-net').value, level_v: level, rising: at('watch-way').value === 'up' });
  });
  at('watch-level').addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); at('watch-set').click(); } });
  at('watch-off')?.addEventListener('click', () => set(null));
  const go = () => {
    const m = tel.moments[mcuMoment];
    const width = scopeCanvas.xMax - scopeCanvas.xMin;
    if (m.t_s < scopeCanvas.xMin || m.t_s > scopeCanvas.xMax) scopeCanvas.focusTimeWindow(m.t_s - width / 2, m.t_s + width / 2);
    if (state.playing) stopPlayback();
    const { x_min: from, x_max: to } = scopeCanvas.summary;
    applyTimeFrame((m.t_s - from) / (to - from), true);
  };
  const step = (by) => { mcuMoment += by; renderInspector(comp); go(); };
  at('moment-prev')?.addEventListener('click', () => step(-1));
  at('moment-next')?.addEventListener('click', () => step(1));
  at('moment-go')?.addEventListener('click', go);
}

function isMcuComponent(comp) {
  if (!comp) return false;
  const props = comp.properties || {};
  const dev = String(props['Sim.Device'] || '').toUpperCase();
  if (dev === 'MCU' || dev === 'AVR' || dev === 'ARM' || dev === 'RISCV' || dev === 'RV32') return true;
  if (props['Sim.Firmware']) return true;
  const hay = `${comp.lib_id || ''} ${comp.value || ''}`.toUpperCase();
  return /ATMEGA|ATTINY|STM32(F[014]|G0)|BLUE_?PILL|BLACK_?PILL|RP2040|CORTEX-M0|RV32|RISCV|RISC-V|MCU_|ARDUINO|GENUINO|32U4|RASPBERRY|\bPICO( W)?$/.test(hay.trim());
}

function isPotComponent(comp) {
  if (!comp) return false;
  const ref = (comp.reference || '').toUpperCase();
  const lib = (comp.lib_id || '').toUpperCase();
  return (comp.pins && comp.pins.length >= 3) && (lib.includes('POT') || ref.startsWith('RV'));
}

function isSwitchComponent(comp) {
  if (!comp) return false;
  // Not a switching regulator or an analog switch, which nobody can press.
  const [library, symbol = ''] = String(comp.lib_id || '').split(':');
  return /^(Switch|Jumper)$/i.test(library) || /^(SW|JP)\d/i.test(comp.reference || '')
    || (/^SW_/i.test(symbol) || (/switch/i.test(comp.lib_id || '') && !/analog|regulator|power/i.test(library)));
}

function getPotWiper(comp) {
  if (state.potWipers.has(comp.id)) return state.potWipers.get(comp.id);
  const raw = (comp.properties || {})['Sim.Wiper'];
  if (raw) {
    const v = parseFloat(String(raw).replace('%', ''));
    if (Number.isFinite(v)) return Math.max(0.01, Math.min(0.99, (String(raw).includes('%') || v > 1) ? v / 100 : v));
  }
  return 0.5;
}

function getSwitchClosed(comp) {
  if (state.switchStates.has(comp.id)) return state.switchStates.get(comp.id);
  const raw = String((comp.properties || {})['Sim.Params'] || comp.value || '').toLowerCase();
  return /Bridged|Jumper_NC/.test(comp.lib_id || '') || raw.includes('closed') || raw.includes('state=1')
    || raw.split(/[^\p{L}\p{N}]+/u).includes('on');
}

async function toggleInteractiveSwitch(comp, explicitClosed = null) {
  if (!comp) return;
  const next = explicitClosed != null ? !!explicitClosed : !getSwitchClosed(comp);
  state.switchStates.set(comp.id, next);
  try {
    await invoke('set_switch_state', { componentId: comp.id, closed: next });
    setStatus(`${comp.reference} → ${next ? 'CLOSED' : 'OPEN'}`);
    if (state.selectedComp && state.selectedComp.id === comp.id) renderInspector(comp);
    if (!state.liveMode || state.liveState !== 'running') await runSimulation();
  } catch (err) {
    setStatus(`Switch toggle failed: ${err}`);
  }
}

const EXAMPLE_FIRMWARE = 'probio:example'; // what the backend calls it

/** Give a chip a program, and remember it: for the next time here, and for KiCad with the other changes. */
async function flashChip(comp, path) {
  const res = await invoke('load_mcu_firmware', { componentId: comp.id, path });
  state.mcuFirmwareNames.set(comp.id, res.filename);
  if (res.stored !== comp.properties?.['Sim.Firmware']) {
    if (!state.propertyPatches.has(comp.id)) state.propertyPatches.set(comp.id, new Map());
    state.propertyPatches.get(comp.id).set('Sim.Firmware', res.stored);
  }
  state.mcuFirmwarePaths.set(comp.id, path);
  updateUnsyncedBadge();
  return res;
}

/** What a sensor measures from now on, here and with the changes for KiCad. */
async function setSense(comp, key, value) {
  await invoke('set_sense', { componentId: comp.id, key, value });
  state.senses.set(comp.id, { ...state.senses.get(comp.id), [key]: value });
  const patches = state.propertyPatches.get(comp.id) || new Map();
  patches.set('Sim.Params', withSetting(patches.get('Sim.Params') ?? comp.properties?.['Sim.Params'], key, value));
  state.propertyPatches.set(comp.id, patches);
  updateUnsyncedBadge();
}

async function loadHexFirmwarePath(comp, path) {
  if (!comp || !path) return;
  try {
    const res = await flashChip(comp, path);
    const symTxt = res.symbol_count > 0 ? ` · ${res.symbol_count} ELF symbols` : '';
    setStatus(res.byte_count ? `Flashed ${res.filename} (${res.byte_count} B${symTxt}) → ${comp.reference}` : `${comp.reference} runs the example program`);
    renderInspector(comp);
    rememberProjectView();
    await runSimulation();
  } catch (err) {
    setStatus(`Firmware load failed: ${err}`);
    showToast(`Can’t load it: ${err}`, { tone: 'err', durationMs: 7000 });
  }
}

function refreshDecodeNetSelectors() {
  const sel1 = document.getElementById('decode-net1-sel');
  const sel2 = document.getElementById('decode-net2-sel');
  const protoSel = document.getElementById('decode-proto-sel');
  if (!sel1 || !sel2 || !state.simSummary) return;
  const nets = (state.simSummary.traces || [])
    .map((t) => t.name)
    .filter((n) => !n.endsWith('#branch'));
  const prev1 = sel1.value;
  const prev2 = sel2.value;
  const optsHtml = nets.map((n) => `<option value="${escapeHtml(n)}">${escapeHtml(n)}</option>`).join('');
  sel1.innerHTML = optsHtml;
  sel2.innerHTML = optsHtml;
  if (prev1 && nets.includes(prev1)) {
    sel1.value = prev1;
  } else {
    const p = protoSel ? protoSel.value : 'UART';
    const smart = p === 'UART'
      ? nets.find((n) => /tx|uart|rx/i.test(n))
      : p === 'PWM'
      ? nets.find((n) => /pwm|gate|sw/i.test(n))
      : nets.find((n) => /scl|sck|clk/i.test(n));
    if (smart) sel1.value = smart;
  }
  if (prev2 && nets.includes(prev2)) sel2.value = prev2;
  else if (nets.length > 1) {
    const smart2 = nets.find((n) => /sda|mosi|data/i.test(n)) || nets[1];
    sel2.value = smart2;
  }
}

async function runScopeProtocolDecode() {
  const proto = document.getElementById('decode-proto-sel')?.value || 'UART';
  const net1 = document.getElementById('decode-net1-sel')?.value;
  const net2 = document.getElementById('decode-net2-sel')?.value || null;
  const baudRaw = document.getElementById('decode-baud-inp')?.value.trim();
  const baudOpt = baudRaw ? parseFloat(baudRaw) : null;
  const sumEl = document.getElementById('decode-summary');
  if (!net1 || !state.simSummary) return;
  try {
    const packets = await invoke('decode_scope_protocol', {
      protocol: proto,
      primaryNet: net1,
      secondaryNet: (proto === 'I2C' || proto === 'SPI') ? net2 : null,
      baudOpt: (baudOpt && Number.isFinite(baudOpt)) ? baudOpt : null,
      thresholdV: null,
    });
    state.decodeActive = true;
    scopeCanvas.setDecodedPackets(packets);
    if (sumEl) {
      sumEl.textContent = packets.length
        ? `${packets.length} ${proto} frame${packets.length === 1 ? '' : 's'}: ${packets.slice(0, 6).map((p) => p.label).join(' ')}`
        : `No ${proto} frames detected on ${net1}`;
    }
  } catch (err) {
    if (sumEl) sumEl.textContent = String(err);
  }
}

/** Which unit of its chip this is, with links to the others. */
function chipLine(comp) {
  const others = unitsOf(comp).slice(1);
  if (!others.length) return '';
  return `<div class="t-xs t-dim">Unit of ${escapeHtml(comp.part)}, with ${others
    .map((c) => `<button class="link-btn mono" data-unit="${c.id}">${escapeHtml(c.reference)}</button>`).join(' ')}</div>`;
}

/** What an edit here also changes in KiCad, said before the edit and not at the end. */
function valueNotes(comp, value) {
  const notes = [];
  if (comp.shared_instance_count > 1) {
    const copies = state.schematic.components.filter((c) => c.uuid === comp.uuid && c.id !== comp.id);
    notes.push(`Drawn once for ${comp.shared_instance_count} copies of this sheet. In KiCad, ${copies.map((c) => c.reference).join(', ')} would change too.`);
  }
  const lost = partNameLost(comp, value);
  if (lost) notes.push(lost);
  return notes.map((n) => `<div class="t-xs t-dim">${escapeHtml(n)}</div>`).join('');
}

/** A new value in place of a library part name leaves the board ordering the old part. */
function partNameLost(comp, value) {
  if (value === comp.value) return '';
  const props = comp.properties || {};
  const order = Object.keys(props).find((k) => /^(mpn|mfr|mfn|lcsc|digi-?key|mouser|manufacturer|part ?n)/i.test(k) && String(props[k]).trim() && props[k] !== '~');
  if (comp.short_value) return `${value} replaces the part name ${comp.value}. Pick the matching part in KiCad before you order.`;
  return order ? `${order} still says ${props[order]}. Change it in KiCad to match ${value}.` : '';
}

function renderInspector(comp) {
  if (!comp) {
    elInspector.innerHTML = `<div class="t-dim insp-pad">Select a part to see its readings and change its value.</div>`;
    return;
  }
  const curVal = state.valueOverrides.get(comp.id) ?? comp.value;
  const isUnsynced = state.valueOverrides.has(comp.id);
  const modelNote = schCanvas.modelNotes.get(comp.reference);
  const fault = state.faults.get(comp.id) || 'NORMAL';
  const isPinned = state.pinnedCallouts.includes(comp.id);
  const props = comp.properties || {};
  const tol = props.Tolerance || props.Tol || '—';
  const pwr = props.Power_Rating || props.Power || props.Wattage || '—';
  const fp = props.Footprint || '—';
  const prefix = (comp.reference.match(/^[A-Za-z]+/) || ['?'])[0].slice(0, 2).toUpperCase();
  const st = schCanvas.componentStates.get(comp.reference);
  const isMcu = isMcuComponent(comp);
  const isPot = isPotComponent(comp);
  const isSwitch = isSwitchComponent(comp);
  const tunable = !isMcu && !isPot && !isSwitch && isPassiveTunable(comp);
  const isSource = !isMcu && !isPot && !isSwitch && (/^[VI]\d/i.test(comp.reference) || (comp.lib_id || '').toUpperCase().includes('SOURCE'));
  const fg = isSource ? parseSourceFuncGen(curVal) : null;
  const modelQuery = defaultModelQueryFor(comp);
  const isActiveSemi = !isMcu && !isPot && !isSwitch && !tunable && !isSource;
  const modelOpen = state.inspOpen.model != null ? state.inspOpen.model : isActiveSemi && !deviceOf(state.simSummary, comp);
  const mcuTel = isMcu && state.simSummary && Array.isArray(state.simSummary.chips?.mcus)
    ? state.simSummary.chips?.mcus.find((m) => m.reference === comp.reference) || null
    : null;
  const fwLabel = state.mcuFirmwareNames.get(comp.id) || (props['Sim.Firmware'] === EXAMPLE_FIRMWARE ? 'Example program' : props['Sim.Firmware']) || 'none';
  const device = isMcu ? null : deviceOf(state.simSummary, comp);
  const mcuOpen = state.inspOpen.mcu != null ? state.inspOpen.mcu : true;

  const interactiveBenchHtml = isPot ? (() => {
    const wiperPct = Math.round(getPotWiper(comp) * 100);
    return `
    <section class="insp-sec open" data-sec="pot">
      <button class="insp-sec-head" type="button">${CHEV_SVG}<span>Potentiometer</span><span class="insp-aside mono" id="insp-pot-pct">${wiperPct}%</span></button>
      <div class="insp-sec-body">
        <input id="insp-pot-slider" class="studio-range" type="range" min="1" max="99" value="${wiperPct}" title="Drag to turn it" />
        <div class="t-xs t-dim kv-row"><span>1%</span><span>Position</span><span>99%</span></div>
      </div>
    </section>`;
  })() : isSwitch ? (() => {
    const closed = getSwitchClosed(comp);
    return `
    <section class="insp-sec open" data-sec="switch">
      <button class="insp-sec-head" type="button">${CHEV_SVG}<span>Switch</span><span class="insp-aside mono">${closed ? '10 mΩ' : '1 GΩ'}</span></button>
      <div class="insp-sec-body">
        <div class="wide seg">
          <button class="grow ${!closed ? 'on' : ''}" data-sw-state="0">Open</button>
          <button class="grow ${closed ? 'on' : ''}" data-sw-state="1">Closed</button>
        </div>
        <div class="t-xs t-dim">Double-clicking ${escapeHtml(comp.reference)} on the schematic does the same.</div>
      </div>
    </section>`;
  })() : '';

  const mcuSectionHtml = isMcu ? (() => {
    const blank = !mcuTel && (state.simSummary?.model_notes || []).find((n) => n.left_out && n.reference === comp.reference);
    if (blank) {
      const reason = blank.reason[0].toUpperCase() + blank.reason.slice(1);
      return `
    <section class="insp-sec ${mcuOpen ? 'open' : ''}" data-sec="mcu">
      <button class="insp-sec-head" type="button">${CHEV_SVG}<span>Microcontroller</span><span class="insp-aside mono">blank</span></button>
      <div class="insp-sec-body" id="mcu-blank">
        <div class="insp-note">${escapeHtml(reason)}.</div>
        ${/can't run programs/.test(blank.reason) ? '' : `
        <button id="insp-load-hex" class="wide mt-2 btn-flat accent">Load a program (.hex, .elf or .uf2)…</button>
        <button id="insp-run-example" class="wide btn-flat">Run an example program</button>`}
      </div>
    </section>`;
    }
    const clkMhz = mcuTel ? (mcuTel.f_cpu_hz / 1e6).toFixed(1) : '16.0';
    const adcBits = (mcuTel && mcuTel.adc_bits) ? mcuTel.adc_bits : 10;
    const adcMax = (1 << adcBits) - 1;
    const adcCode = mcuTel ? mcuTel.adc_last : 0;
    const adcPct = Math.min(100, Math.max(0, (adcCode / adcMax) * 100));
    const adcEstV = mcuTel ? ((adcCode / adcMax) * mcuTel.vcc_v).toFixed(2) : '0.00';
    const archTitle = (mcuTel && mcuTel.arch) ? `${mcuTel.arch} Core` : 'Microcontroller';
    const pinEntries = mcuTel ? Object.entries(mcuTel.pin_states || {}).sort(([a], [b]) => a.localeCompare(b)) : [];
    const pinPills = pinEntries.length
      ? pinEntries.map(([pin, mode]) => {
          const isHigh = /·H$/.test(mode);
          const isOut = /^(OUT|PWM|TX|SCK|MOSI)/.test(mode);
          const cls = isHigh ? 'ok' : isOut ? 'warn' : '';
          return `<span class="t-xs tag-flat ${cls} mono">${escapeHtml(pin)}: ${escapeHtml(mode)}</span>`;
        }).join('')
      : `<span class="t-dim t-xs">Run the simulation to see the pins</span>`;
    const regEntries = mcuTel && mcuTel.registers ? Object.entries(mcuTel.registers).sort(([a], [b]) => a.localeCompare(b)) : [];
    const regHtml = regEntries.length
      ? `<div class="stack gap-4 mt-2">
          <span class="t-dim t-xs">Registers</span>
          <div style="display:grid;grid-template-columns:1fr 1fr;gap:3px 8px;padding:5px 7px;background:var(--ground);border:1px solid var(--rule);border-radius:var(--r-xs);font-size:var(--fs-xs)" class="mono">
            ${regEntries.map(([k, v]) => `<div class="row-apart gap-4"><span class="t-dim">${escapeHtml(k)}</span><span>0x${Number(v >>> 0).toString(16).toUpperCase()}</span></div>`).join('')}
          </div>
        </div>`
      : '';
    const uartText = mcuTel && mcuTel.uart_tx ? mcuTel.uart_tx : '(no UART TX bytes yet)';
    const pcSymRow = mcuTel && mcuTel.pc_symbol
      ? `<div class="kv-row"><span class="t-dim">PC Symbol</span><strong class="t-ok mono">${escapeHtml(mcuTel.pc_symbol)}</strong></div>`
      : '';
    return `
    <section class="insp-sec ${mcuOpen ? 'open' : ''}" data-sec="mcu">
      <button class="insp-sec-head" type="button">${CHEV_SVG}<span>${escapeHtml(archTitle)}</span><span class="insp-aside mono">${escapeHtml(mcuTel ? mcuTel.variant : 'MCU')} · ${clkMhz} MHz</span></button>
      <div class="insp-sec-body">
        <div class="kv-row"><span class="t-dim">Firmware</span><span class="mono" style="font-size:var(--fs-xs);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;max-width:170px" title="${escapeHtml(fwLabel)}">${escapeHtml(fwLabel)}</span></div>
        ${mcuTel?.fault ? `<div class="insp-note" id="mcu-fault"><b>Crashed</b> ${escapeHtml(mcuTel.fault)}</div>` : ''}
        ${mcuTel?.not_simulated?.length ? `<div class="insp-note" id="mcu-missing"><b>Used but not simulated</b> ${escapeHtml(mcuTel.not_simulated.join('; '))}</div>` : ''}
        ${mcuTel?.mistakes?.length ? `<div class="insp-note" id="mcu-mistakes"><b>Set up wrongly</b> ${escapeHtml(mcuTel.mistakes.join('; '))}</div>` : ''}
        <div class="kv-row"><span class="t-dim">CPU Cycles</span><strong class="mono">${mcuTel ? mcuTel.cycles_executed.toLocaleString() : '—'}</strong></div>
        ${pcSymRow}
        <div class="kv-row"><span class="t-dim">Supply / BOR</span><strong class="mono" style="color:${mcuTel && (mcuTel.in_reset || mcuTel.fault) ? 'var(--crimson)' : 'var(--accent-text)'}">${mcuTel ? `${mcuTel.vcc_v.toFixed(2)} V · ${mcuTel.fault ? 'CRASHED' : mcuTel.in_reset ? 'RESET' : 'RUN'}` : '—'}</strong></div>
        <div class="stack gap-4 mt-2">
          <div class="kv-row"><span class="t-dim">${adcBits}-bit ADC</span><strong class="mono">${adcCode} / ${adcMax} (${adcEstV} V)</strong></div>
          <div class="cand-bar"><div class="cand-bar-fill" style="width:${adcPct.toFixed(1)}%"></div></div>
        </div>
        <div class="stack gap-4 mt-2">
          <span class="t-dim t-xs">Pins</span>
          <div style="display:flex;flex-wrap:wrap;gap:5px">${pinPills}</div>
        </div>
        ${regHtml}
        ${mcuWatchHtml(comp, mcuTel)}
        <div class="stack gap-4 mt-2">
          <span class="t-dim t-xs">Serial monitor</span>
          <pre class="mono" style="margin:0;padding:6px 8px;background:var(--ground);border:1px solid var(--rule);border-radius:var(--r-xs);font-size:var(--fs-xs);color:var(--accent-text);max-height:76px;overflow:auto;white-space:pre-wrap">${escapeHtml(uartText)}</pre>
          <div class="row gap-5">
            <input id="insp-uart-rx-inp" class="grow ctl-sm t-xs eng-input mono" placeholder="Send UART RX text…" />
            <button id="insp-uart-rx-send" class="btn-flat" style="height:var(--ctl-h-sm);padding:0 8px">Send</button>
          </div>
        </div>
        <button id="insp-load-hex" class="wide mt-2 btn-flat accent">Load Firmware (.hex, .elf, .uf2)…</button>
      </div>
    </section>`;
  })() : '';

  const funcGenHtml = isSource ? `
    <div class="funcgen-box" id="funcgen-box">
      <div class="wide seg">
        <button class="grow ${fg.kind === 'DC' ? 'on' : ''}" data-fg-kind="DC">DC</button>
        <button class="grow ${fg.kind === 'SIN' ? 'on' : ''}" data-fg-kind="SIN">SIN</button>
        <button class="grow ${fg.kind === 'PULSE' ? 'on' : ''}" data-fg-kind="PULSE">PULSE</button>
        <button class="grow ${fg.kind === 'PWL' ? 'on' : ''}" data-fg-kind="PWL">PWL</button>
      </div>
      ${buildFuncGenSvg(fg)}
      ${fg.kind === 'DC' ? `
        <div class="funcgen-field"><label>DC Level</label><input id="fg-v1" value="${escapeHtml(fg.v1)}" /></div>` :
      fg.kind === 'SIN' ? `
        <div class="funcgen-grid">
          <div class="funcgen-field"><label>Offset (V)</label><input id="fg-v1" value="${escapeHtml(fg.v1)}" /></div>
          <div class="funcgen-field"><label>Amplitude (V)</label><input id="fg-v2" value="${escapeHtml(fg.v2)}" /></div>
          <div class="funcgen-field"><label>Freq (Hz)</label><input id="fg-freq" value="${escapeHtml(fg.freq)}" /></div>
          <div class="funcgen-field"><label>Delay (s)</label><input id="fg-td" value="${escapeHtml(fg.td)}" /></div>
        </div>` :
      fg.kind === 'PULSE' ? `
        <div class="funcgen-grid">
          <div class="funcgen-field"><label>V Low</label><input id="fg-v1" value="${escapeHtml(fg.v1)}" /></div>
          <div class="funcgen-field"><label>V High</label><input id="fg-v2" value="${escapeHtml(fg.v2)}" /></div>
          <div class="funcgen-field"><label>Freq (Hz)</label><input id="fg-freq" value="${escapeHtml(fg.freq)}" /></div>
          <div class="funcgen-field"><label>Duty (%)</label><input id="fg-duty" value="${escapeHtml(String(fg.duty))}" /></div>
          <div class="funcgen-field"><label>t_rise / t_fall</label><input id="fg-tr" value="${escapeHtml(fg.tr)}" /></div>
          <div class="funcgen-field"><label>Delay (s)</label><input id="fg-td" value="${escapeHtml(fg.td)}" /></div>
        </div>` : `
        <div class="funcgen-field"><label>PWL Pairs (t0 v0 t1 v1 …)</label><input id="fg-pwl" value="${escapeHtml(fg.pwl)}" /></div>`}
    </div>` : '';

  elInspector.innerHTML = `
    <div class="insp-pad">
      <div class="insp-head">
        <div class="insp-icon">${escapeHtml(prefix)}</div>
        <div class="shrinkable grow">
          <div class="insp-title">
            <span>${escapeHtml(comp.reference)}</span>
            ${isUnsynced ? '<span class="unsynced-dot" title="Not in KiCad yet. ⌥↵ writes it"></span>' : ''}
          </div>
          <div class="insp-type">${escapeHtml(comp.lib_id)}</div>
          ${chipLine(comp)}
        </div>
        <button id="insp-pin-btn" class="btn-flat ${isPinned ? 'accent' : ''}" style="height:var(--ctl-h-sm);padding:0 10px;font-size:var(--fs-sm);flex:none" title="Keep its readings on the schematic">${isPinned ? 'Pinned' : 'Pin'}</button>
      </div>
    </div>

    ${modelNote && !(isMcu && modelNote.left_out) ? `<div class="insp-note">
      <div><b>${modelNote.left_out ? 'Not simulated' : 'Approximated'}</b> ${escapeHtml(modelNote.reason)}.</div>
      ${isMcu ? '' : '<button class="link-btn" id="insp-import-model">Import a model…</button>'}
    </div>` : ''}
    <div class="insp-stats">
      <div class="insp-stat">
        <span class="eyebrow">Voltage</span>
        <span class="figure" id="insp-stat-v">${st ? escapeHtml(formatEngUnit(st.v_across, 'V', 3)) : '—'}</span>
      </div>
      <div class="insp-stat">
        <span class="eyebrow">Current</span>
        <span class="figure" id="insp-stat-i">${st ? escapeHtml(formatEngUnit(st.i_amps, 'A', 3)) : '—'}</span>
      </div>
      <div class="insp-stat">
        <span class="eyebrow">Power</span>
        <span class="figure" id="insp-stat-p">${st ? escapeHtml(formatEngUnit(st.power_w, 'W', 3)) : '—'}</span>
      </div>
    </div>

    ${loadsHtml(suppliesOf(state.simSummary, comp))}
    ${interactiveBenchHtml}
    ${mcuSectionHtml}
    ${deviceHtml(device)}

    <section class="insp-sec ${state.inspOpen.params ? 'open' : ''}" data-sec="params">
      <button class="insp-sec-head" type="button">${CHEV_SVG}<span>${isSource ? 'Function Generator' : 'Parameters'}</span><span class="insp-aside">${isSource ? '↑/↓ 1-2-5' : '↑/↓ E24'}</span></button>
      <div class="insp-sec-body">
        ${funcGenHtml}
        <div class="field">
          <input id="insp-val-input" class="eng-input" value="${escapeHtml(curVal)}" title="Use ↑/↓ or scroll while focused to nudge value (Shift=10×, Alt=0.1×)" />
        </div>
        ${valueNotes(comp, curVal)}
        ${tunable ? `
        <div class="stack gap-2">
          <input id="insp-live-slider" class="studio-range" type="range" min="-100" max="100" value="0" title="Drag to try values from a tenth to ten times this one" />
          <div class="t-xs t-dim kv-row"><span>0.1×</span><span>Tune</span><span>10×</span></div>
        </div>
        <div class="row gap-6">
          <button id="insp-e24-dn" class="grow btn-flat mono">− E24</button>
          <button id="insp-e24-up" class="grow btn-flat mono">+ E24</button>
          <button id="insp-reset" class="btn-flat" title="Back to the value in KiCad">↺</button>
        </div>` : `
        <div class="row-end">
          <button id="insp-reset" class="btn-flat" title="Back to the value in KiCad">↺ Revert to KiCad</button>
        </div>`}
      </div>
    </section>

    <section class="insp-sec ${state.inspOpen.bypass ? 'open' : ''}" data-sec="bypass">
      <button class="insp-sec-head" type="button">${CHEV_SVG}<span>Bypass</span><span class="insp-aside">⌘⇧D</span></button>
      <div class="insp-sec-body">
        <div class="wide seg">
          <button class="grow ${fault === 'NORMAL' ? 'on' : ''}" data-fault="NORMAL">In Circuit</button>
          <button class="grow ${fault === 'OPEN' ? 'on' : ''}" data-fault="OPEN">Open</button>
          <button class="grow ${fault === 'SHORT' ? 'on' : ''}" data-fault="SHORT">Short</button>
        </div>
        <div class="t-dim t-sm" id="insp-fault-note"></div>
      </div>
    </section>

    <section class="insp-sec ${state.inspOpen.meta ? 'open' : ''}" data-sec="meta">
      <button class="insp-sec-head" type="button">${CHEV_SVG}<span>In KiCad</span><span class="insp-aside">${escapeHtml(comp.uuid.slice(0, 8))}</span></button>
      <div class="insp-sec-body">
        <div class="kv-row"><span class="t-dim">Tolerance</span><strong class="mono">${escapeHtml(tol)}</strong></div>
        <div class="kv-row"><span class="t-dim">Power Rating</span><strong class="mono">${escapeHtml(pwr)}</strong></div>
        <div class="kv-row"><span class="t-dim">Footprint</span><span class="mono" style="font-size:var(--fs-xs);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;max-width:170px" title="${escapeHtml(fp)}">${escapeHtml(fp)}</span></div>
      </div>
    </section>

    ${isActiveSemi ? `
    <section class="insp-sec ${modelOpen ? 'open' : ''}" data-sec="model">
      <button class="insp-sec-head" type="button">${CHEV_SVG}<span>Model</span><span class="insp-aside" id="model-count-badge">Library</span></button>
      <div class="insp-sec-body">
        <input id="model-search-input" class="eng-input" value="${escapeHtml(modelQuery)}" placeholder="Search models (nmos, pmos, diode, ldo…)" />
        <div id="model-search-results" class="hlist" style="max-height:190px;overflow-y:auto"></div>
      </div>
    </section>` : ''}`;

  // Wrap each accordion body in a 0fr->1fr CSS Grid container for silky collapse/expand
  elInspector.querySelectorAll('.insp-sec > .insp-sec-body').forEach((body) => {
    const wrap = document.createElement('div');
    wrap.className = 'insp-sec-wrap';
    body.parentNode.insertBefore(wrap, body);
    wrap.appendChild(body);
  });
  scheduleSyncSegmentedThumbs(elInspector);

  paintFaultNote();

  // Foldable section handlers
  elInspector.querySelectorAll('.insp-sec-head').forEach((btn) => {
    btn.addEventListener('click', () => {
      const sec = btn.parentElement;
      const key = sec.dataset.sec;
      const isOpen = sec.classList.toggle('open');
      state.inspOpen[key] = isOpen;
    });
  });

  elInspector.querySelectorAll('[data-unit]').forEach((b) => b.addEventListener('click', () => spotlightComponent(compById(Number(b.dataset.unit)))));
  document.getElementById('insp-pin-btn').addEventListener('click', () => togglePinCallout(comp));

  const hexBtn = document.getElementById('insp-load-hex');
  if (hexBtn) {
    hexBtn.addEventListener('click', async () => {
      const path = await invoke('pick_hex_firmware_file').catch(() => null);
      if (path) await loadHexFirmwarePath(comp, path);
    });
  }
  document.getElementById('insp-run-example')?.addEventListener('click', () => loadHexFirmwarePath(comp, EXAMPLE_FIRMWARE));
  wireMcuWatch(comp, mcuTel);
  let senseTimer = null;
  wireDevice(elInspector, device, (key, value) => {
    clearTimeout(senseTimer);
    senseTimer = setTimeout(async () => {
      await setSense(comp, key, value);
      rememberProjectView();
      if (!state.liveMode || state.liveState !== 'running') await runSimulation();
    }, 120);
  });
  const rxSendBtn = document.getElementById('insp-uart-rx-send');
  const rxInp = document.getElementById('insp-uart-rx-inp');
  if (rxSendBtn && rxInp) {
    const doSendRx = async () => {
      const text = rxInp.value;
      if (!text) return;
      rxInp.value = '';
      await invoke('send_mcu_uart_rx', { componentId: comp.id, text }).catch(() => {});
      setStatus(`Queued UART0 RX "${text}" → ${comp.reference}`);
      await runSimulation();
    };
    rxSendBtn.addEventListener('click', doSendRx);
    rxInp.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); doSendRx(); } });
  }
  const potSlider = document.getElementById('insp-pot-slider');
  if (potSlider) {
    let potTimer = null;
    potSlider.addEventListener('input', (e) => {
      const pct = Number(e.target.value) || 50;
      const w = Math.max(0.01, Math.min(0.99, pct / 100));
      state.potWipers.set(comp.id, w);
      const lbl = document.getElementById('insp-pot-pct');
      if (lbl) lbl.textContent = `${pct}%`;
      invoke('set_pot_wiper', { componentId: comp.id, wiper: w }).catch(() => {});
      clearTimeout(potTimer);
      potTimer = setTimeout(() => {
        if (!state.liveMode || state.liveState !== 'running') runSimulation();
      }, 90);
    });
  }
  elInspector.querySelectorAll('[data-sw-state]').forEach((b) => {
    b.addEventListener('click', () => toggleInteractiveSwitch(comp, b.dataset.swState === '1'));
  });

  document.getElementById('insp-import-model')?.addEventListener('click', pickAndImportVendorLib);
  elInspector.querySelectorAll('[data-load-net]').forEach((field) => {
    const before = field.value;
    const commit = async () => {
      if (field.value === before) return;
      const amps = parseAmps(field.value, parseEngNumber);
      if (Number.isNaN(amps)) {
        showToast('Type a current, such as 120 mA', { tone: 'warn' });
        field.value = before;
        return;
      }
      const was = suppliesOf(state.simSummary, comp).find((s) => s.net === field.dataset.loadNet)?.amps ?? null;
      await changeChipLoad(comp.part, field.dataset.loadNet, was, amps);
    };
    field.addEventListener('change', commit);
    field.addEventListener('keydown', (e) => {
      if (e.key === 'Enter') field.blur();
      if (e.key === 'Escape') { e.stopPropagation(); field.value = before; field.blur(); }
    });
  });

  const inp = document.getElementById('insp-val-input');
  const commitVal = async (openSync = false) => {
    const trimmed = inp.value.trim();
    if (!trimmed) return;
    const current = state.valueOverrides.get(comp.id) ?? comp.value;
    if (trimmed !== current) {
      const read = await readTypedValue(comp, trimmed);
      if (!read) {
        inp.value = current;
        shakeInput(inp);
        return;
      }
      await applyReadValue(comp, read);
    }
    if (openSync) openDiffGate();
  };
  inp.addEventListener('keydown', async (e) => {
    if (e.key === 'Enter' && e.altKey) { e.preventDefault(); await commitVal(true); }
    else if (e.key === 'Enter') { e.preventDefault(); await commitVal(false); }
  });
  inp.addEventListener('blur', () => {
    const cur = state.valueOverrides.get(comp.id) ?? comp.value;
    if (inp.value.trim() && inp.value.trim() !== cur) commitVal(false);
  });
  attachNumericNudge(inp, {
    useE24: tunable,
    onCommit: (next) => { scopeCanvas.captureGhostTrail(1100); applyLocalEdit(comp, next, true); },
  });

  // Visual Function Generator wiring (for V/I sources)
  if (isSource && fg) {
    const buildSpec = (kind) => {
      const v1 = (document.getElementById('fg-v1')?.value || fg.v1 || '0').trim();
      const v2 = (document.getElementById('fg-v2')?.value || fg.v2 || '5').trim();
      const freqStr = (document.getElementById('fg-freq')?.value || fg.freq || '1k').trim();
      const td = (document.getElementById('fg-td')?.value || fg.td || '0').trim();
      const tr = (document.getElementById('fg-tr')?.value || fg.tr || '10n').trim();
      const duty = Math.max(1, Math.min(99, parseFloat(document.getElementById('fg-duty')?.value || fg.duty) || 50));
      const pwl = (document.getElementById('fg-pwl')?.value || fg.pwl || '0 0 500u 5 1m 0').trim();
      if (kind === 'DC') return v1;
      if (kind === 'SIN') return `SIN(${v1} ${v2} ${freqStr}${td && td !== '0' ? ' ' + td : ''})`;
      if (kind === 'PULSE') {
        const fHz = Math.max(1e-3, parseEngNumber(freqStr, 1000));
        const per = 1 / fHz;
        const pw = per * (duty / 100);
        return `PULSE(${v1} ${v2} ${td} ${tr} ${tr} ${formatSpiceSafeVal(pw)} ${formatSpiceSafeVal(per)})`;
      }
      return `PWL(${pwl})`;
    };
    elInspector.querySelectorAll('[data-fg-kind]').forEach((b) => {
      b.addEventListener('click', () => {
        const nextSpec = buildSpec(b.dataset.fgKind);
        scopeCanvas.captureGhostTrail(1100);
        applyLocalEdit(comp, nextSpec, false);
      });
    });
    elInspector.querySelectorAll('#funcgen-box input').forEach((fInp) => {
      const applyFg = () => {
        const nextSpec = buildSpec(fg.kind);
        scopeCanvas.captureGhostTrail(1100);
        applyLocalEdit(comp, nextSpec, false);
      };
      fInp.addEventListener('keydown', (e) => { if (e.key === 'Enter') { e.preventDefault(); applyFg(); } });
      fInp.addEventListener('blur', applyFg);
      if (fInp.id !== 'fg-pwl') attachNumericNudge(fInp, { onCommit: applyFg });
    });
  }

  const slider = document.getElementById('insp-live-slider');
  if (slider) {
    slider.addEventListener('pointerdown', () => {
      state.knobBaseVal = parseKnobValue(state.valueOverrides.get(comp.id) ?? comp.value);
      scopeCanvas.captureGhostTrail(2200);
    });
    slider.addEventListener('input', (e) => {
      const val = state.knobBaseVal * Math.pow(10, Number(e.target.value) / 100);
      flushInspectorSlider(comp, formatSpiceSafeVal(val));
    });
    slider.addEventListener('pointerup', () => {
      slider.value = '0';
      state.knobBaseVal = parseKnobValue(state.valueOverrides.get(comp.id) ?? comp.value);
    });
  }

  const dnBtn = document.getElementById('insp-e24-dn');
  const upBtn = document.getElementById('insp-e24-up');
  if (dnBtn) dnBtn.addEventListener('click', async () => {
    const next = await invoke('step_e24_value', { current: inp.value, steps: -1 }).catch(() => null);
    if (next) { scopeCanvas.captureGhostTrail(1100); await applyLocalEdit(comp, next, true); }
  });
  if (upBtn) upBtn.addEventListener('click', async () => {
    const next = await invoke('step_e24_value', { current: inp.value, steps: 1 }).catch(() => null);
    if (next) { scopeCanvas.captureGhostTrail(1100); await applyLocalEdit(comp, next, true); }
  });
  document.getElementById('insp-reset').addEventListener('click', async () => {
    scopeCanvas.captureGhostTrail(1100);
    await applyLocalEdit(comp, comp.value, true);
  });

  elInspector.querySelectorAll('[data-fault]').forEach((btn) => {
    btn.addEventListener('click', () => cycleComponentBypass(comp, btn.dataset.fault));
  });

  const mInp = document.getElementById('model-search-input');
  if (mInp) {
    const runModelSearch = async () => {
      const models = await invoke('search_models', { query: mInp.value || '' });
      if (!mInp.isConnected) return; // another part was selected meanwhile
      const badge = document.getElementById('model-count-badge');
      if (badge) badge.textContent = String(models.length);
      document.getElementById('model-search-results').innerHTML = models
        .map((m) => `<div class="hrow" data-pick-model="${escapeHtml(m.name)}">
          <div class="shrinkable grow">
            <div class="row gap-6">
              <strong class="mono">${escapeHtml(m.name)}</strong>
              ${m.from_vendor_lib ? '<span class="tag-flat ok">Vendor</span>' : ''}
            </div>
            <div class="ellipsis t-xs t-dim">${escapeHtml(m.summary)}</div>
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
}

// ============================================================================
// Modals: Diff & Sync, Command Palette, Settings, Shortcuts
// ============================================================================
let _modalCloseTimer = null;
let _modalOnClose = null;   // runs once when the open dialog closes, however it is dismissed
let _modalReturnFocus = null;
function openModal(kind, title, html) {
  if (_modalCloseTimer) { clearTimeout(_modalCloseTimer); _modalCloseTimer = null; }
  elModalScrim.classList.remove('closing');
  closeTopMenus(true);
  const prevOnClose = _modalOnClose;
  _modalOnClose = null;
  prevOnClose?.();
  if (!state.modalKind) _modalReturnFocus = document.activeElement;
  document.getElementById('app-shell').inert = true; // keeps Tab inside the dialog
  state.modalKind = kind;
  elModalTitle.textContent = title;
  elModalBody.innerHTML = html;
  elModalScrim.classList.add('open');
  elModalScrim.setAttribute('aria-hidden', 'false');
  document.getElementById('modal-card').focus({ preventScroll: true });
}

/** Give keyboard users their place back; pointer users never had a focused control. */
function restoreFocusTo(el) {
  restoreCanvasFocus();
  if (el && el !== document.body && el.isConnected) el.focus({ preventScroll: true });
}

function closeModal(immediate = false) {
  if (_modalCloseTimer) { clearTimeout(_modalCloseTimer); _modalCloseTimer = null; }
  state.modalKind = null;
  const onClose = _modalOnClose;
  _modalOnClose = null;
  onClose?.();
  document.getElementById('app-shell').inert = false;
  const returnTo = _modalReturnFocus;
  _modalReturnFocus = null;
  if (!elModalScrim.classList.contains('open')) return;
  if (immediate) {
    elModalScrim.classList.remove('open', 'closing');
    elModalScrim.setAttribute('aria-hidden', 'true');
    if (!state.modalKind) restoreFocusTo(returnTo);
    return;
  }
  elModalScrim.classList.add('closing');
  _modalCloseTimer = setTimeout(() => {
    _modalCloseTimer = null;
    elModalScrim.classList.remove('open', 'closing');
    elModalScrim.setAttribute('aria-hidden', 'true');
    if (!state.modalKind) restoreFocusTo(returnTo);
  }, 110);
}

async function openDiffGate() {
  const patches = [];
  if (state.schematic) {
    for (const [cid, newVal] of state.valueOverrides.entries()) {
      const comp = compById(cid);
      if (comp) patches.push({ symbol_uuid: comp.uuid, property_name: 'Value', new_value: newVal });
    }
    for (const [cid, pmap] of state.propertyPatches.entries()) {
      const comp = compById(cid);
      if (!comp) continue;
      for (const [propName, newVal] of pmap.entries()) {
        patches.push({ symbol_uuid: comp.uuid, property_name: propName, new_value: newVal });
      }
    }
  }
  if (!patches.length && !boardView.edits.length) {
    openModal('diff', 'Changes for KiCad', `
      <p class="t-soft">Nothing to write. Values you change here can be written back to KiCad.</p>`);
    return;
  }
  let preview;
  try {
    preview = await invoke('preview_kicad_diff', { patches });
  } catch (err) {
    setStatus(`Sync not possible: ${err}`);
    showToast(`Can’t sync: ${err}`, { tone: 'err', durationMs: 6000 });
    return;
  }
  const mark = { Added: ['add', '+'], Removed: ['rem', '-'] };
  const filesHtml = preview.files.map((f) => `
    <div class="t-xs t-dim mono">${escapeHtml(f.target_file)}</div>
    <div style="background:var(--ground);border:1px solid var(--rule);border-radius:var(--r-sm);padding:8px;max-height:280px;overflow:auto">${f.diff.map((l) => {
      const [cls, sign] = mark[l.kind] || ['ctx', ' '];
      return `<div class="diff-line ${cls}">${sign} ${escapeHtml(l.text)}</div>`;
    }).join('')}</div>`).join('');
  const shared = preview.shared_parts.length
    ? `<div class="t-warn">${escapeHtml(preview.shared_parts.join(', '))}: this sheet is used more than once, so every copy changes.</div>`
    : '';

  const named = [...state.valueOverrides]
    .map(([id, value]) => [compById(id), value])
    .filter(([c]) => c && unitsOf(c).every((u) => u.id >= c.id)) // once per chip
    .map(([c, value]) => [c.part, partNameLost(c, value)])
    .filter(([, text]) => text)
    .map(([ref, text]) => `<div class="t-warn">${escapeHtml(ref)}: ${escapeHtml(text)}</div>`).join('');
  const open = preview.open_in_kicad
    ? `<div class="t-bad" id="diff-open">KiCad has this ${preview.open_in_kicad} open and won’t notice the change. Close it there first, or choose File › Revert in KiCad afterwards. Saving there without that undoes this.${
      preview.open_in_kicad === 'board' ? ' With Preferences › Plugins › Enable KiCad API turned on there, Probio changes the open board itself.' : ''}</div>`
    : '';
  const intoOpen = preview.into_open_board
    ? '<div class="t-sm" id="diff-live">The tracks change in the board that is open in KiCad, as one step that you can undo there. Save it there to keep them.</div>'
    : '';
  const toFiles = !preview.into_open_board || preview.files.length > 1;

  openModal('diff', 'Changes for KiCad', `
    ${open}
    ${intoOpen}
    ${filesHtml}
    ${shared}
    ${named}
    ${boardView.edits.length ? '<div class="t-sm t-soft">Afterwards, fill the zones again in KiCad (B) and run its rule check. Probio only looked at the distance to other tracks, vias and pads.</div>' : ''}
    ${toFiles ? '<div class="t-sm t-dim">A backup of each file is kept in <span class="mono">.probio/backups</span>.</div>' : ''}
    <div class="row-end gap-8">
      <button id="diff-cancel" class="btn-flat">Cancel</button>
      <button id="diff-apply" class="btn-flat accent">${preview.open_in_kicad ? 'Write anyway' : 'Write to KiCad'}</button>
    </div>`);
  document.getElementById('diff-cancel').addEventListener('click', () => closeModal());
  document.getElementById('diff-apply').addEventListener('click', async (e) => {
    e.currentTarget.disabled = true;
    let result;
    try {
      result = await invoke('apply_kicad_diff', { patches });
    } catch (err) {
      closeModal(); // edits are still pending, nothing was written
      setStatus(`Sync failed: ${err}`);
      showToast(`Nothing was written: ${err}`, { tone: 'err', durationMs: 6000 });
      return;
    }
    state.valueOverrides.clear();
    state.propertyPatches.clear();
    boardView.written();
    if (boardView.available) { await boardView.load(); boardView.markUnsaved(preview.into_open_board); }
    adoptSchematic(result);
    updateUnsyncedBadge();
    closeModal();
    showToast(result.message);
    await runSimulation({ silentHistory: true });
    setStatus(result.message);
  });
}

function openCommandPalette({ partsOnly = false } = {}) {
  const prevTheme = THEMES[state.themeIdx];
  const prevCam = { ...schCanvas.targetCam };
  const prevSheet = schCanvas.sheetPath;
  const prevSelected = schCanvas.selectedCompId;
  let committed = false;

  const partItems = (state.schematic ? state.schematic.components : []).filter((c) => !c.reference.startsWith('#')).map((c) => ({
    label: partsOnly ? `${c.reference} · ${c.value}` : `Go to Part: ${c.reference} (${c.value})`,
    hint: 'Part',
    preview: () => { schCanvas.setSheet(c.sheet_path || '/'); schCanvas.setExternalHighlight({ compId: c.id }); schCanvas.focusComponent(c); },
    run: () => { schCanvas.setExternalHighlight(null); spotlightComponent(c); },
  }));

  const recentItems = loadSession(localStorage).recents
    .filter((r) => r.path !== state.projectPath)
    .map((r) => ({ label: `Open Recent: ${r.title} — ${folderOf(r.path)}`, hint: 'Recent', run: () => loadLocalProject(r.path) }));
  const sheetItems = (state.schematic?.sub_sheets || [])
    .map((v) => ({ label: `Go to Sheet: ${sheetTrail(v.path).slice(1).map((s) => s.name).join(' › ')}`, hint: 'Sheet', run: () => openSheet(v.path) }));

  const items = partsOnly ? partItems : [
    ...recentItems,
    { label: 'Run', hint: 'F5 / ⌘↵', run: () => handleRunBeaconClick() },
    { label: 'Stop', hint: '⌘.', run: () => stopActiveSimOrLive() },
    { label: 'Live', hint: 'Live', run: () => elBtnLiveMode.click() },
    { label: 'Bypass Selected Part', hint: '⌘⇧D', run: () => cycleComponentBypass(state.selectedComp) },
    { label: 'Keep the Latest Run', hint: '⌘⇧S', run: () => saveDesignSnapshot() },
    { label: 'Theme: Obsidian', hint: 'View', preview: () => applyTheme('obsidian'), run: () => applyTheme('obsidian') },
    { label: 'Theme: Graphite', hint: 'View', preview: () => applyTheme('graphite'), run: () => applyTheme('graphite') },
    { label: 'Theme: Light', hint: 'View', preview: () => applyTheme('light'), run: () => applyTheme('light') },
    { label: 'Layout: Bench', hint: '⌘1', run: () => setViewMode('bench') },
    { label: 'Layout: Split', hint: '⌘\\', run: () => setViewMode('split') },
    { label: 'Layout: Analysis', hint: '⌘3', run: () => setViewMode('analysis') },
    { label: 'Calculators', hint: 'Calc', run: () => selectRailPanel('calc') },
    { label: 'Open Project…', hint: '⌘O', run: () => pickAndOpenKicad() },
    { label: 'Write Changes to KiCad…', hint: '⌥↵', run: () => openDiffGate() },
    ...INSTRUMENT_GROUPS.flatMap((g) => g.items.map((it) => ({ ...it, group: g.name }))).map((it) => ({ label: `Instrument: ${it.name}`, hint: it.tag, words: `${it.desc} ${it.group}`, run: () => openInstrument(it.kind) })),
    ...(boardView.available ? [
      { label: 'Simulate With the Board’s Copper', hint: 'Wires', run: () => boardWires.use(true) },
      { label: 'Simulate With Ideal Wires', hint: 'Wires', run: () => boardWires.use(false) },
      { label: 'Add “Open in Probio” to KiCad', run: () => addKicadButton() },
      { label: 'Show the Board', hint: 'G', run: () => boardView.show(true) },
      { label: 'Show the Selection in KiCad', hint: 'K', run: () => showSelectionInKicad() },
      { label: 'Measure on the Board', hint: 'M', run: () => boardView.setRuler(true) },
      { label: 'Show the Stackup', hint: 'Board', words: 'layers dielectric copper', run: () => boardView.showStackup(true) },
      { label: 'Show the Schematic', hint: 'G', run: () => boardView.show(false) },
      ...[['volts', 'Voltage Lost'], ['amps', 'Current'], ['heat', 'Heat']].map(([mode, name]) => ({ label: `Board: ${name}`, hint: 'Board', run: () => { boardView.show(true); boardView.setMode(mode); } })),
    ] : []),
    { label: 'Limits', hint: 'Pass/fail', run: () => openLimits() },
    { label: 'Save Sheet as KiCad Block…', hint: 'File', words: 'design block reuse library', run: () => openSaveBlock(schCanvas.sheetPath) },
    { label: 'Share Result…', hint: 'File', words: 'export html report browser send', run: () => shareResult() },
    ...state.demos.map((d) => ({ label: `Open Demo: ${d.name}`, hint: 'Demo', run: () => loadDemoById(d.id) })),
    ...sheetItems,
    ...partItems,
  ];

  openModal('cmdk', partsOnly ? 'Find Part' : 'Command Palette', `
    <input id="cmdk-input" class="eng-input" placeholder="${partsOnly ? 'Reference or value, e.g. R1 or 100n' : 'Search commands, instruments, parts and circuits'}" />
    <div id="cmdk-list" class="hlist" style="max-height:320px;overflow-y:auto"></div>`);
  const inp = document.getElementById('cmdk-input');
  const listEl = document.getElementById('cmdk-list');
  let filt = items;
  let activeIdx = 0;

  const revertPreview = () => {
    if (committed) return;
    if (THEMES[state.themeIdx] !== prevTheme) applyTheme(prevTheme);
    schCanvas.setExternalHighlight(null);
    if (schCanvas.spotlightCompId != null) schCanvas.clearSpotlight();
    schCanvas.setSheet(prevSheet);
    schCanvas.setSelectedComponentId(prevSelected);
    schCanvas.targetCam = { ...prevCam };
    schCanvas._ensureAnim();
  };

  const applyHighlight = (idx) => {
    activeIdx = Math.max(0, Math.min(filt.length - 1, idx));
    const rows = listEl.querySelectorAll('[data-ci]');
    rows.forEach((r, i) => r.classList.toggle('cmdk-active', i === activeIdx));
    rows[activeIdx]?.scrollIntoView({ block: 'nearest' });
    const item = filt[activeIdx];
    if (item && item.preview) item.preview();
  };

  const render = () => {
    const q = inp.value.toLowerCase();
    filt = items.filter((it) => `${it.label} ${it.words ? `${it.hint} ${it.words}` : ''}`.toLowerCase().includes(q));
    activeIdx = 0;
    listEl.innerHTML = filt
      .map((it, i) => `<div class="hrow ${i === 0 ? 'cmdk-active' : ''}" data-ci="${i}"><span>${escapeHtml(it.label)}</span><span class="kbd">${escapeHtml(it.hint)}</span></div>`)
      .join('') || `<div class="cmdk-empty">Nothing matches “${escapeHtml(inp.value)}”</div>`;
    listEl.querySelectorAll('[data-ci]').forEach((row) => {
      const i = Number(row.dataset.ci);
      row.addEventListener('mouseenter', () => applyHighlight(i));
      row.addEventListener('click', () => { committed = true; closeModal(); filt[i].run(); });
    });
  };
  inp.addEventListener('input', render);
  inp.addEventListener('keydown', (e) => {
    if (e.key === 'ArrowDown') { e.preventDefault(); applyHighlight(activeIdx + 1); }
    else if (e.key === 'ArrowUp') { e.preventDefault(); applyHighlight(activeIdx - 1); }
    else if (e.key === 'Enter' && filt[activeIdx]) { e.preventDefault(); committed = true; closeModal(); filt[activeIdx].run(); }
  });
  _modalOnClose = revertPreview;
  render();
  inp.focus();
}

async function openSettingsModal() {
  const env = await invoke('get_environment').catch(() => ({}));
  const curTheme = THEMES[state.themeIdx];
  openModal('settings', 'Settings', `
    <div class="field">
      <span class="eyebrow">Theme</span>
      <div class="wide seg">
        <button class="grow ${curTheme === 'obsidian' ? 'on' : ''}" data-set-theme="obsidian">Obsidian</button>
        <button class="grow ${curTheme === 'graphite' ? 'on' : ''}" data-set-theme="graphite">Graphite</button>
        <button class="grow ${curTheme === 'light' ? 'on' : ''}" data-set-theme="light">Light</button>
      </div>
    </div>
    <div style="border-top:1px solid var(--rule);padding-top:10px;display:flex;flex-direction:column;gap:6px" class="mono">
      <div class="kv-row"><span class="t-dim">Simulator</span><strong class="t-ok">${escapeHtml((env.engine_version || 'unavailable').replace(/^\*+\s*/, ''))}</strong></div>
      <div class="kv-row"><span class="t-dim">Library</span><span class="t-xs">${escapeHtml(env.libngspice_path || 'Not found')}</span></div>
      <div class="kv-row"><span class="t-dim">KiCad tools</span><span class="t-xs">${escapeHtml(env.kicad_cli_path || 'Built in')}</span></div>
      <div class="kv-row"><span class="t-dim">Worker</span><span class="t-xs">${escapeHtml(env.worker_bin_path || 'Auto')}</span></div>
    </div>
    <label class="hrow"><span>Scroll pans the schematic (pinch or ⌘+scroll zooms)</span><input id="set-tp-pan" type="checkbox" ${schCanvas.trackpadPanMode ? 'checked' : ''} /></label>
    <label class="hrow"><span>Reduce motion</span><input id="set-rm" type="checkbox" ${document.body.classList.contains('reduced-motion') ? 'checked' : ''} /></label>
    <label class="hrow"><span>More contrast</span><input id="set-hc" type="checkbox" ${document.body.classList.contains('high-contrast') ? 'checked' : ''} /></label>`);
  scheduleSyncSegmentedThumbs(elModalBody);
  document.querySelectorAll('[data-set-theme]').forEach((b) => {
    b.addEventListener('click', () => {
      applyTheme(b.dataset.setTheme);
      document.querySelectorAll('[data-set-theme]').forEach((x) => x.classList.toggle('on', x === b));
      syncSegmentedThumbs(elModalBody);
    });
  });
  document.getElementById('set-tp-pan').addEventListener('change', (e) => {
    schCanvas.setTrackpadPanMode(e.target.checked);
    if (boardView.canvas) boardView.canvas.trackpadPanMode = e.target.checked;
    remember({ trackpadPan: e.target.checked });
    showToast(e.target.checked ? 'Scroll pans · pinch or ⌘+scroll zooms' : 'Scroll zooms the schematic');
  });
  document.getElementById('set-rm').addEventListener('change', (e) => {
    document.body.classList.toggle('reduced-motion', e.target.checked);
    remember({ reducedMotion: e.target.checked });
  });
  document.getElementById('set-hc').addEventListener('change', (e) => {
    document.body.classList.toggle('high-contrast', e.target.checked);
    remember({ highContrast: e.target.checked });
    schCanvas.renderStatic(); schCanvas.renderOverlay();
    scopeCanvas.renderStatic(); scopeCanvas.renderOverlay();
  });
}

function openShortcutsModal() {
  openModal('shortcuts', 'Keyboard & Mouse', `
    <table class="data-table shortcut-table">
      <tbody>
        <tr><td>F5 or ⌘↵</td><td>Run, or start Live</td></tr>
        <tr><td>⌘.</td><td>Stop</td></tr>
        <tr><td>Space</td><td>Play or freeze. Hold over the schematic and drag to pan</td></tr>
        <tr><td>Scroll</td><td>Pan the schematic. Pinch or ⌘+scroll zooms at the cursor</td></tr>
        <tr><td>⌘+ / ⌘− / ⌘0</td><td>Zoom in, zoom out, fit</td></tr>
        <tr><td>F / Z</td><td>Fit all / zoom to selection</td></tr>
        <tr><td>⌘F</td><td>Find a part on any sheet</td></tr>
        <tr><td>Double-click a sheet / ⌥↑</td><td>Open it / go back up</td></tr>
        <tr><td>Click</td><td>Select a part or net. Double-click edits a value or probes a wire</td></tr>
        <tr><td>V, then click</td><td>Probe wires. Drag from one wire to another for V(A) − V(B)</td></tr>
        <tr><td>Type a number</td><td>Change the selected part’s value. Sums work: 10k/3, *2, +10%</td></tr>
        <tr><td>Arrows / Tab</td><td>Go to the nearest part that way / the next one by name</td></tr>
        <tr><td>⌘C</td><td>Copy the selected part’s value. Click a reading to copy it</td></tr>
        <tr><td>Hold \\</td><td>See the circuit and plot as they were before the last change</td></tr>
        <tr><td>Delete</td><td>Remove the selected net’s probe or selected channel</td></tr>
        <tr><td>Drag a value, or ⌥+scroll</td><td>Step through E24 values (Shift for E96)</td></tr>
        <tr><td>Esc</td><td>Cancel a drag, close a menu, or clear the selection</td></tr>
        <tr><td>⌘Z / ⌘⇧Z</td><td>Undo / redo</td></tr>
        <tr><td>⌘⇧D</td><td>Cycle bypass (open, short, normal)</td></tr>
        <tr><td>⌘⇧S / ⌥↵</td><td>Keep the latest run / write changes to KiCad</td></tr>
        <tr><td>⌘1 / ⌘\\ / ⌘3</td><td>Bench, Split, Analysis layout</td></tr>
        <tr><td>⌘B / ⌘I / ⌘O</td><td>Left panel / inspector / open KiCad project</td></tr>
        <tr><td>G</td><td>Schematic or board</td></tr>
        <tr><td>M / Page Up, Page Down</td><td>Measure on the board / layer above, below</td></tr>
        <tr><td>K</td><td>Show the selected part or net on the board in KiCad</td></tr>
        <tr><td>B / L / ⌥E</td><td>Net voltages / current flow / power</td></tr>
        <tr><td>Scope scroll</td><td>Zoom time. Shift zooms volts, ⌘ zooms both</td></tr>
        <tr><td>Scope drag</td><td>Pan. Shift+drag box-zooms, dragging an axis scales it, double-click fits</td></tr>
        <tr><td>W / [</td><td>Compare with baseline / previous zoom</td></tr>
        <tr><td>?</td><td>This list</td></tr>
      </tbody>
    </table>`);
}

const instApi = {
  addSignal: () => openVirtualFuncGenModal(null),
  analysisInputs: () => invoke('analysis_inputs'),
  runLoopGain: (p) => invoke('run_loop_gain_spice', p),
  runNoise: (p) => invoke('run_noise_spice', p),
  runDcSweep: (p) => invoke('run_dc_sweep_spice', p),
  showPart: (name) => {
    const all = state.schematic?.components || [];
    spotlightComponent(all.find((c) => c.reference === name) ?? all.find((c) => c.part === name)); // the first unit of a chip
  },
  runBodeSpice: (p) => invoke('run_bode_spice', p),
  runFftSpice: (p) => invoke('run_fft_spice', p),
  runPdnSpice: (p) => invoke('run_pdn_cmd', p),
  studyYield: (question, stopS) => invoke('study_yield', { question, stopS }),
  runPvt: (p) => invoke('run_pvt_suite', p),
  listCurveTracerDevices: () => invoke('list_curve_tracer_devices'),
  runCurveTracer: (p) => invoke('run_curve_tracer_spice', p),
  runElectroThermal: (p) => invoke('run_electro_thermal_cmd', p),
  runFmea: (p) => invoke('run_fmea_spice', p),
  findValues: (p) => invoke('find_values', p),
  loadBattery: () => invoke('load_battery'),
  runBatteryLife: (p) => invoke('run_battery_life', p),
  runPowerUp: (p) => invoke('run_power_up', p),
  runAbuse: () => invoke('run_abuse'),
  supplyLoads: () => invoke('supply_loads'),
  runSupplyImpedance: (p) => invoke('run_supply_impedance', p),
  runBoardHeat: () => invoke('run_board_heat'),
  given,
  chipLoads: () => invoke('load_chip_loads').catch(() => []),
  setChipLoad: (part, net, was, amps) => changeChipLoad(part, net, was, amps),
  openInstrument: (kind, focus) => openInstrument(kind, focus),
  get findings() { return findings; },
  get fixes() { return fixes; },
  openFinding,
  findingStandings: (list) => invoke('finding_standings', { findings: list }),
  acceptFinding: (finding, reason) => invoke('accept_finding', { finding, reason }),
  warn: (text) => showToast(text, { tone: 'warn' }),
  reviewLayout: (area, tried = null) => invoke('review_layout', { area, tried }),
  boardHash: () => boardView.hash,
  openLimits: () => openLimits(),
  copy: (text, at) => copyText(text, at),
  studyEmissions: (question) => invoke('study_emissions', { question }),
  judgePairs: (question) => invoke('judge_pairs', { question }),
  judgeCrosstalk: (question) => invoke('judge_crosstalk', { question }),
  judgeImpedance: (question) => invoke('judge_impedance', { question }),
  /** Make tracks another width without writing to KiCad. It can be undone, and written later. */
  tryWidth: (sources, width, net) => boardView.tryWidth(sources, width, net),
  switchingStages: () => invoke('switching_stages'),
  runSwitchingLoop: (p) => invoke('run_switching_loop', p),
  hasBoard: () => boardView.available,
  /** Show fast current on the board, as it is or with a change to the layout. */
  showLoop: (loops, chosen) => {
    setViewMode('bench');
    boardView.showLoops(loops, chosen);
  },
  showPlace: (at, layer) => {
    setViewMode('bench');
    boardView.showPlace(at, layer);
  },
  trySubstitute: (substitute) => invoke('try_substitute', { substitute }),
  limits: () => limitsPanel.withResults(),
  savedLimits: () => limitsPanel.saved(),
  judgeInductor: (question) => invoke('judge_inductor', { question }),
  /** The last run over time: { x, signals: [{ name, unit, y }] }, probed signals first. */
  waveforms: () => {
    const plot = scopeCanvas.fullPlot;
    if (!plot || scopeCanvas.liveActive || state.simSummary?.is_complex || plot.x.length < 3) return null;
    const units = new Map(state.simSummary.traces.filter((t) => !t.name.includes('#')).map((t) => [t.name, t.unit_symbol || 'V']));
    const names = [...new Set([...state.probedNets, ...units.keys()])].filter((n) => units.has(n) && plot.traces.has(n));
    return { x: plot.x, signals: names.map((name) => ({ name, unit: units.get(name), y: plot.traces.get(name) })) };
  },
  readLabNotebook: () => invoke('read_lab_notebook'),
  writeLabNotebook: (content) => invoke('write_lab_notebook', { content }),
  injectFaultAndView: async (compId, mode) => {
    const comp = compById(compId);
    setViewMode('bench');
    setDockTab('scope');
    if (comp) await cycleComponentBypass(comp, mode);
  },
  /** Set values an instrument found and look at the circuit with them. */
  useValues: async (changes) => {
    setViewMode('bench');
    setDockTab('scope');
    const entry = await applyValues(changes);
    showToast(describeChanges(changes), { tone: 'ok', ...(state.projectPath ? { actionLabel: 'Write to KiCad…', onAction: () => openDiffGate() } : { actionLabel: 'Undo', onAction: () => undoIfLast(entry) }) });
  },
};

/** Open an instrument, starting from a net or part when it was opened for one. */
function openInstrument(kind, focus = {}) {
  stopPlayback();
  closeTopMenus();
  state.activeInstrument = kind;
  const tabEl = document.getElementById('active-instrument-tab');
  tabEl.classList.remove('hidden');
  tabEl.textContent = instrumentName(kind);
  setDockTab('instrument');
  setViewMode('analysis');
  return renderInstrumentView(kind, document.getElementById('instrument-root'), state, instApi, focus);
}

async function pickAndOpenKicad() {
  try {
    const chosen = await invoke('pick_kicad_file');
    if (chosen) await (start?.isOpen ? start.run(chosen) : loadLocalProject(chosen));
  } catch (err) {
    setStatus(`File picker error: ${err}`);
  }
}

let _runningAtPress = null; // was a run under way when Run was pressed? Null for the keyboard and menus
elBtnRun.addEventListener('pointerdown', () => { _runningAtPress = state.simRunning; });

async function handleRunBeaconClick() {
  elBtnRun.blur();
  const startedByPress = _runningAtPress === false && state.simRunning;
  _runningAtPress = null;
  if (startedByPress) return; // leaving a box the user had typed in already began this run
  if (state.simRunning) {
    await stopActiveSimOrLive();
  } else {
    if (state.liveState !== 'stopped') await stopActiveSimOrLive();
    await runSimulation();
  }
}

function toggleLeftDock() {
  const dock = document.getElementById('dock-left');
  if (dock.classList.contains('collapsed')) {
    selectRailPanel(state.activeRail || 'probes');
  } else {
    dock.classList.add('collapsed');
    syncMenuCheckmarks();
  }
}

function toggleRightDock() {
  const dock = document.getElementById('dock-right');
  const nextOpen = dock.classList.contains('collapsed');
  dock.classList.toggle('collapsed', !nextOpen);
  if (!nextOpen) state.inspectorPinned = false;
  placeInspector();
  syncMenuCheckmarks();
}

function setChannelsCollapsed(collapsed) {
  state.channelsCollapsed = !!collapsed;
  document.getElementById('scope-channels')?.classList.toggle('collapsed', state.channelsCollapsed);
  document.getElementById('btn-expand-channels')?.classList.toggle('hidden', !state.channelsCollapsed);
  syncMenuCheckmarks();
}

// ============================================================================
// Native OS Menu Events, Activity Rail, Scope Overflow & Canonical Keymap
// ============================================================================
document.addEventListener('click', (e) => {
  if (elScopeMoreMenu && !elScopeMoreMenu.classList.contains('hidden') && !e.target.closest('.more-wrap')) {
    closeTopMenus();
  }
  if (!elCtxMenu.classList.contains('hidden') && !e.target.closest('#ctx-menu')) hideContextMenu();
});

async function pickAndImportVendorLib() {
  try {
    const chosen = await invoke('pick_spice_lib_file');
    if (chosen) await importVendorLibPath(chosen);
  } catch (err) {
    setStatus(`Library picker error: ${err}`);
  }
}

async function importVendorLibPath(path) {
  try {
    const models = await invoke('import_vendor_library', { path });
    setStatus(`Imported ${models.length} vendor SPICE model(s): ${models.slice(0, 4).map((m) => m.name).join(', ')}`);
    if (state.selectedComp) renderInspector(state.selectedComp);
    if (models.length && state.schematic) {
      openLibPinMapperModal(models);
    }
  } catch (err) {
    setStatus(`Library import failed: ${err}`);
  }
}

/** Visual Symbol pin <-> `.SUBCKT` Node Mapper Modal (prevents silent GDS/DGS pinout swaps!). */
function openLibPinMapperModal(models) {
  const comps = (state.schematic?.components || []).filter(
    (c) => !c.reference.startsWith('#') && !c.exclude_from_sim && (c.pins || []).length >= 2
  );
  if (!comps.length || !models.length) return;
  const initComp = (state.selectedComp && comps.some((c) => c.id === state.selectedComp.id))
    ? state.selectedComp
    : comps.find((c) => /^[MQDU]/i.test(c.reference)) || comps[0];

  const compOpts = comps
    .map((c) => `<option value="${c.id}" ${c.id === initComp.id ? 'selected' : ''}>${escapeHtml(c.reference)} · ${escapeHtml(c.value)} (${(c.pins || []).length} pins)</option>`)
    .join('');
  const modelOpts = models
    .map((m, idx) => `<option value="${idx}">${escapeHtml(m.name)} (${m.is_subckt ? '.SUBCKT' : '.MODEL'}${m.pins?.length ? ': ' + escapeHtml(m.pins.join(' ')) : ''})</option>`)
    .join('');

  openModal('pinmap', 'Match Pins', `
    <div class="t-sm t-soft">Pins are matched by what they do. Use the arrows to correct any that are wrong.</div>
    <div class="funcgen-grid">
      <div class="funcgen-field"><label>Part</label><select id="pm-comp-sel" class="ctl-sm select-flat">${compOpts}</select></div>
      <div class="funcgen-field"><label>Model</label><select id="pm-mod-sel" class="ctl-sm select-flat">${modelOpts}</select></div>
    </div>
    <div id="pm-table-host" class="mt-6"></div>
    <div class="kv-row mono" style="margin-top:8px;padding:6px 8px;background:var(--ground);border:1px solid var(--rule)">
      <span class="t-dim">Written to KiCad as Sim.Pins</span>
      <strong id="pm-sim-pins-preview" class="t-ok">—</strong>
    </div>
    <div class="row-end gap-8 mt-8">
      <button id="pm-cancel" class="btn-flat">Cancel</button>
      <button id="pm-apply" class="btn-flat accent">Use Model and Run</button>
    </div>`);

  let currentOrder = []; // array of KiCad pin numbers aligned to .subckt node index 0..N-1

  const pinRoleScore = (kicadName, spiceNode) => {
    const k = String(kicadName || '').toUpperCase().replace(/[^A-Z0-9+-]/g, '');
    const s = String(spiceNode || '').toUpperCase().replace(/[^A-Z0-9+-]/g, '');
    if (!k || !s) return 0;
    if (k === s) return 100;
    const groups = [
      ['D', 'DRAIN'], ['G', 'GATE'], ['S', 'SOURCE'],
      ['C', 'COL', 'COLLECTOR'], ['B', 'BASE'], ['E', 'EMIT', 'EMITTER'],
      ['A', 'ANODE', 'P', 'POS'], ['K', 'CATHODE', 'N', 'NEG'],
      ['+', 'IN+', 'INP', 'NONINV', 'VIP'], ['-', 'IN-', 'INN', 'INV', 'VIN'],
      ['OUT', 'VO', 'VOUT', 'O'],
      ['V+', 'VCC', 'VDD', 'VS+', 'VP'], ['V-', 'VEE', 'VSS', 'GND', 'VS-', 'VN'],
    ];
    for (const grp of groups) {
      if (grp.includes(k) && grp.includes(s)) return 80;
    }
    return 0;
  };

  const rebuildMapping = () => {
    const cid = Number(document.getElementById('pm-comp-sel').value);
    const comp = compById(cid);
    const mod = models[Number(document.getElementById('pm-mod-sel').value) || 0];
    if (!comp || !mod) return;
    const symPins = (comp.pins || [])
      .map((pid) => state.schematic.pins[pid])
      .filter(Boolean);
    const subNodes = (mod.pins && mod.pins.length) ? mod.pins : symPins.map((_, i) => `N${i + 1}`);

    // Auto-match KiCad pins to .SUBCKT node order greedily by electrical role!
    const remaining = [...symPins];
    currentOrder = subNodes.map((sn) => {
      let bestIdx = 0, bestScore = -1;
      for (let i = 0; i < remaining.length; i++) {
        const sc = pinRoleScore(remaining[i].name || remaining[i].number, sn);
        if (sc > bestScore) { bestScore = sc; bestIdx = i; }
      }
      return remaining.length ? remaining.splice(bestIdx, 1)[0] : null;
    });
    renderPinTable(subNodes);
  };

  const renderPinTable = (subNodes) => {
    const host = document.getElementById('pm-table-host');
    const previewEl = document.getElementById('pm-sim-pins-preview');
    const rows = subNodes.map((sn, i) => {
      const kp = currentOrder[i];
      const kpLabel = kp ? `Pin ${escapeHtml(kp.number)} (${escapeHtml(kp.name || '~')})` : '(unmapped)';
      return `<tr>
        <td class="t-ok t-bold mono">#${i + 1} ${escapeHtml(sn)}</td>
        <td class="t-center t-dim">↔</td>
        <td class="mono">${kpLabel}</td>
        <td class="t-right">
          <button class="sc-btn" data-pm-up="${i}" ${i === 0 ? 'disabled' : ''} title="Swap with previous pin">↑</button>
          <button class="sc-btn" data-pm-dn="${i}" ${i === subNodes.length - 1 ? 'disabled' : ''} title="Swap with next pin">↓</button>
        </td>
      </tr>`;
    }).join('');
    host.innerHTML = `<table class="data-table"><thead><tr><th>Model pin</th><th></th><th>Symbol pin</th><th class="t-right">Order</th></tr></thead><tbody>${rows}</tbody></table>`;

    const simPinsStr = currentOrder
      .map((kp, i) => (kp ? `${i + 1}=${kp.number}` : null))
      .filter(Boolean)
      .join(' ');
    if (previewEl) previewEl.textContent = simPinsStr || '(default)';

    host.querySelectorAll('[data-pm-up]').forEach((b) => {
      b.addEventListener('click', () => {
        const idx = Number(b.dataset.pmUp);
        if (idx > 0) {
          [currentOrder[idx - 1], currentOrder[idx]] = [currentOrder[idx], currentOrder[idx - 1]];
          renderPinTable(subNodes);
        }
      });
    });
    host.querySelectorAll('[data-pm-dn]').forEach((b) => {
      b.addEventListener('click', () => {
        const idx = Number(b.dataset.pmDn);
        if (idx + 1 < currentOrder.length) {
          [currentOrder[idx], currentOrder[idx + 1]] = [currentOrder[idx + 1], currentOrder[idx]];
          renderPinTable(subNodes);
        }
      });
    });
  };

  document.getElementById('pm-comp-sel').addEventListener('change', rebuildMapping);
  document.getElementById('pm-mod-sel').addEventListener('change', rebuildMapping);
  document.getElementById('pm-cancel').addEventListener('click', closeModal);
  document.getElementById('pm-apply').addEventListener('click', async () => {
    const cid = Number(document.getElementById('pm-comp-sel').value);
    const mod = models[Number(document.getElementById('pm-mod-sel').value) || 0];
    const simPins = document.getElementById('pm-sim-pins-preview')?.textContent?.trim() || '';
    if (!mod) return;
    try {
      const msg = await invoke('apply_component_spice_mapping', {
        componentId: cid,
        modelName: mod.name,
        simPins: simPins === '(default)' ? '' : simPins,
        isSubckt: !!mod.is_subckt,
      });
      if (!state.propertyPatches.has(cid)) state.propertyPatches.set(cid, new Map());
      state.propertyPatches.get(cid).set('Sim.Name', mod.name);
      if (simPins && simPins !== '(default)') state.propertyPatches.get(cid).set('Sim.Pins', simPins);
      updateUnsyncedBadge();
      closeModal();
      setStatus(msg);
      await runSimulation();
    } catch (err) {
      setStatus(`Pin mapping failed: ${err}`);
    }
  });
  rebuildMapping();
}

const MENU_ACTIONS = {
  'open-kicad': () => pickAndOpenKicad(),
  'import-lib': () => pickAndImportVendorLib(),
  'diff-sync': () => openDiffGate(),
  'save-snap': () => saveDesignSnapshot(),
  'share': () => shareResult(),
  'save-block': () => openSaveBlock(schCanvas.sheetPath),
  'export-svg': () => exportSchematicSvg(),
  'export-csv': () => exportScopeCsv(),
  'export-png': () => exportScopePng(),
  'toggle-board': () => KEY_ACTIONS['toggle-board'](),
  ruler: () => KEY_ACTIONS.ruler(),
  stackup: () => KEY_ACTIONS.stackup(),
  'show-in-kicad': () => KEY_ACTIONS['show-in-kicad'](),
  'add-button': () => addKicadButton(),
  'toggle-bias': () => KEY_ACTIONS['toggle-bias'](),
  'toggle-flow': () => KEY_ACTIONS['toggle-flow'](),
  'toggle-legend': () => { schCanvas.setVoltageLegendVisible(!schCanvas.showVoltageLegend); syncMenuCheckmarks(); },
  'toggle-energy': () => toggleEnergyLedger(),
  'toggle-minimap': () => { schCanvas.setMinimapMode(schCanvas.minimapMode === 'on' ? 'auto' : 'on'); syncMenuCheckmarks(); },
  'toggle-left': () => toggleLeftDock(),
  'toggle-right': () => toggleRightDock(),
  'zoom-sel': () => schCanvas.zoomToSelected(),
  'fit-all': () => document.getElementById('tool-fit-sch').click(),
  'shortcuts': () => openShortcutsModal(),
  'settings': () => openSettingsModal(),
  'run': () => handleRunBeaconClick(),
  'stop': () => stopActiveSimOrLive(),
  'toggle-live': () => elBtnLiveMode.click(),
  'toggle-play': () => togglePlayback(),
  'bypass-sel': () => cycleComponentBypass(state.selectedComp),
  'pin-base': () => document.getElementById('scope-pin-base').click(),
};

document.getElementById('btn-close-energy').addEventListener('click', toggleEnergyLedger);
document.getElementById('scope-lanes-btn')?.addEventListener('click', (e) => {
  const next = !scopeCanvas.stackedLanes;
  scopeCanvas.setStackedLanes(next);
  e.currentTarget.classList.toggle('on', next);
  setStatus(next ? 'Each channel has its own lane' : 'Channels share one scale');
});
document.getElementById('scope-math-btn').addEventListener('click', (e) => {
  const bar = document.getElementById('scope-math-bar');
  const open = bar.classList.toggle('hidden') === false;
  e.currentTarget.classList.toggle('on', open);
  if (open) { renderMathPresets(); document.getElementById('scope-math-input').focus(); }
});
document.getElementById('scope-math-add').addEventListener('click', addScopeMathFromInput);
document.getElementById('scope-math-input').addEventListener('keydown', (e) => {
  if (e.key === 'Enter') { e.preventDefault(); addScopeMathFromInput(); }
});

// Analog-Voltage Scope Protocol Decoder Bar (UART / PWM / I²C / SPI)
document.getElementById('scope-decode-btn').addEventListener('click', (e) => {
  const bar = document.getElementById('scope-decode-bar');
  const open = bar.classList.toggle('hidden') === false;
  e.currentTarget.classList.toggle('on', open);
  if (open) {
    refreshDecodeNetSelectors();
    runScopeProtocolDecode();
  }
});
document.getElementById('decode-proto-sel').addEventListener('change', (e) => {
  const proto = e.target.value;
  document.getElementById('decode-net2-sel').classList.toggle('hidden', proto !== 'I2C' && proto !== 'SPI');
  document.getElementById('decode-baud-inp').classList.toggle('hidden', proto !== 'UART');
  refreshDecodeNetSelectors();
  runScopeProtocolDecode();
});
document.getElementById('decode-run-btn').addEventListener('click', runScopeProtocolDecode);
document.getElementById('decode-clear-btn').addEventListener('click', () => {
  state.decodeActive = false;
  scopeCanvas.setDecodedPackets([]);
  const sumEl = document.getElementById('decode-summary');
  if (sumEl) sumEl.textContent = '';
});

window.addEventListener('focus', () => { if (state.projectPath) kicadLink.look(); });

// Zero-CPU On-Demand Firmware Auto-Reload when returning from VS Code / avr-gcc / Arduino IDE!
window.addEventListener('focus', async () => {
  if (!state.schematic || state.simRunning) return;
  const reloaded = await invoke('check_mcu_firmware_reload').catch(() => []);
  if (Array.isArray(reloaded) && reloaded.length > 0) {
    setStatus(`Auto-reloaded updated firmware: ${reloaded.join(', ')}`);
    showToast(`Reloaded firmware: ${reloaded.join(', ')}`);
    await runSimulation();
  }
});

// Smart 1-2-5 nudging with unit rollover on the Toolbar Span input!
attachNumericNudge(elSimRange, {
  onCommit: () => {
    applyRangeInputToState();
    if (!state.liveMode) runSimulation();
  },
});

// Context-Aware Drag-and-Drop KiCad / SPICE / Firmware files onto window (Tauri native + HTML5 fallback)
function showContextualDropOverlay(paths = []) {
  const card = elDropScrim.querySelector('.drop-card');
  const first = String(paths[0] || '');
  const isHex = /\.(hex|ihex|elf|uf2)$/i.test(first);
  const isLib = /\.(lib|mod|cir|sub|sp)$/i.test(first);
  const isKicad = /\.(kicad_sch|kicad_pro)$/i.test(first);

  if (isHex && state.schematic) {
    const mcus = state.schematic.components.filter(isMcuComponent);
    if (mcus.length) {
      schCanvas.setFileDropTarget({
        compIds: mcus.map((m) => m.id),
        label: `Drop firmware onto ${mcus[0].reference}`,
      });
      if (card) {
        card.innerHTML = `<strong>Drop Firmware onto ${escapeHtml(mcus[0].reference)} (${escapeHtml(mcus[0].value || 'MCU')})</strong>
          <span class="t-dim t-sm">It reloads by itself when the file changes</span>`;
      }
      elDropScrim.classList.remove('hidden');
      return;
    }
  } else if (isLib && state.schematic) {
    const semis = state.schematic.components.filter((c) => /^[QMDJUX]/i.test(c.reference) && !isMcuComponent(c));
    if (semis.length) {
      schCanvas.setFileDropTarget({
        compIds: semis.map((s) => s.id),
        label: 'Import a model library',
      });
    }
    if (card) {
      card.innerHTML = `<strong>Import a model library</strong>
        <span class="t-dim t-sm">You can match its pins to the symbol next</span>`;
    }
    elDropScrim.classList.remove('hidden');
    return;
  } else if (isKicad && card) {
    card.innerHTML = `<strong>Open this project</strong>
      <span class="t-dim t-sm">It updates when you save in KiCad</span>`;
  } else if (card) {
    card.innerHTML = `<strong>Drop a schematic, model library or firmware</strong>
      <span class="t-dim t-sm">Accepts .kicad_sch · .kicad_pro · .lib · .mod · .hex · .elf · .uf2</span>`;
  }
  elDropScrim.classList.remove('hidden');
}

function hideContextualDropOverlay() {
  elDropScrim.classList.add('hidden');
  schCanvas.setFileDropTarget(null);
}

const dragEventHasFiles = (e) => !!(e.dataTransfer && Array.from(e.dataTransfer.types || []).includes('Files'));

listenEvent('tauri://drag-enter', (ev) => {
  const paths = (ev && ev.payload && ev.payload.paths) || [];
  showContextualDropOverlay(paths);
});
listenEvent('tauri://drag-leave', () => hideContextualDropOverlay());
listenEvent('tauri://drag-drop', (ev) => {
  hideContextualDropOverlay();
  const paths = (ev.payload && ev.payload.paths) || [];
  const kicad = paths.find((p) => /\.(kicad_sch|kicad_pro)$/i.test(p));
  const lib = paths.find((p) => /\.(lib|mod|cir|sub|sp)$/i.test(p));
  const hex = paths.find((p) => /\.(hex|ihex|elf|uf2)$/i.test(p));
  if (kicad) { if (start.isOpen) start.run(kicad); else loadLocalProject(kicad); }
  else if (lib) importVendorLibPath(lib);
  else if (hex) {
    const targetMcu = (state.selectedComp && isMcuComponent(state.selectedComp))
      ? state.selectedComp
      : (state.schematic && state.schematic.components.find(isMcuComponent));
    if (targetMcu) loadHexFirmwarePath(targetMcu, hex);
    else setStatus('Open a circuit containing an MCU before dropping firmware');
  }
});
window.addEventListener('dragover', (e) => {
  if (!dragEventHasFiles(e)) return;
  e.preventDefault();
  const names = [...(e.dataTransfer.items || [])].map((it) => it.getAsFile?.()?.name || '').filter(Boolean);
  showContextualDropOverlay(names);
});
window.addEventListener('dragleave', (e) => { if (e.relatedTarget == null) hideContextualDropOverlay(); });
window.addEventListener('drop', (e) => {
  if (!dragEventHasFiles(e)) return;
  e.preventDefault();
  hideContextualDropOverlay();
  const file = e.dataTransfer && e.dataTransfer.files && e.dataTransfer.files[0];
  if (file && file.path && /\.(kicad_sch|kicad_pro)$/i.test(file.path)) {
    loadLocalProject(file.path);
  } else if (file && file.path && /\.(lib|mod|cir|sub|sp)$/i.test(file.path)) {
    importVendorLibPath(file.path);
  } else if (file && file.path && /\.(hex|ihex|elf|uf2)$/i.test(file.path)) {
    const targetMcu = (state.selectedComp && isMcuComponent(state.selectedComp))
      ? state.selectedComp
      : (state.schematic && state.schematic.components.find(isMcuComponent));
    if (targetMcu) loadHexFirmwarePath(targetMcu, file.path);
    else setStatus('Open a circuit containing an MCU before dropping firmware');
  }
});

listenEvent('native-menu-action', (ev) => {
  const id = String(ev.payload || '');
  if (!id) return;
  if (id.startsWith('theme:')) { applyTheme(id.slice(6)); return; }
  if (id.startsWith('scale:')) { applyUiScale(Number(id.slice(6)) || 1); return; }
  if (id.startsWith('demo:')) { loadDemoById(id.slice(5)); return; }
  if (id.startsWith('inst:')) {
    const kind = id.slice(5);
    openInstrument(kind);
    return;
  }
  if (id === 'cmdk') { openCommandPalette(); return; }
  const fn = MENU_ACTIONS[id];
  if (fn) fn();
});

document.querySelectorAll('#view-switch button').forEach((btn) => {
  btn.addEventListener('click', () => setViewMode(btn.dataset.view));
});
document.querySelectorAll('#activity-rail .rail-btn[data-rail]').forEach((btn) => {
  btn.addEventListener('click', () => selectRailPanel(btn.dataset.rail, { toggleIfOpen: true }));
});
document.getElementById('btn-close-left')?.addEventListener('click', () => {
  document.getElementById('dock-left').classList.add('collapsed');
  syncMenuCheckmarks();
});
document.getElementById('btn-close-right')?.addEventListener('click', () => {
  state.inspectorPinned = false;
  selectComponent(null);
});
document.getElementById('btn-pin-right')?.addEventListener('click', () => {
  state.inspectorPinned = !state.inspectorPinned;
  placeInspector();
  syncMenuCheckmarks();
});
document.getElementById('btn-open-kicad')?.addEventListener('click', () => pickAndOpenKicad());
document.getElementById('btn-theme-quick')?.addEventListener('click', () => {
  const next = THEMES[(state.themeIdx + 1) % THEMES.length];
  applyTheme(next);
  setStatus(`Theme: ${next[0].toUpperCase()}${next.slice(1)}`);
});
document.getElementById('btn-settings-quick')?.addEventListener('click', openSettingsModal);
document.getElementById('status-limits').addEventListener('click', () => openLimits());
document.getElementById('status-verdict').addEventListener('click', () => setDockTab('linter'));
document.getElementById('status-models').addEventListener('click', () => selectRailPanel('review'));
document.getElementById('btn-add-instrument')?.addEventListener('click', () => selectRailPanel('instruments'));

document.getElementById('scope-more-btn')?.addEventListener('click', (e) => {
  e.stopPropagation();
  const open = elScopeMoreMenu.classList.toggle('hidden') === false;
  e.currentTarget.classList.toggle('on', open);
  syncMenuCheckmarks();
});
document.querySelectorAll('[data-scope-export]').forEach((b) => {
  b.addEventListener('click', () => {
    closeTopMenus();
    if (b.dataset.scopeExport === 'csv') exportScopeCsv();
    else exportScopePng();
  });
});
document.getElementById('btn-collapse-channels')?.addEventListener('click', () => setChannelsCollapsed(true));
document.getElementById('btn-expand-channels')?.addEventListener('click', () => setChannelsCollapsed(false));
document.getElementById('btn-toggle-channels-menu')?.addEventListener('click', () => {
  closeTopMenus();
  setChannelsCollapsed(!state.channelsCollapsed);
});

document.querySelectorAll('#dock-tabs button[data-dock]').forEach((btn) => {
  btn.addEventListener('click', () => setDockTab(btn.dataset.dock));
});

document.getElementById('btn-clear-spotlight').addEventListener('click', () => {
  schCanvas.clearSpotlight();
  document.getElementById('btn-clear-spotlight').classList.add('hidden');
});
document.getElementById('btn-save-snapshot').addEventListener('click', saveDesignSnapshot);
document.getElementById('calc-kind-select').addEventListener('change', (e) => {
  state.calcKind = e.target.value;
  renderCalculatorUI();
});

elDemoSelect.addEventListener('change', () => {
  const { value } = elDemoSelect;
  if (value.startsWith('path:')) loadLocalProject(value.slice(5));
  else loadDemoById(value);
});
elSimRange.addEventListener('keydown', (e) => {
  if (e.key === 'Enter') { e.preventDefault(); commitRange({ always: true }); }
});
elSimRange.addEventListener('blur', () => { if (!elSimRange.disabled) commitRange(); });
elBtnUic?.addEventListener('click', () => {
  state.uic = !state.uic;
  syncMenuCheckmarks();
  closeTopMenus();
  if (!state.liveMode) runSimulation();
});
elBtnLiveMode.addEventListener('click', async () => {
  elBtnLiveMode.blur();
  if (state.liveState !== 'stopped') {
    await stopActiveSimOrLive();
  } else {
    await startLiveBench(false);
  }
});
elBtnLiveFreeze.addEventListener('click', () => { elBtnLiveFreeze.blur(); toggleLiveFreeze(); });
elBtnRun.addEventListener('click', handleRunBeaconClick);

// Live Trigger / Roll controls inside Channel Strip
document.getElementById('scope-mode-trig')?.addEventListener('click', () => {
  scopeCanvas.setLiveModeKind('trig');
  document.getElementById('scope-mode-trig').classList.add('on');
  document.getElementById('scope-mode-roll').classList.remove('on');
  if (state.liveState === 'running') requestNextLiveChunk();
});
document.getElementById('scope-mode-roll')?.addEventListener('click', () => {
  scopeCanvas.setLiveModeKind('roll');
  document.getElementById('scope-mode-roll').classList.add('on');
  document.getElementById('scope-mode-trig').classList.remove('on');
});
document.getElementById('scope-trig-slope')?.addEventListener('click', (e) => {
  const next = scopeCanvas.triggerSlope === 'rising' ? 'falling' : 'rising';
  scopeCanvas.setTriggerConfig({ slope: next });
  e.currentTarget.textContent = next === 'rising' ? '↗ Rise' : '↘ Fall';
});

document.getElementById('chk-show-unnamed-nets').addEventListener('change', (e) => {
  state.showUnnamedNets = e.target.checked;
  renderProbePanel();
});

function rememberPanelSizes() {
  const px = (name) => parseFloat(document.documentElement.style.getPropertyValue(name)) || undefined;
  remember({
    leftWidth: px('--dock-left-w'), rightWidth: px('--dock-right-w'), scopeHeight: px('--scope-h'),
    splitFraction: state.splitFraction ?? undefined,
  });
}

function restoreLayout() {
  const prefs = loadPrefs(localStorage);
  const root = document.documentElement;
  if (prefs.theme) applyTheme(prefs.theme);
  if (prefs.uiScale) applyUiScale(prefs.uiScale);
  if (prefs.leftWidth) root.style.setProperty('--dock-left-w', `${prefs.leftWidth}px`);
  if (prefs.rightWidth) root.style.setProperty('--dock-right-w', `${prefs.rightWidth}px`);
  if (prefs.scopeHeight) root.style.setProperty('--scope-h', `${prefs.scopeHeight}px`);
  document.body.classList.toggle('reduced-motion', prefs.reducedMotion ?? matchMedia('(prefers-reduced-motion: reduce)').matches);
  document.body.classList.toggle('high-contrast', !!prefs.highContrast);
  schCanvas.setTrackpadPanMode(prefs.trackpadPan ?? true);
  schCanvas.biasMap = !!prefs.voltageColors;
  if (isPopout) return;
  state.splitFraction = prefs.splitFraction ?? null;
  state.inspectorPinned = !!prefs.inspectorPinned;
  if (prefs.inspectorPinned) document.getElementById('dock-right').classList.remove('collapsed');
  if (prefs.channelsCollapsed) setChannelsCollapsed(true);
  if (prefs.leftOpen) selectRailPanel(prefs.activeRail || 'probes');
  else state.activeRail = prefs.activeRail || state.activeRail;
  setViewMode(prefs.viewMode || 'bench');
  layoutRestored = true;
}

function trackDividerDrag(el, onMove) {
  const end = () => {
    el.classList.remove('dragging');
    el.removeEventListener('pointermove', onMove);
    for (const t of ['pointerup', 'pointercancel', 'lostpointercapture']) el.removeEventListener(t, end);
    _cancelPanelDrag = null;
    rememberPanelSizes();
  };
  el.addEventListener('pointermove', onMove);
  for (const t of ['pointerup', 'pointercancel', 'lostpointercapture']) el.addEventListener(t, end);
  _cancelPanelDrag = end;
}

elSplitDiv.addEventListener('dblclick', () => {
  if (state.viewMode === 'split') state.splitFraction = null;
  else document.documentElement.style.removeProperty('--scope-h');
  applySplitFraction();
  rememberPanelSizes();
});
elSplitDiv.addEventListener('pointerdown', (e) => {
  elSplitDiv.classList.add('dragging');
  elSplitDiv.setPointerCapture(e.pointerId);
  const onMove = (ev) => {
    const rect = elCenterCol.getBoundingClientRect();
    if (state.viewMode === 'split') {
      state.splitFraction = Math.max(0.22, Math.min(0.78, (ev.clientX - rect.left) / Math.max(100, rect.width)));
      applySplitFraction();
    } else {
      const scopeH = Math.max(150, Math.min(rect.height - 160, rect.bottom - ev.clientY));
      document.documentElement.style.setProperty('--scope-h', `${Math.round(scopeH)}px`);
    }
  };
  trackDividerDrag(elSplitDiv, onMove);
});

elBtnDiff.addEventListener('click', openDiffGate);
document.getElementById('btn-cmdk').addEventListener('click', openCommandPalette);
document.getElementById('btn-shortcuts').addEventListener('click', openShortcutsModal);
document.getElementById('btn-modal-close').addEventListener('click', () => closeModal());
elModalScrim.addEventListener('click', (e) => { if (e.target === elModalScrim) closeModal(); });

document.querySelectorAll('#analysis-seg button').forEach((btn) => {
  btn.addEventListener('click', () => {
    state.analysis = btn.dataset.analysis;
    document.querySelectorAll('#analysis-seg button').forEach((b) => b.classList.toggle('on', b === btn));
    syncSegmentedThumbs();
    syncRangeInputFromState();
    if (!state.liveMode) runSimulation();
  });
});

document.getElementById('tool-select').addEventListener('click', () => {
  schCanvas.mode = 'select';
  document.getElementById('tool-select').classList.add('on');
  document.getElementById('tool-probe').classList.remove('on');
});
document.getElementById('tool-probe').addEventListener('click', () => {
  schCanvas.mode = 'probe';
  document.getElementById('tool-probe').classList.add('on');
  document.getElementById('tool-select').classList.remove('on');
});
const toggleBias = () => {
  schCanvas.biasMap = !schCanvas.biasMap;
  document.getElementById('tool-bias').classList.toggle('on', schCanvas.biasMap);
  remember({ voltageColors: schCanvas.biasMap });
  syncMenuCheckmarks();
  schCanvas.renderStatic();
  schCanvas.renderOverlay();
};
const toggleFlow = () => {
  schCanvas.signalFlow = !schCanvas.signalFlow;
  document.getElementById('tool-flow').classList.toggle('on', schCanvas.signalFlow);
  syncMenuCheckmarks();
  schCanvas.renderOverlay();
};
document.getElementById('tool-bias').addEventListener('click', toggleBias);
document.getElementById('tool-flow').addEventListener('click', toggleFlow);
document.getElementById('tool-fit-sch').addEventListener('click', () => {
  activeCanvas().fitToView(false);
  scopeCanvas.resetZoomAll();
});
document.getElementById('scope-fit-btn').addEventListener('click', () => {
  scopeCanvas.resetZoomAll();
});
document.getElementById('scope-cursor-btn').addEventListener('click', (e) => {
  scopeCanvas.cursorsEnabled = !scopeCanvas.cursorsEnabled;
  e.currentTarget.classList.toggle('on', scopeCanvas.cursorsEnabled);
  scopeCanvas.renderOverlay();
  scopeCanvas.emitReadout();
});
document.getElementById('scope-pin-base').addEventListener('click', () => {
  closeTopMenus();
  if (scopeCanvas.pinBaseline()) setStatus('Kept these waveforms as the baseline');
});
document.getElementById('scope-wipe-btn').addEventListener('click', () => {
  closeTopMenus();
  scopeCanvas.wipeEnabled = !scopeCanvas.wipeEnabled;
  if (scopeCanvas.wipeEnabled && !scopeCanvas.baselineTraces) scopeCanvas.pinBaseline();
  syncMenuCheckmarks();
  scopeCanvas.renderStatic();
  scopeCanvas.renderOverlay();
});
document.getElementById('scope-pop-zoom').addEventListener('click', () => { closeTopMenus(); scopeCanvas.popZoom(); });
document.getElementById('btn-popout').addEventListener('click', () => {
  closeTopMenus();
  const target = state.dockTab === 'instrument' && state.activeInstrument ? `inst:${state.activeInstrument}` : 'waveforms';
  invoke('open_popout_window', { tab: target }).catch(() => {});
});

function wireSash(sashId, cssVar, side) {
  const sash = document.getElementById(sashId);
  sash.addEventListener('dblclick', () => {
    document.documentElement.style.removeProperty(cssVar);
    rememberPanelSizes();
  });
  sash.addEventListener('pointerdown', (e) => {
    sash.classList.add('dragging');
    sash.setPointerCapture(e.pointerId);
    const onMove = (ev) => {
      const w = side === 'left' ? (ev.clientX - 44) : (window.innerWidth - ev.clientX);
      const clamped = Math.max(200, Math.min(420, w));
      document.documentElement.style.setProperty(cssVar, `${clamped}px`);
    };
    trackDividerDrag(sash, onMove);
  });
}
wireSash('sash-left', '--dock-left-w', 'left');
wireSash('sash-right', '--dock-right-w', 'right');

async function stepHistory(redo) {
  const from = redo ? state.redoStack : state.undoStack;
  const to = redo ? state.undoStack : state.redoStack;
  const entry = from.pop();
  if (!entry) { setStatus(redo ? 'Nothing to redo' : 'Nothing to undo'); return; }
  to.push(entry);
  await (redo ? entry.redo() : entry.undo());
  const value = redo ? entry.next : entry.prev;
  const msg = `${redo ? 'Redid' : 'Undid'} ${entry.name}${value === undefined ? '' : ` → ${value}`}`;
  setStatus(msg);
  showToast(msg, { actionLabel: redo ? 'Undo' : 'Redo', onAction: () => stepHistory(!redo) });
}

/** Esc peels back one layer at a time: drag, menu, dialog, mode, then selection. */
function handleEscape() {
  if (boardView.canvas?.cancelDrag() || schCanvas.cancelDrag() || scopeCanvas.cancelDrag()) return;
  if (_cancelPanelDrag) { _cancelPanelDrag(); return; }
  const isOpen = (el) => el && !el.classList.contains('hidden') && !el.classList.contains('closing');
  if (closePickList()) return;
  if (isOpen(elCtxMenu)) { hideContextMenu(); return; }
  if (!elInlineEditor.classList.contains('hidden')) { closeInlineValueEditor(); return; }
  if (isOpen(elScopeMoreMenu)) { closeTopMenus(); restoreCanvasFocus(); return; }
  if (state.modalKind) { closeModal(); return; }
  if (state.focusLockedComp && elFocusCard.classList.contains('visible')) {
    state.focusLockedComp = null;
    elFocusCard.classList.remove('visible', 'locked');
    return;
  }
  if (schCanvas.mode !== 'select') { document.getElementById('tool-select').click(); return; }
  if (scopeCanvas.wipeEnabled) { document.getElementById('scope-wipe-btn').click(); return; }
  if (schCanvas.spotlightCompId != null) {
    schCanvas.clearSpotlight();
    document.getElementById('btn-clear-spotlight').classList.add('hidden');
    return;
  }
  if (findings.close()) return;
  if (boardView.on && boardView.escape()) return;
  if (schCanvas.selectedNetName) { schCanvas.selectNet(null); return; }
  if (boardView.on && state.selectedNet) { selectComponent(null); return; }
  if (state.selectedComp) { selectComponent(null); return; }
  marks.close();
}

/** Delete removes the focused scope channel, or the probe on the selected net. */
function removeSelectedProbe() {
  const card = document.activeElement?.closest?.('.ch-card');
  const net = schCanvas.selectedNetName;
  if (card?.dataset.isMath === '1') removeMath(card.dataset.chipTrace);
  else if (card) toggleProbe(card.dataset.chipTrace);
  else if (net && state.probedNets.has(net)) toggleProbe(net);
  else return;
  const entry = state.undoStack.at(-1);
  showToast(`Removed ${card?.dataset.displayName || `the probe on ${net}`}`, { actionLabel: 'Undo', onAction: () => undoIfLast(entry) });
}

/** The part the keyboard acts on: none while something else in the window has the focus. */
const keyboardPart = () => (document.activeElement === document.body && state.viewMode !== 'analysis' ? state.selectedComp : null);

/** Select another part from the keyboard. Returns false (leaving the key alone) if no part is selected. */
function moveSelection(pick) {
  const from = keyboardPart();
  if (!from) return false;
  const parts = state.schematic.components.filter((c) => c.bbox_min && c.bbox_max && !c.reference.startsWith('#') && schCanvas._onSheet(c));
  const to = pick(parts, from);
  if (!to) return true;
  schCanvas.clearSpotlight();
  document.getElementById('btn-clear-spotlight').classList.add('hidden');
  selectComponent(to);
  schCanvas.bringIntoView(to);
  setStatus(`${to.reference} · ${state.valueOverrides.get(to.id) ?? to.value}`);
  return true;
}

/** Typing over a selected part starts editing its value. */
function typeValue(e) {
  const comp = keyboardPart();
  if (!comp || isSwitchComponent(comp)) return false;
  const at = partInWindow(comp);
  if (!at) return false;
  openInlineValueEditor(comp, at.left + at.width / 2, at.top + at.height / 2, e.key);
  return true;
}

/** What ⌘C copies when no text is selected: the selected part's value or the net's name. */
function copyable() {
  if (document.getSelection()?.isCollapsed === false || isTextField(document.activeElement) || state.modalKind) return null;
  const comp = state.selectedComp;
  if (comp) return { text: state.valueOverrides.get(comp.id) ?? comp.value, at: partInWindow(comp) };
  return state.selectedNet ? { text: state.selectedNet, at: null } : null;
}
// Edit › Copy in the menu bar arrives as an event instead of a key press.
document.addEventListener('beforecopy', (e) => { if (copyable()) e.preventDefault(); });
document.addEventListener('copy', (e) => {
  const what = copyable();
  if (!what) return;
  e.preventDefault();
  e.clipboardData.setData('text/plain', what.text);
  sayCopied(what.text, what.at);
});

// Clicking a reading copies it.
const READINGS = '.insp-stat .figure, .insp-sec-body .kv-row > strong.mono, .el-kv > b, .inst-facts strong';
document.addEventListener('click', (e) => {
  const el = e.target.closest?.(READINGS);
  const text = el?.textContent.trim();
  if (!text || text === '—' || document.getSelection()?.isCollapsed === false) return;
  copyText(text, el.getBoundingClientRect());
});

const KEY_ACTIONS = {
  escape: handleEscape,
  run: () => handleRunBeaconClick(),
  stop: () => stopActiveSimOrLive(),
  open: () => pickAndOpenKicad(),
  bypass: () => cycleComponentBypass(state.selectedComp),
  snapshot: () => saveDesignSnapshot(),
  undo: () => stepHistory(false),
  redo: () => stepHistory(true),
  palette: () => openCommandPalette(),
  'find-part': () => openCommandPalette({ partsOnly: true }),
  settings: () => openSettingsModal(),
  shortcuts: () => openShortcutsModal(),
  'toggle-left': () => toggleLeftDock(),
  'toggle-right': () => toggleRightDock(),
  'view-bench': () => setViewMode('bench'),
  'view-split': () => setViewMode(state.viewMode === 'split' ? 'bench' : 'split'),
  'view-analysis': () => setViewMode('analysis'),
  'zoom-in': () => activeCanvas().zoomBy(1.25),
  'zoom-out': () => activeCanvas().zoomBy(1 / 1.25),
  'zoom-fit': () => document.getElementById('tool-fit-sch').click(),
  fit: () => document.getElementById('tool-fit-sch').click(),
  'zoom-selection': () => activeCanvas().zoomToSelected(),
  'review-diff': () => openDiffGate(),
  energy: () => toggleEnergyLedger(),
  'sheet-up': () => openSheet(sheetTrail(schCanvas.sheetPath).slice(-2, -1)[0]?.path ?? '/'),
  'toggle-board': () => { if (boardView.available) boardView.show(!boardView.on); else setStatus('This project has no board file yet'); },
  ruler: () => { if (boardView.available) boardView.setRuler(!(boardView.on && boardView.canvas?.ruler.on)); else setStatus('This project has no board file yet'); },
  stackup: () => { if (boardView.available) boardView.showStackup(true); else setStatus('This project has no board file yet'); },
  'layer-up': () => boardView.stepLayer(-1),
  'layer-down': () => boardView.stepLayer(1),
  'show-in-kicad': () => { if (boardView.available) showSelectionInKicad(); else setStatus('This project has no board file yet'); },
  'toggle-bias': () => (boardView.on ? boardView.setMode('volts') : toggleBias()),
  'toggle-flow': () => (boardView.on ? boardView.setMode('amps') : toggleFlow()),
  'probe-mode': () => document.getElementById('tool-probe').click(),
  'toggle-wipe': () => document.getElementById('scope-wipe-btn').click(),
  'pop-zoom': () => scopeCanvas.popZoom(),
  remove: removeSelectedProbe,
  peek: startPeek,
  copy: () => {
    const what = copyable();
    if (!what) return false;
    copyText(what.text, what.at);
  },
  'type-value': typeValue,
  'part-left': () => moveSelection((parts, from) => partToward(parts, from, [-1, 0])),
  'part-right': () => moveSelection((parts, from) => partToward(parts, from, [1, 0])),
  'part-up': () => moveSelection((parts, from) => partToward(parts, from, [0, -1])),
  'part-down': () => moveSelection((parts, from) => partToward(parts, from, [0, 1])),
  'next-part': () => moveSelection((parts, from) => partAfter(parts, from)),
  'previous-part': () => moveSelection((parts, from) => partAfter(parts, from, -1)),
};

// What a text field held when it was focused, so Esc can put it back.
const _valueOnFocus = new WeakMap();
const isTextField = (el) => el?.matches?.('textarea, select, input');
document.addEventListener('focusin', (e) => {
  if (!isTextField(e.target)) return;
  _valueOnFocus.set(e.target, e.target.value);
  // Values and net names are not prose: the system must not suggest, correct or check them.
  for (const [name, value] of [['autocomplete', 'off'], ['autocorrect', 'off'], ['autocapitalize', 'off'], ['spellcheck', 'false']]) e.target.setAttribute(name, value);
});

window.addEventListener('keydown', (e) => {
  const inInput = isTextField(e.target);
  if (e.key === 'Escape' && inInput && !state.modalKind) {
    if (e.target.matches('input:not([type="checkbox"]), textarea')) e.target.value = _valueOnFocus.get(e.target) ?? e.target.value;
    e.target.blur();
    return;
  }
  const action = shortcutFor(e, {
    inInput,
    modalOpen: !!state.modalKind,
    onControl: !!e.target.matches?.('button:focus-visible'),
  });
  if (!action || e.defaultPrevented) return;
  if (action === 'space') {
    e.preventDefault();
    // Over the schematic, holding Space pans and a tap plays. Elsewhere it plays right away.
    if (e.repeat) return;
    if (activeCanvas()._pointerScreen) activeCanvas().setSpaceHeld(true);
    else togglePlayback();
    return;
  }
  if (KEY_ACTIONS[action](e) !== false) e.preventDefault(); // false: not for this action after all
});
window.addEventListener('keyup', (e) => {
  if (e.key === '\\' || e.code === 'Backslash') endPeek();
  if (e.code !== 'Space' || !activeCanvas().spaceHeld) return;
  activeCanvas().setSpaceHeld(false);
  if (!activeCanvas()._spaceUsed) togglePlayback();
});

// Live Modifier-Key Tracking (Alt = Current Clamp badge, Shift+Alt = Power Clamp badge)
window.addEventListener('keydown', (e) => {
  if (e.key === 'Alt' || e.key === 'Shift') schCanvas.setModifierKeys({ alt: e.altKey, shift: e.shiftKey });
});
window.addEventListener('keyup', (e) => {
  if (e.key === 'Alt' || e.key === 'Shift') schCanvas.setModifierKeys({ alt: e.altKey, shift: e.shiftKey });
});
window.addEventListener('blur', () => {
  schCanvas.setModifierKeys({ alt: false, shift: false });
  schCanvas.setSpaceHeld(false);
  endPeek();
});

// Arrow-Key Keyboard Navigation across Activity Rail, Channel Strip, Instrument Grid & Context Menus
document.addEventListener('keydown', (e) => {
  if (!['ArrowUp', 'ArrowDown', 'ArrowLeft', 'ArrowRight'].includes(e.key)) return;
  const active = document.activeElement;
  if (!active || active.tagName === 'INPUT' || active.tagName === 'TEXTAREA' || active.tagName === 'SELECT') return;

  const navContainer = active.closest('#activity-rail, #scope-legend, #inst-launcher-grid, #ctx-menu');
  if (!navContainer) return;

  const sel = navContainer.id === 'activity-rail' ? '.rail-btn'
    : navContainer.id === 'scope-legend' ? '.ch-card'
    : navContainer.id === 'inst-launcher-grid' ? '.inst-tile'
    : '.ctx-item';
  const items = [...navContainer.querySelectorAll(sel)].filter((el) => el.offsetParent !== null);
  const idx = items.indexOf(active);
  if (idx < 0 || items.length < 2) return;

  e.preventDefault();
  
  let delta = 0;
  if (e.key === 'ArrowDown') delta = 1;
  else if (e.key === 'ArrowUp') delta = -1;
  else if (e.key === 'ArrowRight') delta = 1;
  else if (e.key === 'ArrowLeft') delta = -1;
  const next = items[(idx + delta + items.length) % items.length];
  if (next) next.focus();
});

// Sums work in every other number box too: they are replaced by the result before the box is read.
const SUM_BOXES = '#dock-body-instrument input.eng-input, .funcgen-field input:not(#fg-pwl)';
for (const type of ['change', 'keydown']) {
  document.addEventListener(type, (e) => {
    if ((type === 'keydown' && e.key !== 'Enter') || !e.target.matches?.(SUM_BOXES)) return;
    const result = workOut(e.target.value, _valueOnFocus.get(e.target));
    if (result != null) { e.target.value = result; _valueOnFocus.set(e.target, result); }
  }, true);
}

// Mouse-wheel 1-2-5 nudging on any focused numeric instrument input (`f0`, `f1`, `stop`, `tol`, `Vmax`, etc.)
document.getElementById('dock-body-instrument')?.addEventListener('wheel', (e) => {
  const inp = e.target;
  if (!inp || inp.tagName !== 'INPUT' || document.activeElement !== inp || !inp.classList.contains('eng-input')) return;
  const cur = parseEngNumber(inp.value, NaN);
  if (!Number.isFinite(cur) || cur <= 0) return;
  e.preventDefault();
  const dir = e.deltaY < 0 ? 1 : -1;
  const nextNum = nudge125Value(cur, dir, { shift: e.shiftKey, alt: e.altKey });
  inp.value = formatSpiceSafeVal(nextNum);
  inp.classList.remove('val-flash');
  void inp.offsetWidth;
  inp.classList.add('val-flash');
}, { passive: false });

window.addEventListener('resize', () => {
  schCanvas.resize({ recenter: true });
  syncSegmentedThumbs();
});

(async function boot() {
  restoreLayout(); // before anything loads, so the first fit uses the final layout
  try {
    const [env, demos] = await Promise.all([
      invoke('get_environment').catch(() => ({})),
      invoke('list_demos').catch(() => []),
    ]);
    state.demos = demos;
    const rawVer = env.engine_version || (env.libngspice_path ? 'ngspice' : 'no simulator');
    state.hasSimulator = !!(env.engine_version || env.libngspice_path);
    document.getElementById('status-engine').textContent = rawVer.replace(/^\*+\s*/, '').trim();
  } catch (_) {}

  const popout = new URLSearchParams(window.location.search).get('popout');
  if (popout) {
    const existing = await invoke('get_current_project').catch(() => null);
    if (existing) {
      state.demoId = state.demos.find((d) => d.name === existing.title)?.id ?? null;
      applyLoadedProject(existing);
      await Promise.all([limitsPanel.load(), loadChipLoads()]);
      if (popout.startsWith('inst:')) {
        openInstrument(popout.slice(5));
      } else {
        setViewMode('analysis');
        setDockTab('scope');
      }
      await runSimulation();
      return;
    }
  }

  setDockTab('scope');
  renderInstrumentLauncher();
  syncMenuCheckmarks();
  scheduleSyncSegmentedThumbs();
  // A board opened from Finder, KiCad or a terminal comes before the last one.
  const openAsked = async () => {
    const path = await invoke('take_asked_file').catch(() => null);
    // Asked for from KiCad while it is open here: go on with it, edits and all.
    const base = (p) => p?.replace(/\.kicad_\w+$/, '');
    if (path && base(path) === base(state.projectPath)) { kicadLink.look(); return true; }
    return !!path && loadLocalProject(path);
  };
  if (!isPopout) listenEvent('open-file', openAsked);
  if (await openAsked()) return;
  const session = loadSession(localStorage);
  const { last } = session;
  const isFirst = !isPopout && isFirstLaunch(localStorage, session);
  if (last?.path && await loadLocalProject(last.path)) return;
  const firstDemo = state.demos.find((d) => d.id === last?.demo)?.id || state.demos[0]?.id || 'rc-mosfet';
  await loadDemoById(firstDemo);
  if (isFirst) start.open();
})();
