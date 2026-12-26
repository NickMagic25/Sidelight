// These switches affect the signed copy on the device. The original IPA in the library stays intact.
const flags = [
  ['stripAddons', 'Remove all add-ons',
    'Leaves out every app extension, Apple Watch app and App Clip, including new ones in later versions. Features like widgets won’t be there.'],
  ['singleProfile', 'Register only the main app',
    'The app and the add-ons you keep share one App ID. Add-ons don’t get permissions of their own, so widgets, keyboards and others may not work. Sidelight on a computer calls this Only Register Main Bundle. When it’s off, the server uses its usual setting for this app.'],
  ['olderVersions', 'Support older versions', 'Lets the app install on system versions older than it asks for. It may still not work there.'],
  ['fileSharing', 'Force file sharing', 'Make this app’s documents available for file sharing.'],
  ['gameMode', 'Force Game Mode'],
  ['proMotion', 'Force ProMotion'],
  ['ipadFullScreen', 'Force full screen on iPad'],
  ['liquidGlass', 'Force Liquid Glass', 'Asks for the look of version 26 and later, even if the app wasn’t made for it.'],
  ['ellekit', 'Replace Substrate with ElleKit', 'For older tweaks that expect Substrate.'],
];
const NOT_ON_TV = ['gameMode', 'proMotion', 'ipadFullScreen'];
// Only these apps sign others with the server's certificate. The server checks again.
const signsApps = (app) => /sidestore|altstore|livecontainer/i.test(`${app.bundleId} ${app.name}`);
const SHARE = 'Share the signing key';

