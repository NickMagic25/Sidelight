// The server's Apple IDs: signing in (with two-factor codes), choosing one and signing out. Passwords and codes go
// straight from their field into one request. They are never kept, shown again, logged or put in an error.

import { isUnanswered, mayHaveHappened, APPLY } from './api.js';

const INSECURE = 'This page isn’t on a private connection, so your Apple ID can’t be used here. Open Sidelight at an address that starts with https://, or at localhost on the server itself.';
/* What each code means here. Apple's own words never reach this page. */
const WORDS = {
  // The password step
  credentials_refused: 'Apple didn’t accept that email or password.',
  account_unknown: 'Apple doesn’t recognise that email. Check it for a typo. Don’t keep trying, because too many tries can lock an account.',
  account_locked: 'Apple has locked this account after too many tries. Unlock it at iforgot.apple.com before you sign in again.',
  sign_in_expired: 'This sign-in ran out. Type your password again to get a new code.',
  sign_in_required: 'Apple ended this sign-in. Sign in again.',
  extra_step_required: 'Apple wants something else from this account first. Sign in at account.apple.com, finish what it asks, then try again.',
  computer_refused: 'Apple keeps asking for codes because it doesn’t recognise the server. Wait a while, then try again.',
  not_reset: 'Apple didn’t accept the server’s Anisette data. It wasn’t reset, because your saved sign-ins use it. Try again later.',
  version_refused: 'Apple is turning this version of Sidelight away, whatever email and password you type. Yours may be fine. Try again later, or update the server.',
  developer_refused: 'Apple accepted the sign-in but refused developer access. Sign in at developer.apple.com, accept any agreement, then try again.',
  apple_refused: 'Apple turned down the sign-in. Wait a while, then try again.',
  apple_unavailable: 'The server couldn’t reach Apple. Check its internet connection and try again.',
  anisette_unavailable: 'The server couldn’t reach the Anisette service that signing in needs. Check its internet connection and try again.',
  save_failed: 'The server couldn’t save the change. Check its storage, then try again.',
  no_space: 'The server is out of space. Free some, then try again.',
  storage_unavailable: 'The server couldn’t save or read its files. Check that its storage isn’t full, then try again.',
  accounts_damaged: 'The server’s saved accounts can’t be read. Check its storage, or restore it from a backup.',
  // The code step
  code_refused: 'Apple didn’t accept that code. Check it and type it again.',
  code_empty: 'Type the code Apple sent.',
  code_asked_again: 'Apple accepted that code but wants another. Type the next one it sends.',
  new_identity: 'Apple didn’t recognise the server, so it was given a new identity. Type the new code Apple sends.',
  codes_limited: 'Apple won’t send more codes for now. Type the last one you received.',
  codes_paused: 'Apple has paused codes for this account after too many tries. Wait a while, then try again.',
  code_unchecked: 'Apple didn’t answer about that code. Type it again.',
  try_again: 'That didn’t work. Try the code again, or get a new one by text.',
  sms_failed: 'Apple didn’t send a new text. A code from an earlier one may still work.',
  sms_number_refused: 'Apple can’t text that number. Choose another.',
  push_failed: 'Apple couldn’t send a code to your devices. Get it by text instead.',
  challenge_expired: 'The time for that code ran out. Type your password to get a new one.',
  // Revoking
  certificate_not_found: 'Apple no longer lists that certificate.',
  revoke_unconfirmed: 'Apple didn’t confirm this, so the certificate may be revoked. Cancel, then open the account’s details again to check.',
  // A sign-in copied from the desktop app
  account_exists: 'The server is already signed in with this account.',
  identity_in_use: 'Another account on the server would be signed out by this copy, so nothing was changed.',
  sign_in_unsupported: 'The server can’t use this sign-in. Update the server and the desktop app, then try again.',
  import_unconfirmed: 'The server didn’t confirm this, so the sign-in may be saved. Look at the list of accounts first.',
  // The server
  account_not_found: 'The server no longer has that account.',
  team_unavailable: 'This account has no team the server can sign with.',
  team_pinned: `The server’s SIDELIGHT_TEAM_ID setting fixes the team, and this account or team doesn’t match it. To use it, change or remove that line in the server’s .env file, then ${APPLY}.`,
  busy: 'The server is busy with something else. Try again in a moment.',
  worker_unavailable: 'The server didn’t answer in time. Check that the api service is running, then try again.',
  worker_interrupted: 'The server stopped partway. Try again.',
  not_configured: 'The server’s device setup isn’t finished. The server guide explains how.',
  invalid_request: 'The server didn’t accept the request. The web page and the server may be different versions.',
  internal_error: 'Something went wrong on the server. Check the api service’s log, then try again.',
  offline: 'The server isn’t answering. Check that the api service is running.',
  time_limit: 'It took too long. Try again.',
  timeout: 'It took too long. Try again.',
  cancelled: 'The sign-in was cancelled.',
};
export const wordsFor = (code) => WORDS[code] ?? (/^[a-z0-9_]{1,60}$/.test(code) ? `The server gave this reason: ${code}.` : 'The server couldn’t do that. Try again.');
/** These ask for another code. As the end of a sign-in, their words would point to a box that's gone. */
const CODE_STEP = /^(code|sms)_|^(push_failed|try_again|new_identity|codes_limited)$/;
const endedBy = (code) => (CODE_STEP.test(code) ? 'The sign-in ended before Apple accepted a code. Type your password to start again.' : wordsFor(code));
export const said = (error) => (WORDS[error.code] ?? (error.status === 0 ? error.message
  : error.status >= 502 && error.status <= 504 ? 'The Sidelight API isn’t responding. Check that its container is running.'
  : wordsFor(error.code)));
