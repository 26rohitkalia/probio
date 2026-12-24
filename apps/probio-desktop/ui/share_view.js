/** The page inside a shared result (`share.html`): the app's own views, showing one finished run. */

import { bringUpSteps, marksOf, showBringUp } from './bring_up.js';
import { boardVerdict, describeChanges, renderChecks } from './checks.js';
import { badge, chips, escapeHtml, UNIT_SYMBOL } from './instrument_kit.js';
import { describe, show, statusOf, tally } from './limits.js';
import { powerTreeHtml } from './power_tree.js';
import { SchematicCanvas } from './schematic_canvas.js';
import { activeTracePalette, formatEngUnit, ScopeCanvas } from './scope_canvas.js';

const $ = (id) => document.getElementById(id);
const data = JSON.parse($('data').textContent);
const { schematic, plot, checks } = data;
const same = (a, b) => String(a).toLowerCase() === String(b).toLowerCase();
const traceOf = (net) => plot?.traces.find((t) => same(t.name, net));
const partOf = (name) => schematic.components.find((c) => c.reference === name) ?? schematic.components.find((c) => c.part === name);

let shown = (data.probes || []).filter(traceOf);
if (!shown.length && plot) {
  // Nobody chose any: named signals that move say most, and if nothing moves, the supplies.
  const supplies = new Set((checks.power || []).map((p) => p.net));
  const interest = (t) => {
    const vpp = Math.max(...t.y) - Math.min(...t.y);
    if (vpp > 0.02) return (/(^|_)net[-_]|^n\$?\d/i.test(t.name) ? 0 : 1e6) + Math.min(1e5, vpp);
    return supplies.has(t.name) ? 0.01 : 0;
  };
  shown = plot.traces.filter((t) => t.unit === 'V').map((t) => [interest(t), t.name]).sort((a, b) => b[0] - a[0]).slice(0, 2).map(([, name]) => name);
}

const [sheetBase, sheetTop] = $('sheet').querySelectorAll('canvas');
const sheet = new SchematicCanvas($('sheet'), sheetBase, sheetTop, {
  onSelectComponent: (comp) => { sheet.setExternalHighlight(null); sheet.clearSpotlight(); sheet.setSelectedComponentId(comp?.id ?? null); say(comp ? aboutPart(comp) : null); },
  onHoverComponent: () => {},
  onDoubleClickComponent: () => {},
  onToggleProbe: (net) => toggle(net),
  onSelectNet: (net) => { if (net) { say(aboutNet(net)); if (!shown.some((n) => same(n, net))) toggle(net); } },
  onOpenSheet: (path) => openSheet(path),
});
const [scopeBase, scopeTop] = $('scope').querySelectorAll('canvas');
const never = () => Promise.reject(new Error('A shared result holds all it has'));
const scope = new ScopeCanvas($('scope'), scopeBase, scopeTop, { fetchVerticesBin: never, fetchRawWindow: never, onScopeReadout: () => {} });

const say = (text) => { $('about').textContent = text ?? 'Click a net to add its waveform, a part to see what it is. Drag to move, scroll to zoom.'; };
const moment = () => Number($('at').value);
const sample = (t) => t.y[Math.min(t.y.length - 1, Math.round(moment() * (t.y.length - 1)))];

function aboutPart(c) {
  const more = ['Footprint', 'MPN', 'Tolerance'].map((k) => c.properties?.[k]).filter((v) => typeof v === 'string' && v && v !== '~');
  return [`${c.reference}, ${c.value}`, ...more].join(' · ');
}

function aboutNet(net) {
  const t = traceOf(net);
  if (!t) return net;
  const text = (v) => formatEngUnit(v, t.unit, 4);
  const [low, high] = [Math.min(...t.y), Math.max(...t.y)];
  return `${net} · ${low === high ? text(low) : `${text(low)} to ${text(high)}`}`;
}

