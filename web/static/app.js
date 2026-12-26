// Small page helpers; no text of its own (all text comes from the page, i18n).
// Every helper is optional: without JavaScript the forms still work, the server
// fills or parses the same values.

// Drug picker on the prescription step: copy the picked drug's defaults into the fields,
// so they are visible (and editable) before saving. What was typed by hand stays; what an
// earlier pick filled in is replaced, so no drug keeps another drug's directions.
document.addEventListener('change', (e) => {
  const pick = e.target.closest && e.target.closest('select[data-drug-pick]');
  if (!pick) return;
  const opt = pick.selectedOptions[0];
  const form = pick.form;
  const before = form.pickedDrug || {};
  const now = opt && opt.value ? opt.dataset : {};
  for (const key of ['drug_name', 'strength', 'dosage_form', 'quantity', 'signa']) {
    const field = form.elements[key];
    if (field && (field.value === '' || field.value === before[key])) field.value = now[key] || '';
  }
  // The unit belongs to the drug picked before.
  if (form.pickedDrug && form.elements.quantity_unit) form.elements.quantity_unit.value = '';
  form.pickedDrug = opt && opt.value ? { ...now } : null;
});

// Rupiah fields: group thousands as the page language does (450.000 / 450,000) once
// the field is left. The server accepts both forms.
document.addEventListener('focusout', (e) => {
  const field = e.target;
  if (!field.matches || !field.matches('input[data-money]')) return;
  const digits = field.value.replace(/^\s*rp\s*/i, '').replace(/[.,\s\u00a0]/g, '');
  if (!/^\d{1,12}$/.test(digits)) return;
  const sep = document.documentElement.lang === 'en' ? ',' : '.';
  field.value = digits.replace(/^0+(?=\d)/, '').replace(/\B(?=(\d{3})+$)/g, sep);
});

// OHI-S on the intra-oral step: DI, CI, total and category while scoring, with the
// same rules as the server (src/visits/ohis.rs): a tooth counts when both scores are
// set; hundredths rounded half up; good <= 1.20, fair <= 3.00, poor above.
// A tooth with one of its two scores is a problem only once the user has left it.
function ohisUpdate(box, edited) {
  const form = box.closest('form');
  const score = (name) => {
    const on = form.querySelector(`input[name="${name}"]:checked`);
    return on ? on.value : '';
  };
  let n = 0, sd = 0, sc = 0, firstHalf = null;
  for (const tooth of form.querySelectorAll('[data-ohis-tooth]')) {
    const stem = tooth.querySelector('input[name^="debris_"]').name.slice('debris_'.length);
    const d = score(`debris_${stem}`);
    const c = score(`calculus_${stem}`);
    const half = (d === '') !== (c === '');
    const shown = half && !tooth.contains(document.activeElement);
    tooth.classList.toggle('half', shown);
    if (shown) firstHalf = firstHalf || tooth;
    if (half) continue;
    if (d === '') continue;
    n += 1;
    sd += Number(d);
    sc += Number(c);
  }
  const h = (num) => Math.floor((num * 200 + n) / (2 * n));
  const point = document.documentElement.lang === 'en' ? '.' : ',';
  const text = (v) => `${Math.floor(v / 100)}${point}${String(v % 100).padStart(2, '0')}`;
  const dl = box.querySelector('dl');
  // One message, at the tooth it is about; it replaces the server's copy.
  const message = form.querySelector('[data-ohis-pair]');
  message.hidden = !firstHalf;
  if (firstHalf) firstHalf.append(message);
  const fromServer = form.querySelector('[data-ohis-server]');
  if (fromServer && (firstHalf || edited)) fromServer.hidden = true;
  if (n === 0) { dl.hidden = true; return; }
  const total = h(sd + sc);
  const out = (k, v) => { dl.querySelector(`[data-out="${k}"]`).textContent = v; };
  out('di', text(h(sd)));
  out('ci', text(h(sc)));
  out('total', text(total));
  out('cat', total <= 120 ? box.dataset.good : total <= 300 ? box.dataset.fair : box.dataset.poor);
  out('n', String(n));
  dl.hidden = false;
}
document.addEventListener('change', (e) => {
  if (!e.target.closest || !e.target.closest('[data-ohis-tooth]')) return;
  const box = e.target.form && e.target.form.querySelector('[data-ohis]');
  if (box) ohisUpdate(box, true);
});
document.addEventListener('focusout', (e) => {
  const form = e.target.closest && e.target.closest('[data-ohis-tooth]') && e.target.form;
  const box = form && form.querySelector('[data-ohis]');
  if (box) setTimeout(() => ohisUpdate(box), 0);
});
// Scoring from the keyboard: 0-3 scores and moves to the next box, Backspace clears.
document.addEventListener('keydown', (e) => {
  const seg = e.target.closest && e.target.closest('[data-ohis-tooth] fieldset');
  if (!seg || e.ctrlKey || e.metaKey || e.altKey) return;
  const clear = e.key === 'Backspace' || e.key === 'Delete';
  if (!clear && !/^[0-3]$/.test(e.key)) return;
  e.preventDefault();
  const pick = seg.querySelector(`input[value="${clear ? '' : e.key}"]`);
  if (!pick || pick.disabled) return;
  if (!pick.checked) pick.click();
  const all = [...e.target.form.querySelectorAll('[data-ohis-tooth] fieldset')];
  const next = clear ? null : all[all.indexOf(seg) + 1];
  (next ? next.querySelector('input:checked') || next.querySelector('input') : pick).focus();
});

