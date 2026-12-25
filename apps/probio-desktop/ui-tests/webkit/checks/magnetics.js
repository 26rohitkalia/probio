// Magnetic Core: a finished inductor, one that is wound, and cores to take instead.
const root = $('#instrument-root');
const text = (selector) => root.querySelector(selector)?.innerText ?? '';
const asked = () => window.__calls.filter(([c]) => c === 'judge_inductor').at(-1)?.[1].question;
const pick = async (id, value) => { const s = $(`#${id}`); s.value = value; s.dispatchEvent(new Event('change', { bubbles: true })); await wait(200); };
const submit = async () => { root.querySelector('.inst-form').requestSubmit(); await wait(200); };
const shown = (id) => !!$(`#${id}`).offsetParent;
const w = (core, turns, extra = {}) => ({ core, material: 'N97', turns, gap_mm: 0.17, peak_t: 0.281, limit_t: 0.328, core_w: 0.025, winding_w: 0.11, ohm: 0.012, wire_mm: 0.66, temp_c: 41, verdict: 'good', ...extra });
const period = 1 / 250e3;
const xs = Array.from({ length: 101 }, (_, i) => (i / 100) * period);
const demand = { henry: 10e-6, peak_a: 3.6, rms_a: 3.02, ripple_a: 1.2, hertz: 250e3, is_unsettled: false };
const choices = [w('RM4', 11), w('E13/7/4', 9), w('RM5', 7)];
window.__inductor = (q) => ({
  part: q.part ?? 'L1', demand, look_for_a: 4.5, choices, notes: [],
  ...(q.core
    ? { verdict: q.turns === 3 ? 'bad' : 'good', headline: q.turns === 3 ? 'The core of L1 saturates' : 'L1 stays clear of saturation', because: 'At 3.6 A the flux is 281 mT, and the core holds 328 mT.', todo: '', winding: w(q.core, q.turns ?? choices.find((c) => c.core === q.core)?.turns ?? 9), flux: [xs, xs.map((x) => 0.19 + 0.09 * (x < 0.4 * period ? x / (0.4 * period) : (period - x) / (0.6 * period)))] }
    : { verdict: q.saturatesA ? 'good' : 'open', headline: q.saturatesA ? 'L1 keeps its inductance' : 'L1 has to take 3.6 A', because: 'That is its highest current in this run.', todo: q.saturatesA ? '' : 'Choose one that saturates above 4.5 A.', winding: null, flux: [[], []] }),
});
window.__doc = 'buck';
$('#demo-select').value = 'buck';
$('#demo-select').dispatchEvent(new Event('change', { bubbles: true }));
await wait(500);
if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
await pause(30);
$('[data-inst="bh"]').click();
await wait(300);
check('it opens with the hardest worked one as a finished part', asked()?.part === null && asked().core === null && /has to take 3.6 A/.test(text('#mc-verdict')), JSON.stringify(asked()));
check('only what belongs to a finished part is asked', shown('mc-isat') && !shown('mc-turns') && !shown('mc-material'));
check('cores that do are listed', /RM4\s+11\s+0\.17 mm\s+281 mT\s+140 mW\s+41 °C/.test(text('#mc-choices')), text('#mc-choices'));
check('no plot without a core', !shown('mc-plot'));
await screenshot('core-bought');
$('#mc-isat').value = '6 A';
await submit();
check('its saturation current is used', asked().saturatesA === 6 && /keeps its inductance/.test(text('#mc-verdict')), JSON.stringify(asked()));
$('#mc-isat').value = '0';
await submit();
check('zero is refused', /above zero/.test(text('.inst-message')), text('.inst-message'));
$('#mc-isat').value = '';
await submit();
root.querySelector('[data-core="E13/7/4"]').click();
await wait(300);
check('Try it winds that core', asked().core === 'E13/7/4' && asked().turns === null && $('#mc-core').value === 'E13/7/4' && shown('mc-turns') && !shown('mc-isat'), JSON.stringify(asked()));
check('its flux is drawn', shown('mc-plot') && $('#mc-plot').height > 50);
check('the one shown is marked', /E13\/7\/4[^\n]*\s+Shown/.test(text('#mc-choices')), text('#mc-choices'));
await screenshot('core-wound');
$('#mc-turns').value = '3';
await submit();
check('turns can be set', asked().turns === 3 && /saturates/.test(text('#mc-verdict')) && !!root.querySelector('#mc-verdict .err'), JSON.stringify(asked()));
await pick('mc-core', 'RM8');
check('another core starts with its best turns', asked().core === 'RM8' && asked().turns === null, JSON.stringify(asked()));
await pick('mc-core', '');
check('and back to a finished part', asked().core === null && shown('mc-isat') && !shown('mc-plot'));
window.__inductorFails = 'Run a transient simulation first';
await submit();
check('without a run it says what to do', /Run a transient simulation first/.test(text('.inst-message')), text('.inst-message'));
check('no script errors', !__errs.length, __errs.join('\n'));
