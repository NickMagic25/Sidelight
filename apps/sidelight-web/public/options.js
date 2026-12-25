// These switches affect the signed copy on the device. The original IPA in the library stays intact.
const flags = [
  ['stripAddons', 'Remove all add-ons',
    'Leaves out every app extension, Apple Watch app and App Clip, including new ones in later versions. Features like widgets won’t be there.'],
  ['singleProfile', 'Register only the main app',
    'The app and the add-ons you keep share one App ID. Add-ons don’t get permissions of their own, so widgets, keyboards and others may not work. Sidelight on a computer calls this Only Register Main Bundle. When it’s off, the server uses its usual setting for this app.'],
  ['fileSharing', 'Force file sharing', 'Make this app’s documents available for file sharing.'],
  ['gameMode', 'Force Game Mode'],
  ['proMotion', 'Force ProMotion'],
  ['ipadFullScreen', 'Force full screen on iPad'],
];

const removedBy = (options) => Array.isArray(options?.removedAddons) ? options.removedAddons.filter((folder) => typeof folder === 'string') : [];
// A character that turns the reading direction could make one folder read as another.
const seen = (folder) => folder.replace(/[\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/g, '\uFFFD');
/** The folder is what the server goes by. Its name without the ending is what people read first. */
function addon(folder) {
  const kind = folder.startsWith('Watch/') ? 'Apple Watch app' : folder.startsWith('AppClips/') ? 'App Clip' : 'App extension';
  return { kind, title: seen(folder).slice(folder.lastIndexOf('/') + 1).replace(/\.(appex|app)$/i, '') };
}

const nameOf = (options) => typeof options?.name === 'string' ? options.name : '';
function summary(options) {
  const selected = flags.filter(([key]) => options?.[key] === true).map(([, text]) => text);
  const removed = removedBy(options);
  if (removed.length) {
    const names = removed.slice(0, 3).map((folder) => `\u2068${seen(folder)}\u2069`).join(', ');
    selected.unshift(`${removed.length === 1 ? 'Add-on' : `${removed.length} add-ons`} removed: ${names}${removed.length > 3 ? ` and ${removed.length - 3} more` : ''}`);
  }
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

  /** One tick for each add-on to keep. */
  function addons(app, saved) {
    const gone = removedBy(saved);
    // The server takes only folders it lists for this copy.
    const ticks = (app.addons ?? []).map((folder, index) => {
      const { kind, title } = addon(folder);
      const tick = el('input', { type: 'checkbox', 'aria-describedby': `addon-${index}` });
      tick.checked = !gone.includes(folder);
      return { folder, tick, row: el('label', { class: 'pick' }, tick,
        el('span', {}, el('bdi', {}, title), el('small', { id: `addon-${index}` }, `${kind} · `, el('bdi', { class: 'mono' }, seen(folder))))) };
    });
    const about = ticks.length ? 'Each add-on you keep usually needs its own App ID. A free Apple Account gets 10 a week. What you remove stays out in later versions too. New add-ons are kept.'
      : app.addons ? 'This version has none.' : 'The server lists no add-ons for this copy. If it has any, you can only keep them all or remove them all.';
    const box = el('fieldset', { class: 'addons', 'aria-describedby': 'addons-about' },
      el('legend', {}, 'Add-ons to keep'), el('p', { class: 'fine', id: 'addons-about' }, about), ...ticks.map(({ row }) => row));
    return { box, removed: () => ticks.filter(({ tick }) => !tick.checked).map(({ folder }) => folder) };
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
    const picks = addons(app, saved);
    const choices = new Map(flags.map(([key, label, description]) => {
      const id = `option-${key}`;
      const field = el('input', { type: 'checkbox', role: 'switch', 'aria-describedby': description ? id : undefined });
      field.checked = saved?.[key] === true;
      inputs.set(key, field);
      return [key, el('div', {}, el('label', { class: 'toggle' }, label, field),
        description ? el('p', { class: 'fine', id }, description) : null)];
    }));
    // Removing all of them says more than any list, so the list waits, with its ticks, in case this is turned off again.
    const strip = inputs.get('stripAddons');
    const hold = () => { picks.box.disabled = strip.checked; };
    strip.addEventListener('change', hold);
    hold();

    const form = el('form', {},
      el('label', { class: 'field' }, 'Name on the Home Screen', name),
      el('p', { class: 'fine', id: 'name-help' }, 'Leave blank to keep the original name.'),
      error, choices.get('stripAddons'), picks.box, ...flags.slice(1).map(([key]) => choices.get(key)),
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
      const removed = strip.checked ? [] : picks.removed();
      if (removed.length) next.removedAddons = removed;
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