// Unsaved work (form[data-guard]): the bottom bar says so, and going anywhere else asks
// first. "Save first" is an ordinary save; the page it returns to then moves on.
const guard = { forms: new Set(), go: null, to: null, pending: null, leaving: false };
const SAVED = /[?&]msg=(saved|unchanged|dx_added|proc_added|rx_added|inv_saved)(&|$)/;
function store(key, value) {
  try {
    if (value === null) sessionStorage.removeItem(key);
    else sessionStorage.setItem(key, value);
  } catch (_) { /* storage blocked */ }
}
function recall(key) {
  let v = null;
  try { v = sessionStorage.getItem(key); } catch (_) { /* storage blocked */ }
  store(key, null);
  return v;
}
function setDirty(form) {
  guard.forms.add(form);
  showDirty();
}
function setSaved(form) {
  guard.forms.delete(form);
  showDirty();
}
function showDirty() {
  const dirty = guard.forms.size > 0;
  const saved = document.querySelector('.save-state .saved');
  const unsaved = document.querySelector('[data-unsaved-state]');
  if (unsaved) unsaved.hidden = !dirty;
  if (saved) saved.hidden = dirty;
}
function openTooth() {
  return [...document.querySelectorAll('dc-odontogram')].find((o) => o.unsaved);
}
function saveButton(form) {
  return [...form.elements].find((b) => b.matches('button[data-save-plain]'));
}
// Asks what to do with unsaved work before `go` runs. `to`: the page `go` opens;
// `pending`: the form `go` sends, which is itself not "unsaved work" here.
function askUnsaved(go, to, pending) {
  const chart = openTooth();
  if (chart) { chart.warnUnsaved(); return; }
  Object.assign(guard, { go, to: to || null, pending: pending || null });
  const ask = document.getElementById('unsaved');
  ask.querySelector('[data-unsaved-failed]').hidden = true;
  ask.showModal();
}
// Saves a form without leaving the page: the same request as its save button, and the
// same answer (a redirect with ?msg=…). False when the server refused it.
async function saveInPlace(form) {
  try {
    // The attribute: a button named "action" hides the property of the same name.
    const r = await fetch(form.getAttribute('action'), {
      method: 'POST',
      credentials: 'same-origin',
      body: new URLSearchParams(new FormData(form, saveButton(form))),
    });
    seen();
    if (!r.redirected || !SAVED.test(new URL(r.url).search)) return false;
    setSaved(form);
    return true;
  } catch (_) {
    return false;
  }
}
async function saveFirst(ask) {
  const others = [...guard.forms].filter((f) => f !== guard.pending);
  const typed = guard.pending && guard.forms.has(guard.pending);
  // One form: an ordinary save, whose page shows any error. A link is then followed; a
  // waiting button (print, issue) is pressed again on the fresh page, so that it never
  // acts on, or asks about, figures from before the save.
  if (others.length === 1 && !typed) {
    ask.close();
    store('dc-go', guard.to);
    others[0].requestSubmit(saveButton(others[0]));
    return;
  }
  for (const form of others) {
    if (await saveInPlace(form)) continue;
    ask.querySelector('[data-unsaved-failed]').hidden = false;
    return;
  }
  ask.close();
  if (guard.pending && !typed) location.replace(`${location.pathname}?msg=saved`);
  else guard.go();
}
{
  // Runs before the first paint: finish a "save first" once the save went through.
  const go = recall('dc-go');
  if (go && SAVED.test(location.search) && go.startsWith('/') && !go.startsWith('//')) location.replace(go);
}
document.addEventListener('DOMContentLoaded', () => {
  // Shown again with an error: nothing of it is saved yet. Go to the first problem.
  const problem = [...document.querySelectorAll('form[data-guard] :is(.field-error:not([data-ohis-pair]), .error[role="alert"])')][0];
  const summary = document.querySelector('[data-error-summary]');
  if (summary && document.querySelector('form[data-guard]')) setDirty(document.querySelector('form[data-guard]'));
  if (problem && !summary) {
    const form = problem.closest('form');
    setDirty(form);
    const box = form.querySelector('[data-ohis]');
    if (box) ohisUpdate(box);
    // The half-scored tooth, the field above the message, or the start of the form.
    const half = form.querySelector('.half input[value=""]:checked');
    const near = problem.parentElement !== form && problem.parentElement.querySelector('input:not([type="hidden"]), textarea, select');
    const at = half || near || form.querySelector('input:not([type="hidden"]), textarea, select') || form;
    (half || near ? at : problem).scrollIntoView({ block: 'center' });
    at.focus({ preventScroll: true });
  }
  const y = recall('dc-y');
  if (y !== null && !problem && /[?&]msg=/.test(location.search)) scrollTo({ top: Number(y), behavior: 'instant' });
});
for (const type of ['input', 'change']) {
  document.addEventListener(type, (e) => {
    const form = e.target.form;
    if (form && form.matches('[data-guard]')) setDirty(form);
  });
}
function stopSubmit(e) {
  e.preventDefault();
  e.stopImmediatePropagation();
}
document.addEventListener('submit', (e) => {
  const form = e.target;
  if (e.defaultPrevented || form.getAttribute('method') === 'dialog') return;
  // Logged out while the page stayed open: sending would only lose the text.
  const idle = document.getElementById('idle');
  if (idle && idle.dataset.over && !form.matches('[action="/login"]')) {
    stopSubmit(e);
    if (!idle.open) idle.showModal();
    return;
  }
  // A second press while the first is on its way: once is enough (a payment!).
  if (form.dataset.sent) { stopSubmit(e); return; }
  const chart = openTooth();
  if (chart) {
    stopSubmit(e);
    store('dc-go', null);
    chart.warnUnsaved();
    return;
  }
  // Another form while this one is not saved: it would lose or, in print, miss the text.
  if (!guard.leaving && [...guard.forms].some((f) => f !== form)) {
    stopSubmit(e);
    askUnsaved(() => form.requestSubmit(e.submitter), null, form);
    return;
  }
  // Asked once more: it cannot be undone, or it states a fact.
  const from = e.submitter && e.submitter.dataset.confirm ? e.submitter : form;
  if (from.dataset.confirm && !form.dataset.sure) {
    stopSubmit(e);
    const ask = document.getElementById(from.dataset.confirm);
    if (from.dataset.confirmItem) ask.querySelector('[data-confirm-text]').textContent = from.dataset.confirmItem;
    ask.asked = { form, submitter: e.submitter };
    ask.showModal();
    return;
  }
  delete form.dataset.sure;
  form.dataset.sent = '1';
  // Still here after a while: the request failed or opened elsewhere, so allow it again.
  setTimeout(() => { delete form.dataset.sent; }, form.target === '_blank' ? 1500 : 10000);
  if (form.target === '_blank' || form.hasAttribute('hx-post')) {
    guard.leaving = false; // this page stays open
    if (form.target === '_blank') guard.printed = true;
    return;
  }
  guard.leaving = true;
  // A plain save comes back to the same place on the page.
  if (form.matches('[data-guard]') && !(e.submitter && e.submitter.name === 'next')) store('dc-y', String(Math.round(scrollY)));
}, true);
document.addEventListener('click', (e) => {
  const b = e.target.closest && e.target.closest('[data-confirm-yes], [data-confirm-no]');
  if (!b) return;
  const ask = b.closest('dialog');
  ask.close();
  const { form, submitter } = ask.asked;
  if (!b.matches('[data-confirm-yes]')) {
    guard.leaving = false; // staying after all
    return;
  }
  form.dataset.sure = '1';
  form.requestSubmit(submitter);
});
// An upload replaces its form in place: what was in it is saved.
document.addEventListener('htmx:afterRequest', (e) => {
  const form = e.target.closest && e.target.closest('form');
  if (form) delete form.dataset.sent;
});
document.addEventListener('htmx:afterSwap', () => {
  const gone = [...guard.forms].filter((f) => !f.isConnected);
  if (!gone.length) return;
  const go = recall('dc-go');
  gone.forEach(setSaved);
  if (go && !document.querySelector('#attachments .error')) location.href = go;
});
// Coming back with the browser's Back button: the page is live again, so guard it again.
addEventListener('pageshow', () => {
  guard.leaving = false;
  for (const f of document.querySelectorAll('form[data-sent]')) delete f.dataset.sent;
});
// Back from a printed document in its own tab: show the new state (what to do next, the
// list of documents), unless something here is not saved.
addEventListener('focus', () => {
  if (!guard.printed || guard.forms.size || openTooth() || document.querySelector('dialog[open]')) return;
  guard.printed = false;
  store('dc-y', String(Math.round(scrollY)));
  location.replace(`${location.pathname}?msg=`);
});
addEventListener('beforeunload', (e) => {
  if (!guard.leaving && (guard.forms.size || openTooth())) e.preventDefault();
});
document.addEventListener('click', (e) => {
  const a = e.target.closest && e.target.closest('a[href]');
  if (!a || !document.getElementById('unsaved') || e.defaultPrevented || e.button !== 0) return;
  if (e.ctrlKey || e.metaKey || e.shiftKey || a.target === '_blank') return;
  const to = new URL(a.href, location.href);
  if (to.origin !== location.origin) return;
  if (to.pathname === location.pathname && to.search === location.search && to.hash) return;
  if (!guard.forms.size && !openTooth()) return;
  e.preventDefault();
  askUnsaved(() => { location.href = to.href; }, to.pathname + to.search + to.hash);
});
document.addEventListener('click', (e) => {
  const b = e.target.closest && e.target.closest('[data-unsaved]');
  if (!b) return;
  const ask = document.getElementById('unsaved');
  if (b.dataset.unsaved === 'save') {
    saveFirst(ask);
    return;
  }
  ask.close();
  if (b.dataset.unsaved === 'discard') {
    guard.leaving = true;
    guard.go();
  }
});
// Ctrl+S saves, Ctrl+Enter saves and goes on (Cmd on a Mac).
document.addEventListener('keydown', (e) => {
  if (!(e.ctrlKey || e.metaKey) || e.altKey || e.shiftKey || e.repeat) return;
  const save = e.key === 's' || e.key === 'S';
  if (!save && e.key !== 'Enter') return;
  if (document.querySelector('dialog[open]')) return;
  if (e.target.closest && e.target.closest('[data-pop]')) return;
  const panel = e.target.closest && e.target.closest('.odo-panel');
  if (panel) {
    // In the tooth editor both save the tooth.
    e.preventDefault();
    const tooth = panel.querySelector('[data-save]');
    if (tooth) tooth.click();
    return;
  }
  const form = [...guard.forms].pop() || document.getElementById('step-form');
  if (!form || !form.matches('[data-guard]')) return;
  const button = save ? saveButton(form) : [...form.elements].find((b) => b.name === 'next' && b.type === 'submit');
  if (save) e.preventDefault(); // never the browser's "save page"
  if (!button) return;
  e.preventDefault();
  button.click();
});
// Enter in a code search searches (it already does while typing); it never adds the form.
document.addEventListener('keydown', (e) => {
  if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey && e.target.matches && e.target.matches('form[data-guard] input[type="search"]')) e.preventDefault();
});
// "Record allergies now" from the checklist opens the form in the patient bar.
document.addEventListener('click', (e) => {
  if (!e.target.closest || !e.target.closest('[data-open-allergy]')) return;
  const pop = document.querySelector('.bar > details[data-pop]');
  // After the click that opened it, which would otherwise close it as an outside click.
  if (pop) setTimeout(() => { pop.open = true; }, 0);
});

