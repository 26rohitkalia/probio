/** Design Review: what the simulation and every tool for the layout say about the board, worst first. */

import { countToAct } from './checks.js';
import { badge, card, escapeHtml, verdict, wire } from './instrument_kit.js';

/** Areas in the order they are judged, the quick ones first, and the tool behind each. */
const AREAS = [
  ['pairs', 'Differential Pairs', 'pair'], ['crosstalk', 'Crosstalk', 'xtalk'], ['emissions', 'Radiated Emissions', 'emc'],
  ['heat', 'Board Temperature', 'heat'], ['switching', 'Switching Loop', 'switching'], ['supplies', 'Supply Impedance', 'pdn'],
];
const TOOL = Object.fromEntries(AREAS.map(([area, name, kind]) => [area, { name, kind }]));
const RANK = { bad: 0, risky: 1, open: 2, good: 3 };
const LEVEL = { bad: ['err', 'Problem'], risky: ['warn', 'Risk'], open: ['', 'Can’t tell'], good: ['ok', 'Fine'] };

/** Everything in one list: failed limits and findings of the run, then the layout. */
export function reviewRows({ findings = [], limits = [], areas = [] }) {
  const failed = limits.filter(([, r]) => r && !r.pass).map(([l]) => ({ verdict: 'bad', from: 'Limits', headline: `${l.name} is outside its limit`, because: '', todo: '' }));
  const found = findings.filter((f) => f.severity !== 'INFO').map((f) => ({
    verdict: f.severity === 'ERROR' ? 'bad' : 'risky', from: 'Checks', part: f.reference, headline: `${f.reference}: ${f.headline}`, because: f.explanation, todo: f.fix,
  }));
  const judged = areas.flatMap((a) => a.judged.map((j) => ({ ...j, from: a.name, kind: TOOL[a.area].kind })));
  return [...failed, ...found, ...judged].sort((a, b) => RANK[a.verdict] - RANK[b.verdict]);
}

/** One badge and one sentence for all of it. */
export function reviewVerdict(rows, { simulated, hasBoard }) {
  const count = (v) => rows.filter((r) => r.verdict === v).length;
  const [bad, risky, open] = [count('bad'), count('risky'), count('open')];
  const risks = `${risky} ${risky === 1 ? 'risk' : 'risks'}`;
  const rest = [!simulated && 'the circuit was not simulated', !hasBoard && 'there is no board yet', open && `${open} could not be told`].filter(Boolean).join(', ');
  const but = rest ? `, but ${rest}` : '';
  if (bad) return ['err', `${bad} ${bad === 1 ? 'problem' : 'problems'}`, `${risky ? `And ${risks}. ` : ''}Start at the top`];
  if (risky) return ['warn', risks, `Nothing is certain to fail${but}`];
  if (rest) return ['', 'Nothing found', `Nothing found so far${but}`];
  return ['ok', 'Ready', 'Nothing found in what was checked'];
}

/** The review as text, for a pull request or an email. */
export function reviewText(title, rows, leftOut) {
  const line = (r) => `- **${LEVEL[r.verdict][1]}** ${r.headline} (${r.from})${[r.because, r.todo && `→ ${r.todo}`].filter(Boolean).map((t) => `\n  ${t}`).join('')}`;
  return [`# Design review of ${title}`, rows.map(line).join('\n'), leftOut.length ? `Not judged:\n${leftOut.map((t) => `- ${t}`).join('\n')}` : ''].filter(Boolean).join('\n\n');
}

let kept = null; // the last review, shown again as long as nothing has changed

const rowHtml = (r, i) => {
  const [tone, word] = LEVEL[r.verdict];
  return `<div class="linter-row" data-row="${i}" tabindex="0" role="button">
    <div class="linter-row-head"><span class="tag-flat ${tone}">${word}</span><span class="t-strong t-medium grow">${escapeHtml(r.headline)}</span><span class="t-dim">${escapeHtml(r.from)}</span></div>
    ${r.because ? `<div class="linter-row-body">${escapeHtml(r.because)}</div>` : ''}
    ${r.todo ? `<div class="linter-row-body linter-fix">${escapeHtml(r.todo)}</div>` : ''}
  </div>`;
};

