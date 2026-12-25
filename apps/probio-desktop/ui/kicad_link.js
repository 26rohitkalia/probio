/**
 * The KiCad next to this window. Coming back here takes over the board as it is open there, saved or
 * not, and selects what is selected there. Anything selected here can be shown there.
 */
export function createKicadLink(invoke, hooks) {
  let beside = { linked: false, api_off: false, unsaved: false };
  let seen = ''; // the selection last followed or sent, so that it isn't followed twice
  let looking = null;
  let hinted = false;

  const key = (parts, nets) => JSON.stringify([[...parts].sort(), [...nets].sort()]);

  async function lookNow() {
    const next = await invoke('look_at_kicad').catch(() => null); // busy: the next time will do
    if (!next) return;
    const was = beside;
    beside = next;
    if (next.changed) await hooks.changed(next.unsaved);
    else if (was.unsaved !== next.unsaved) hooks.unsaved(next.unsaved);
    if (next.api_off && !hinted) {
      hinted = true; // once is enough
      hooks.say('KiCad has this board open. With its API on (Preferences › Plugins), Probio follows it');
    }
    if (!next.linked) { seen = ''; return; }
    const now = key(next.parts, next.nets);
    if (now === seen) return;
    seen = now;
    if (next.parts.length === 1) hooks.pickPart(next.parts[0]);
    else if (!next.parts.length && next.nets.length === 1) hooks.pickNet(next.nets[0]);
  }

  /** Look again. A second call while one is under way gets the same answer. */
  function look() {
    looking ??= lookNow().finally(() => { looking = null; });
    return looking;
  }

  async function show({ part = null, net = null }) {
    const [parts, nets] = [part ? [part] : [], net ? [net] : []];
    if (!parts.length && !nets.length) return;
    try {
      await invoke('show_in_kicad', { parts, nets });
      seen = key(parts, nets);
      hooks.say(`${part ?? net} is selected in KiCad`);
    } catch (err) {
      hooks.warn(String(err));
    }
  }

  return { look, show, get beside() { return beside; } };
}
