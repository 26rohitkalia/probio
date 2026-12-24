/**
 * The first power-up of a real board as a list: what to look at before, how far to turn up the current
 * limit, and what to measure where. Everything expected comes from the last run.
 */

import { badge, escapeHtml, parseEngNumber, partLink, verdict } from './instrument_kit.js';
import { describe } from './limits.js';
import { inOrder } from './power_tree.js';
import { formatEngUnit } from './scope_canvas.js';

const some = (names, most = 8) => (names.length > most ? `${names.slice(0, most).join(', ')} and ${names.length - most} more` : names.join(', '));
const nameOf = (c) => c.part || c.reference;

/** The next step of 1, 2, 5, 10… that is at least `amps`: what a bench supply is set to. */
export function currentLimit(amps) {
  const want = Math.max(amps * 2, 0.02);
  const decade = 10 ** Math.floor(Math.log10(want) + 1e-9);
  return [1, 2, 5, 10].map((n) => n * decade).find((v) => v >= want * (1 - 1e-9));
}

/** Where a probe goes for a net: a test point if there is one, else a pad that is easy to reach. */
export function probePoint(schematic, netName) {
  const net = schematic.nets.find((n) => n.name === netName);
  if (!net) return null;
  const parts = new Map(schematic.components.map((c) => [c.id, c]));
  const ease = (c) => {
    if (/testpoint/i.test(c.lib_id)) return 0;
    if (/^C\d/.test(nameOf(c))) return 1;
    if (/^[RL]\d|^FB\d/.test(nameOf(c))) return 2;
    if (/^(J|P|CN|X)\d/.test(nameOf(c))) return 3;
    return 4;
  };
  const [best] = schematic.pins
    .filter((p) => p.net === net.id)
    .map((p) => ({ pin: p.number, comp: parts.get(p.component) }))
    .filter(({ comp }) => comp && !comp.dnp && !nameOf(comp).startsWith('#'))
    .sort((a, b) => ease(a.comp) - ease(b.comp) || nameOf(a.comp).localeCompare(nameOf(b.comp), undefined, { numeric: true }));
  return best ? { part: nameOf(best.comp), pin: best.pin } : null;
}

/**
 * Every step in order: `{ id, group, text, note, at, parent, expect: { low, high, unit } }`. Without `expect` there is
 * nothing to measure. `parent` is the step to look at first if this one is wrong.
 */
