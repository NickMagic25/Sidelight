// Pairing an Apple TV from this page: the server looks for TVs on its own network, the owner picks one by name and types
// the code the TV shows. The server holds its one place for device work the whole time, so whatever ends this early says
// so. The code lives in this module's memory until it is sent. It is never stored, logged, announced or put in a message.

import { isAbort, mayHaveHappened } from './api.js';

const WORDS = {
  no_devices: 'The server didn’t find an Apple TV. Check that the TV is on and showing Remote App and Devices, then look again. If the server can’t see your home network, use a pairing file.',
  discovery_failed: 'The server couldn’t search its network. Try again, or use a pairing file.',
  pairing_failed: 'The Apple TV didn’t accept the pairing. Check that it still shows Remote App and Devices, then find it again to get a new code.',
  expired: 'Time ran out. Find the Apple TV again to get a new code.',
  time_limit: 'The Apple TV took too long to answer. Find it again to get a new code.',
  setup_disabled: 'Setup from this page is turned off on the server.',
  device_not_found: 'The server no longer has this device. Close this window and reload the library.',
  unsupported: 'This server can’t look for Apple TVs. Use a pairing file.',
};
/** Looking again won't help much with these. A pairing file will. */
const NEEDS_FILE = ['no_devices', 'discovery_failed', 'unsupported'];
const HOLD = 180_000;   // how long the server keeps one pairing going
const ANSWER = 50_000;  // by when it has finished with a code, whether or not its reply got here

/** `moved` redraws, `fail` shows what to correct, `enrolled` asks the server whether it has a pairing now, and `ended`
    gets { paired, name, notice, problem, useFile } once it is over. `why` puts the codes this module doesn't know in words. */
