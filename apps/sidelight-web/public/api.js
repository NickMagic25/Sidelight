// Everything that talks to the Sidelight API. The browser holds the sign-in (HTTP Basic, or a session cookie when the
// server uses an identity provider) and adds it to same-origin requests itself, so this page never sees it.

// Absolute, because browsers refuse relative requests from a page opened as https://name:password@host/.
const BASE = `${location.origin}/api/v1`;
const REPLY_TIMEOUT = 20_000;
const UPLOAD_TIMEOUT = 930_000;
const INVENTORY_TIMEOUT = 195_000; // the worker may have to reach the device first
const APP_ID = /^[0-9a-f]{64}$/;

/** status 0 means no usable reply arrived: offline, timed out or cut off. */
export class ApiError extends Error {
  constructor(status, code, message) {
    super(message);
    this.name = 'ApiError';
    this.status = status;
    this.code = code;
  }
}

export const isAbort = (error) => error?.name === 'AbortError';
/** True when a request ended without the API's own answer, so what it asked for may still have happened. */
export const isUnanswered = (error) => isAbort(error) || [0, 502, 504].includes(error?.status);
/** True when a change may have been saved, or may yet be: no answer, or storage trouble on the server's side. */
export const mayHaveHappened = (error) => isUnanswered(error) || error?.status >= 500;
const aborted = () => new DOMException('Cancelled', 'AbortError');
const unreachable = () => new ApiError(0, 'unreachable',
  'Couldn’t reach the server. Check your connection and that Sidelight is running.');
const unexpected = () => new ApiError(0, 'unexpected_reply',
  'The server sent a reply this page doesn’t understand. The web and API versions may not match.');

function errorFrom(status, text) {
  let detail;
  try { detail = JSON.parse(text).error; } catch { /* a proxy's own error page */ }
  const said = typeof detail?.message === 'string' ? detail.message.slice(0, 300) : '';
  const code = typeof detail?.code === 'string' ? detail.code : '';
  if (!said && status >= 502 && status <= 504) {
    return new ApiError(status, code, 'The Sidelight API isn’t responding. Check that its container is running.');
  }
  return new ApiError(status, code, said || `The server couldn’t do that (error ${status}).`);
}

/** The folders of an app's add-ons, all of them or undefined: part of a list would pass for the whole. */
function readAddons(value) {
  return Array.isArray(value) && value.every((folder) => typeof folder === 'string' && folder && folder.length <= 255) ? value : undefined;
}

function readApp(value) {
  if (!value || !APP_ID.test(value.id)) throw unexpected();
  const text = (field) => (typeof field === 'string' ? field : '');
  return {
    id: value.id,
    name: text(value.name).trim() || text(value.bundleId) || 'Unnamed app',
    bundleId: text(value.bundleId),
    version: text(value.version),
    build: text(value.build),
    platform: ['ios', 'tvos'].includes(value.platform) ? value.platform : '', // '' when the server doesn't say
    hasIcon: value.hasIcon === true,
    sizeBytes: Number.isFinite(value.sizeBytes) ? value.sizeBytes : 0,
    uploadedAt: text(value.uploadedAt),
    isDefault: value.isDefault === true,
    addons: readAddons(value.addons),
  };
}

const words = (value) => (typeof value === 'string' ? value.trim().slice(0, 300) : '');
const STATES = ['queued', 'running', 'succeeded', 'needs_attention', 'uncertain'];

function readOperation(value) {
  if (!value || typeof value.id !== 'string' || !value.id || !APP_ID.test(value.appId)) throw unexpected();
  return {
    id: value.id,
    options: value.options,
    action: words(value.action),
    deviceId: words(value.deviceId),
    appId: value.appId,
    bundleId: words(value.bundleId),
    // An outcome this page doesn't know is one it can't vouch for.
    status: STATES.includes(value.status) ? value.status : 'uncertain',
    code: words(value.code),
    createdAt: words(value.createdAt),
    exportUntil: words(value.exportUntil),
    automatic: value.automatic === true,
    autoRefresh: value.autoRefresh !== false,
  };
}