export function bringUpSteps({ power, schematic, limits, model_notes: notes = [] }) {
  const steps = [];
  const supplies = inOrder((power || []).map((s, i) => ({ ...s, index: i }))).filter((s) => s.from !== 'unknown' && Math.abs(s.volts) > 0.5);
  const inputs = supplies.filter((s) => s.parent == null && (s.from === 'source' || s.from === 'name'));
  const label = (s) => (s.named ? s.net : `the net after ${s.part ?? 'its part'}`);
  const volts = (v) => formatEngUnit(v, 'V', 3);
  const add = (step) => steps.push(step);

  const oneWay = [...new Set(schematic.components
    .filter((c) => !c.dnp && !nameOf(c).startsWith('#') && (/diode|:D(_|$)|:LED|polarized|:CP(_|$)/i.test(c.lib_id) || /^(U|IC|Q)\d/.test(nameOf(c))))
    .map(nameOf))].sort((a, b) => a.localeCompare(b, undefined, { numeric: true }));
  if (oneWay.length) add({ id: 'polarity', group: 'Before power', text: `Check that these are the right way round: ${some(oneWay, 12)}`, note: 'Diodes, polarized capacitors, transistors and chips' });
  for (const s of supplies) {
    const at = probePoint(schematic, s.net);
    // A short reads close to nothing, whatever the load is.
    const load = s.amps > 0 ? Math.abs(s.volts) / s.amps : Infinity;
    add({ id: `short:${s.net}`, group: 'Before power', text: `Resistance from ${label(s)} to ground`, note: 'Capacitors make it start low and climb. Close to zero is a short', at, expect: { low: Math.max(0.2, Math.min(10, load / 5)), high: null, unit: 'Ω' } });
  }
  for (const s of inputs) {
    const more = [...new Set(supplies.filter((x) => isUnder(x, s.index, power)).flatMap((x) => x.unknown))];
    const limit = currentLimit(s.amps);
    const left = notes.filter((n) => n.left_out).length;
    add({ id: `limit:${s.net}`, group: 'First power', text: `Set the bench supply to ${volts(s.volts)} and its current limit to ${formatEngUnit(limit, 'A', 3)}, then connect it to ${label(s)}`, note: more.length ? `Allow more for ${some(more, 4)}: nothing says what ${more.length === 1 ? 'it draws' : 'they draw'}` : 'If it reaches the limit, turn it off and feel for what is warm' });
    add({ id: `amps:${s.net}`, group: 'First power', text: `Current from the bench supply into ${label(s)}`, note: more.length || left ? `The simulation gives ${formatEngUnit(s.amps, 'A', 3)}, without the parts it leaves out` : `The simulation gives ${formatEngUnit(s.amps, 'A', 3)}`, expect: more.length || left ? { low: s.amps / 2, high: null, unit: 'A' } : { low: s.amps / 2, high: Math.max(s.amps * 2, 1e-3), unit: 'A' } });
  }
  const measured = new Set();
  for (const s of supplies) {
    const limit = limits.map(([l]) => l).find((l) => l.expression.replace(/\s/g, '').toLowerCase() === `v(${s.net.toLowerCase()})` && !l.unit);
    const from = [s.volts * 0.95, s.volts * 1.05].sort((a, b) => a - b);
    const parent = s.parent == null ? null : power[s.parent];
    if (limit) measured.add(limit);
    add({ id: `volts:${s.net}`, group: 'Supplies', text: `Voltage of ${label(s)}`, note: s.part && s.from !== 'source' ? `${s.from === 'passed' ? 'Through' : 'Made by'} ${s.part}` : null, at: probePoint(schematic, s.net), parent: parent && `volts:${parent.net}`, part: s.part, expect: { low: limit?.min ?? from[0], high: limit?.max ?? from[1], unit: 'V' } });
    if (s.part && s.heat > 0.1) add({ id: `heat:${s.part}`, group: 'Supplies', text: `${s.part} gets warm: it turns ${formatEngUnit(s.heat, 'W', 2)} into heat`, note: 'Too hot to keep a finger on is more than 60 °C' });
  }
  limits.forEach(([l, r], i) => {
    if (measured.has(l) || l.analysis === 'ac' || /^(bw|pm)\(/i.test(l.expression)) return;
    const signal = /\(([^()]+)\)\)?$/.exec(l.expression)?.[1];
    add({ id: `limit:${i}:${l.expression}`, group: 'Signals', text: l.name || describe(l), note: `${describe(l)}${r?.pass ? '. The simulation meets it' : ''}`, at: signal && probePoint(schematic, signal) });
  });
  return steps;
}

function isUnder(s, index, power) {
  for (let i = s.index, n = 0; i != null && n <= power.length; i = power[i].parent, n += 1) if (i === index) return true;
  return false;
}

/** How a step stands: `ok`, `err` or nothing yet. */
export function stepTone(step, mark) {
  if (!mark) return '';
  if (!step.expect) return mark.done ? 'ok' : '';
  const v = parseEngNumber(mark.value, NaN);
  if (Number.isNaN(v)) return '';
  return (step.expect.low == null || v >= step.expect.low) && (step.expect.high == null || v <= step.expect.high) ? 'ok' : 'err';
}

export function expectedText({ low, high, unit }) {
  const show = (v) => formatEngUnit(v, unit, 3);
  if (high == null) return `above ${show(low)}`;
  return low == null ? `below ${show(high)}` : `${show(low)} to ${show(high)}`;
}

const KEY = 'probio.bringup';
const MOST_BOARDS = 20;

/** Ticks and readings of one project, kept on this computer. */
export function marksOf(storage, project) {
  const all = () => { try { return Object.entries(JSON.parse(storage.getItem(KEY)) || {}); } catch (_) { return []; } };
  return {
    load: () => Object.fromEntries(all())[project] || {},
    save(marks) {
      const others = all().filter(([p]) => p !== project).slice(-(MOST_BOARDS - 1));
      try { storage.setItem(KEY, JSON.stringify(Object.fromEntries([...others, ...(Object.keys(marks).length ? [[project, marks]] : [])]))); } catch (_) {}
    },
  };
}

