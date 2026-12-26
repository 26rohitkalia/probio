/** Design Review: every finding of the simulation and the layout tools in one list, most severe first. */

import { countToAct } from './checks.js';
import { asFinding, askReason, byRank, findingKey, compareWithKept, keepReview, LEVEL } from './findings.js';
import { badge, card, escapeHtml, verdict, wire } from './instrument_kit.js';

/** Areas in the order they are evaluated, the quick ones first, and the tool behind each. */
const AREAS = [
  ['distances', 'Creepage and Clearance', 'given'],
  ['pairs', 'Differential Pairs', 'pair'], ['crosstalk', 'Crosstalk', 'xtalk'], ['emissions', 'Radiated Emissions', 'emc'],
  ['heat', 'Board Temperature', 'heat'], ['switching', 'Switching Loop', 'switching'], ['supplies', 'Supply Impedance', 'pdn'],
];
/** What the distances are held against. Without one of them there is no rule to write. */
const DISTANCES = ['isolation_creepage_mm', 'isolation_clearance_mm', 'working_creepage_mm', 'working_clearance_mm'];
const TOOL = Object.fromEntries(AREAS.map(([area, name, kind]) => [area, { name, kind }]));

/** Everything in one list: failed limits and findings of the run, then the layout. */
export function reviewRows({ findings = [], limits = [], areas = [] }) {
  const failed = limits.filter(([, r]) => r && !r.pass).map(([l]) => ({ verdict: 'bad', from: 'Limits', headline: `${l.name} is outside its limit`, because: '', todo: '' }));
  const found = findings.filter((f) => f.severity !== 'INFO').map((f) => ({
    verdict: f.severity === 'ERROR' ? 'bad' : 'risky', from: 'Checks', part: f.reference, place: f.place, headline: `${f.reference}: ${f.headline}`, because: f.explanation, todo: f.fix,
  }));
  const judged = areas.flatMap((a) => a.judged.map((j) => ({ ...j, ...(j.way && { place: j.way.points[0].at }), from: TOOL[a.area].name, kind: TOOL[a.area].kind })));
  return [...failed, ...found, ...judged].sort(byRank);
}

/** One badge and one sentence for all of it. */
export function reviewVerdict(rows, { simulated, hasBoard }) {
  const count = (v) => rows.filter((r) => r.verdict === v).length;
  const [bad, risky, open] = [count('bad'), count('risky'), count('open')];
  const some = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`;
  const gaps = [!simulated && 'Circuit not simulated.', !hasBoard && 'No board file.', open && `${open} undetermined.`].filter(Boolean).join(' ');
  if (bad) return ['err', some(bad, 'problem'), [risky && `${some(risky, 'risk')}.`, gaps].filter(Boolean).join(' ')];
  if (risky) return ['warn', some(risky, 'risk'), ['No confirmed problems.', gaps].filter(Boolean).join(' ')];
  if (gaps) return ['', 'Incomplete', gaps];
  return ['ok', 'Pass', 'No findings in the areas evaluated.'];
}

/** The review as text, for a pull request or an email. */
export function reviewText(title, rows, leftOut, accepted = []) {
  const line = (r) => `- **${LEVEL[r.verdict][1]}** ${r.headline} (${r.from})${[r.because, r.todo && `→ ${r.todo}`].filter(Boolean).map((t) => `\n  ${t}`).join('')}`;
  return [
    `# Design review: ${title}`, rows.map(line).join('\n'),
    accepted.length ? `Accepted:\n${accepted.map((r) => `- ${r.headline} (${r.from}): ${r.reason}`).join('\n')}` : '',
    leftOut.length ? `Not evaluated:\n${leftOut.map((t) => `- ${t}`).join('\n')}` : '',
  ].filter(Boolean).join('\n\n');
}

let kept = null; // the last review, shown again as long as nothing has changed

const rowHtml = (r, { n = null, tags = [], actions = '' } = {}) => {
  const [tone, word] = LEVEL[r.verdict];
  return `<div class="linter-row" data-row="${escapeHtml(findingKey(r))}" tabindex="0" role="button">
    <div class="linter-row-head">${n ? `<span class="pin-no ${tone}">${n}</span>` : ''}<span class="tag-flat ${tone}">${word}</span><span class="t-strong t-medium grow">${escapeHtml(r.headline)}</span>${tags.map((t) => `<span class="tag-flat">${escapeHtml(t)}</span>`).join('')}<span class="t-dim">${escapeHtml(r.from)}</span></div>
    ${r.because ? `<div class="linter-row-body">${escapeHtml(r.because)}</div>` : ''}
    ${r.todo ? `<div class="linter-row-body linter-fix">${escapeHtml(r.todo)}</div>` : ''}
    ${r.reason ? `<div class="linter-row-body linter-fix">${r.changed ? 'Changed since it was accepted: ' : 'Reason: '}${escapeHtml(r.reason)}</div>` : ''}
    ${actions}
  </div>`;
};
const button = (name, text) => `<button type="button" class="btn-ghost btn-small" data-do="${name}">${text}</button>`;
const actions = (...list) => `<div class="finding-actions">${list.join('')}</div>`;

