/** Opens an instrument in the analysis dock. Every view builds on the form, facts and plots in `instrument_kit.js`. */

import { renderAssumptions } from './assumption_view.js';
import { renderCurveTracer, renderStress } from './device_views.js';
import { renderFrequencyResponse, renderSpectrum } from './frequency_views.js';
import { renderCrosstalk } from './crosstalk_view.js';
import { renderEmissions } from './emission_view.js';
import { renderImpedance } from './impedance_view.js';
import { renderPairs } from './pair_view.js';
import { renderBoardHeat } from './heat_view.js';
import { renderMagneticCore } from './magnetics_view.js';
import { renderReview } from './review_view.js';
import { renderFindValues } from './find_values.js';
import { instrumentName } from './instrument_catalog.js';
import { emptyCard, escapeHtml } from './instrument_kit.js';
import { renderDcSweep, renderLoopGain, renderNoise } from './small_signal_views.js';
import { renderSupplyImpedance } from './supply_view.js';
import { renderSwitchingLoop } from './switching_view.js';
import { renderSubstitute } from './substitute.js';
import { renderAbuse, renderBatteryLife, renderPowerUp } from './supply_views.js';
import { renderEye, renderXY } from './waveform_views.js';
import { renderCorners, renderFaultSweep } from './variation_views.js';
import { renderMonteCarlo } from './yield_view.js';

const VIEWS = {
  review: renderReview,
  bode: renderFrequencyResponse,
  loop: renderLoopGain,
  noise: renderNoise,
  dcsweep: renderDcSweep,
  fft: renderSpectrum,
  xy: renderXY,
  eye: renderEye,
  pdn: renderSupplyImpedance,
  switching: renderSwitchingLoop,
  rise: renderPowerUp,
  battery: renderBatteryLife,
  mc: renderMonteCarlo,
  pvt: renderCorners,
  fmea: renderFaultSweep,
  abuse: renderAbuse,
  heat: renderBoardHeat,
  line: renderImpedance,
  xtalk: renderCrosstalk,
  pair: renderPairs,
  emc: renderEmissions,
  soa: renderStress,
  curve: renderCurveTracer,
  opt: renderFindValues,
  swap: renderSubstitute,
  bh: renderMagneticCore,
  given: renderAssumptions,
  deck: renderNetlist,
  notes: renderNotebook,
};

/** `focus` names the `net` or `part` the instrument was opened for, if any. */
export async function renderInstrumentView(kind, root, state, api, focus = {}) {
  // Each instrument has a place of its own, so one that is late can't draw over the one opened after it.
  let place = root.firstElementChild;
  if (place?.dataset.kind !== kind) {
    place = document.createElement('div');
    place.className = 'inst-place';
    place.dataset.kind = kind;
    root.replaceChildren(place);
  }
  await VIEWS[kind]?.(place, state, api, { ...focus, title: escapeHtml(instrumentName(kind)) });
}

function renderNetlist(root, state, api, { title }) {
  const deck = state.simSummary?.spice_deck;
  root.innerHTML = deck
    ? `<div class="inst-card"><h3><span>${title}</span></h3><p class="inst-note">Exactly what ngspice was given for the last run.</p><pre class="inst-text">${escapeHtml(deck)}</pre></div>`
    : emptyCard(title, 'Run the simulation to see its netlist.');
}

/** Fill in `{{net.max}}`, `{{net.min}}`, `{{net.rms}}` and `{{net.vpp}}` from the last run. */
export function withReadings(text, traces) {
  return text.replace(/\{\{([^}]+)\.(max|min|rms|vpp)\}\}/g, (asWritten, net, stat) => {
    const trace = traces.find((t) => t.name.toLowerCase() === net.trim().toLowerCase());
    return trace?.[`${stat}_formatted`] || asWritten;
  });
}

async function renderNotebook(root, state, api, { title }) {
  const book = await api.readLabNotebook().catch(() => ({ content: `# ${state.projectTitle}\n`, backing_path: null }));
  const preview = (text) => withReadings(text, state.simSummary?.traces || []);
  root.innerHTML = `
    <div class="inst-card inst-fill">
      <h3><span>${title}</span></h3>
      <p class="inst-note" id="notes-status">${book.backing_path ? `Saved in ${escapeHtml(book.backing_path)}` : 'Kept until you quit. Open a project from a file to save notes with it.'}</p>
      <textarea id="notes-editor" class="inst-text" aria-label="Notes">${escapeHtml(book.content)}</textarea>
      <figure><figcaption>With readings from the last run. Write {{net.max}}, {{net.min}}, {{net.rms}} or {{net.vpp}} to add one</figcaption>
        <pre id="notes-preview" class="inst-text">${escapeHtml(preview(book.content))}</pre></figure>
    </div>`;
  const status = root.querySelector('#notes-status');
  let timer = null;
  root.querySelector('#notes-editor').addEventListener('input', ({ target }) => {
    root.querySelector('#notes-preview').textContent = preview(target.value);
    clearTimeout(timer);
    timer = setTimeout(async () => {
      status.textContent = await api.writeLabNotebook(target.value).catch((err) => `Not saved: ${err}`);
    }, 350);
  });
}