const removedBy = (options) => Array.isArray(options?.removedAddons) ? options.removedAddons.filter((folder) => typeof folder === 'string') : [];
// A character that turns the reading direction could make one folder read as another.
const seen = (folder) => folder.replace(/[\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/g, '\uFFFD');
/** The folder is what the server goes by. Its name without the ending is what people read first. */
function addon(folder) {
  const kind = folder.startsWith('Watch/') ? 'Apple Watch app' : folder.startsWith('AppClips/') ? 'App Clip' : 'App extension';
  return { kind, title: seen(folder).slice(folder.lastIndexOf('/') + 1).replace(/\.(appex|app)$/i, '') };
}

const text = (options, key) => typeof options?.[key] === 'string' ? options[key] : '';
const tweaksOf = (options) => Array.isArray(options?.tweaks) ? options.tweaks.filter((id) => typeof id === 'string') : [];
const quoted = (words) => `\u2068${seen(words)}\u2069`;
/** Apple renews what an Apple Account signs. Nothing else can be refreshed. */
export const renewable = (options) => !text(options, 'certificateId') && options?.signing !== 'keep' && options?.signing !== 'adhoc';

/** A draft belongs to one archive on one device. A retry after an uncertain install must use exactly the options sent. */
export function installOptions({ el, icon, changed, assets, isAdmin }) {
  const drafts = new Map();
  const dialog = el('dialog', { class: 'sheet extra options', 'aria-labelledby': 'options-title' });
  document.body.append(dialog);

  const keyOf = (app, device) => `${device?.id ?? ''}/${app.id}`;
  const previous = (app, last) => last?.appId === app.id && last.action === 'install' && last.status !== 'succeeded';
  const recovering = (app, last) => previous(app, last) && last.status === 'uncertain';
  const file = (id) => (isAdmin() ? quoted(assets.nameOf(id) || 'a file no longer on the server') : 'a file an admin chose');

  function summary(options) {
    const said = [];
    const removed = removedBy(options);
    if (text(options, 'name')) said.push(`“${quoted(options.name)}”`);
    if (text(options, 'identifier')) said.push(`Identifier ${quoted(options.identifier)}`);
    if (text(options, 'version')) said.push(`Version ${quoted(options.version)}`);
    if (options?.signing === 'keep') said.push('Signature kept as it came');
    if (options?.signing === 'adhoc') said.push('Ad hoc signature');
    if (text(options, 'certificateId')) said.push(`Signed with ${file(options.certificateId)}`);
    if (options?.shareKey === true) said.push('Signing key inside');
    if (removed.length) {
      const names = removed.slice(0, 3).map(quoted).join(', ');
      said.push(`${removed.length === 1 ? 'Add-on' : `${removed.length} add-ons`} removed: ${names}${removed.length > 3 ? ` and ${removed.length - 3} more` : ''}`);
    }
    for (const [key, label] of flags) if (options?.[key] === true) said.push(label);
    if (tweaksOf(options).length) said.push(`Tweaks: ${tweaksOf(options).map(file).join(', ')}`);
    if (text(options, 'entitlementsId')) said.push(`Entitlements: ${file(options.entitlementsId)}`);
    if (text(options, 'iconId')) said.push(`Icon: ${file(options.iconId)}`);
    return said.join(' · ');
  }

  function value(app, last, device) {
    if (recovering(app, last)) return last.options;
    if (drafts.has(keyOf(app, device))) return drafts.get(keyOf(app, device));
    return previous(app, last) ? last.options : undefined;
  }

  function control(app, item, last, waits, device) {
    if (item) drafts.delete(keyOf(app, device));
    const saved = item ? item.options : value(app, last, device);
    const detail = summary(saved);
    if (item || recovering(app, last)) {
      return detail ? el('p', { class: 'fine options-saved' }, item ? 'Saved options' : 'Options for retry', ' · ', el('bdi', {}, detail)) : null;
    }
    return el('button', {
      type: 'button', class: 'edit-options', 'data-key': 'options', 'aria-haspopup': 'dialog', disabled: waits,
      on: { click: () => {
        const owner = document.getElementById('device');
        edit(app, saved, device, { title: 'Install options', submit: 'Apply options',
          intro: ' when it installs, updates or refreshes the app. The library copy stays unchanged.',
          done(next) {
            // The user might have navigated back, or another client installed this app while the sheet was open.
            if (!owner?.isConnected || !owner.querySelector('[data-key=options]')) return;
            drafts.set(keyOf(app, device), next);
            changed();
          } });
      } },
    }, el('span', {}, 'Install options', el('bdi', { class: 'fine' }, detail || 'Use the app’s defaults')), icon('chev'));
  }

  /** One tick for each add-on to keep. */
  function addons(app, saved) {
    const gone = removedBy(saved);
    // The server takes only folders it lists for this copy.
    const ticks = (app.addons ?? []).map((folder, index) => {
      const { kind, title } = addon(folder);
      const tick = el('input', { type: 'checkbox', name: 'addon', value: folder, 'aria-describedby': `addon-${index}` });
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

  /** Tweaks go in one after another, so the order of ticking is kept and shown. */
  function tweaks(saved) {
    let order = tweaksOf(saved);
    const known = assets.list('tweak');
    const rows = [...known, ...order.filter((id) => !known.some((item) => item.id === id)).map((id) => ({ id, name: 'A file no longer on the server' }))].map(({ id, name }) => {
      const place = el('small', {});
      const tick = el('input', { type: 'checkbox', name: 'tweaks', value: id });
      tick.checked = order.includes(id);
      tick.addEventListener('change', () => { order = tick.checked ? [...order, id] : order.filter((other) => other !== id); number(); });
      return { id, place, row: el('label', { class: 'pick' }, tick, el('span', {}, el('bdi', {}, seen(name)), place)) };
    });
    const number = () => { for (const { id, place } of rows) place.textContent = order.includes(id) ? `Added ${order.length === 1 ? 'to the app' : `as number ${order.indexOf(id) + 1}`}` : ''; };
    number();
    return { chosen: () => order, box: el('fieldset', { class: 'addons' }, el('legend', {}, 'Tweaks'),
      el('p', { class: 'fine' }, rows.length ? 'A tweak’s code runs inside the app and can read what the app reads. They’re added in the order you tick them.' : 'None on the server. Add them under Signing files.'),
      ...rows.map(({ row }) => row)) };
  }

  /** One of the server's files, or none. A saved one that is gone stays chosen, so it isn't dropped without a word. */
  function chooser(label, name, kind, saved, none, more = [], help = '') {
    const list = assets.list(kind).map((item) => {
      const past = Date.parse(item.expiresAt) < Date.now();
      return [item.id, `${seen(item.name)}${past ? ' (expired)' : ''}`, past && item.id !== saved];
    });
    if (saved && !list.some(([id]) => id === saved) && !more.some(([id]) => id === saved)) list.push([saved, 'A file no longer on the server']);
    const select = el('select', { name, 'aria-describedby': help ? `help-${name}` : undefined },
      ...[['', none], ...list, ...more].map(([id, words, disabled]) => el('option', { value: id, disabled }, words)));
    select.value = saved;
    return { select, row: el('div', {}, el('label', { class: 'field' }, label, select), help ? el('p', { class: 'fine', id: `help-${name}` }, help) : null) };
  }

  /** `exporting` offers what only makes sense for a file: a signature that no device takes as it is. */
  function edit(app, saved, device, { title: heading, submit, intro, done, exporting = false }) {
    const close = () => dialog.close();
    const title = el('h2', { id: 'options-title', tabindex: '-1' }, heading);
    const error = el('p', { class: 'error', id: 'options-error', role: 'alert', hidden: true });
    const field = (label, name, props, help) => {
      const input = el('input', { type: 'text', name, autocomplete: 'off', autocapitalize: 'none', autocorrect: 'off', spellcheck: 'false', 'aria-describedby': `help-${name} options-error`, ...props });
      input.value = text(saved, name);
      return { input, row: el('div', {}, el('label', { class: 'field' }, label, input), el('p', { class: 'fine', id: `help-${name}` }, help)) };
    };
    const name = field('Name on the Home Screen', 'name', { placeholder: app.name }, 'Leave blank to keep the original name.');
    const identifier = field('Identifier', 'identifier', { placeholder: app.bundleId, maxlength: '255' },
      'A different identifier installs a separate copy with its own data. Leave blank for the usual one.');
    const version = field('Version', 'version', { placeholder: app.version, maxlength: '64' }, 'Changes the version the app reports, not what it does. Leave blank to keep it.');
    const inputs = new Map();
    const toggle = (key, label, description) => {
      const id = `option-${key}`;
      const input = el('input', { type: 'checkbox', role: 'switch', name: key, 'aria-describedby': description ? id : undefined });
      input.checked = saved?.[key] === true;
      inputs.set(key, input);
      return el('div', {}, el('label', { class: 'toggle' }, label, input), description ? el('p', { class: 'fine', id }, description) : null);
    };
    const picks = addons(app, saved);
    const choices = new Map(flags.filter(([key]) => device?.platform !== 'tvos' || !NOT_ON_TV.includes(key)).map(([key, ...words]) => [key, toggle(key, ...words)]));
    const share = isAdmin() && signsApps(app) ? toggle('shareKey', SHARE, 'Puts the server’s signing certificate and its private key inside this app, so it can sign apps itself. Anyone who gets the app’s file can sign as you. You’re asked again before it’s sent.') : null;
    const certificate = chooser('Signed with', 'certificateId', 'certificate', text(saved, 'certificateId') || (['keep', 'adhoc'].includes(saved?.signing) ? saved.signing : ''), 'The server’s Apple Account',
      [...(exporting ? [['adhoc', 'No identity (ad hoc)']] : []), ['keep', 'Keep the signature it came with']]);
    const effect = el('p', { class: 'fine', role: 'status' });
    certificate.row.append(effect);
    const entitlements = chooser('Entitlements', 'entitlementsId', 'entitlements', text(saved, 'entitlementsId'), 'From its profile', [], 'Only works together with “Register only the main app”, and not with an ad hoc signature.');
    const art = chooser('Icon', 'iconId', 'icon', text(saved, 'iconId'), 'The app’s own');
    const extra = tweaks(saved);
    const strip = inputs.get('stripAddons');
    const single = inputs.get('singleProfile');
    const files = assets.supported();
    // Everything that changes the app. None of it can go with a signature that is kept.
    const changes = el('fieldset', { class: 'changes' }, el('legend', { class: 'sr' }, 'Changes to the app'),
      name.row, identifier.row, version.row, files ? art.row : null,
      choices.get('stripAddons'), picks.box, ...[...choices].filter(([key]) => key !== 'stripAddons').map(([, row]) => row),
      files ? entitlements.row : null, files ? extra.box : null, share);
    const settle = () => {
      const how = certificate.select.value;
      changes.disabled = how === 'keep';
      // Removing all of them says more than any list, so the list waits, with its ticks, in case this is turned off again.
      picks.box.disabled = strip.checked;
      entitlements.select.disabled = !single.checked || how === 'adhoc';
      if (share) inputs.get('shareKey').disabled = how !== '';
      effect.textContent = how === '' ? '' : how === 'keep' ? 'Nothing in the app is changed. A device only takes it if it was already signed for that device.'
        : how === 'adhoc' ? 'iPhones, iPads and Apple TVs refuse an app signed this way until something signs it again.'
        : 'Its provisioning profile must include this device. The server can’t refresh the app: when the profile ends, the app stops opening.';
    };
    for (const input of [strip, single, certificate.select]) input.addEventListener('change', settle);
    settle();

    const form = el('form', { novalidate: true }, files || exporting ? certificate.row : null, changes, error,
      el('button', { type: 'submit', class: 'btn primary wide' }, submit),
      el('button', { type: 'button', class: 'btn quiet wide', on: { click: close } }, 'Cancel'));
    form.addEventListener('submit', (event) => {
      event.preventDefault();
      const how = files || exporting ? certificate.select.value : '';
      const next = {};
      if (how === 'keep' || how === 'adhoc') next.signing = how;
      else if (how) next.certificateId = how;
      if (how !== 'keep') {
        for (const { input } of [name, identifier, version]) input.removeAttribute('aria-invalid');
        const wrong = [
          [name.input, [...name.input.value.trim()].length > 60 || /\p{Cc}/u.test(name.input.value), 'Use a name of up to 60 characters, without control characters.'],
          [identifier.input, !/^[A-Za-z0-9.-]*$/.test(identifier.input.value.trim()), 'An identifier can only have letters, digits, dots and hyphens, like com.example.app.'],
          [version.input, !/^[\x21-\x7e]*$/.test(version.input.value.trim()), 'A version can’t have spaces or accented letters. Use something like 1.2.3.'],
          [extra.box.querySelector('input:checked'), extra.chosen().length > 32, 'An app can take up to 32 tweaks.'],
        ].find(([, bad]) => bad);
        if (wrong) {
          error.textContent = wrong[2];
          error.hidden = false;
          wrong[0].setAttribute('aria-invalid', 'true');
          wrong[0].focus();
          return;
        }
        for (const { input } of [name, identifier, version]) if (input.value.trim()) next[input.name] = input.value.trim();
        for (const [key, input] of inputs) if (input.checked && !input.disabled) next[key] = true;
        const removed = strip.checked ? [] : picks.removed();
        if (removed.length) next.removedAddons = removed;
        if (files) {
          if (!entitlements.select.disabled && entitlements.select.value) next.entitlementsId = entitlements.select.value;
          if (art.select.value) next.iconId = art.select.value;
          if (extra.chosen().length) next.tweaks = extra.chosen();
        }
      }
      close();
      // Recording an explicit reset also overrides any settings from a failed attempt.
      done(Object.keys(next).length ? next : undefined);
    });
    dialog.replaceChildren(
      el('div', { class: 'account-head' }, title,
        el('button', { class: 'iconbtn', type: 'button', 'aria-label': 'Close', on: { click: close } }, icon('close'))),
      el('p', {}, exporting ? 'The server signs a separate copy of ' : 'The server keeps these settings for ', el('bdi', { class: 'whose' }, app.name), intro), form);
    dialog.showModal();
    dialog.scrollTop = 0;
    title.focus({ preventScroll: true });
  }

  dialog.addEventListener('close', () => { if (!dialog.open) dialog.replaceChildren(); });
  const leave = () => dialog.close();
  addEventListener('popstate', leave);
  return { value, control, summary, edit, close: leave, clear() {
    drafts.clear();
    removeEventListener('popstate', leave);
    dialog.close();
    dialog.remove();
  } };
}
