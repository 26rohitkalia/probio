/** Board Temperature: which part or track gets hottest on the board, why, and what would cool it. */

import { FIGURES, readFigure, sayFigure } from './assumptions.js';
import { fixButtons, wireFixButtons } from './fix_list.js';
import { badge, card, escapeHtml, facts, field, linkParts, number, option, partLink, readNumber, select, shareBar, table, verdict, wire, withProgress } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const c = (v) => (v == null ? '—' : `${Math.round(v)} °C`);
const PARTS_SHOWN = 12;

export async function renderBoardHeat(root, state, api, { title, part }) {
  const { given } = api;
  /** Parts the user wants to fill in. */
  const asked = new Set(part ? [part] : []);
  const usual = (key) => given.get({}, key) ?? FIGURES[key].usual;
  root.innerHTML = card(title,
    field('Ambient', number('bt-air', sayFigure('air_c', usual('air_c')), 'Still air on both sides of the board. In a closed case it is warmer than outside'))
      + field('Junction limit', number('bt-limit', sayFigure('part_limit_c', usual('part_limit_c')), 'Highest temperature inside a part, from its datasheet')),
    `<div class="inst-verdict" id="bt-verdict"></div>
     <div class="inst-facts" id="bt-facts"></div>
     <div class="inst-actions" id="bt-show"></div>
     <div id="bt-fixes"></div>
     <div id="bt-parts"></div>
     <div class="inst-actions" id="bt-more"></div>
     <div id="bt-tracks"></div>
     <div class="inst-notes" id="bt-notes"></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  let report = null;

  const views = (fixes) => {
    const top = Math.max(1, ...report.map.layers.map(([, v]) => v.reduce((a, b) => (b > a ? b : a), 0)));
    const same = { max: top };
    return {
      title: 'Board temperature',
      span: 40,
      ends: [`Air, ${c(report.air_c)}`, c(report.air_c + top)],
      note: 'Every layer on its own. All with the same colours.',
      options: [
        { label: 'Present layout', value: c(hottest()), map: report.map, at: report.middle ?? report.map.origin, layer: 0, ...same },
        ...fixes.map((f) => ({ label: f.text, value: c(f.c), map: f.map, outline: f.outline, layer: f.layer, at: report.middle ?? f.outline[0][0], ...same })),
      ],
    };
  };
  const hottest = () => {
    const p = report.parts[0];
    return Math.max(p?.inside_c ?? p?.board_c ?? -Infinity, report.tracks[0]?.c ?? -Infinity);
  };

  /** Take what was typed as the heat of a part. Empty goes back to the simulation. */
  const take = async (input) => {
    const watts = readFigure('watts', input.value);
    input.setAttribute('aria-invalid', String(watts === undefined));
    if (watts === undefined) return;
    asked.delete(input.dataset.watts);
    await given.say({ part: input.dataset.watts }, { watts });
    root.querySelector('.inst-form').requestSubmit();
  };

  const paint = (r, fixes) => {
    report = r;
    $('bt-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    $('bt-facts').innerHTML = facts([
      ['Total dissipation', formatEngUnit(r.watts, 'W', 2)],
      ['In copper', formatEngUnit(r.copper_watts, 'W', 2)],
      ...(r.map ? [['Hottest', c(hottest())]] : []),
    ]);
    $('bt-show').innerHTML = r.map ? '<button type="button" class="btn-ghost" data-show>Show on Board</button>' : '';
    root.querySelector('[data-show]')?.addEventListener('click', () => api.showLoop(views(fixes ?? []), 0));

    const isHot = r.verdict === 'risky' || r.verdict === 'bad';
    const options = fixes?.length ? views(fixes).options : [];
    const offered = (fixes ?? []).map((f, i) => ({ kind: 'heat', from: 'Board Temperature', text: f.text, was: c(hottest()), will: c(f.c), place: options[i + 1] && { at: options[i + 1].at, layer: options[i + 1].layer } }));
    $('bt-fixes').innerHTML = !isHot ? ''
      : !fixes ? '<p class="inst-note">Evaluating cooling options…</p>'
        : fixes.length ? table(['Change', 'Hottest', '', ''], fixes.map((f, i) => [
          `<span class="t-ink">${escapeHtml(f.text)}</span>`,
          `${c(hottest())} → <span class="t-ink">${c(f.c)}</span>`,
          badge(TONE[f.verdict], f.verdict === 'good' ? 'Pass' : f.verdict === 'risky' ? 'Near limit' : 'Over limit'),
          fixButtons(api, offered[i], i, `<button type="button" class="btn-ghost btn-small" data-try="${i + 1}">Try</button>`),
        ])) : r.map ? '<p class="inst-note">Vias and more copper were tried. They make little difference here, or there is no room.</p>' : '';
    wireFixButtons($('bt-fixes'), api, offered);
    root.querySelectorAll('[data-try]').forEach((b) => b.addEventListener('click', () => api.showLoop(views(fixes), Number(b.dataset.try))));

    const heatOf = (p) => `<input class="eng-input" data-watts="${escapeHtml(p.part)}" value="${p.watts == null ? '' : formatEngUnit(p.watts, 'W', 2)}" placeholder="Not known" title="Heat of ${escapeHtml(p.part)}. Clear it to go back to the simulation" aria-label="Heat of ${escapeHtml(p.part)}" />`;
    const known = r.parts.slice(0, PARTS_SHOWN);
    // Chips that nobody knows come right after what is known, to be filled in.
    const open = r.unknown.map((name) => ({ part: name, watts: null }));
    const listed = new Set([...r.parts.map((p) => p.part), ...r.unknown]);
    // Those the user wants to fill in, which gave off nothing that matters.
    for (const name of asked) if (!listed.has(name)) { open.unshift({ part: name, watts: null }); listed.add(name); }
    $('bt-parts').innerHTML = known.length || open.length ? table(['Part', 'Heat', 'Board under it', 'Inside it', 'Of its limit'], [...known, ...open].map((p) => [
      partLink(p.part), `${heatOf(p)}${p.is_given ? ` ${badge('', 'Yours')}` : ''}`,
      p.watts == null ? '—' : p.board_c == null ? 'Stands free' : c(p.board_c),
      p.watts == null ? '—' : p.inside_c == null ? 'Package not known' : c(p.inside_c),
      p.inside_c == null ? '' : shareBar((p.inside_c - r.air_c) / (p.limit_c - r.air_c)),
    ])) : '';
    linkParts($('bt-parts'), api);
    const others = (state.schematic?.components ?? []).map((k) => k.part ?? k.reference).filter((n) => !listed.has(n) && !n.startsWith('#'));
    $('bt-more').innerHTML = others.length ? select('bt-add', [option('', 'Set the dissipation of another part…', true), ...[...new Set(others)].sort((a, b) => a.localeCompare(b, undefined, { numeric: true })).map((n) => option(n, n))].join('')) : '';
    root.querySelector('#bt-add')?.addEventListener('change', (e) => {
      asked.add(e.target.value);
      const wanted = e.target.value;
      paint(r, fixes);
      [...$('bt-parts').querySelectorAll('[data-watts]')].find((i) => i.dataset.watts === wanted)?.focus();
    });
    $('bt-parts').querySelectorAll('[data-watts]').forEach((i) => {
      i.addEventListener('change', () => take(i));
      i.addEventListener('focus', () => i.select());
    });
    $('bt-tracks').innerHTML = r.tracks.length ? table(['Track', 'Layer', 'Width', 'Current', 'Gets to'], r.tracks.map((t) => [
      escapeHtml(t.net), escapeHtml(t.layer), `${t.width} mm`, formatEngUnit(t.amps, 'A', 2), c(t.c),
    ])) : '';
    $('bt-notes').innerHTML = [
      !state.simSummary && 'No simulation yet. Only entered dissipation is counted.',
      r.parts.length > known.length && `${r.parts.length - known.length} more parts stay cooler.`,
      'Solved through every copper layer, the vias and the laminate, in still air. Air and copper change with the temperature, and that is counted.',
      'Expected error: about 15 % of the temperature rise. Fans and enclosures are not modelled. Set the air temperature to that inside the enclosure.',
    ].filter(Boolean).map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  };

  await wire(root, async ({ say, result }) => {
    const [air, limit] = [readNumber(root, 'bt-air', 'The air'), readNumber(root, 'bt-limit', 'The limit')];
    // The usual needs no word in the project.
    const own = (key, v) => (v === usual(key) ? null : { [key]: v === FIGURES[key].usual ? null : v });
    const changed = { ...own('air_c', air), ...own('part_limit_c', limit) };
    if (Object.keys(changed).length) await given.say({}, changed);
    report = null;
    const fixes = await withProgress(root, 'sim-progress', (p) => p.task === 'Board Temperature' && !p.done && !report && say(p.detail),
      () => withProgress(root, 'board-heat', (r) => { result.classList.remove('hidden'); paint(r, null); say(''); }, () => api.runBoardHeat()));
    if (!report) throw 'The board could not be solved.';
    return fixes;
  }, (fixes) => paint(report, fixes));
}