/** Seconds that each area took the last time, for the time that is left. */
const TIMES_KEY = 'probio.reviewTimes';
function readTimes(project) {
  try {
    const known = JSON.parse(localStorage.getItem(TIMES_KEY));
    return known?.project === project ? known.seconds : {};
  } catch (_) { return {}; }
}
function writeTimes(project, seconds) {
  try { localStorage.setItem(TIMES_KEY, JSON.stringify({ project, seconds })); } catch (_) {}
}

/** Whether the review that is shown is of the last run and the board as it is. */
export const reviewIsCurrent = (state, api) => !kept || (kept.run === state.simSummary && kept.board === api.boardHash());

export async function renderReview(root, state, api, { title }) {
  const tried = api.fixes.tried();
  const withFixes = () => !!root.querySelector('#rv-with')?.checked;
  root.innerHTML = card(title, tried.count ? `<label class="inst-check"><input type="checkbox" id="rv-with" ${state.reviewWithFixes ? 'checked' : ''} /><span>With ${tried.count} collected layout fix${tried.count === 1 ? '' : 'es'}</span></label>` : '',
    `<div class="inst-verdict" id="rv-verdict"></div>
     <div class="rv-change hidden" id="rv-change"></div>
     <div class="rv-list" id="rv-rows"></div>
     <details class="check-coverage hidden" id="rv-gone"><summary></summary><div></div></details>
     <details class="check-coverage hidden" id="rv-accepted"><summary></summary><div></div></details>
     <details class="check-coverage hidden" id="rv-fine"><summary></summary><div></div></details>
     <details class="check-coverage hidden" id="rv-left"><summary></summary><div></div></details>
     <div class="inst-actions hidden" id="rv-done"><button type="button" class="btn-ghost" id="rv-copy">Copy as Text</button><button type="button" class="btn-ghost hidden" id="rv-rules" title="Writes the required creepage and clearance to the custom rules of the board, so KiCad’s own check applies them">Write Distances to KiCad Rules</button></div>
     <div class="inst-notes"><p>Covers everything that needs no input. Select a finding for its evidence and possible fixes.</p></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const form = root.querySelector('.inst-form');
  const run = state.simSummary;
  const told = () => JSON.stringify([api.given.rows(), withFixes() && tried]);
  root.querySelector('#rv-with')?.addEventListener('change', () => { state.reviewWithFixes = withFixes(); form.requestSubmit(); });
  let latest = 0;

  const paint = async (areas, isDone, change = null, isStopped = false) => {
    const mine = ++latest;
    const isTrial = withFixes();
    const all = reviewRows({ findings: run?.lint_findings, limits: run ? api.limits() : [], areas });
    const stands = await api.findingStandings(all.map(asFinding)).catch(() => []);
    if (mine !== latest || !form.isConnected) return;
    const rows = all.map((r, i) => ({ ...r, ...stands[i] }));
    const shown = rows.filter((r) => r.verdict !== 'good' && (!r.reason || r.changed));
    const accepted = rows.filter((r) => r.verdict !== 'good' && r.reason && !r.changed);
    const fine = rows.filter((r) => r.verdict === 'good');
    const leftOut = areas.flatMap((a) => a.left_out.map((t) => `${TOOL[a.area].name}: ${t}`));
    $('rv-verdict').innerHTML = isDone ? verdict(...reviewVerdict(shown, { simulated: !!run, hasBoard: api.hasBoard() })) : isStopped ? verdict('', 'Stopped', `${areas.length} of ${AREAS.length} layout areas evaluated.`) : `${badge('', 'Evaluating')}<span>${countToAct(run?.lint_findings) ? 'The simulation has findings. Evaluating the layout.' : 'Evaluating the layout.'}</span>`;
    const tags = (r) => [change?.fresh.has(findingKey(r)) && 'New', change?.worse.has(findingKey(r)) && 'Worse', r.changed && 'Changed'].filter(Boolean);
    $('rv-rows').innerHTML = shown.map((r, i) => rowHtml(r, { n: isDone && !isTrial && i + 1, tags: tags(r), actions: isDone ? actions(...(isTrial ? [] : [button('show', 'Show')]), button('accept', 'Accept…')) : '' })).join('');
    const fold = (id, list, head, html) => {
      $(id).classList.toggle('hidden', !list.length);
      $(id).querySelector('summary').textContent = head;
      $(id).querySelector('div').innerHTML = html;
    };
    const gone = change?.resolved ?? [];
    const counts = change && [[change.fresh.size, 'new'], [change.worse.size, 'worse'], [gone.length, 'resolved']].filter(([n]) => n).map(([n, what]) => `${n} ${what}`);
    $('rv-change').classList.toggle('hidden', !counts?.length);
    $('rv-change').textContent = counts?.length ? `${isTrial ? 'Compared with the design without them' : 'Since the previous review'}: ${counts.join(', ')}.` : '';
    fold('rv-gone', gone, `Resolved: ${gone.length}`, gone.map((r) => `<div class="linter-row-body">${escapeHtml(r.headline)} (${escapeHtml(r.from)})</div>`).join(''));
    fold('rv-accepted', accepted, `Accepted: ${accepted.length}`, accepted.map((r) => rowHtml(r, { actions: actions(button('withdraw', 'Withdraw')) })).join(''));
    fold('rv-fine', fine, `Pass: ${fine.length}`, fine.map((r) => rowHtml(r)).join(''));
    fold('rv-left', leftOut, `Not evaluated: ${leftOut.length}`, leftOut.map((t) => `<div class="linter-row-body">${escapeHtml(t)}</div>`).join(''));
    // Pins show the board as it is.
    if (isDone && !isTrial) api.findings.set(shown);

    const settle = async (r, reason) => {
      try { await api.acceptFinding(asFinding(r), reason); } catch (err) { api.warn(String(err)); return; }
      await paint(areas, isDone, change);
    };
    root.querySelectorAll('[data-row]').forEach((el) => {
      const r = rows.find((one) => findingKey(one) === el.dataset.row);
      const go = () => api.openFinding(r);
      el.addEventListener('click', go);
      el.addEventListener('keydown', (e) => { if (e.target === el && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); go(); } });
      const line = el.querySelector('.finding-actions');
      line?.querySelectorAll('[data-do]').forEach((b) => b.addEventListener('click', (e) => {
        e.stopPropagation();
        if (b.dataset.do === 'show') api.findings.select(shown.indexOf(r) + 1);
        else if (b.dataset.do === 'withdraw') settle(r, '');
        else askReason(line, (reason) => settle(r, reason), () => paint(areas, isDone, change));
      }));
    });
    $('rv-done').classList.toggle('hidden', !isDone);
    $('rv-rules').classList.toggle('hidden', !isDone || !state.projectPath || !DISTANCES.some((k) => api.given.get({}, k) != null) || !areas.some((a) => a.area === 'distances' && a.judged.length));
    $('rv-rules').onclick = () => api.writeDistanceRules();
    $('rv-copy').onclick = () => api.copy(reviewText(state.projectTitle, shown, leftOut, accepted), $('rv-copy'));
  };

  let first = true;
  await wire(root, async ({ say, result, left, isStopped }) => {
    const known = first && kept && kept.run === run && kept.board === api.boardHash() && kept.project === state.projectPath && kept.told === told() ? kept : null;
    first = false;
    if (known) return known;
    const areas = [];
    const board = api.boardHash();
    paint(areas, false);
    result.classList.remove('hidden');
    const took = readTimes(state.projectPath);
    const spent = {};
    for (const [i, [area, name]] of (api.hasBoard() ? AREAS : []).entries()) {
      say(`${name}, ${i + 1} of ${AREAS.length}…`);
      left(AREAS.slice(i).reduce((sum, [a]) => sum + (took[a] ?? NaN), 0));
      const began = performance.now();
      const answer = await api.reviewLayout(area, withFixes() ? { crosstalk: tried.crosstalk, emissions: tried.emissions } : null).catch((err) => ({ area, name, judged: [], left_out: [String(err)], failed: true }));
      if (!form.isConnected) return { areas }; // left: the rest is not worth the work
      if (isStopped()) return { areas, isStopped: true };
      spent[area] = (performance.now() - began) / 1000;
      areas.push(answer);
      paint(areas, false);
    }
    if (api.hasBoard()) writeTimes(state.projectPath, spent);
    const rows = reviewRows({ findings: run?.lint_findings, limits: run ? api.limits() : [], areas });
    const sources = [...(run ? ['Checks', 'Limits'] : []), ...areas.filter((a) => !a.failed).map((a) => TOOL[a.area].name)];
    const change = (withFixes() ? compareWithKept : keepReview)(localStorage, state.projectPath || state.projectTitle, { rows, sources });
    kept = { run, board, project: state.projectPath, told: told(), areas, change };
    return kept;
  }, ({ areas, change, isStopped }) => paint(areas, !isStopped, change, isStopped));
}
