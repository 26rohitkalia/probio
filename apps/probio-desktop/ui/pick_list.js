/**
 * A list with a search field in place of the system's menu, for every select with many entries. The select stays
 * what holds the value, so nothing else has to know.
 */

const MANY = 12;
const MOST_ROWS = 200;

/** How well `text` matches all words of `query`: 0 is best, null is not at all. */
export function matchRank(text, query) {
  const t = text.toLowerCase();
  let worst = 0;
  for (const word of query.toLowerCase().split(/\s+/).filter(Boolean)) {
    const at = t.indexOf(word);
    if (at < 0) return null;
    const rank = t === word ? 0 : at === 0 ? 1 : /[^\p{L}\d]/u.test(t[at - 1]) ? 2 : 3;
    worst = Math.max(worst, rank);
  }
  return worst;
}

/** Entries that match, the best first. Without a query, all as they are. */
export function matching(entries, query) {
  if (!query.trim()) return entries;
  return entries.map((e) => [matchRank(e.label, query), e]).filter(([r]) => r != null)
    .sort((a, b) => a[0] - b[0] || a[1].label.length - b[1].label.length).map(([, e]) => e);
}

let open = null; // { el, select, close }

export const closePickList = () => { const was = open; was?.close(); return !!was; };

function show(select, typed = '') {
  closePickList();
  const entries = [...select.options].filter((o) => !o.disabled).map((o) => ({ label: o.textContent, value: o.value, group: o.parentElement.label || '' }));
  const el = document.createElement('div');
  el.className = 'pick';
  el.innerHTML = '<input type="text" role="combobox" aria-expanded="true" aria-controls="pick-list" aria-autocomplete="list" autocomplete="off" spellcheck="false" /><div class="pick-list" id="pick-list" role="listbox"></div>';
  const [input, list] = el.children;
  input.placeholder = `Search ${entries.length}`;
  input.setAttribute('aria-label', select.getAttribute('aria-label') || select.closest('label')?.querySelector('span')?.textContent || 'Search');
  input.value = typed;
  let rows = [];
  let at = 0;

  const mark = (next) => {
    rows[at]?.el.setAttribute('aria-selected', 'false');
    at = Math.max(0, Math.min(rows.length - 1, next));
    const row = rows[at]?.el;
    row?.setAttribute('aria-selected', 'true');
    row?.scrollIntoView({ block: 'nearest' });
    if (row) input.setAttribute('aria-activedescendant', row.id); else input.removeAttribute('aria-activedescendant');
  };
  const paint = () => {
    const found = matching(entries, input.value);
    // The chosen one is in view, wherever it is in a long list.
    const now = input.value ? -1 : found.findIndex((e) => e.value === select.value);
    const from = Math.max(0, Math.min(now - MOST_ROWS / 2, found.length - MOST_ROWS));
    const part = found.slice(from, from + MOST_ROWS);
    list.textContent = '';
    const line = (cls, text) => list.append(Object.assign(document.createElement('div'), { className: cls, textContent: text }));
    let group = '';
    rows = part.map((e, i) => {
      if (!input.value && e.group !== group) { group = e.group; if (group) line('pick-head', group); }
      const row = Object.assign(document.createElement('div'), { id: `pick-${i}`, textContent: e.label, title: e.label });
      row.setAttribute('role', 'option');
      row.setAttribute('aria-selected', 'false');
      row.classList.toggle('is-now', e.value === select.value);
      row.addEventListener('pointermove', () => { if (at !== i) mark(i); });
      row.addEventListener('click', () => choose(e));
      list.append(row);
      return { el: row, entry: e };
    });
    if (!found.length) line('pick-more', 'No match');
    else if (found.length > part.length) line('pick-more', `${found.length - part.length} more. Type to narrow the list.`);
    mark(now >= 0 ? now - from : 0);
  };
  const choose = (entry) => {
    close();
    if (select.value === entry.value) return;
    select.value = entry.value;
    select.dispatchEvent(new Event('input', { bubbles: true }));
    select.dispatchEvent(new Event('change', { bubbles: true }));
  };
  const outside = (e) => { if (!el.contains(e.target)) close(); };
  const gone = (e) => { if (!el.contains(e.target)) close(); };
  const close = () => {
    if (open?.el !== el) return;
    open = null;
    el.remove();
    window.removeEventListener('pointerdown', outside, true);
    window.removeEventListener('scroll', gone, true);
    window.removeEventListener('resize', close);
    if (select.isConnected) select.focus({ preventScroll: true });
  };

  input.addEventListener('input', paint);
  el.addEventListener('keydown', (e) => {
    e.stopPropagation();
    const move = { ArrowDown: 1, ArrowUp: -1, PageDown: 8, PageUp: -8 }[e.key];
    if (move) mark(at + move);
    else if (e.key === 'Enter') { if (rows[at]) choose(rows[at].entry); }
    else if (e.key === 'Escape' || e.key === 'Tab') close();
    else return;
    e.preventDefault();
  });
  input.addEventListener('blur', () => setTimeout(() => { if (!el.contains(document.activeElement)) close(); }));
  list.addEventListener('pointerdown', (e) => e.preventDefault()); // keeps the field focused

  document.body.append(el);
  open = { el, select, close };
  paint();
  const box = select.getBoundingClientRect();
  el.style.minWidth = `${Math.max(240, box.width)}px`;
  const size = el.getBoundingClientRect();
  const above = box.bottom + 4 + size.height > innerHeight - 8 && box.top - 4 - size.height > 8;
  el.style.left = `${Math.max(8, Math.min(box.left, innerWidth - size.width - 8))}px`;
  el.style.top = `${above ? box.top - 4 - size.height : box.bottom + 4}px`;
  mark(at);
  input.focus({ preventScroll: true });
  window.addEventListener('pointerdown', outside, true);
  window.addEventListener('scroll', gone, true);
  window.addEventListener('resize', close);
}

/** Take over the long selects of the page, those that come later too. */
export function installPickLists(root = document) {
  const long = (e) => {
    const s = e.target.closest?.('select');
    return s && !s.multiple && !s.disabled && s.options.length > MANY ? s : null;
  };
  root.addEventListener('mousedown', (e) => {
    const s = e.button === 0 && long(e);
    if (!s) return;
    e.preventDefault();
    show(s);
  });
  root.addEventListener('keydown', (e) => {
    const s = !e.metaKey && !e.ctrlKey && !e.altKey && long(e);
    if (!s) return;
    const isLetter = e.key.length === 1 && e.key !== ' ';
    if (!isLetter && ![' ', 'Enter', 'ArrowDown', 'ArrowUp'].includes(e.key)) return;
    e.preventDefault();
    e.stopPropagation();
    show(s, isLetter ? e.key : '');
  }, true);
}
