// Only the authenticated API contacts a source. Never navigate to, embed or send browser credentials to its URLs.
import { mayHaveHappened, APPLY } from './api.js';
import { PLATFORMS } from './library.js';

const id = (value) => typeof value === 'string' && /^[a-f0-9]{64}$/.test(value);
const text = (value) => typeof value === 'string' ? value.slice(0, 500) : '';
const publicLink = (value) => {
  if (typeof value !== 'string' || value.length > 2048 || !/^https:\/\//i.test(value) || /[?#\\\s]/.test(value)) return false;
  try {
    const url = new URL(value);
    return !url.username && !url.password && !url.port && !url.hostname.startsWith('[') &&
      !/^\d+(?:\.\d+){3}$/.test(url.hostname);
  } catch { return false; }
};
const validSource = (source) => id(source?.id) && publicLink(source.url) && id(source.appId) && text(source.bundleId);
function repository(link) {
  if (!publicLink(link)) return false;
  const { hostname, pathname } = new URL(link);
  return /^(?:www\.)?github\.com$/.test(hostname) && !/\.t?ipa$/i.test(pathname) &&
    /^\/[\w.-]+\/[\w.-]+(?:\/releases(?:\/latest)?)?\/?$/.test(pathname);
}
const result = {
  imported: 'Imported into the library.',
  current: 'No newer release at the source.',
  update_waiting: 'Update waiting. The server will install it when it’s free and the device is ready.',
  update_queued: 'Update queued. Check the device’s recent activity for the result.',
  invalid_source: 'Check the source format and link.',
  invalid_link: 'Use a public HTTPS link without a password, query or fragment.',
  source_unavailable: 'The server couldn’t reach the source. Check the link or try again later.',
  source_too_large: 'The source is too large to read.',
  no_apps: 'No suitable apps found. Check the source or GitHub release.',
  asset_changed: 'The release changed. Preview the link again before importing.',
  invalid_ipa: 'This release isn’t a usable IPA.',
  too_large: 'The IPA is too large for this server.',
  bundle_mismatch: 'The downloaded app has a different bundle ID.',
  platform_mismatch: 'The downloaded app is for another kind of device.',
  version_mismatch: 'The downloaded app has a different version.',
  digest_mismatch: 'The download didn’t match the source’s checksum.',
  version_conflict: 'A followed release needs a higher version in the IPA. For a different build with the same version, import it manually.',
  unverified_release: 'The source didn’t provide a usable checksum. Check the library and update manually.',
  update_paused: 'Automatic updates paused. Check the installed version and the library.',
  busy: 'The server is already working. Try again when it finishes.',
  storage_error: 'The server couldn’t save the change. Check the library, and that the server’s storage isn’t full.',
  not_found: 'This source is no longer followed.',
  limit: 'The server can’t follow any more apps. Stop following one or raise the server limit.',
  already_followed: 'You’re already following this app.',
  app_import_limit: 'Imports paused. Removing eligible older versions would not free enough room. Check this app’s default and installed versions or raise its limit.',
  total_import_limit: 'Imports paused at the shared limit. Free space by deleting older automatic imports or raise the shared limit.',
  import_limit_invalid: `Imports paused: the server’s limits for followed apps aren’t valid numbers. Correct them in the server’s .env file, then ${APPLY}.`,
  not_managed: 'Install the followed version on this server’s device first.',
};
const madeFor = (app) => [PLATFORMS[app.platform], text(app.bundleId)].filter(Boolean).join(' · ');
const message = (code) => Object.hasOwn(result, code) ? result[code] : 'The server couldn’t complete this request. Check the source and library.';
const good = (code) => ['imported', 'current', 'update_queued', 'update_waiting'].includes(code);

const count = (value) => Number.isSafeInteger(value) && value >= 0;
const gigabytes = (value) => (value / 1e9).toLocaleString(undefined, { maximumFractionDigits: 2 });
/** What automatic imports use of the owner's limits. Older servers don't report it. */
function usage(retention) {
  const part = (label, scope) => {
    if (![scope?.releases, scope?.bytes].every(count) ||
        ![scope.maxReleases, scope.maxBytes].every(n => n === -1 || count(n))) return '';
    const releases = scope.maxReleases === -1 ? `${scope.releases} releases (unlimited)`
      : `${scope.releases} of ${scope.maxReleases} releases`;
    const used = gigabytes(scope.bytes);
    const size = scope.maxBytes === -1 ? `${used} GB (unlimited)` : `${used} of ${gigabytes(scope.maxBytes)} GB`;
    return `${label}: ${releases}, ${size}`;
  };
  return [part('Automatic imports kept', retention?.app), part('All followed apps', retention?.total)].filter(Boolean).join(' · ');
}

export function appSources({ $, el, icon, when, session, refresh, openApp, toast, devices }) {
  const heading = el('h2', { id: 'sources-title', tabindex: '-1' });
  const close = () => dialog.close();
  const panel = el('div', {});
  const dialog = el('dialog', { class: 'sheet extra', 'aria-labelledby': 'sources-title' },
    el('div', { class: 'account-head' }, heading,
      el('button', { type: 'button', class: 'iconbtn', 'aria-label': 'Close', on: { click: close } }, icon('close'))),
    panel);
  document.body.append(dialog);
  let cleared = false;
  let writing = '';
  let several = false;

  /** The devices this source updates. */
  const updated = (source) => devices().filter(({ id }) => Array.isArray(source.autoUpdateDevices) && source.autoUpdateDevices.includes(id));
  const called = (device) => `\u2068${device.name}\u2069`;
  const button = (label, click, kind = 'link') => el('button', { type: 'button', class: kind, on: { click } }, label);
  const busy = (label) => el('div', { role: 'status' }, el('p', {}, label), el('progress', { 'aria-label': label }));
  const notice = (words, error = false) => el('p', { class: error ? 'error' : 'said', role: error ? 'alert' : 'status' }, words);
  const origin = (url) => el('bdi', { class: 'source-url', dir: 'ltr' }, url);
  const view = (appId) => button('View in library', async (event) => {
    // The scheduler may have just imported this copy while the owner's library was open.
    const link = event.currentTarget;
    link.disabled = true;
    link.textContent = 'Loading…';
    try {
      await refresh();
      if (!link.isConnected || !dialog.open) return;
      close();
      openApp(appId);
    } catch {
      if (link.isConnected && dialog.open) home(notice('Couldn’t load the library. Try again when the server is reachable.', true));
    }
  });
  const problem = (error) => error.status === 404 && error.code === 'not_found'
    ? 'No matching source found. Check that the web client and API are up to date.' : message(error.code);

  function show(title, ...nodes) {
    heading.textContent = title;
    panel.replaceChildren(...nodes.filter(Boolean));
    dialog.scrollTop = 0;
    if (dialog.open) heading.focus({ preventScroll: true });
  }

  function home(note, appId, previousLink = '', includeTests = false) {
    const url = el('input', { type: 'url', placeholder: 'https://', autocomplete: 'off', spellcheck: 'false',
      autocapitalize: 'none', autocorrect: 'off', 'aria-describedby': 'source-help source-error' });
    url.value = previousLink;
    const tests = el('input', { type: 'checkbox', role: 'switch', 'aria-describedby': 'tests-help' });
    tests.checked = includeTests;
    const github = el('div', { hidden: !repository(previousLink) },
      el('label', { class: 'toggle' }, 'Include GitHub pre-releases', tests),
      el('p', { class: 'fine', id: 'tests-help' }, 'Test builds can be unstable. Following a release keeps this choice for future checks.'));
    url.addEventListener('input', () => {
      github.hidden = !repository(url.value.trim());
      tests.checked = false; // consent for one repository never carries over to another
    });
    const error = el('p', { id: 'source-error', class: 'error', role: 'alert', hidden: true });
    const submit = el('button', { type: 'submit', class: 'btn primary wide' }, 'Preview');
    const form = el('form', { novalidate: true },
      el('label', { class: 'field' }, 'Import from a link', url),
      el('p', { class: 'fine', id: 'source-help' },
        'Use a public HTTPS link to an IPA, GitHub repository or AltStore source. Leave out passwords, tokens and query strings.'),
      github, error, submit);
    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      if (submit.disabled) return;
      const link = url.value.trim();
      if (!publicLink(link)) {
        url.setAttribute('aria-invalid', 'true');
        error.textContent = result.invalid_link;
        error.hidden = false;
        url.focus();
        return;
      }
      url.removeAttribute('aria-invalid');
      error.hidden = true;
      const includePrereleases = tests.checked && repository(link);
      url.readOnly = submit.disabled = tests.disabled = true;
      submit.textContent = 'Reading source…';
      try {
        const data = await session.sources({ action: 'preview', url: link, includePrereleases });
        if (!form.isConnected || !dialog.open) return;
        if (!['feed', 'github', 'ipa'].includes(data?.kind) || !Array.isArray(data.choices) ||
          (includePrereleases && data.kind !== 'github') || !data.choices.length || data.choices.length > 10000 ||
          !data.choices.every((choice) => id(choice?.key) && (!choice.prerelease || includePrereleases))) {
          throw new Error();
        }
        choose(link, data, includePrereleases);
      } catch (cause) {
        if (!form.isConnected || !dialog.open) return;
        error.textContent = problem(cause);
        error.hidden = false;
        url.readOnly = submit.disabled = tests.disabled = false;
        submit.textContent = 'Preview';
        url.focus();
      }
    });
    const list = el('div', {});
    show('Sources', note, appId ? view(appId) : null, form,
      el('section', { 'aria-labelledby': 'following-title' },
        el('div', { class: 'imports-head' }, el('h3', { id: 'following-title' }, 'Following'),
          button('Reload', () => load(list))), list));
    load(list);
  }

  async function load(list) {
    // A later reload or a change of page detaches the old indicator, invalidating that response.
    const loading = el('p', { class: 'fine', role: 'status' }, 'Checking followed apps…');
    list.replaceChildren(loading);
    try {
      const data = await session.sources();
      if (!loading.isConnected || !dialog.open) return;
      if (!Array.isArray(data?.sources) || !data.sources.every(validSource)) throw new Error();
      list.replaceChildren(data.sources.length
        ? el('ul', { class: 'following' }, ...data.sources.map(row))
        : el('p', { class: 'fine' }, 'Follow a GitHub release or source app to bring new versions into your library automatically.'));
    } catch (error) {
      if (loading.isConnected && dialog.open) list.replaceChildren(notice(problem(error), true));
    }
  }

  function row(source) {
    const { id, code } = source;
    const on = updated(source);
    const more = devices().length > on.length;
    const summary = usage(source.retention);
    return el('li', {},
      el('h3', {}, el('bdi', {}, text(source.name) || source.bundleId), ' ', el('bdi', {}, text(source.version)),
        source.prerelease ? el('span', { class: 'badge' }, 'Pre-release') : null),
      el('bdi', { class: 'fine' }, madeFor(source)), origin(source.url),
      el('p', { class: 'fine' }, source.checkedAt ? `Checked ${when(source.checkedAt, true)}` : 'Waiting for a check'),
      code ? el('p', { class: good(code) ? 'fine' : 'error' }, message(code)) : null,
      source.kind === 'github' ? el('p', { class: 'fine' },
        source.includePrereleases ? 'Includes pre-releases. To switch to stable releases, stop following and add the link again.' : 'Stable releases only') : null,
      summary ? el('p', { class: 'fine' }, summary) : null,
      el('p', { class: 'fine' }, on.length ? `Updates automatically on ${on.map(called).join(', ')}` : 'Library imports only'),
      el('div', { class: 'account-acts' },
        button('Check now', () => change({ action: 'check', id })), view(source.appId),
        ...on.map((device) => button(`Turn off updates on ${called(device)}`, () => change({ action: 'autoUpdate', id, deviceId: device.id, autoUpdate: false }))),
        more ? button('Set up device updates', () => confirm(source, false)) : null,
        button('Stop following', () => confirm(source, true), 'link bad')));
  }

  function confirm(source, remove) {
    const free = devices().filter((device) => !updated(source).includes(device));
    const which = remove || free.length < 2 ? null : el('fieldset', { class: 'addons' }, el('legend', {}, 'Which device?'), ...free.map((device) =>
      el('label', { class: 'pick' }, el('input', { type: 'radio', name: 'update-device', value: device.id }), el('span', {}, el('bdi', {}, device.name)))));
    const go = () => {
      if (remove) { change({ action: 'remove', id: source.id }); return; }
      const deviceId = which ? which.querySelector('input:checked')?.value : free[0]?.id;
      if (deviceId) change({ action: 'autoUpdate', id: source.id, deviceId, autoUpdate: true });
      else which?.querySelector('input').focus();
    };
    show(remove ? 'Stop following?' : 'Update this app automatically?',
      el('p', {}, el('bdi', { class: 'whose' }, text(source.name)), ' ', el('bdi', {}, text(source.version)), ' · ', el('bdi', {}, madeFor(source))), origin(source.url),
      remove
        ? el('p', {}, 'This stops future checks and device updates from this source. Copies in your library, installed apps and work already queued stay in place.')
        : el('div', {},
          el('p', {}, `First install the followed version on ${free.length === 1 ? called(free[0]) : 'the device'}. The server can then replace that app with newer releases from this source without asking each time.`),
          which,
          source.includePrereleases ? el('p', { class: 'late' }, 'This includes pre-releases. Your device could automatically install a test build.') : null,
          el('p', { class: 'doubt' }, 'Only turn this on for a publisher you trust. A checksum matches the download to the source, but the publisher still controls what the app does.')),
      el('div', { class: 'two' }, button('Cancel', () => home(), 'btn'),
        button(remove ? 'Stop following' : 'Turn on', go, remove ? 'btn danger' : 'btn primary')));
  }

  function choose(url, { kind, choices }, includePrereleases) {
    const single = choices.length === 1;
    const search = el('input', { type: 'search', autocomplete: 'off', spellcheck: 'false', placeholder: 'Name or bundle ID' });
    const picked = new Map(single ? [[choices[0].key, choices[0]]] : []); // survives a search that hides them
    const list = el('div', { class: 'source-list', role: 'group', 'aria-label': 'Apps to import' });
    const count = el('p', { class: 'fine', role: 'status' });
    const follow = el('input', { type: 'checkbox', role: 'switch', 'aria-describedby': 'follow-help' });
    const submit = el('button', { type: 'submit', class: 'btn primary wide' });
    const ready = () => {
      submit.disabled = !picked.size;
      submit.textContent = picked.size > 1 ? `Import ${picked.size} files into library` : 'Import into library';
    };
    const filter = () => {
      const query = search.value.trim().toLocaleLowerCase();
      const found = query ? choices.filter((app) => [app.name, app.bundleId].some((field) =>
        text(field).toLocaleLowerCase().includes(query))) : choices;
      count.textContent = found.length > 100 ? `Showing the first 100 of ${found.length}. Narrow your search to see more.`
        : !found.length ? 'No matching apps.' : '';
      count.hidden = !count.textContent;
      list.replaceChildren(...found.slice(0, 100).map((app) => {
        const { key, name, bundleId, version, prerelease } = app;
        const box = el('input', { type: 'checkbox', name: 'release', value: key });
        box.checked = picked.has(key);
        box.addEventListener('change', () => {
          if (box.checked) picked.set(key, app);
          else picked.delete(key);
          ready();
        });
        return el('label', { class: 'pick' }, box, el('span', {},
          el('bdi', { class: 'whose' }, text(name) || 'IPA file'), ' ', el('bdi', {}, text(version)),
          prerelease ? el('span', { class: 'badge' }, 'Pre-release') : null,
          text(bundleId) ? el('small', {}, el('bdi', {}, madeFor(app))) : null));
      }));
      list.scrollTop = 0;
    };
    search.addEventListener('input', filter);
    filter();
    ready();
    const form = el('form', {},
      choices.length > 5 ? el('label', { class: 'field' }, 'Find an app', search) : null,
      count, list,
      kind === 'ipa' ? null : el('div', {},
        el('label', { class: 'toggle' }, single ? 'Follow this app' : 'Follow what you import', follow),
        el('p', { class: 'fine', id: 'follow-help' },
          `The server checks every six hours. At a limit, it replaces ${single ? 'this' : 'that'} app’s oldest eligible automatic imports. Manual imports, defaults and versions in use stay in your library. Device updates are separate.`)),
      submit, button('Back', () => home(null, null, url, includePrereleases), 'btn quiet wide'));
    form.addEventListener('submit', (event) => {
      event.preventDefault();
      // In the order of the list, not of the ticks.
      const files = choices.filter(({ key }) => picked.has(key));
      const names = files.map(({ name, version }) => [text(name) || 'IPA file', text(version)].filter(Boolean).join(' '));
      const requests = files.map(({ key }) => ({ action: 'import', url, key, follow: kind !== 'ipa' && follow.checked, includePrereleases }));
      if (requests.length > 1) importAll(requests, names);
      else if (requests.length) change(requests[0]);
    });
    show(kind === 'ipa' ? 'Import IPA' : kind === 'github' ? 'Latest GitHub release' : 'Choose an app', origin(url),
      includePrereleases ? el('p', { class: 'late' }, 'Pre-releases included. Following only imports a higher IPA version. Import another build of the same version manually.') : null,
      el('p', { class: 'fine' }, 'Import only from a source you trust. You choose when to install the app.'), form);
  }

  function waiting() {
    show('Sources', busy(writing), el('p', { class: 'fine' }, several
      ? 'You can close this window and keep using the library, but don’t reload or leave the page until every file is imported.'
      : 'You can close this window and keep using the library. Closing it won’t cancel a request already sent.'));
  }

  /** Sends one change. Never retries it: `lost` means that it may still have happened. */
  async function send(request) {
    const { action } = request;
    let words, appId, warning = false, lost = false;
    try {
      const data = await session.sources(request);
      if (action === 'remove') {
        if (data !== null) throw new Error();
        words = 'Stopped following this app.';
      } else if (action === 'import') {
        if (!id(data?.app?.id) || (request.follow && !validSource(data.source))) throw new Error();
        appId = data.app.id;
        words = data.duplicate ? 'This copy is already in your library.' : 'Imported into your library.';
        if (request.follow) words += ' You’re now following this app.';
      } else {
        if (!validSource(data?.source) || data.source.id !== request.id) throw new Error();
        if (action === 'check') {
          words = message(data.source.code);
          warning = !good(data.source.code);
          if (!warning) appId = data.source.appId;
        } else {
          if ((Array.isArray(data.source.autoUpdateDevices) && data.source.autoUpdateDevices.includes(request.deviceId)) !== request.autoUpdate) throw new Error();
          words = request.autoUpdate ? 'Automatic device updates are on.' : 'Automatic device updates are off. Library imports continue.';
        }
      }
    } catch (error) {
      warning = true;
      lost = mayHaveHappened(error) || !error.status || error.code === 'unexpected_reply';
      words = lost && error.code !== 'storage_error' ? 'The server didn’t confirm the change. Check your library and followed apps before trying again.' : problem(error);
      if (request.follow && ['already_followed', 'limit'].includes(error.code)) {
        words += ' Check the library for the imported copy.';
      }
    }
    return { words, appId, warning, lost };
  }

  // A request can outlive the dialog. Keep one in flight and reread the library.
  async function change(request) {
    if (writing || cleared) return;
    const { action } = request;
    writing = { import: 'Importing into the library…', check: 'Checking for releases…',
      autoUpdate: 'Saving device updates…', remove: 'Stopping checks…' }[action];
    waiting();
    let { words, appId, warning } = await send(request);
    if (cleared) return;
    if (action === 'import' || action === 'check') {
      try { await refresh(); }
      catch {
        appId = undefined;
        words += ' Reload the library to check for changes.';
        warning = true;
      }
    }
    writing = '';
    if (cleared) return;
    if (dialog.open) home(notice(words, warning), appId);
    else toast(words);
  }

  /** One file after another. A refused file doesn't stop the rest, but a lost reply does. */
  async function importAll(requests, names) {
    if (writing || cleared) return;
    several = true;
    const lines = [];
    let failed = 0, lost = false;
    for (const [i, request] of requests.entries()) {
      let words = 'Not started.', warning = true;
      if (!lost) {
        writing = `Importing ${i + 1} of ${requests.length} into the library…`;
        if (dialog.open) waiting();
        ({ words, warning, lost } = await send(request));
        if (cleared) return;
      }
      if (warning) failed += 1;
      lines.push(el('p', { class: warning ? 'error' : 'fine' }, el('bdi', { class: 'whose' }, names[i]), `: ${words}`));
    }
    let summary = failed ? `${failed} of ${requests.length} files ${failed === 1 ? 'needs' : 'need'} your attention.` : `All ${requests.length} files are in your library.`;
    try { await refresh(); }
    catch {
      summary += ' Reload the library to check for changes.';
      failed ||= 1;
    }
    writing = '';
    several = false;
    if (cleared) return;
    if (dialog.open) home(el('div', {}, notice(summary, failed > 0), ...lines));
    else toast(failed ? `${summary} Check your library and followed apps.` : summary);
  }

  function open() {
    if (cleared || dialog.open) return;
    dialog.showModal();
    if (writing) waiting();
    else home();
  }
  $('sources-open').addEventListener('click', open);
  dialog.addEventListener('close', () => { if (!dialog.open) panel.replaceChildren(); });
  addEventListener('popstate', close);
  return { clear() {
    cleared = true;
    removeEventListener('popstate', close);
    $('sources-open').removeEventListener('click', open);
    close();
    dialog.remove();
  } };
}
