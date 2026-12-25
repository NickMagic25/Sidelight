// Adding a device to the server. It only makes a named place for one: pairing comes next, in its own setup.

import { mayHaveHappened } from './api.js';

export function addDevice({ el, icon, session, added }) {
  const dialog = el('dialog', { class: 'sheet extra devices', 'aria-labelledby': 'devices-title' });
  document.body.append(dialog);
  let sending = false;
  const close = () => dialog.close();

  function open() {
    if (dialog.open || !session()) return;
    const title = el('h2', { id: 'devices-title', tabindex: '-1' }, 'Add device');
    const name = el('input', { type: 'text', name: 'name', autocomplete: 'off', maxlength: '60', placeholder: 'Living room', 'aria-describedby': 'devices-error' });
    const kind = (value, label, checked) => {
      const input = el('input', { type: 'radio', name: 'platform', value });
      input.checked = checked;
      return el('label', { class: 'pick' }, input, el('span', {}, label));
    };
    const error = el('p', { class: 'error', id: 'devices-error', role: 'alert', hidden: true });
    const submit = el('button', { type: 'submit', class: 'btn primary wide' }, 'Add device');
    const form = el('form', { novalidate: true },
      el('fieldset', { class: 'addons' }, el('legend', {}, 'What kind of device?'), kind('ios', 'iPhone or iPad', true), kind('tvos', 'Apple TV', false)),
      el('label', { class: 'field' }, 'Name', name), error, submit,
      el('button', { type: 'button', class: 'btn quiet wide', on: { click: close } }, 'Cancel'));
    const fail = (text) => { error.textContent = text; error.hidden = false; name.focus(); };
    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      if (sending) return;
      const text = name.value.trim();
      if (!text || [...text].length > 60 || /\p{Cc}/u.test(text)) { fail('Give it a name of up to 60 characters.'); return; }
      const current = session();
      sending = true;
      error.hidden = true;
      submit.setAttribute('aria-disabled', 'true');
      submit.textContent = 'Adding…';
      let device = null;
      let problem = '';
      try { device = await current.addDevice(text, new FormData(form).get('platform')); } catch (caught) {
        problem = mayHaveHappened(caught) ? 'The server didn’t confirm this. Close this window and check your devices before you add it again.' : caught.message;
      }
      sending = false;
      if (current !== session()) return;
      if (device) { close(); added(device); return; }
      added(null);
      if (!form.isConnected) return;
      submit.removeAttribute('aria-disabled');
      submit.textContent = 'Add device';
      fail(problem);
    });
    dialog.replaceChildren(
      el('div', { class: 'account-head' }, title, el('button', { class: 'iconbtn', type: 'button', 'aria-label': 'Close', on: { click: close } }, icon('close'))),
      el('p', {}, 'Each device has its own pairing, Tailscale connection, apps and history on this server.'), form);
    dialog.showModal();
    title.focus({ preventScroll: true });
  }

  dialog.addEventListener('close', () => { if (!dialog.open) dialog.replaceChildren(); });
  return { open, close, clear() { dialog.close(); dialog.remove(); } };
}
