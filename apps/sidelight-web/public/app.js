import { Session, defaultLink, isAbort, isUnanswered, mayHaveHappened } from './api.js';
import { serverSetup } from './setup.js';
import { appSources } from './sources.js';
import { expiryReminders } from './reminders.js';
import { installOptions, renewable } from './options.js';
import { ASSET_WORDS, signingFiles } from './assets.js';
import { addDevice } from './devices.js';
import { appleAccounts } from './account.js';
import { deviceInventory } from './inventory.js';
import { people } from './people.js';
import { linkedComputers } from './linked.js';
import { forget, isHandoff, keep } from './handoff.js';
import { PLATFORMS, groupApps } from './library.js';

const $ = (id) => document.getElementById(id);

/** Builds an element. Children are nodes or text, never HTML, so app metadata can't become markup. */
function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(props)) {
    if (value === undefined || value === false) continue;
    if (key === 'class') node.className = value;
    else if (key === 'on') for (const [type, fn] of Object.entries(value)) node.addEventListener(type, fn);
    else node.setAttribute(key, value === true ? '' : value);
  }
  node.append(...children.filter((child) => child !== null && child !== undefined));
  return node;
}

function icon(name) {
  const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
  svg.setAttribute('class', 'g');
  svg.setAttribute('aria-hidden', 'true');
  const use = document.createElementNS('http://www.w3.org/2000/svg', 'use');
  use.setAttribute('href', `#g-${name}`);
  svg.append(use);
  return svg;
}

/* Words and numbers */

