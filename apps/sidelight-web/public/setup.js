// First-run setup of one device: pairing (over USB, or for an Apple TV over the network or with a file), Tailscale unless
// the deployment brings its own, and a connection check. The one-time code and the sign-in
// link live in this module's memory while their step runs. They are never stored, logged, announced or put in a message.

import { mayHaveHappened } from './api.js';
import { said, wordsFor } from './account.js';
import { tvPairing } from './tv.js';

const WORDS = {
  // Pairing
  already_enrolled: 'The server is already paired with a device. A saved pairing is never replaced.',
  code_mismatch: 'The code or the server address didn’t match. That code is used up, so get a new one and enter the address exactly as shown.',
  trust_refused: 'The pairing was declined on the device. Get a new code, then approve the prompt this time.',
  pairing_failed: 'The pairing didn’t finish. Keep the device plugged in and unlocked, then get a new code.',
  // Pairing a TV
  pairing_invalid: 'That isn’t a pairing file for this Apple TV. Make a new one with the command above and choose it here.',
  too_large: 'That file is too big to be a pairing file.',
  enrollment_invalid: 'The server already holds a pairing for this device, or can’t read the one it has. A saved pairing is never replaced.',
  // Tailscale
  not_enrolled: 'Pair a device first.',
  owner_mismatch: 'The server and the device must belong to the same Tailscale user, and neither may have a tag. Check both in the Tailscale admin console. Also check that the address is the device’s, not the server’s.',
  server_changed: 'The server’s Tailscale node or its user isn’t the one you connected before. Check it in the Tailscale admin console. The server guide explains how to start over.',
  approval_required: 'Your tailnet has to approve the server. Approve it in the Tailscale admin console, then connect again.',
  sign_in_required: 'The server’s Tailscale sign-in has ended. Connect it to Tailscale again.',
  tailscale_unavailable: 'The server couldn’t use Tailscale. Check the server’s internet connection, then try again.',
  not_linked: 'Connect the server to Tailscale first.',
  // The check
  address_invalid: 'That isn’t a Tailscale address. It usually starts with 100.',
  address_pinned: 'The server’s SIDELIGHT_DEVICE_ADDRESS setting fixes the address. Use that one, or remove the setting for the server (the api service) and start it again.',
  device_not_found: 'No device in your tailnet has that address. Copy it from the Tailscale app on the paired device.',
  device_offline: 'Tailscale says the device is offline. Open the Tailscale app on it and connect, then check again.',
  device_unreachable: 'The device didn’t answer. Unlock it, join a Wi-Fi network and connect Tailscale, then check again.',
  device_identity_mismatch: 'A different device answered at that address. Copy the address from the Tailscale app on the paired device.',
  pairing_refused: 'The device no longer accepts this server’s pairing. A saved pairing is never replaced: stop managing its apps here, then use Add device to pair it as a new one.',
  service_unavailable: 'The server connected, but the device didn’t open everything it needs. Keep it unlocked, then check again.',
  route_unconfirmed: 'The device answered, but the server couldn’t confirm the connection was the right one. Check again.',
  save_failed: 'The device answered, but the server couldn’t save its address. Check the server’s storage, then check again.',
  // Any step
  not_allowed: 'Setup from this page is turned off on the server.',
  not_configured: 'That step isn’t available now. What’s shown here is how things stand.',
  setup_expired: 'The server no longer has this step’s result. What’s shown here is how things stand now.',
  time_limit: 'Time ran out. Try again when you’re ready.',
  cancelled: 'It was cancelled.',
};
/** Linking again puts these right. */
const RELINK = ['sign_in_required', 'approval_required', 'not_linked'];
const UNCONNECTED = 'The server isn’t connected to Tailscale. That connection is set up where the server is deployed, so check it there, then try again.';
/** What only whoever runs the server can put right, for someone who doesn't. */
const ASK_CONNECTION = 'The server has trouble with its own Tailscale connection. Ask an admin to check it.';
const ASK_ADMIN = {
  address_pinned: 'The server’s settings fix this device’s address. Ask an admin for the right one.',
  tailscale_unavailable: ASK_CONNECTION,
  save_failed: 'The device answered, but the server couldn’t save its address. Tell an admin.',
};
const ASK_ADMIN_EXTERNAL = {
  device_not_found: 'The server has no route to that address. Copy the address from the Tailscale app on the device. If it’s right, ask an admin to add the device to the server’s connection.',
  device_unreachable: 'The device didn’t answer. Check that it’s on, on Wi-Fi and connected to Tailscale. If it still doesn’t, ask an admin whether the server is allowed to reach it.',
  owner_mismatch: 'Tailscale says that address isn’t a device this server may use. Check that it’s the device’s address, then ask an admin.',
  ...Object.fromEntries(['not_configured', 'server_changed', 'approval_required', 'sign_in_required', 'not_linked'].map((code) => [code, ASK_CONNECTION])),
};
/** The same troubles when the deployment runs Tailscale: nothing on this page can sign the server in. */
const EXTERNAL = {
  device_not_found: 'The server’s deployment has no route to that address. Copy the address from the Tailscale app on the device. If it’s right, add the device where the server is deployed.',
  device_unreachable: 'The device didn’t answer. Check that it’s on, on Wi-Fi and connected to Tailscale, and that your tailnet’s access rules let the server reach it.',
  not_configured: 'The server’s Tailscale settings are missing or conflict. Check them where the server is deployed.',
  owner_mismatch: 'Tailscale says that address isn’t a device this server may use. Check that it’s the device’s address, not the server’s, and who owns the device in the Tailscale admin console.',
  server_changed: 'The server’s Tailscale connection isn’t the one it used before. Check it where the server is deployed.',
  approval_required: UNCONNECTED,
  sign_in_required: UNCONNECTED,
  tailscale_unavailable: UNCONNECTED,
  not_linked: UNCONNECTED,
};

