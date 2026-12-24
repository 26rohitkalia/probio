/** Another part in the place of one: what the shop says about it, and what it would do to the circuit. */

import { badge, card, emptyCard, escapeHtml, field, linkParts, option, parseEngNumber, partLink, select, table, verdict, wire } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const nameOf = (c) => c.part || c.reference;
/** What to ask about each kind of part: `[key, label, unit]`. */
const RATINGS = {
  R: [['watts', 'Rated power', 'W']],
  C: [['volts', 'Rated voltage', 'V'], ['ohms', 'Series resistance', 'Ω']],
  L: [['amps', 'Rated current', 'A'], ['ohms', 'Series resistance', 'Ω']],
};
const OTHERS = [['volts', 'Rated voltage', 'V'], ['amps', 'Rated current', 'A'], ['watts', 'Rated power', 'W']];
const kindOf = (name) => (/^(FB|L)\d/i.test(name) ? 'L' : /^[RC]\d/i.test(name) ? name[0].toUpperCase() : '');
export const ratingsOf = (name) => RATINGS[kindOf(name)] || OTHERS;

/** The answer in one badge and one sentence. */
export function judgeSubstitute(report, value, part) {
  const { changes, after, failed, stand_in: standIn } = report;
  if (failed) return ['err', 'No solution', `The circuit can’t be solved with ${value}: ${failed}`];
  const over = [['volts', 'V', 'voltage'], ['amps', 'A', 'current'], ['watts', 'W', 'power']]
    .find(([key]) => after[`most_${key}`] != null && after[key] > after[`most_${key}`]);
  if (over) return ['err', 'Don’t use', `It gets ${formatEngUnit(after[over[0]], over[1], 3)} and takes ${formatEngUnit(after[`most_${over[0]}`], over[1], 3)}.`];
  const lost = changes.limits.filter(([, was, is]) => was && !is);
  if (lost.length) return ['err', 'Don’t use', `${lost.map(([c]) => c.what).join(', ')} ${lost.length === 1 ? 'is no longer within its limit' : 'are no longer within their limits'}.`];
  const [problem] = changes.new_findings.filter((f) => f.severity === 'ERROR');
  if (problem) return ['err', 'Don’t use', `${problem.reference}: ${problem.headline}`];
  if (standIn) return ['warn', 'Can’t tell', `Probio has no model of ${value}, so this ran with a common part instead: ${standIn}.`];
  const [risk] = changes.new_findings.filter((f) => f.severity === 'WARNING');
  if (risk) return ['warn', 'Look closer', `${risk.reference}: ${risk.headline}`];
  const unknown = ratingsOf(part).filter(([key]) => key !== 'ohms' && after[`most_${key}`] == null).map(([, label]) => label.toLowerCase());
  if (unknown.length) return ['', 'Works so far', `Nothing gets worse, but its ${unknown.join(' and ')} ${unknown.length === 1 ? 'is' : 'are'} not known. Enter ${unknown.length === 1 ? 'it' : 'them'} to be sure.`];
  return ['ok', 'Fits', changes.voltages.length ? 'Nothing gets worse. A few voltages move, listed below.' : 'Nothing gets worse and no voltage moves.'];
}

