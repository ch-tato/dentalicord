// Small page helpers; no text of its own (all text comes from the page, i18n).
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
