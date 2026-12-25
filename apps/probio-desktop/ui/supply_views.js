/** Instruments about the supplies: Battery Life, Power-Up, Abuse Tests and Bring-Up. */

import { bringUpSteps, marksOf, showBringUp } from './bring_up.js';
import { parseAmps } from './chip_loads.js';
import {
  badge, card, chips, drawPlot, emptyCard, escapeHtml, facts, field, figure, linkParts, number, option, parseEngNumber, partLink, readNumber, select, table, verdict, wire, withProgress,
} from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const amps = (a) => formatEngUnit(a, 'A', 3);

// ---------------------------------------------------------------------------------------------
// Battery Life
// ---------------------------------------------------------------------------------------------

const MOST_MODES = 6;

/** 36 hours, 12 days, 8 months, 3 years: one unit, as precise as it deserves. */
export function lifeText(hours) {
  if (!Number.isFinite(hours)) return 'No current is drawn';
  const [n, unit] = hours < 1 ? [hours * 60, 'minute'] : hours < 48 ? [hours, 'hour'] : hours < 24 * 60 ? [hours / 24, 'day']
    : hours < 24 * 365 * 2 ? [hours / 24 / 30.4, 'month'] : [hours / 24 / 365, 'year'];
  const shown = n < 10 ? Number(n.toFixed(1)) : Math.round(n);
  return `${shown} ${unit}${shown === 1 ? '' : 's'}`;
}