// "Late entry" on the start-visit form: the real time is asked only then, and is needed.
document.addEventListener('change', (e) => {
  const form = e.target.name === 'late_entry' && e.target.closest('form[data-late]');
  if (form) form.elements.late_at.required = e.target.checked;
});

// On phones the step list is a strip: keep the current step in the middle of it.
document.addEventListener('DOMContentLoaded', () => {
  const rail = document.querySelector('.rail');
  const current = rail && rail.querySelector('a[aria-current="step"]');
  if (current) rail.scrollLeft = Math.max(0, current.offsetLeft - (rail.clientWidth - current.offsetWidth) / 2);
});

// Sidebar. app.js loads in <head> without defer, so the folded state (kept per
// browser) is restored before the first paint.
try {
  if (localStorage.getItem('dc-sidebar') === 'folded') {
    document.documentElement.classList.add('sidebar-folded');
    // A link was followed from the open (peeking) sidebar: keep it open on the
    // new page, where the mouse still is, instead of closing and reopening it.
    if (sessionStorage.getItem('dc-peek') === '1') {
      document.documentElement.classList.add('peek-boot');
    }
  }
  sessionStorage.removeItem('dc-peek');
} catch (_) { /* storage blocked: the sidebar stays open */ }

// The fold button pins the sidebar open (pressed) or folds it to icons.
function syncSidebarFold() {
  const folded = document.documentElement.classList.contains('sidebar-folded');
  for (const b of document.querySelectorAll('[data-sidebar-fold]')) {
    b.setAttribute('aria-pressed', folded ? 'false' : 'true');
  }
}
document.addEventListener('DOMContentLoaded', syncSidebarFold);

