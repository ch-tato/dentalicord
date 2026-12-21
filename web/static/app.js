// Small page helpers; no text of its own (all text comes from the page, i18n).
// Every helper is optional: without JavaScript the forms still work, the server
// fills or parses the same values.

// Drug picker on the prescription step: copy the picked drug's defaults into the
// fields so they are visible (and editable) before saving.
document.addEventListener('change', (e) => {
  const pick = e.target.closest && e.target.closest('select[data-drug-pick]');
  if (!pick) return;
  const opt = pick.selectedOptions[0];
  if (!opt || !opt.value) return;
  const form = pick.form;
  for (const key of ['drug_name', 'strength', 'dosage_form', 'quantity', 'signa']) {
    const field = form.elements[key];
    if (field) field.value = opt.dataset[key] || '';
  }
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
function ohisUpdate(box) {
  const form = box.closest('form');
  const sel = (name) => form.querySelector(`select[name="${name}"]`);
  let n = 0, sd = 0, sc = 0, pairError = false;
  for (const d of form.querySelectorAll('select[name^="debris_"]')) {
    const c = sel(`calculus_${d.name.slice('debris_'.length)}`);
    if (!c) continue;
    if ((d.value === '') !== (c.value === '')) { pairError = true; continue; }
    if (d.value === '') continue;
    n += 1;
    sd += Number(d.value);
    sc += Number(c.value);
  }
  const h = (num) => Math.floor((num * 200 + n) / (2 * n));
  const text = (v) => `${Math.floor(v / 100)}.${String(v % 100).padStart(2, '0')}`;
  const dl = box.querySelector('dl');
  box.querySelector('[data-ohis-pair]').hidden = !pairError;
  if (pairError || n === 0) { dl.hidden = true; return; }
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
  if (!e.target.matches || !e.target.matches('select[name^="debris_"], select[name^="calculus_"]')) return;
  const box = e.target.form && e.target.form.querySelector('[data-ohis]');
  if (box) ohisUpdate(box);
});

// After a save on a visit step the page reloads with ?msg= or ?err=: bring the
// step tabs and the message into view instead of leaving the reader at the top.
// Otherwise keep the current visit step pill centered in its horizontal track on phones.
document.addEventListener('DOMContentLoaded', () => {
  const params = new URLSearchParams(location.search);
  if (params.has('msg') || params.has('err')) {
    const tabs = document.querySelector('.visit-head nav.steps');
    if (tabs) tabs.scrollIntoView({ block: 'start' });
  } else {
    const steps = document.querySelector('.visit-head nav.steps');
    const currentStep = steps && steps.querySelector('a[aria-current="step"]');
    if (steps && currentStep) {
      steps.scrollLeft = Math.max(0, currentStep.offsetLeft - (steps.clientWidth - currentStep.offsetWidth) / 2);
    }
  }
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

function setDrawer(open) {
  document.body.classList.toggle('nav-open', open);
  for (const b of document.querySelectorAll('[data-nav-toggle]')) {
    b.setAttribute('aria-expanded', open ? 'true' : 'false');
  }
}

function closeAccountMenus(except) {
  for (const d of document.querySelectorAll('details[data-account-menu][open]')) {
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
    closeAccountMenus();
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
  // Account menu: a click outside closes it.
  closeAccountMenus(t.closest('details[data-account-menu]'));
});

document.addEventListener('keydown', (e) => {
  if (e.key !== 'Escape') return;
  const menu = document.querySelector('details[data-account-menu][open]');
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
    if (field.value.trim() === '') field.value = field.dataset.normal;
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
