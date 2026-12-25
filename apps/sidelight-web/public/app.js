import { Session, defaultLink, isAbort, isUnanswered, mayHaveHappened } from './api.js';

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

/** Enough of the SHA-256 to tell apart two copies that share a name, version and size. */
const shortId = (app) => app.id.slice(0, 12);

function initialOf(name) {
  const letter = name.match(/[\p{L}\p{N}]\p{M}*/u);
  return letter ? letter[0].toLocaleUpperCase() : '•';
}

/** Stable per bundle ID, so every version of an app wears the same tile. */
function tile(app) {
  let hash = 0;
  for (const char of app.bundleId) hash = (hash * 31 + char.codePointAt(0)) >>> 0;
  return el('span', { class: `tile t${hash % 5}`, 'aria-hidden': 'true' }, initialOf(app.name));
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
let apps = [];
let capabilities = null;
let shownId = null;       // the app the detail panel was built for
let wantedId = null;      // the app history's detail entry stands for
let imports = [];         // { name, size, file, state, … }; file is let go as soon as it can't be needed again
let downloading = null;   // { id, controller }
let choosing = null;      // { id, on } while the server is changing a default
let doubts = [];          // { kind, on, app, why, phase }: changes the server never confirmed (see Unconfirmed changes)
let listScroll = 0;
let edits = 0;            // changes made here, so a reload can tell its answer is already old
let asked = 0;            // catalogue requests sent, and the newest one shown: an older answer never replaces a newer one
let answered = 0;

const appById = (id) => apps.find((app) => app.id === id);
const sortApps = () => apps.sort((a, b) => (Date.parse(b.uploadedAt) || 0) - (Date.parse(a.uploadedAt) || 0));
const busyImports = () => imports.some((item) => item.state === 'sending' || item.state === 'checking' || item.state === 'waiting');

/* Signing in is the browser's job. This page starts signed in, and can only notice when that stops working. */

function signedOut(refused) {
  // What was in flight may still have happened. No names here: this text outlives the library on screen.
  const said = [];
  if (imports.some((item) => item.state === 'checking' || item.state === 'unsure' || item.state === 'sending') && refused !== 'POST') {
    said.push('An import wasn’t confirmed, so it may have been saved.');
  }
  if (doubts.length || ((asking?.pending || choosing) && refused !== 'DELETE' && refused !== 'PUT')) said.push('Your last change wasn’t confirmed, so it may have gone through.');
  if (said.length) said.push('Check your library after you sign in.');
  session.end();
  session = null;
  apps = [];
  capabilities = null;
  imports = [];
  downloading = null;
  choosing = null;
  doubts = [];
  wantedId = null;
  history.replaceState(null, '', here());
  clearTimeout(searchTimer);
  clearTimeout(toastTimer);
  closeConfirm();
  buildDetail(null);
  for (const id of ['apps', 'shelf-doubts', 'imports-list', 'toast', 'count', 'nomatch-query']) $(id).replaceChildren();
  $('search').value = '';
  $('drop').hidden = true;
  showText($('shelf-error'), '');
  $('library').hidden = true;
  $('signedout').hidden = false;
  document.title = 'Sign in · Sidelight';
  showText($('signedout-notice'), said.join(' '));
  $('signedout-title').focus();
}

$('signin').addEventListener('click', () => location.reload());
$('copy-cmd').addEventListener('click', () => copy($('token-cmd').textContent, 'Command copied', $('token-cmd')));

/* Library */

const hasTwin = (app) => apps.some((other) => other.id !== app.id && other.name === app.name
  && other.bundleId === app.bundleId && versionOf(other) === versionOf(app));

const badge = (app) => el('span', { class: 'badge' }, defaultDoubt(app) ? 'Default?' : 'Default');

function row(app) {
  return el('li', {},
    el('button', { class: 'row', type: 'button', 'data-id': app.id, 'aria-current': app.id === shownId && 'true', on: { click: () => openApp(app.id) } },
      tile(app),
      el('span', { class: 'who' },
        el('span', { class: 'titled' }, el('bdi', { class: 'name' }, app.name), app.isDefault ? badge(app) : null),
        el('bdi', { class: 'bundle' }, hasTwin(app) ? `${shortId(app)} · ${app.bundleId}` : app.bundleId)),
      el('span', { class: 'ver' }, el('span', { class: 'sr' }, 'Version '), el('bdi', {}, versionOf(app))),
      el('span', { class: 'size' }, size(app.sizeBytes)),
      el('span', { class: 'added' }, el('span', { class: 'sr' }, 'Added '), when(app.uploadedAt)),
      icon('chev')));
}

function renderList() {
  const query = $('search').value.trim().toLocaleLowerCase();
  const found = query
    ? apps.filter((app) => app.name.toLocaleLowerCase().includes(query) || app.bundleId.toLocaleLowerCase().includes(query))
    : apps;
  const focused = document.activeElement?.closest?.('#apps [data-id]')?.dataset.id;
  $('apps').replaceChildren(...found.map(row));
  if (focused) rowFor(focused)?.focus({ preventScroll: true });

  $('loading').hidden = true;
  $('empty-limit').textContent = Number.isFinite(capabilities.uploadLimitBytes)
    ? `Up to ${size(capabilities.uploadLimitBytes)} per file.` : '';
  const none = apps.length === 0;
  $('count').textContent = none ? '' : query ? `${found.length} of ${apps.length}` : String(apps.length);
  $('apps').hidden = $('columns').hidden = found.length === 0;
  $('empty').hidden = !none;
  $('find').hidden = $('import').hidden = none;
  $('nomatch').hidden = none || found.length > 0;
  $('nomatch-query').textContent = `“${$('search').value.trim()}”`;
}

const rowFor = (id) => $('apps').querySelector(`[data-id="${CSS.escape(id)}"]`);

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
  for (const button of $('apps').querySelectorAll('[data-id]')) {
    if (button.dataset.id === shownId) button.setAttribute('aria-current', 'true');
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

addEventListener('popstate', () => { if (!asking?.pending) closeConfirm(); renderRoute(); });
addEventListener('keydown', (event) => {
  if (event.key !== 'Escape' || event.defaultPrevented || asking || !shownId) return;
  if (event.target === $('search') && $('search').value) return;
  closeApp();
});

/* Details */

function buildDetail(app) {
  const panel = $('detail');
  if (app && app.id === shownId) return;
  shownId = app?.id ?? null;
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
      tile(app),
      el('div', {},
        el('h2', { id: 'detail-title', tabindex: '-1' }, el('bdi', {}, app.name)),
        el('p', {}, el('bdi', {}, versionOf(app))))),
    el('div', { class: 'acts' },
      el('button', { id: 'download', class: 'btn primary', type: 'button', on: { click: () => toggleDownload(app) } }),
      el('button', { id: 'delete', class: 'btn danger-quiet', type: 'button', 'aria-describedby': 'delete-why', on: { click: () => askDelete(app) } }, icon('trash'), 'Delete')),
    el('p', { id: 'delete-why', class: 'why', hidden: true }),
    el('div', { id: 'detail-doubts', role: 'status' }),
    el('progress', { id: 'download-bar', max: app.sizeBytes || 1, 'aria-label': 'Download progress', hidden: true }),
    el('p', { id: 'detail-error', class: 'error', role: 'alert', hidden: true }),
    el('section', { id: 'default', class: 'default', 'aria-labelledby': 'default-title' }),
    el('section', { class: 'device', 'aria-labelledby': 'device-title' },
      el('h3', { id: 'device-title' }, icon('device'), 'On your devices'),
      el('p', { id: 'device-reason' }),
      el('div', { id: 'device-acts', class: 'device-acts' })),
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
  showDownload(app, downloading?.id === app.id ? 0 : null);
}

function fillDevice() {
  // This client has no way to choose a device, so its actions stay off even if a newer API offers them.
  const offered = capabilities.install || capabilities.refresh || capabilities.update;
  $('device-reason').textContent = offered
    ? 'Your server offers device actions, but this web page can’t start them yet.'
    : capabilities.reason || 'This server can’t reach devices yet.';
  $('device-acts').replaceChildren(...['Install', 'Refresh', 'Update'].map((label) =>
    el('button', { class: 'btn', type: 'button', disabled: true, 'aria-describedby': 'device-reason' }, label)));
}

function fillVersions() {
  const app = appById(shownId);
  const others = apps.filter((other) => other.bundleId === app.bundleId && other.id !== app.id);
  $('versions').hidden = others.length === 0;
  $('versions').replaceChildren(
    el('h3', { id: 'versions-title' }, 'Other copies of this app'),
    el('ul', {}, ...others.map((other) => el('li', {},
      el('button', { type: 'button', on: { click: () => openApp(other.id) } },
        el('div', {}, el('bdi', {}, versionOf(other)), other.isDefault ? badge(other) : null, el('small', {}, shortId(other))), el('span', {}, `${size(other.sizeBytes)}, added ${when(other.uploadedAt)}`), icon('chev'))))));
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
const named = (app) => `\u2068${app.name}\u2069 \u2068${versionOf(app)}\u2069`;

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
  const isolated = (copy) => el('bdi', {}, versionOf(copy));

  panel.replaceChildren(...[
    el('h3', { id: 'default-title' }, icon('default'), 'Default version', app.isDefault ? badge(app) : null),
    doubt ? el('p', {}, 'Before the unconfirmed change:') : null,
    app.isDefault ? el('p', {}, 'Other clients get this copy when they download the app.')
      : other ? el('p', {}, 'Other clients get ', isolated(other), ` (SHA-256 ${shortId(other)}). Set this copy as default to switch them to `, isolated(app), '.')
      : el('p', {}, 'No copy is chosen, so other clients can’t download this app by its bundle ID yet.'),
    el('p', { class: 'fine' }, 'This only chooses a download. It doesn’t install, update or roll back anything on a device.'),
    app.isDefault && app.bundleId ? el('div', { class: 'cmd' }, link,
      el('button', { class: 'iconbtn', type: 'button', 'aria-label': 'Copy download link', on: { click: () => copy(defaultLink(app.bundleId), 'Link copied', link) } }, icon('copy'))) : null,
    app.isDefault && app.bundleId ? el('p', { class: 'fine' }, 'This link always downloads the default copy, even after you choose another. It asks for your sign-in, and your token isn’t in it.') : null,
    app.isDefault ? button('Clear default', 'Clearing…', false) : button('Set as default', 'Setting…', true),
    error ? el('p', { class: 'error', role: 'alert' }, error) : null,
  ].filter(Boolean));
  if (hadFocus) panel.querySelector('.btn').focus({ preventScroll: true });

  $('delete').disabled = app.isDefault || isChecking(deleteDoubt(app));
  showText($('delete-why'), app.isDefault ? 'To delete this copy, clear the default or choose another one first.' : '');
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
  if (shownId !== app.id) return;
  const active = received !== null;
  const button = $('download');
  const label = active ? 'Cancel download' : 'Download IPA';
  if (button.textContent !== label) button.replaceChildren(icon(active ? 'close' : 'import'), label);
  $('download-bar').hidden = !active;
  if (active) $('download-bar').value = received;
}

async function toggleDownload(app) {
  if (downloading?.id === app.id) { downloading.controller.abort(); return; }
  if (downloading) { showText($('detail-error'), 'Another download is still running. Wait for it to finish, or cancel it first.'); return; }
  const current = session;
  const job = { id: app.id, controller: new AbortController() };
  downloading = job;
  showText($('detail-error'), '');
  showDownload(app, 0);
  try {
    const blob = await current.download(app, {
      signal: job.controller.signal,
      onProgress: (received) => { if (downloading === job) showDownload(app, received); },
    });
    if (current !== session) return;
    const url = URL.createObjectURL(blob);
    const link = el('a', { href: url, download: fileNameOf(app), hidden: true });
    document.body.append(link);
    link.click();
    link.remove();
    setTimeout(() => URL.revokeObjectURL(url), 60_000);
    toast('Download ready');
  } catch (error) {
    if (current !== session || isAbort(error)) return;
    const message = error.status === 404 ? 'This app is no longer on the server. Reload the library.' : error.message;
    if (shownId === app.id) showText($('detail-error'), message);
    else toast(`Couldn’t download ${app.name}. ${message}`);
  } finally {
    if (downloading === job) {
      downloading = null;
      if (session) showDownload(app, null);
    }
  }
}

/* Confirm. While its request is running, a question stays put: closing it would look like cancelling. */

let asking = null; // { run, deletes, pending }

function confirmThen({ title, body, copy: which = '', yes, waiting = '', deletes = false, run }) {
  if (asking) return;
  asking = { run, deletes, waiting, yes, pending: false };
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
  const others = apps.some((other) => other.bundleId === app.bundleId && other.id !== app.id);
  confirmThen({
    // Isolate marks keep a right-to-left name from rearranging the question.
    title: `Delete \u2068${app.name}\u2069 \u2068${versionOf(app)}\u2069?`,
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
  if (!/\.ipa$/i.test(file.name)) return 'Not an IPA. Choose a file that ends in .ipa.';
  if (file.size === 0) return 'This file is empty.';
  if (file.size > capabilities.uploadLimitBytes) return `Too large. This server accepts up to ${size(capabilities.uploadLimitBytes)} per file.`;
  return '';
}

/* waiting → sending → checking → done, or failed (the server doesn't have it), or unsure (it might). */

function addFiles(files) {
  if (!capabilities || files.length === 0) return;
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
    toastQuietly(`${app.name} ${versionOf(app)} was added to your library`);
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
  const ready = Boolean(capabilities) && !asking;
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
  if (capabilities && !asking) addFiles([...event.dataTransfer.files]);
});

addEventListener('beforeunload', (event) => { if (busyImports()) event.preventDefault(); });

history.replaceState(null, '', here()); // a reload starts at the library, not at an entry this page can't restore
document.title = 'Library · Sidelight';
session = new Session((from, method) => { if (from === session) signedOut(method); });
reload();
