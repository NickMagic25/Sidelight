// Signing files the server keeps: certificates with their profiles, tweaks, entitlements and icons. A certificate's
// password goes from its field into one request. It is never kept, shown again, logged or put in an error.

import { mayHaveHappened } from './api.js';

const INSECURE = 'This page isn’t on a private connection, so signing files can’t be sent from here. Open Sidelight at an address that starts with https://, or at localhost on the server itself.';
const KINDS = {
  certificate: { title: 'Certificates', one: 'certificate', accept: '.p12', names: /\.p12$/i, file: 'Certificate file (.p12)',
    about: 'Your own signing certificate, used instead of an Apple ID. Apps signed with it can’t be refreshed automatically.' },
  tweak: { title: 'Tweaks', one: 'tweak', accept: '.deb,.dylib,.zip', names: /\.(deb|dylib|(appex|framework|bundle)\.zip)$/i, file: 'Tweak file (.deb, .dylib, .appex.zip, .framework.zip or .bundle.zip)',
    about: 'Code added to an app when it’s signed. It can do anything the app can, so only add tweaks you trust.' },
  entitlements: { title: 'Entitlements', one: 'entitlements file', accept: '.plist,.entitlements', names: /\.(plist|entitlements)$/i, file: 'Entitlements file (.plist)',
    about: 'Permissions to sign an app with, in place of the ones its profile gives.' },
  icon: { title: 'Icons', one: 'icon', accept: '.png,image/png', names: /\.png$/i, file: 'Icon (.png)', about: 'A picture for the Home Screen, in place of the app’s own.' },
};
export const ASSET_WORDS = {
  password_wrong: 'That password doesn’t open this certificate. Choose the file and type the password again.',
  no_signing_key: 'This file has no signing key. Export the certificate together with its key, as a .p12.',
  key_mismatch: 'The key in this file doesn’t belong to its certificate.',
  certificate_expired: 'This certificate has expired.',
  certificate_revoked: 'Apple has revoked this certificate, so apps signed with it won’t open.',
  team_missing: 'This certificate doesn’t name a team, so it can’t sign apps.',
  profile_invalid: 'A provisioning profile couldn’t be read.',
  profile_expired: 'A provisioning profile has expired.',
  profile_other_certificate: 'A provisioning profile is for another certificate.',
  profile_app_store: 'A provisioning profile is for the App Store. Use a development, ad hoc or enterprise one.',
  profile_missing: 'The certificate has no provisioning profile for this kind of device.',
  tweak_invalid: 'This tweak can’t be used. It may be damaged, or of a kind the server can’t add.',
  entitlements_invalid: 'The entitlements file can’t be used.',
  icon_invalid: 'The icon can’t be used. Choose a square PNG.',
  asset_invalid: 'The file can’t be used.',
  no_space: 'The server is out of space. Free some, then try again.',
  asset_missing: 'A signing file chosen for this app is no longer on the server.',
};
const why = (error) => ASSET_WORDS[error.code] ?? error.message;

