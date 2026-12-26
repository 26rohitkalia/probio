/** Differential Pairs: whether USB, Ethernet and the like are routed as they should be, and the eye at the far end. */

import { PAIR_KINDS } from './assumptions.js';
import { effectsButton, wireEffects } from './fix_effects.js';
import { badge, card, drawPlot, emptyCard, escapeHtml, facts, field, figure, option, seeded, select, table, verdict, VIAS, wire } from './instrument_kit.js';
import { lineName } from './impedance_view.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const LEVEL = { good: 'Pass', risky: 'Outside', bad: 'Fail', open: 'Undetermined' };
const percent = (v) => `${Math.round(v * 100)} %`;

export async function renderPairs(root, state, api, { title, net, seed, onStart, onAnswer }) {
  if (!api.hasBoard()) {
    root.innerHTML = emptyCard(title, 'This works from the layout. Save a board with tracks next to the schematic, and it is read by itself.');
    return;
  }
  const project = state.projectPath || state.projectTitle;
  if (state.pairs?.of !== project) state.pairs = { of: project, net: null };
  const mine = state.pairs;
  if (net) {
    if (net !== mine.net) mine.in3d = false;
    mine.net = net;
  }
  root.innerHTML = card(title,
    field('Pair', select('dp-net', option('', 'Most critical on the board', true)))
    + field('Carries', select('dp-kind', option('', 'By its names and parts', true) + PAIR_KINDS.map(([k, name]) => option(k, name)).join('')))
    + field('Cable at the far end', '<span class="file-pick"><button type="button" class="btn-ghost btn-small" id="dp-cable" title="Touchstone file (.s2p, .s4p) of the cable or connector. The eye includes it">Add File…</button><button type="button" class="btn-ghost btn-small hidden" id="dp-cable-off" aria-label="Remove the cable">Remove</button></span>')
    + field('Vias', select('dp-vias', VIAS)),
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

  $('dp-net').addEventListener('change', () => { Object.assign(mine, { net: $('dp-net').value, in3d: false }); again(); });
  $('dp-vias').addEventListener('change', () => { Object.assign(mine, { net: shown?.net ?? mine.net, in3d: $('dp-vias').value === '3d' }); again(); });
  $('dp-kind').addEventListener('change', async () => {
    if (!shown) return;
    mine.net = shown.net;
    const carries = $('dp-kind').value || null;
    // It may have been said about the other half.
    if (!carries) await api.given.say({ net: shown.partner }, { carries });
    await api.given.say({ net: shown.net }, { carries });
    again();
  });

  const sayCable = async (file) => {
    await api.given.say({ net: shown.partner }, { cable_file: null });
    await api.given.say({ net: shown.net }, { cable_file: file });
    mine.net = shown.net;
    again();
  };
  $('dp-cable').addEventListener('click', async () => {
    if (!shown) return;
    try {
      const file = await api.pickCableFile();
      if (file && root.contains($('dp-cable'))) await sayCable(file);
    } catch (err) {
      api.warn(String(err));
    }
  });
  $('dp-cable-off').addEventListener('click', () => shown && sayCable(null));

  const paint = (r) => {
    shown = r;
    mine.net = r.net;
    $('dp-net').innerHTML = r.pairs.map((p) => option(p.net, lineName(p), p.net === r.net)).join('');
    const guess = $('dp-kind').options[0];
    guess.textContent = r.is_kind_guess ? `${r.kind_name}?` : 'By its names and parts';
    $('dp-kind').value = r.is_kind_guess ? '' : r.kind;

    const windows = r.vias.map((v) => v.window).filter(Boolean);
    mine.in3d = windows.length > 0;
    $('dp-vias').value = mine.in3d ? '3d' : '';
    $('dp-vias').disabled = !r.vias.length;
    const lost = Math.max(...windows.map((w) => w.loss_db?.[1] ?? -1));

    const cable = r.cable_file;
    $('dp-cable').textContent = cable ? cable.split(/[\\/]/).pop() : 'Add File…';
    $('dp-cable-off').classList.toggle('hidden', !cable);

    $('dp-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    $('dp-facts').innerHTML = r.checks.length ? facts([
      ['Carries', `${r.kind_name}${r.is_kind_guess ? '?' : ''}`],
      ['Side by side', percent(r.together)],
      ['Skew', `${Math.round(r.skew_ps)} ps`],
      ['Mode conversion', r.common == null ? '' : r.common < 0.005 ? 'Below 1 %' : percent(r.common)],
      ...(lost < 0 ? [] : [['Lost in a via at 10 GHz', `Up to ${lost.toFixed(1)} dB`]]),
    ]) : '';
    $('dp-checks').innerHTML = r.checks.length ? table(['', 'Here', 'Asked for', '', '', ''], r.checks.map((c, i) => [
      `<span class="t-ink">${c.name}</span>`, `<span class="t-ink">${escapeHtml(c.value)}</span>`, c.limit ? escapeHtml(c.limit) : '—',
      badge(TONE[c.verdict], LEVEL[c.verdict]), escapeHtml(c.text),
      c.at ? `<button type="button" class="btn-ghost btn-small" data-place="${i}">Show</button>` : '',
    ])) : '';
    root.querySelectorAll('[data-place]').forEach((b) => b.addEventListener('click', () => api.showPlace(...r.checks[b.dataset.place].at)));
    $('dp-fixes').innerHTML = r.fixes.length ? table(['Change', ''], r.fixes.map((f, i) => [
      `<span class="t-ink">${escapeHtml(f.text)}</span>`,
      `<span class="fix-buttons"><button type="button" class="btn-ghost btn-small" data-try="${i}" title="Applies it in Probio only. ⌥↵ writes it to KiCad, ⌘Z reverts it">Try</button>${effectsButton(f, i)}</span>`,
    ])) : '';
    wireEffects(root, api, r.fixes);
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
      `<button type="button" class="btn-ghost btn-small" data-net="${escapeHtml(p.net)}">Show</button>`,
    ])) : '';
    root.querySelectorAll('[data-net]').forEach((b) => b.addEventListener('click', () => { Object.assign(mine, { net: b.dataset.net, in3d: false }); again(); }));
    $('dp-notes').innerHTML = r.notes.map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  };

  const ask = (of) => api.judgePairs({ net: of, in3d: Boolean(of && mine.in3d) });
  await wire(root, seeded({ seed, onStart, onAnswer }, async () => {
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
  }), paint);
}
