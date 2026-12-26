/**
 * The first launch: from opening a project to its most severe finding. The card stays until a project was opened
 * or it was closed, and does not come back after that.
 */

import { escapeHtml } from './instrument_kit.js';

const KEY = 'probio.started';
const STEPS = [['read', 'Read the project'], ['simulate', 'Simulate the schematic'], ['review', 'Evaluate the layout']];

export const isFirstLaunch = (storage, { last, recents }) => {
  try { return !storage.getItem(KEY) && !last && !recents.length; } catch (_) { return false; }
};

/**
 * `hooks`: `pick()` asks for a file and gives its path or null, `load(path)` opens and simulates it and says whether
 * that worked, `review()` ends once the design was reviewed and gives the open findings, or null if it was stopped,
 * `show()` shows the first finding, `version()` is false without a simulator.
 */
export function createStart(el, storage, hooks) {
  let job = 0;
  let name = '';

  function close() {
    job += 1;
    el.classList.add('hidden');
    try { storage.setItem(KEY, '1'); } catch (_) {}
  }

  function paint(at = null) {
    el.classList.remove('hidden');
    const n = STEPS.findIndex(([key]) => key === at);
    el.innerHTML = n < 0 ? `<strong>Open a KiCad project</strong>
      <span>Probio simulates the schematic, evaluates the layout and lists what it finds, most severe first. Your files stay unchanged until you confirm a write.</span>
      ${hooks.version() ? '' : '<span class="t-warn">ngspice was not found. The layout can be evaluated, the circuit can’t be simulated.</span>'}
      <div class="finding-actions"><button type="button" class="btn-flat accent" data-open>Open Project…</button><button type="button" class="btn-flat" data-close>Use the Example</button></div>`
      : `<strong>${escapeHtml(name)}</strong>
      <ol class="start-steps">${STEPS.map(([, name], i) => `<li class="${i < n ? 'done' : i === n ? 'now' : ''}"${i === n ? ' aria-current="step"' : ''}>${escapeHtml(name)}</li>`).join('')}</ol>`;
    el.querySelector('[data-close]')?.addEventListener('click', close);
    el.querySelector('[data-open]')?.addEventListener('click', async () => { const path = await hooks.pick(); if (path) run(path); });
  }

  /** From a file to its first finding. */
  async function run(path) {
    const mine = ++job;
    name = path.split(/[\\/]/).pop().replace(/\.kicad_\w+$/, '');
    paint('read');
    const ok = await hooks.load(path, () => { if (mine === job) paint('simulate'); });
    if (mine !== job) return;
    if (!ok) { paint(); return; }
    paint('review');
    const found = await hooks.review();
    if (mine !== job) return;
    close();
    if (found?.length) hooks.show();
  }

  return { open: () => paint(), run, close, get isOpen() { return !el.classList.contains('hidden'); } };
}