/** Same order, same colours in the scope and on the schematic. */
function paintColors() {
  const colors = activeTracePalette();
  scope.netColors = new Map(shown.map((n, i) => [n, colors[i % colors.length]]));
  sheet.traceColors = new Map(scope.netColors);
  sheet.probedNets = new Set(shown);
  $('signals').innerHTML = chips(shown);
  $('signals').querySelectorAll('.inst-chip').forEach((el, i) => { el.title = 'Click to take it away'; el.style.cursor = 'pointer'; el.addEventListener('click', () => toggle(shown[i])); });
}

/** Highest, lowest and RMS, as the app has them. The samples kept are not evenly spaced. */
function measure(y) {
  const [min, max] = [Math.min(...y), Math.max(...y)];
  let [sum, squares, span] = [0, 0, 0];
  for (let i = 1; i < y.length; i++) {
    const dx = plot.x[i] - plot.x[i - 1];
    const mid = (y[i] + y[i - 1]) / 2;
    sum += mid * dx; squares += mid * mid * dx; span += dx;
  }
  return { min, max, vpp: max - min, mean: span ? sum / span : min, rms: span ? Math.sqrt(squares / span) : Math.abs(min) };
}

const summary = plot && {
  is_complex: plot.is_complex,
  x_unit: plot.x_unit,
  x_min: plot.x[0],
  x_max: plot.x.at(-1),
  traces: plot.traces.map((t) => {
    const text = (v) => formatEngUnit(v, t.unit, 4);
    const m = measure(t.y);
    return { name: t.name, unit_symbol: t.unit, is_complex: plot.is_complex, point_count: t.y.length, measurements: m, min_formatted: text(m.min), max_formatted: text(m.max), rms_formatted: text(m.rms), vpp_formatted: text(m.vpp) };
  }),
};
const rawPlot = plot && { is_complex: plot.is_complex, x: plot.x, traces: Object.fromEntries(plot.traces.map((t) => [t.name, t.y])) };

async function paintScope() {
  paintColors();
  if (summary) await scope.setSummary(summary, shown, { rawPlot });
  scope.renderStatic();
  sheet.invalidateStaticCache();
  sheet.renderStatic();
  sheet.renderOverlay();
}

function toggle(net) {
  const t = traceOf(net);
  if (!t) return;
  shown = shown.some((n) => same(n, t.name)) ? shown.filter((n) => n !== t.name) : [...shown, t.name].slice(-6);
  paintScope();
}

function paintMoment() {
  if (!plot || plot.is_complex) return;
  sheet.nodeVoltages = new Map(plot.traces.filter((t) => t.unit === 'V').map((t) => [t.name, sample(t)]));
  $('time').textContent = formatEngUnit(plot.x[Math.round(moment() * (plot.x.length - 1))], plot.x_unit, 3);
  sheet.invalidateStaticCache();
  sheet.renderStatic();
  sheet.renderOverlay();
}

function openSheet(path) {
  sheet.setSheet(path);
  $('sheets').value = path;
}

function goTo(comp) {
  if (!comp) return;
  if ((comp.sheet_path || '/') !== sheet.sheetPath) openSheet(comp.sheet_path || '/');
  sheet.setSelectedComponentId(comp.id);
  sheet.focusComponent(comp);
  say(aboutPart(comp));
}

/** What a limit was measured at: one value, or the range it moved in. */
function measured(r) {
  if (!r?.measured) return '';
  const [low, high] = [r.measured.min, r.measured.max].map((v) => show(v, UNIT_SYMBOL[r.measured.unit] || '', 4));
  return `<span class="mono">${escapeHtml(low === high ? low : `${low} to ${high}`)}</span>`;
}