// Folded sidebar "peek": it opens over the page while the mouse is on it, while
// keyboard focus is in it, or while the account menu is open. Desktop only; on
// phones the sidebar is a drawer.
const peek = { hover: false, suppressed: false, timer: 0 };
const wide = window.matchMedia('(min-width: 62.0625rem)');

function updatePeek(delay) {
  const side = document.getElementById('sidebar');
  if (!side) return;
  const folded = document.documentElement.classList.contains('sidebar-folded');
  const keyboard = side.contains(document.activeElement) && side.querySelector(':focus-visible') !== null;
  const menuOpen = side.querySelector('details[data-account-menu][open]') !== null;
  const want = folded && wide.matches && !peek.suppressed && (peek.hover || keyboard || menuOpen);
  clearTimeout(peek.timer);
  if (want === side.classList.contains('peek')) return;
  // A short pause, so that crossing the rail on the way to the page does not open it.
  peek.timer = setTimeout(() => side.classList.toggle('peek', want), delay || 0);
}

document.addEventListener('DOMContentLoaded', () => {
  const side = document.getElementById('sidebar');
  if (!side) return;
  side.addEventListener('pointerenter', (e) => {
    if (e.pointerType !== 'mouse') return;
    peek.hover = true;
    updatePeek(120);
  });
  side.addEventListener('pointerleave', (e) => {
    if (e.pointerType !== 'mouse') return;
    peek.hover = false;
    peek.suppressed = false;
    updatePeek(200);
  });
  if (document.documentElement.classList.contains('peek-boot')) {
    side.classList.add('peek');
    document.documentElement.classList.remove('peek-boot');
    peek.hover = true;
    // The first mouse move tells where the mouse really is.
    document.addEventListener('pointermove', (e) => {
      if (e.pointerType === 'mouse' && !side.contains(e.target)) {
        peek.hover = false;
        updatePeek(200);
      }
    }, { once: true });
  }
  side.addEventListener('click', (e) => {
    if (side.classList.contains('peek') && e.target.closest && e.target.closest('a[href]')) {
      try { sessionStorage.setItem('dc-peek', '1'); } catch (_) { /* ignore */ }
    }
  });
  side.addEventListener('focusin', () => updatePeek(0));
  side.addEventListener('focusout', () => setTimeout(() => {
    if (!side.contains(document.activeElement) && !peek.hover) peek.suppressed = false;
    updatePeek(0);
  }, 0));
  side.addEventListener('toggle', () => updatePeek(0), true);
  wide.addEventListener('change', () => updatePeek(0));
});