export async function renderSubstitute(root, state, api, { title, part }) {
  const seen = new Set();
  const parts = (state.schematic?.components || [])
    .filter((c) => !c.dnp && !c.exclude_from_sim && !nameOf(c).startsWith('#') && /^(R|C|L|FB|D|Q|M|U|IC|T|LED)\d/i.test(nameOf(c)) && !seen.has(nameOf(c)) && seen.add(nameOf(c)))
    .sort((a, b) => nameOf(a).localeCompare(nameOf(b), undefined, { numeric: true }));
  if (!parts.length) { root.innerHTML = emptyCard(title, 'This circuit has no part to replace.'); return; }
  const first = parts.find((c) => nameOf(c) === part) ?? parts.find((c) => c.id === state.selectedComp?.id) ?? parts[0];
  const valueOf = (c) => state.valueOverrides?.get(c.id) ?? c.value;
  root.innerHTML = card(title,
    field('Replace', select('sw-part', parts.map((c) => option(nameOf(c), `${nameOf(c)}, ${valueOf(c)}`, c === first)).join('')))
      + '<label class="inst-field"><span>With</span><input id="sw-value" class="eng-input sw-value" placeholder="Value or part number" /></label>'
      + '<span id="sw-ratings" class="inst-field-set"></span>',
    `<div class="inst-verdict" id="sw-verdict"></div><div id="sw-load"></div><div id="sw-findings"></div><div id="sw-changes"></div><div class="inst-notes" id="sw-notes"></div>`);
  const at = (id) => root.querySelector(`#sw-${id}`);
  const chosen = () => parts.find((c) => nameOf(c) === at('part').value);
  const paint = () => {
    at('value').value = valueOf(chosen());
    at('ratings').innerHTML = ratingsOf(at('part').value).map(([key, label, unit]) => field(`${label}, ${unit}`, `<input id="sw-${key}" class="eng-input" placeholder="—" />`)).join('');
  };
  at('part').addEventListener('change', paint);
  paint();

  await wire(root, async () => {
    const name = at('part').value;
    const ask = { part: name, value: at('value').value.trim() };
    if (!ask.value) throw 'Enter the value or part number of the other part.';
    const missing = [];
    for (const [key, label] of ratingsOf(name)) {
      const text = at(key).value.trim();
      const v = text ? parseEngNumber(text, NaN) : null;
      if (Number.isNaN(v) || v < 0 || (v === 0 && key !== 'ohms')) throw `${label} must be a number above zero, or empty.`;
      if (v == null) { if (key !== 'ohms') missing.push(label.toLowerCase()); } else ask[key] = v;
    }
    return { ask, missing, was: valueOf(chosen()), report: await api.trySubstitute(ask) };
  }, ({ ask, missing, was, report }) => {
    const { before, after, changes } = report;
    at('verdict').innerHTML = verdict(...judgeSubstitute(report, ask.value, ask.part));
    const use = (load, key, unit) => {
      if (!load) return '—';
      const most = load[`most_${key}`];
      const is = formatEngUnit(load[key], unit, 3);
      return most ? `${is} of ${formatEngUnit(most, unit, 3)} ${load[key] > most ? badge('err', 'Over') : load[key] > 0.8 * most ? badge('warn', 'Close') : ''}` : `${is}, limit not given`;
    };
    at('load').innerHTML = table([escapeHtml(ask.part), escapeHtml(was), escapeHtml(ask.value)],
      [['Voltage', 'volts', 'V'], ['Current', 'amps', 'A'], ['Power', 'watts', 'W']].filter(([, key]) => ratingsOf(ask.part).some(([k]) => k === key)).map(([name, key, unit]) => [name, use(before, key, unit), use(after, key, unit)]));
    const finding = (f, gone) => `<li>${partLink(f.reference)} ${escapeHtml(f.headline)}${gone || !f.fix ? '' : ` <span class="t-dim">${escapeHtml(f.fix)}</span>`}</li>`;
    at('findings').innerHTML = [['New with it', changes.new_findings, false], ['Gone with it', changes.gone_findings, true]]
      .filter(([, list]) => list.length)
      .map(([head, list, gone]) => `<section class="sw-list"><h4>${head}</h4><ul>${list.map((f) => finding(f, gone)).join('')}</ul></section>`).join('');
    const limitRow = ([c, w, is]) => [escapeHtml(c.what), escapeHtml(c.before), `${escapeHtml(c.after)} ${is ? badge('ok', 'Pass') : badge(w ? 'err' : 'warn', w ? 'Fail' : 'Failed before')}`];
    const moved = [...changes.limits.map(limitRow), ...[...changes.voltages.slice(0, 12), ...changes.currents].map((c) => [c.what, c.before, c.after].map(escapeHtml))];
    at('changes').innerHTML = moved.length ? table(['What moves', escapeHtml(was), escapeHtml(ask.value)], moved) : '';
    at('notes').innerHTML = [
      missing.length && kindOf(ask.part) === 'R' && after?.most_watts != null ? 'Its rated power is not given, so it was judged by what a resistor of this size usually takes.' : '',
      'Compare the package, the pinout and the temperature range in the datasheet. They are not checked here.',
      kindOf(ask.part) === 'C' ? 'A ceramic capacitor also loses capacitance as its voltage goes up. Enter what is left at this voltage to check that.' : '',
    ].filter(Boolean).map((t) => `<p>${escapeHtml(t)}</p>`).join('');
    linkParts(at('findings'), api);
  }, { hint: 'Out of stock, or a cheaper one? Say what the other part is, and this runs the board with each and tells you what gets worse.' });
}
