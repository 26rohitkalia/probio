/**
 * The board in place of the schematic: the switch between the two, what colours the copper, and the
 * widths of tracks. Selecting something in one is selecting it in the other.
 */

import { BoardCanvas, readFlow, valueAt } from './board_canvas.js';
import { escapeHtml, parseEngNumber } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';
import { layerUses, stackupHtml } from './stackup.js';

const MODES = {
  copper: { title: '' },
  volts: { title: 'Voltage lost', unit: 'V', none: 'No supply current is known.' },
  amps: { title: 'Current per mm of width', unit: 'A', none: 'No supply current is known.' },
  heat: { title: 'Warmer than the air', note: 'Estimate, in still air', none: 'No known heat source on this board.' },
};
const SEEN_VOLTS = 1e-5;

const mm = (v) => `${+v.toFixed(3)} mm`;
const warmth = (c) => `${c < 10 ? c.toFixed(1) : Math.round(c)} °C`;

/** `0.6`, `0.6 mm` and `24 mil` in millimetres. NaN if it is not a width. */
export function parseWidth(text) {
  const [, number, unit] = /^\s*([\d.,]+)\s*(mm|mil|thou)?\s*$/i.exec(text) || [];
  const v = parseEngNumber((number || '').replace(',', '.'), NaN) * (unit && unit.toLowerCase() !== 'mm' ? 0.0254 : 1);
  return v >= 0.05 && v <= 50 ? +v.toFixed(4) : NaN;
}

/** The edits with one more. An edit takes tracks away from those before it; `width` null only does that. */
export function withEdit(edits, sources, width) {
  const rest = edits
    .map((e) => ({ ...e, sources: e.sources.filter((s) => !sources.includes(s)) }))
    .filter((e) => e.sources.length);
  return width == null ? rest : [...rest, { sources, width }];
}

export const widthsOf = (edits) => new Map(edits.flatMap((e) => e.sources.map((s) => [s, e.width])));

/**
 * `hooks`: `selectPart(reference)`, `selectNet(name)`, `clear()`, `changed()` after an edit, `record(entry)`,
 * `loaded(there)` once it is known whether there is a board, `say(text)`, `warn(text)`, `shown(on)`, `redraw()` for the inspector.
 */
