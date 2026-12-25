/** Magnetic Core: whether an inductor saturates, what it loses, and which core would do. */

import { badge, card, drawPlot, emptyCard, escapeHtml, facts, field, figure, number, option, readNumber, select, table, verdict, wire } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
// The same names as in `crates/probio-sim/src/magnetics.rs`, from small to large.
export const CORES = ['RM4', 'E13/7/4', 'RM5', 'E16/8/5', 'RM6', 'E20/10/6', 'RM8', 'PQ20/16', 'PQ20/20', 'E25/13/7', 'EFD25/13/9', 'ETD29/16/10', 'PQ26/20', 'E32/16/9', 'PQ26/25', 'PQ32/20'];
export const MATERIALS = [['N97', 'N97, TDK'], ['N87', 'N87, TDK'], ['3C94', '3C94, Ferroxcube'], ['3C90', '3C90, Ferroxcube']];
const mm = (v) => `${v.toFixed(2)} mm`;

export async function renderMagneticCore(root, state, api, { title, part }) {
  const inductors = (state.schematic?.components || []).filter((c) => /^L[0-9_]/i.test(c.reference) && !c.exclude_from_sim);
  if (!inductors.length) {
    root.innerHTML = emptyCard(title, 'There is no inductor on this schematic.');
    return;
  }
  const wound = (label, control) => `<span class="inst-field-set hidden" data-for="wound">${field(label, control)}</span>`;
  root.innerHTML = card(title,
    field('Inductor', select('mc-part', option('', 'Hardest worked', !part) + inductors.map((c) => option(c.reference, `${c.reference}, ${c.value}`, c.reference === part)).join('')))
      + field('Made as', select('mc-core', option('', 'Finished part') + CORES.map((c) => option(c, `Wound on ${c}`)).join('')))
      + `<span class="inst-field-set" data-for="bought">${field('Saturates at', `<input id="mc-isat" class="eng-input" placeholder="Not known" title="Saturation current from its datasheet" />`)}</span>`
      + wound('Material', select('mc-material', MATERIALS.map(([v, l]) => option(v, l)).join('')))
      + wound('Turns', `<input id="mc-turns" class="eng-input" placeholder="Best" title="Leave it empty to find the best number" />`)
      + wound('Winding', `<input id="mc-ohm" class="eng-input" placeholder="Copper" title="Resistance of the winding. Leave it empty for copper that fills the window" />`)
      + wound('Air around it', number('mc-air', '25 °C', 'Temperature of the air')),
    `<div class="inst-verdict" id="mc-verdict"></div>
     <div class="inst-facts" id="mc-facts"></div>
     ${figure('mc-plot', 'Flux density in the core, over one cycle')}
     <div id="mc-choices"></div>
     <div class="inst-notes" id="mc-notes"></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const form = root.querySelector('.inst-form');
  const sync = () => form.querySelectorAll('[data-for]').forEach((s) => s.classList.toggle('hidden', (s.dataset.for === 'wound') !== !!$('mc-core').value));
  // An empty box is a question left to the solver.
  const maybe = (id, name, rule) => ($(id).value.trim() ? readNumber(root, id, name, rule) : null);
  for (const id of ['mc-part', 'mc-core', 'mc-material']) {
    $(id).addEventListener('change', () => {
      if (id === 'mc-core') $('mc-turns').value = '';
      sync();
      form.requestSubmit();
    });
  }
  sync();

  await wire(root, () => {
    const core = $('mc-core').value || null;
    return api.judgeInductor({
      part: $('mc-part').value || null,
      core,
      material: $('mc-material').value,
      ...(core ? {
        turns: maybe('mc-turns', 'The number of turns', { above: 0 }),
        ohm: maybe('mc-ohm', 'The winding', { min: 0 }),
        airC: readNumber(root, 'mc-air', 'The air'),
      } : { saturatesA: maybe('mc-isat', 'The saturation current', { above: 0 }) }),
    });
  }, (r) => {
    const { demand: d, winding: w } = r;
    $('mc-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    $('mc-facts').innerHTML = facts([
      ['Inductor', `${r.part}, ${formatEngUnit(d.henry, 'H', 3)}`],
      ['Peak', formatEngUnit(d.peak_a, 'A', 3)],
      ...(d.hertz ? [['Ripple', formatEngUnit(d.ripple_a, 'A', 3)], ['Frequency', formatEngUnit(d.hertz, 'Hz', 3)]] : []),
      ...(w ? [['Turns', String(w.turns)], ['Gap', mm(w.gap_mm)], ['Wire up to', mm(w.wire_mm)]] : []),
      ...(w && !d.is_unsettled ? [['Loss', formatEngUnit(w.core_w + w.winding_w, 'W', 2)]] : []),
    ]);
    const [xs, ys] = r.flux;
    $('mc-plot-fig').classList.toggle('hidden', !xs.length);
    if (xs.length) {
      drawPlot('mc-plot', {
        series: [{ name: 'Flux', color: 0, xs, ys }], xUnit: 's', yUnit: 'T',
        levels: [{ y: w.limit_t, label: 'Starts to saturate' }],
      });
    }
    $('mc-choices').innerHTML = r.choices.length ? `<p class="inst-note">The smallest cores that do, each with its best number of turns</p>${table(['Core', 'Turns', 'Gap', 'Flux', 'Loss', 'Gets to', ''], r.choices.map((c) => [
      `<span class="t-ink">${escapeHtml(c.core)}</span>`, c.turns, mm(c.gap_mm), `${Math.round(c.peak_t * 1e3)} mT`,
      formatEngUnit(c.core_w + c.winding_w, 'W', 2), `${Math.round(c.temp_c)} °C`,
      c.core === w?.core && c.turns === w.turns ? badge('', 'Shown') : `<button type="button" class="btn-ghost btn-small" data-core="${escapeHtml(c.core)}">Try it</button>`,
    ]))}` : '';
    root.querySelectorAll('[data-core]').forEach((b) => b.addEventListener('click', () => {
      $('mc-core').value = b.dataset.core;
      $('mc-turns').value = '';
      sync();
      form.requestSubmit();
    }));
    $('mc-notes').innerHTML = [
      ...r.notes,
      w && 'Core loss comes from the maker’s measurements, worked out for this waveform. Direct current through the winding raises it, and that is not counted.',
      w && 'The gap is the sum of all gaps in the core. Losses at high frequency in the wire are not counted.',
      !w && 'A finished inductor also has a rated current for its warming. Keep the current over time below that.',
    ].filter(Boolean).map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  });
}
