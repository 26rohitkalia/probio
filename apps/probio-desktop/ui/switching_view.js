/** Switching Loop: how far a regulator or half bridge may ring, the copper that causes it, and what helps. */

import { badge, card, emptyCard, escapeHtml, facts, field, linkParts, number, option, parseEngNumber, partLink, select, shareBar, table, verdict, wire, withProgress } from './instrument_kit.js';
import { fixButtons, wireFixButtons } from './fix_list.js';
import { formatEngUnit } from './scope_canvas.js';

const KIND = { step_down: 'step-down', step_up: 'step-up', half_bridge: 'half bridge' };
const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
const nh = (v) => `${v.toFixed(v < 10 ? 1 : 0)} nH`;
const between = ([a, b], unit) => {
  const show = (v) => (v < 10 ? +v.toFixed(1) : Math.round(v));
  return show(a) === show(b) ? `${show(a)} ${unit}` : `${show(a)} – ${show(b)} ${unit}`;
};

/** What was typed, in units of `scale`. Null if the field was left empty. */
function given(root, id, name, scale) {
  const text = root.querySelector(`#${id}`).value.trim();
  if (!text) return null;
  const v = parseEngNumber(text, NaN);
  if (!(v > 0)) throw `${name} must be a number above zero, or empty.`;
  return v / scale;
}