function readInstallation(value) {
  if (!value || !APP_ID.test(value.appId)) throw unexpected();
  return {
    appId: value.appId,
    bundleId: words(value.bundleId),
    deviceId: words(value.deviceId),
    options: value.options,
    expiresAt: words(value.expiresAt),
    autoRefresh: value.autoRefresh === true,
    nextRefreshAt: words(value.nextRefreshAt),
    attention: words(value.attention),
  };
}

function readDevice(value) {
  if (!value || typeof value.id !== 'string' || !value.id) throw unexpected();
  return { id: value.id, name: words(value.name) || 'Your device', platform: value.platform === 'tvos' ? 'tvos' : 'ios',
    ready: value.ready === true, reason: words(value.reason), signingTeam: words(value.signingTeam),
    unowned: value.unowned === true }; // only admins see these, and only where people sign in
}

const readUser = (value) => ({ id: identified(value.id), name: words(value.name), email: words(value.email) });
const readRole = (value) => { if (value !== 'admin' && value !== 'user') throw unexpected(); return value; };

const ASSETS = ['certificate', 'tweak', 'entitlements', 'icon'];
function readAsset(value) {
  if (!value || typeof value.id !== 'string' || !value.id || !ASSETS.includes(value.kind)) throw unexpected();
  return { id: value.id, name: words(value.name) || 'Unnamed file', kind: value.kind, teamId: words(value.teamId), expiresAt: words(value.expiresAt) };
}

const list = (value, read) => {
  if (!Array.isArray(value)) throw unexpected();
  return value.map((item) => { if (!item || typeof item !== 'object') throw unexpected(); return read(item); });
};
const identified = (value) => { if (typeof value !== 'string' || !value) throw unexpected(); return value; };

/** What each account request answers when it works. Every one can also end in an error, and a sign-in in a challenge. */
const ACCOUNT_REPLIES = {
  teams: (value) => ({ teams: list(value.teams, (team) => ({ id: identified(team.id), name: words(team.name), selected: team.selected === true })) }),
  certificates: (value) => ({ certificates: list(value.certificates, (item) => ({ id: words(item.id),
    name: words(item.name), machine: words(item.machine), expiresAt: words(item.expiresAt), server: item.server === true })) }),
  appIds: (value) => ({ appIds: list(value.appIds, (item) => ({ name: words(item.name), bundleId: words(item.bundleId) })) }),
  inventory: (value) => ({
    model: words(value.model), system: words(value.system),
    developerMode: typeof value.developerMode === 'boolean' ? value.developerMode : null,
    apps: list(value.apps, (item) => ({ name: words(item.name), bundleId: words(item.bundleId), version: words(item.version),
      build: words(item.build), teamId: words(item.teamId), server: item.server === true, expiresAt: words(item.expiresAt) })),
    profiles: list(value.profiles, (item) => ({ name: words(item.name), bundleId: words(item.bundleId), teamId: words(item.teamId),
      expiresAt: words(item.expiresAt), old: item.old === true })),
  }),
  cancel: () => ({}),
  revoke: () => ({}),
};
const readAccounts = (value) => ({ accounts: list(value.accounts, (item) => ({ id: identified(item.id), email: words(item.email) || item.id,
  teamId: words(item.teamId), selected: item.selected === true, expired: item.expired === true })) });

function readAccountReply(value, action) {
  if (value?.status === 'ok') return { status: 'ok', ...(ACCOUNT_REPLIES[action] ?? readAccounts)(value) };
  if (value?.status === 'error') return { status: 'error', code: words(value.code) };
  if (value?.status !== 'challenge') throw unexpected();
  return {
    status: 'challenge',
    challengeId: identified(value.challengeId),
    method: value.method === 'sms' ? 'sms' : 'device',
    code: words(value.code),
    phones: list(value.phones ?? [], (phone) => ({ id: identified(phone.id), ending: /^\d{1,4}$/.test(phone.ending) ? phone.ending : '' })),
  };
}

