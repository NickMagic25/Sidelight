// These switches affect the signed copy on the device. The original IPA in the library stays intact.
const flags = [
  ['stripAddons', 'Remove all add-ons',
    'Leave out app extensions, Apple Watch apps and App Clips, including those added in later versions. This saves App IDs but can disable features like widgets.'],
  ['fileSharing', 'Force file sharing', 'Make this app’s documents available for file sharing.'],
  ['gameMode', 'Force Game Mode'],
  ['proMotion', 'Force ProMotion'],
  ['ipadFullScreen', 'Force full screen on iPad'],
];

const nameOf = (options) => typeof options?.name === 'string' ? options.name : '';
function summary(options) {
  const selected = flags.filter(([key]) => options?.[key] === true).map(([, text]) => text);
  if (nameOf(options)) selected.unshift(`“${options.name}”`);
  return selected.join(' · ');
}

/** A draft belongs to a single archive. A retry after an uncertain install must use exactly the options sent. */
export function installOptions({ el, icon, changed }) {
  const drafts = new Map();
  const dialog = el('dialog', { class: 'sheet extra', 'aria-labelledby': 'options-title' });
  document.body.append(dialog);

  const previous = (app, last) => last?.appId === app.id && last.action === 'install' && last.status !== 'succeeded';
  const recovering = (app, last) => previous(app, last) && last.status === 'uncertain';

  function value(app, last) {
    if (recovering(app, last)) return last.options;
    if (drafts.has(app.id)) return drafts.get(app.id);
    return previous(app, last) ? last.options : undefined;
  }

  function control(app, item, last, waits) {
    if (item) drafts.delete(app.id);
    const saved = item ? item.options : value(app, last);
    const detail = summary(saved);
    if (item || recovering(app, last)) {
      return detail ? el('p', { class: 'fine options-saved' }, item ? 'Saved options' : 'Options for retry', ' · ', el('bdi', {}, detail)) : null;
    }
    return el('button', {
      type: 'button', class: 'edit-options', 'data-key': 'options', 'aria-haspopup': 'dialog', disabled: waits,
      on: { click: () => edit(app, saved) },
    }, el('span', {}, 'Install options', el('bdi', { class: 'fine' }, detail || 'Use the app’s defaults')), icon('chev'));
  }

  function edit(app, saved) {
    const owner = document.getElementById('device');
    const close = () => dialog.close();
    const title = el('h2', { id: 'options-title', tabindex: '-1' }, 'Install options');
    const name = el('input', { type: 'text', placeholder: app.name, autocomplete: 'off', spellcheck: 'false',
      'aria-describedby': 'name-help name-error' });
    name.value = nameOf(saved);
    const error = el('p', { class: 'error', id: 'name-error', role: 'alert', hidden: true });
    const inputs = new Map();
    const choices = flags.map(([key, label, description]) => {
      const id = `option-${key}`;
      const field = el('input', { type: 'checkbox', role: 'switch', 'aria-describedby': description ? id : undefined });
      field.checked = saved?.[key] === true;
      inputs.set(key, field);
      return el('div', {}, el('label', { class: 'toggle' }, label, field),
        description ? el('p', { class: 'fine', id }, description) : null);
    });

    const form = el('form', {},
      el('label', { class: 'field' }, 'Name on the Home Screen', name),
      el('p', { class: 'fine', id: 'name-help' }, 'Leave blank to keep the original name.'),
      error, ...choices,
      el('button', { type: 'submit', class: 'btn primary wide' }, 'Apply options'),
      el('button', { type: 'button', class: 'btn quiet wide', on: { click: close } }, 'Cancel'));
    form.addEventListener('submit', (event) => {
      event.preventDefault();
      const text = name.value.trim();
      if ([...text].length > 60 || /\p{Cc}/u.test(text)) {
        error.textContent = 'Use up to 60 characters, without control characters.';
        error.hidden = false;
        name.setAttribute('aria-invalid', 'true');
        name.focus();
        return;
      }
      const next = text ? { name: text } : {};
      for (const [key, input] of inputs) if (input.checked) next[key] = true;
      // Recording an explicit reset also overrides any settings from a failed attempt.
      close();
      // The user might have navigated back, or another client installed this app while the sheet was open.
      if (!owner?.isConnected || !owner.querySelector('.edit-options')) return;
      drafts.set(app.id, Object.keys(next).length ? next : undefined);
      changed();
    });
    dialog.replaceChildren(
      el('div', { class: 'account-head' }, title,
        el('button', { class: 'iconbtn', type: 'button', 'aria-label': 'Close', on: { click: close } }, icon('close'))),
      el('p', {}, 'The server keeps these settings for ', el('bdi', { class: 'whose' }, app.name),
        ' when it installs, updates or refreshes the app. The library copy stays unchanged.'), form);
    dialog.showModal();
    dialog.scrollTop = 0;
    title.focus({ preventScroll: true });
  }

  dialog.addEventListener('close', () => { if (!dialog.open) dialog.replaceChildren(); });
  const leave = () => dialog.close();
  addEventListener('popstate', leave);
  return { value, control, clear() {
    drafts.clear();
    removeEventListener('popstate', leave);
    dialog.close();
    dialog.remove();
  } };
}