const DOING = { receive: 'Pairing', link: 'Connecting to Tailscale', probe: 'Checking the connection' };
const DONE = {
  receive: 'Pairing saved. You can unplug the device.',
  link: 'The server is connected to Tailscale.',
  probe: 'The server reached the device.',
};

/** The name in an address the desktop app accepts: https, no path, and only a port after the host. */
export function hostOf(address) {
  const [, host, port] = /^https:\/\/([a-z0-9][a-z0-9.-]{0,127})(?::(\d{1,5}))?\/?$/i.exec(address.trim()) ?? [];
  return host && !host.split('.').includes('') && (port === undefined || (Number(port) > 0 && Number(port) < 65536)) ? host.toLowerCase() : '';
}

/** Tailscale gives out 100.64.0.0/10 and fd7a:115c:a1e0::/48. */
export function isTailscaleAddress(text) {
  const parts = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(text)?.slice(1).map(Number);
  if (parts) return parts[0] === 100 && parts[1] >= 64 && parts[1] <= 127 && parts[2] < 256 && parts[3] < 256;
  return /^fd7a:115c:a1e0:[0-9a-f:]{1,30}$/i.test(text);
}

/** `device` answers with the device this one is for, as the server last described it. */
export function serverSetup({ $, el, icon, copy, toast, session, me, accounts, changed, deviceId, device }) {
  const live = el('p', { class: 'sr', role: 'status' });
  const body = el('div', {});
  const dialog = el('dialog', { class: 'sheet setup', 'aria-labelledby': 'setup-title' }, body, live);
  document.body.append(dialog);
  let state = null;      // what the server last said about its setup, without secrets
  let run = null;        // { step, setupId, pairingCode, loginUrl, slow } for the step this page started
  let sending = false;
  let lost = false;      // a step may have started, but its ID never got here
  let problem = '';
  let relink = false;    // the last check says the server's Tailscale sign-in needs another go
  let notice = '';
  let address = null;    // what was typed, or else the saved one
  let checked = false;   // a check worked while this page was open: a saved address alone doesn't prove one did
  let site = '';
  let timer;
  let turn = 0;
  let gone = false;
  let drawn = '';
  let stage = '';        // the part of a TV pairing last drawn: a new one takes the focus
  let tvFile = null;     // the chosen pairing file, until it is sent
  let byFile = false;    // the pairing file's instructions are unfolded
  let byDesktop = false;
  let checkingPairing = false;
  let desktop = null;    // { token, expiresAt } for the desktop app, until this window closes
  let asking = false;    // for that token
  let desktopProblem = '';
  let desktopTimer;
  const isAdmin = () => me()?.role === 'admin';
  const signsIn = () => me()?.mode === 'oidc'; // then nobody here has the owner token to type into the desktop app
  const isTv = () => device()?.platform === 'tvos';
  const label = () => `\u2068${device()?.name ?? 'your device'}\u2069`;

  const external = () => state?.network === 'external';
  const special = (code) => (isAdmin() ? undefined : (external() && ASK_ADMIN_EXTERNAL[code]) || ASK_ADMIN[code]) ?? (external() ? EXTERNAL[code] : undefined);
  const why = (code) => special(code) ?? WORDS[code] ?? wordsFor(code);
  const whyError = (error) => special(error.code) ?? WORDS[error.code] ?? said(error);
  const off = () => sending || checkingPairing || Boolean(run) || tv.active() || elsewhere();
  const elsewhere = () => !run && Boolean(state) && state.step !== 'idle';

  /* What the library page shows */

  function need() {
    if (!state?.enabled) return null;
    if (run || tv.active()) return { text: `${DOING[run?.step ?? 'receive']}…`, label: 'Show setup' };
    if (!state.enrolled) return { text: `Pair ${isTv() ? 'the Apple TV' : 'an iPhone or iPad'} with this server, so it can install and refresh apps with your computers off.`, label: 'Set up device' };
    if (!state.linked) return { text: 'The device is paired. Next, connect the server to Tailscale so it can reach the device.', label: 'Continue setup' };
    if (!state.address) return { text: 'Next, check that the server can reach the device.', label: 'Continue setup' };
    return null;
  }

  function keep(reply) {
    const { enabled, enrolled, network, linked, address: saved, deviceWrites, newCertificate, step } = reply;
    state = { enabled, enrolled, network, linked, address: saved, deviceWrites, newCertificate, step };
    if (address === null && saved) address = saved;
    if (step === 'idle') lost = false;
  }

  /** Reads how things stand. False when the server couldn't say. Quiet is for a TV pairing that looks whether it was saved. */
  async function load(quiet = false) {
    const current = session();
    if (!current || gone || !isSecureContext || run || sending || (tv.active() && !quiet)) return false;
    const mine = ++turn;
    try {
      const reply = await current.setup({ action: 'status', deviceId });
      if (current !== session() || mine !== turn || gone) return false;
      if (reply.status === 'ok') keep(reply);
      // Here we asked only for status. A missing slot can be pending
      // removal, so clear any old pairing prompt and show its reason.
      else if (reply.code === 'not_configured' || reply.code === 'device_not_found') state = { enabled: false, step: 'idle' };
      else { if (dialog.open && !quiet) problem = why(reply.code); return false; }
      return true;
    } catch (error) {
      if (current !== session() || mine !== turn || gone) return false;
      if ([404, 405, 501].includes(error.status)) { state = { enabled: false, step: 'idle' }; return true; }
      if (dialog.open && !quiet) problem = whyError(error);
      return false;
    } finally {
      // Whoever asked, a step seen running gets looked at again, or its buttons would stay off.
      if (mine === turn && !gone) { draw(); plan(); changed(false); }
    }
  }

  /* A step: started here, then looked at every two seconds until the server says how it ended. It goes on while this
     sheet is closed or another tab is in front, because its next part happens on the desktop or at Tailscale. */

  async function start(request) {
    if (off()) return;
    const current = session();
    turn += 1;
    sending = true;
    problem = notice = live.textContent = '';
    draw();
    let failed = '';
    // What was already saved says nothing about how this step went.
    const before = { receive: state?.enrolled, link: state?.linked }[request.action] === true;
    try {
      let reply = await current.setup({ ...request, deviceId });
      // Reading the accounts holds the worker for a moment. Busy means nothing started, so asking again is safe.
      for (let tries = 0; tries < 3 && reply.code === 'busy' && reply.status === 'error'; tries += 1) {
        await new Promise((resolve) => { setTimeout(resolve, 800); });
        if (current !== session() || gone) return;
        reply = await current.setup({ ...request, deviceId });
      }
      if (current !== session() || gone) return;
      if (reply.status !== 'ok') failed = why(reply.code);
      else if (reply.setupId) {
        relink = false;
        run = { step: request.action, setupId: reply.setupId, before };
        sending = false;
        take(reply);
        return;
      } else { keep(reply); failed = 'The server didn’t start this step. Try again.'; }
    } catch (error) {
      if (current !== session() || gone) return;
      lost = mayHaveHappened(error);
      failed = lost ? 'The server didn’t confirm that this started.' : whyError(error);
    }
    sending = false;
    problem = failed;
    draw();
    await load();
    plan();
  }

  function take(reply) {
    keep(reply);
    const { step, before } = run;
    if (reply.outcome === 'working' || (!reply.outcome && reply.step === step)) {
      Object.assign(run, { slow: false, pairingCode: reply.pairingCode, loginUrl: reply.loginUrl, badLink: reply.badLink });
    } else {
      run = null;
      // Whatever became of the step, the server's own record decides.
      const saved = !before && { receive: state.enrolled, link: state.linked }[step];
      relink = step !== 'receive' && reply.outcome === 'failed' && RELINK.includes(reply.code);
      if (step === 'probe') checked = reply.outcome === 'succeeded';
      if (reply.outcome === 'succeeded' || saved) notice = DONE[step];
      else if (reply.outcome === 'cancelled') notice = 'Cancelled.';
      else problem = reply.code ? why(reply.code) : `${DOING[step]} didn’t finish. Try again.`;
      live.textContent = notice || problem;
      if (!dialog.open) toast(`${label()}: ${notice || problem}`);
      changed(true);
    }
    draw();
    plan();
    changed(false);
  }

  function plan() {
    clearTimeout(timer);
    if (gone) return;
    if (run) timer = setTimeout(look, 2000);
    else if (dialog.open && (elsewhere() || lost)) timer = setTimeout(async () => { await load(); plan(); }, 5000);
  }

  async function look(action = 'status') {
    clearTimeout(timer);
    const current = session();
    const mine = run;
    if (!mine || !current) return;
    try {
      const reply = await current.setup({ action, setupId: mine.setupId, deviceId });
      if (current !== session() || run !== mine || gone) return;
      if (reply.status === 'ok') { take(reply); return; }
      if (reply.code === 'setup_expired' || reply.code === 'invalid_request') { await forget(); return; }
      mine.slow = true;
    } catch (error) {
      if (current !== session() || run !== mine || gone) return;
      if (error.code === 'setup_expired') { await forget(); return; }
      mine.slow = true;
    }
    mine.cancelling = false;
    draw();
    plan();
  }

  async function forget() {
    const { step, before } = run;
    run = null;
    problem = '';
    await load();
    if (gone) return;
    if (!before && { receive: state?.enrolled, link: state?.linked }[step]) notice = DONE[step];
    else problem = WORDS.setup_expired;
    draw();
    plan();
    changed(true);
  }

  function cancel() {
    if (!run || run.cancelling) return;
    run.cancelling = true;
    draw();
    look('cancel');
  }

  /* An Apple TV paired over the network. Its own module does the talking. */

  const button = (key, label, click, kind = 'btn', busy = off()) => el('button', { class: kind, type: 'button', 'data-key': key, 'aria-disabled': busy && 'true',
    on: { click: () => { if (!busy) click(); } } }, label);

  const tv = tvPairing({ el, button, session, deviceId, fail, why,
    moved() {
      turn += 1; // a look that was under way is older than this
      problem = notice = '';
      live.textContent = { finding: 'Looking for Apple TVs', selecting: 'Asking the Apple TV for a code', pairing: 'Pairing with the Apple TV' }[tv.stage()] ?? '';
      draw();
      changed(false);
    },
    async enrolled() { return await load(true) && state.enrolled; },
    async ended({ paired, name, notice: note = '', problem: trouble = '', useDesktop }) {
      const say = () => {
        if (state?.enrolled) { notice = name ? `Paired with \u2068${name}\u2069.` : 'Pairing saved.'; problem = ''; } else { notice = note; problem = paired ? 'The server didn’t save the pairing. Try again.' : trouble; }
      };
      if (paired) state = { ...state, enrolled: true };
      if (useDesktop) byDesktop = true;
      say();
      draw();
      const mine = turn + 1;
      await load();
      if (gone || turn !== mine) return; // something newer has the window by now
      // The server's own record decides, whatever became of the replies.
      say();
      live.textContent = notice || problem;
      if (!dialog.open) toast(`${label()}: ${notice || problem}`);
      draw();
      plan();
      changed(true);
    } });

  /* The sheet */

  function open() {
    if (dialog.open || gone || !session()) return;
    if (!run && !tv.active()) problem = notice = live.textContent = '';
    byFile = false;
    byDesktop = false;
    drawn = '';
    dialog.showModal();
    draw();
    $('setup-title').focus();
    if (!run && !tv.active()) load().then(plan);
  }

  function close() {
    tvFile = null;
    forgetDesktop();
    body.replaceChildren();
    drawn = '';
    if (dialog.open) dialog.close();
    if (!run) clearTimeout(timer);
    tv.hide();
  }

  function draw() {
    if (!dialog.open) return;
    // Someone who can't see the accounts still learns from the device whether there is a team to sign with.
    const signedIn = isAdmin() ? accounts.ready() : Boolean(device()?.signingTeam);
    const key = JSON.stringify([state, device()?.name, tvFile?.name, byFile, byDesktop, checkingPairing, tv.key(), run, sending, lost, relink, problem, notice, signedIn, accounts.need()?.text, desktop, asking, desktopProblem]);
    if (key === drawn) return;
    drawn = key;
    const moved = tv.stage() !== stage;
    stage = tv.stage();
    const held = body.contains(document.activeElement) ? document.activeElement.id || document.activeElement.dataset.key : null;
    const steps = state?.enabled ? [
      isTv() ? ['receive', 'Pair the Apple TV', state.enrolled, pairingTv] : ['receive', 'Pair over USB', state.enrolled, pairing],
      ...(external() ? [] : [['link', 'Connect to Tailscale', state.linked, linking]]),
      ['probe', external() ? 'Check the device connection' : 'Check the connection', checked, checking],
      ['account', isAdmin() ? 'Sign in with an Apple Account' : 'An Apple Account on the server', signedIn, signing],
      ['allow', 'Allow device changes', state.deviceWrites, allowing],
    ] : [];
    const now = run ? steps.findIndex(([id]) => id === run.step) : steps.findIndex(([id, , done]) => !done && !(id === 'probe' && state.address && state.deviceWrites));
    body.replaceChildren(...[
      el('div', { class: 'account-head' }, el('h2', { id: 'setup-title', tabindex: '-1' }, `Set up ${label()}`),
        el('button', { class: 'iconbtn', type: 'button', 'data-key': 'close', 'aria-label': 'Close', on: { click: close } }, icon('close'))),
      !state && !problem ? el('p', { class: 'fine' }, 'Asking the server…') : null,
      state && !state.enabled ? el('p', {}, isAdmin() ? 'Setup from this page is turned off. Follow the server guide instead.' : 'Setting up devices is turned off on this server. Ask an admin to turn it on.') : null,
      notice ? el('p', { class: 'said' }, icon('check'), el('span', {}, notice)) : null,
      problem ? el('p', { class: 'error', role: 'alert' }, problem) : null,
      elsewhere() || lost ? el('p', { class: 'doubt' }, `${elsewhere() ? 'A setup step is running that this page didn’t start or lost track of.' : 'The step may have started.'} It ends by itself within 4 minutes.`) : null,
      steps.length ? el('ol', { class: 'steps' }, ...steps.map(([id, title, done, fill], index) => el('li', { class: `${done ? 'done' : ''}${index === now ? ' now' : ''}`, 'aria-current': index === now && 'step' },
        el('span', { class: 'step-mark', 'aria-hidden': 'true' }, done ? icon('check') : String(index + 1)),
        el('div', {}, el('h3', {}, title, done ? el('span', { class: 'sr' }, ', done') : null), ...fill(index === now, done).filter(Boolean))))) : null,
      steps.length && now === -1 ? el('p', { class: 'fine' }, checked ? 'Setup is complete.' : 'Everything is set up. To be sure the server still reaches the device, check the connection.') : null,
    ].filter(Boolean));
    if (held) ((moved ? document.getElementById(tv.focus()) : null) ?? document.getElementById(held) ?? body.querySelector(`[data-key="${held}"]`) ?? $('setup-title')).focus({ preventScroll: true });
  }

  const working = (label) => [
    run.slow ? el('p', { class: 'doubt' }, 'The server isn’t answering right now. Still trying…') : el('p', { class: 'fine' }, label),
    el('progress', { 'aria-label': label }),
    button('cancel', run.cancelling ? 'Cancelling…' : 'Cancel', cancel, 'btn', Boolean(run.cancelling)),
  ];

  /* The desktop app asks for the owner token. Someone who signed in as themselves gets a short-lived one of their own. */

  function forgetDesktop() {
    clearTimeout(desktopTimer);
    desktop = null;
    desktopProblem = '';
  }

  async function getDesktop() {
    if (asking) return;
    const current = session();
    asking = true;
    forgetDesktop();
    draw();
    let got = null;
    let failed = '';
    try { got = await current.desktopToken(); } catch (error) { failed = `Couldn’t get a token. ${error.message}`; }
    asking = false;
    if (gone || current !== session() || !dialog.open) return;
    desktop = got;
    desktopProblem = failed;
    if (got) desktopTimer = setTimeout(() => { forgetDesktop(); desktopProblem = 'That desktop token has ended. Get a new one.'; draw(); }, Math.max(0, Math.min(Date.parse(got.expiresAt) - Date.now(), 2 ** 31 - 1)));
    live.textContent = got ? 'Desktop token ready to copy' : failed;
    draw();
  }

  function desktopToken() {
    const code = desktop && el('code', { class: 'mono', tabindex: '0' }, desktop.token);
    return el('div', { class: 'token' },
      code ? el('div', { class: 'cmd' }, code, el('button', { class: 'iconbtn', type: 'button', 'data-key': 'copy-token', 'aria-label': 'Copy desktop token', on: { click: () => copy(desktop.token, 'Desktop token copied', code) } }, icon('copy'))) : null,
      code ? el('p', { class: 'fine' }, `Works until ${new Date(desktop.expiresAt).toLocaleTimeString([], { timeStyle: 'short' })}, or until you sign out. It’s shown only while this window is open. Keep it private: it can pair ${isAdmin() ? 'your devices, and ones without an owner' : 'your devices'}.`) : null,
      desktopProblem ? el('p', { class: 'error', role: 'alert' }, desktopProblem) : null,
      button('desktop-token', asking ? 'Getting a token…' : code ? 'Get a new one' : 'Get a desktop token', getDesktop, code ? 'link' : 'btn', asking));
  }

  function pairing(now, done) {
    if (run?.step === 'receive') {
      const { pairingCode } = run;
      const secure = location.protocol === 'https:';
      const digits = pairingCode && el('span', { class: 'digits' }, el('span', {}, pairingCode.slice(0, 4)), el('span', {}, pairingCode.slice(4)));
      return [
        el('p', {}, 'In Sidelight on the computer, enter these in the setup window. The address has to match exactly:'),
        el('dl', { class: 'enter' },
          el('div', {}, el('dt', {}, 'Address'), el('dd', {}, el('bdi', { class: 'mono' }, secure ? location.origin : site.trim().toLowerCase()))),
          signsIn() ? el('div', {}, el('dt', {}, 'Owner token'), el('dd', {}, desktop ? 'Your desktop token:' : 'Use a desktop token instead.'), desktopToken())
            : el('div', {}, el('dt', {}, 'Owner token'), el('dd', {}, 'The password you use for this page')),
          el('div', {}, el('dt', {}, 'One-time code'), el('dd', {}, digits || 'Waiting for the server…',
            digits ? el('button', { class: 'iconbtn', type: 'button', 'data-key': 'copy', 'aria-label': 'Copy one-time code', on: { click: () => copy(pairingCode, 'Code copied', digits) } }, icon('copy')) : null))),
        el('p', {}, 'Check the device shown there, choose Allow pairing, then approve the prompt on the device.'),
        ...working('Waiting for the computer. The code works once, for 3 minutes.'),
      ];
    }
    if (done) return [el('p', { class: 'fine' }, 'The server has its own pairing with the device.')];
    if (!now) return [];
    return [
      el('p', {}, 'You need a computer once. After this, it can stay off.'),
      el('ol', { class: 'todo' },
        el('li', {}, 'Plug in only the iPhone or iPad you want to use, unlock it and tap Trust if asked.'),
        el('li', {}, 'In Sidelight on that computer, open Settings, find Self-hosted library and choose Set up iOS device.'),
        signsIn() ? el('li', {}, 'Get a desktop token and paste it where Sidelight asks for the owner token.', desktopToken()) : null,
        el('li', {}, 'Come back here and get a code.')),
      el('p', { class: 'fine' }, `Pairing lets the server do more than refresh apps, so only use a server ${isAdmin() ? 'you control' : 'run by someone you trust'}.`),
      location.protocol === 'https:' ? null : text('setup-site', 'This server’s HTTPS address', site, { inputmode: 'url', placeholder: 'https://' }, (value) => { site = value; }),
      button('receive', 'Get a code', () => {
        const host = hostOf(location.protocol === 'https:' ? location.origin : site);
        if (!host) { fail('Enter the HTTPS address the computer will use, such as https://store.example.', 'setup-site'); return; }
        start({ action: 'receive', host });
      }, 'btn primary'),
    ];
  }

  /** Only direct discovery needs the server on the TV’s own network. */
  function pairingTv(now, done) {
    if (done) return [el('p', { class: 'fine' }, 'The server has a saved pairing for this Apple TV.')];
    if (!now) return [];
    if (tv.active()) return tv.view();
    return [
      el('p', {}, 'If the server is on the TV’s network, open Settings → Remotes and Devices → Remote App and Devices on the TV. Stay on that screen.'),
      el('p', { class: 'fine' }, `If the server can’t see the TV, use the desktop app below. Only pair with a server ${isAdmin() ? 'you control' : 'run by someone you trust'}.`),
      button('tv-find', 'Find Apple TVs', tv.find, 'btn primary'),
      desktopPairing(),
      byFileInstead(),
    ];
  }

  function desktopPairing() {
    const origin = location.protocol === 'https:' ? location.origin : '';
    const box = el('details', { class: 'by-desktop', on: { toggle: () => { byDesktop = box.open; } } },
      el('summary', { 'data-key': 'by-desktop' }, 'Use the desktop app', icon('chev')),
      el('ol', { class: 'todo' },
        el('li', {}, 'On the computer paired with the TV, open Sidelight → Settings → Self-hosted library → Sync Apple TV pairing. If needed, choose Add an Apple TV in the device menu first.'),
        el('li', {}, signsIn() ? 'Choose the TV. Enter the server’s HTTPS address, and a desktop token where it asks for the owner token.' : 'Choose the TV. Enter the server’s HTTPS address and owner token.',
          origin ? el('div', { class: 'cmd' }, el('code', { class: 'mono' }, origin),
            el('button', { class: 'iconbtn', type: 'button', 'data-key': 'copy-server', 'aria-label': 'Copy server address',
              on: { click: (event) => copy(origin, 'Server address copied', event.currentTarget) } }, icon('copy'))) : null, signsIn() ? desktopToken() : null),
        el('li', {}, 'Choose ', el('bdi', {}, device()?.name), ' on that server. Confirm the names and send the pairing.')),
      el('p', { class: 'fine' }, 'Both will use the same pairing. Removing Sidelight on the TV revokes access for both.'),
      button('check-pairing', checkingPairing ? 'Checking…' : 'Check for pairing', checkPairing));
    box.open = byDesktop;
    return box;
  }

  // The desktop sends the private record directly. This page only asks for status.
  async function checkPairing() {
    if (off()) return;
    const current = session();
    checkingPairing = true;
    problem = notice = live.textContent = '';
    draw();
    const read = await load(true);
    checkingPairing = false;
    if (gone || session() !== current || !dialog.open) return;
    if (!read) problem = 'Couldn’t check the pairing. Check the server connection and try again.';
    else if (state?.enrolled) {
      notice = 'Pairing saved. Continue setup below.';
      tvFile = null;
    } else if (state?.enabled) {
      problem = 'No pairing saved yet. Send it from the desktop app, then check again.';
    }
    live.textContent = notice || problem;
    draw();
    changed(true);
  }

  function byFileInstead() {
    const command = el('code', { class: 'mono', tabindex: '0' }, 'sidelight-cli apple-tv pair --for-server TV.sltv');
    const box = el('details', { class: 'by-file', on: { toggle: () => { byFile = box.open; } } }, el('summary', { 'data-key': 'by-file' }, 'Use a pairing file instead', icon('chev')),
      el('p', {}, 'For a separate server pairing, use Sidelight’s command-line tool on a Mac or Linux computer on the same network as the TV.'),
      el('ol', { class: 'todo' },
        el('li', {}, 'Keep the TV on that same screen.'),
        el('li', {}, 'On the computer, run this command and follow what it says. If TV.sltv is already there, use another name.',
          el('div', { class: 'cmd' }, command, el('button', { class: 'iconbtn', type: 'button', 'data-key': 'copy', 'aria-label': 'Copy command', on: { click: () => copy(command.textContent, 'Command copied', command) } }, icon('copy')))),
        el('li', {}, 'Choose the file it made and send it.')),
      el('p', { class: 'fine' }, 'The file lets whoever has it control the Apple TV. Don’t share it, and delete it from the computer once it’s sent.'),
      el('label', { class: 'field file', for: 'setup-tv' }, 'Pairing file', el('input', { id: 'setup-tv', type: 'file', accept: '.sltv', on: { change: (event) => { tvFile = event.target.files[0] ?? null; problem = ''; draw(); } } })),
      tvFile ? el('p', { class: 'fine' }, 'Chosen: ', el('bdi', {}, tvFile.name)) : null,
      button('pair-tv', sending ? 'Sending…' : 'Send pairing file', sendTv));
    box.open = byFile;
    return box;
  }

  async function sendTv() {
    if (off()) return;
    if (!tvFile) { fail('Choose the pairing file first.', 'setup-tv'); return; }
    if (!tvFile.size || tvFile.size > 16384) { tvFile = null; fail(WORDS.pairing_invalid, 'setup-tv'); return; }
    const current = session();
    const file = tvFile;
    tvFile = null;
    turn += 1;
    sending = true;
    problem = notice = live.textContent = '';
    draw();
    let failed = '';
    try { await current.pairTv(deviceId, file); } catch (error) {
      failed = error.code === 'invalid_request' ? WORDS.pairing_invalid : mayHaveHappened(error) ? 'The server didn’t confirm the pairing file. Try again.' : whyError(error);
    }
    if (current !== session() || gone) return;
    sending = false;
    await load();
    if (current !== session() || gone) return;
    // The server's own record decides, whatever became of the reply.
    if (state?.enrolled) notice = 'Pairing saved. Now delete the file from the computer.';
    else problem = failed || 'The server didn’t save the pairing. Try again.';
    live.textContent = notice || problem;
    if (!dialog.open) toast(`${label()}: ${notice || problem}`);
    draw();
    changed(true);
  }

  function linking(now, done) {
    if (run?.step === 'link') {
      const { loginUrl, badLink } = run;
      return [
        badLink ? el('p', { class: 'error', role: 'alert' }, 'The server sent a link that isn’t Tailscale’s, so this page won’t open it. Cancel, then check the server.')
          : el('p', {}, 'Sign in as the same Tailscale user as the device. Don’t give the server a tag.'),
        loginUrl ? el('a', { class: 'btn primary', 'data-key': 'tailscale', href: loginUrl, target: '_blank', rel: 'noopener noreferrer', referrerpolicy: 'no-referrer' }, 'Open Tailscale') : null,
        loginUrl ? el('p', { class: 'fine' }, 'It opens login.tailscale.com in a new tab. Come back here afterwards.') : null,
        ...working(loginUrl ? 'Waiting for you to finish at Tailscale…' : badLink ? 'The step is still running.' : 'Getting a sign-in link…'),
      ];
    }
    if (done) return [el('p', { class: 'fine' }, 'The server has its own place in your tailnet.'), relink ? button('link', 'Connect again', () => start({ action: 'link' }), 'btn primary') : null];
    if (!now) return [];
    return [
      el('p', {}, 'Tailscale lets the server reach the device on any Wi-Fi network. The device needs the Tailscale app, signed in and connected.'),
      button('link', 'Connect to Tailscale', () => start({ action: 'link' }), 'btn primary'),
    ];
  }

  function checking(now, done) {
    if (run?.step === 'probe') return working('Reaching the device. This can take 2 minutes…');
    if (!state.enrolled || !state.linked) return [];
    return [
      external() ? el('p', { class: 'fine' }, 'The server’s own Tailscale connection is part of its deployment, so there’s nothing to sign in to here.') : null,
      isTv() ? el('p', {}, done ? 'The server reached the Apple TV by itself. You can check again at any time.' : 'Keep the Apple TV on, with Tailscale connected. Copy its address from the Tailscale app on the TV. This installs nothing.')
        : done ? el('p', {}, 'Turn off the computer you used for pairing, then check again. If it still works, the server doesn’t need that computer.')
        : el('p', {}, 'Unplug the device, unlock it and keep it on Wi-Fi with Tailscale connected. Copy its address from the Tailscale app. This installs nothing.'),
      text('setup-address', 'The device’s Tailscale address', address ?? '', { placeholder: '100.', inputmode: 'text' }, (value) => { address = value; }),
      button('probe', done ? 'Check again' : 'Check connection', () => {
        if (!isTailscaleAddress((address ?? '').trim())) { fail(WORDS.address_invalid, 'setup-address'); return; }
        start({ action: 'probe', address: address.trim() });
      }, done ? 'btn' : 'btn primary'),
    ];
  }

  function signing(now, done) {
    if (!isAdmin()) return done || now ? [el('p', { class: done ? 'fine' : '' }, done ? 'The server can sign apps.' : 'The server signs apps with an Apple Account, and has none it can use. Ask an admin to sign in with one.')] : [];
    if (done) return [el('p', { class: 'fine' }, accounts.need() ? 'The server can sign apps with your own certificate.' : 'The server can sign apps.')];
    if (!now) return [];
    const wanted = accounts.need();
    return [el('p', {}, wanted?.text ?? 'The server signs your apps with it.'),
      button('account', wanted?.label ?? 'Open Apple Account', () => { close(); accounts.open(wanted?.account); }, 'btn primary')];
  }

  function allowing(now, done) {
    if (!now && !done) return [];
    if (!isAdmin()) return [el('p', { class: done ? 'fine' : '' }, done ? 'The server may install, update and refresh apps.' : 'Installing apps is turned off on this server. Ask an admin to turn it on.')];
    return [
      done ? el('p', { class: 'fine' }, 'The server may install, update and refresh apps.')
        : el('p', {}, 'This is set where the server is deployed, not here. Set SIDELIGHT_ALLOW_DEVICE_WRITES=1 for the server (the api service), then start it again.'),
      state.newCertificate ? el('p', { class: 'fine' }, 'It may also create a signing certificate. After the first install works, turn SIDELIGHT_ALLOW_NEW_CERTIFICATE off again.')
        : el('p', { class: 'fine' }, 'The first install for an Apple team also needs SIDELIGHT_ALLOW_NEW_CERTIFICATE=1.'),
    ];
  }

  function text(id, label, value, props, changedTo) {
    const input = el('input', { id, type: 'text', autocomplete: 'off', autocapitalize: 'none', autocorrect: 'off', spellcheck: 'false', maxlength: '200',
      readonly: off(), ...props, on: { input: () => changedTo(input.value) } });
    input.value = value;
    return el('label', { class: 'field', for: id }, el('span', {}, label), input);
  }

  function fail(words, id) {
    problem = words;
    notice = '';
    draw();
    $(id)?.focus();
  }

  dialog.addEventListener('close', () => { if (!dialog.open && body.childElementCount) close(); });
  // Leaving the page loses the step's ID, so end the step rather than leave it running unseen.
  addEventListener('pagehide', () => {
    if (tv.active() && !gone) { tv.leave(); close(); }
    if (!run || gone) return;
    session()?.setup({ action: 'cancel', setupId: run.setupId, deviceId }, { keepalive: true }).catch(() => {});
    run = null;
    close();
  });
  addEventListener('pageshow', (event) => { if (event.persisted) load(); });

  return { open, close, load, need, redraw: draw, isOpen: () => dialog.open, enabled: () => state?.enabled === true, unpaired: () => state?.enrolled === false, clear() {
    gone = true;
    clearTimeout(timer);
    tv.clear();
    state = run = null;
    address = tvFile = null;
    site = problem = notice = '';
    close();
    dialog.remove();
  } };
}