/** Only Tailscale's own sign-in page may be opened from here, whatever the server sends. */
function tailscaleLink(value) {
  if (typeof value !== 'string' || value.length > 2048 || !value.startsWith('https://login.tailscale.com/')) return '';
  try {
    const url = new URL(value);
    return url.origin === 'https://login.tailscale.com' && !url.username && !url.password ? url.href : '';
  } catch { return ''; }
}

function readSetup(value) {
  if (value?.status === 'error') return { status: 'error', code: words(value.code) };
  if (value?.status !== 'ok') throw unexpected();
  const loginUrl = tailscaleLink(value.loginUrl);
  return {
    status: 'ok',
    enabled: value.enabled === true,
    enrolled: value.enrolled === true,
    // The deployment can bring its own Tailscale. Then there is nothing to sign in to here.
    network: value.network === 'external' ? 'external' : 'embedded',
    linked: value.linked === true || value.network === 'external',
    address: words(value.address),
    deviceWrites: value.deviceWrites === true,
    newCertificate: value.newCertificate === true,
    step: ['receive', 'link', 'probe'].includes(value.step) ? value.step : 'idle',
    setupId: words(value.setupId),
    pairingCode: /^\d{8}$/.test(value.pairingCode) ? value.pairingCode : '',
    loginUrl,
    badLink: Boolean(value.loginUrl) && !loginUrl,
    outcome: ['working', 'succeeded', 'failed', 'cancelled'].includes(value.outcome) ? value.outcome : '',
    code: words(value.code),
  };
}

function readTvSetup(value) {
  if (value?.status === 'ok') return { status: 'ok' };
  if (value?.status === 'error') return { status: 'error', code: words(value.code) };
  if (value?.status === 'code') return { status: 'code', setupId: identified(value.setupId) };
  if (value?.status !== 'choose') throw unexpected();
  const devices = list(value.devices, (one) => ({ id: identified(one.id), name: words(one.name) || 'Unnamed Apple TV' }));
  return devices.length ? { status: 'choose', setupId: identified(value.setupId), devices } : { status: 'error', code: 'no_devices' };
}

/** One signed-in visit. After end(), everything in flight is cancelled. */
export class Session {
  #life = new AbortController();
  #headers = [['X-Sidelight-Client', 'web']]; // on every request: the API expects them from this page
  #onUnauthorized;
  #onPersonChanged;

  constructor(onUnauthorized, onPersonChanged) {
    this.#onUnauthorized = onUnauthorized;
    this.#onPersonChanged = onPersonChanged;
  }

  end() {
    this.#life.abort();
  }