export function tvPairing({ el, button, session, deviceId, why, moved, fail, enrolled, ended }) {
  let run = null;   // { stage, setupId, devices, picked, cancelling }
  let code = '';
  let timer;

  const words = (key) => WORDS[key] ?? why(key);
  function codeOf(error) {
    if ([404, 405, 501].includes(error.status) && error.code !== 'device_not_found') return 'unsupported';
    return error.code;
  }
  const active = (mine) => run === mine && Boolean(session());

  function go(stage) {
    run.stage = stage;
    moved();
  }

  function end(result) {
    clearTimeout(timer);
    run = null;
    code = '';
    ended(result);
  }

  const failed = (key) => end({ problem: words(key), useFile: NEEDS_FILE.includes(key) });

  const send = (request, options) => session().tvSetup(deviceId, request, options);

  async function find() {
    if (run || !session()) return;
    const mine = run = { stage: 'finding', setupId: '', devices: [], picked: '', cancelling: false };
    moved();
    timer = setTimeout(() => { if (run === mine && ['choose', 'code'].includes(mine.stage)) failed('expired'); }, HOLD);
    try {
      let reply;
      // Reading the accounts holds the server's place for a moment. Busy means nothing started, so asking again is safe.
      for (let tries = 0; ; tries += 1) {
        reply = await send({ action: 'discover' }).catch((error) => {
          if (error.code !== 'busy') throw error;
          return { status: 'error', code: 'busy' };
        });
        if (!active(mine)) return;
        if (reply.code !== 'busy' || tries === 3 || mine.cancelling) break;
        await new Promise((resolve) => { setTimeout(resolve, 800); });
        if (!active(mine)) return;
      }
      mine.setupId = reply.setupId ?? '';
      if (mine.cancelling) { await stop(mine); return; }
      if (reply.status === 'error') { failed(reply.code); return; }
      if (reply.status !== 'choose') { await stop(mine, 'The server sent a reply this page doesn’t understand. Try again.'); return; }
      mine.devices = reply.devices;
      go('choose');
    } catch (error) {
      if (!active(mine)) return;
      if (mayHaveHappened(error) && codeOf(error) !== 'unsupported') end({ problem: 'The server didn’t confirm the search. It may hold on to it for up to 3 minutes. Then try again.' });
      else failed(codeOf(error));
    }
  }

  async function choose() {
    const mine = run;
    if (mine?.stage !== 'choose' || mine.cancelling) return;
    if (!mine.picked) { fail('Choose your Apple TV first.', 'tv-0'); return; }
    go('selecting');
    try {
      const reply = await send({ action: 'select', setupId: mine.setupId, id: mine.picked });
      if (!active(mine) || mine.cancelling) return;
      if (reply.status === 'error') failed(reply.code);
      else if (reply.status === 'code') go('code');
      else await stop(mine, 'The server sent a reply this page doesn’t understand. Try again.');
    } catch (error) {
      if (!active(mine) || mine.cancelling) return;
      if (mayHaveHappened(error)) await stop(mine, 'The server didn’t confirm your choice. Find the Apple TV again.');
      else failed(codeOf(error));
    }
  }

  async function pair() {
    const mine = run;
    if (mine?.stage !== 'code' || mine.cancelling) return;
    const digits = code.replace(/\s/g, '');
    if (!/^\d{6}$/.test(digits)) { fail('Enter the 6 digits the Apple TV shows.', 'tv-code'); return; }
    code = '';
    const { name } = mine.devices.find((one) => one.id === mine.picked);
    const until = Date.now() + ANSWER;
    go('pairing');
    try {
      const reply = await send({ action: 'code', setupId: mine.setupId, code: digits });
      if (!active(mine) || mine.cancelling) return;
      if (reply.status === 'ok') end({ paired: true, name });
      else if (reply.status === 'error') failed(reply.code);
      else await stop(mine, 'The server sent a reply this page doesn’t understand. Try again.');
    } catch (error) {
      if (!active(mine) || mine.cancelling) return;
      if (!mayHaveHappened(error)) { failed(codeOf(error)); return; }
      // It may be saving the pairing right now. Its own record decides, once it has had the time to finish.
      go('unsure');
      for (;;) {
        const saved = await enrolled();
        if (!active(mine) || mine.cancelling) return;
        if (saved) { end({ paired: true, name }); return; }
        if (Date.now() > until) break;
        await new Promise((resolve) => { setTimeout(resolve, 3000); });
        if (!active(mine) || mine.cancelling) return;
      }
      await stop(mine, 'The server didn’t confirm the pairing. Find the Apple TV again to get a new code.');
    }
  }

  /** Lets the server drop the pairing. Without its ID yet, that waits for the search to answer. */
  async function stop(mine, problem = '') {
    mine.cancelling = true;
    code = '';
    moved();
    let sure = true;
    if (mine.setupId) {
      try { await send({ action: 'cancel', setupId: mine.setupId }); } catch (error) {
        if (isAbort(error)) return;
        sure = !mayHaveHappened(error);
      }
    }
    if (!active(mine)) return;
    if (problem) end({ problem });
    else if (sure) end({ notice: 'Cancelled.' });
    else end({ problem: 'The server didn’t confirm the cancel. It lets go by itself within 3 minutes.' });
  }

  function cancel() {
    if (!run || run.cancelling) return;
    if (run.stage === 'finding') { run.cancelling = true; moved(); } else stop(run);
  }

  const cancelButton = () => button('cancel', run.cancelling ? 'Cancelling…' : 'Cancel', cancel, 'btn', run.cancelling);
  const working = (label) => [el('p', { class: 'fine' }, label), el('progress', { 'aria-label': label }), cancelButton()];
  const form = (submit, ...children) => el('form', { novalidate: true, on: { submit: (event) => { event.preventDefault(); submit(); } } }, ...children);
  const go1 = (key, label) => el('button', { class: 'btn primary', type: 'submit', 'data-key': key, 'aria-disabled': run.cancelling && 'true' }, label);

  function view() {
    const { stage, devices, picked, cancelling } = run;
    const name = () => el('bdi', {}, devices.find((one) => one.id === picked).name);
    if (stage === 'finding') return working('Looking for Apple TVs on the server’s network. This can take up to 45 seconds…');
    if (stage === 'selecting') return working('Asking the Apple TV for a code…');
    if (stage === 'pairing') return working('Pairing with the Apple TV…');
    if (stage === 'unsure') return working('The server’s answer got lost. Checking whether the pairing was saved…');
    if (stage === 'choose') {
      return [form(choose,
        el('fieldset', { class: 'addons', 'aria-describedby': 'tv-hint' }, el('legend', {}, devices.length === 1 ? 'Is this your Apple TV?' : 'Which Apple TV is yours?'),
          ...devices.map((one, index) => {
            const input = el('input', { type: 'radio', name: 'tv', id: `tv-${index}`, value: one.id, on: { change: () => { run.picked = one.id; } } });
            input.checked = one.id === picked;
            return el('label', { class: 'pick' }, input, el('bdi', {}, one.name));
          })),
        el('p', { class: 'fine', id: 'tv-hint' }, 'The one you choose shows a code. You have 3 minutes from the search.'),
        el('div', { class: 'pair' }, go1('tv-choose', 'Show code on TV'), cancelButton()))];
    }
    const input = el('input', { id: 'tv-code', class: 'code', type: 'text', inputmode: 'numeric', autocomplete: 'off', autocorrect: 'off', spellcheck: 'false', maxlength: '9',
      readonly: cancelling, on: { input: () => { code = input.value; } } });
    input.value = code;
    return [
      el('p', {}, name(), ' now shows a 6-digit code.'),
      form(pair, el('label', { class: 'field', for: 'tv-code' }, 'Code on the TV', input),
        el('div', { class: 'pair' }, go1('tv-pair', 'Pair'), cancelButton())),
    ];
  }

  return {
    find, cancel, view,
    active: () => Boolean(run),
    /** What is on screen, for deciding whether to draw again. The code stays out of it. */
    key: () => run && [run.stage, run.cancelling, run.devices],
    stage: () => run?.stage ?? '',
    focus: () => ({ choose: 'tv-0', code: 'tv-code' })[run?.stage],
    /** The window closed. A code already sent is seen through. Anything before that would only hold up the server. */
    hide() { if (run && !['pairing', 'unsure'].includes(run.stage)) cancel(); },
    /** The page is going away, so there is no waiting for an answer. */
    leave() {
      const mine = run;
      if (mine?.setupId && !['pairing', 'unsure'].includes(mine.stage)) send({ action: 'cancel', setupId: mine.setupId }, { keepalive: true }).catch(() => {});
      this.clear();
    },
    clear() { clearTimeout(timer); run = null; code = ''; },
  };
}
