/** Memory: the nets between a controller and its memory, lane by lane, and what is left of a bit when data are written. */

import { FIGURES, MEMORY_KINDS, readFigure, sayFigure } from './assumptions.js';
import { badge, card, drawPlot, emptyCard, escapeHtml, facts, field, figure, option, seeded, select, table, verdict, wire } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const CORNER = { typical: 'typical', slow: 'slow', fast: 'fast' };
const ps = (v) => (v == null ? '—' : `${Math.round(v)} ps`);
const signed = (v) => (v == null ? '—' : `${v > 0 ? '+' : v < 0 ? '−' : ''}${Math.abs(v).toFixed(0)} ps`);
const mm = (v) => (v == null ? '—' : `${v.toFixed(1)} mm`);
const fileName = (path) => path.split(/[\\/]/).pop();
const leastOf = (b) => (b.margin_ps ? Math.min(...b.margin_ps) : null);
const least = (bits) => bits.reduce((low, b) => { const m = leastOf(b); return m != null && (low == null || m < low) ? m : low; }, null);

/** Where a net arrives, as a mark beside the middle, which is its strobe. */
const lateBar = (late, most) => (late == null ? '' : `<span class="late-bar" aria-hidden="true"><i style="left:${(50 + (48 * late) / most).toFixed(1)}%"></i></span>`);