export function createBoardView(invoke, hooks) {
  const $ = (id) => document.getElementById(id);
  let canvas = null;
  let board = null;
  let flow = null;
  let stale = true;       // the flow of the last run has not been fetched
  let on = false;
  let edits = [];
  let token = 0;
  let loops = null;       // { title, options: [{ label, map, outline, layer, at }], chosen }
  let stack = null;       // what each layer is used for, while the stackup is shown
  let track = null;       // { index, advice } of the selected track

  const netNamed = (name) => (name ? board?.schematic_nets.indexOf(name) ?? -1 : -1);
  const nameOf = (net) => (net == null ? null : board.schematic_nets[net] ?? board.nets[net]);

  function describe(h) {
    if (h.net == null) {
      const heat = flow?.heat?.parts.get(h.part);
      return [h.part, ...(heat ? [`${formatEngUnit(heat.watts, 'W')} of heat${heat.warming > 0.05 ? ` · +${warmth(heat.warming)}` : ''}`] : [])];
    }
    const lines = [h.part ? `${h.part} pin ${h.pin} · ${nameOf(h.net)}` : nameOf(h.net) || 'No net'];
    const say = (volts, current) => [
      ...(Number.isFinite(volts) && Math.abs(volts) > SEEN_VOLTS ? [`${formatEngUnit(Math.abs(volts), 'V')} lost`] : []), ...(current ? [current] : []),
    ].join(' · ');
    const f = h.track != null && flow?.tracks.get(h.track);
    if (h.track != null) {
      const t = board.tracks[h.track];
      lines.push(`${mm(canvas.widthOf(t))} on ${board.layers[t.layer]}`);
      if (f) lines.push(say((f.from + f.to) / 2, `${formatEngUnit(f.rms, 'A')} · +${warmth(f.warming)}`));
    } else {
      const z = flow?.zones.find((one) => one.net === h.net && one.layer === canvas.layer && valueAt(one.volts, h.at) === valueAt(one.volts, h.at));
      if (z) lines.push(say(valueAt(z.volts, h.at), `${formatEngUnit(valueAt(z.amps, h.at), 'A')}/mm`));
    }
    return lines.filter(Boolean);
  }

  function pick(h) {
    if (!h) { hooks.clear(); return; }
    if (h.part) { hooks.selectPart(h.part); return; }
    if (h.track != null) { selectTrack(h.track); return; }
    const name = board.schematic_nets[h.net];
    if (name) hooks.selectNet(name);
    else { hooks.clear(); canvas.select({ net: h.net }); hooks.say(`${board.nets[h.net]} · not on the schematic`); }
  }

  async function selectTrack(index) {
    const t = board.tracks[index];
    track = { index, advice: null };
    canvas.select({ net: t.net, tracks: [index] });
    const name = board.schematic_nets[t.net];
    if (name) hooks.selectNet(name);
    else { hooks.clear(); hooks.say(`${board.nets[t.net]} · not on the schematic`); return; }
    await advise(index, t);
  }

  async function advise(index, t) {
    const advice = await invoke('get_track_advice', { track: index, amps: flow?.tracks.get(index)?.rms ?? null }).catch(() => null);
    if (track?.index !== index || !advice) return;
    track.advice = advice;
    canvas.select({ net: t.net, tracks: advice.tracks });
    hooks.redraw();
  }

  /** Follow what was selected elsewhere. */
  function select({ part = null, net = null }) {
    if (!canvas || !board) return;
    const n = netNamed(net);
    const keep = track && n >= 0 && board.tracks[track.index].net === n;
    if (!keep) track = null;
    const place = part && canvas.partNamed(part);
    if (place && on && place.back !== (canvas.layer > 0 && canvas.layer === board.layers.length - 1)) setLayer(place.back ? board.layers.length - 1 : 0);
    canvas.select({ part: place ? part : null, net: n >= 0 ? n : null, tracks: keep ? track.advice?.tracks ?? [track.index] : null });
  }

  // -------------------------------------------------------------------------
  // Reading the board and the run
  // -------------------------------------------------------------------------

  async function load() {
    const mine = ++token;
    const next = await invoke('get_board').catch(() => null);
    if (mine !== token) return;
    const changed = board && next && board.hash !== next.hash;
    if (!next || changed) { closeLoops(); stack = null; }
    board = next;
    flow = null;
    stale = true;
    track = null;
    if (changed && edits.length) {
      edits = [];
      hooks.warn('The board changed in KiCad. Unsaved track widths were discarded');
      hooks.edited();
    }
    $('view-board').classList.toggle('hidden', !board);
    $('view-sep').classList.toggle('hidden', !board);
    $('view-schematic').classList.toggle('hidden', !board);
    if (!board && on) show(false);
    hooks.loaded(!!board);
    if (canvas) { canvas.widths = widthsOf(edits); canvas.setBoard(board); syncLayer(); }
    if (on) await fetchFlow();
  }

  async function fetchFlow() {
    if (!stale || !board) return;
    stale = false;
    const mine = token;
    const reply = await invoke('get_board_flow').catch(() => null);
    if (mine !== token || !canvas) return;
    flow = reply && readFlow(reply);
    if (flow && !flow.hash) flow = null; // nothing was run yet
    if (flow && flow.hash !== board.hash) { flow = null; await load(); return; }
    canvas.setFlow(flow);
    paintScale();
    if (track) advise(track.index, board.tracks[track.index]);
  }

  /** A run is done. `hash` says which board it was judged with, null if there is none. */
  async function onRun(hash) {
    if ((hash ?? null) !== (board?.hash ?? null)) { await load(); return; }
    stale = true;
    if (on) await fetchFlow();
  }

  function forget() {
    token += 1;
    closeLoops();
    stack = null;
    setRuler(false);
    edits = [];
    board = null;
    flow = null;
    track = null;
    if (on) show(false);
    canvas?.setBoard(null);
    for (const id of ['view-board', 'view-schematic', 'view-sep']) $(id).classList.add('hidden');
  }

  // -------------------------------------------------------------------------
  // Showing it
  // -------------------------------------------------------------------------

  function show(next) {
    if (next === on || (next && !board)) return;
    on = next;
    $('pane-schematic').classList.toggle('shows-board', on);
    $('view-board').classList.toggle('on', on);
    $('view-schematic').classList.toggle('on', !on);
    if (on && !canvas) {
      canvas = new BoardCanvas($('board-canvas-wrap'), $('board-static'), $('board-overlay'), { describe, onPick: pick, onDrawn: () => hooks.drawn?.() });
      canvas.widths = widthsOf(edits);
      canvas.setBoard(board);
      syncLayer();
    }
    hooks.shown(on);
    if (on) { canvas.resize(); fetchFlow(); }
    paintScale();
  }

  function setMode(mode) {
    if (mode !== 'copper') closeLoops();
    canvas.setMode(mode);
    for (const b of document.querySelectorAll('[data-board-mode]')) b.classList.toggle('on', b.dataset.boardMode === mode);
    paintScale();
  }

  function setLayer(layer) { canvas.setLayer(layer); syncLayer(); if (stack) paintScale(); }

  /** Look at the next layer up or down. */
  function stepLayer(by) {
    if (!on) return;
    setLayer(Math.max(0, Math.min(board.layers.length - 1, canvas.layer + by)));
    hooks.say(board.layers[canvas.layer]);
  }

  function showStackup(next = !stack) {
    if (next && !on) show(true);
    if (!on) return;
    if (next) closeLoops();
    const [x0, y0, x1, y1] = canvas.bounds;
    stack = next ? layerUses(board, (x1 - x0) * (y1 - y0)) : null;
    paintScale();
  }

  function setRuler(next) {
    if (next && !on) show(true);
    if (!canvas) return;
    canvas.setRuler(next);
    $('board-ruler').classList.toggle('on', next);
    $('board-ruler').setAttribute('aria-pressed', String(next));
  }

  /** Close what Esc closes first: the measurement, the ruler, the stackup, the loops. False if nothing was open. */
  function escape() {
    if (canvas?.ruler.on) { if (canvas.ruler.clear()) canvas.renderOverlay(); else setRuler(false); return true; }
    if (stack) { showStackup(false); return true; }
    return closeLoops();
  }

  function syncLayer() {
    if (!board) return;
    $('board-layer').querySelector('span').textContent = board.layers[canvas.layer];
  }

  function paintScale() {
    const el = $('board-scale');
    el.classList.toggle('loop-card', on && !!(loops || stack));
    $('board-layer').classList.toggle('on', on && !!stack);
    if (on && stack) { paintStackup(el); return; }
    if (on && loops) { paintLoops(el); return; }
    const mode = MODES[canvas?.mode ?? 'copper'];
    el.classList.toggle('hidden', !on || !mode.title);
    if (!on || !mode.title) return;
    if (!canvas.max) {
      el.innerHTML = `<strong>${mode.title}</strong><span>${flow ? `${mode.none} Select a chip and enter what it draws.` : 'Run the simulation to see it.'}</span>`;
      return;
    }
    const top = canvas.mode === 'heat' ? `+${warmth(canvas.max)}` : formatEngUnit(canvas.max, mode.unit);
    el.innerHTML = `<strong>${mode.title}</strong><div class="board-ramp"></div><div class="row-apart mono"><span>0</span><span>${escapeHtml(top)}</span></div>${mode.note ? `<span>${mode.note}</span>` : ''}`;
  }

  /** Show the current of a switching loop, with a choice between the board as it is and changes to it. */
  function showLoops(next, chosen = 0) {
    show(true);
    if (!on) return;
    stack = null;
    loops = { ...next, chosen };
    hooks.clear();
    if (canvas.mode !== 'copper') setMode('copper');
    chooseLoop(chosen);
    canvas.showPlace(loops.options[chosen].at, loops.span);
  }

  function chooseLoop(i) {
    const o = loops.options[i];
    loops.chosen = i;
    canvas.setLoop(o);
    if (!canvas.loop.grids.has(canvas.layer) || (o.outline && o.layer !== canvas.layer)) setLayer(o.layer);
    paintScale();
  }

  function closeLoops() {
    if (!loops) return false;
    loops = null;
    canvas?.setLoop(null);
    paintScale();
    return true;
  }

  function paintStackup(el) {
    const focused = el.contains(document.activeElement);
    el.classList.remove('hidden');
    el.innerHTML = stackupHtml(board, stack, canvas.layer);
    el.querySelector('[data-close]').addEventListener('click', () => showStackup(false));
    el.querySelectorAll('[data-layer]').forEach((b) => b.addEventListener('click', () => setLayer(Number(b.dataset.layer))));
    if (focused) el.querySelector('.stack-layer.on').focus();
  }

  function paintLoops(el) {
    el.classList.remove('hidden');
    el.innerHTML = `<div class="row-apart"><strong>${escapeHtml(loops.title)}</strong><button type="button" class="icon-btn" data-close title="Close (Esc)" aria-label="Close">×</button></div>
      ${loops.options.map((o, i) => `<button type="button" class="loop-option${i === loops.chosen ? ' on' : ''}" aria-pressed="${i === loops.chosen}" data-loop="${i}"><span>${escapeHtml(o.label)}</span><span class="mono">${escapeHtml(o.value)}</span></button>`).join('')}
      <div class="board-ramp"></div><div class="row-apart"><span>${escapeHtml(loops.ends?.[0] ?? 'Little current')}</span><span>${escapeHtml(loops.ends?.[1] ?? 'Most')}</span></div>
      <span>${loops.chosen ? 'Dashed: proposed change, not written to KiCad.' : loops.note ?? 'Path of the switching current.'}</span>`;
    el.querySelector('[data-close]').addEventListener('click', closeLoops);
    el.querySelectorAll('[data-loop]').forEach((b) => b.addEventListener('click', () => { chooseLoop(Number(b.dataset.loop)); $('board-scale').querySelector('.loop-option.on').focus(); }));
  }

  /** Go to a place that a finding is about. */
  function showPlace(place, layer = null, span = undefined) {
    show(true);
    if (!on) return false;
    if (layer != null) setLayer(layer);
    canvas.showPlace(place, span);
    canvas.mark = place;
    return true;
  }

  /** The shortest way over the surface between two nets. */
  function showWay(points) {
    const [xs, ys] = [0, 1].map((k) => points.map((p) => p.at[k]));
    const middle = [xs, ys].map((v) => (Math.min(...v) + Math.max(...v)) / 2);
    const span = Math.max(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys));
    if (showPlace(middle, points[0].back ? board.layers.length - 1 : 0, Math.max(10, span * 2.5))) { canvas.mark = null; canvas.way = points; }
  }

  // -------------------------------------------------------------------------
  // Track widths
  // -------------------------------------------------------------------------

  async function apply(next) {
    const before = edits;
    edits = next;
    canvas?.setWidths(widthsOf(edits));
    try {
      await invoke('set_track_widths', { hash: board.hash, widths: Object.fromEntries(widthsOf(edits)) });
    } catch (err) {
      edits = before;
      canvas?.setWidths(widthsOf(edits));
      hooks.warn(String(err));
      return;
    }
    hooks.edited();
    hooks.redraw();
    await hooks.run();
  }

  async function setWidth(width) {
    const { advice, index } = track;
    const was = canvas.widthOf(board.tracks[index]);
    if (width === was) return;
    const own = advice.tracks.every((i) => board.tracks[i].width === width);
    const [before, after] = [edits, withEdit(edits, advice.sources, own ? null : width)];
    hooks.record({ name: `the width of ${nameOf(board.tracks[index].net)}`, prev: mm(was), next: mm(width), undo: () => apply(before), redo: () => apply(after) });
    if (advice.room_mm != null && width > advice.room_mm + 1e-6) hooks.warn(`At ${mm(width)} it violates the clearance of ${mm(advice.clearance_mm)} to ${advice.beside}`);
    await apply(after);
  }

  /** Make tracks another width because a tool says so. */
  async function tryWidth(sources, width, net) {
    if (!board) return;
    const now = widthsOf(edits);
    const was = [...new Set(board.tracks.filter((t) => sources.includes(t.source)).map((t) => now.get(t.source) ?? t.width))];
    const [before, after] = [edits, withEdit(edits, sources, width)];
    hooks.record({ name: `the width of ${net}`, prev: was.length === 1 ? mm(was[0]) : 'as they were', next: mm(width), undo: () => apply(before), redo: () => apply(after) });
    await apply(after);
  }

  /** The widths being tried, one entry per choice, for a list of all edits. */
  function listEdits() {
    return edits.map((e) => {
      const of = board.tracks.filter((t) => e.sources.includes(t.source));
      const was = [...new Set(of.map((t) => t.width))];
      const net = of.length ? nameOf(of[0].net) : '';
      return {
        name: `Width of ${net}`, was: was.length === 1 ? mm(was[0]) : 'Mixed', will: mm(e.width),
        remove: () => {
          const [before, after] = [edits, withEdit(edits, e.sources, null)];
          hooks.record({ name: `the width of ${net}`, prev: mm(e.width), next: 'as it was', undo: () => apply(before), redo: () => apply(after) });
          return apply(after);
        },
      };
    });
  }

  /** The selected track, for the top of its net in the inspector. */
  function trackHtml() {
    if (!on || !track) return '';
    const t = board.tracks[track.index];
    const { advice } = track;
    const width = canvas.widthOf(t);
    const f = flow?.tracks.get(track.index);
    const lost = f && advice ? advice.tracks.reduce((sum, i) => { const o = flow.tracks.get(i); return sum + (o ? Math.abs(o.from - o.to) : 0); }, 0) : null;
    const row = (name, value) => `<div class="kv-row"><span class="t-dim">${name}</span><strong class="mono">${escapeHtml(value)}</strong></div>`;
    const tight = advice?.room_mm != null && width > advice.room_mm + 1e-6;
    const enough = advice?.enough_mm;
    const wider = f && f.warming > (advice?.comfortable_c ?? 10) && enough > width;
    const fits = advice?.room_mm == null || enough <= advice.room_mm + 1e-6;
    const tip = !advice ? '' : !f ? '<div class="t-xs t-dim">Its current is not known. Only supplies and ground are worked out.</div>'
      : wider ? `<button class="btn-flat" id="track-enough">Try ${mm(enough)} to stay within ${advice.comfortable_c}\u00a0°C</button>${
        fits ? '' : `<div class="t-xs t-warn">Only ${mm(advice.room_mm)} fits. Use a zone, or a second layer.</div>`}` : '';
    return `<section class="insp-sec open" data-sec="track">
      <button class="insp-sec-head" type="button"><span>Track</span><span class="insp-aside">${escapeHtml(board.layers[t.layer])}${advice ? ` · ${advice.length_mm.toFixed(1)} mm` : ''}</span></button>
      <div class="insp-sec-body">
        ${f ? row('Current (RMS)', formatEngUnit(f.rms, 'A')) + row('Warms up by', warmth(f.warming)) + (lost != null ? row('Voltage lost in it', formatEngUnit(lost, 'V')) : '') : ''}
        <label class="load-row"><span>Width${width !== t.width ? ` <span class="unsynced-dot" title="In KiCad: ${mm(t.width)}. ⌥↵ writes the new width"></span>` : ''}</span>
          <input class="eng-input" id="track-width" spellcheck="false" value="${mm(width)}" ${advice ? '' : 'disabled'} /></label>
        ${tip}
        ${advice?.room_mm != null ? `<div class="t-xs ${tight ? 't-warn' : 't-dim'}">${tight ? `Too wide: ` : ''}Up to ${mm(advice.room_mm)} fits. ${escapeHtml(advice.beside.replace(/^./, (c) => c.toUpperCase()))} is next to it.</div>` : ''}
      </div>
    </section>`;
  }

  function wireTrack(root) {
    const field = root.querySelector('#track-width');
    field?.addEventListener('change', () => {
      const width = parseWidth(field.value);
      if (Number.isNaN(width)) { hooks.say('Enter a width such as 0.6 mm or 24 mil'); hooks.redraw(); } else setWidth(width);
    });
    field?.addEventListener('keydown', (e) => { if (e.key === 'Enter') field.blur(); });
    root.querySelector('#track-enough')?.addEventListener('click', () => setWidth(track.advice.enough_mm));
  }

  $('view-schematic').addEventListener('click', () => show(false));
  $('view-board').addEventListener('click', () => show(true));
  for (const b of document.querySelectorAll('[data-board-mode]')) b.addEventListener('click', () => setMode(b.dataset.boardMode));
  $('board-fit').addEventListener('click', () => canvas.fitToView());
  $('board-layer').addEventListener('click', () => showStackup());
  $('board-ruler').addEventListener('click', () => setRuler(!canvas.ruler.on));

  return {
    load, onRun, forget, show, select, showPlace, showWay, showLoops, closeLoops, showStackup, setRuler, stepLayer, escape, setMode, tryWidth, trackHtml, wireTrack,
    get on() { return on; },
    get canvas() { return canvas; },
    get available() { return !!board; },
    get hash() { return board?.hash ?? ''; },
    /** The board has changes that are not saved in KiCad yet. */
    markUnsaved(unsaved) {
      $('view-board').classList.toggle('unsaved', unsaved);
      $('view-board').title = unsaved ? 'Show the unsaved board open in KiCad (G)' : 'Show the board (G)';
    },
    get edits() { return edits; },
    listEdits,
    get track() { return track; },
    /** For remembering between launches. */
    get saved() { return edits.length ? { hash: board.hash, edits } : undefined; },
    /** Widths from an earlier launch, if the board is still the one they were chosen on. */
    async restore(saved) {
      if (!saved || saved.hash !== board?.hash) return false;
      edits = saved.edits;
      await invoke('set_track_widths', { hash: board.hash, widths: Object.fromEntries(widthsOf(edits)) }).catch(() => { edits = []; });
      hooks.edited();
      return edits.length > 0;
    },
    /** They are in the file now. */
    written() { edits = []; },
  };
}
