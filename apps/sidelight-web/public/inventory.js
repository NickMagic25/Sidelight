// What is on the device now: its sideloaded apps and the profiles that let them open. Read only.

import { said, wordsFor } from './account.js';

export function deviceInventory({ $, el, icon, plain, when, session, device, deviceName, advice }) {
  const dialog = $('inventory');
  const body = $('inventory-body');
  let job = null;
  let deviceId = '';     // the device this was opened for

  function draw(...content) {
    const kept = body.contains(document.activeElement);
    body.replaceChildren(
      el('div', { class: 'account-head' }, el('h2', { id: 'inventory-title', tabindex: '-1' }, `On ${deviceName(deviceId || undefined)}`),
        el('button', { class: 'iconbtn', type: 'button', 'aria-label': 'Close', on: { click: close } }, icon('close'))),
      ...content.filter(Boolean));
    if (kept || dialog.open) $('inventory-title').focus({ preventScroll: true });
  }

  const section = (title, items, none, line) => el('section', {},
    el('h3', {}, title, items.length ? el('span', { class: 'count' }, String(items.length)) : null),
    items.length ? el('ul', { class: 'lines' }, ...items.map((item) => el('li', {}, ...line(item)))) : el('p', { class: 'fine' }, none));

  const byDate = (a, b) => (Date.parse(a.expiresAt) || Infinity) - (Date.parse(b.expiresAt) || Infinity);
  const life = ({ expiresAt }) => (Number.isNaN(Date.parse(expiresAt)) ? '' : Date.parse(expiresAt) < Date.now() ? `Expired ${when(expiresAt, true)}` : `Until ${when(expiresAt, true)}`);

  async function read() {
    const current = session();
    const mine = new AbortController();
    job = mine;
    draw(el('p', { class: 'fine', role: 'status' }, 'Reading the device. This can take a minute…'), el('progress', { 'aria-label': 'Reading the device' }));
    let reply;
    let why = '';
    try {
      reply = await current.inventory(deviceId, mine.signal);
      if (reply.status !== 'ok') why = advice(reply.code) || wordsFor(reply.code);
    } catch (error) { why = (error.code && advice(error.code)) || said(error); }
    if (job !== mine || current !== session()) return;
    job = null;
    const again = el('button', { class: 'btn', type: 'button', on: { click: read } }, icon('reload'), why ? 'Try again' : 'Read again');
    if (why) { draw(el('p', { class: 'error', role: 'alert' }, why), again); return; }
    const apps = reply.apps.toSorted((a, b) => Number(b.server) - Number(a.server) || (a.name || a.bundleId).localeCompare(b.name || b.bundleId));
    const mode = reply.developerMode === null ? '' : reply.developerMode ? 'Developer Mode on' : 'Developer Mode off';
    const info = [reply.model, reply.system, mode].filter(Boolean).map(plain).join(' · ');
    const profiles = reply.profiles.toSorted(byDate);
    const old = profiles.filter((item) => item.old);
    const profileLine = (profile) => [
      el('div', {}, el('bdi', {}, profile.name || profile.bundleId || 'Unnamed profile')),
      el('small', { class: Date.parse(profile.expiresAt) < Date.now() ? 'late' : '' }, life(profile)),
      el('small', { class: 'mono' }, profile.bundleId)];
    draw(
      info ? el('p', { class: 'fine' }, info) : null,
      section('Sideloaded apps', apps, 'No sideloaded apps.', (app) => [
        el('div', {}, el('bdi', {}, app.name || app.bundleId || 'Unnamed app'), app.server ? el('span', { class: 'badge on' }, 'This server') : null),
        el('small', {}, [app.version && app.build ? `${app.version} (${app.build})` : app.version || app.build, app.teamId && `Team ${app.teamId}`, life(app)].filter(Boolean).join(' · ')),
        el('small', { class: 'mono' }, app.bundleId)]),
      section('Profiles', profiles.filter((item) => !item.old), 'No current profiles.', profileLine),
      old.length ? section('Expired and replaced', old, '', profileLine) : null,
      el('p', { class: 'fine' }, 'This list only shows what’s there. To manage an app that isn’t marked “This server”, use whatever installed it.'),
      again);
  }

  function open() {
    if (dialog.open || !session() || !device()) return;
    deviceId = device().id;
    draw();
    dialog.showModal();
    read();
  }

  function close() {
    job?.abort();
    job = null;
    body.replaceChildren();
    if (dialog.open) dialog.close();
  }

  dialog.addEventListener('close', () => { if (!dialog.open && body.childElementCount) close(); });
  return { open, close, isOpen: () => dialog.open };
}
