/**
 * What the selected scope channel opens up to: its scale and its measurements. A measurement is shown on the
 * waveform while pointed at, and becomes a limit when clicked.
 */

import { escapeHtml, parseEngNumber } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';
import { measure } from './waveform_analysis.js';

/** Key, name, unit (`null`: that of the signal), and what the limits call it, if they know it. */
export const MEASUREMENTS = [
  ['pp', 'Peak to peak', null, 'vpp'], ['rms', 'RMS', null, 'rms'],
  ['max', 'Max', null, 'max'], ['min', 'Min', null, 'min'],
  ['mean', 'Average', null, 'avg'], ['freq', 'Frequency', 'Hz', 'freq'],
  ['duty', 'Duty', '%', 'duty'], ['rise', 'Rise', 's', 'rise'],
  ['fall', 'Fall', 's', 'fall'], ['overshoot', 'Overshoot', '%', 'overshoot'],
];

export const showMeasured = (value, unit, digits = 4) => (value == null ? '—'
  : unit === '%' ? `${+(value * 100).toPrecision(digits)} %` : formatEngUnit(value, unit, digits));

/** The next round scale up or down: 1, 2, 5, 10… */
export function nextScale(value, up) {
  const decade = 10 ** Math.floor(Math.log10(value) + 1e-9);
  const lead = value / decade;
  const steps = [0.5, 1, 2, 5, 10, 20];
  const next = up ? steps.find((s) => s > lead * 1.01) : steps.filter((s) => s < lead * 0.99).pop();
  return Number((next * decade).toPrecision(3));
}

export function detailsHtml(name) {
  return `<div class="ch-details" data-details="${escapeHtml(name)}">
    <div class="ch-scale-row">
      <button class="icon-btn-xs" data-scale="down" title="Larger on screen" aria-label="Fewer units per division">−</button>
      <input class="eng-input" data-scale-field="perDiv" title="Units per division" aria-label="Units per division" spellcheck="false" />
      <button class="icon-btn-xs" data-scale="up" title="Smaller on screen" aria-label="More units per division">+</button>
      <input class="eng-input" data-scale-field="centre" title="Value in the middle. Drag the axis or the plot to move it" aria-label="Value in the middle" spellcheck="false" />
    </div>
    <div class="ch-scale-links"><button class="link-btn" data-scale="fit">Fit</button><button class="link-btn" data-scale="share">Share scale</button></div>
    <div class="ch-measures">${MEASUREMENTS.map(([key, label]) => `<button data-measure="${key}" title="Click to set a limit on it"><span>${label}</span><strong class="mono"></strong></button>`).join('')}</div>
    <div class="t-xs t-dim" data-measured-span></div>
  </div>`;
}

export function createChannelDetails({ host, scope, addLimit, toast }) {
  let measured = null;
  let key = '';

  /** Fill in the numbers. Called on every readout, so it only measures when the samples or the span changed. */
  function paint() {
    const box = host.querySelector('.ch-details');
    const name = scope.selectedTrace;
    if (!box || box.dataset.details !== name) return;
    const tr = [...scope.visibleTraces, ...scope.mathTraces].find((t) => t.name === name);
    if (!tr) return;
    const unit = scope._unitOf(tr);
    const scale = scope.scaleOf(name);
    for (const [field, value] of [['perDiv', `${formatEngUnit(scale.perDiv, unit, 3)}/div`], ['centre', formatEngUnit(scale.centre, unit, 3)]]) {
      const input = box.querySelector(`[data-scale-field="${field}"]`);
      if (document.activeElement !== input) input.value = value;
    }
    box.querySelector('[data-scale="share"]').classList.toggle('hidden', !scale.own);

    const isTime = !scope.summary?.is_complex;
    box.querySelector('.ch-measures').classList.toggle('hidden', !isTime);
    if (!isTime) return;
    const span = scope.measuredSpan();
    const samples = scope.samplesOf(name, span);
    const now = `${name}|${span}|${samples?.x.length}|${samples?.x[samples.x.length - 1]}`;
    if (now !== key || samples?.y !== measured?.y) {
      key = now;
      measured = { y: samples?.y, m: samples && measure(samples.x, samples.y, ...(span || [])) };
    }
    for (const [id, , own] of MEASUREMENTS) {
      const el = box.querySelector(`[data-measure="${id}"]`);
      const value = measured.m?.[id] ?? null;
      el.querySelector('strong').textContent = showMeasured(value, own ?? unit);
      el.disabled = value == null;
    }
    box.querySelector('[data-measured-span]').textContent = span ? 'Between the cursors A and B' : scope.liveActive ? 'Over what is kept of the Live run' : 'Over the whole run. ⇧-drag over a part to measure that';
  }

  const pointed = (e) => e.target.closest?.('[data-measure]');
  host.addEventListener('pointerover', (e) => {
    const el = pointed(e);
    if (el && !el.disabled && measured?.m) scope.showMeasure({ name: scope.selectedTrace, key: el.dataset.measure, m: measured.m });
  });
  host.addEventListener('pointerout', (e) => { if (pointed(e) && !pointed({ target: e.relatedTarget || document })) scope.showMeasure(null); });
  host.addEventListener('click', (e) => {
    const name = scope.selectedTrace;
    const el = pointed(e);
    if (el) {
      const [id, , , limit] = MEASUREMENTS.find(([k]) => k === el.dataset.measure);
      scope.showMeasure(null);
      addLimit(name, limit, el.querySelector('strong').textContent);
      return;
    }
    const action = e.target.closest?.('[data-scale]')?.dataset.scale;
    if (!action) return;
    if (action === 'fit') scope.fitTrace(name);
    else if (action === 'share') scope.setTraceScale(name, null);
    else {
      const { perDiv, centre } = scope.scaleOf(name);
      scope.setTraceScale(name, nextScale(perDiv, action === 'up'), centre);
    }
    paint();
  });
  host.addEventListener('change', (e) => {
    const field = e.target.dataset?.scaleField;
    if (!field) return;
    const value = parseEngNumber(e.target.value.replace(/\/div/i, ''), NaN);
    const now = scope.scaleOf(scope.selectedTrace);
    if (Number.isNaN(value) || (field === 'perDiv' && value <= 0)) toast('Type a value such as 500m or 2', { tone: 'warn' });
    else scope.setTraceScale(scope.selectedTrace, field === 'perDiv' ? value : now.perDiv, field === 'centre' ? value : now.centre);
    e.target.blur();
    paint();
  });
  host.addEventListener('keydown', (e) => {
    if (!e.target.dataset?.scaleField) return;
    e.stopPropagation();
    if (e.key === 'Enter') e.target.blur();
    if (e.key === 'Escape') { e.target.value = e.target.defaultValue; e.target.blur(); paint(); }
  });
  return { paint };
}