export function signingFiles({ $, el, icon, plain, when, confirmThen, toast, session, changed }) {
  const dialog = el('dialog', { class: 'sheet extra assets', 'aria-labelledby': 'assets-title' });
  document.body.append(dialog);
  let files = null;      // once the server has said
  let sending = null;    // { controller } while a file is on its way
  let turn = 0;
  let gone = false;

  async function load() {
    const current = session();
    if (!current || gone) return false;
    const mine = ++turn;
    try {
      const list = await current.assets();
      if (current !== session() || mine !== turn || gone) return false;
      files = list;
      changed();
      return true;
    } catch { return false; }
  }

  const close = () => dialog.close();
  // On an iPhone or iPad a file whose ending the system doesn't know can only be chosen as any kind of data.
  const kinds = (endings) => `${endings},application/octet-stream`;
  const isPast = (iso) => Date.parse(iso) < Date.now();

  function show(title, ...nodes) {
    dialog.replaceChildren(
      el('div', { class: 'account-head' }, el('h2', { id: 'assets-title', tabindex: '-1' }, title),
        el('button', { class: 'iconbtn', type: 'button', 'aria-label': 'Close', on: { click: close } }, icon('close'))),
      ...nodes.filter(Boolean));
    dialog.scrollTop = 0;
    if (dialog.open) $('assets-title').focus({ preventScroll: true });
  }

  function home(notice = '', problem = '') {
    show('Signing files',
      el('p', { class: 'fine' }, 'These stay on your server. You choose which ones an app uses in its Install options or when you export it.'),
      notice ? el('p', { class: 'said', role: 'status' }, icon('check'), el('span', {}, notice)) : null,
      problem ? el('p', { class: 'error', role: 'alert' }, problem) : null,
      files ? null : el('p', { class: 'fine' }, 'The list of files couldn’t be read. Close this window and try again.'),
      ...Object.entries(KINDS).map(([kind, words]) => {
        const mine = list(kind);
        return el('section', {}, el('h3', {}, words.title, mine.length ? el('span', { class: 'count' }, String(mine.length)) : null),
          mine.length ? el('ul', { class: 'lines' }, ...mine.map((file) => el('li', {},
            el('div', {}, el('bdi', {}, file.name)),
            file.teamId || file.expiresAt ? el('small', { class: file.expiresAt && isPast(file.expiresAt) ? 'late' : '' }, [file.teamId && `Team ${file.teamId}`,
              file.expiresAt && `${isPast(file.expiresAt) ? 'Expired' : 'Until'} ${when(file.expiresAt)}`].filter(Boolean).join(' · ')) : null,
            file.mounted ? el('small', {}, 'From the server’s setup')
              : el('button', { class: 'link bad', type: 'button', 'aria-label': `Delete ${plain(file.name)}`, on: { click: () => remove(file) } }, 'Delete')))) : el('p', { class: 'fine' }, words.about),
          el('button', { class: 'btn', type: 'button', 'data-add': kind, on: { click: () => add(kind) } }, `Add ${words.one}`));
      }));
  }

  function add(kind) {
    const words = KINDS[kind];
    if (!isSecureContext) { home('', INSECURE); return; }
    const pick = (label, props) => el('label', { class: 'field file' }, label, el('input', { type: 'file', ...props }));
    const file = pick(words.file, { name: 'file', accept: kinds(words.accept) });
    const certificate = kind === 'certificate';
    const password = certificate ? el('label', { class: 'field' }, 'Certificate password', el('input', { type: 'password', name: 'password', autocomplete: 'off', maxlength: '1024', 'aria-describedby': 'asset-password-help' })) : null;
    const profiles = certificate ? pick('Provisioning profiles (.mobileprovision)', { name: 'profile', accept: kinds('.mobileprovision'), multiple: true }) : null;
    const status = el('div', { role: 'status' });
    const error = el('p', { class: 'error', role: 'alert', hidden: true });
    const submit = el('button', { type: 'submit', class: 'btn primary wide' }, 'Add');
    const fail = (text, input) => { error.textContent = text; error.hidden = false; input?.focus(); };
    const form = el('form', { novalidate: true }, file, password,
      certificate ? el('p', { class: 'fine', id: 'asset-password-help' }, 'Leave it blank if the file has none. The server uses the password once to open the file and doesn’t keep it. It does keep the signing key, so it can sign without asking.') : null,
      profiles, certificate ? el('p', { class: 'fine' }, 'Add at least one. Each names the devices or the organization the apps will open for.') : null,
      error, status, submit, el('button', { type: 'button', class: 'btn quiet wide', on: { click: () => { sending?.abort(); sending = null; home(); } } }, 'Cancel'));
    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      if (sending) return;
      const [chosen] = file.lastChild.files;
      if (!chosen) { fail('Choose a file first.', file.lastChild); return; }
      if (!words.names.test(chosen.name)) { fail(`That isn’t a file the server takes here. ${words.file}.`, file.lastChild); return; }
      if (certificate && !profiles.lastChild.files.length) { fail('Choose at least one provisioning profile.', profiles.lastChild); return; }
      const data = new FormData();
      data.append('kind', kind);
      if (certificate) {
        data.append('password', password.lastChild.value);
        password.lastChild.value = '';
      }
      data.append('file', chosen);
      if (certificate) for (const profile of profiles.lastChild.files) data.append('profile', profile);
      const current = session();
      const mine = new AbortController();
      sending = mine;
      error.hidden = true;
      submit.setAttribute('aria-disabled', 'true');
      status.replaceChildren(el('p', { class: 'fine' }, 'Sending and checking the file…'), el('progress', { 'aria-label': 'Sending the file' }));
      const before = new Set(files?.map((item) => item.id));
      let added = null;
      let problem = '';
      try { added = await current.addAsset(data, mine.signal); } catch (caught) {
        problem = why(caught);
        if (mayHaveHappened(caught) && !ASSET_WORDS[caught.code]) problem = 'The server didn’t confirm this file. Look at the list before you add it again.';
      }
      if (current !== session() || gone) return;
      const dropped = sending !== mine;
      if (!dropped) sending = null;
      await load();
      if (current !== session() || gone || dropped) return;
      const said = added && `Added ${plain(added.name)}.`;
      if (!dialog.open) { toast(said || `Couldn’t add the ${words.one}. ${problem}`); return; }
      if (!form.isConnected) return;
      if (added || files?.some((item) => !before.has(item.id) && item.kind === kind)) { home(said || 'The file is on the server.'); return; }
      submit.removeAttribute('aria-disabled');
      status.replaceChildren();
      fail(problem, certificate ? password.lastChild : null);
    });
    show(`Add ${words.one}`, el('p', {}, words.about), form);
  }

  function remove(file) {
    confirmThen({ title: `Delete ${plain(file.name)}?`,
      body: 'The server deletes its copy. Installed apps stay on their devices, but an app that uses this file can’t be signed again until you choose something else.',
      yes: 'Delete', waiting: 'Deleting…', deletes: true,
      run: async () => {
        const current = session();
        let problem = null;
        try { await current.removeAsset(file.id); } catch (error) { problem = error; }
        if (current !== session()) return null;
        const read = await load();
        if (current !== session()) return null;
        if (problem && problem.status !== 404 && !(read && !files.some((item) => item.id === file.id))) {
          throw mayHaveHappened(problem) ? new Error('The server didn’t confirm this, so it may still go through. Look at the list again in a moment.') : new Error(why(problem));
        }
        return () => { if (dialog.open) home(`Deleted ${plain(file.name)}.`); };
      } });
  }

  async function open() {
    if (dialog.open || gone || !session()) return;
    show('Signing files', el('p', { class: 'fine', role: 'status' }, 'Asking the server…'));
    dialog.showModal();
    const read = await load();
    if (dialog.open && !dialog.querySelector('form')) home('', read ? '' : 'Couldn’t reach the server. Try again.');
  }

  const list = (kind) => (files ?? []).filter((file) => file.kind === kind);
  dialog.addEventListener('close', () => { if (!dialog.open) dialog.replaceChildren(); }); // and with it any password typed
  addEventListener('pagehide', close);
  return { open, close, load, list, loaded: () => files !== null,
    nameOf: (id) => files?.find((file) => file.id === id)?.name ?? '',
    clear() {
      gone = true;
      sending?.abort();
      files = null;
      removeEventListener('pagehide', close);
      dialog.close();
      dialog.remove();
    } };
}