// A small form opens with the cursor in it.
document.addEventListener('toggle', (e) => {
  if (!e.target.matches || !e.target.matches('details[data-pop]') || !e.target.open) return;
  const first = e.target.querySelector('.pop-panel :is(input:not([type="hidden"]), select, textarea, button)');
  if (first) first.focus({ preventScroll: true });
}, true);

function setDrawer(open) {
  document.body.classList.toggle('nav-open', open);
  for (const b of document.querySelectorAll('[data-nav-toggle]')) {
    b.setAttribute('aria-expanded', open ? 'true' : 'false');
  }
}

// The account menu and the small forms behind a button (details[data-pop]).
const MENUS = 'details[data-account-menu], details[data-pop]';
function closeMenus(except) {
  for (const d of document.querySelectorAll(MENUS)) {
    if (d !== except) d.open = false;
  }
}

document.addEventListener('click', (e) => {
  const t = e.target;
  if (!t.closest) return;
  // Desktop: fold the sidebar to icons, or pin it open again.
  if (t.closest('[data-sidebar-fold]')) {
    const folded = document.documentElement.classList.toggle('sidebar-folded');
    try { localStorage.setItem('dc-sidebar', folded ? 'folded' : 'open'); } catch (_) { /* ignore */ }
    closeMenus();
    syncSidebarFold();
    // Folding shuts it at once, under the mouse too; it peeks again on the next visit.
    peek.suppressed = folded;
    const side = document.getElementById('sidebar');
    if (side) side.classList.remove('peek');
    updatePeek(0);
    return;
  }
  // Phone: the sidebar is a drawer.
  if (t.closest('[data-nav-toggle]')) {
    setDrawer(!document.body.classList.contains('nav-open'));
    return;
  }
  if (t.closest('[data-nav-close]')) {
    setDrawer(false);
    return;
  }
  // A click outside closes an open menu.
  closeMenus(t.closest(MENUS));
});