export async function renderBatteryLife(root, state, api, { title }) {
  const kept = await api.loadBattery().catch(() => ({ battery: null, modes: [] }));
  const supplies = state.simSummary?.supplies || [];
  const battery = kept.battery ?? { amp_hours: 2, always_amps: 0, net: null };
  let modes = kept.modes.length ? kept.modes : [{ name: 'Sleep', seconds: 59, loads: [] }, { name: 'Awake', seconds: 1, loads: [] }];
  let net = battery.net ?? null;

  root.innerHTML = card(title,
    `<div class="fv-rows" id="bl-modes"></div>
     ${field('Capacity', number('bl-ah', formatEngUnit(battery.amp_hours, 'Ah'), 'Charge of the battery'))
      + field('Also always drawn', number('bl-always', formatEngUnit(battery.always_amps, 'A'), 'By anything the circuit does not show, such as a regulator itself'))}
     <label class="inst-field hidden" id="bl-net-field"><span>Battery feeds</span><select id="bl-net" class="pill-select"></select></label>`,
    `<div class="inst-verdict" id="bl-verdict"></div>
     <div id="bl-uses"></div>
     <div class="inst-notes" id="bl-notes"></div>`);

  const seen = (m, s) => m.loads.find((l) => l.part === s.part && l.net === s.net);
  const paintModes = () => {
    const host = root.querySelector('#bl-modes');
    const cell = (key, value, i, more = '') => `<td><input class="eng-input" data-mode="${i}" data-cell="${key}" value="${escapeHtml(value)}" ${more} /></td>`;
    host.innerHTML = `<table class="data-table inst-table mode-table"><tbody>
      <tr><th>Mode</th>${modes.map((m, i) => cell('name', m.name, i, 'aria-label="Name of the mode"')).join('')}</tr>
      <tr><th>Lasts</th>${modes.map((m, i) => cell('seconds', formatEngUnit(m.seconds, 's', 4), i, `aria-label="How long ${escapeHtml(m.name)} lasts"`)).join('')}</tr>
      ${supplies.map((s, k) => `<tr><th><span class="mono">${escapeHtml(s.part)}</span> <span class="t-dim">from ${escapeHtml(s.net)}</span></th>${
    modes.map((m, i) => cell(k, seen(m, s) ? amps(seen(m, s).amps) : '', i, `placeholder="${s.amps == null ? 'not known' : escapeHtml(amps(s.amps))}" aria-label="${escapeHtml(`Current of ${s.part} in ${m.name}`)}"`)).join('')}</tr>`).join('')}
    </tbody></table>
    <div class="fv-row">${modes.length < MOST_MODES ? '<button type="button" class="link-btn" id="bl-more">Add a mode</button>' : ''}${
    modes.length > 1 ? '<button type="button" class="link-btn" id="bl-less">Remove the last</button>' : ''}</div>`;
    host.querySelector('#bl-more')?.addEventListener('click', () => { read(); modes.push({ name: `Mode ${modes.length + 1}`, seconds: 1, loads: [] }); paintModes(); });
    host.querySelector('#bl-less')?.addEventListener('click', () => { read(); modes.pop(); paintModes(); });
  };

  /** Take over what was typed. The first thing that makes no sense is returned. */
  const read = () => {
    let wrong = null;
    modes = modes.map((m, i) => {
      const at = (key) => root.querySelector(`[data-mode="${i}"][data-cell="${key}"]`).value.trim();
      const name = at('name') || `Mode ${i + 1}`;
      const seconds = parseEngNumber(at('seconds'), NaN);
      if (!(seconds >= 0)) wrong ??= `Say how long ${name} lasts, such as 10 s or 20 ms.`;
      // What a part not listed here draws stays in the file.
      const loads = m.loads.filter((l) => !supplies.some((s) => s.part === l.part && s.net === l.net));
      supplies.forEach((s, k) => {
        const a = parseAmps(at(k), parseEngNumber);
        if (Number.isNaN(a)) wrong ??= `The current of ${s.part} in ${name} must be a number, such as 120 mA.`;
        else if (a != null) loads.push({ part: s.part, net: s.net, amps: a });
      });
      return { name, seconds: seconds >= 0 ? seconds : m.seconds, loads };
    });
    return wrong;
  };
  paintModes();
  root.querySelector('#bl-net').addEventListener('change', (e) => { net = e.target.value; root.querySelector('.inst-form').requestSubmit(); });

  await wire(root, () => {
    const wrong = read();
    if (wrong) throw wrong;
    return api.runBatteryLife({
      battery: { amp_hours: readNumber(root, 'bl-ah', 'The capacity', { above: 0 }), always_amps: readNumber(root, 'bl-always', 'The current always drawn', { min: 0 }), net },
      modes,
    });
  }, (r) => {
    root.querySelector('#bl-net-field').classList.toggle('hidden', r.inputs.length < 2);
    root.querySelector('#bl-net').innerHTML = r.inputs.map((n) => option(n, n, n === r.net)).join('');
    const unknown = [...new Set(r.modes.flatMap((m) => m.unknown))];
    const most = r.modes.reduce((a, b) => (b.share > a.share ? b : a));
    root.querySelector('#bl-verdict').innerHTML = verdict(unknown.length ? 'warn' : 'ok', `${unknown.length ? 'At most ' : ''}${lifeText(r.hours ?? Infinity)}`,
      `${amps(r.amps)} on average from ${r.net}. ${most.name} takes ${Math.round(most.share * 100)}% of the charge`);
    root.querySelector('#bl-uses').innerHTML = table(['Mode', 'Current', 'Part of the charge', ''], r.modes.map((m) => [
      `<span class="t-ink">${escapeHtml(m.name)}</span>`, escapeHtml(amps(m.amps)), `${(m.share * 100).toFixed(m.share < 0.1 ? 1 : 0)}%`,
      `<span class="effect-bar share-bar"><i style="width:${(m.share * 100).toFixed(1)}%"></i></span>`,
    ]));
    const own = r.regulators.filter(([, a]) => a != null).map(([p, a]) => `${p} ${amps(a)}`);
    const silent = r.regulators.filter(([, a]) => a == null).map(([p]) => p);
    root.querySelector('#bl-notes').innerHTML = [
      unknown.length && `Nothing says what ${unknown.join(', ')} ${unknown.length === 1 ? 'draws' : 'draw'} in every mode, so it is not counted. Enter it above.`,
      own.length && `Counted for the regulators themselves: ${own.join(', ')}.`,
      silent.length && `Not counted: what ${silent.join(', ')} ${silent.length === 1 ? 'takes' : 'take'} itself. Add it under “Also always drawn”; in sleep it can be most of it.`,
      'A real battery gives less when it is cold, old or asked for a lot at once.',
    ].filter(Boolean).map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  }, { hint: supplies.length ? 'Say what each chip draws in each mode, from its datasheet. An empty field stands for what it always draws.' : state.simSummary ? 'No chip on this board needs its current typed in. What the parts draw is taken from the simulation.' : 'Run the simulation first to list the chips that draw from the supplies. Everything else on the board is simulated.' });
}

