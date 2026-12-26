/** Supply Impedance: whether the capacitors of a chip hold its supply steady, and which it lacks. */

import { badge, baselineButtons, card, chips, defaultRail, drawPlot, emptyCard, escapeHtml, facts, field, figure, linkParts, netSelectOptions, number, option, parseEngNumber, partLink, range, readNumber, readRange, select, shareBar, table, verdict, wire, wireBaseline, withProgress } from './instrument_kit.js';
import { fixButtons, wireFixButtons } from './fix_list.js';
import { formatEngUnit } from './scope_canvas.js';

const TONE = { good: 'ok', risky: 'warn', bad: 'err', open: '' };
/** The curves, each with its own place in the palette. */
const LINES = ['Present layout', 'With the values printed on the capacitors', 'With the change'];
const SIMULATED = 'simulated';
const ohm = (v) => formatEngUnit(v, 'Ω', 2);
const farad = (v) => formatEngUnit(v, 'F', 2);
const nh = (v) => `${v.toFixed(v < 10 ? 1 : 0)} nH`;
/** `6 – 8 µF`, or one figure if both read the same. */
const left = ([a, b]) => (farad(a) === farad(b) ? farad(a) : `${farad(a)} – ${farad(b)}`);

export async function renderSupplyImpedance(root, state, api, { title, net, part }) {
  const loads = await api.supplyLoads().catch(() => []);
  if (!loads.length && !netSelectOptions(state, '')) {
    root.innerHTML = emptyCard(title, 'This schematic has no net that could be a supply.');
    return;
  }
  const wanted = loads.findIndex((l) => (part ? l.part === part && (!net || l.net === net) : net && l.net === net));
  const known = loads.findIndex((l) => l.volts != null);
  // Asked for a net that no chip is on, only the simulation can answer.
  const first = wanted >= 0 ? wanted : net || !loads.length ? SIMULATED : Math.max(0, known);
  root.innerHTML = card(title,
    field('Supply of', select('pdn-at', loads.map((l, i) => option(String(i), `${l.part} · ${l.net}`, i === first)).join('') + option(SIMULATED, 'Any net, from the simulation', first === SIMULATED)))
      + `<span class="inst-field-set" data-for="chip">${
        field('Voltage', number('pdn-volts', '', 'Voltage of this supply'))
        + field('Permitted ripple', number('pdn-share', '5 %', 'Ripple the chip accepts, from its datasheet'))
        + field('Current step', number('pdn-step', '250 mA', 'Largest sudden change in the current of the chip'))
        + field('Up to', number('pdn-upto', '50 MHz', 'Above about 50 MHz the package and the on-die capacitance dominate'))}</span>`
      + `<span class="inst-field-set" data-for="net">${
        field('Rail', select('pdn-rail-sel', netSelectOptions(state, defaultRail(state, net))))
        + field('Target', number('pdn-ztarget', '10 Ω', 'Target impedance'))
        + range('pdn', '100', '100Meg')}</span>`,
    `<div class="inst-verdict" id="pdn-verdict"></div>
     <div class="inst-facts" id="pdn-facts"></div>
     <div class="inst-actions" id="pdn-show"></div>
     <div class="inst-chips" id="pdn-lines"></div>
     ${figure('pdn-plot', 'Impedance seen by the load')}
     <div id="pdn-fixes"></div>
     <div id="pdn-parts"></div>
     <div class="inst-notes" id="pdn-notes"></div>
     ${baselineButtons}`);
  const $ = (id) => root.querySelector(`#${id}`);
  const chosen = () => loads[Number($('pdn-at').value)];
  const arrange = () => {
    const load = chosen();
    root.querySelectorAll('[data-for]').forEach((f) => f.classList.toggle('hidden', (f.dataset.for === 'chip') !== !!load));
    if (load) $('pdn-volts').value = load.volts == null ? '' : formatEngUnit(load.volts, 'V', 3);
  };
  arrange();
  $('pdn-at').addEventListener('change', () => { arrange(); root.querySelector('.inst-form').requestSubmit(); });

  let report = null;
  const loops = (fixes) => ({
    title: `Supply ${report.net} at ${report.part}`,
    span: 22,
    options: [
      ...(report.map ? [{ label: 'Present layout', value: ohm(report.weakest.ohms), map: report.map, at: report.middle, layer: report.map.layers[0]?.[0] ?? 0 }] : []),
      ...fixes.map((f) => ({ label: f.text, value: ohm(f.weakest.ohms), map: f.map, outline: f.outline, layer: f.layer, at: report.middle ?? f.outline[0][0] })),
    ],
  });

  const paintChip = (r, fixes) => {
    report = r;
    const has = r.capacitors.length > 0;
    $('pdn-verdict').innerHTML = verdict(TONE[r.verdict], r.headline, [r.because, r.todo].filter(Boolean).join(' '));
    $('pdn-facts').innerHTML = facts([
      ['Target', ohm(r.target_ohm)],
      ...(has ? [['Highest', `${ohm(r.weakest.ohms)} at ${formatEngUnit(r.weakest.hertz, 'Hz', 2)}`], ['Target met up to', r.holds_to_hz == null ? 'Nowhere' : formatEngUnit(r.holds_to_hz, 'Hz', 2)]] : []),
      ...(r.plane_pf >= 1 ? [['Between planes', formatEngUnit(r.plane_pf * 1e-12, 'F', 2)]] : []),
      ...(r.planes_resonate_hz ? [['Planes resonate from', formatEngUnit(r.planes_resonate_hz, 'Hz', 2)]] : []),
    ]);
    $('pdn-show').innerHTML = r.map ? '<button type="button" class="btn-ghost" data-show>Show on Board</button>' : '';
    root.querySelector('[data-show]')?.addEventListener('click', () => api.showLoop(loops(fixes ?? []), 0));

    const before = r.map ? 1 : 0;
    const lacks = r.verdict !== 'good';
    const options = fixes?.length ? loops(fixes).options : [];
    const offered = (fixes ?? []).map((f, i) => ({ kind: 'pdn', from: 'Supply Impedance', proposal: f.proposal, part: r.part, net: r.net, text: f.text, was: has ? ohm(r.weakest.ohms) : '—', will: ohm(f.weakest.ohms), place: options[i + before] && { at: options[i + before].at, layer: options[i + before].layer } }));
    $('pdn-fixes').innerHTML = !fixes ? (lacks && api.hasBoard() ? '<p class="inst-note">Trying more capacitors…</p>' : '')
      : fixes.length ? table(['Change', 'Highest', '', ''], fixes.map((f, i) => [
        `<span class="t-ink">${escapeHtml(f.text)}</span>`,
        `${has ? `${ohm(r.weakest.ohms)} → ` : ''}<span class="t-ink">${ohm(f.weakest.ohms)}</span>`,
        badge(TONE[f.verdict], f.verdict === 'good' ? 'Pass' : 'Over limit'),
        fixButtons(api, offered[i], i, `<button type="button" class="btn-ghost btn-small" data-try="${i + before}">Try</button>`),
      ]))
        : lacks && r.map ? '<p class="inst-note">More capacitors do not help here, or there is no room next to the chip.</p>' : '';
    wireFixButtons($('pdn-fixes'), api, offered);
    root.querySelectorAll('[data-try]').forEach((b) => b.addEventListener('click', () => api.showLoop(loops(fixes), Number(b.dataset.try))));

    $('pdn-parts').innerHTML = !has ? '' : table(['Capacitor', 'Effective', 'Way to the chip', 'Part of the current', ''], r.capacitors.map((c) => [
      partLink(c.part),
      farad(c.nominal_f) === left(c.farads) ? farad(c.nominal_f) : `<span class="t-ink">${left(c.farads)}</span> of ${farad(c.nominal_f)}`,
      `${c.estimated ? '≈ ' : ''}${nh(c.nanohenries)}`,
      `${Math.round(c.share * 100)}% ${shareBar(c.share)}`,
      c.spare ? badge('', 'Spare here') : '',
    ]));
    linkParts($('pdn-parts'), api);
    $('pdn-notes').innerHTML = [
      r.unrouted.length && `Not routed to ${r.part} and not included: ${r.unrouted.join(', ')}.`,
      r.map && 'The way of each capacitor is solved from the copper, with all of them together. Those marked ≈ are far away and estimated.',
      has && 'Effective capacitance covers DC voltage, temperature and ten years of age, for different manufacturers. It is estimated from value, case, dielectric and rating.',
      r.source && `${r.source} feeds this supply. Assumed for it: 20 mΩ and 100 nH.`,
      r.planes_to_hz && 'Above 50 MHz the curve includes the capacitance and the resonances of the planes, solved as cavities. The package of the chip is not included.',
      !r.planes_to_hz && r.band_hz[1] > 5.1e7 && 'Above 50 MHz the curve is indicative: this supply has no plane between the chip and its capacitors that could be solved.',
      'Judged from 100 kHz on. Below that it is up to the regulator.',
    ].filter(Boolean).map((t) => `<p>${escapeHtml(t)}</p>`).join('');

    const name = `${r.part} · ${r.net}`;
    const now = { xs: r.hertz, ys: r.ohms };
    const target = [{ y: r.target_ohm, label: `target ${ohm(r.target_ohm)}` }];
    $('pdn-plot-fig').classList.toggle('hidden', !has);
    $('pdn-lines').innerHTML = has ? chips(LINES.slice(0, fixes?.length ? 3 : 2)) : '';
    if (has) wireBaseline(root, 'pdn', state, name, { z: now }, (baseline) => {
      drawPlot('pdn-plot', {
        series: [
          { name: LINES[0], color: 0, ...now },
          { name: LINES[1], color: 1, faint: true, xs: r.hertz, ys: r.ohms_nominal },
          ...(fixes ?? []).slice(0, 1).map((f) => ({ name: LINES[2], color: 2, xs: r.hertz, ys: f.ohms })),
          ...baseline('z'),
        ],
        xLog: true, yLog: true, xUnit: 'Hz', yUnit: 'Ω', levels: target, marks: [{ x: r.band_hz[1], label: `up to ${formatEngUnit(r.band_hz[1], 'Hz', 2)}` }],
      });
    });
  };

  const paintNet = (r) => {
    for (const id of ['pdn-facts', 'pdn-show', 'pdn-lines', 'pdn-fixes', 'pdn-parts', 'pdn-notes']) $(id).innerHTML = '';
    $('pdn-plot-fig').classList.remove('hidden');
    const target = formatEngUnit(r.z_target_ohm, 'Ω');
    $('pdn-verdict').innerHTML = r.peak_z_ohm < 1e-6 ? verdict('', 'Ideal supply',
      `${r.rail_net} is an ideal source and has no impedance. Draw its supply, or choose a rail behind a regulator, a ferrite or a trace.`) : verdict(r.pass ? 'ok' : 'err', r.pass ? 'Below target' : 'Above target',
      `${r.rail_net} peaks at ${formatEngUnit(r.peak_z_ohm, 'Ω')}, at ${formatEngUnit(r.peak_freq_hz, 'Hz')}. The target is ${target}.`);
    const curve = { xs: r.freqs_hz, ys: r.z_mag_ohm };
    wireBaseline(root, 'pdn', state, r.rail_net, { z: curve }, (baseline) => {
      drawPlot('pdn-plot', { series: [{ name: r.rail_net, color: 0, ...curve }, ...baseline('z')], xLog: true, yLog: true, xUnit: 'Hz', yUnit: 'Ω', levels: [{ y: r.z_target_ohm, label: `target ${target}` }] });
    });
  };

  await wire(root, async ({ say, result }) => {
    const load = chosen();
    if (!load) {
      return { net: await api.runPdnSpice({ railNet: $('pdn-rail-sel').value, zTargetOhm: readNumber(root, 'pdn-ztarget', 'The target', { above: 0 }), ...readRange(root, 'pdn') }) };
    }
    const volts = parseEngNumber($('pdn-volts').value, NaN);
    if (!(volts > 0)) throw $('pdn-volts').value.trim() ? 'The voltage must be a number above zero.' : `The voltage of ${load.net} is not known. Enter it above.`;
    const ask = {
      part: load.part, net: load.net, volts,
      share: readNumber(root, 'pdn-share', 'The ripple', { above: 0 }) / 100,
      amps: readNumber(root, 'pdn-step', 'The jump in current', { above: 0 }),
      upToHz: readNumber(root, 'pdn-upto', 'The highest frequency', { above: 0 }),
    };
    report = null;
    const fixes = await withProgress(root, 'sim-progress', (p) => p.task === 'Supply Impedance' && !p.done && !report && say(p.detail),
      () => withProgress(root, 'supply-impedance', (r) => { result.classList.remove('hidden'); paintChip(r, null); say(''); }, () => api.runSupplyImpedance(ask)));
    if (!report) throw 'The supply could not be solved.';
    return { fixes };
  }, (answer) => (answer.net ? paintNet(answer.net) : paintChip(report, answer.fixes)));
}