document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape') return;
  const menu = [...document.querySelectorAll(MENUS)].find((d) => d.open);
  if (menu) {
    menu.open = false;
    menu.querySelector('summary').focus();
    return;
  }
  if (document.body.classList.contains('nav-open')) {
    setDrawer(false);
    const toggle = document.querySelector('[data-nav-toggle]');
    if (toggle) toggle.focus();
  }
});

// Extra-oral "normal" quick fill: only empty fields get the normal finding.
document.addEventListener('DOMContentLoaded', () => {
  for (const box of document.querySelectorAll('[data-fill-normal-box]')) box.hidden = false;
});
document.addEventListener('click', (e) => {
  const btn = e.target.closest && e.target.closest('button[data-fill-normal]');
  if (!btn) return;
  for (const field of btn.form.querySelectorAll('input[data-normal]')) {
    if (field.value.trim() !== '') continue;
    field.value = field.dataset.normal;
    field.dispatchEvent(new Event('change', { bubbles: true })); // counts as unsaved work
  }
});

// Consent signer: fill in the patient, or clear the fields for a parent or guardian.
document.addEventListener('DOMContentLoaded', () => {
  for (const box of document.querySelectorAll('[data-signer-box]')) box.hidden = false;
});
document.addEventListener('click', (e) => {
  const btn = e.target.closest && e.target.closest('button[data-signer]');
  if (!btn) return;
  const box = btn.closest('[data-signer-box]');
  const f = btn.form.elements;
  const self = btn.dataset.signer === 'self';
  f.signer_name.value = self ? box.dataset.name : '';
  f.signer_age.value = self ? box.dataset.age : '';
  f.signer_address.value = self ? box.dataset.address : '';
  f.signer_relationship.value = self ? box.dataset.relationship : '';
  f.signer_name.dispatchEvent(new Event('change', { bubbles: true })); // counts as unsaved work
  if (!self) f.signer_name.focus();
});

