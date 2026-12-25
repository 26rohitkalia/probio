/**
 * A chip that answers the program on another: what its sensor measures, what its display shows,
 * and what it has in it.
 */

import { escapeHtml } from './instrument_kit.js';

/** The chip as the last run left it. */
export function deviceOf(summary, comp) {
  return (summary?.chips?.devices || []).find((d) => d.reference === comp.reference) || null;
}

const hex = (a) => `0x${a.toString(16).toUpperCase().padStart(2, '0')}`;

/** Fine enough for the range, and round numbers. */
export function stepOf({ min, max }) {
  const rough = (max - min) / 200;
  const power = 10 ** Math.floor(Math.log10(rough));
  return [1, 2, 5, 10].map((k) => k * power).find((s) => s >= rough * 0.999);
}

export function senseText({ value, unit }) {
  const digits = Math.abs(value) >= 1000 ? 0 : 2;
  return `${Number(value.toFixed(digits)).toLocaleString('en-US')} ${unit}`;
}

/** `temp=30` among the other settings of the symbol, as KiCad keeps them. */
export function withSetting(params, key, value) {
  const kept = String(params || '').match(/[^\s=]+(?:="[^"]*"|=\S*)?/g) || [];
  const others = kept.filter((word) => word.split('=')[0].toLowerCase() !== key);
  return [...others, `${key}=${value}`].join(' ');
}

/** What the program had to do with it, for a chip on an I²C bus. */
function callsText(device) {
  if (device.address == null) return '';
  if (device.calls) return `Called ${device.calls === 1 ? 'once' : `${device.calls.toLocaleString('en-US')} times`} at ${hex(device.address)}`;
  const others = device.other_addresses.map(hex);
  return others.length
    ? `Nobody called ${hex(device.address)}, its address. The program called ${others.join(', ')}`
    : `Nobody called ${hex(device.address)}, its address`;
}

export function deviceHtml(device) {
  if (!device) return '';
  const senses = device.senses.map((s) => `<label class="sense-row">
      <span class="kv-row"><span class="t-dim">${escapeHtml(s.name)}</span><strong class="mono" data-sense-text="${escapeHtml(s.key)}">${escapeHtml(senseText(s))}</strong></span>
      <input class="studio-range" type="range" data-sense="${escapeHtml(s.key)}" min="${s.min}" max="${s.max}" step="${stepOf(s)}" value="${s.value}" aria-label="${escapeHtml(s.name)}" />
    </label>`).join('');
  const calls = callsText(device);
  return `<section class="insp-sec open" data-sec="device" id="insp-device">
    <button class="insp-sec-head" type="button"><span>${device.senses.length ? 'Measures' : 'Has in it'}</span><span class="insp-aside mono" id="device-aside">${escapeHtml(device.address == null ? device.part : hex(device.address))}</span></button>
    <div class="insp-sec-body">
      ${senses}
      <div id="device-state" class="stack gap-6">${stateHtml(device, calls)}</div>
    </div>
  </section>`;
}

function stateHtml(device, calls = callsText(device)) {
  if (!device.powered) return '<div class="insp-note"><b>Off</b> It has no supply.</div>';
  const [r, g, b] = device.color || [];
  return `${device.screen ? `<canvas class="device-screen" width="${device.screen.width}" height="${device.screen.height}" role="img" aria-label="What the display shows"></canvas>` : ''}
    ${device.color ? `<div class="device-light" style="--light:rgb(${r} ${g} ${b})" role="img" aria-label="Its light"></div>` : ''}
    ${device.facts.map(([name, value]) => `<div class="kv-row"><span class="t-dim">${escapeHtml(name)}</span><strong class="mono ellipsis" title="${escapeHtml(value)}">${escapeHtml(value)}</strong></div>`).join('')}
    ${calls ? `<div class="t-xs t-dim">${escapeHtml(calls)}</div>` : ''}`;
}

/** Eight dots in two hexadecimal digits, the leftmost in the highest bit. */
export function paintScreen(canvas, { width, height, dots }) {
  const ctx = canvas.getContext('2d');
  const image = ctx.createImageData(width, height);
  for (let i = 0; i < width * height; i += 1) {
    const lit = (parseInt(dots.substr((i >> 3) * 2, 2), 16) >> (7 - (i & 7))) & 1;
    image.data.set(lit ? [214, 236, 255, 255] : [6, 8, 12, 255], i * 4);
  }
  ctx.putImageData(image, 0, 0);
}

function paint(root, device) {
  const canvas = root.querySelector('.device-screen');
  if (canvas && device.screen) paintScreen(canvas, device.screen);
}

/** Show a new run without touching the sliders, one of which may be in the user's hand. */
export function updateDevice(root, device) {
  const box = root.querySelector('#device-state');
  if (!box || !device) return;
  box.innerHTML = stateHtml(device);
  paint(root, device);
}

/** `onSense(key, value)` when a slider moves. */
export function wireDevice(root, device, onSense) {
  if (!device) return;
  paint(root, device);
  for (const slider of root.querySelectorAll('[data-sense]')) {
    const sense = device.senses.find((s) => s.key === slider.dataset.sense);
    slider.addEventListener('input', () => {
      const value = Number(slider.value);
      root.querySelector(`[data-sense-text="${sense.key}"]`).textContent = senseText({ ...sense, value });
      onSense(sense.key, value);
    });
  }
}