export async function renderMemory(root, state, api, { title, net, seed, onStart, onAnswer }) {
  if (!api.hasBoard()) {
    root.innerHTML = emptyCard(title, 'This works from the layout. Save a board with tracks next to the schematic, and it is read by itself.');
    return;
  }
  const project = state.projectPath || state.projectTitle;
  if (state.memory?.of !== project) state.memory = { of: project, part: null, net: null, lane: null };
  const mine = state.memory;
  if (net && net !== mine.net) Object.assign(mine, { net, part: null, lane: null });
  const file = (id, whose) => field(`IBIS file of the ${whose}`, `<span class="file-pick"><button type="button" class="btn-ghost btn-small" id="${id}" title="File from the maker of the chip (.ibs) with the behaviour of its pins">Add File…</button><button type="button" class="btn-ghost btn-small hidden" id="${id}-off" aria-label="Remove the IBIS file of the ${whose}">Remove</button></span>`);
  const choices = (key) => FIGURES[key].choices.map(([v, name]) => option(v, name)).join('');
  root.innerHTML = card(title,
    field('Memory', select('mm-part', option('', 'First on the board', true)))
    + field('Kind', select('mm-kind', option('', 'By its names', true) + MEMORY_KINDS.map(([k, name]) => option(k, name)).join('')))
    + field('Rate', select('mm-rate', option('', 'Usual', true) + choices('memory_rate')))
    + field('Termination in the memory', select('mm-odt', option('', 'Usual', true) + choices('odt_ohms')))
    + field('Timing error of the controller', '<input id="mm-error" class="eng-input" title="Largest error between strobe and data at the pins of the controller, to either side. From its datasheet" />')
    + file('mm-from', 'controller') + field('Setting of its data pins', select('mm-model', option('', 'No file', true))) + file('mm-to', 'memory'),
    `<div class="inst-verdict" id="mm-verdict"></div>
     <div class="inst-facts" id="mm-facts"></div>
     <div id="mm-lanes"></div>
     <div id="mm-bits"></div>
     ${figure('mm-eye', '')}
     <div class="inst-notes" id="mm-notes"></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const again = () => root.querySelector('.inst-form').requestSubmit();
  let shown = null;
  const say = async (part, figures) => {
    Object.assign(mine, { part: shown.memory, net: shown.net });
    await api.given.say({ part }, figures);
    again();
  };

  $('mm-part').addEventListener('change', () => { Object.assign(mine, { part: $('mm-part').value, net: null, lane: null }); again(); });
  $('mm-kind').addEventListener('change', () => shown && say(shown.memory, { memory_kind: $('mm-kind').value || null }));
  $('mm-rate').addEventListener('change', () => shown && say(shown.memory, { memory_rate: Number($('mm-rate').value) || null }));
  $('mm-odt').addEventListener('change', () => shown && say(shown.memory, { odt_ohms: Number($('mm-odt').value) || null }));
  $('mm-model').addEventListener('change', () => shown && say(shown.controller, { driver_model: $('mm-model').value || null }));
  $('mm-error').addEventListener('change', () => {
    const v = readFigure('strobe_error_seconds', $('mm-error').value);
    $('mm-error').setAttribute('aria-invalid', String(v === undefined));
    if (v !== undefined && shown) say(shown.memory, { strobe_error_seconds: v });
  });
  for (const [id, whose] of [['mm-from', 'controller'], ['mm-to', 'memory']]) {
    $(id).addEventListener('click', async () => {
      if (!shown) return;
      try {
        const path = await api.pickIbisFile();
        if (path && root.contains($(id))) await say(shown[whose], { ibis_file: path });
      } catch (err) {
        api.warn(String(err));
      }
    });
    $(`${id}-off`).addEventListener('click', () => shown && say(shown[whose], { ibis_file: null, ...(whose === 'controller' ? { driver_model: null } : {}) }));
  }

  const paintBits = (r) => {
    const all = [...r.lanes, ...r.address];
    const lane = all.find((l) => l.name === mine.lane) ?? all.find((l) => [...l.bits, ...l.strobe].some((b) => b.net === r.net)) ?? all[0];
    if (!lane) return;
    root.querySelectorAll('[data-lane]').forEach((b) => b.setAttribute('aria-pressed', String(b.dataset.lane === lane.name)));
    const most = Math.max(1, ...lane.bits.map((b) => Math.abs(b.late_ps ?? 0)));
    const isAddress = r.address.includes(lane);
    const rows = [
      ...lane.strobe.map((b) => [`<span class="mono t-ink">${escapeHtml(b.name)}</span>`, mm(b.mm), b.vias, ps(b.ps), isAddress ? 'Clock' : 'Strobe', '', '', '', '']),
      ...lane.bits.map((b) => [
        `<span class="mono t-ink">${escapeHtml(b.name)}</span>`, mm(b.ps == null ? null : b.mm), b.vias, ps(b.ps), lateBar(b.late_ps, most), signed(b.late_ps),
        b.add_mm == null ? '—' : b.add_mm < 0.05 ? '' : mm(b.add_mm),
        b.margin_ps ? `<span class="${leastOf(b) > 0 ? '' : 't-err'}">${b.margin_ps.map((m) => Math.round(m)).join(', ')} ps</span>` : '—',
        isAddress || !b.margin_ps ? '' : `<button type="button" class="btn-ghost btn-small" data-eye="${escapeHtml(b.net)}">Eye</button>`,
      ]),
    ];
    $('mm-bits').innerHTML = table([escapeHtml(lane.name), 'Length', 'Vias', 'Delay', `After the ${isAddress ? 'clock' : 'strobe'}`, '', '<span title="Track to add so that it arrives with the last of the lane">To match</span>', '<span title="Before and after the strobe">Margins</span>', ''], rows);
    root.querySelectorAll('[data-eye]').forEach((b) => b.addEventListener('click', () => { Object.assign(mine, { part: r.memory, net: b.dataset.eye, lane: lane.name }); again(); }));
  };

  const paint = (r) => {
    shown = r;
    Object.assign(mine, { part: r.memory, net: r.net });
    $('mm-part').innerHTML = r.groups.map(([memory, controller]) => option(memory, `${memory} on ${controller}`, memory === r.memory)).join('');
    const assumed = (id, isGuess, text, value) => {
      $(id).options[0].textContent = isGuess ? `${text}?` : 'Usual';
      $(id).value = isGuess ? '' : String(value);
    };
    assumed('mm-kind', r.is_kind_guess, r.kind_name, r.kind);
    assumed('mm-rate', r.is_rate_guess, `${r.rate} MT/s`, r.rate);
    assumed('mm-odt', r.is_odt_guess, `${r.odt_ohm} Ω`, r.odt_ohm);
    $('mm-error').value = r.strobe_error_ps == null ? '' : sayFigure('strobe_error_seconds', r.strobe_error_ps * 1e-12);
    $('mm-error').placeholder = 'Not set';
    $('mm-error').setAttribute('aria-invalid', 'false');
    for (const [id, part] of [['mm-from', r.controller], ['mm-to', r.memory]]) {
      const stored = api.given.get({ part }, 'ibis_file');
      $(id).textContent = stored ? fileName(stored) : 'Add File…';
      $(`${id}-off`).classList.toggle('hidden', !stored);
    }
    const model = api.given.get({ part: r.controller }, 'driver_model');
    $('mm-model').innerHTML = r.models.length
      ? option('', r.is_unchosen ? 'Not selected' : 'First of the file', !model) + r.models.map(([name, about]) => option(name, about || name, name === model)).join('')
      : option('', r.has_files[0] ? 'Only one' : 'No file', true);
    $('mm-model').disabled = !r.models.length;

    $('mm-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    const [data] = r.lanes;
    $('mm-facts').innerHTML = facts([
      ['Controller', r.controller],
      ['Length of a bit', formatEngUnit(r.ui_ps * 1e-12, 's', 3)],
      ['Data nets', String(r.lanes.reduce((n, l) => n + l.bits.length, 0))],
      ['Clock', r.address[0] ? ps(r.address[0].strobe_ps) : 'Not found'],
      ...(data ? [] : [['Lanes', 'None']]),
    ]);
    const row = (l) => [
      `<button type="button" class="link-btn" data-lane="${escapeHtml(l.name)}" aria-pressed="false">${escapeHtml(l.name)}</button>`,
      l.bits.length, signed(l.after_clock_ps), ps(l.strobe_skew_ps), ps(l.spread_ps), ps(least(l.bits)),
    ];
    $('mm-lanes').innerHTML = table(['Lane', 'Nets', '<span title="Of the strobe">After the clock</span>', '<span title="Between the two halves of the strobe or clock">Halves</span>', '<span title="Between the first and the last of its nets">Spread</span>', 'Least margin'], [...r.lanes, ...r.address].map(row));
    root.querySelectorAll('[data-lane]').forEach((b) => b.addEventListener('click', () => { mine.lane = b.dataset.lane; paintBits(r); }));
    paintBits(r);

    const { eye } = r;
    $('mm-eye-fig').classList.toggle('hidden', !eye);
    if (eye) {
      root.querySelector('#mm-eye-fig figcaption').textContent = `${eye.name} at ${r.memory} around its strobe, ${CORNER[eye.corner]} corner, every pattern of seven bits. The frame has to stay clear`;
      const [[t0, v0], [t1, v1]] = eye.clear;
      drawPlot('mm-eye', {
        series: [
          ...eye.traces.map((t) => ({ name: '', color: 0, faint: true, xs: t.map((p) => p[0] * 1e-9), ys: t.map((p) => p[1]) })),
          { name: '', color: 1, xs: [t0, t1, t1, t0, t0].map((t) => t * 1e-9), ys: [v0, v0, v1, v1, v0] },
        ],
        xUnit: 's', yUnit: 'V', quiet: true,
      });
    }
    $('mm-notes').innerHTML = r.notes.map((t) => `<p>${escapeHtml(t)}.</p>`).join('');
  };

  const ask = (part, of) => api.judgeMemory({ part, net: of });
  await wire(root, seeded({ seed, onStart, onAnswer }, async () => {
    try {
      return await ask(mine.part, mine.net);
    } catch (err) {
      // A net of no memory still leaves the memories to choose from.
      if (!mine.net || mine.part || !/belongs to no memory/.test(err)) throw err;
      const report = await ask(null, null);
      report.notes.unshift(`${err}. This is ${report.memory} instead`);
      return report;
    }
  }), paint);
}