// Error summary (D-091): lists the fields that have an error as links, marks them
// invalid and moves focus to the summary so the first problem is not missed.
document.addEventListener('DOMContentLoaded', () => {
  const summary = document.querySelector('[data-error-summary]');
  if (!summary) return;
  const list = document.createElement('ul');
  for (const err of document.querySelectorAll('.field-error')) {
    const box = err.parentElement;
    const field = box && box.querySelector('input:not([type=hidden]), select, textarea');
    if (!field || !field.id) continue;
    // The field's label, or for a tick inside its own label the fieldset's legend.
    const label =
      document.querySelector(`label[for="${field.id}"]`) ||
      (field.closest('.seg') && field.closest('.seg').querySelector('legend')) ||
      (box.tagName === 'FIELDSET' && box.querySelector('legend')) ||
      field.closest('label');
    if (!label) continue;
    field.setAttribute('aria-invalid', 'true');
    const link = document.createElement('a');
    link.href = `#${field.id}`;
    link.textContent = `${label.textContent.trim()}: ${err.textContent.trim()}`;
    link.addEventListener('click', (e) => {
      e.preventDefault();
      field.scrollIntoView({ block: 'center' });
      field.focus();
    });
    const item = document.createElement('li');
    item.append(link);
    list.append(item);
  }
  if (list.children.length) summary.append(list);
  summary.tabIndex = -1;
  summary.scrollIntoView({ block: 'start' });
  summary.focus();
});

