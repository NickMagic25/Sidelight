// Computers whose Sidelight app is linked to this server: the question before one is, and the list of them.

import { mayHaveHappened } from './api.js';
import { answerTo, forget, pending } from './handoff.js';

/** `me` answers with who is signed in. */
export function linkedComputers({ el, icon, plain, when, confirmThen, toast, session, me, signsIn }) {
  const dialog = el('dialog', { class: 'sheet extra linked', 'aria-labelledby': 'linked-title' });
  document.body.append(dialog);
  let turn = 0; // so an answer for a window that has moved on is dropped
  let asking = false; // while the window is the question, not the list
  let sending = null; // the state of the request being approved
  const close = () => dialog.close();
  const trouble = (text) => (text ? el('p', { class: 'error', role: 'alert' }, text) : null);
  const waiting = () => [el('p', { class: 'fine', role: 'status' }, 'Asking the server…'), el('progress', { 'aria-label': 'Asking the server' })];

  function show(title, ...nodes) {
    dialog.replaceChildren(
      el('div', { class: 'account-head' }, el('h2', { id: 'linked-title', tabindex: '-1' }, title),
        asking ? null : el('button', { class: 'iconbtn', type: 'button', 'aria-label': 'Close', on: { click: close } }, icon('close'))),
      ...nodes.filter(Boolean));
    if (!dialog.open) dialog.showModal();
    dialog.scrollTop = 0;
    // Never a button: a key pressed too early must not approve anything.
    dialog.querySelector('#linked-title').focus({ preventScroll: true });
  }

  /** The person's linked computers, or null when this window has moved on. Throws what went wrong. */
  async function read(mine) {
    const current = session();
    try {
      const links = await current.links();
      return mine === turn && dialog.open && current === session() ? links : null;
    } catch (error) {
      if (mine !== turn || !dialog.open || current !== session()) return null;
      throw error;
    }
  }

  /* The list */

  async function list(notice = '') {
    if (!session() || !me()) return;
    asking = false;
    const mine = ++turn;
    show('Linked computers', ...waiting());
    let all;
    try { all = await read(mine); } catch (error) {
      show('Linked computers', trouble(`Couldn’t read the list. ${error.message}`), el('button', { class: 'btn', type: 'button', on: { click: () => list() } }, 'Try again'));
      return;
    }
    if (!all) return;
    show('Linked computers',
      el('p', { class: 'fine' }, `The Sidelight app on these computers can use this server as ${signsIn() ? 'you' : 'its owner'}. Remove any you don’t know or no longer use.`),
      notice ? el('p', { class: 'said', role: 'status' }, icon('check'), el('span', {}, notice)) : null,
      all.length ? el('ul', { class: 'lines' }, ...all.map(line)) : el('p', {}, 'No computers are linked.'),
      el('p', { class: 'fine' }, 'To link one, choose Server in the Sidelight app on that computer.'));
  }

  const line = (link) => el('li', {},
    el('div', {}, el('bdi', {}, link.name)),
    el('small', {}, `Linked ${when(link.createdAt)} · ${link.lastUsedAt ? `Last used ${when(link.lastUsedAt)}` : 'Not used yet'} · Ends ${when(link.expiresAt)}`),
    el('div', { class: 'acts' }, el('button', { class: 'link bad', type: 'button', 'aria-label': `Remove ${plain(link.name)}`, on: { click: () => remove(link) } }, 'Remove')));

  function remove(link) {
    const name = plain(link.name);
    confirmThen({ title: `Remove ${name}?`,
      body: 'The Sidelight app there loses access to this server at once. Apps on your devices stay, and the server goes on refreshing them. You can link the computer again later.',
      yes: 'Remove', waiting: 'Removing…', deletes: true,
      run: async () => {
        const current = session();
        try { await current.removeLink(link.id); } catch (error) {
          if (current !== session()) return null;
          if (error.status !== 404) throw mayHaveHappened(error) ? new Error('The server didn’t confirm this. It’s safe to try again.') : error; // already gone is what was asked for
        }
        if (current !== session()) return null;
        return () => { if (dialog.open) list(`Removed ${name}.`); };
      } });
  }

  /* The question. Only a press on Approve answers yes. */

  function leaveFor(asked, answer) {
    forget();
    location.replace(answerTo(asked, answer));
  }

  /** Asks about what the app wants, if it wants anything. */
  async function ask() {
    const asked = pending();
    if (!asked || !session() || !me() || sending === asked.state) return;
    if (!signsIn()) { forget(); return; } // the app asks for the owner token itself
    asking = true;
    sending = null; // an older request that this one replaces
    const mine = ++turn;
    const manage = asked.purpose === 'manage';
    const title = manage ? 'Allow changes to settings?' : 'Link this computer?';
    const refuse = (label = 'Don’t allow') => el('button', { class: 'btn', type: 'button', on: { click: () => { if (!sending) leaveFor(asked, { error: 'denied' }); } } }, label);
    let { name } = asked;
    if (manage) {
      show(title, ...waiting());
      let all;
      try { all = await read(mine); } catch (error) {
        show(title, trouble(`Couldn’t check which computer this is. ${error.message}`),
          el('div', { class: 'two' }, refuse(), el('button', { class: 'btn', type: 'button', on: { click: () => ask() } }, 'Try again')));
        return;
      }
      if (!all) return;
      // The server's own name for it, never one from the address.
      name = all.find((link) => link.id === asked.link)?.name;
    }
    const { user, role } = me();
    const person = user?.name || user?.email || 'Unnamed person';
    const whose = el('dl', { class: 'asks' },
      name ? el('dt', {}, 'Computer') : null, name ? el('dd', {}, el('bdi', {}, name)) : null,
      el('dt', {}, 'Signed in as'), el('dd', {}, el('bdi', {}, person), user?.email && user.email !== person ? el('small', {}, el('bdi', {}, user.email)) : null));
    if (!name) {
      show(title, trouble('This computer isn’t linked to your account. It may have been removed, or linked by someone else.'), whose,
        el('div', { class: 'two' }, refuse('Back to the app')));
      return;
    }
    const admin = role === 'admin';
    const may = manage
      ? (admin ? ['Manage Apple Accounts, certificates and signing files', 'Save signed copies of apps', 'Manage users, sources and the library', 'Add, pair and remove devices']
        : ['Add, pair and remove your devices'])
      : ['See the library and your devices', 'Install, update, refresh and stop managing apps on your devices', ...(admin ? ['Add apps to the library'] : [])];
    const lasts = manage ? 'This lasts for up to 1 hour, or until you sign out here.'
      : 'This lasts for 30 days. You can end it any time under Linked computers. Anything more sensitive needs another approval here.';
    const problem = el('p', { class: 'error', role: 'alert', hidden: true });
    const yes = el('button', { class: 'btn primary', type: 'button', on: { click: approve } }, 'Approve');
    async function approve() {
      if (sending) return;
      const say = (text) => { problem.textContent = text; problem.hidden = false; };
      problem.hidden = true;
      const stands = () => pending()?.state === asked.state || say('This took too long, or was replaced. Start again in the Sidelight app.');
      if (!stands()) return;
      const current = session();
      sending = asked.state;
      yes.setAttribute('aria-disabled', 'true');
      yes.textContent = 'Approving…';
      try {
        // Another tab may have signed them in again with another role, and what the app may do follows from it.
        if ((await current.me()).role !== role) {
          if (current === session() && mine === turn) say('What you may do on this server has changed. Reload this page, then look again.');
          return;
        }
        const code = await current.approveLink(manage ? { purpose: 'manage', linkId: asked.link, challenge: asked.challenge }
          : { purpose: 'link', name: asked.name, challenge: asked.challenge });
        if (current === session() && mine === turn && stands()) leaveFor(asked, { code });
      } catch (error) {
        if (current !== session() || mine !== turn) return;
        // A code nobody received is worth nothing, so asking again is always safe.
        say(error.code === 'too_many_links' ? 'You already have 10 linked computers. Choose Don’t allow, remove one under Linked computers, then start again in the app.' : error.message);
      } finally {
        if (mine === turn) sending = null;
        yes.removeAttribute('aria-disabled');
        yes.textContent = 'Approve';
      }
    }
    show(title,
      el('p', { class: 'doubt' }, 'Only approve this if you just started it yourself, in the Sidelight app on this computer.'),
      whose,
      el('p', {}, manage ? 'The app will be able to:' : 'The Sidelight app will be able to:'),
      el('ul', { class: 'may' }, ...may.map((text) => el('li', {}, text))),
      el('p', { class: 'fine' }, lasts), problem,
      el('div', { class: 'two' }, refuse(), yes));
  }

  dialog.addEventListener('cancel', (event) => { if (sending) event.preventDefault(); });
  dialog.addEventListener('close', () => {
    if (dialog.open) return;
    turn += 1;
    dialog.replaceChildren();
    if (asking && session()) { forget(); toast('Nothing was approved. To try again, start in the Sidelight app.'); }
    asking = false;
  });
  // A sign-in that ends meanwhile keeps the question for after the next one.
  return { list: () => list(), ask, close: () => { if (!sending) close(); }, clear() { asking = false; close(); dialog.remove(); } };
}