function paintSide() {
  const results = data.limits.map(([, r]) => r);
  const section = (title, html, id = '') => (html ? `<section ${id ? `id="${id}"` : ''}>${title ? `<h2>${title}</h2>` : ''}${html}</section>` : '');
  const bullets = (items) => (items?.length ? `<ul>${items.map((t) => `<li>${escapeHtml(t)}</li>`).join('')}</ul>` : '');
  const steps = checks.power && !plot?.is_complex ? bringUpSteps({ power: checks.power, schematic, limits: data.limits, model_notes: data.stand_ins.filter((t) => /left out/.test(t)).map(() => ({ left_out: true })) }) : [];
  $('side').innerHTML = [
    section('', ' ', 'checks'),
    section('Limits', data.limits.map(([l, r]) => {
      const s = statusOf(l, r);
      return `<div class="share-limit">${badge(s.tone, s.text)}<span class="grow">${escapeHtml(l.name || describe(l))}</span>${measured(r)}</div>`;
    }).join('')),
    section('Tried here, not in KiCad', data.changes.length ? `<p>${escapeHtml(describeChanges(data.changes))}</p>` : ''),
    section('Supplies', checks.power?.length ? powerTreeHtml(checks.power, { canEdit: false }) : ''),
    section('Not simulated as themselves', bullets(data.stand_ins)),
    section('', steps.some((s) => s.expect) ? '<details id="bring-up"><summary><h2>First power on the real board</h2></summary><div class="inst-result"></div></details>' : ''),
    section('Notes', data.notes.trim() ? `<pre>${escapeHtml(data.notes)}</pre>` : ''),
  ].join('');
  // There is no simulator here to try a value with.
  const findings = (checks.findings || []).map((f) => ({ ...f, remedy: [] }));
  renderChecks($('checks'), { verdict: checks.verdict, lint_findings: findings, coverage: checks.coverage }, tally(results), {
    find: partOf, hasBoard: false, fix: () => {},
    point: (id) => sheet.setExternalHighlight(id == null ? null : { compId: id }),
    go: (id) => goTo(schematic.components.find((c) => c.id === id)),
  });
  const list = $('bring-up')?.querySelector('.inst-result');
  if (list) showBringUp(list, steps, marksOf(localStorage, `shared:${data.title}:${data.made}`), (part) => goTo(partOf(part)));
  $('side').querySelectorAll('[data-supply-net]').forEach((b) => b.addEventListener('click', () => {
    if (b.dataset.supplyPart) goTo(partOf(b.dataset.supplyPart));
    else sheet.showNet(b.dataset.supplyNet);
  }));
  const verdict = boardVerdict(checks.verdict, tally(results));
  $('verdict').className = `step-badge ${verdict?.tone ?? ''}`;
  $('verdict').textContent = verdict?.headline ?? 'Not checked';
}

function setTheme(light) {
  document.documentElement.dataset.theme = light ? 'light' : 'obsidian';
  $('theme').textContent = light ? 'Dark' : 'Light';
}

$('title').textContent = data.title;
$('made').textContent = `${new Date(data.made).toLocaleDateString(undefined, { dateStyle: 'medium' })} · Probio ${data.version}`;
setTheme(window.matchMedia('(prefers-color-scheme: light)').matches);
$('theme').addEventListener('click', () => { setTheme(document.documentElement.dataset.theme !== 'light'); paintScope(); });
$('at').addEventListener('input', paintMoment);
const still = !plot || plot.is_complex || plot.x.length < 3;
$('at').classList.toggle('hidden', still);
$('time').classList.toggle('hidden', still);
$('scope-stage').classList.toggle('hidden', !plot || plot.x.length < 3);
$('main').classList.toggle('no-plot', !plot || plot.x.length < 3);
if (schematic.sub_sheets?.length) {
  $('sheets').classList.remove('hidden');
  $('sheets').innerHTML = [{ path: '/', name: 'Top sheet' }, ...schematic.sub_sheets].map((s) => `<option value="${escapeHtml(s.path)}">${escapeHtml(s.name)}</option>`).join('');
  $('sheets').addEventListener('change', (e) => { sheet.setExternalHighlight(null); sheet.clearSpotlight(); sheet.setSelectedComponentId(null); say(null); openSheet(e.target.value); });
}
say(null);
paintSide();
sheet.resize();
scope.resize();
sheet.setDocument(schematic);
sheet.fitToView(true);
paintMoment();
await paintScope();
window.__shared = { sheet, scope, shown: () => shown };