/** The server gives Apple 3 minutes for each step. */
const PATIENCE = 195_000;
const same = (a, b) => a.trim().toLowerCase() === b.trim().toLowerCase();

/** `page` lends what the rest of the page already has: its helpers, the session, and the device it is showing. */
export function appleAccounts({ $, el, icon, plain, when, confirmThen, toast, session, device, changed, hasCertificate }) {
  const dialog = $('account');
  const body = $('account-body');
  let list = null;         // the accounts, once the server has said
  let view = 'list';       // list, form, code or about
  let email = '';          // kept between tries; it isn't a secret, but goes when this closes
  let challenge = null;    // { challengeId, method, phones } while Apple waits for a code
  let busy = '';           // what the server is doing
  let problem = '';
  let notice = '';
  let about = null;        // { account, teams, certificates, appIds, error } for the one whose details are open
  let job = null;          // the controller of a sign-in request under way
  let turn = 0;            // so an old answer never replaces a newer one
  let latest = null;       // { turn, answer }: the newest read of the list

  const inUse = () => list?.find((account) => account.selected);
  const clearFields = () => { for (const input of body.querySelectorAll('input')) input.value = ''; };

  /* What the rest of the page shows */

  /** Why the server can't sign apps yet, or '' if as far as this page knows it can. */
  function need() {
    if (!list) return null;
    if (!list.length && hasCertificate()) return null; // the owner's own certificate signs without Apple
    if (!list.length) return { text: 'Sign in with an Apple ID so the server can sign and install apps.', label: 'Sign in' };
    const account = inUse();
    if (!account) return { text: 'Choose the Apple ID the server should sign apps with.', label: 'Choose account' };
    // Apps stay with the account whose team signed them, so one that isn't in use matters too.
    const ended = account.expired ? account : list.find((other) => other.expired);
    if (ended) return { text: `Apple ended the sign-in for ${plain(ended.email)}. The server can’t refresh apps signed with it until you sign in again.`, label: 'Sign in again', account: ended };
    if (!account.teamId) return { text: `${plain(account.email)} has no signing team, so the server can’t install apps with it.`, label: 'Open Apple ID' };
    return null;
  }

  function showButton() {
    const button = $('account-open');
    button.hidden = !(device() || list);
    const wanted = Boolean(need());
    button.classList.toggle('wanted', wanted);
    $('account-need').textContent = wanted ? ', needs attention' : '';
    const line = $('account-device');
    if (line) line.textContent = readiness();
  }

  function readiness() {
    if (need()) return '';
    const now = device();
    return now?.ready ? `The server can install and refresh apps on ${plain(now.name)}.` : now?.reason ?? '';
  }

  /** A read overtaken by a newer one answers with that one, so whoever waits never shows the older list. */
  function load() {
    latest = { turn: turn + 1, answer: read() };
    return latest.answer;
  }

  async function read() {
    const current = session();
    if (!current || !isSecureContext) return false; // the server refuses it over plain HTTP
    const mine = ++turn;
    try {
      const reply = await current.account({ action: 'accounts' });
      if (current !== session() || mine !== turn) return overtaken(mine);
      if (reply.status !== 'ok') { if (dialog.open && !list) problem = wordsFor(reply.code); return false; }
      list = reply.accounts;
      return true;
    } catch (error) {
      if (current !== session() || mine !== turn) return overtaken(mine);
      if (dialog.open) problem = said(error);
      return false;
    } finally {
      if (current === session()) changed(false);
    }
  }

  const overtaken = (mine) => (latest && latest.turn !== mine ? latest.answer : false);

  /* The dialog */

  async function open(account) {
    if (dialog.open || !session()) return;
    problem = notice = busy = '';
    view = 'list';
    if (account || (list && !list.length)) toForm(account?.email ?? '');
    if (!isSecureContext) problem = INSECURE;
    else if (!list) busy = 'Asking the server…';
    draw();
    dialog.showModal();
    focus();
    if (view !== 'list' || !isSecureContext) return;
    const loaded = await load();
    if (!dialog.open || view !== 'list') return;
    busy = '';
    if (loaded && !list.length) toForm('');
    draw();
    focus();
  }

  /** Ends whatever is under way. The server drops the sign-in when its request goes, or when told to here. */
  function close() {
    const started = Boolean(job);
    job?.abort();
    job = null;
    dropChallenge();
    clearFields();
    body.replaceChildren();
    email = problem = notice = busy = '';
    about = null;
    view = 'list';
    if (dialog.open) dialog.close();
    if (started) load(); // it may have finished just before
  }

  function dropChallenge() {
    if (challenge) session()?.account({ action: 'cancel', challengeId: challenge.challengeId }, { keepalive: true }).catch(() => {});
    challenge = null;
  }

  function reset() {
    list = null;
    turn += 1;
    challenge = null;
    close();
    showButton();
  }

  function toForm(address, why = '') {
    view = 'form';
    email = address;
    problem = why;
    notice = '';
  }

  /** One step of a sign-in. Whatever secret it carries goes no further than this call. */
  async function step(request, doing) {
    if (job || !isSecureContext) return;
    const current = session();
    const mine = new AbortController();
    const before = list?.find((account) => same(account.email, email));
    job = mine;
    busy = doing;
    problem = notice = '';
    clearFields();
    draw();
    focus();
    let reply;
    let failed;
    try { reply = await current.account(request, { signal: mine.signal, timeout: PATIENCE }); } catch (error) { failed = error; }
    request = null;
    if (job !== mine || current !== session()) return;
    if (failed && mayHaveHappened(failed)) {
      // No clear answer. Never send a password or code twice: look at the accounts instead.
      dropChallenge();
      await load();
      if (job !== mine || current !== session()) return;
      const now = list?.find((account) => same(account.email, email));
      if (now && !now.expired && (!before || before.expired)) reply = { status: 'ok', accounts: list };
    }
    job = null;
    busy = '';
    if (reply?.status === 'ok') {
      turn += 1;
      list = reply.accounts;
      challenge = null;
      const now = list.find((account) => same(account.email, email));
      view = 'list';
      notice = now && !now.selected ? `Signed in as ${plain(now.email)}. New installs still use the other account until you switch.` : `Signed in as ${plain(now?.email ?? email)}.`;
      email = '';
      changed(true);
    } else if (reply?.status === 'challenge') {
      challenge = reply;
      view = 'code';
      problem = reply.code ? wordsFor(reply.code) : '';
    } else {
      challenge = null;
      toForm(email, reply ? endedBy(reply.code) : isUnanswered(failed) ? 'The server didn’t confirm the sign-in. Type your password to try again.' : said(failed));
    }
    draw();
    focus();
  }

  /** Choosing or signing out. Returns what went wrong, or '' once the server's own list shows it done. */
  async function change(action, account, done, more = {}) {
    const current = session();
    let why = '';
    try {
      const reply = await current.account({ action, accountId: account.id, ...more }, { timeout: PATIENCE });
      if (current !== session()) return '';
      if (reply.status === 'ok') { turn += 1; list = reply.accounts; } else why = wordsFor(reply.code);
    } catch (error) {
      if (current !== session()) return '';
      why = mayHaveHappened(error) ? 'The server didn’t confirm this, so it may still go through. Look at the list again in a moment.' : said(error);
    }
    if (why) await load();
    if (current !== session()) return '';
    if (list && done(list.find((other) => other.id === account.id))) why = '';
    changed(true);
    return why;
  }

  async function choose(account) {
    busy = 'Switching…';
    problem = notice = '';
    draw();
    const why = await change('select', account, (now) => now?.selected);
    busy = '';
    if (!dialog.open || view !== 'list') { if (why) toast(why); return; }
    if (why) problem = why;
    else notice = `New installs now use ${plain(account.email)}.`;
    draw();
    focus();
  }

  function signOut(account) {
    confirmThen({ title: `Sign out ${plain(account.email)}?`,
      body: `The server forgets this sign-in. Apps signed with this account stay on the device and open until they expire, but the server can’t refresh them until you sign in again.${account.selected ? ' To install apps, choose or add another account.' : ''} You stay signed in to Apple everywhere else.`,
      yes: 'Sign out', waiting: 'Signing out…', deletes: true,
      run: async () => {
        const why = await change('logout', account, (now) => !now);
        if (why) throw new Error(why);
        return () => { problem = ''; notice = `Signed out ${plain(account.email)}.`; draw(); focus(); };
      } });
  }

  function focus() {
    const field = busy ? null : view === 'form' ? $(email ? 'account-password' : 'account-email') : view === 'code' ? $('account-code') : null;
    (field ?? $('account-title')).focus({ preventScroll: Boolean(field) === false });
  }

  function draw() {
    const views = { list: drawList, form: drawForm, code: drawCode, about: drawAbout };
    const title = { list: 'Apple ID', form: 'Sign in with Apple ID', code: 'Two-factor code', about: 'Account details' }[view];
    body.replaceChildren(...[
      el('div', { class: 'account-head' }, el('h2', { id: 'account-title', tabindex: '-1' }, title),
        el('button', { class: 'iconbtn', type: 'button', 'aria-label': view === 'list' ? 'Close' : 'Cancel and close', on: { click: close } }, icon('close'))),
      ...views[view](),
    ].filter(Boolean));
  }

  const status = () => el('div', { role: 'status' }, busy ? el('p', { class: 'fine' }, busy) : null, busy ? el('progress', { 'aria-label': busy }) : null,
    notice ? el('p', { class: 'said' }, icon('check'), el('span', {}, notice)) : null);
  const trouble = () => (problem ? el('p', { class: 'error', role: 'alert' }, problem) : null);

  function drawList() {
    const off = Boolean(busy);
    const act = (label, run, bad) => el('button', { class: bad ? 'link bad' : 'link', type: 'button', 'aria-disabled': off && 'true', on: { click: () => { if (!busy) run(); } } }, label);
    return [
      el('p', { class: 'fine' }, 'The server signs your apps with an Apple ID. It’s separate from your sign-in to Sidelight.'),
      status(), trouble(),
      list?.length ? el('ul', { class: 'accounts' }, ...list.map((account) => el('li', { class: account.selected && 'used' },
        el('div', {}, el('bdi', { class: 'file' }, account.email), account.selected ? el('span', { class: 'badge on' }, 'In use') : null),
        el('p', { class: account.expired ? 'late' : 'fine' }, account.expired ? 'Apple ended this sign-in.' : account.teamId ? `Team ${account.teamId}` : 'No team, so it can’t sign apps'),
        el('div', { class: 'account-acts' },
          account.expired ? act('Sign in again', () => { toForm(account.email); draw(); focus(); }) : null,
          account.selected ? null : act('Use this account', () => choose(account)),
          account.expired ? null : act('Details', () => showAbout(account)),
          act('Sign out', () => signOut(account), true))))) : null,
      list?.length > 1 ? el('p', { class: 'fine' }, 'The account in use signs new installs. Apps already installed stay with the account that signed them, so keep that one signed in too.') : null,
      list && !need() ? el('p', { id: 'account-device', class: 'fine' }, readiness()) : null,
      list ? el('div', { class: 'two' },
        el('button', { class: 'btn', type: 'button', 'aria-disabled': off && 'true', on: { click: () => { if (!busy) { toForm(''); draw(); focus(); } } } }, list.length ? 'Add account' : 'Sign in'),
        notice ? el('button', { class: 'btn primary', type: 'button', on: { click: close } }, 'Done') : null)
        : busy || !isSecureContext ? null : el('div', { class: 'two' }, el('button', { class: 'btn', type: 'button', on: { click: () => { close(); open(); } } }, 'Try again')),
    ];
  }

  function field(id, label, props) {
    return el('label', { class: 'field', for: id }, el('span', {}, label), el('input', { id, required: true, autocapitalize: 'none', autocorrect: 'off', spellcheck: 'false', readonly: Boolean(busy), ...props }));
  }

  function drawForm() {
    const other = list?.length && !list.some((account) => same(account.email, email));
    const address = field('account-email', 'Email', { type: 'text', inputmode: 'email', autocomplete: 'off', enterkeyhint: 'next', maxlength: '254' });
    address.lastChild.value = email;
    return [
      el('p', {}, 'Use the email and password of an Apple ID, not your Sidelight sign-in.'),
      el('form', { novalidate: true, on: { submit: (event) => {
        event.preventDefault();
        if (busy) return;
        const password = $('account-password').value;
        // Without the characters that don't show, as the server saves it.
        email = $('account-email').value.replace(/[\s\p{Cc}\p{Cf}]/gu, '');
        if (!email || !password) {
          problem = 'Type both the email and the password.';
          clearFields();
          draw();
          focus();
          return;
        }
        step({ action: 'login', email, password }, 'Signing in with Apple. This can take a minute…');
      } } },
        address,
        field('account-password', 'Password', { type: 'password', autocomplete: 'off', enterkeyhint: 'go', maxlength: '1024' }),
        trouble(), status(),
        el('button', { class: 'btn primary wide', type: 'submit', 'aria-disabled': busy && 'true' }, busy ? 'Signing in…' : 'Sign in')),
      other ? el('p', { class: 'fine' }, 'A new account becomes the one used for new installs. Apps already installed stay with theirs.') : null,
      el('p', { class: 'fine' }, 'Your password goes to your own server, which uses it once to sign in with Apple. Neither the server nor this page saves it. The server keeps the sign-in Apple gives back, so it can refresh apps with your computers off.'),
      el('p', { class: 'fine' }, 'Already signed in with Sidelight on a computer? You can copy that sign-in instead. On that computer, open Settings → Home server → Copy Apple sign-in.'),
      el('p', { class: 'fine' }, 'Apple can limit any account used to sign apps. A separate one keeps your main account out of it.'),
      list?.length ? back() : null,
    ];
  }

  const back = () => el('button', { class: 'link', type: 'button', on: { click: () => {
    if (!list?.length) { close(); return; }
    job?.abort();
    job = null;
    dropChallenge();
    clearFields();
    email = problem = busy = '';
    about = null;
    view = 'list';
    draw();
    focus();
    load().then(() => { if (dialog.open && view === 'list' && !busy) draw(); });
  } } }, list?.length ? 'Back to accounts' : 'Close');

  function drawCode() {
    const { method, phones, challengeId } = challenge;
    const text = (phone) => {
      const to = phone.ending ? `number ending in ${phone.ending}` : 'trusted number';
      return el('button', { class: 'link', type: 'button', 'aria-disabled': busy && 'true', on: { click: () => {
        if (!busy) step({ action: 'sms', challengeId, phoneId: phone.id }, 'Asking Apple to send a text…');
      } } }, method === 'sms' ? `Send a new text to the ${to}` : `Text the ${to}`);
    };
    return [
      el('p', {}, method === 'sms' ? 'Type the code Apple sent to your phone by text message.' : 'Type the code shown on one of your Apple devices.'),
      el('p', { class: 'fine' }, `Signing in as ${plain(email)}`),
      el('form', { novalidate: true, on: { submit: (event) => {
        event.preventDefault();
        if (busy) return;
        const code = $('account-code').value.replace(/[\s-]/g, '');
        if (!/^\d{4,10}$/.test(code)) { problem = 'Type the code as digits, like 123 456.'; clearFields(); draw(); focus(); return; }
        step({ action: 'code', challengeId, code }, 'Checking the code with Apple…');
      } } },
        field('account-code', 'Code', { class: 'code', type: 'text', inputmode: 'numeric', autocomplete: 'one-time-code', enterkeyhint: 'go', maxlength: '16' }),
        trouble(), status(),
        el('button', { class: 'btn primary wide', type: 'submit', 'aria-disabled': busy && 'true' }, busy ? 'Waiting…' : 'Verify')),
      phones.length ? el('div', { class: 'texts' }, el('p', { class: 'fine' }, 'Didn’t get a code?'), ...phones.map(text)) : null,
      el('button', { class: 'link', type: 'button', on: { click: () => {
        const address = email;
        job?.abort();
        job = null;
        dropChallenge();
        busy = '';
        toForm(address);
        draw();
        focus();
      } } }, 'Start again'),
    ];
  }

  /* One account's details: its teams, certificates and App IDs, read from Apple one after another because the server does
     one thing at a time. Only the team can be changed. */

  async function showAbout(account) {
    const mine = { account, teams: null, certificates: null, appIds: null, error: '' };
    const current = session();
    const request = new AbortController();
    about = mine;
    job = request;
    view = 'about';
    problem = notice = '';
    draw();
    focus();
    for (const [action, key, doing] of [['teams', 'teams', 'Reading the teams…'], ['certificates', 'certificates', 'Reading the certificates…'], ['appIds', 'appIds', 'Reading the App IDs…']]) {
      busy = doing;
      redrawAbout();
      let why = '';
      try {
        const reply = await current.account({ action, accountId: account.id }, { signal: request.signal, timeout: PATIENCE });
        if (reply.status === 'ok') mine[key] = reply[key];
        else why = wordsFor(reply.code);
        if (reply.code === 'sign_in_required') account.expired = true;
      } catch (error) { why = said(error); }
      if (about !== mine || job !== request || current !== session()) return;
      if (why) { mine.error = why; break; } // the next one would most likely fail the same way
    }
    job = null;
    busy = '';
    redrawAbout();
    if (account.expired) load();
  }

  function redrawAbout() {
    const held = document.activeElement?.id;
    draw();
    (held && $(held) ? $(held) : $('account-title')).focus({ preventScroll: true });
  }

  async function chooseTeam(team) {
    const mine = about;
    busy = 'Changing the team…';
    problem = notice = '';
    redrawAbout();
    const why = await change('team', mine.account, (now) => now?.teamId === team.id, { teamId: team.id });
    if (about !== mine) { if (why) toast(why); return; }
    busy = '';
    if (why) problem = why;
    else {
      for (const other of mine.teams) other.selected = other === team;
      // The lists belong to the team before.
      const now = list.find((other) => other.id === mine.account.id);
      showAbout(now);
      return;
    }
    redrawAbout();
  }

  /** Apple can't undo this, and every app the certificate signed stops with it, on every device and from any computer. */
  function revoke(account, item) {
    const mine = about;
    const name = plain(item.machine || item.name || 'this certificate');
    confirmThen({ title: `Revoke ${name}?`,
      body: `Apps signed with this certificate can stop opening until they’re installed again. That includes SideStore and AltStore, and apps signed with it on any computer.${item.server
        ? '\n\nThis is the certificate this server signs with. Every app it installed with this account is affected, and it needs a new certificate before it can sign again.' : '\n\nMake sure nothing else still uses it.'}\n\nThis can’t be undone.`,
      copy: [item.name, item.expiresAt && `until ${when(item.expiresAt)}`].filter(Boolean).join(', '),
      yes: 'Revoke', waiting: 'Revoking…', deletes: true,
      run: async () => {
        const current = session();
        let why = '';
        try {
          const reply = await current.account({ action: 'revoke', accountId: account.id, certificateId: item.id, confirm: true }, { timeout: PATIENCE });
          if (reply.status !== 'ok') why = wordsFor(reply.code);
        } catch (error) { why = mayHaveHappened(error) ? WORDS.revoke_unconfirmed : said(error); }
        if (current !== session()) return null;
        if (why) throw new Error(why);
        return () => {
          toast(`Revoked ${name}`);
          if (about === mine) showAbout(account);
          changed(true);
        };
      } });
  }

  function drawAbout() {
    const { account, teams, certificates, appIds, error } = about;
    const lines = (title, items, none, line) => (items ? el('section', {}, el('h3', {}, title, items.length ? el('span', { class: 'count' }, String(items.length)) : null),
      items.length ? el('ul', { class: 'lines' }, ...items.map((item) => el('li', {}, ...line(item)))) : el('p', { class: 'fine' }, none)) : null);
    return [
      el('p', { class: 'whose' }, el('bdi', {}, account.email)),
      teams ? el('section', {}, el('h3', {}, 'Team for new installs'),
        teams.length > 1 ? el('div', { role: 'radiogroup', 'aria-label': 'Team for new installs' }, ...teams.map((team, index) => {
          const input = el('input', { type: 'radio', name: 'team', id: `team-${index}`, 'aria-disabled': busy && 'true', on: { click: (event) => {
            event.preventDefault(); // it moves when the server says so
            if (!busy && !team.selected) chooseTeam(team);
          } } });
          input.checked = team.selected;
          return el('label', { class: 'pick' }, input, el('span', {}, el('bdi', {}, team.name || team.id), el('small', {}, team.id)));
        })) : teams.length ? el('p', {}, el('bdi', {}, teams[0].name || teams[0].id), ` (${teams[0].id})`) : el('p', { class: 'fine' }, 'Apple lists no team for this account, so it can’t sign apps.')) : null,
      lines('Certificates', certificates, 'None.', (item) => [
        el('div', {}, el('bdi', {}, item.machine || item.name || 'Unnamed'), item.server ? el('span', { class: 'badge on' }, 'This server') : null),
        item.id ? el('button', { class: 'link bad', type: 'button', 'aria-disabled': busy && 'true', 'aria-label': `Revoke ${plain(item.machine || item.name || 'Unnamed')}`, on: { click: () => { if (!busy) revoke(account, item); } } }, 'Revoke') : null,
        el('small', {}, [item.machine && item.name, item.expiresAt && (Date.parse(item.expiresAt) < Date.now() ? `expired ${when(item.expiresAt)}` : `until ${when(item.expiresAt)}`)].filter(Boolean).join(' · '))]),
      lines('App IDs', appIds, 'None.', (item) => [el('bdi', {}, item.name || item.bundleId || 'Unnamed'), el('small', {}, item.bundleId)]),
      status(),
      problem || error ? el('p', { class: 'error', role: 'alert' }, problem || error) : null,
      appIds ? el('p', { class: 'fine' }, 'App IDs can’t be changed here.') : null,
      back(),
    ];
  }

  $('account-open').addEventListener('click', () => open(need()?.account));
  dialog.addEventListener('close', () => { if (!dialog.open && body.childElementCount) close(); });
  // A page the browser keeps for Back must not hold a password or a half-finished sign-in.
  addEventListener('pagehide', () => { if (dialog.open) close(); });

  /** True once the server has an account it can sign with. */
  const ready = () => (Boolean(list?.length) && !need()) || hasCertificate();

  return { open, close, load, reset, need, ready, showButton, isOpen: () => dialog.open };
}
