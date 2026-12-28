import { feedbackCopy } from './mobile-copy.js';

export function setupUpdateFeedback(getLocale, openDestination) {
  const byId = id => document.getElementById('update-feedback' + id);
  const field = byId('-text');
  const copy = byId('-copy');
  let status = '';

  function render() {
    const labels = feedbackCopy[getLocale()] || feedbackCopy['en-US'];
    for (const [id, key] of [['title', 'feedbackTitle'], ['help', 'feedbackHelp'],
      ['label', 'feedbackLabel'], ['copy', 'feedbackCopy'], ['open', 'feedbackOpen']]) {
      byId('-' + id).textContent = labels[key];
    }
    byId('-status').textContent = labels[status] || '';
  }

  field.addEventListener('input', () => {
    copy.disabled = !field.value.trim();
    status = '';
    render();
  });
  copy.addEventListener('click', async () => {
    const draft = field.value;
    if (!draft.trim()) return;
    try {
      await navigator.clipboard.writeText(draft);
      if (field.value === draft) status = 'feedbackCopied';
    } catch {
      if (field.value === draft) status = 'feedbackCopyFailed';
    }
    render();
  });
  byId('-open').addEventListener('click', async () => {
    try {
      await openDestination();
    } catch {
      status = 'feedbackOpenFailed';
      render();
    }
  });
  byId('').hidden = false;
  render();
  return render;
}
