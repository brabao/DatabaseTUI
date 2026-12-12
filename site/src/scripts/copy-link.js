// The "copy link" buttons beside the headings of the docs (plugins/heading-copy-links.mjs):
// copies the full URL of the section, shows a tick for a moment and tells screen readers.
// Inlined in the <head> of every docs page by astro.config.mjs; one listener for the page.
document.addEventListener('click', async (event) => {
  const button = event.target instanceof Element && event.target.closest('[data-copy-link]');
  if (!button) return;
  const url = new URL(button.dataset.copyLink, location.href).href;
  const pt = document.documentElement.lang.toLowerCase().startsWith('pt');
  try {
    await navigator.clipboard.writeText(url);
  } catch {
    // No clipboard API (plain http, old browser): copy through a hidden field.
    const field = Object.assign(document.createElement('textarea'), { value: url });
    field.setAttribute('readonly', '');
    field.style.cssText = 'position:fixed;opacity:0';
    document.body.append(field);
    field.select();
    const ok = document.execCommand('copy');
    field.remove();
    if (!ok) return void (location.hash = button.dataset.copyLink);
  }
  const message = pt ? 'Link copiado' : 'Link copied';
  button.classList.add('is-copied');
  button.title = message;
  let status = document.getElementById('dtui-copy-status');
  if (!status) {
    status = Object.assign(document.createElement('div'), { id: 'dtui-copy-status', className: 'sr-only' });
    status.setAttribute('role', 'status');
    document.body.append(status);
  }
  status.textContent = '';
  requestAnimationFrame(() => (status.textContent = message));
  clearTimeout(button.copyTimer);
  button.copyTimer = setTimeout(() => {
    button.classList.remove('is-copied');
    button.title = pt ? 'Copiar link' : 'Copy link';
  }, 1600);
});