export async function renderReview(root, state, api, { title }) {
  root.innerHTML = card(title, '',
    `<div class="inst-verdict" id="rv-verdict"></div>
     <div class="rv-list" id="rv-rows"></div>
     <details class="check-coverage hidden" id="rv-fine"><summary></summary><div></div></details>
     <details class="check-coverage hidden" id="rv-left"><summary></summary><div></div></details>
     <div class="inst-actions hidden" id="rv-done"><button type="button" class="btn-ghost" id="rv-copy">Copy as Text</button></div>
     <div class="inst-notes"><p>It covers what can be judged without asking you anything. Click a line to see the evidence, or to try a fix in its tool.</p></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const form = root.querySelector('.inst-form');
  const run = state.simSummary;
  const told = () => JSON.stringify(api.given.rows());

  const paint = (areas, isDone) => {
    const rows = reviewRows({ findings: run?.lint_findings, limits: run ? api.limits() : [], areas });
    const leftOut = areas.flatMap((a) => a.left_out.map((t) => `${a.name}: ${t}`));
    $('rv-verdict').innerHTML = isDone ? verdict(...reviewVerdict(rows, { simulated: !!run, hasBoard: api.hasBoard() })) : `${badge('', 'Judging')}<span>${countToAct(run?.lint_findings) ? 'The checks of the last run are below already' : 'The first answers are on their way'}</span>`;
    const shown = rows.filter((r) => r.verdict !== 'good');
    const fine = rows.filter((r) => r.verdict === 'good');
    $('rv-rows').innerHTML = shown.map((r) => rowHtml(r, rows.indexOf(r))).join('');
    const fold = (id, list, head, html) => {
      $(id).classList.toggle('hidden', !list.length);
      $(id).querySelector('summary').textContent = head;
      $(id).querySelector('div').innerHTML = html;
    };
    fold('rv-fine', fine, `Fine: ${fine.length}`, fine.map((r) => rowHtml(r, rows.indexOf(r))).join(''));
    fold('rv-left', leftOut, `Not judged: ${leftOut.length}`, leftOut.map((t) => `<div class="linter-row-body">${escapeHtml(t)}</div>`).join(''));
    root.querySelectorAll('[data-row]').forEach((el) => {
      const r = rows[Number(el.dataset.row)];
      const go = () => {
        if (r.kind) api.openInstrument(r.kind, { ...(r.part && { part: r.part }), ...((r.net || r.kind === 'crosstalk') && { net: r.net || '' }) });
        else if (r.part) api.showPart(r.part);
        else api.openLimits();
      };
      el.addEventListener('click', go);
      el.addEventListener('keydown', (e) => { if (e.key === 'Enter' || e.key === ' ') { e.preventDefault(); go(); } });
    });
    $('rv-done').classList.toggle('hidden', !isDone);
    $('rv-copy').onclick = () => api.copy(reviewText(state.projectTitle, rows, leftOut), $('rv-copy'));
  };

  let first = true;
  await wire(root, async ({ say, result }) => {
    const known = first && kept && kept.run === run && kept.board === api.boardHash() && kept.project === state.projectPath && kept.told === told() ? kept : null;
    first = false;
    if (known) return known.areas;
    const areas = [];
    const board = api.boardHash();
    paint(areas, false);
    result.classList.remove('hidden');
    for (const [i, [area, name]] of (api.hasBoard() ? AREAS : []).entries()) {
      say(`${name}, ${i + 1} of ${AREAS.length}…`);
      const answer = await api.reviewLayout(area).catch((err) => ({ area, name, judged: [], left_out: [String(err)] }));
      if (!form.isConnected) return areas; // left: the rest is not worth the work
      areas.push(answer);
      paint(areas, false);
    }
    kept = { run, board, project: state.projectPath, told: told(), areas };
    return areas;
  }, (areas) => paint(areas, true));
}