// ---------------------------------------------------------------------------------------------
// Power-Up
// ---------------------------------------------------------------------------------------------

const FROM = { source: 'from outside', name: 'from outside, going by its name', passed: 'through', regulator: 'made by', unknown: '' };

export async function renderPowerUp(root, state, api, { title }) {
  root.innerHTML = card(title,
    field('Supply rises in', number('up-rise', '1 ms', 'How long the supply from outside takes')) + field('Watch for', number('up-stop', '10 ms', 'How long to simulate')),
    `<div class="inst-verdict" id="up-verdict"></div>
     ${figure('up-plot', '<span id="up-chips"></span>')}
     <div id="up-supplies"></div>
     <div class="inst-notes" id="up-notes"></div>`);
  const time = (s) => (s == null ? 'Not yet' : formatEngUnit(s, 's', 3));

  await wire(root, () => api.runPowerUp({ riseS: readNumber(root, 'up-rise', 'The rise time', { above: 0 }), stopS: readNumber(root, 'up-stop', 'The time to watch', { above: 0 }) }), (r) => {
    if (!r.supplies.length) throw new Error('Nothing on this board is a supply.');
    const late = r.supplies.filter((s) => s.ready_s == null);
    const over = r.supplies.filter((s) => s.over > 0.1);
    const last = r.supplies.at(-1);
    root.querySelector('#up-verdict').innerHTML = late.length ? verdict('warn', 'Still rising', `${late.map((s) => s.net).join(', ')} ${late.length === 1 ? 'is' : 'are'} not up at the end. Watch for longer`)
      : over.length ? verdict('warn', 'Overshoot', `${over.map((s) => `${s.net} goes ${Math.round(s.over * 100)}% too high`).join(', ')}`)
        : verdict('ok', 'All up', `after ${time(last.ready_s)}, ${last.net} last`);
    root.querySelector('#up-chips').innerHTML = chips(r.supplies.map((s) => s.net));
    drawPlot('up-plot', { xUnit: 's', yUnit: 'V', series: r.supplies.map((s, i) => ({ name: s.net, color: i, xs: r.x, ys: s.ys })) });
    const from = (s) => `${FROM[s.from]}${s.part ? ` ${s.from === 'source' ? '' : partLink(s.part)}` : ''}`;
    const inrush = r.supplies.some((s) => s.peak_amps != null);
    const host = root.querySelector('#up-supplies');
    host.innerHTML = table(['Supply', 'Comes', 'Settles at', 'Ready after', 'Goes over by', ...(inrush ? ['Most current'] : [])], r.supplies.map((s) => [
      `<span class="t-ink">${escapeHtml(s.net)}</span>`, from(s), escapeHtml(formatEngUnit(s.volts, 'V', 3)), escapeHtml(time(s.ready_s)), s.over < 0.005 ? '—' : `${(s.over * 100).toFixed(1)}%`,
      ...(inrush ? [s.peak_amps == null ? '' : escapeHtml(amps(s.peak_amps))] : []),
    ]));
    linkParts(host, api);
    root.querySelector('#up-notes').innerHTML = [
      ...r.chips.map((c) => `${c.part} gets ${c.nets.join(', then ')}${c.apart_s == null ? '' : `, ${time(c.apart_s)} apart`}. Its datasheet says if the order matters.`),
      'Regulators follow their input here. A real one may start slowly on purpose, or wait for its enable pin.',
    ].map((t) => `<p>${escapeHtml(t)}</p>`).join('');
  });
}