function size(bytes) {
  if (bytes < 1000) return `${bytes} bytes`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let value = bytes / 1000;
  let unit = 0;
  while (value >= 999.5 && unit < units.length - 1) { value /= 1000; unit += 1; }
  const digits = unit === 0 || value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toLocaleString(undefined, { maximumFractionDigits: digits })} ${units[unit]}`;
}

function when(iso, long = false) {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return 'Unknown';
  return date.toLocaleString(undefined, long
    ? { dateStyle: 'long', timeStyle: 'short' }
    : { day: 'numeric', month: 'short', year: date.getFullYear() === new Date().getFullYear() ? undefined : 'numeric' });
}

function versionOf(app) {
  if (app.version && app.build) return `${app.version} (${app.build})`;
  return app.version || (app.build ? `Build ${app.build}` : 'No version');
}

const onPlatform = (app) => [PLATFORMS[app.platform], versionOf(app)].filter(Boolean).join(' ');

/** Enough of the SHA-256 to tell apart two copies that share a name, version and size. */
const shortId = (app) => app.id.slice(0, 12);

function initialOf(name) {
  const letter = name.match(/[\p{L}\p{N}]\p{M}*/u);
  return letter ? letter[0].toLocaleUpperCase() : '•';
}

const icons = new Map(); // app ID → its picture's address in this page, or '' while there is none to show

/** The copy's own icon, or that of the app's newest copy with one: Apple TV copies seldom have one the server can read.
    Until it's there, a letter, in a colour that every copy of the app shares. */
function tile(app, group) {
  let hash = 0;
  for (const char of group.base) hash = (hash * 31 + char.codePointAt(0)) >>> 0;
  const box = el('span', { class: `tile t${hash % 5}`, 'aria-hidden': 'true' }, initialOf(app.name));
  const from = app.hasIcon ? app : group.apps.find((other) => other.hasIcon);
  if (!from) return box;
  box.dataset.icon = from.id;
  if (icons.has(from.id)) showIcon(box);
  else loadIcon(from.id);
  return box;
}

function showIcon(box) {
  const src = icons.get(box.dataset.icon);
  if (!src) return;
  const letter = box.textContent;
  const undo = () => { icons.set(box.dataset.icon, ''); box.classList.remove('pic'); box.replaceChildren(letter); };
  box.classList.add('pic');
  box.replaceChildren(el('img', { src, alt: '', decoding: 'sync', on: { error: undo } }));
}

async function loadIcon(id) {
  const current = session;
  icons.set(id, '');
  try {
    const picture = await current.icon(id);
    if (current !== session) return;
    icons.set(id, URL.createObjectURL(picture));
    for (const box of document.querySelectorAll(`[data-icon="${CSS.escape(id)}"]`)) showIcon(box);
  } catch { if (current === session) icons.delete(id); } // asked for again when the list is next drawn
}

function fileNameOf(app) {
  const name = [app.name, app.version, app.build].filter(Boolean).join('-')
    .replace(/[\p{C}\\/:*?"<>|]+/gu, ' ').replace(/\s+/g, ' ').replace(/^[.\s]+/, '').slice(0, 120).trim();
  return `${name || 'app'}.ipa`;
}

function showText(node, text) {
  node.textContent = text;
  node.hidden = !text;
}

let toastTimer;
function toast(text) {
  clearTimeout(toastTimer);
  $('toast').textContent = text;
  toastTimer = setTimeout(() => { $('toast').textContent = ''; }, 4500);
}

async function copy(text, said, fallback) {
  try {
    await navigator.clipboard.writeText(text);
    toast(said);
  } catch {
    // No clipboard outside a secure page: select the text so the usual copy key works.
    getSelection().selectAllChildren(fallback);
    toast('Selected. Press copy on your keyboard.');
  }
}

/* State. All of it goes if the sign-in stops working. */

let session = null;
let me = null;            // { mode, role, user } once the server has said. It holds for as long as the page is open.
let apps = [];
let capabilities = null;
let shownId = null;       // the app the detail panel was built for
let wantedId = null;      // the app history's detail entry stands for
let imports = [];         // { name, size, file, state, … }; file is let go as soon as it can't be needed again
let downloading = null;   // { id, controller }; for a signed copy, id is the export's
let choosing = null;      // { id, on } while the server is changing a default
let doubts = [];          // { kind, on, app, why, phase }: changes the server never confirmed (see Unconfirmed changes)
let fleet = noFleet();    // the server's devices, what is installed on them and what the server did lately
let picked = sessionStorage.getItem('device') ?? ''; // the device the page is about. Its ID is no secret, and lasts as long as the tab.
let lost = null;          // the name of the device the page was about, once the server no longer has it: the owner picks the next one
let starting = null;      // { action, app, deviceId, known, phase, looks, why }: a request to the device the server hasn't confirmed taking
let refused = null;       // { id, deviceId, text }: why the server turned down the last request for a copy
let switching = null;     // { appId, deviceId } whose automatic refresh is being changed
let wantAuto = null;      // the Install switch in the open details, once the owner has moved it
let listScroll = 0;
let edits = 0;            // changes made here, so a reload can tell its answer is already old
let asked = 0;            // catalogue requests sent, and the newest one shown: an older answer never replaces a newer one
let answered = 0;

const appById = (id) => apps.find((app) => app.id === id);
/** Also for a copy that was just deleted, which says the same about itself as before. */
const withPlatform = (app) => {
  const list = appById(app.id) ? apps : [...apps, app];
  const group = groupApps(list).find((one) => one.apps.some((other) => other.id === app.id));
  return new Set(group.apps.map((other) => other.platform).filter(Boolean)).size > 1 && Boolean(app.platform);
};
/** Its version, and its platform if the library has the app for both. */
const versionWords = (app) => (withPlatform(app) ? onPlatform(app) : versionOf(app));
const titleOf = (app) => `${plain(app.name)}${withPlatform(app) ? ` for ${PLATFORMS[app.platform]}` : ''}`;
const groupOf = (app) => groupApps(apps).find((group) => group.apps.some((other) => other.id === app.id));
const sortApps = () => apps.sort((a, b) => (Date.parse(b.uploadedAt) || 0) - (Date.parse(a.uploadedAt) || 0));
/** Hiding what someone can't do is a courtesy. The server is what refuses it. */
const isAdmin = () => me?.role === 'admin';
const signsIn = () => me?.mode === 'oidc';
const busyImports = () => imports.some((item) => item.state === 'sending' || item.state === 'checking' || item.state === 'waiting');

/* Signing in is the browser's job. This page starts signed in, and can only notice when that stops working. */

/** Fits the page to who is using it. With the owner token it stays as index.html has it. */
function showWho() {
  $('sources-open').hidden = !isAdmin();
  $('signed').hidden = signsIn();
  if (!isAdmin()) {
    $('empty-text').textContent = 'An admin hasn’t added any apps to this library.';
    $('empty-import').hidden = true;
  }
  if (!signsIn()) return;
  const name = me.user?.name || me.user?.email || 'Signed in';
  $('you-name').textContent = name;
  $('you-initial').textContent = initialOf(name);
  $('you-open').hidden = false;
  $('signedout-lede').textContent = 'Your sign-in ended, so your library was cleared from this page.';
  $('signedout-help').hidden = $('signedout-where').hidden = true;
}

const identityOf = (said) => JSON.stringify([said.mode, said.role, said.user?.id ?? null]);
/** Another tab can sign in someone else. The server refuses what this one asks from then on, but not when the same person
 *  comes back with another role, or the server itself changed how people sign in. True when nothing changed. */
async function samePerson(current) {
  const said = await current.me();
  if (current !== session) return false;
  if (identityOf(said) === identityOf(me)) return true;
  startAgain();
  return false;
}
/** Nothing more is shown or sent: the library is cleared, and the page starts again as whoever it is now. */
function startAgain() {
  signedOut();
  $('signedout').hidden = true;
  location.reload();
}

function signedOut(refused) {
  reminders.clear();
  sources.clear();
  for (const one of setups.values()) one.clear();
  setups.clear();
  options.clear();
  assets.clear();
  adding.clear();
  sessionStorage.removeItem('device');
  picked = '';
  lost = null;
  // What was in flight may still have happened. No names here: this text outlives the library on screen.
  const said = [];
  if (imports.some((item) => item.state === 'checking' || item.state === 'unsure' || item.state === 'sending') && refused !== 'POST') {
    said.push('An import wasn’t confirmed, so it may have been saved.');
  }
  if (doubts.length || starting || ((asking?.pending || choosing || switching) && refused !== 'DELETE' && refused !== 'PUT')) said.push('Your last change wasn’t confirmed, so it may have gone through.');
  if (said.length) said.push('Check your library after you sign in.');
  // Kept for the next time the library opens here. Someone else may read it, so it says only that there was something.
  if (signsIn() && (busyImports() || imports.some((item) => item.state === 'unsure') || doubts.length || starting || asking?.pending || choosing || switching)) {
    sessionStorage.setItem('unfinished', '1');
  }
  session.end();
  session = null;
  for (const src of icons.values()) if (src) URL.revokeObjectURL(src);
  icons.clear();
  apps = [];
  capabilities = null;
  imports = [];
  downloading = null;
  choosing = null;
  doubts = [];
  clearTimeout(fleetTimer);
  fleet = noFleet();
  starting = refused = switching = null;
  drawnFleet = '';
  accounts.reset();
  inventory.close();
  who.clear();
  linked.clear();
  $('fleet').hidden = true;
  wantedId = null;
  history.replaceState(null, '', here());
  clearTimeout(searchTimer);
  clearTimeout(toastTimer);
  closeConfirm();
  buildDetail(null);
  for (const id of ['apps', 'fleet', 'shelf-doubts', 'imports-list', 'toast', 'count', 'nomatch-query']) $(id).replaceChildren();
  $('search').value = '';
  $('drop').hidden = true;
  for (const id of ['shelf-error', 'shelf-notice']) showText($(id), '');
  $('library').hidden = true;
  $('signedout').hidden = false;
  document.title = 'Sign in · Sidelight';
  showText($('signedout-notice'), said.join(' '));
  $('signedout-title').focus();
}

$('signin').addEventListener('click', () => { if (signsIn()) location.assign('/api/v1/auth/login'); else location.reload(); });
$('copy-cmd').addEventListener('click', () => copy($('token-cmd').textContent, 'Command copied', $('token-cmd')));

/* Library */

/** The copy a row stands for: the newest one made for the chosen device, or the newest of all when there is none. */
const opens = (group) => group.apps.find((app) => app.platform === device()?.platform) ?? group.apps[0];
const platformsOf = (group) => group.newest.map((app) => PLATFORMS[app.platform]).filter(Boolean);

/** What tells a copy from the newest one for its platform, or '' when that is the one. */
function olderVersion(app, group) {
  const newest = group.newest.find((other) => other.platform === app.platform) ?? group.apps[0];
  return newest.id === app.id ? '' : plain(app.version && app.version !== newest.version ? app.version : versionOf(app));
}

/** Says which copy is the default, unless every platform's newest one is. */
function defaultBadge(group) {
  const chosen = group.apps.filter((app) => app.isDefault);
  if (!chosen.length || !isAdmin()) return null;
  const word = chosen.some(defaultDoubt) ? 'Default?' : 'Default';
  if (group.newest.every((app) => app.isDefault) && chosen.length === group.newest.length) return el('span', { class: 'badge' }, word);
  const which = chosen.map((app) => [group.newest.length > 1 && (PLATFORMS[app.platform] ?? (olderVersion(app, group) ? '' : plain(versionOf(app)))), olderVersion(app, group)].filter(Boolean).join(' ')).filter(Boolean);
  return el('span', { class: 'badge' }, which.length ? `${word}: ${which.join(', ')}` : word);
}

const badge = (app) => el('span', { class: 'badge' }, defaultDoubt(app) ? 'Default?' : 'Default');

/** One row for each app, whatever number of copies the library has. */
function row(group) {
  const app = opens(group);
  const differ = new Set(group.newest.map(versionOf)).size > 1;
  const versions = !differ ? [versionOf(group.newest[0])]
    : group.newest.map((copy) => [PLATFORMS[copy.platform], new Set(group.newest.map((other) => other.version)).size > 1 ? copy.version || versionOf(copy) : versionOf(copy)].filter(Boolean).join(' '));
  return el('li', {},
    el('button', { class: 'row', type: 'button', 'data-id': app.id, 'data-app': group.key, 'aria-current': group.apps.some((copy) => copy.id === shownId) && 'true', on: { click: () => openApp(app.id) } },
      tile(app, group),
      el('span', { class: 'who' },
        el('span', { class: 'titled' }, el('bdi', { class: 'name' }, app.name), defaultBadge(group), installedBadge(group.apps, group)),
        el('bdi', { class: 'bundle' }, [platformsOf(group).join(' and '), group.bundleIds.length > 1 ? group.base : app.bundleId].filter(Boolean).join(' · '))),
      el('span', { class: 'ver' }, el('span', { class: 'sr' }, 'Version '), ...versions.map((text) => el('bdi', {}, text))),
      el('span', { class: 'size' }, size(app.sizeBytes)),
      el('span', { class: 'added' }, el('span', { class: 'sr' }, 'Added '), when(app.uploadedAt)),
      icon('chev')));
}

function renderList() {
  const query = $('search').value.trim().toLocaleLowerCase();
  const groups = groupApps(apps);
  const found = query
    ? groups.filter((group) => group.apps.some((app) => app.name.toLocaleLowerCase().includes(query) || app.bundleId.toLocaleLowerCase().includes(query)))
    : groups;
  const focused = document.activeElement?.closest?.('#apps [data-app]')?.dataset.app;
  $('apps').replaceChildren(...found.map(row));
  if (focused) $('apps').querySelector(`[data-app="${CSS.escape(focused)}"]`)?.focus({ preventScroll: true });

  $('loading').hidden = true;
  $('empty-limit').textContent = isAdmin() && Number.isFinite(capabilities.uploadLimitBytes)
    ? `Up to ${size(capabilities.uploadLimitBytes)} per file.` : '';
  const none = apps.length === 0;
  $('count').textContent = none ? '' : query ? `${found.length} of ${groups.length}` : String(groups.length);
  $('apps').hidden = $('columns').hidden = found.length === 0;
  $('empty').hidden = !none;
  $('find').hidden = none;
  $('import').hidden = none || !isAdmin();
  $('nomatch').hidden = none || found.length > 0;
  $('nomatch-query').textContent = `“${$('search').value.trim()}”`;
  renderFleet(); // it names copies from the list
}

/** The row of the app this copy belongs to. */
const rowFor = (id) => {
  const app = appById(id);
  return app ? $('apps').querySelector(`[data-app="${CSS.escape(groupOf(app).key)}"]`) : null;
};

let searchTimer;
$('search').addEventListener('input', () => {
  renderList();
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => {
    const shown = $('apps').children.length;
    if (session && $('search').value.trim()) toastQuietly(shown === 1 ? '1 app found' : `${shown} apps found`);
  }, 700);
});

/** Spoken, not shown: the list itself already shows the result. */
function toastQuietly(text) {
  clearTimeout(toastTimer);
  $('toast').replaceChildren(el('span', { class: 'sr' }, text));
  toastTimer = setTimeout(() => { $('toast').textContent = ''; }, 3000);
}

function clearSearch() {
  $('search').value = '';
  renderList();
}
$('search-clear').addEventListener('click', () => { clearSearch(); $('search').focus(); });

/** Fetches the catalogue and shows it. False if the sign-in stopped working meanwhile, 'old' if a newer answer was
    already on screen. A settled one is a background check: it waits for no one, and leaves the page alone if nothing
    changed. */
async function refreshCatalog(current, settled = false) {
  let can, list, before, turn;
  do {
    before = edits;
    turn = ++asked;
    [can, list] = await Promise.all([current.capabilities(), current.apps(settled)]);
    if (current !== session) return false;
  } while (before !== edits);
  if (turn < answered) return 'old';
  answered = turn;
  const was = JSON.stringify([capabilities, apps]);
  capabilities = can;
  apps = list;
  sortApps();
  const cleared = takeCleared();
  if (settled && !cleared.length && was === JSON.stringify([capabilities, apps])) return true;
  renderList();
  if (shownId && !appById(shownId)) {
    renderRoute();
  } else if (shownId) {
    fillVersions();
    fillDefault();
    fillDevice();
  }
  renderDoubts();
  for (const doubt of cleared) announce(doubt);
  return true;
}

async function reload() {
  const current = session;
  const button = $('reload');
  if (!current || button.getAttribute('aria-disabled') === 'true') return;
  button.setAttribute('aria-disabled', 'true');
  showText($('shelf-error'), '');
  const first = !capabilities;
  if (first) {
    $('loading').textContent = 'Loading your library…';
    $('loading').hidden = false;
  }
  try {
    if (!me) {
      const said = await current.me();
      if (current !== session) return;
      me = said;
      showWho();
      linked.ask();
      if (sessionStorage.getItem('unfinished')) showText($('shelf-notice'), 'Some earlier imports or changes on this page may not have finished. Check the library.');
      sessionStorage.removeItem('unfinished');
    }
    const open = doubts.length > 0;
    if (await refreshCatalog(current) && !first) {
      if (doubts.length) toast('Library reloaded. A change still isn’t confirmed.');
      else if (!open) toast('Library is up to date');
      for (const doubt of doubts) if (doubt.phase !== 'checking') follow(current, doubt);
    }
  } catch (error) {
    if (current !== session || isAbort(error)) return;
    showText($('shelf-error'), `Couldn’t load the library. ${error.message}`);
    if (first) $('loading').textContent = 'Use the reload button above to try again.';
  } finally {
    button.removeAttribute('aria-disabled');
    if (current === session && capabilities) checkFleet(current);
  }
}
$('reload').addEventListener('click', () => reload());

/* An open app is one history entry, so Back works on a phone. Which app it is stays in memory: nothing about the
   library reaches the address bar or the browser's history. */

const here = () => location.pathname;

function openApp(id) {
  if (!appById(id)) { toast('That app isn’t in your library any more'); return; }
  if (!shownId) listScroll = scrollY;
  wantedId = id;
  if (!history.state?.detail) history.pushState({ detail: true }, '', here());
  renderRoute();
}

function closeApp() {
  if (history.state?.detail) { history.back(); return; }
  renderRoute();
}

function renderRoute({ focus = true } = {}) {
  if (!session) return;
  const wanted = history.state?.detail ? wantedId : null;
  const app = wanted && appById(wanted);
  if (history.state?.detail && !app) history.replaceState(null, '', here());
  if (wanted && !app) toast('That app isn’t in your library any more');
  const before = shownId;
  buildDetail(app || null);
  const shown = shownId && rowFor(shownId);
  for (const button of $('apps').querySelectorAll('[data-app]')) {
    if (button === shown) button.setAttribute('aria-current', 'true');
    else button.removeAttribute('aria-current');
  }
  renderDoubts();
  document.title = app ? `${app.name} · Sidelight` : 'Library · Sidelight';
  if (!focus || before === shownId) return;
  if (app) {
    if (getComputedStyle($('shelf')).display === 'none') scrollTo(0, 0);
    $('detail-title').focus({ preventScroll: true });
  } else {
    scrollTo(0, listScroll);
    (rowFor(before) ?? $('library-title')).focus({ preventScroll: true });
  }
}

addEventListener('popstate', () => { if (!asking?.pending) closeConfirm(); accounts.close(); inventory.close(); who.close(); linked.close(); assets.close(); adding.close(); for (const one of setups.values()) one.close(); renderRoute(); });
addEventListener('keydown', (event) => {
  if (event.key !== 'Escape' || event.defaultPrevented || asking || inSheet() || !shownId) return;
  if (event.target === $('search') && $('search').value) return;
  closeApp();
});

/* Details */

function buildDetail(app) {
  const panel = $('detail');
  if (app && app.id === shownId) return;
  shownId = app?.id ?? null;
  wantAuto = null;
  $('panes').classList.toggle('open', Boolean(app));
  panel.hidden = !app;
  if (!app) { panel.replaceChildren(); return; }

  const fact = (term, value, mono) => el('div', {}, el('dt', {}, term), el('dd', { class: mono && 'mono' }, el('bdi', {}, value || 'Not given')));
  const digest = el('bdi', {}, app.id);
  panel.replaceChildren(
    el('div', { class: 'detail-bar' },
      el('button', { class: 'btn quiet back', type: 'button', on: { click: closeApp } }, icon('back'), 'Library'),
      el('button', { class: 'iconbtn shut', type: 'button', 'aria-label': 'Close details', on: { click: closeApp } }, icon('close'))),
    el('div', { class: 'hero' },
      tile(app, groupOf(app)),
      el('div', {},
        el('h2', { id: 'detail-title', tabindex: '-1' }, el('bdi', {}, app.name)),
        el('p', {}, el('bdi', {}, onPlatform(app))))),
    !isAdmin() ? '' : el('div', { class: 'acts' },
      el('button', { id: 'download', class: 'btn primary', type: 'button', on: { click: () => toggleDownload(app) } }),
      el('button', { id: 'delete', class: 'btn danger-quiet', type: 'button', 'aria-describedby': 'delete-why', on: { click: () => askDelete(app) } }, icon('trash'), 'Delete')),
    el('p', { id: 'delete-why', class: 'why', hidden: true }),
    el('div', { id: 'detail-doubts', role: 'status' }),
    el('progress', { id: 'download-bar', max: app.sizeBytes || 1, 'aria-label': 'Download progress', hidden: true }),
    el('p', { id: 'detail-error', class: 'error', role: 'alert', hidden: true }),
    el('section', { id: 'device', class: 'device', 'aria-labelledby': 'device-title' }),
    !isAdmin() ? '' : el('section', { id: 'default', class: 'default', 'aria-labelledby': 'default-title' }),
    el('dl', { class: 'facts' },
      fact('Bundle ID', app.bundleId, true),
      fact('Version', app.version),
      fact('Build', app.build),
      fact('Size', size(app.sizeBytes)),
      fact('Added', when(app.uploadedAt, true)),
      el('div', { class: 'digest' }, el('dt', {}, 'SHA-256'),
        el('dd', { class: 'mono' }, digest,
          el('button', { class: 'iconbtn', type: 'button', 'aria-label': 'Copy SHA-256', on: { click: () => copy(app.id, 'SHA-256 copied', digest) } }, icon('copy'))))),
    el('section', { id: 'versions', class: 'versions', 'aria-labelledby': 'versions-title', hidden: true }));
  fillDefault();
  fillDevice();
  fillVersions();
  panel.scrollTop = 0; // beside the list it scrolls by itself, and would stay where the last copy was left
  showDownload(app, downloading?.id === app.id ? 0 : null);
}

/* Your devices. The server does the work, with every computer off: this page asks, then watches. The server does one
   thing at a time, for all its devices, and only its own list says how one went. The page is about one device at a time. */

function noFleet() { return { known: false, error: '', devices: [], operations: [], installations: [] }; }

const isActive = (op) => op.status === 'queued' || op.status === 'running';
const activeOp = () => fleet.operations.find(isActive);
/** The first one until the owner picks. None while the one they saw is gone, so a button never turns to another device unseen. */
const device = () => (lost === null ? fleet.devices.find(({ id }) => id === picked) ?? fleet.devices[0] : undefined);
/** The server's stand-in IDs, for a worker that is away or not set up yet, say nothing about what is on a device. */
const isStandIn = ({ id }) => id === 'offline' || id === 'setup';
/** The device's ID, '' when there is none, or null when the server can't say which. */
const target = () => { const now = device(); return now ? (isStandIn(now) ? null : now.id) : fleet.known ? '' : null; };
const isOn = (thing, id) => id === null || thing.deviceId === id;
/** True for work done for a device the server no longer has: nothing here can say what is on that one now. */
const isElsewhere = (thing) => fleet.known && !fleet.devices.some(isStandIn) && !fleet.devices.some(({ id }) => id === thing.deviceId);
const several = () => fleet.devices.length > 1;
const lastOp = (bundleId, id = target()) => fleet.operations.find((op) => op.bundleId === bundleId && op.action !== 'export' && isOn(op, id));
const isUnsureUpdate = (op) => op?.status === 'uncertain' && op.action === 'update';
const installationOf = (bundleId, id = target()) => fleet.installations.find((item) => item.bundleId === bundleId && isOn(item, id));
const isInstalled = (app) => fleet.installations.some((item) => item.appId === app.id);
/** Where any of these copies is. With their group, it also says which version that is, unless it's the newest. */
const installedBadge = (copies, group = null) => {
  const all = copies.flatMap((app) => fleet.installations.filter((item) => item.appId === app.id));
  const version = ({ appId }) => (group ? olderVersion(appById(appId), group) : '');
  const item = all.find((other) => isOn(other, target()));
  if (!item) {
    const [other] = all.filter((one) => !isElsewhere(one));
    if (!other) return all.length ? el('span', { class: 'badge' }, 'Paused') : null;
    return el('span', { class: 'badge off' }, `${[version(other), version(other) ? 'on' : 'On', deviceName(other.deviceId)].filter(Boolean).join(' ')}`);
  }
  const words = (word) => [word, version(item)].filter(Boolean).join(' ');
  return isUnsureUpdate(lastOp(item.bundleId)) ? el('span', { class: 'badge' }, words('Installed?')) : el('span', { class: 'badge on' }, words('Installed'));
};
const isPast = (iso) => Date.parse(iso) < Date.now();
const isDate = (iso) => !Number.isNaN(Date.parse(iso));
const plain = (text) => `\u2068${text}\u2069`;
/** Names are unique for each owner only, so an admin's device and one without an owner can share one. */
const deviceName = (id = device()?.id) => {
  const one = fleet.devices.find((other) => other.id === id);
  const twin = one?.unowned && fleet.devices.some((other) => other !== one && other.name === one.name);
  return one ? `${plain(one.name)}${twin ? ' (no owner)' : ''}` : plain('your device');
};
const deviceIcon = (one) => icon(one?.platform === 'tvos' ? 'tv' : 'device');

const DOING = { install: 'Installing', update: 'Updating to', refresh: 'Refreshing', export: 'Signing' };
const DONE = { install: 'Installed', update: 'Updated to', refresh: 'Refreshed', export: 'Signed' };
const doing = (action) => DOING[action] ?? 'Working on';

/** An operation can outlive its copy in the library, so its name may be gone. */
function nameFor({ appId, bundleId }) {
  const app = appById(appId);
  return app ? named(app) : plain(bundleId || 'an app');
}

/* What to do about each code the server gives. One it doesn't list is shown as it is. */
const REACH = 'Turn it on, join a Wi-Fi network and connect Tailscale, then try again.';
const PAIR_AGAIN = 'A saved pairing is never replaced: stop managing its apps here, then use Add device to pair it as a new one.';
const ADVICE = {
  // Setup on the server
  not_configured: 'The server’s device setup isn’t finished. Use Device setup, or follow the server guide.',
  writes_not_allowed: 'The server isn’t allowed to change apps yet. Set SIDELIGHT_ALLOW_DEVICE_WRITES=1 for the server (the api service), then start it again.',
  enrollment_invalid: `The server’s pairing with the device can’t be used. ${PAIR_AGAIN}`,
  device_identity_mismatch: 'A different device answered at that address. Check the device’s Tailscale address in the server’s settings.',
  pairing_refused: `The device refused the server’s pairing. ${PAIR_AGAIN}`,
  target_changed: 'The server’s device, signing team or setup changed after this was asked for. Check them on the server, then try again.',
  worker_unavailable: 'The server wasn’t ready in time. Check that the api service is running, then try again.',
  worker_interrupted: 'The server stopped partway. Check that the api service is running.',
  receipt_invalid: 'The server couldn’t read the result. Check the api service’s log.',
  internal_error: 'Something went wrong on the server. Check the api service’s log, then try again.',
  // Apple
  sign_in_required: 'Apple ended the server’s sign-in. Choose Apple Account at the top of the library and sign in again, then try again.',
  team_unavailable: 'No signed-in Apple Account has the team this app needs. Sign in with the one that does under Apple Account. If SIDELIGHT_TEAM_ID is set on the server, check it too.',
  certificate_consent_required: 'The server needs a new signing certificate. To allow it, set SIDELIGHT_ALLOW_NEW_CERTIFICATE=1 for the server (the api service), start it again, then retry.',
  certificate_limit: 'Your Apple team has no room for another signing certificate. The server never revokes one by itself. Free a place under Apple Account, in the account’s details, then try again.',
  certificate_unconfirmed: 'The connection to Apple was lost while a signing certificate was being made, so check your Apple team’s certificates too.',
  signing_blocked: 'The app couldn’t be signed with this account.',
  apple_refused: 'Apple refused the request. A free Apple ID’s limits on apps can cause this.',
  apple_unavailable: 'Apple’s servers couldn’t be reached. Try again later.',
  // Signing files and choices
  ...ASSET_WORDS,
  device_not_in_profile: 'None of the certificate’s provisioning profiles includes this device. Add the certificate again with one that does.',
  signed_otherwise: 'The copy on the device was signed in a way these profiles can’t update. Use the certificate it was signed with before.',
  replace_confirmation_required: 'Another app is already there with the same identifier. Nothing was changed.',
  share_key_confirmation_required: 'This puts the server’s signing key inside the app again, which needs your approval each time. Use the button on the app’s page to approve it.',
  share_key_unsupported: 'Only SideStore, AltStore and LiveContainer with SideStore can take the signing key. Turn that off in the options.',
  // Taking over an app that the desktop installed. Each is found before anything changes.
  takeover_device: 'This is a different device from the one the app was on, so nothing was changed. In the Sidelight app, choose the device the app is on.',
  takeover_team: 'The app on the device was signed by another Apple team than the server would use, so nothing was changed. Sign the server in to the same Apple Account, then try again in the Sidelight app.',
  takeover_identifier: 'The server would install this app under another identifier than the one on the device, so nothing was changed. Keep managing it in the Sidelight app, or install it from here as a second app.',
  takeover_missing: 'The app isn’t on the device any more, so there was nothing to take over. To put it back, choose Install.',
  platform_mismatch: 'This app is for another kind of device. Apple TV apps only run on an Apple TV, and iPhone and iPad apps don’t.',
  // The app
  ipa_invalid: 'This IPA may be damaged, exceed server limits, or be made for another device. Check the archive and import a compatible copy.',
  ipa_mismatch: 'The file doesn’t match its details in your library. Import it again.',
  addons_unconfirmed: 'The server couldn’t check this version’s add-ons against your saved choices. The installed copy was left alone. Choose a version that lists its add-ons.',
  archive_unavailable: 'The server couldn’t read this IPA from its library. Check the library’s storage, then try again.',
  app_conflict: 'An app already uses this identifier on the device. The server left it alone. To keep both apps, choose a different identifier for the new one. To update a managed app, open it in the library and choose Update.',
  app_missing: 'The app isn’t on the device any more. To put it back, choose Stop managing, then Install.',
  version_mismatch: 'The device has a different version from the one the server has on record, so the server left it alone. If an update from here ended without a clear result, choose Update on the version that’s there. Otherwise choose Stop managing, and keep using whatever installed it.',
  too_large_for_route: 'The app is too big for this connection. The limit is 100 MB through a relay, or when Tailscale is part of the server’s deployment.',
  no_space: 'The device or the server is out of space. Free some, then try again.',
  install_refused: 'The device refused the app. It may need a newer system version, or not allow going back to an older app version.',
  profile_refused: 'The device refused the renewed signature. Trying again signs and installs the app afresh.',
  expiry_unchanged: 'The expiry date hasn’t changed. The server will try again if automatic refresh is on. Otherwise, refresh before it expires.',
  // The connection
  app_in_use: 'The app is in use. Close it to let the server try later, or update it manually.',
  use_unconfirmed: 'The server couldn’t check if this app was open. Close it and update manually, or wait for another check.',
  device_unreachable: `The server couldn’t reach the device. ${REACH}`,
  route_unconfirmed: `The server couldn’t confirm a safe connection to the device. ${REACH}`,
  busy: 'The server was busy with something else. Try again in a moment.',
  time_limit: 'It took too long. Check the device’s connection, then try again.',
  interrupted: 'It was interrupted before anything changed on the device. Try again.',
  invalid_request: 'The server didn’t accept the request. The web page and the server may be different versions.',
  // For these the advice to look at the device says it all.
  install_unconfirmed: '',
  profile_unconfirmed: '',
  verification_failed: 'The server couldn’t confirm what’s on the device afterwards.',
};
/** A scheduled refresh never replaces a copy the server can't prove is its own. One the owner asks for may. */
const RECLAIM = 'The copy on the device isn’t one the server can confirm as its own, so automatic refreshes stopped. '
  + 'If the server should look after the app, choose Refresh, which can replace that copy. Otherwise choose Stop managing, and keep using whatever installed it.';
/** The same, for someone who can't change the server. What isn't here they can deal with themselves. */
const ASK_ADMIN = {
  not_configured: 'The device’s setup isn’t finished. Use Device setup, or ask an admin.',
  writes_not_allowed: 'Changing apps is turned off on the server. Ask an admin to turn it on.',
  target_changed: 'The server’s device, signing team or setup changed after this was asked for. Try again.',
  worker_unavailable: 'The server wasn’t ready in time. Try again. If it keeps happening, tell an admin.',
  worker_interrupted: 'The server stopped partway. If it keeps happening, tell an admin.',
  receipt_invalid: 'The server couldn’t read the result. Ask an admin to check the server’s log.',
  internal_error: 'Something went wrong on the server. Try again. If it keeps happening, tell an admin.',
  sign_in_required: 'Apple ended the server’s sign-in. Ask an admin to sign in to the Apple Account again, then try again.',
  team_unavailable: 'The server has no Apple Account for the team this app needs. Ask an admin to sign in with one.',
  takeover_team: 'The app on the device was signed by another Apple team than the server would use, so nothing was changed. Ask an admin to sign the server in to the same Apple Account.',
  certificate_consent_required: 'The server needs a new signing certificate. Ask an admin to allow it, then try again.',
  certificate_limit: 'The Apple team has no room for another signing certificate. Ask an admin to free a place, then try again.',
  certificate_unconfirmed: 'The connection to Apple was lost while a signing certificate was being made. Ask an admin to check the Apple team’s certificates.',
  asset_missing: 'A signing file chosen for this app is no longer on the server. Ask an admin.',
  device_not_in_profile: 'None of the certificate’s provisioning profiles includes this device. Ask an admin to add one that does.',
  share_key_confirmation_required: 'This app was set up to hold the server’s signing key, which only an admin can approve.',
  ipa_invalid: 'This IPA may be damaged, exceed server limits, or be made for another device. Ask an admin for another copy.',
  ipa_mismatch: 'The file doesn’t match its details in the library. Ask an admin to import it again.',
  archive_unavailable: 'The server couldn’t read this IPA from its library. Ask an admin to check the library’s storage.',
};
const known = (code) => (isAdmin() ? undefined : ASK_ADMIN[code]) ?? ADVICE[code];
const advice = (code, automatic = false) => (automatic && code === 'app_conflict' ? RECLAIM : known(code)) ?? (code ? `The server gave this reason: ${plain(code)}.` : 'The server gave no reason.');

function outcome(op) {
  const what = `${doing(op.action)} ${nameFor(op)}`;
  if (op.action === 'export') return `${what} for ${deviceName(op.deviceId)} ${op.status === 'uncertain' ? 'may not have finished. You can try again.' : 'didn’t finish.'} ${op.code ? advice(op.code) : ''}`.trim();
  if (op.status === 'uncertain') {
    return `${what} may or may not have worked. Look at the app on ${deviceName(op.deviceId)} before you try again. ${op.code ? advice(op.code) : ''}`.trim();
  }
  return `${what} didn’t finish. ${advice(op.code, op.automatic)}`;
}

function startingText({ action, app, deviceId, phase, why }) {
  const what = `${doing(action)} ${named(app)}${several() ? ` ${action === 'export' ? 'for' : 'on'} ${deviceName(deviceId)}` : ''}`;
  if (phase === 'sending') return `${what}: asking the server…`;
  const said = why ? ` The server said: ${why}` : '';
  return phase === 'quiet'
    ? `${what} wasn’t confirmed.${said} It isn’t in the server’s list, so it probably didn’t start.${action === 'export' ? ' You can try again.' : ` Look at the app on ${deviceName(deviceId)} before you try again.`}`
    : `${what} isn’t confirmed yet.${said} It may still start. Checking with the server…`;
}

/* Watching: often while something is happening, now and then otherwise, because the server also refreshes by itself. */

let fleetTimer;
let fleetTurn = 0;
let fleetEdits = 0;       // as with edits: an answer from before a change here is already old
let misses = 0;
let drawnFleet = '';
let accountsRead = false;
const setupRead = new Map(); // what each device said when its setup was last read
let endedBefore = '';
let eagerUntil = 0;       // after a sign-in the worker takes a moment to say it's ready

async function checkFleet(current = session) {
  clearTimeout(fleetTimer);
  if (!current || current !== session) return false;
  const turn = ++fleetTurn;
  const before = fleetEdits;
  let can;
  let next;
  let error = null;
  try {
    [can, next] = await Promise.all([current.capabilities(), current.fleet()]);
    if (!await samePerson(current)) return false; // asked last, so it covers what was just read
  } catch (caught) { error = caught; }
  if (current !== session || turn !== fleetTurn) return false;
  if (before !== fleetEdits) return checkFleet(current);
  if (error) {
    misses += 1;
    fleet = { ...fleet, error: error.message };
  } else {
    misses = 0;
    const watched = new Set(fleet.operations.filter(isActive).map((op) => op.id));
    if (starting?.phase === 'unsure' || starting?.phase === 'quiet') {
      const { action, app, deviceId, known } = starting;
      const found = next.operations.find((op) => !known.has(op.id) && op.bundleId === app.bundleId && op.deviceId === deviceId
        && (starting.phase === 'quiet' || (op.action === action && op.appId === app.id)));
      if (found) {
        watched.add(found.id);
        starting = null;
      } else if ((starting.looks += 1) >= 3) starting.phase = 'quiet';
    }
    capabilities = can;
    const shown = device() ?? (picked && !fleet.known ? { id: picked, name: '' } : null);
    const first = !fleet.devices.length && next.devices.length > 0;
    fleet = { ...next, known: true, error: '' };
    if (shown && !isStandIn(shown) && !next.devices.some((one) => one.id === shown.id || isStandIn(one))) deviceGone(shown);
    const over = next.operations.find((op) => watched.has(op.id) && !isActive(op));
    const ended = JSON.stringify([next.operations.filter((op) => op.code === 'sign_in_required').map((op) => op.id), next.installations.filter((item) => item.attention === 'sign_in_required').map((item) => item.appId)]);
    if (!next.operations.some(isActive) && (!accountsRead || first || ended !== endedBefore)) { // the sign-in may have changed
      endedBefore = ended;
      accounts.load().then((read) => { accountsRead = read; });
      assets.load();
    }
    readSetup();
    if (over) toast(over.status === 'succeeded' ? `${DONE[over.action] ?? 'Finished'} ${nameFor(over)} ${over.action === 'export' ? 'for' : 'on'} ${deviceName(over.deviceId)}` : outcome(over));
  }
  showFleet();
  planFleet();
  return !error;
}

/** Lets go of what the page kept for a device the server no longer has. */
function letGo(id) {
  setups.get(id)?.clear();
  setups.delete(id);
  setupRead.delete(id);
  if (starting?.deviceId === id && starting.phase !== 'sending') starting = null;
  if (refused?.deviceId === id) refused = null;
  wantAuto = null;
  picked = '';
  sessionStorage.removeItem('device');
}

/** Where people sign in, a device that went to someone else looks the same as a removed one. */
const goneText = (name) => `${!signsIn() ? 'This server no longer has' : 'You no longer have'} ${name ? plain(name) : 'the device you chose'}`;

/** Someone removed the device this page is about. What was open for it closes, and the owner picks the next one. */
function deviceGone({ id, name }) {
  letGo(id);
  lost = fleet.devices.length ? name : null;
  options.close();
  inventory.close();
  if (asking?.deviceId === id && !asking.pending) closeConfirm();
  if (removing !== id) toast(goneText(name));
}

let removing = '';        // the device this page is removing
/** The server forgets a device. The request names it by ID, whatever the page shows by the time it is sent. */
function askRemove({ id, name, platform }) {
  const kind = platform === 'tvos' ? 'Apple TV' : 'iPhone or iPad';
  const count = fleet.installations.filter((item) => item.deviceId === id).length;
  confirmThen({
    title: `Remove ${plain(name)}?`,
    deviceId: id,
    body: `This server forgets this ${kind}: its pairing and connection, app records, history and signed files made for it.${count ? ` It stops refreshing and updating ${count === 1 ? 'the app' : `the ${count} apps`} it manages there. ${count === 1 ? 'That app stays' : 'Those apps stay'} on the device until you delete ${count === 1 ? 'it, but stops' : 'them, but stop'} opening when ${count === 1 ? 'its' : 'their'} signing expires.` : ' Nothing changes on the device itself.'}`
      + `\n\n${isAdmin() ? 'Your library, sources, signing files and Apple Account stay' : 'The library stays'}. So does anything you set up in Tailscale. To use the device here again, you have to add it and set it up from the start.`,
    yes: 'Remove device',
    waiting: 'Removing…',
    deletes: true,
    run: async () => {
      const current = session;
      removing = id;
      try {
        await current.removeDevice(id);
      } catch (error) {
        if (current !== session) return null;
        if (!(error.status === 404 && error.code === 'device_not_found')) { // already gone is what was asked for
          fleetEdits += 1;
          const looked = await checkFleet(current);
          if (current !== session) return null;
          if (!(looked && !fleet.devices.some((one) => one.id === id || isStandIn(one)))) {
            throw mayHaveHappened(error) ? new Error(`The server didn’t confirm this${looked ? ', and still lists the device' : ', so the device may already be gone'}. It’s safe to try again.`)
              : error.code === 'busy' ? new Error('The server is busy with a device right now. Wait until it’s done, then try again.')
              : [404, 405].includes(error.status) ? new Error('This server can’t remove devices. It may need an update.') : error;
          }
        }
      } finally { if (removing === id) removing = ''; }
      if (current !== session) return null;
      return () => dropDevice(id, `Removed ${plain(name)}.`);
    },
  });
}

/** Takes a device off the page at once, after removing it here or giving it to someone else. */
function dropDevice(id, said) {
  fleetEdits += 1;
  const was = lost === null ? device()?.id : id; // it may have gone from the list while this waited
  const keep = (thing) => thing.deviceId !== id;
  fleet = { ...fleet, devices: fleet.devices.filter((one) => one.id !== id), operations: fleet.operations.filter(keep), installations: fleet.installations.filter(keep) };
  if (was === id || !was) { letGo(id); lost = null; }
  showFleet();
  readSetup();
  checkFleet();
  toast(`${said}${device() ? ` Now showing ${deviceName()}.` : ''}`);
  // Not on the next device's own Remove button.
  ($('fleet').querySelector('input:checked') ?? $('fleet').querySelector('[data-key=add-device]'))?.focus({ preventScroll: true });
}

/** Each device has a setup of its own, made when the page first needs it. */
const setups = new Map();
function setupOf(id) {
  if (!setups.has(id)) {
    setups.set(id, serverSetup({ $, el, icon, copy, toast, accounts, deviceId: id,
      device: () => fleet.devices.find((one) => one.id === id),
      session: () => session, me: () => me,
      changed }));
  }
  return setups.get(id);
}
const setup = () => (device() && session ? setupOf(device().id) : null);

function readSetup() {
  const now = device();
  for (const [id, one] of setups) { // for a device that is gone
    if (!one.isOpen() && !fleet.devices.some((other) => other.id === id)) { one.clear(); setups.delete(id); setupRead.delete(id); }
  }
  const said = JSON.stringify(now ?? null);
  if (!now || fleet.operations.some(isActive) || setupRead.get(now.id) === said) return;
  setupOf(now.id).load().then((read) => { if (read) setupRead.set(now.id, said); });
}

function pickDevice(id) {
  if (device()?.id === id) return;
  picked = id;
  lost = null;
  sessionStorage.setItem('device', id);
  wantAuto = null;
  showFleet();
  readSetup();
  // The open details follow, to the newest copy made for this kind of device.
  const app = shownId && appById(shownId);
  const fit = app && app.platform !== device().platform && groupOf(app).apps.find((copy) => copy.platform === device().platform);
  if (fit) { wantedId = fit.id; renderRoute({ focus: false }); }
}

function planFleet() {
  clearTimeout(fleetTimer);
  if (document.hidden) return; // looked at again as soon as the page is
  const soon = activeOp() || (starting && starting.phase !== 'quiet') || Date.now() < eagerUntil;
  const seconds = misses ? Math.min(60, 2 ** (misses + 1)) : soon ? 2 : 60;
  fleetTimer = setTimeout(() => checkFleet(), seconds * 1000);
}
document.addEventListener('visibilitychange', () => { if (!document.hidden && capabilities) checkFleet(); });

function showFleet() {
  reminders.update(fleet);
  // Most looks find nothing new. Then nothing is redrawn, so focus, selection and open menus stay put.
  const key = JSON.stringify([fleet, device()?.id, lost, starting && { ...starting, known: 0, looks: 0 }, refused, switching, capabilities, accounts.need(), setup()?.need(), setup()?.enabled(), setup()?.unpaired(), assets.supported(), assets.list('certificate').length, Math.floor(Date.now() / 3.6e6)]);
  if (key === drawnFleet) return;
  drawnFleet = key;
  accounts.showButton();
  setup()?.redraw();
  renderList();
  if (shownId && appById(shownId)) {
    fillDevice();
    fillVersions();
    fillDelete(appById(shownId));
  }
}

/** Replaces what's in a box and puts focus back on the control that had it. */
function redraw(box, ...children) {
  const held = box.contains(document.activeElement) ? document.activeElement.dataset.key : null;
  box.replaceChildren(...children.filter(Boolean));
  if (held) (box.querySelector(`[data-key="${CSS.escape(held)}"]`) ?? box.querySelector('[data-key]'))?.focus({ preventScroll: true });
}

const bar = (label) => el('progress', { 'aria-label': label });

function stateOf(one) {
  if (fleet.error) return ['Unknown', false];
  if (activeOp() && isOn(activeOp(), one && !isStandIn(one) ? one.id : null)) return ['Busy', false];
  return one?.ready ? ['Ready', true] : ['Not ready', false];
}

/** What needs the owner on one device. */
function troublesOn(at) {
  const troubles = [];
  for (const bundleId of new Set([...fleet.installations, ...fleet.operations].map((item) => item.bundleId))) {
    const op = lastOp(bundleId, at);
    const item = installationOf(bundleId, at);
    if (op && isActive(op)) continue;
    const text = op?.status === 'uncertain' || (item && op?.status === 'needs_attention') ? outcome(op)
      : item?.attention ? `${nameFor(item)} needs attention. ${advice(item.attention, true)}`
      : item && isPast(item.expiresAt) ? `${nameFor(item)} has expired, so it won’t open until it’s ${renewable(item.options) ? 'refreshed' : 'installed again with a newer profile'}.` : '';
    if (text) troubles.push({ text, id: (item ?? op).appId });
  }
  return troubles;
}

/** Which device the page is about. Each says how it is, so trouble on another one isn't missed. */
function picker(now) {
  return el('div', { class: 'picker', role: 'radiogroup', 'aria-label': 'Device' }, ...fleet.devices.map((one) => {
    const [words, good] = stateOf(one);
    const wanting = !fleet.error && troublesOn(one.id).length > 0;
    const input = el('input', { type: 'radio', name: 'device', value: one.id, 'data-key': `device-${one.id}`, on: { change: () => pickDevice(one.id) } });
    input.checked = one === now;
    return el('label', {}, input, deviceIcon(one), el('span', {}, el('bdi', {}, one.name), one.unowned ? el('small', {}, 'No owner') : null, el('small', { class: wanting ? 'late' : good ? 'good' : '' }, wanting ? 'Needs attention' : words)));
  }));
}

/** For someone who can't change the server: what only an admin can put right. Apps are signed for the Apple team in use. */
function askAdmin(now) {
  if (isAdmin() || !now || isStandIn(now)) return '';
  return !capabilities.install ? 'Installing apps is turned off on this server. Ask an admin to turn it on.'
    : !now.signingTeam ? 'This server has no Apple Account to sign apps with. Ask an admin to sign in with one.' : '';
}
/** Pairing starts on this page, so while the server doesn't allow that, its own advice leads nowhere. */
function setupOff(now) {
  if (!signsIn() || !now || now.ready || capabilities.webSetup !== false || !setup()?.unpaired()) return '';
  return isAdmin() ? 'This device isn’t paired, and device setup is turned off. To turn it on, start the server with SIDELIGHT_ALLOW_WEB_SETUP=1, or set devices.allowWebSetup to true in the Helm chart.'
    : 'This device isn’t paired, and device setup is turned off on this server. Ask an admin to turn it on.';
}
/** Why the device isn't ready. The server puts that as advice for whoever runs it. */
const notReady = (now) => setupOff(now) || (now?.reason && now.reason === capabilities.reason && askAdmin(now)) || now?.reason || (!capabilities.install && askAdmin(now)) || capabilities.reason;

/** Above the list: is the device all right, what is happening, and what needs the owner. */
function renderFleet() {
  const box = $('fleet');
  const now = device();
  const at = target();
  box.hidden = !now && !fleet.known;
  if (box.hidden) { box.replaceChildren(); return; }
  const active = activeOp();
  const waits = Boolean(active) || Boolean(starting && starting.phase !== 'quiet');
  const [words, good] = stateOf(now);
  const troubles = troublesOn(at);
  const paused = fleet.installations.filter(isElsewhere).length;
  const next = fleet.error ? null : setup()?.need(); // signing in is one of its steps, so one request at a time
  const need = fleet.error || next || !now ? null : accounts.need();
  const ask = fleet.error || next ? '' : askAdmin(now);
  const open = box.querySelector('details')?.open;
  const recent = fleet.operations.filter((op) => !isActive(op) && (isOn(op, at) || isElsewhere(op))).slice(0, 8);
  redraw(box,
    several() || lost !== null ? picker(now) : null,
    several() || lost !== null ? null : now ? el('h2', {}, deviceIcon(now), el('bdi', {}, now.name), el('span', { class: good ? 'badge on' : 'badge' }, words)) : el('h2', {}, deviceIcon(), 'No devices'),
    lost !== null ? el('p', { class: 'doubt' }, `${goneText(lost)}. Choose another device to continue.`) : null,
    !now && lost === null && !fleet.error ? el('p', {}, isAdmin() ? 'Add an iPhone, iPad or Apple TV to install apps on it from here. Your library works without one.' : 'Add your iPhone, iPad or Apple TV to install apps on it from here. If you’ve used one with this server before, ask an admin to give it to you.') : null,
    fleet.error ? el('p', {}, `Couldn’t check on the device. ${fleet.error}`) : null,
    at && now.unowned ? el('div', { class: 'doubt' },
      el('p', {}, 'This device has no owner, so every admin sees it. Once it belongs to someone, only they do.'),
      el('div', { class: 'two' },
        me.user ? el('button', { class: 'btn', type: 'button', 'data-key': 'claim', on: { click: () => who.claim(now) } }, 'Make this mine') : null,
        el('button', { class: 'btn', type: 'button', 'data-key': 'give', 'aria-haspopup': 'dialog', on: { click: () => who.give(now) } }, 'Give to someone'))) : null,
    now && !fleet.error && !active && !now.ready && !next && notReady(now) !== ask ? el('p', {}, notReady(now) || 'The server can’t reach it right now.') : null,
    ask ? el('div', { class: 'doubt' }, el('p', {}, ask)) : null,
    next ? el('div', { class: 'doubt' }, el('p', {}, next.text), el('button', { class: 'btn', type: 'button', 'data-key': 'setup', on: { click: () => setup()?.open() } }, next.label)) : null,
    need ? el('div', { class: 'doubt' }, el('p', {}, need.text), el('button', { class: 'btn', type: 'button', 'data-key': 'signin', on: { click: () => accounts.open(need.account) } }, icon('person'), need.label)) : null,
    active ? el('p', {}, `${doing(active.action)} ${nameFor(active)}${several() ? ` ${active.action === 'export' ? 'for' : 'on'} ${deviceName(active.deviceId)}` : ''}${active.status === 'queued' ? ': waiting to start' : '…'}`) : null,
    active && !fleet.error ? bar('Working') : null,
    starting && !active ? el('p', {}, startingText(starting)) : null,
    paused ? el('p', { class: 'doubt' }, `Automatic refreshes are paused for ${paused === 1 ? 'one app' : `${paused} apps`} on a device this server no longer has.`) : null,
    troubles.length ? el('ul', { class: 'trouble' }, ...troubles.map(({ text, id }) => el('li', {}, appById(id)
      ? el('button', { type: 'button', 'data-key': `trouble-${id}`, on: { click: () => openApp(id) } }, icon('alert'), el('span', {}, text), icon('chev'))
      : el('p', {}, text)))) : null,
    target() ? el('button', { class: 'link see', type: 'button', 'data-key': 'inventory', on: { click: () => inventory.open() } }, 'Apps and profiles on the device', icon('chev')) : null,
    setup()?.enabled() && !next ? el('button', { class: 'link see', type: 'button', 'data-key': 'setup', on: { click: () => setup()?.open() } }, 'Device setup', icon('chev')) : null,
    assets.supported() ? el('button', { class: 'link see', type: 'button', 'data-key': 'assets', on: { click: () => assets.open() } }, 'Signing files', icon('chev')) : null,
    at !== null ? el('button', { class: now || lost !== null ? 'link see' : 'btn primary', type: 'button', 'data-key': 'add-device', on: { click: () => adding.open() } }, 'Add device', now || lost !== null ? icon('chev') : null) : null,
    at && !now.unowned && signsIn() && isAdmin() ? el('button', { class: 'link see', type: 'button', 'data-key': 'give', 'aria-haspopup': 'dialog', on: { click: () => who.give(now) } }, 'Give to someone else', icon('chev')) : null,
    at ? el('button', { class: 'link see bad', type: 'button', 'data-key': 'remove-device', 'aria-haspopup': 'dialog', 'aria-disabled': waits && 'true', on: { click: () => { if (!waits) askRemove(now); } } }, 'Remove device', icon('trash')) : null,
    recent.length ? el('details', { open: open === true }, el('summary', { 'data-key': 'recent' }, 'Recent activity', icon('chev')),
      el('ul', {}, ...recent.map((op) => el('li', {},
        el('span', {}, `${op.status === 'succeeded' ? DONE[op.action] ?? 'Finished' : doing(op.action)} ${nameFor(op)}${op.automatic ? ', automatically' : ''}`,
          op.status === 'succeeded' ? null : op.status === 'uncertain' ? ': not certain' : ': didn’t finish'),
        el('time', { datetime: op.createdAt }, when(op.createdAt)))))) : null);
}

/** In the details: what this copy is on the chosen device, and the one thing to do about it. */
function fillDevice() {
  const app = appById(shownId);
  const now = device();
  const at = target();
  const heading = el('h3', { id: 'device-title' }, deviceIcon(now), now ? `On ${deviceName()}` : 'On your device');
  const box = $('device');
  $('download')?.classList.toggle('primary', !now); // one main action: with a device, that's putting the app on it
  if (!fleet.known) {
    redraw(box, heading, el('p', {}, fleet.error ? `Couldn’t check on the device. ${fleet.error}` : 'Checking…'));
    return;
  }
  const item = installationOf(app.bundleId);
  if (!now) {
    redraw(box, heading, el('p', {}, lost !== null ? 'Choose a device in your library first.' : 'To install this app from here, add a device in your library first.'),
      ...earlier(app, Boolean(activeOp()) || Boolean(starting && starting.phase !== 'quiet')));
    return;
  }

  const here = item?.appId === app.id;
  const active = activeOp();
  const mine = active?.bundleId === app.bundleId && active.action !== 'export' && isOn(active, at) ? active : null;
  const last = lastOp(app.bundleId);
  const asked = starting?.app.bundleId === app.bundleId && starting.action !== 'export' && isOn(starting, at) ? starting : null;
  const doubtful = last?.status === 'uncertain' || asked?.phase === 'quiet';
  const waits = Boolean(active) || Boolean(starting && starting.phase !== 'quiet');
  const chosen = item ? item.options : options.value(app, last, now);
  const lasting = !renewable(chosen); // signed with something Apple won't renew
  // The server found another app under this identifier. Only the same request, with the owner's word, may replace it.
  const taken = !item && last?.action === 'install' && last.status === 'needs_attention' && last.code === 'replace_confirmation_required'
    && (chosen?.identifier ?? '') === (last.options?.identifier ?? '') && (chosen?.certificateId ?? '') === (last.options?.certificateId ?? '');
  const action = !item ? 'install' : here ? 'refresh' : 'update';
  const why = fleet.error ? `Couldn’t check on the device, so this may be out of date. ${fleet.error}`
    : active && !mine ? `The server is busy: ${doing(active.action).toLowerCase()} ${nameFor(active)}${several() ? ` ${active.action === 'export' ? 'for' : 'on'} ${deviceName(active.deviceId)}` : ''}.`
    : active ? ''
    : !here && otherPlatform(app) ? otherPlatform(app)
    : starting && starting !== asked && starting.phase !== 'quiet' ? 'The server hasn’t confirmed your last request yet.'
    : !now?.ready ? notReady(now) || 'The server can’t reach the device right now.'
    : !capabilities[action] ? askAdmin(now) || capabilities.reason || 'The server can’t do this right now.'
    : here && lasting ? 'The server can’t refresh this app, because it isn’t signed with an Apple Account. Before its profile ends, stop managing it and install it with a newer one.' : '';
  const off = waits || Boolean(why);
  const other = item && !here && appById(item.appId);
  const label = taken ? 'Replace the other app' : { install: 'Install', update: 'Update', refresh: 'Refresh' }[action];

  // An uncertain result leaves only what was last confirmed. "Not managed" isn't "not there": the server can't know that.
  const managed = item && (here ? plain(versionOf(app)) : other ? plain(versionOf(other)) : 'another version');
  const status = item ? isUnsureUpdate(last) ? `Last confirmed: ${managed}. The update after that isn’t certain.`
    : here ? 'This version is installed.' : `${other ? managed : 'Another version'} is installed.`
    : mine ? '' : doubtful ? 'It isn’t certain whether this app is installed.' : 'This server isn’t managing this app.';
  const sent = asked ? asked.app : last && (appById(last.appId) ?? null);
  const firstInstall = doubtful && !item && (asked ? asked.action : last.action) === 'install';
  redraw(box, heading,
    status ? el('p', {}, status) : null,
    item && isDate(item.expiresAt) ? el('p', { class: isPast(item.expiresAt) ? 'error' : 'fine' }, isPast(item.expiresAt)
      ? `It expired on ${when(item.expiresAt, true)}, so it won’t open until it’s ${lasting ? 'installed again' : 'refreshed'}.` : `Works until ${when(item.expiresAt, true)}${lasting ? '' : ', then needs a refresh'}.`) : null,
    mine ? el('p', {}, `${doing(mine.action)} ${nameFor(mine)}${mine.status === 'queued' ? ': waiting to start' : '…'}`) : null,
    mine && !fleet.error ? bar(`${doing(mine.action)} ${app.name}`) : null,
    asked ? el('p', { class: asked.phase === 'sending' ? '' : 'doubt' }, startingText(asked)) : null,
    !asked && last && (last.status === 'uncertain' || last.status === 'needs_attention') ? el('p', { class: 'doubt' }, outcome(last)) : null,
    taken ? el('p', { class: 'fine' }, 'To keep both apps, open Install options and give this one a different identifier.') : null,
    firstInstall && sent ? el('p', { class: 'fine' }, `Then choose Install on ${sent.id === app.id ? 'this same copy' : named(sent)}, with the same choices as before, even if the app is there. If the server can prove it’s the copy it sent, it takes over from there without installing again. Otherwise it stops and leaves the app alone.`) : null,
    !asked && item?.attention && last?.status !== 'needs_attention' && last?.status !== 'uncertain' ? el('p', { class: 'doubt' }, advice(item.attention, true)) : null,
    (here || !item) && !lasting ? el('label', { class: 'toggle' }, 'Refresh automatically',
      autoSwitch(app, item, Boolean(fleet.error) || (item ? switching !== null || Boolean(mine) || cannotTurnOn(item) : waits))) : null,
    (here || !item) && lasting ? el('p', { class: 'fine' }, 'The server can’t refresh this app, because it won’t be signed with an Apple Account.') : here || !item ? el('p', { class: 'fine' }, here ? autoText(item) : autoChoice(app) ? 'The server refreshes the app before it expires. Your computers can be off.'
      : 'Off. The server will only install it, so it needs a refresh before it expires.') : null,
    // One installed app, one automatic refresher. Sidelight on a computer works on its own and isn't told about this server.
    !lasting && (item ? here && item.autoRefresh : autoChoice(app)) ? el('p', { class: 'fine' }, ONE_REFRESHER) : null,
    options.control(app, item, last, waits, now),
    el('button', { class: 'btn primary act', type: 'button', 'data-key': 'act', 'aria-disabled': off && 'true', 'aria-describedby': why ? 'device-why' : undefined,
      on: { click: () => { if (!off) request(action, app, { doubtful, other, sent: firstInstall ? sent : null, taken }); } } }, label),
    why ? el('p', { id: 'device-why', class: 'fine' }, why) : null,
    refusedHere(app) ? el('p', { class: 'error', role: 'alert' }, refused.text) : null,
    here ? el('button', { class: 'link', type: 'button', 'data-key': 'forget', 'aria-disabled': waits && 'true', on: { click: () => { if (!waits) askForget(app, item); } } }, 'Stop managing') : null,
    ...earlier(app, waits),
    ...exporting(app, active, waits));
}

/** Why this copy can't go on the chosen device, or ''. The server would only turn it down after signing. */
function otherPlatform(app) {
  const now = device();
  if (!now || isStandIn(now) || !app.platform || app.platform === now.platform) return '';
  const fit = groupOf(app).apps.some((copy) => copy.platform === now.platform);
  return `This copy is for ${app.platform === 'tvos' ? 'Apple TV' : 'iPhone and iPad'}, so it doesn’t fit ${deviceName()}.${fit ? ` Choose a copy for ${PLATFORMS[now.platform]} below, or another device.` : ''}`;
}

const refusedHere = (app) => refused?.id === app.id && refused.deviceId === (device()?.id ?? '');

/** The server turns this down until a refresh here has worked, so the switch doesn't offer it. */
const cannotTurnOn = (item) => !item.autoRefresh && (item.attention !== '' || item.deviceId !== device()?.id);

function autoText(item) {
  if (!item.autoRefresh) {
    return `Off. The server won’t refresh it by itself, so it needs a refresh before it expires.${item.attention ? ' To turn this on, refresh it here first.' : ''}`;
  }
  if (!device()?.ready) return 'On, but paused until the server’s device is ready.';
  if (item.attention) {
    return isDate(item.nextRefreshAt) ? `The last refresh didn’t work. The server tries again on ${when(item.nextRefreshAt, true)}.`
      : 'On, but paused. Once you’ve dealt with the problem, choose Refresh to start it again.';
  }
  return isDate(item.nextRefreshAt) ? `Next refresh: ${when(item.nextRefreshAt, true)}. Your computers can be off.`
    : 'The server refreshes the app before it expires. Your computers can be off.';
}

/** Copies the server put on a device it no longer has. It won't touch them, and can't see them. */
function earlier(app, waits) {
  return fleet.installations.filter((item) => item.bundleId === app.bundleId && isElsewhere(item)).map((item) => {
    const copy = appById(item.appId) ?? { ...app, id: item.appId, version: '', build: '' };
    return el('div', { class: 'doubt' },
      el('p', {}, `The server installed ${item.appId === app.id ? 'this version' : plain(versionOf(copy))} on a device it no longer has. Automatic refreshes for that copy are paused.`),
      isDate(item.expiresAt) ? el('p', {}, `It ${isPast(item.expiresAt) ? 'expired on' : 'works until'} ${when(item.expiresAt, true)}.`) : null,
      el('button', { class: 'link', type: 'button', 'data-key': `forget-${item.deviceId}`, 'aria-disabled': waits && 'true', on: { click: () => { if (!waits) askForget(copy, item); } } }, 'Stop managing that copy'));
  });
}

let exportTimer;
/** A signed IPA to keep or install some other way. It leaves the device alone, so it doesn't matter if that is reachable. */
function exporting(app, active, waits) {
  const now = device();
  if (!target() || !isAdmin()) return [];
  const op = fleet.operations.find((one) => one.action === 'export' && one.appId === app.id && one.deviceId === now.id);
  const asked = starting?.action === 'export' && starting.app.id === app.id && starting.deviceId === now.id ? starting : null;
  const off = waits || Boolean(fleet.error) || !capabilities.export || Boolean(otherPlatform(app)); // signing can register things with Apple, so the server can hold it back
  const taking = op && downloading?.id === op.id;
  // The server offers the file for a short while only. The card is drawn again the moment that ends.
  clearTimeout(exportTimer);
  const signed = !asked && op?.status === 'succeeded';
  const left = signed ? Date.parse(op.exportUntil) - Date.now() : 0;
  const there = left > 0;
  if (there) exportTimer = setTimeout(() => { if (session && shownId) fillDevice(); }, Math.min(left + 50, 3_600_000));
  return [el('div', { class: 'export' },
    el('button', { type: 'button', class: 'edit-options', 'data-key': 'export', 'aria-haspopup': 'dialog', disabled: off, on: { click: () => askExport(app, now, op) } },
      el('span', {}, 'Export signed IPA', el('span', { class: 'fine' }, `A file signed for ${deviceName()}, without installing it`)), icon('chev')),
    !capabilities.export ? el('p', { class: 'fine' }, capabilities.reason || 'The server can’t export apps right now.') : null,
    asked ? el('p', { class: asked.phase === 'sending' ? '' : 'doubt' }, startingText(asked)) : null,
    !asked && op && isActive(op) ? el('p', {}, op.status === 'queued' ? 'Waiting to start' : 'Signing…') : null,
    !asked && op && isActive(op) && !fleet.error ? bar(`Signing ${app.name}`) : null,
    signed ? el('p', { class: 'fine' }, `Signed ${when(op.createdAt, true)}`, options.summary(op.options) ? ` · ${options.summary(op.options)}` : '') : null,
    signed ? el('p', { class: 'fine' }, there ? `Download it by ${new Date(op.exportUntil).toLocaleTimeString([], { timeStyle: 'short' })}. The server keeps a signed file for 15 minutes, then deletes it.`
      : 'The 15 minutes to download it are over. Export it again to get a new file.') : null,
    signed && there && op.options?.shareKey === true ? el('p', { class: 'error' }, 'This file holds the server’s signing key. Keep it private.') : null,
    there || (signed && taking) ? el('button', { class: 'btn', type: 'button', 'data-key': 'signed', on: { click: () => download(app, op) } }, icon(taking ? 'close' : 'import'), taking ? 'Cancel download' : 'Download signed IPA') : null,
    !asked && op && !isActive(op) && op.status !== 'succeeded' ? el('p', { class: 'doubt' }, outcome(op)) : null)];
}

function askExport(app, now, last) {
  options.edit(app, last?.options, now, { title: 'Export signed IPA', submit: 'Sign', exporting: true,
    intro: `, signed for ${deviceName(now.id)}. Nothing is installed, and the library copy stays unchanged.`,
    done(chosen) {
      const send = () => {
        showText($('detail-error'), ''); // it may be about the last file
        start('export', app, now.id, { options: chosen, confirmShareKey: chosen?.shareKey === true ? true : undefined });
      };
      if (chosen?.shareKey === true) confirmThen({ ...SHARING(app), deviceId: now.id, run: async () => send });
      else send();
    } });
}

/** What Install sends: the owner's choice here, or the one they made for an install that didn't finish. */
function autoChoice(app) {
  const last = lastOp(app.bundleId);
  return wantAuto ?? (last?.action === 'install' && last.status !== 'succeeded' ? last.autoRefresh : true);
}

const ONE_REFRESHER = 'Let only one place refresh an app automatically. If the server does, keep Auto Refresh off for this app in Sidelight on your computers.';

function autoSwitch(app, item, off) {
  const input = el('input', { type: 'checkbox', role: 'switch', 'data-key': 'auto', 'aria-disabled': off && 'true', on: { click: (event) => {
    if (off) { event.preventDefault(); return; }
    if (!item) { wantAuto = input.checked; fillDevice(); return; }
    event.preventDefault(); // it moves when the server says so
    changeAuto(app, item.deviceId, !item.autoRefresh);
  } } });
  input.checked = item ? item.autoRefresh : autoChoice(app);
  return input;
}

const SHARING = (app) => ({ title: `Put your signing key inside ${plain(app.name)}?`,
  body: 'The app gets the server’s signing certificate and its private key. Anyone who gets a copy of the app’s file or its data could sign apps as you, until you revoke the certificate. Only do this if you trust the app and use it to sign other apps.',
  yes: 'Share the key', deletes: true });

/** Asks first where the answer matters: when the last try may have worked, when something gets replaced, and when the
    signing key leaves the server. One question covers all that apply, and it is asked again every time. */
function request(action, app, { doubtful, other, sent, taken }) {
  const now = device();
  const first = action === 'install';
  const chosen = first ? options.value(app, lastOp(app.bundleId), now) : undefined;
  const auto = first ? autoChoice(app) && renewable(chosen) : undefined;
  // Every operation that puts the key into an app needs a yes of its own. A refresh usually doesn't, until the server says so.
  const stopped = [lastOp(app.bundleId)?.code, installationOf(app.bundleId)?.attention].includes('share_key_confirmation_required');
  const shares = (first ? chosen : installationOf(app.bundleId)?.options)?.shareKey === true && (action !== 'refresh' || stopped);
  const questions = [
    doubtful && { title: `Have you looked at ${deviceName()}?`,
      body: `The last request may have worked. Check whether ${plain(app.name)} is there and opens before you send another.`
        + (!sent ? '' : sent.id === app.id ? ' If it’s there, this asks the server to confirm it. If it can’t, it stops and leaves the app alone.'
          : ` If it’s there, cancel and choose Install on ${named(sent)} instead, because that’s the copy that was sent.`),
      yes: 'I’ve checked, go ahead' },
    taken && { title: `Replace the app on ${deviceName()}?`,
      body: `An app with the same identifier is already there, and this server didn’t install it. ${plain(app.name)} takes its place and opens with whatever that app saved. It may not be able to read it, or may save over it. Whatever installed the other app may put it back.`,
      yes: 'Replace it', deletes: true },
    !doubtful && action === 'update' && { title: `Change ${plain(app.name)} to ${plain(versionWords(app))}?`,
      body: `This replaces ${other ? plain(versionWords(other)) : 'the installed version'} on ${deviceName()}. If you’re going back to an older version, it may not be able to read data the newer one saved.`,
      yes: 'Update' },
    shares && SHARING(app),
  ].filter(Boolean);
  const send = () => start(action, app, now.id, { ...(first ? { autoRefresh: auto, options: chosen, confirmReplace: taken || undefined } : {}), confirmShareKey: shares || undefined });
  if (!questions.length) { send(); return; }
  const lead = questions[0];
  confirmThen({ title: lead.title, body: [lead.body, ...questions.slice(1).flatMap((next) => [next.title, next.body])].join('\n\n'),
    yes: questions.length > 1 ? 'Go ahead with both' : lead.yes, deletes: questions.some((one) => one.deletes), deviceId: now.id, run: async () => send });
}

/** `more` holds the options of a first install or an export, and what the owner just agreed to. */
async function start(action, app, deviceId, more = {}) {
  if (!fleet.devices.some(({ id }) => id === deviceId) || activeOp() || (starting && starting.phase !== 'quiet')) return;
  const current = session;
  refused = null;
  starting = { action, app, deviceId, known: new Set(fleet.operations.map((op) => op.id)), phase: 'sending', looks: 0, why: '' };
  showFleet();
  try {
    const op = await current.operate({ action, deviceId, appId: app.id, ...more });
    if (current !== session) return;
    fleet = { ...fleet, operations: [op, ...fleet.operations.filter((old) => old.id !== op.id)] };
    starting = null;
  } catch (error) {
    if (current !== session) return;
    if (mayHaveHappened(error) && error.status !== 501) {
      // It may be queued. Asking again now could do it twice, so look for it in the server's list first.
      Object.assign(starting, { phase: 'unsure', why: isUnanswered(error) ? '' : error.message });
    } else {
      starting = null;
      refused = { id: app.id, deviceId, text: ASSET_WORDS[error.code] ?? error.message };
      if (shownId !== app.id || device()?.id !== deviceId) toast(`${doing(action)} ${named(app)} didn’t start. ${error.message}`);
    }
  }
  fleetEdits += 1;
  showFleet();
  checkFleet(current);
}

async function changeAuto(app, deviceId, on) {
  if (switching) return;
  const current = session;
  const same = (old) => old.appId === app.id && old.deviceId === deviceId;
  switching = { appId: app.id, deviceId };
  refused = null;
  showFleet();
  let problem = '';
  try {
    const item = await current.setAutoRefresh(app.id, deviceId, on);
    if (current !== session) return;
    fleet = { ...fleet, installations: fleet.installations.map((old) => (same(old) ? item : old)) };
  } catch (error) {
    if (current !== session) return;
    problem = error.message;
    if (mayHaveHappened(error)) problem = 'The server didn’t confirm the change, so the switch may be out of date. Reload the library to check.';
  }
  fleetEdits += 1;
  const looked = await checkFleet(current);
  if (current !== session) return;
  switching = null;
  if (problem && !(looked && fleet.installations.find(same)?.autoRefresh === on)) refused = { id: app.id, deviceId, text: problem };
  showFleet();
}

function askForget(app, item) {
  const same = (old) => old.appId === app.id && old.deviceId === item.deviceId;
  confirmThen({
    title: `Stop managing ${titleOf(app)}?`,
    body: (isElsewhere(item) ? 'This server forgets the copy it installed on a device it no longer has. Nothing changes on any device.'
      : `The app stays on ${deviceName(item.deviceId)}, but this server won’t refresh or update it any more, and may not be able to manage it again while it’s there.`)
      + `${isDate(item.expiresAt) && !isPast(item.expiresAt) ? ` The installed copy stops opening after ${when(item.expiresAt, true)}.` : ''}`,
    yes: 'Stop managing',
    deviceId: item.deviceId,
    waiting: 'Stopping…',
    deletes: true,
    run: async () => {
      const current = session;
      try {
        await current.forget(app.id, item.deviceId);
      } catch (error) {
        if (current !== session) return null;
        fleetEdits += 1;
        const looked = await checkFleet(current);
        if (current !== session) return null;
        if (error.status !== 404 && !(looked && !fleet.installations.some(same))) {
          throw mayHaveHappened(error) ? new Error('The server didn’t confirm this, so it may still go through. Cancel, then reload the library to check.') : error;
        }
      }
      if (current !== session) return null;
      return () => {
        fleetEdits += 1;
        refused = null; // what was said about managing it no longer applies
        if (starting?.phase === 'quiet' && starting.app.bundleId === app.bundleId) starting = null;
        fleet = { ...fleet, installations: fleet.installations.filter((old) => !same(old)) };
        showFleet();
        checkFleet(current);
        toast(`This server no longer manages ${titleOf(app)}`);
      };
    },
  });
}

/** What the top says can change while it's open: the server may only now know the platform, or have an icon. */
function fillHero(app) {
  const hero = $('detail').querySelector('.hero');
  hero.querySelector('p bdi').textContent = onPlatform(app);
  const [old, now] = [hero.querySelector('.tile'), tile(app, groupOf(app))];
  if (old.dataset.icon !== now.dataset.icon || old.className !== now.className) old.replaceWith(now);
}

function fillVersions() {
  const app = appById(shownId);
  fillHero(app);
  const others = groupOf(app).apps.filter((other) => other.id !== app.id);
  others.sort((a, b) => (b.platform === app.platform) - (a.platform === app.platform)); // this one's platform first
  $('versions').hidden = others.length === 0;
  $('versions').replaceChildren(
    el('h3', { id: 'versions-title' }, 'Other copies of this app'),
    el('ul', {}, ...others.map((other) => el('li', {},
      el('button', { type: 'button', 'data-id': other.id, on: { click: () => openApp(other.id) } },
        el('div', {}, el('bdi', {}, onPlatform(other)), other.isDefault && isAdmin() ? badge(other) : null, installedBadge([other]), el('small', {}, shortId(other))), el('span', {}, `${size(other.sizeBytes)}, added ${when(other.uploadedAt)}`), icon('chev'))))));
}

/* Unconfirmed changes. A default change or a delete can outlast this page's wait for an answer, so the list may show the
   old state while the server is still working. Each one stays on screen until a list shows it done, or until the server
   says nothing is under way and the old state still stands. Only then is trying again suggested. */

const CHECKS = [0, 1, 2, 4, 8, 15, 15, 15, 15]; // seconds before each look: the server gives storage about a minute
const CHECK_FOR = 90_000;

/** The change that leaves this app's default in question, if there is one. */
const defaultDoubt = (app) => doubts.find((doubt) => doubt.kind === 'default' && doubt.app.bundleId === app.bundleId && doubt.phase !== 'quiet');
const deleteDoubt = (app) => doubts.find((doubt) => doubt.kind === 'delete' && doubt.app.id === app.id);
const isChecking = (doubt) => doubt?.phase === 'checking';
const named = (app) => `\u2068${app.name}\u2069 \u2068${versionWords(app)}\u2069`;

function doubtText({ kind, on, app, why, phase }) {
  const what = kind === 'delete' ? `Deleting ${named(app)}` : on ? `Making ${named(app)} the default` : `Clearing ${named(app)} as the default`;
  const said = why ? ` The server said: ${why}` : '';
  if (phase === 'quiet') return `${what} wasn’t confirmed.${said} The server has no change under way and your library is still as it was, so it probably didn’t go through. You can try again.`;
  const late = 'It may still finish, so what you see here could be out of date.';
  return phase === 'checking' ? `${what} isn’t confirmed yet.${said} ${late} Checking with the server…`
    : `${what} wasn’t confirmed.${said} ${late} Reload the library to check again.`;
}

/** Each one shows beside what it affects when that is open, and above the list otherwise. */
function renderDoubts() {
  const shown = shownId && appById(shownId);
  const inDetail = (doubt) => Boolean(shown) && (doubt.kind === 'delete' ? doubt.app.id === shown.id : doubt.app.bundleId === shown.bundleId);
  const note = (doubt) => el('div', { class: 'doubt' }, el('p', {}, doubtText(doubt)),
    doubt.phase === 'quiet' ? el('button', { class: 'link', type: 'button', on: { click: () => dismiss(doubt) } }, 'Dismiss') : null);
  const fill = (box, list) => {
    // Untouched when it says the same, so a check in the background isn't read out again and focus stays put.
    const key = list.map(doubtText).join('\n');
    if (box.childElementCount === list.length && [...box.querySelectorAll('p')].map((p) => p.textContent).join('\n') === key) return;
    box.replaceChildren(...list.map(note));
  };
  fill($('shelf-doubts'), doubts.filter((doubt) => !inDetail(doubt)));
  if (shown) fill($('detail-doubts'), doubts.filter(inDetail));
}

function showDoubts() {
  renderList();
  if (shownId) {
    fillVersions();
    fillDefault();
  }
  renderDoubts();
}

function dismiss(doubt) {
  doubts = doubts.filter((other) => other !== doubt);
  showDoubts();
  $(shownId ? 'detail-title' : 'library-title').focus({ preventScroll: true });
}

function addDoubt(current, doubt) {
  // The newest choice for an app replaces an older one.
  doubts = doubts.filter((other) => other.kind !== doubt.kind || (doubt.kind === 'delete' ? other.app.id !== doubt.app.id : other.app.bundleId !== doubt.app.bundleId));
  doubts.push(doubt);
  toast(''); // an earlier “up to date” would contradict it
  follow(current, doubt);
}

/** Looks again for a while. refreshCatalog settles the doubt itself when a list shows the change. */
async function follow(current, doubt) {
  const live = () => current === session && doubts.includes(doubt);
  const until = Date.now() + CHECK_FOR;
  doubt.phase = 'checking';
  showDoubts();
  let unchanged = 0;
  for (const seconds of CHECKS) {
    if (seconds) await new Promise((resolve) => { setTimeout(resolve, seconds * 1000); });
    if (!live()) return;
    if (Date.now() > until) break;
    let seen = false;
    try { seen = await refreshCatalog(current, true) === true; } catch { /* busy or out of reach: look again */ }
    if (!live()) return;
    unchanged = seen ? unchanged + 1 : 0;
    // Twice, in case the request was still on its way to the server the first time.
    if (unchanged === 2) break;
  }
  doubt.phase = unchanged === 2 ? 'quiet' : 'open';
  showDoubts();
}

/** Takes out the doubts that the list just fetched has answered. */
function takeCleared() {
  const cleared = doubts.filter(({ kind, on, app }) => {
    const now = appById(app.id);
    return !now || (kind === 'default' && now.isDefault === on);
  });
  doubts = doubts.filter((doubt) => !cleared.includes(doubt));
  return cleared;
}

function announce({ kind, on, app }) {
  if (kind === 'delete') afterDelete(app);
  else if (!appById(app.id)) toast(`${named(app)} is no longer in your library`);
  else toast(on ? `${named(app)} is now the default` : `${named(app)} is no longer the default`);
}

/* Default version: which copy other clients download for this bundle ID. Going back to an earlier build is choosing it
   here. Nothing on a device changes. */

function fillDefault(error = '') {
  if (!isAdmin()) return;
  const app = appById(shownId);
  const panel = $('default');
  const hadFocus = panel.contains(document.activeElement);
  const other = apps.find((copy) => copy.bundleId === app.bundleId && copy.isDefault && copy.id !== app.id);
  const doubt = defaultDoubt(app);
  const busy = Boolean(choosing) || isChecking(doubt);
  const mine = choosing?.id === app.id;
  const button = (label, waiting, on) => el('button', { class: 'btn', type: 'button', 'aria-disabled': busy && 'true', on: { click: () => chooseDefault(app, on) } },
    mine ? waiting : label);
  const link = el('code', { tabindex: '0' }, defaultLink(app.bundleId));
  const isolated = (copy) => el('bdi', {}, versionWords(copy));

  panel.replaceChildren(...[
    el('h3', { id: 'default-title' }, icon('default'), 'Default version', app.isDefault ? badge(app) : null),
    doubt ? el('p', {}, 'Before the unconfirmed change:') : null,
    app.isDefault ? el('p', {}, 'Other clients get this copy when they download the app.')
      : other ? el('p', {}, 'Other clients get ', isolated(other), ` (SHA-256 ${shortId(other)}). Set this copy as default to switch them to `, isolated(app), '.')
      : el('p', {}, 'No copy is chosen, so other clients can’t download this app by its bundle ID yet.'),
    el('p', { class: 'fine' }, 'This only chooses a download. It doesn’t install, update or roll back anything on a device.'),
    app.isDefault && app.bundleId ? el('div', { class: 'cmd' }, link,
      el('button', { class: 'iconbtn', type: 'button', 'aria-label': 'Copy download link', on: { click: () => copy(defaultLink(app.bundleId), 'Link copied', link) } }, icon('copy'))) : null,
    app.isDefault && app.bundleId ? el('p', { class: 'fine' }, signsIn() ? 'This link always downloads the default copy, even after you choose another. It works in a browser where an admin is signed in. Other apps need the server’s owner token.'
      : 'This link always downloads the default copy, even after you choose another. It asks for your sign-in, and your token isn’t in it.') : null,
    app.isDefault ? button('Clear default', 'Clearing…', false) : button('Set as default', 'Setting…', true),
    error ? el('p', { class: 'error', role: 'alert' }, error) : null,
  ].filter(Boolean));
  if (hadFocus) panel.querySelector('.btn').focus({ preventScroll: true });

  fillDelete(app);
}

function fillDelete(app) {
  if (!isAdmin()) return;
  const kept = isInstalled(app);
  $('delete').disabled = app.isDefault || kept || isChecking(deleteDoubt(app));
  showText($('delete-why'), app.isDefault ? 'To delete this copy, clear the default or choose another one first.'
    : kept && fleet.installations.some((item) => item.appId === app.id && isElsewhere(item)) ? 'The server keeps this copy for an install on a device it no longer has. To delete it from your library, stop managing that install first.'
    : kept ? `The server needs this copy ${several() ? `for ${fleet.installations.filter((item) => item.appId === app.id).map((item) => deviceName(item.deviceId)).join(', ')}` : 'to refresh the installed app'}. To delete it, update to another version or stop managing the app first.` : '');
}

async function chooseDefault(app, on) {
  if (choosing || isChecking(defaultDoubt(app))) return;
  const current = session;
  choosing = { id: app.id, on };
  fillDefault();
  let problem = '';
  let doubt = null;
  try {
    await current.setDefault(app.id, on);
    if (current !== session) return;
    edits += 1;
    for (const copy of apps) if (copy.bundleId === app.bundleId) copy.isDefault = on && copy.id === app.id;
    doubts = doubts.filter((other) => other.kind !== 'default' || other.app.bundleId !== app.bundleId);
  } catch (error) {
    if (current !== session) return;
    problem = error.message;
    if (mayHaveHappened(error)) {
      doubt = { kind: 'default', on, app, why: isUnanswered(error) ? '' : error.message };
    } else if (error.status === 404 || error.status === 409) {
      // Refused, because something changed elsewhere. Show what is true now.
      let checked = false;
      try { checked = await refreshCatalog(current); } catch { /* the refusal still stands */ }
      if (current !== session) return;
      const now = appById(app.id);
      if (checked && !now) problem = 'This copy is no longer in your library.';
      else if (checked && now.isDefault === on) problem = '';
    }
  }
  choosing = null;
  if (doubt) { addDoubt(current, doubt); return; }
  showDoubts();
  if (problem && shownId === app.id) fillDefault(problem);
  if (!problem) toast(on ? `${named(app)} is now the default` : `${named(app)} is no longer the default`);
  else if (shownId !== app.id) toast(`Couldn’t change the default for ${named(app)}. ${problem}`);
}

/* Download */

function showDownload(app, received) {
  if (shownId !== app.id || !isAdmin()) return;
  const active = received !== null;
  const button = $('download');
  const label = active ? 'Cancel download' : 'Download IPA';
  if (button.textContent !== label) button.replaceChildren(icon(active ? 'close' : 'import'), label);
  $('download-bar').hidden = !active;
  if (active) $('download-bar').value = received;
}

const toggleDownload = (app) => download(app);

/** The library's copy, or with `signed` the file an export left on the server. */
async function download(app, signed = null) {
  const id = signed?.id ?? app.id;
  if (downloading?.id === id) { downloading.controller.abort(); return; }
  if (downloading) { showText($('detail-error'), 'Another download is still running. Wait for it to finish, or cancel it first.'); return; }
  const current = session;
  const job = { id, controller: new AbortController() };
  downloading = job;
  const progress = (received) => { if (signed) { if (shownId === app.id) fillDevice(); } else showDownload(app, received); };
  showText($('detail-error'), '');
  progress(0);
  const handlers = { signal: job.controller.signal, onProgress: (received) => { if (!signed && downloading === job) progress(received); } };
  try {
    const blob = await (signed ? current.downloadExport(signed.id, handlers) : current.download(app, handlers));
    if (current !== session) return;
    const url = URL.createObjectURL(blob);
    const link = el('a', { href: url, download: signed ? fileNameOf(app).replace(/\.ipa$/, '-signed.ipa') : fileNameOf(app), hidden: true });
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
    toast('Download ready');
  } catch (error) {
    if (current !== session || isAbort(error)) return;
    const message = error.status === 404 ? signed ? 'The server no longer has this signed file. Export it again.' : 'This app is no longer on the server. Reload the library.' : error.message;
    if (shownId === app.id) showText($('detail-error'), message);
    else toast(`Couldn’t download ${named(app)}. ${message}`);
  } finally {
    if (downloading === job) {
      downloading = null;
      if (session) progress(null);
    }
  }
}

/* Confirm. While its request is running, a question stays put: closing it would look like cancelling. */

let asking = null; // { run, deletes, pending }

/** With a `deviceId`, the question is dropped if the server loses that device. */
function confirmThen({ title, body, copy: which = '', yes, waiting = '', deletes = false, deviceId = '', run }) {
  if (asking) return;
  asking = { deviceId, run, deletes, waiting, yes, pending: false };
  $('confirm-yes').className = deletes ? 'btn danger' : 'btn primary';
  $('confirm-title').textContent = title;
  $('confirm-body').textContent = body;
  showText($('confirm-copy'), which);
  showText($('confirm-error'), '');
  setPending(asking, false);
  $('confirm').showModal();
  $('confirm-no').focus();
}

function setPending(question, on) {
  question.pending = on;
  $('confirm-yes').textContent = on && question.waiting ? question.waiting : question.yes;
  $('confirm-wait').textContent = on && question.waiting ? 'Waiting for the server. This can’t be cancelled now.' : '';
  for (const id of ['confirm-yes', 'confirm-no']) {
    if (on) $(id).setAttribute('aria-disabled', 'true');
    else $(id).removeAttribute('aria-disabled');
  }
}

function closeConfirm() {
  asking = null;
  if ($('confirm').open) $('confirm').close();
  for (const id of ['confirm-title', 'confirm-body', 'confirm-copy', 'confirm-wait', 'confirm-error', 'confirm-yes']) $(id).textContent = '';
}

$('confirm-no').addEventListener('click', () => { if (!asking?.pending) closeConfirm(); });
$('confirm').addEventListener('cancel', (event) => { if (asking?.pending) event.preventDefault(); });
$('confirm').addEventListener('close', () => {
  if ($('confirm').open) return;
  // Browsers let a second Escape through regardless, so put a running question back.
  if (asking?.pending) $('confirm').showModal();
  else if (asking) closeConfirm();
});
$('confirm-yes').addEventListener('click', async () => {
  const question = asking;
  if (!question || question.pending) return;
  showText($('confirm-error'), '');
  setPending(question, true);
  try {
    const after = await question.run();
    if (asking === question) closeConfirm();
    after?.();
  } catch (error) {
    if (asking !== question) return;
    setPending(question, false);
    showText($('confirm-error'), error.message);
  }
});

/** True once the copy is known to be gone, or the doubt left by an answer that never came. */
async function tryRemove(current, app) {
  try {
    await current.remove(app.id);
  } catch (error) {
    if (error.status === 404) return true; // already gone is what was asked for
    if (error.status === 409 && current === session) {
      refreshCatalog(current).catch(() => {});
      checkFleet(current);
      if (error.code !== 'default_in_use') throw error;
      throw new Error('This copy was chosen as the default, so it can’t be deleted. Cancel, then clear the default or choose another one.');
    }
    if (!mayHaveHappened(error) || current !== session) throw error;
    return { kind: 'delete', app, why: isUnanswered(error) ? '' : error.message };
  }
  return true;
}

function afterDelete(app) {
  edits += 1;
  if (downloading?.id === app.id) downloading.controller.abort();
  apps = apps.filter((other) => other.id !== app.id);
  doubts = doubts.filter((doubt) => doubt.app.id !== app.id);
  imports = imports.filter((item) => item.app?.id !== app.id);
  renderImports();
  renderList();
  if (wantedId === app.id) {
    wantedId = null;
    if (history.state?.detail) history.replaceState(null, '', here());
  }
  renderRoute();
  if (shownId) fillVersions();
  if (document.activeElement === document.body) $(shownId ? 'detail-title' : 'library-title').focus();
  toast(`Deleted ${named(app)}`);
}

function askDelete(app) {
  const others = groupOf(app).apps.length > 1;
  confirmThen({
    // Isolate marks keep a right-to-left name from rearranging the question.
    title: `Delete ${named(app)}?`,
    body: `This permanently removes this IPA from your server.${others ? ' Other copies of the app stay in your library.' : ''}`,
    copy: `${size(app.sizeBytes)}, added ${when(app.uploadedAt)}. SHA-256 starts with ${shortId(app)}.`,
    yes: 'Delete',
    waiting: 'Deleting…',
    deletes: true,
    run: async () => {
      const current = session;
      const result = await tryRemove(current, app);
      if (current !== session) return null;
      if (result === true) return () => afterDelete(app);
      // The question closes: the wait goes on beside the app, where the rest of the page stays usable.
      return () => {
        addDoubt(current, result);
        if (shownId === app.id) $('detail-title').focus({ preventScroll: true });
      };
    },
  });
}

/* Import: one file at a time, in the order chosen */

function refusal(file) {
  if (!/\.t?ipa$/i.test(file.name)) return 'Choose a file that ends in .ipa or .tipa.';
  if (file.size === 0) return 'This file is empty.';
  if (file.size > capabilities.uploadLimitBytes) return `Too large. This server accepts up to ${size(capabilities.uploadLimitBytes)} per file.`;
  return '';
}

/* waiting → sending → checking → done, or failed (the server doesn't have it), or unsure (it might). */

function addFiles(files) {
  if (!capabilities || !isAdmin() || files.length === 0) return;
  imports = imports.filter((item) => item.state !== 'done');
  let refused = 0;
  for (const file of files) {
    const message = refusal(file);
    if (message) refused += 1;
    imports.push({ name: file.name, size: file.size, file: message ? null : file, state: message ? 'failed' : 'waiting', message });
  }
  if (shownId && getComputedStyle($('shelf')).display === 'none') closeApp();
  renderImports();
  if (refused) toastQuietly(refused === 1 ? 'One file can’t be imported' : `${refused} files can’t be imported`);
  pump();
}

async function pump() {
  if (imports.some((item) => item.state === 'sending' || item.state === 'checking')) return;
  const item = imports.find((candidate) => candidate.state === 'waiting');
  if (!item) return;
  const current = session;
  Object.assign(item, { state: 'sending', sent: 0, app: null, controller: new AbortController() });
  renderImports();
  try {
    const app = await current.upload(item.file, {
      signal: item.controller.signal,
      onProgress: (sent) => { item.sent = sent; if (item.state === 'sending') updateImport(item); },
      onSent: () => { if (item.state === 'sending') { item.state = 'checking'; renderImports(); } },
    });
    if (current !== session) return;
    settle(item, 'done', 'Added to your library', app);
    edits += 1;
    apps = [app, ...apps.filter((other) => other.id !== app.id)];
    sortApps();
    renderList();
    if (shownId) fillVersions();
    toastQuietly(`${named(app)} was added to your library`);
  } catch (error) {
    if (current !== session) return;
    if (isUnanswered(error)) {
      leaveUnanswered(current, item, isAbort(error), error.message);
    } else if (error.status === 409) {
      settle(item, 'done', 'Already in your library');
      toastQuietly(`${item.name} is already in your library`);
      refreshCatalog(current).catch(() => {});
    } else {
      settle(item, 'failed', error.status === 413 ? 'Too large for this server.'
        : error.status === 422 ? `Not a usable IPA. ${error.message}` : error.message);
      toastQuietly(`${item.name}: ${item.message}`);
      if (error.status >= 500) refreshCatalog(current).catch(() => {}); // it may have been saved before storage failed
    }
  }
  renderImports();
  pump();
}

/** Ends a request. The file is kept only where sending it again could help. */
function settle(item, state, message, app = null) {
  const again = state === 'unsure' || (state === 'failed' && !/^(Too large|Not a usable)/.test(message));
  Object.assign(item, { state, message, app, controller: null, file: again ? item.file : null });
}

/** No answer came. Once the whole file has gone, only the server knows whether it was saved, so say that and nothing
    more. Sending it again settles it: the server answers 409 if it already has these exact bytes. */
function leaveUnanswered(current, item, cancelled, why) {
  const refresh = () => { if (current === session) refreshCatalog(current).catch(() => {}); };
  if (item.state === 'checking' || item.sent >= item.size) {
    settle(item, 'unsure', 'The server didn’t confirm this one, so it may have been saved. '
      + 'Look for it in your library, or send it again: identical files are never kept twice.');
    toastQuietly(`${item.name} wasn’t confirmed. It may have been saved.`);
    refresh();
    setTimeout(refresh, 4000); // the server can take a moment to finish after the connection has gone
  } else if (cancelled) {
    imports = imports.filter((other) => other !== item);
    refresh();
  } else {
    settle(item, 'failed', why);
    toastQuietly(`${item.name} wasn’t imported. ${why}`);
  }
}

function sendAgain(item) {
  item.state = 'waiting';
  renderImports();
  pump();
}

function dropImport(item) {
  const last = imports.length === 1;
  if (item.controller) {
    item.controller.abort(); // pump() then says what is known
    return;
  }
  imports = imports.filter((other) => other !== item);
  renderImports();
  if (last) $('library-title').focus();
}

const MARKS = { done: 'check', failed: 'alert', unsure: 'alert' };

function renderImports() {
  $('imports').hidden = imports.length === 0;
  $('imports-clear').hidden = !imports.some((item) => item.state === 'done' || item.state === 'failed');
  const focused = document.activeElement?.closest?.('#imports-list li');
  const nodes = imports.map((item) => {
    if (item.node && item.drawn === item.state) return item.node;
    const { state } = item;
    const over = state in MARKS;
    const action = (label, run) => el('button', { class: 'link', type: 'button', 'aria-label': `${label}: ${item.name}`, on: { click: run } }, label);
    const fresh = el('li', { class: state },
      el('span', { class: 'mark' }, icon(MARKS[state] ?? 'import')),
      el('div', { class: 'what' },
        el('bdi', { class: 'file' }, item.name),
        el('span', { class: 'state' }),
        state === 'sending' || state === 'checking'
          ? el('progress', { max: item.size, 'aria-label': `Uploading ${item.name}` }) : null),
      over && item.app ? action('View', () => openApp(item.app.id)) : null,
      over && item.file ? action('Send again', () => sendAgain(item)) : null,
      state === 'checking' ? action('Stop waiting', () => dropImport(item))
        : el('button', { class: 'iconbtn', type: 'button', 'aria-label': `${over ? 'Dismiss' : 'Cancel'} ${item.name}`, on: { click: () => dropImport(item) } }, icon('close')));
    if (focused && focused === item.node) item.refocus = true;
    item.node = fresh;
    item.drawn = state;
    return fresh;
  });
  // Leave the list alone when nothing moved, so a focused button keeps its focus.
  const list = $('imports-list');
  if (nodes.length !== list.children.length || nodes.some((node, index) => node !== list.children[index])) list.replaceChildren(...nodes);
  for (const item of imports) {
    updateImport(item);
    if (item.refocus) { item.node.querySelector('button')?.focus({ preventScroll: true }); item.refocus = false; }
  }
  if (focused && !focused.isConnected && document.activeElement === document.body) $('library-title').focus();
}

function updateImport(item) {
  item.node.querySelector('.state').textContent = item.state === 'waiting' ? 'Waiting'
    : item.state === 'sending' ? `${size(item.sent)} of ${size(item.size)}`
    : item.state === 'checking' ? 'Sent. The server is checking it…'
    : item.message;
  if (item.state === 'sending') item.node.querySelector('progress').value = item.sent;
}

$('imports-clear').addEventListener('click', () => {
  imports = imports.filter((item) => item.state !== 'done' && item.state !== 'failed');
  renderImports();
  $('library-title').focus();
});

for (const id of ['import', 'empty-import']) $(id).addEventListener('click', () => $('file').click());
$('file').addEventListener('change', () => {
  const files = [...$('file').files];
  $('file').value = ''; // so the same file can be chosen again
  addFiles(files);
});

/* Drag and drop, anywhere on the page. A stray drop must never navigate away: that would lose the page. */

const hasFiles = (event) => event.dataTransfer?.types.includes('Files');
let dropTimer;
addEventListener('dragover', (event) => {
  if (!hasFiles(event)) return;
  event.preventDefault();
  const ready = Boolean(capabilities) && isAdmin() && !asking && !inSheet();
  event.dataTransfer.dropEffect = ready ? 'copy' : 'none';
  $('drop').hidden = !ready;
  // dragover keeps firing while files hover, so silence means they left.
  clearTimeout(dropTimer);
  dropTimer = setTimeout(() => { $('drop').hidden = true; }, 400);
});
addEventListener('drop', (event) => {
  if (!hasFiles(event)) return;
  event.preventDefault();
  clearTimeout(dropTimer);
  $('drop').hidden = true;
  if (capabilities && !asking && !inSheet()) addFiles([...event.dataTransfer.files]);
});

addEventListener('beforeunload', (event) => { if (busyImports()) event.preventDefault(); });

/* The server's Apple Accounts, its signing files, and what is on its devices. */

function changed(soon) {
  if (soon) { eagerUntil = Date.now() + 20_000; if (capabilities) checkFleet(); }
  if (fleet.known) showFleet();
}
const lent = { $, el, icon, plain, when, confirmThen, toast, session: () => session, isAdmin, signsIn, changed: (soon = false) => changed(soon) };
const assets = signingFiles(lent);
const accounts = appleAccounts({ ...lent, device, hasCertificate: () => assets.list('certificate').some((file) => !isPast(file.expiresAt)) });
const inventory = deviceInventory({ ...lent, device, deviceName, advice: known });
const linked = linkedComputers({ ...lent, me: () => me });
const who = people({ ...lent, me: () => me, linked: () => linked.list(), importing: busyImports,
  async claimed() {
    const held = document.activeElement?.dataset.key === 'claim';
    fleetEdits += 1;
    await checkFleet();
    const fleetBox = $('fleet');
    if (held && !fleetBox.querySelector('[data-key=claim]')) fleetBox.querySelector('[data-key=give]')?.focus({ preventScroll: true }); // its button has gone
  }, gave: dropDevice,
  // Cleared first, so Back can't bring the library up again.
  leave() { forget(); signedOut('POST'); location.replace('/signin'); } });
$('you-open').addEventListener('click', () => who.you());
$('linked-open').addEventListener('click', () => linked.list());
const adding = addDevice({ ...lent, async added(one) {
  const current = session;
  if (one) { picked = one.id; lost = null; sessionStorage.setItem('device', one.id); wantAuto = null; }
  fleetEdits += 1;
  await checkFleet(current);
  if (!one || current !== session) return;
  toast(`Added ${plain(one.name)}`);
  if (device()?.id === one.id && await setupOf(one.id).load() && setupOf(one.id).enabled() && !inSheet()) setupOf(one.id).open();
} });
const inSheet = () => accounts.isOpen() || inventory.isOpen() || Boolean(document.querySelector('dialog[open]'));

/** The desktop app asks through the address. Kept aside, so the address can be cleaned and a sign-in may come between. */
function takeHandoff() {
  if (!isHandoff(location.hash)) return;
  if (!keep(location.hash)) toast('The Sidelight app’s request couldn’t be read. Start again in the app.');
  history.replaceState(null, '', here());
}
addEventListener('hashchange', () => { takeHandoff(); linked.ask(); });
takeHandoff();
history.replaceState(null, '', here()); // a reload starts at the library, not at an entry this page can't restore
document.title = 'Library · Sidelight';
session = new Session((from, method) => { if (from === session) signedOut(method); }, (from) => { if (from === session) startAgain(); });
const sources = appSources({ $, el, icon, when, session, refresh: async () => { await refreshCatalog(session); if (session) checkFleet(); }, openApp, toast, signsIn,
  devices: () => fleet.devices.filter((one) => !isStandIn(one)) });
const options = installOptions({ el, icon, assets, isAdmin, changed: fillDevice });
const reminders = expiryReminders({ $, el, icon, when, appById, isElsewhere, recheck: () => checkFleet(),
  whereIs: (item) => (several() ? ` on ${deviceName(item.deviceId)}` : ''),
  openItem: (item) => { if (several()) pickDevice(item.deviceId); openApp(item.appId); } });
reload();
