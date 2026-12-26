// Who is signed in when the server uses an identity provider, who has signed in before, and who a device goes to.
// People are created, disabled and put in groups at the identity provider, never here.

import { mayHaveHappened } from './api.js';

const ROLES = { admin: 'Admin', user: 'User' };
const nameOf = (user) => user.name || user.email || 'Unnamed person';

/** `me` answers with who is signed in, `leave` clears the page after signing out. `claimed` looks at the devices again,
 *  and `gave` takes one off the page. */
export function people({ el, icon, plain, when, confirmThen, toast, session, me, importing, leave, claimed, gave, linked }) {
  const dialog = el('dialog', { class: 'sheet extra people', 'aria-labelledby': 'people-title' });
  document.body.append(dialog);
  let turn = 0; // so an answer for a window that has moved on is dropped
  let leaving = false;
  const close = () => dialog.close();

  function show(title, ...nodes) {
    dialog.replaceChildren(
      el('div', { class: 'account-head' }, el('h2', { id: 'people-title', tabindex: '-1' }, title),
        el('button', { class: 'iconbtn', type: 'button', 'aria-label': 'Close', on: { click: close } }, icon('close'))),
      ...nodes.filter(Boolean));
    if (!dialog.open) dialog.showModal();
    dialog.scrollTop = 0;
    dialog.querySelector('#people-title').focus({ preventScroll: true });
  }
  const trouble = (text) => (text ? el('p', { class: 'error', role: 'alert' }, text) : null);
  const waiting = () => [el('p', { class: 'fine', role: 'status' }, 'Asking the server…'), el('progress', { 'aria-label': 'Asking the server' })];

  /** The list of people, or null when this window has moved on. Throws what went wrong. */
  async function read(mine) {
    const current = session();
    try {
      const users = await current.users();
      return mine === turn && dialog.open && current === session() ? users : null;
    } catch (error) {
      if (mine !== turn || !dialog.open || current !== session()) return null;
      throw error;
    }
  }

  /* You */

  function you(problem = '') {
    if (!session() || !me()) return;
    turn += 1;
    const { user, role } = me();
    show('Your account',
      el('p', { class: 'whose' }, el('bdi', {}, user ? nameOf(user) : 'Signed in')),
      user?.email && user.email !== nameOf(user) ? el('p', { class: 'fine' }, el('bdi', {}, user.email)) : null,
      el('p', {}, role === 'admin' ? 'You’re an admin. You manage the library, the Apple Account and who uses this server. You see your own devices and ones without an owner, but not other people’s.'
        : 'You can add your own devices and install apps from this library on them. Nobody else sees your devices here, not even an admin. Whoever runs the server itself could still read what it stores.'),
      trouble(problem),
      role === 'admin' ? el('button', { class: 'btn wide', type: 'button', on: { click: () => users() } }, 'Users') : null,
      el('button', { class: 'btn wide', type: 'button', on: { click: () => { close(); linked(); } } }, 'Linked computers'),
      el('button', { class: 'btn wide', type: 'button', on: { click: signOut } }, 'Sign out'),
      el('p', { class: 'fine' }, 'This signs you out of Sidelight in this browser. You may still be signed in at your sign-in service, so on a shared computer sign out there too. Linked computers stay linked.'));
  }

  async function signOut(event) {
    if (leaving) return;
    if (importing()) { you('An import is still running. Wait for it to finish, or cancel it first.'); return; }
    const current = session();
    leaving = true;
    event.currentTarget.setAttribute('aria-disabled', 'true');
    event.currentTarget.textContent = 'Signing out…';
    try {
      await current.logout();
      if (current === session()) leave();
    } catch (error) {
      if (current === session() && dialog.open) you(`You may still be signed in. ${error.message}`);
    } finally { leaving = false; }
  }

  /* Everyone who has signed in */

  async function users(notice = '') {
    const mine = ++turn;
    show('Users', ...waiting());
    let all;
    try { all = await read(mine); } catch (error) {
      show('Users', trouble(`Couldn’t read the list. ${error.message}`), el('button', { class: 'btn', type: 'button', on: { click: () => users() } }, 'Try again'));
      return;
    }
    if (!all) return;
    show('Users',
      el('p', { class: 'fine' }, 'People appear here after they first sign in. Who may sign in, and as what, is decided by their groups at your identity provider.'),
      notice ? el('p', { class: 'said', role: 'status' }, icon('check'), el('span', {}, notice)) : null,
      all.length ? el('ul', { class: 'lines' }, ...all.map(line)) : el('p', {}, 'Nobody has signed in yet.'),
      el('p', { class: 'fine' }, 'A changed group counts from the next sign-in. To apply it now, sign the person out everywhere.'));
  }

  function line(user) {
    const self = user.id === me().user?.id;
    const devices = user.deviceCount === 1 ? '1 device' : `${user.deviceCount || 'No'} devices`;
    return el('li', {},
      el('div', {}, el('bdi', {}, nameOf(user)), el('span', { class: user.role === 'admin' ? 'badge' : 'badge off' }, ROLES[user.role]), self ? el('span', { class: 'badge on' }, 'You') : null),
      user.email && user.email !== nameOf(user) ? el('small', {}, el('bdi', {}, user.email)) : null,
      el('small', {}, `${devices} · ${user.signedIn ? 'Signed in' : 'Signed out'} · Last sign-in ${when(user.lastSignInAt, true)}`),
      el('div', { class: 'acts' }, user.signedIn ? el('button', { class: 'link bad', type: 'button', 'aria-label': `Sign out ${plain(nameOf(user))} everywhere`, on: { click: () => signOutEverywhere(user, self) } }, 'Sign out everywhere') : null,
        self ? null : el('button', { class: 'link bad', type: 'button', 'aria-label': `Remove ${plain(nameOf(user))}`, on: { click: () => remove(user) } }, 'Remove')));
  }

  function signOutEverywhere(user, self) {
    confirmThen({ title: `Sign out ${plain(nameOf(user))} everywhere?`,
      body: `${self ? 'That’s you, so this page signs out too. ' : ''}This ends every sign-in, desktop token and linked computer they have on this server. They can sign in again unless you also remove them at your identity provider.`
        + (user.deviceCount ? '\n\nTheir devices stay, and automatic refreshes go on until they remove the devices or you remove them from this list.' : ''),
      yes: 'Sign out', waiting: 'Signing out…', deletes: true,
      run: async () => {
        const current = session();
        try { await current.endSessions(user.id); } catch (error) {
          if (current !== session()) return null;
          throw mayHaveHappened(error) ? new Error('The server didn’t confirm this. It’s safe to try again.') : error;
        }
        if (current !== session()) return null;
        return () => { if (dialog.open) users(`Signed out ${plain(nameOf(user))}.`); };
      } });
  }

  /** The server never says which devices, only how many. */
  function remove(user) {
    const name = plain(nameOf(user));
    const count = user.deviceCount;
    confirmThen({ title: `Remove ${name}?`,
      body: `First take away their access at your identity provider. Removing them here doesn’t do that, so they could sign in again and start over.\n\nThis signs them out everywhere${count ? ` and removes ${count === 1 ? 'their 1 device' : `their ${count} devices`}. The server deletes the pairing, history and signed files of ${count === 1 ? 'that device' : 'each one'} and stops refreshing its apps, which stay on the device until their signing expires` : '. They have no devices here'}. It can’t be undone.`,
      yes: 'Remove', waiting: 'Removing…', deletes: true,
      run: async () => {
        const current = session();
        try { await current.removeUser(user.id); } catch (error) {
          if (current !== session()) return null;
          if (error.code !== 'user_not_found') { // already gone is what was asked for
            throw error.code === 'busy' ? new Error('The server is busy with other work, so this isn’t finished. Wait a moment, then try again.')
              : mayHaveHappened(error) ? new Error('The server didn’t confirm this. It’s safe to try again.') : error;
          }
        }
        if (current !== session()) return null;
        return () => { if (dialog.open) users(`Removed ${name}.`); };
      } });
  }

  /* Who a device goes to */

  const notMoved = (error) => (error.status === 404 ? 'You no longer have this device, or that person is no longer on the server.'
    : error.code === 'busy' ? 'The server is busy with other work, so nothing changed. Wait a moment, then try again.'
    : mayHaveHappened(error) ? 'The server didn’t confirm this. It’s safe to try again.' : error.message);

  let claiming = false;
  async function claim(device) {
    const current = session();
    const mine = me()?.user?.id;
    if (!current || !mine || claiming) return;
    claiming = true;
    let problem = '';
    try {
      await current.setOwner(device.id, mine);
    } catch (error) { problem = notMoved(error); }
    finally { claiming = false; }
    if (current !== session()) return;
    await claimed();
    if (current === session()) toast(problem ? `Couldn’t make ${plain(device.name)} yours. ${problem}` : `${plain(device.name)} is yours now`);
  }

  async function give(device) {
    if (!session()) return;
    const mine = ++turn;
    const title = `Give ${plain(device.name)} to someone`;
    show(title, ...waiting());
    let all;
    try { all = await read(mine); } catch (error) {
      show(title, trouble(`Couldn’t read the list of people. ${error.message}`), el('button', { class: 'btn', type: 'button', on: { click: () => give(device) } }, 'Try again'));
      return;
    }
    if (!all) return;
    const others = all.filter((user) => user.id !== me().user?.id);
    const cancel = el('button', { class: 'btn quiet wide', type: 'button', on: { click: close } }, 'Cancel');
    if (!others.length) {
      show(title, el('p', {}, 'Nobody else has signed in yet. Ask them to sign in once, then come back.'), cancel);
      return;
    }
    const error = el('p', { class: 'error', role: 'alert', hidden: true });
    const submit = el('button', { class: 'btn primary wide', type: 'submit' }, 'Give device');
    let sending = false;
    const form = el('form', { novalidate: true, on: { submit: async (event) => {
      event.preventDefault();
      if (sending) return;
      const chosen = others.find((user) => user.id === new FormData(form).get('person'));
      if (!chosen) { form.querySelector('input').focus(); return; }
      const current = session();
      sending = true;
      error.hidden = true;
      submit.setAttribute('aria-disabled', 'true');
      submit.textContent = 'Giving…';
      let problem = '';
      try {
        await current.setOwner(device.id, chosen.id);
      } catch (caught) { problem = notMoved(caught); }
      if (current !== session()) return;
      if (!problem) {
        if (form.isConnected) close();
        gave(device.id, `${plain(device.name)} now belongs to ${plain(nameOf(chosen))}.`);
        return;
      }
      sending = false;
      submit.removeAttribute('aria-disabled');
      submit.textContent = 'Give device';
      error.textContent = problem;
      error.hidden = false;
      if (!form.isConnected) toast(`Couldn’t give ${plain(device.name)} away. ${problem}`);
    } } },
      el('fieldset', { class: 'addons' }, el('legend', { class: 'sr' }, 'Person'), ...others.map((user) => el('label', { class: 'pick' },
        el('input', { type: 'radio', name: 'person', value: user.id }),
        el('span', {}, el('bdi', {}, nameOf(user)), user.email && user.email !== nameOf(user) ? el('small', {}, el('bdi', {}, user.email)) : null)))),
      error, submit, cancel);
    show(title, el('p', { class: 'doubt' }, 'It then disappears from this page. Only they can see it, change its apps or remove it, and you can’t take it back.'),
      el('p', { class: 'fine' }, 'Its pairing and apps stay, and automatic refreshes continue. Automatic updates from followed sources stop. Someone who isn’t listed has to sign in once first.'), form);
  }

  dialog.addEventListener('close', () => { if (!dialog.open) { turn += 1; dialog.replaceChildren(); } });
  return { you: () => you(), claim, give, close, clear() { dialog.close(); dialog.remove(); } };
}
