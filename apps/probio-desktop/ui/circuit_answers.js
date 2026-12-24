/** What the inspector of a net can answer: why it is at this voltage, and which parts it depends on. */

import { escapeHtml } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const volts = (v) => (Math.abs(v) < 1e-6 ? '0 V' : formatEngUnit(v, 'V', 3));
const net = (name) => (/^(.*_)?Net_\d+$/.test(name) ? 'Unnamed net' : name);

/** A sentence in which every part it is about leads to that part. */
export function sentence(text, parts) {
  const names = [...new Set(parts)].sort((a, b) => b.length - a.length).map((p) => p.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'));
  if (!names.length) return escapeHtml(text);
  // Words that are a whole name. (No lookbehind: WebKit on older systems doesn't know it.)
  const isName = new RegExp(`^(${names.join('|')})$`);
  return text.split(/([\w.]*\w)/).map((word) => (
    isName.test(word) ? `<button type="button" class="link-btn mono" data-answer-part="${escapeHtml(word)}">${escapeHtml(word)}</button>` : escapeHtml(word))).join('');
}

export function whyHtml(why) {
  const moves = why.moves ? `<div class="t-dim t-xs">It moves between ${escapeHtml(volts(why.moves[0]))} and ${escapeHtml(volts(why.moves[1]))}. This is about its average.</div>` : '';
  return `${moves}<ol class="why-steps">${why.steps.map((s) => `<li>
      <div class="why-place"><button type="button" class="link-btn mono ellipsis" data-answer-net="${escapeHtml(s.net)}">${escapeHtml(net(s.net))}</button><span class="mono">${escapeHtml(volts(s.volts))}</span></div>
      <div>${sentence(s.text, s.parts)}</div>
    </li>`).join('')}</ol>`;
}

/** Parts whose tolerance moves the net by a thousandth of the biggest effect or more, and how much of it. */
export function effects(result) {
  const most = result.parts[0]?.span || 0;
  const seen = Math.max(most * 1e-3, Math.abs(result.nominal) * 1e-6, 1e-7);
  return result.parts.filter((p) => p.span >= seen).map((p) => ({ ...p, share: p.span / most }));
}

export function effectsHtml(result) {
  const rows = effects(result);
  if (!rows.length) return '<div class="t-dim t-sm">No resistor, capacitor or coil moves it noticeably.</div>';
  const SHOWN = 8;
  return `<div class="t-dim t-xs">How far its ${escapeHtml(result.measure)} moves when one part goes from one end of its tolerance to the other.</div>
    <div class="effects">${rows.slice(0, SHOWN).map((p) => `
      <button type="button" class="hrow effect" data-answer-part="${escapeHtml(p.reference)}">
        <strong class="mono">${escapeHtml(p.reference)}</strong><span class="t-dim t-xs mono">±${+p.tolerance_pct.toFixed(2)}%</span>
        <span class="effect-bar"><i style="width:${Math.max(2, p.share * 100).toFixed(1)}%"></i></span><span class="mono">${escapeHtml(volts(p.span))}</span>
      </button>`).join('')}</div>
    ${rows.length > SHOWN ? `<div class="t-dim t-xs">and ${rows.length - SHOWN} with less effect</div>` : ''}`;
}

/**
 * `hooks`: `showNet(name)`, `showPart(reference)`, `point(reference | null)`, `mark(result)`, `parts()` that can be compared,
 * `running()`, and `chevron()`, the mark of a section that opens.
 */
export function createCircuitAnswers(invoke, hooks) {
  let about = null;     // the net the answers are about
  let run = 0;          // answers of an earlier run are not shown
  const open = { why: true, matters: false };
  let why = null;       // { net, run, value | error }
  let matters = null;   // the same, or `busy`

  const current = (a) => a && a.net === about && a.run === run;

  function body(kind) {
    if (kind === 'why') return !current(why) ? '<div class="t-dim t-sm">Looking…</div>' : why.error ? `<div class="t-dim t-sm">${escapeHtml(why.error)}</div>` : whyHtml(why.value);
    if (!current(matters)) {
      return `<div class="t-dim t-sm">Moves each part to both ends of its tolerance. That solves the circuit ${2 * hooks.parts()} times.</div>
        <button type="button" class="wide btn-flat" id="answer-matters">Find Out</button>`;
    }
    return matters.busy ? '<div class="t-dim t-sm">Working it out…</div>' : matters.error ? `<div class="t-dim t-sm">${escapeHtml(matters.error)}</div>` : effectsHtml(matters.value);
  }

  function html(name, reading) {
    about = name;
    const section = (kind, title) => `<section class="insp-sec ${open[kind] ? 'open' : ''}" data-answer="${kind}">
        <button class="insp-sec-head" type="button" aria-expanded="${open[kind]}">${hooks.chevron()}<span>${escapeHtml(title)}</span></button>
        <div class="insp-sec-body">${body(kind)}</div>
      </section>`;
    return section('why', reading ? `Why ${reading}?` : 'Why?') + (hooks.parts() ? section('matters', 'What matters most') : '');
  }

  function paint(kind) {
    const el = document.querySelector(`[data-answer="${kind}"] .insp-sec-body`);
    if (!el) return;
    el.innerHTML = body(kind);
    wireBody(el);
  }

  function wireBody(el) {
    el.querySelectorAll('[data-answer-net]').forEach((b) => b.addEventListener('click', () => hooks.showNet(b.dataset.answerNet)));
    el.querySelectorAll('[data-answer-part]').forEach((b) => {
      b.addEventListener('pointerenter', () => hooks.point(b.dataset.answerPart));
      b.addEventListener('pointerleave', () => hooks.point(null));
      b.addEventListener('click', () => { hooks.point(null); hooks.showPart(b.dataset.answerPart); });
    });
    el.querySelector('#answer-matters')?.addEventListener('click', findOut);
  }

  async function askWhy() {
    const asked = { net: about, run };
    try { asked.value = await invoke('explain_voltage', { net: about }); } catch (err) { asked.error = String(err); }
    if (!current(asked)) return;
    why = asked;
    paint('why');
  }

  async function findOut() {
    if (hooks.running()) return;
    const asked = { net: about, run, busy: true };
    matters = asked;
    paint('matters');
    try { asked.value = await invoke('find_parts_that_matter', { net: asked.net }); } catch (err) { asked.error = String(err); }
    asked.busy = false;
    if (!current(asked)) return;
    paint('matters');
    if (asked.value) hooks.mark(asked.value);
  }

  function wire(root) {
    root.querySelectorAll('[data-answer]').forEach((sec) => {
      const kind = sec.dataset.answer;
      sec.querySelector('.insp-sec-head').addEventListener('click', (e) => {
        open[kind] = sec.classList.toggle('open');
        e.currentTarget.setAttribute('aria-expanded', String(open[kind]));
        if (kind === 'why' && open.why && !current(why)) askWhy();
      });
      wireBody(sec.querySelector('.insp-sec-body'));
    });
    if (open.why && !current(why)) askWhy();
  }

  return { html, wire, onRun() { run++; } };
}