  #fail(status, text, method) {
    const error = errorFrom(status, text);
    if (status === 401) this.#onUnauthorized(this, method);
    if (error.code === 'person_changed') this.#onPersonChanged(this);
    return error;
  }

  /** A controller that also stops when the session or the caller does. Release it once the request settles, or the
      session would keep the request, and the file it sent, alive for as long as the page is open. */
  #linked(signal) {
    const controller = new AbortController();
    const stop = () => controller.abort();
    const sources = [this.#life.signal, signal].filter(Boolean);
    for (const source of sources) {
      if (source.aborted) stop();
      else source.addEventListener('abort', stop);
    }
    return { controller, release: () => sources.forEach((source) => source.removeEventListener('abort', stop)) };
  }

  async #fetch(path, method, controller, body, keepalive = false) {
    let reply;
    try {
      reply = await fetch(BASE + path, {
        method,
        // The browser writes a form's own content type, with its boundary.
        headers: !body || body instanceof FormData ? this.#headers : [...this.#headers, ['Content-Type', body instanceof Blob ? 'application/octet-stream' : 'application/json']],
        body: body instanceof Blob || body instanceof FormData ? body : body && JSON.stringify(body),
        credentials: 'same-origin',
        cache: 'no-store',
        redirect: 'error',
        signal: controller.signal,
        keepalive,
      });
    } catch (error) {
      throw isAbort(error) ? error : unreachable();
    }
    if (!reply.ok) throw this.#fail(reply.status, await reply.text().catch(() => ''), method);
    return reply;
  }

  async #ask(path, method = 'GET', body = undefined, { signal, timeout = REPLY_TIMEOUT, keepalive } = {}) {
    const { controller, release } = this.#linked(signal);
    let late = false;
    const timer = setTimeout(() => { late = true; controller.abort(); }, timeout);
    try {
      const reply = await this.#fetch(path, method, controller, body, keepalive);
      if (reply.status === 204) return null;
      const text = await reply.text();
      try { return JSON.parse(text); } catch { throw unexpected(); }
    } catch (error) {
      if (late) throw unreachable();
      if (error instanceof ApiError || isAbort(error)) throw error;
      throw unreachable();
    } finally {
      clearTimeout(timer);
      release();
    }
  }

  /** Who is signed in, and how: with the owner token, or as a person from an identity provider. The first person it names
      is who this visit is for. Every later request says so, and the server refuses it if the browser's cookie is by then
      someone else's, from another tab. */
  async me() {
    let value;
    try { value = await this.#ask('/me'); } catch (error) {
      // An API from before people could sign in knows only the owner.
      if (error.status === 404 || error.status === 405) return { mode: 'token', role: 'admin', user: null };
      throw error;
    }
    if (value?.mode !== 'token' && value?.mode !== 'oidc') throw unexpected();
    const said = { mode: value.mode, role: readRole(value.role), user: value.user ? readUser(value.user) : null };
    if (said.user && this.#headers.length === 1) this.#headers.push(['X-Sidelight-User', said.user.id]);
    return said;
  }

  async logout() {
    await this.#ask('/auth/logout', 'POST');
  }

  /** A short-lived stand-in for the owner token, for the desktop app. The server can't show it again: never store it. */
  async desktopToken() {
    const value = await this.#ask('/auth/desktop-token', 'POST');
    if (!APP_ID.test(value?.token) || Number.isNaN(Date.parse(value.expiresAt))) throw unexpected();
    return { token: value.token, expiresAt: value.expiresAt };
  }

  /** The computers whose desktop app this person linked. */
  async links() {
    const value = await this.#ask('/links');
    return list(value?.links, (item) => ({ id: identified(item.id), name: words(item.name) || 'Unnamed computer',
      createdAt: words(item.createdAt), expiresAt: words(item.expiresAt), lastUsedAt: words(item.lastUsedAt) }));
  }

  async removeLink(id) {
    await this.#ask(`/links/${encodeURIComponent(id)}`, 'DELETE');
  }

  /** The one-time code that the desktop app exchanges, with a proof only it has. */
  async approveLink(request) {
    const value = await this.#ask('/auth/link/approve', 'POST', request);
    if (!APP_ID.test(value?.code)) throw unexpected();
    return value.code;
  }

  async users() {
    const value = await this.#ask('/users');
    return list(value?.users, (item) => ({ ...readUser(item), role: readRole(item.role), lastSignInAt: words(item.lastSignInAt),
      deviceCount: Number.isInteger(item.deviceCount) ? item.deviceCount : 0, signedIn: item.signedIn === true }));
  }

  async endSessions(userId) {
    await this.#ask(`/users/${encodeURIComponent(userId)}/sessions`, 'DELETE');
  }

  /** Signs someone out everywhere, then removes their devices and what is known about them. Safe to repeat. */
  async removeUser(userId) {
    await this.#ask(`/users/${encodeURIComponent(userId)}`, 'DELETE');
  }

  /** Gives a device to someone who has signed in before. Only they see it from then on. */
  async setOwner(deviceId, userId) {
    await this.#ask(`/devices/${encodeURIComponent(deviceId)}/owner`, 'PUT', { userId });
  }

  async capabilities() {
    const value = await this.#ask('/capabilities');
    if (!value || typeof value !== 'object') throw unexpected();
    return {
      uploadLimitBytes: value.uploadLimitBytes > 0 ? value.uploadLimitBytes : Infinity,
      install: value.install === true,
      refresh: value.refresh === true,
      update: value.update === true,
      export: value.export === true,
      webSetup: typeof value.webSetup === 'boolean' ? value.webSetup : undefined, // an older server doesn't say
      reason: typeof value.reason === 'string' ? value.reason : '',
    };
  }

  /** With settled, the server answers 503 while a default change or a delete is still under way, so a list that does
      arrive isn't from before one. */
  async apps(settled = false) {
    const value = await this.#ask(settled ? '/apps?settled=1' : '/apps');
    if (!Array.isArray(value?.apps)) throw unexpected();
    return value.apps.map(readApp);
  }

  /** The app's own icon, as a picture to keep in memory: the server asks for nothing to be stored. */
  async icon(id) {
    const { controller, release } = this.#linked();
    try { return await (await this.#fetch(`/apps/${id}/icon`, 'GET', controller)).blob(); } finally { release(); }
  }

  async remove(id) {
    await this.#ask(`/apps/${id}`, 'DELETE');
  }

  /** Picks the copy other clients get when they ask for this bundle ID, or stops offering one. */
  async setDefault(id, on) {
    await this.#ask(`/apps/${id}/default`, on ? 'PUT' : 'DELETE');
  }

  /** What the server knows about its devices: each one, what it put there, and what it did lately (newest first). */
  async fleet() {
    const [devices, work] = await Promise.all([this.#ask('/devices'), this.#ask('/operations').catch((error) => {
      // An API from before device work has no such list.
      if (error.status === 404 || error.status === 405) return { operations: [], installations: [] };
      throw error;
    })]);
    if (![devices?.devices, work?.operations, work?.installations].every(Array.isArray)) throw unexpected();
    return {
      devices: devices.devices.map(readDevice),
      operations: work.operations.map(readOperation),
      installations: work.installations.map(readInstallation),
    };
  }

  async sources(body) {
    const timeout = ['import', 'check'].includes(body?.action) ? 930_000 : 45_000;
    return this.#ask('/sources', body ? 'POST' : 'GET', body, { timeout });
  }

  /** Asks the server to install, update, refresh or export. It answers once the work is queued, not once it's done. */
  async operate(request) {
    return readOperation(await this.#ask('/operations', 'POST', request));
  }

  async addDevice(name, platform) {
    return readDevice(await this.#ask('/devices', 'POST', { name, platform }));
  }

  /** The server forgets the device and all it kept for it. Nothing changes on the device. IDs aren't used again, so asking twice is safe. */
  async removeDevice(id) {
    await this.#ask(`/devices/${encodeURIComponent(id)}`, 'DELETE', undefined, { timeout: 60_000 });
  }

  /** The file holds the keys to the TV. It goes straight into one request. */
  async pairTv(deviceId, file) {
    await this.#ask(`/devices/${encodeURIComponent(deviceId)}/tv-pairing`, 'POST', file, { timeout: 60_000 });
  }

  /** One step of pairing a TV over the server's network. Never store what is sent: it can hold the TV's code. */
  async tvSetup(deviceId, request, options) {
    return readTvSetup(await this.#ask(`/devices/${encodeURIComponent(deviceId)}/tv-setup`, 'POST', request, { timeout: 60_000, ...options }));
  }

  async assets() {
    const value = await this.#ask('/assets');
    // A kind this page doesn't know is left out. The rest still works.
    return list(value?.assets, (item) => item).filter((item) => ASSETS.includes(item.kind)).map(readAsset);
  }

  async addAsset(form, signal) {
    return readAsset(await this.#ask('/assets', 'POST', form, { signal, timeout: UPLOAD_TIMEOUT }));
  }

  async removeAsset(id) {
    await this.#ask(`/assets/${encodeURIComponent(id)}`, 'DELETE');
  }

  async setAutoRefresh(appId, deviceId, autoRefresh) {
    return readInstallation(await this.#ask(`/installations/${appId}?deviceId=${encodeURIComponent(deviceId)}`, 'PUT', { autoRefresh }));
  }

  /** Stops looking after an installed app. The app stays on the device. */
  async forget(appId, deviceId) {
    await this.#ask(`/installations/${appId}?deviceId=${encodeURIComponent(deviceId)}`, 'DELETE');
  }

  /** Everything about the server's Apple Accounts goes through one address, in the body and never in the URL. The reply is
      { status: 'ok' | 'challenge' | 'error', … }. Nothing sent here is kept or put in an error. */
  async account(request, options) {
    return readAccountReply(await this.#ask('/accounts', 'POST', request, options), request.action);
  }

  /** Pairing, Tailscale and the connection check for one device. The reply can hold a one-time code or a sign-in link: never store it. */
  async setup(request, options) {
    return readSetup(await this.#ask('/setup', 'POST', request, options));
  }

  /** The sideloaded apps and the profiles on the device, as they are now. */
  async inventory(deviceId, signal) {
    return this.account({ action: 'inventory', deviceId }, { signal, timeout: INVENTORY_TIMEOUT });
  }

  /** XMLHttpRequest, because fetch can't report how much of an upload has been sent. onSent means the whole file has
      left the browser: from then on the server may save it, whatever happens to the reply. */
  upload(file, { signal, onProgress, onSent }) {
    const { controller, release } = this.#linked(signal);
    return new Promise((resolve, reject) => {
      if (controller.signal.aborted) { reject(aborted()); return; }
      const xhr = new XMLHttpRequest();
      xhr.open('POST', `${BASE}/apps`);
      for (const header of this.#headers) xhr.setRequestHeader(...header);
      xhr.setRequestHeader('Content-Type', 'application/octet-stream');
      xhr.upload.onprogress = (event) => { if (event.lengthComputable) onProgress(event.loaded); };
      xhr.upload.onload = () => onSent();
      xhr.onload = () => {
        if (xhr.status !== 201) { reject(this.#fail(xhr.status, xhr.responseText, 'POST')); return; }
        try { resolve(readApp(JSON.parse(xhr.responseText))); } catch { reject(unexpected()); }
      };
      xhr.onerror = () => reject(new ApiError(0, 'interrupted',
        'The upload was interrupted. Check your connection and that the file is still there.'));
      xhr.onabort = () => reject(aborted());
      controller.signal.addEventListener('abort', () => xhr.abort(), { once: true });
      xhr.send(file);
    }).finally(release);
  }

  /** Read here and handed over as a Blob, so a lost sign-in or a cut-off file is an error and not a broken IPA. */
  async download(app, options) {
    return this.#save(`/apps/${app.id}/ipa`, app.sizeBytes, options);
  }

  /** The signed IPA an export left on the server. Only its reply says how long it is. */
  async downloadExport(id, options) {
    return this.#save(`/operations/${encodeURIComponent(id)}/ipa`, null, options);
  }

  async #save(path, bytes, { signal, onProgress }) {
    const { controller, release } = this.#linked(signal);
    const chunks = [];
    let received = 0;
    let expected = bytes;
    try {
      const reply = await this.#fetch(path, 'GET', controller);
      expected ??= Number(reply.headers.get('Content-Length')) || null;
      const reader = reply.body.getReader();
      for (;;) {
        const { done, value } = await reader.read();
        if (done) break;
        chunks.push(value);
        received += value.byteLength;
        onProgress(received, expected);
      }
    } catch (error) {
      if (error instanceof ApiError || isAbort(error)) throw error;
      throw new ApiError(0, 'interrupted', 'The download was interrupted. Try again.');
    } finally {
      release();
    }
    if (expected === null ? !received : received !== expected) {
      throw new ApiError(0, 'incomplete', 'The download didn’t have the size the server gave, so it wasn’t saved. Try again.');
    }
    return new Blob(chunks, { type: 'application/octet-stream' });
  }
}

/** The address that always serves an app's default version. It needs a sign-in and holds no secret. */
export const defaultLink = (bundleId) => `${BASE}/bundles/${encodeURIComponent(bundleId)}/ipa`;
