// Monte Carlo: its progress, who is to blame, and other tolerances to try.
const root = $('#instrument-root');
const open = async (kind) => {
  if ($('#dock-left').classList.contains('collapsed') || state.activeRail !== 'instruments') $('[data-rail="instruments"]').click();
  await pause(30);
  $(`[data-inst="${kind}"]`).click();
  await wait(250);
};
const run = async (values = {}) => {
  for (const [id, v] of Object.entries(values)) root.querySelector(`#${id}`).value = v;
  root.querySelector('.inst-form').requestSubmit();
  await wait(120);
};
const drawn = (id) => {
  const c = document.getElementById(id);
  const d = c.getContext('2d').getImageData(0, 0, c.width, c.height).data;
  let n = 0;
  for (let i = 0; i < d.length; i += 4) if (Math.max(d[i], d[i + 1], d[i + 2]) - Math.min(d[i], d[i + 1], d[i + 2]) > 70) n++;
  return n > 200;
};
const text = (selector) => root.querySelector(selector).innerText;
const message = () => root.querySelector('.inst-message');

$('#btn-run').click();
await wait(500);
$('[data-rail="instruments"]').click();
await wait(200);

window.__slow = 15;
$('[data-inst="mc"]').click();
for (let i = 0; i < 100 && !(/ of 60 runs done/.test(message()?.textContent) && drawn('mc-hist')); i++) await pause(10);
check('Monte Carlo shows its progress', /\d+ of 60 runs done/.test(message().textContent) && root.querySelector('.inst-result').classList.contains('partial') && drawn('mc-hist') && !root.querySelector('#mc-facts').offsetParent, message().textContent);
for (let i = 0; i < 80 && !message().classList.contains('hidden'); i++) await pause(50);
window.__slow = 0;
check('then the verdict, the runs and each part', text('#mc-verdict').includes('About 1 in 34 fails') && text('#mc-facts').includes('RMS of') && drawn('mc-waves') && root.querySelectorAll('#mc-parts tbody tr').length === 2 && message().classList.contains('hidden'), text('#mc-verdict'));
check('an assumed tolerance says so', /R2[^]*Assumed/.test(text('#mc-parts')) && text('#mc-notes').startsWith('C1: a wider tolerance'), text('#mc-notes'));
await screenshot('inst-yield');
const yieldAsked = () => window.__calls.filter(([c]) => c === 'study_yield').at(-1)[1].question;
root.querySelector('[data-fix]').click();
await wait(300);
check('Try it simulates the tighter part', yieldAsked().tolerances.R1 === 1 && text('#mc-verdict').includes('No board fails') && text('#mc-tried').includes('R1 at 1 %'), JSON.stringify(yieldAsked()));
const grade = root.querySelector('[data-grade="R2"]');
grade.value = '5';
grade.dispatchEvent(new Event('change', { bubbles: true }));
await wait(300);
check('so does another tolerance', yieldAsked().tolerances.R2 === 5 && yieldAsked().tolerances.R1 === 1 && root.querySelector('[data-grade="R2"]').value === '5');
root.querySelector('[data-back]').click();
await wait(300);
check('and back to the schematic', Object.keys(yieldAsked().tolerances).length === 0 && text('#mc-tried') === '');
await run({ 'mc-low': '4.8', 'mc-high': '' });
check('one limit leaves the other to the share', yieldAsked().low === 4.8 && yieldAsked().high === null && yieldAsked().allowPct === 10, JSON.stringify(yieldAsked()));
await run({ 'mc-low': 'x' });
check('a limit that is no number is explained', message().textContent.includes('must be a number'), message().textContent);
await run({ 'mc-low': '' });
root.querySelector('#mc-parts [data-ref="R1"]').click();
await wait(300);
check('a part in a table leads to the schematic', state.selectedComp?.reference === 'R1');
