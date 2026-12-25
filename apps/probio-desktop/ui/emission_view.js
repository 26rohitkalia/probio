/** Radiated Emissions: the most the board can give off with its cables, the track to blame and what helps. */

import {
  badge, card, drawPlot, emptyCard, escapeHtml, facts, field, figure, getSchematicNets, option, parseEngNumber, select, shareBar, table, verdict, wire,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const LEVEL = { good: 'Good', risky: 'Close', bad: 'Too much', open: '' };
const STANDARDS = [['cispr_b', 'CISPR 32 B, homes'], ['cispr_a', 'CISPR 32 A, industry'], ['fcc_b', 'FCC B, homes'], ['fcc_a', 'FCC A, industry']];
const ORIGIN = { simulated: 'Simulated', converter: 'Converter', crystal: 'Crystal', given: 'Yours' };
/** What can be said about a net: key in the question, key in the report, unit, name. */
const FIGURES = [['hertz', 'hertz', 'Hz', 'frequency'], ['volts', 'volts', 'V', 'voltage'], ['edgeS', 'edge_s', 's', 'edge']];
const NETS_SHOWN = 12;

/** How far a level is from its limit, in words. */
export function against(level, limit) {
  const over = Math.round(level - limit);
  return over === 0 ? 'At the limit' : `${Math.abs(over)} dB ${over > 0 ? 'over' : 'under'}`;
}

export async function renderEmissions(root, state, api, { title, net }) {
  if (!api.hasBoard()) {
    root.innerHTML = emptyCard(title, 'This works from the layout. Save a board with tracks next to the schematic, and it is read by itself.');
    return;
  }
  // What the user said stays until another project is opened.
  const project = state.projectPath || state.projectTitle;
  if (state.emissions?.of !== project) state.emissions = { of: project, standard: 'cispr_b', cables: null, signals: {}, tried: [] };
  const mine = state.emissions;
  root.innerHTML = card(title,
    field('Limits', select('em-standard', STANDARDS.map(([v, l]) => option(v, l, v === mine.standard)).join(''))),
    `<div class="inst-verdict" id="em-verdict"></div>
     <div class="inst-actions" id="em-tried"></div>
     <div class="inst-facts" id="em-facts"></div>
     <div class="inst-actions" id="em-show"></div>
     <div id="em-fixes"></div>
     <div id="em-causes"></div>
     <div id="em-nets"></div>
     <div class="inst-actions" id="em-more"></div>
     <div id="em-cables"></div>
     ${figure('em-curve', 'The most any one signal gives 3 m away, in dBµV/m')}
     <div class="inst-notes" id="em-notes"></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const again = () => root.querySelector('.inst-form').requestSubmit();
  $('em-standard').addEventListener('change', () => { mine.standard = $('em-standard').value; again(); });
  if (net) mine.signals[net] ??= {};

  /** Take what was typed about a net. Empty goes back to what is known without it. */
  const take = (input) => {
    const { net: name, figure: key } = input.dataset;
    const text = input.value.trim();
    const v = text ? parseEngNumber(text, NaN) : null;
    const isWrong = v !== null && !(v > 0);
    input.setAttribute('aria-invalid', String(isWrong));
    if (isWrong) return;
    const given = (mine.signals[name] ??= {});
    if (v === null) delete given[key]; else given[key] = v;
    again();
  };

  const views = (r) => {
    const worst = r.nets[0];
    const base = { map: r.map, at: r.middle ?? r.map.origin, layer: worst.causes[0]?.layer ?? 0 };
    return {
      title: `Emissions of ${worst.net}`,
      span: 40,
      ends: ['Little', 'Most'],
      note: 'Which tracks radiate, each against its limit.',
      options: [
        { ...base, label: 'As it is', value: against(worst.level_db, worst.limit_db) },
        ...r.fixes.map((f) => ({ ...base, label: f.text, value: against(f.level_db, f.limit_db), outline: f.outline, layer: f.layer, at: f.at ?? base.at })),
      ],
    };
  };

  const paint = (r) => {
    $('em-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    $('em-tried').innerHTML = r.tried.length ? `<span class="inst-note">Trying: ${escapeHtml(r.tried.join('. '))}</span><button type="button" class="btn-ghost btn-small" data-back>Back to the board as it is</button>` : '';
    root.querySelector('[data-back]')?.addEventListener('click', () => { mine.tried = []; again(); });
    const worst = r.nets[0];
    $('em-facts').innerHTML = worst ? facts([
      ['Closest to its limit', worst.net],
      ['At most', `${Math.round(worst.level_db)} dBµV/m`],
      ['Limit there', `${Math.round(worst.limit_db)} dBµV/m`],
      ['At', formatEngUnit(worst.at_hertz, 'Hz', 3)],
      ['Due to its layout', worst.layout_db < 1 ? 'Nothing much' : `${Math.round(worst.layout_db)} dB`],
    ]) : '';
    $('em-show').innerHTML = worst && r.map ? '<button type="button" class="btn-ghost" data-show>Show on Board</button>' : '';
    root.querySelector('[data-show]')?.addEventListener('click', () => api.showLoop(views(r), 0));

    $('em-fixes').innerHTML = r.fixes.length ? table(['Change', 'At most', '', '', ''], r.fixes.map((f, i) => [
      `<span class="t-ink">${escapeHtml(f.text)}</span>`,
      `${escapeHtml(against(worst.level_db, worst.limit_db))} → <span class="t-ink">${escapeHtml(against(f.level_db, f.limit_db))}</span>`,
      badge(TONE[f.verdict], LEVEL[f.verdict]),
      f.outline.length ? `<button type="button" class="btn-ghost btn-small" data-place="${i + 1}">Show</button>` : '',
      `<button type="button" class="btn-ghost btn-small" data-try="${i}">Try it</button>`,
    ])) : '';
    root.querySelectorAll('[data-place]').forEach((b) => b.addEventListener('click', () => api.showLoop(views(r), Number(b.dataset.place))));
    root.querySelectorAll('[data-try]').forEach((b) => b.addEventListener('click', () => { mine.tried.push(r.fixes[b.dataset.try].change); again(); }));

    $('em-causes').innerHTML = worst && r.verdict !== 'good' ? table([`Why ${escapeHtml(worst.net)}`, 'Share', ''], worst.causes.slice(0, 6).map((k) => [
      `<span class="t-ink">${escapeHtml(k.text.charAt(0).toUpperCase() + k.text.slice(1))}</span>`, shareBar(k.share), `${Math.round(k.share * 100)} %`,
    ])) : '';

    // Nets nobody knows come right after what is known, to be filled in.
    const known = r.nets.filter((n, i) => i < NETS_SHOWN || mine.signals[n.net]);
    const listed = new Set(r.nets.map((n) => n.net));
    const open = [...new Set([...Object.keys(mine.signals), ...r.unknown])].filter((n) => !listed.has(n)).map((n) => ({ net: n, assumed: [] }));
    const input = (n, [key, from, unit, name]) => {
      const typed = mine.signals[n.net]?.[key];
      const guessed = n.assumed.includes(name);
      const shown = typed ?? (guessed ? null : n[from]);
      const hint = guessed ? `${formatEngUnit(n[from], unit, 2)}?` : key === 'hertz' ? 'How fast?' : 'Not known';
      return `<input class="eng-input" data-net="${escapeHtml(n.net)}" data-figure="${key}" value="${shown == null ? '' : formatEngUnit(shown, unit, 3)}" placeholder="${escapeHtml(hint)}" title="${guessed ? 'Assumed, nothing says it. ' : ''}The ${name} of ${escapeHtml(n.net)}. Clear it to go back to what is known without you" aria-label="${name.charAt(0).toUpperCase()}${name.slice(1)} of ${escapeHtml(n.net)}" />`;
    };
    $('em-nets').innerHTML = known.length || open.length ? table(['Net', 'Frequency', 'Voltage', 'Rise time', 'At most', ''], [...known, ...open].map((n) => [
      `<span class="mono t-ink">${escapeHtml(n.net)}</span>`,
      ...FIGURES.map((f) => input(n, f)),
      n.level_db == null ? '—' : escapeHtml(against(n.level_db, n.limit_db)),
      n.origin ? badge('', ORIGIN[n.origin]) : '',
    ])) : '';
    root.querySelectorAll('[data-figure]').forEach((i) => {
      i.addEventListener('change', () => take(i));
      i.addEventListener('focus', () => i.select());
    });
    const others = getSchematicNets(state).map((n) => n.name).filter((n) => !listed.has(n) && !open.some((o) => o.net === n));
    $('em-more').innerHTML = others.length ? select('em-add', [option('', 'Add the signal of another net…', true), ...others.map((n) => option(n, n))].join('')) : '';
    $('em-add')?.addEventListener('change', (e) => {
      const wanted = e.target.value;
      mine.signals[wanted] = {};
      paint(r);
      [...root.querySelectorAll('[data-figure="hertz"]')].find((i) => i.dataset.net === wanted)?.focus();
    });

    $('em-cables').innerHTML = r.cables.length ? `<p class="inst-note">Connectors with a cable</p><div class="inst-actions">${r.cables.map((k) => `<button type="button" class="sc-btn${k.is_on ? ' on' : ''}" aria-pressed="${k.is_on}" data-cable="${escapeHtml(k.part)}">${escapeHtml(k.part)}</button>`).join('')}</div>` : '';
    root.querySelectorAll('[data-cable]').forEach((b) => b.addEventListener('click', () => {
      mine.cables = r.cables.filter((k) => (k.part === b.dataset.cable ? !k.is_on : k.is_on)).map((k) => k.part);
      again();
    }));

    $('em-curve-fig').classList.toggle('hidden', !worst);
    if (worst) {
      const on = r.curve.filter(([, level]) => level > -20);
      drawPlot('em-curve', {
        series: [{ name: 'At most', color: 0, xs: on.map((p) => p[0]), ys: on.map((p) => p[1]) }, { name: 'Limit', dashed: true, xs: r.curve.map((p) => p[0]), ys: r.curve.map((p) => p[2]) }],
        xLog: true, xUnit: 'Hz', yUnit: 'dB',
      });
    }
    $('em-notes').innerHTML = [r.nets.length > known.length && `${r.nets.length - known.length} more signals stay further below.`, ...r.notes, r.nets.some((n) => n.assumed.length) && 'A figure with a question mark is assumed.']
      .filter(Boolean).map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  };

  await wire(root, () => api.studyEmissions({
    standard: mine.standard,
    cables: mine.cables,
    signals: Object.fromEntries(Object.entries(mine.signals).filter(([, g]) => Object.keys(g).length)),
    tried: mine.tried,
  }), paint);
}
