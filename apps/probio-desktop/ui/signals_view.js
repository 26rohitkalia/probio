/**
 * Signals: one net, what it passes from pad to pad, and its verdict from three sides. Each side is a view of its
 * own with its own questions. This one keeps them on the same net and evaluates the others in turn.
 */

import { ASPECTS } from './instrument_catalog.js';
import { emptyCard, escapeHtml } from './instrument_kit.js';
import { renderCrosstalk } from './crosstalk_view.js';
import { lineName, renderImpedance } from './impedance_view.js';
import { renderMemory } from './memory_view.js';
import { renderPairs } from './pair_view.js';
import { renderWaveform } from './waveform_view.js';

const VIEWS = { line: renderImpedance, wave: renderWaveform, xtalk: renderCrosstalk, pair: renderPairs, mem: renderMemory };
const ASK = {
  line: (api, net) => api.judgeImpedance({ net }),
  wave: (api, net) => api.judgeWaveform({ net, seriesOhm: null }),
  xtalk: (api, net) => api.judgeCrosstalk({ net, tried: [] }),
  pair: (api, net) => api.judgePairs({ net }),
  mem: (api, net) => api.judgeMemory({ part: null, net }),
};
const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const LEVEL = { good: 'Pass', risky: 'Warning', bad: 'Fail', open: 'Undetermined' };
const mm = (v) => `${+v.toFixed(1)} mm`;

/** Width of a track in the strip: longer ones are wider, and short ones can still be read. */
export const shareOf = (length, all) => Math.max(1, Math.round((100 * length) / Math.max(all, 1e-9)));

/** The elements between the pads, as a strip. */
export function pathHtml(path) {
  const all = path.reduce((sum, e) => sum + (e.kind === 'track' ? e.mm : 0), 0);
  const cell = (e, i) => {
    const what = {
      pad: [e.name, ''],
      series: [e.name, 'in series'],
      track: [e.ohm == null ? 'No plane' : `${Math.round(e.ohm)} Ω`, `${e.name} · ${mm(e.mm)}`],
      via: ['Via', e.stub_mm >= 0.05 ? `Stub ${mm(e.stub_mm)}` : ''],
    }[e.kind];
    const title = e.kind === 'via' ? `Via, ${e.name}` : `${what[0]}${what[1] ? `, ${what[1]}` : ''}`;
    const isOff = e.kind === 'track' && e.ohm == null;
    return `<button type="button" class="path-${e.kind}${isOff ? ' off' : ''}" data-step="${i}" title="${escapeHtml(title)}. Show on the board"${e.kind === 'track' ? ` style="flex-grow:${shareOf(e.mm, all)}"` : ''}><b>${escapeHtml(what[0])}</b><span>${escapeHtml(what[1])}</span></button>`;
  };
  return path.map(cell).join('');
}

export async function renderSignals(root, state, api, { title, net, aspect }) {
  if (!api.hasBoard()) {
    root.innerHTML = emptyCard(title, 'This works from the layout. Save a board with tracks next to the schematic, and it is read by itself.');
    return;
  }
  const project = state.projectPath || state.projectTitle;
  if (state.signals?.of !== project) state.signals = { of: project, net: null, partner: null, aspect: 'line' };
  const mine = state.signals;
  if (aspect) mine.aspect = aspect;
  root.innerHTML = `<div class="signal-view">
    <div class="signal-head">
      <h3><span>${title}</span><span class="mono" id="sg-name"></span></h3>
      <div class="signal-path" id="sg-path" role="group" aria-label="From pad to pad"></div>
      <div class="signal-tabs" role="tablist" aria-label="Verdicts">${ASPECTS.map((a) => `<button type="button" role="tab" id="sg-tab-${a.kind}" data-aspect="${a.kind}" title="${escapeHtml(a.desc)}"><span>${a.name}</span><i></i></button>`).join('')}</div>
    </div>
    <div class="signal-body" role="tabpanel"></div></div>`;
  const body = root.querySelector('.signal-body');
  const tabs = [...root.querySelectorAll('[data-aspect]')];
  /** Answers for the net that is shown, by side. A side that has none yet is asked when it is opened. */
  let answers = {};
  let turn = 0;
  const isHere = () => root.contains(body);

  const mark = (kind, level, text) => {
    const [tab, sign] = [root.querySelector(`#sg-tab-${kind}`), root.querySelector(`#sg-tab-${kind} i`)];
    sign.className = level == null ? '' : `step-badge ${TONE[level] ?? ''}`;
    sign.textContent = text ?? (level == null ? '' : LEVEL[level]);
    tab.classList.toggle('none', level === 'none');
  };
  const paintPath = (path) => {
    root.querySelector('#sg-path').innerHTML = pathHtml(path);
    root.querySelectorAll('[data-step]').forEach((b) => b.addEventListener('click', () => {
      const e = path[b.dataset.step];
      api.showPlace(e.at, e.layer);
    }));
  };
  const keep = (kind, answer) => {
    answers[kind] = answer;
    const r = kind === 'line' ? answer[0] : answer;
    mark(kind, r.verdict);
    if (kind === 'line') {
      paintPath(r.path ?? []);
      if (r.partner) mine.partner = r.partner;
      root.querySelector('#sg-name').textContent = lineName(r);
    }
  };

  /** The sides that were not asked, one after the other. Whatever the user starts comes first. */
  const askOthers = async (of) => {
    const now = ++turn;
    for (const { kind } of ASPECTS) {
      if (answers[kind]) continue;
      mark(kind, 'open', '…');
      try {
        const answer = await ASK[kind](api, of);
        if (now !== turn || !isHere()) return;
        keep(kind, answer);
      } catch (err) {
        if (now !== turn || !isHere()) return;
        const why = String(err);
        mark(kind, 'none', /not half of a pair|No pair/.test(why) ? 'Not a pair' : /no memory|No memory/.test(why) ? 'Not memory' : /is half of a pair/.test(why) ? 'See pairs' : 'No answer');
      }
    }
  };

  const open = (kind, wanted) => {
    turn += 1; // what was asked in the background has no place to go any more
    mine.aspect = kind;
    tabs.forEach((t) => {
      const is = t.dataset.aspect === kind;
      t.setAttribute('aria-selected', String(is));
      t.tabIndex = is ? 0 : -1;
    });
    const place = document.createElement('div');
    place.setAttribute('aria-labelledby', `sg-tab-${kind}`);
    body.replaceChildren(place);
    const name = ASPECTS.find((a) => a.kind === kind).name;
    return VIEWS[kind](place, state, api, {
      title: name,
      net: wanted,
      seed: answers[kind],
      onStart: () => { turn += 1; },
      onAnswer: (answer) => {
        if (!place.isConnected) return;
        const r = kind === 'line' ? answer[0] : answer;
        if (r.net !== mine.net && r.net !== mine.partner) {
          answers = {};
          paintPath([]);
        } else if (answer !== answers[kind]) {
          // Another question about the same net, such as a width that is tried, may change every answer.
          answers = {};
        }
        Object.assign(mine, { net: r.net, partner: r.partner ?? null });
        root.querySelector('#sg-name').textContent = lineName(r);
        keep(kind, answer);
        askOthers(r.net);
      },
    });
  };

  tabs.forEach((t, i) => {
    t.addEventListener('click', () => open(t.dataset.aspect, mine.net ?? undefined));
    t.addEventListener('keydown', (e) => {
      const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
      if (!step) return;
      e.preventDefault();
      const next = tabs[(i + step + tabs.length) % tabs.length];
      next.focus();
      next.click();
    });
  });
  await open(mine.aspect, net ?? mine.net ?? undefined);
}
