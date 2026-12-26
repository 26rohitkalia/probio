/**
 * The switch between ideal wires and the copper of the board, and what that copper is worth on each
 * net. The copper is worked out by the first run that needs it and kept until the board changes.
 */

import { escapeHtml } from './instrument_kit.js';
import { formatEngUnit } from './scope_canvas.js';

const SHOWN = 8;

/** The places on a net, the ones with most inductance first. */
export function placesOf(report, netName) {
  const net = report?.nets.find((n) => n.net === netName);
  if (!net) return null;
  const places = [...net.places].sort((a, b) => (b.nanohenries ?? -1) - (a.nanohenries ?? -1) || b.milliohms - a.milliohms);
  return { ...net, places };
}

/** `hooks`: `changed()` after the switch is used, `synced()` after it is drawn. */
export function createBoardWires(invoke, hooks) {
  const seg = document.getElementById('wires-seg');
  let on = false;
  let report = null;

  function sync() {
    seg.querySelectorAll('button').forEach((b) => {
      const is = (b.dataset.wires === 'board') === on;
      b.classList.toggle('on', is);
      b.setAttribute('aria-pressed', String(is));
    });
    hooks.synced();
  }

  /** Tell the simulator, without running. */
  function set(next) {
    on = next;
    sync();
    return invoke('set_board_wires', { on }).catch(() => {});
  }

  async function use(next) {
    if (next === on) return;
    await set(next);
    hooks.changed();
  }

  seg.querySelectorAll('button').forEach((b) => b.addEventListener('click', () => use(b.dataset.wires === 'board')));

  return {
    get on() { return on; },
    set,
    use,
    /** Another project: ideal wires, unless it was left with the board's. */
    forget(next = false) { report = null; return set(!!next); },
    /** Called when it is known whether the project has a board. */
    available(has) {
      seg.classList.toggle('hidden', !has);
      if (!has && on) set(false);
      else hooks.synced();
    },
    /** After a run: fetch what its copper was worth. */
    async onRun() {
      report = on ? await invoke('get_wiring').catch(() => null) : null;
    },
    /** What to add to the word that a run is done. */
    note() {
      if (!on || !report) return '';
      const parts = [];
      if (report.not_routed.length) parts.push(`not routed, treated as ideal: ${report.not_routed.join('; ')}`);
      if (!report.stackup_from_board) parts.push('no stackup in the board, so 1 oz copper at equal distances in FR-4 is assumed');
      const built = report.capacitors?.length;
      if (built) parts.push(`${built} ${built === 1 ? 'ceramic' : 'ceramics'} at supplies at effective capacitance`);
      return ` · with the board’s copper${parts.map((p) => ` · ${p}`).join('')}`;
    },
    /** What a part is simulated with, if that is not what is printed on it. */
    capacitance(part) {
      return (on && report?.capacitors?.find((c) => c.part === part)) || null;
    },
    /** A section of the net inspector. */
    html(netName) {
      const net = on && placesOf(report, netName);
      if (!net) return '';
      const row = (p) => `
        <div class="hrow">
          <strong class="mono">${escapeHtml(p.part)}</strong>
          <span class="grow"></span>
          <span class="mono t-soft">${escapeHtml(formatEngUnit(p.milliohms / 1e3, 'Ω'))}</span>
          <span class="mono wire-nh">${p.nanohenries == null ? '' : escapeHtml(formatEngUnit(p.nanohenries * 1e-9, 'H'))}</span>
        </div>`;
      return `
        <section class="insp-sec open">
          <div class="insp-sec-head"><span>Copper from ${escapeHtml(net.from)}</span><span class="insp-aside">${net.picofarads == null ? '' : escapeHtml(`${formatEngUnit(net.picofarads * 1e-12, 'F')} to ground`)}</span></div>
          <div class="insp-sec-body">
            ${net.places.slice(0, SHOWN).map(row).join('')}
            ${net.places.length > SHOWN ? `<div class="t-dim t-sm">and ${net.places.length - SHOWN} more</div>` : ''}
          </div>
        </section>`;
    },
  };
}