// ---------------------------------------------------------------------------------------------
// Abuse Tests
// ---------------------------------------------------------------------------------------------

const TESTS = [
  ['reversed', 'Supply reversed', 'The supply is connected the wrong way round'],
  ['plugged_in', 'Plugged in live', 'Through a metre of cable, with the supply already on'],
  ['shorted', 'Shorted', 'Each supply made on the board, straight to ground'],
  ['static', 'Static', '8 kV from a finger, on up to 12 signals that leave through a connector'],
];
const OUTCOME = { hurt: ['err', 'Hurts'], fine: ['ok', 'Nothing found'], unknown: ['warn', 'No solution'] };

export async function renderAbuse(root, state, api, { title }) {
  root.innerHTML = card(title, '', '<div class="inst-verdict" id="ab-verdict"></div><div id="ab-tests"></div><div class="inst-notes" id="ab-notes"></div>');
  await wire(root, ({ say }) => withProgress(root, 'sim-progress', (p) => p.task === 'Abuse Tests' && say(p.detail), () => api.runAbuse()), (r) => {
    const hurt = r.filter((t) => t.outcome === 'hurt').length;
    const unsolved = r.filter((t) => t.outcome === 'unknown').length;
    root.querySelector('#ab-verdict').innerHTML = !r.length ? verdict('', 'Nothing to test', 'The board has no supply and no connector')
      : hurt ? verdict('err', `${hurt} of ${r.length} hurt`, 'Something gets more than it is made for')
        : unsolved ? verdict('warn', `${unsolved} without a solution`, 'The rest hurts nothing that can be judged')
          : verdict('ok', 'Nothing found', `${r.length} tests, and nothing that can be judged gets too much`);
    const line = ([part, text]) => `<li>${part ? `${partLink(part)} ` : ''}${escapeHtml(text)}</li>`;
    const host = root.querySelector('#ab-tests');
    host.innerHTML = TESTS.map(([id, name, what]) => {
      const mine = r.filter((t) => t.test === id);
      if (!mine.length) return '';
      return `<section class="ab-test"><h4>${name} <span class="t-dim">${what}</span></h4>${mine.map((t) => `<div class="ab-row"><strong class="mono ellipsis" title="${escapeHtml(t.headline)}">${escapeHtml(t.net)}</strong>${badge(...OUTCOME[t.outcome])}<ul>${t.details.map(line).join('')}</ul></div>`).join('')}</section>`;
    }).join('');
    linkParts(host, api);
    root.querySelector('#ab-notes').innerHTML = `<p>These are estimates. Parts are judged by the ratings on the schematic, chips only by the voltage at their supply pins, and surge protectors are not simulated. “Nothing found” is no promise, but “Hurts” is worth a look.</p>`;
  }, { hint: 'What a board goes through on a bad day: the supply reversed or plugged in live, a short, and static from a finger. Press Run to start.' });
}

// ---------------------------------------------------------------------------------------------
// Bring-Up
// ---------------------------------------------------------------------------------------------

export function renderBringUp(root, state, api, { title }) {
  const run = state.simSummary;
  const steps = run?.power ? bringUpSteps({ power: run.power, schematic: state.schematic, limits: api.limits(), model_notes: run.model_notes }) : [];
  if (!steps.some((s) => s.expect)) {
    root.innerHTML = emptyCard(title, run?.power ? 'The board has no supply that is known, so there is nothing to expect. Add one in the Circuit panel.' : 'Run the simulation over time to know what to expect on the real board.');
    return;
  }
  root.innerHTML = `<div class="inst-card"><h3><span>${title}</span></h3><p class="inst-note">What to do with a new board, and what to expect from the last run. Readings stay on this computer.</p><div class="inst-result"></div></div>`;
  showBringUp(root.querySelector('.inst-result'), steps, marksOf(localStorage, state.projectPath || state.projectTitle), api.showPart);
}