// Global search box in the sidebar (D-099). Ctrl+K (Cmd+K) or "/" puts the cursor in
// it; on phones, where the sidebar is a drawer, they open the search page instead.
// Escape or a click outside closes the suggestions; arrow keys move through them.
function searchInput() {
  return document.getElementById('gs-q');
}
function clearSuggest() {
  const box = document.getElementById('gs-suggest');
  if (box && box.firstChild) box.replaceChildren();
}
function editing(el) {
  return el && (el.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(el.tagName));
}
document.addEventListener('keydown', (e) => {
  const k = e.key && e.key.toLowerCase();
  const combo = k === 'k' && (e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey;
  const slash = e.key === '/' && !e.ctrlKey && !e.metaKey && !e.altKey && !editing(document.activeElement);
  if (!combo && !slash) return;
  const input = searchInput();
  if (!input) return;
  e.preventDefault();
  if (!wide.matches) {
    location.href = '/search';
    return;
  }
  const side = document.getElementById('sidebar');
  if (side && document.documentElement.classList.contains('sidebar-folded')) {
    peek.suppressed = false;
    side.classList.add('peek');
  }
  input.focus();
  input.select();
});
document.addEventListener('keydown', (e) => {
  const form = e.target.closest && e.target.closest('[data-gs]');
  if (!form) return;
  const items = [...form.querySelectorAll('.gs-suggest .gs-item')];
  if (e.key === 'Escape') {
    if (items.length) {
      clearSuggest();
      searchInput().focus();
    }
    return;
  }
  if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp') return;
  if (!items.length) return;
  e.preventDefault();
  const at = items.indexOf(document.activeElement);
  let next;
  if (e.key === 'ArrowDown') next = at < 0 ? items[0] : items[Math.min(at + 1, items.length - 1)];
  else next = at <= 0 ? searchInput() : items[at - 1];
  next.focus();
});
document.addEventListener('click', (e) => {
  if (!(e.target.closest && e.target.closest('[data-gs]'))) clearSuggest();
});

// The queue reloads itself; not while a menu in it is open or a button in it has the
// focus, or it would be pulled away under the user's hand.
document.addEventListener('htmx:beforeSwap', (e) => {
  const box = e.detail.target;
  if (!box || !box.matches || !box.matches('[data-queue]')) return;
  if (box.querySelector('details[open]') || (box.contains(document.activeElement) && box.querySelector(':focus-visible'))) {
    e.detail.shouldSwap = false;
  }
});

// The server logs out after 15 minutes without a request (data-idle, in seconds). Two
// minutes before, ask; the answer is an ordinary light request. The last request is
// shared between tabs, since they share the login.
const IDLE_WARN = 120000;
let seenHere = Date.now();
function seen() {
  seenHere = Date.now();
  try { localStorage.setItem('dc-seen', String(seenHere)); } catch (_) { /* storage blocked */ }
}
function lastSeen() {
  let v = 0;
  try { v = Number(localStorage.getItem('dc-seen')) || 0; } catch (_) { /* storage blocked */ }
  return Math.max(seenHere, v);
}
function idleOver(ask) {
  // Nothing to lose: leave the record instead of keeping it on an unattended screen.
  if (!guard.forms.size && !openTooth()) {
    guard.leaving = true;
    location.href = '/login';
    return;
  }
  ask.querySelector('[data-idle-soon]').hidden = true;
  ask.querySelector('[data-idle-over]').hidden = false;
  const state = document.querySelector('[data-unsaved-state]');
  if (state) state.textContent = ask.querySelector('[data-idle-over] h2').textContent;
  if (!ask.open) ask.showModal();
}
function idleCheck() {
  const ask = document.getElementById('idle');
  const limit = Number(document.body.dataset.idle) * 1000;
  if (!ask || !limit || ask.dataset.over) return;
  const quiet = Date.now() - lastSeen();
  if (quiet >= limit) {
    ask.dataset.over = '1';
    idleOver(ask);
  } else if (quiet >= limit - IDLE_WARN) {
    if (!ask.open) ask.showModal();
  } else if (ask.open) {
    ask.close(); // answered in another tab
  }
}
document.addEventListener('DOMContentLoaded', () => {
  if (!document.body.dataset.idle) return;
  seen();
  setInterval(idleCheck, 5000);
  document.addEventListener('visibilitychange', idleCheck);
  document.addEventListener('htmx:afterRequest', seen);
  document.addEventListener('dc:request', seen);
  const ask = document.getElementById('idle');
  // Escape is no answer to "you will be logged out".
  ask.addEventListener('cancel', (e) => { if (!ask.dataset.over) e.preventDefault(); });
  ask.addEventListener('click', async (e) => {
    if (e.target.closest('[data-idle-look]')) ask.close();
    if (e.target.closest('[data-idle-login]')) {
      guard.leaving = true;
      location.href = '/login';
    }
    if (!e.target.closest('[data-idle-stay]')) return;
    try {
      const r = await fetch('/queue/table', { credentials: 'same-origin' });
      if (r.redirected || !r.ok) {
        ask.dataset.over = '1';
        idleOver(ask);
        return;
      }
      seen();
      ask.close();
    } catch (_) { /* offline: the question stays */ }
  });
});