/** What to say on top. */
function standing(steps, marks) {
  const wrong = steps.find((s) => stepTone(s, marks[s.id]) === 'err');
  if (wrong) {
    // The first supply that is wrong on the way up is the one to look at.
    const above = wrong.parent && steps.find((s) => s.id === wrong.parent);
    const tone = above && stepTone(above, marks[above.id]);
    const next = wrong.expect.unit === 'Ω' ? 'Look for solder bridges before you connect power'
      : above && tone !== 'ok' ? `Measure ${above.text.replace(/^Voltage of /, '')} first, which feeds it`
        : wrong.part ? `What feeds ${wrong.part} is fine, so look at ${wrong.part} itself and at what draws from it` : 'Turn it off before you look for the cause';
    return verdict('err', 'Stop here', `${wrong.text} should be ${expectedText(wrong.expect)}. ${next}.`);
  }
  const done = steps.filter((s) => stepTone(s, marks[s.id])).length;
  if (done === steps.length) return verdict('ok', 'It is alive', 'Every step is done and every reading is as expected.');
  return verdict('', `${done} of ${steps.length} done`, `Next: ${steps.find((s) => !stepTone(s, marks[s.id])).text}`);
}

/** Show the list in `host`. `store` comes from `marksOf`, and `go(part)` shows a part. */
export function showBringUp(host, steps, store, go) {
  const marks = store.load();
  const groups = [...new Set(steps.map((s) => s.group))];
  const row = (s) => {
    const i = steps.indexOf(s);
    const at = s.at ? ` at ${partLink(s.at.part)}${s.at.pin ? ` pin ${escapeHtml(s.at.pin)}` : ''}` : '';
    const answer = s.expect
      ? `<span class="bu-expect mono">${escapeHtml(expectedText(s.expect))}</span><input class="eng-input" data-step="${i}" value="${escapeHtml(marks[s.id]?.value ?? '')}" placeholder="Measured" aria-label="${escapeHtml(`${s.text}, measured`)}" />`
      : `<input type="checkbox" data-step="${i}" ${marks[s.id]?.done ? 'checked' : ''} aria-label="${escapeHtml(s.text)}" />`;
    return `<div class="bu-row" data-row="${i}"><div class="bu-text"><span class="t-ink">${escapeHtml(s.text)}</span>${at}${s.note ? `<div class="t-dim">${escapeHtml(s.note)}</div>` : ''}</div>${answer}<span class="bu-mark"></span></div>`;
  };
  host.innerHTML = `<div class="inst-verdict" data-standing role="status"></div>
    ${groups.map((g) => `<section class="bu-group"><h4>${g}</h4>${steps.filter((s) => s.group === g).map(row).join('')}</section>`).join('')}
    <button type="button" class="link-btn" data-restart>Start over</button>`;
  const paint = () => {
    host.querySelector('[data-standing]').innerHTML = standing(steps, marks);
    steps.forEach((s, i) => {
      const tone = stepTone(s, marks[s.id]);
      host.querySelector(`[data-row="${i}"] .bu-mark`).innerHTML = tone ? badge(tone, tone === 'ok' ? 'OK' : 'Wrong') : '';
    });
    host.querySelector('[data-restart]').classList.toggle('hidden', !Object.keys(marks).length);
  };
  host.querySelectorAll('input[data-step]').forEach((input) => input.addEventListener('change', () => {
    const { id } = steps[Number(input.dataset.step)];
    if (input.type === 'checkbox' ? input.checked : input.value.trim()) marks[id] = input.type === 'checkbox' ? { done: true } : { value: input.value.trim() };
    else delete marks[id];
    store.save(marks);
    paint();
  }));
  host.querySelector('[data-restart]').addEventListener('click', () => { store.save({}); showBringUp(host, steps, store, go); });
  host.querySelectorAll('[data-ref]').forEach((b) => b.addEventListener('click', () => go(b.dataset.ref)));
  paint();
}