export async function renderSwitchingLoop(root, state, api, { title, part }) {
  const stages = await api.switchingStages().catch(() => []);
  if (!stages.length) {
    root.innerHTML = emptyCard(title, 'No switching regulator or half bridge was found on this schematic. One needs its switches, its inductor or load, and ground.');
    return;
  }
  const first = stages.find((s) => s.name === part) ?? stages[0];
  const typical = (id, hint, why) => number(id, '', why).replace('value=""', `value="" placeholder="${hint}"`);
  root.innerHTML = card(title,
    field('Stage', select('sw-stage', stages.map((s) => option(s.name, `${s.name} · ${KIND[s.kind]} on ${s.rail}`, s === first)).join('')))
      + field('Voltage', typical('sw-volts', 'not known', 'Voltage that is switched'))
      + field('Switches in', typical('sw-edge', 'typical', 'Rise time of the switch node, from the datasheet'))
      + field('Node capacitance', typical('sw-node', 'typical', 'Output capacitance of the switches together')),
    `<div class="inst-verdict" id="sw-verdict"></div>
     <div class="inst-facts" id="sw-facts"></div>
     <div class="inst-actions" id="sw-show"></div>
     <div id="sw-fixes"></div>
     <div id="sw-parts"></div>
     <div class="inst-notes" id="sw-notes"></div>`);
  const $ = (id) => root.querySelector(`#${id}`);
  const chosen = () => stages.find((s) => s.name === $('sw-stage').value);
  const fillVolts = () => { const { volts } = chosen(); $('sw-volts').value = volts == null ? '' : formatEngUnit(volts, 'V', 3); };
  fillVolts();
  $('sw-stage').addEventListener('change', () => { fillVolts(); root.querySelector('.inst-form').requestSubmit(); });

  let report = null;
  const loops = (fixes) => ({
    title: `Switching loop of ${report.stage.name}`,
    span: 22,
    options: [
      ...(report.copper ? [{ label: 'As it is', value: nh(report.copper.nanohenries), map: report.copper.map, at: report.copper.middle, layer: report.copper.map.layers[0]?.[0] ?? 0 }] : []),
      ...fixes.map((f) => ({ label: f.text, value: nh(f.nanohenries), map: f.map, outline: f.outline, layer: f.layer, at: report.copper?.middle ?? f.outline[0][0] })),
    ],
  });
  const paint = (r, fixes) => {
    report = r;
    const { copper, ringing, switches } = r;
    $('sw-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    $('sw-facts').innerHTML = facts([
      ...(copper ? [['Loop in copper', nh(copper.nanohenries)]] : []),
      ['Stay under', r.target_nh == null ? '' : nh(r.target_nh)],
      ...(ringing ? [['Highest voltage, estimate', between(ringing.peak_volts, 'V')], ['Rings at, estimate', between(ringing.megahertz, 'MHz')]] : []),
      ...(r.rating ? [[`${r.rating[1]} is made for`, `${r.rating[0]} V`]] : []),
      ...(r.snubber && r.verdict !== 'good' ? [['Snubber to start with', `${formatEngUnit(r.snubber[0], 'Ω', 2)} + ${formatEngUnit(r.snubber[1], 'F', 2)}`]] : []),
    ]);
    $('sw-show').innerHTML = copper ? '<button type="button" class="btn-ghost" data-show>Show on Board</button>' : '';
    root.querySelector('[data-show]')?.addEventListener('click', () => api.showLoop(loops(fixes ?? []), 0));

    const before = copper ? 1 : 0;
    const options = fixes?.length ? loops(fixes).options : [];
    const offered = (fixes ?? []).map((f, i) => ({ kind: 'switching', from: 'Switching Loop', text: f.text, was: copper ? nh(copper.nanohenries) : '—', will: nh(f.nanohenries), place: options[i + before] && { at: options[i + before].at, layer: options[i + before].layer } }));
    $('sw-fixes').innerHTML = !fixes ? (api.hasBoard() ? '<p class="inst-note">Trying changes to the layout…</p>' : '')
      : fixes.length ? table(['Change', 'Loop', 'Highest voltage', '', ''], fixes.map((f, i) => [
        `<span class="t-ink">${escapeHtml(f.text)}</span>`,
        copper ? `${nh(copper.nanohenries)} → <span class="t-ink">${nh(f.nanohenries)}</span>` : nh(f.nanohenries),
        f.ringing ? escapeHtml(between(f.ringing.peak_volts, 'V')) : '—',
        badge(TONE[f.verdict], f.verdict === 'good' ? 'Good' : f.verdict === 'risky' ? 'Better' : 'Not enough'),
        fixButtons(api, offered[i], i, `<button type="button" class="btn-ghost btn-small" data-try="${i + before}">Try it</button>`),
      ]))
        : copper && r.verdict !== 'good' ? '<p class="inst-note">Moving a capacitor or adding a plane does not help here, or there is no room next to the switches.</p>' : '';
    wireFixButtons($('sw-fixes'), api, offered);
    root.querySelectorAll('[data-try]').forEach((b) => b.addEventListener('click', () => api.showLoop(loops(fixes), Number(b.dataset.try))));

    const most = copper ? Math.max(...copper.pieces.map((p) => p.nanohenries)) : 0;
    $('sw-parts').innerHTML = !copper ? '' : table(['Where it comes from', 'Loop', ''], copper.pieces.map((p) => [`<span class="t-ink">${escapeHtml(p.net)}</span>`, nh(p.nanohenries), shareBar(p.nanohenries / most)]))
      + table(['Capacitor', 'Its own way', 'Part of the current', ''], copper.capacitors.map((c) => [partLink(c.part), nh(c.nanohenries), `${Math.round(c.share * 100)}%`, shareBar(c.share)]));
    linkParts($('sw-parts'), api);
    const guessed = [switches.edge_assumed && `switches in ${between(switches.edge_ns, 'ns')}`, switches.node_assumed && `${between(switches.node_pf, 'pF')} at its node`].filter(Boolean);
    $('sw-notes').innerHTML = [
      copper && 'The inductance is solved from the copper. Ringing is an estimate, from the calmest case to the wildest, and only a probe on the board can tell.',
      guessed.length && `Assumed, as the schematic does not say: ${guessed.join(', ')}. Enter the datasheet's figures above for a narrower answer.`,
      `Counted for the leads of the switches: ${between(switches.bodies_nh, 'nH')}.`,
      !chosen().volts && !ringing && 'Enter the voltage to see how high it may go.',
    ].filter(Boolean).map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  };

  await wire(root, async ({ say, result }) => {
    const ask = { stage: $('sw-stage').value, volts: given(root, 'sw-volts', 'The voltage', 1), edgeNs: given(root, 'sw-edge', 'The switching time', 1e-9), nodePf: given(root, 'sw-node', 'The capacitance', 1e-12) };
    report = null;
    const fixes = await withProgress(root, 'sim-progress', (p) => p.task === 'Switching Loop' && !p.done && !report && say(p.detail),
      () => withProgress(root, 'switching-loop', (r) => { paint(r, null); say(''); result.classList.remove('hidden'); }, () => api.runSwitchingLoop(ask)));
    if (!report) throw 'The loop could not be solved.';
    return fixes;
  }, (fixes) => paint(report, fixes));
}
