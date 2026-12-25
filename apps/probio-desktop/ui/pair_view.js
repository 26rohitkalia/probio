/** Differential Pairs: whether USB, Ethernet and the like are routed as they should be, and the eye at the far end. */

import { badge, card, drawPlot, emptyCard, escapeHtml, facts, field, figure, option, select, table, verdict, wire } from './instrument_kit.js';
import { lineName } from './impedance_view.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const LEVEL = { good: 'Good', risky: 'Outside', bad: 'Fails', open: 'Unknown' };
const KINDS = [
  ['usb_high', 'USB high speed'], ['usb_full', 'USB full speed'], ['ethernet_1000', 'Ethernet 1 Gbit/s'], ['ethernet_100', 'Ethernet 100 Mbit/s'], ['can', 'CAN'], ['lvds', 'LVDS, 400 Mbit/s'],
];
const percent = (v) => `${Math.round(v * 100)} %`;

export async function renderPairs(root, state, api, { title, net }) {
  if (!api.hasBoard()) {
    root.innerHTML = emptyCard(title, 'This works from the layout. Save a board with tracks next to the schematic, and it is read by itself.');
    return;
  }
  // What a pair carries stays as the user said until another project is opened.
  const project = state.projectPath || state.projectTitle;
  if (state.pairs?.of !== project) state.pairs = { of: project, net: null, kinds: {} };
  const mine = state.pairs;
  if (net) mine.net = net;
  root.innerHTML = card(title,
    field('Pair', select('dp-net', option('', 'The worst on the board', true)))
    + field('Carries', select('dp-kind', option('', 'By its names and parts', true) + KINDS.map(([k, name]) => option(k, name)).join(''))),
    `<div class="inst-verdict" id="dp-verdict"></div>
     <div class="inst-facts" id="dp-facts"></div>
     <div id="dp-checks"></div>
     <div id="dp-fixes"></div>
     ${figure('dp-eye', 'Eye at the far end, for every pattern of five bits')}
     <div id="dp-others"></div>
     <div class="inst-notes" id="dp-notes"></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const again = () => root.querySelector('.inst-form').requestSubmit();
  let shown = null;

  $('dp-net').addEventListener('change', () => { mine.net = $('dp-net').value; again(); });
  $('dp-kind').addEventListener('change', () => {
    if (!shown) return;
    const kind = $('dp-kind').value;
    if (kind) mine.kinds[shown] = kind; else delete mine.kinds[shown];
    mine.net = shown;
    again();
  });

  const paint = (r) => {
    shown = r.net;
    mine.net = r.net;
    $('dp-net').innerHTML = r.pairs.map((p) => option(p.net, lineName(p), p.net === r.net)).join('');
    const guess = $('dp-kind').options[0];
    guess.textContent = r.is_kind_guess ? `${r.kind_name}?` : 'By its names and parts';
    $('dp-kind').value = r.is_kind_guess ? '' : r.kind;

    $('dp-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    $('dp-facts').innerHTML = r.checks.length ? facts([
      ['Carries', `${r.kind_name}${r.is_kind_guess ? '?' : ''}`],
      ['Side by side', percent(r.together)],
      ['Arrives apart by', `${Math.round(r.skew_ps)} ps`],
      ['Turned into noise', r.common == null ? '' : r.common < 0.005 ? 'Below 1 %' : percent(r.common)],
    ]) : '';
    $('dp-checks').innerHTML = r.checks.length ? table(['', 'Here', 'Asked for', '', '', ''], r.checks.map((c, i) => [
      `<span class="t-ink">${c.name}</span>`, `<span class="t-ink">${escapeHtml(c.value)}</span>`, c.limit ? escapeHtml(c.limit) : '—',
      badge(TONE[c.verdict], LEVEL[c.verdict]), escapeHtml(c.text),
      c.at ? `<button type="button" class="btn-ghost btn-small" data-place="${i}">Show</button>` : '',
    ])) : '';
    root.querySelectorAll('[data-place]').forEach((b) => b.addEventListener('click', () => api.showPlace(...r.checks[b.dataset.place].at)));
    $('dp-fixes').innerHTML = r.fixes.length ? table(['Change', ''], r.fixes.map((f, i) => [
      `<span class="t-ink">${escapeHtml(f.text)}</span>`,
      `<button type="button" class="btn-ghost btn-small" data-try="${i}" title="Tries it here. ⌥↵ writes it to KiCad, ⌘Z takes it back">Try it</button>`,
    ])) : '';
    root.querySelectorAll('[data-try]').forEach((b) => b.addEventListener('click', async () => {
      const f = r.fixes[b.dataset.try];
      b.disabled = true;
      await api.tryWidth(f.sources, f.width, lineName(r));
      if (root.contains(b)) again();
    }));

    $('dp-eye-fig').classList.toggle('hidden', !r.traces.length);
    if (r.traces.length) {
      drawPlot('dp-eye', {
        series: r.traces.map((t) => ({ name: '', color: 0, faint: true, xs: t.map((p) => p[0]), ys: t.map((p) => p[1] * 100) })),
        xUnit: 's', yUnit: '%', quiet: true,
      });
    }
    const others = r.pairs.filter((p) => p.net !== r.net);
    $('dp-others').innerHTML = others.length ? table(['Others on the board', 'Carries', 'Eye', '', ''], others.map((p) => [
      `<span class="t-ink">${escapeHtml(lineName(p))}</span>`, escapeHtml(p.kind_name), p.eye == null ? '—' : percent(p.eye), badge(TONE[p.verdict], LEVEL[p.verdict]),
      `<button type="button" class="btn-ghost btn-small" data-net="${escapeHtml(p.net)}">Look at it</button>`,
    ])) : '';
    root.querySelectorAll('[data-net]').forEach((b) => b.addEventListener('click', () => { mine.net = b.dataset.net; again(); }));
    $('dp-notes').innerHTML = r.notes.map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  };

  const ask = (of) => api.judgePairs({ net: of, kind: mine.kinds[of] ?? null });
  await wire(root, async () => {
    const of = mine.net || null;
    try {
      return await ask(of);
    } catch (err) {
      // A net that is no half of a pair still leaves the pairs to choose from.
      if (!of) throw err;
      const report = await ask(null);
      report.notes.unshift(`${err}. This is ${lineName(report)} instead.`);
      return report;
    }
  }, paint);
}
