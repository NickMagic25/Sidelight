// Invoked by test-worker.py --browser with its ephemeral loopback project.
// Linking alone needs only Chrome and Playwright: echo '{"linking":true}' | node tools/test-web.cjs
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs');
const http = require('node:http');
const path = require('node:path');

const operation = page => page.waitForResponse(r =>
  new URL(r.url()).pathname === '/api/v1/operations' && r.request().method() === 'POST');

async function choose(page, name) {
  const label = page.locator('#fleet label').filter({ hasText: name });
  await label.click();
  await label.locator('input[name=device]:checked').waitFor({ state: 'attached' });
  return label.locator('input[name=device]').inputValue();
}

const devices = page => page.evaluate(async () => {
  const reply = await fetch('/api/v1/devices', { cache: 'no-store' });
  if (!reply.ok) throw new Error('Could not read devices');
  return (await reply.json()).devices;
});

async function removeDevice(page, id, name) {
  const before = await devices(page);
  assert(before.some(one => one.id === id && one.name === name));
  const fleet = page.locator('#fleet');
  const remove = fleet.locator('[data-key=remove-device]');
  const confirm = page.locator('#confirm[open]');
  const path = '/api/v1/devices/' + encodeURIComponent(id);
  const writes = [];
  const record = r => {
    const url = new URL(r.url());
    if (r.method() === 'DELETE' || (r.method() === 'POST' && url.pathname === '/api/v1/operations')) {
      writes.push([r.method(), url.pathname + url.search]);
    }
  };
  page.on('request', record);
  try {
    await remove.click();
    await confirm.locator('#confirm-title').filter({ hasText: name }).waitFor();
    await confirm.locator('#confirm-no').click();
    await confirm.waitFor({ state: 'hidden' });
    assert.deepEqual(await devices(page), before);
    assert.deepEqual(writes, []);

    await remove.click();
    await confirm.locator('#confirm-title').filter({ hasText: name }).waitFor();
    const [response] = await Promise.all([
      page.waitForResponse(r => r.request().method() === 'DELETE' && new URL(r.url()).pathname === path),
      confirm.locator('#confirm-yes').click(),
    ]);
    assert.equal(response.status(), 204);
    assert.equal(response.request().postData(), null);
    assert.equal(response.request().headers()['x-sidelight-client'], 'web');
    await confirm.waitFor({ state: 'hidden' });
    const remaining = before.filter(one => one.id !== id);
    assert.deepEqual(await devices(page), remaining);
    if (remaining.length) {
      await fleet.locator('input[name=device][value="' + id + '"]').waitFor({ state: 'detached' });
      assert.equal(await fleet.locator('input[name=device]:checked').inputValue(), remaining[0].id);
    } else {
      await fleet.locator('h2').filter({ hasText: 'No devices' }).waitFor();
      assert.equal(await fleet.locator('input[name=device], [data-key=remove-device]').count(), 0);
    }
    assert.deepEqual(writes, [['DELETE', path]]);
  } finally {
    page.off('request', record);
  }
}

// Simulate an interruption in another tab. The existing setup suggestion
// must give way to the recovery advice without a full page navigation.
async function pendingRemoval(page, id) {
  const fleet = page.locator('#fleet');
  const setup = fleet.locator('[data-key=setup]');
  await setup.waitFor();
  const rows = await devices(page);
  const reason = 'Removal is incomplete. Check the server’s storage, then choose Remove device again.';
  const marked = rows.map(row => row.id === id ? { ...row, ready: false, reason } : row);
  const pending = route => route.fulfill({ json: { devices: marked } });
  const missing = route => route.request().postDataJSON().deviceId === id
    ? route.fulfill({ json: { status: 'error', code: 'device_not_found' } }) : route.continue();
  await page.route('**/api/v1/devices', pending);
  await page.route('**/api/v1/setup', missing);
  try {
    await page.locator('#reload').click();
    await fleet.getByText(reason, { exact: true }).waitFor();
    await setup.waitFor({ state: 'hidden' });
    await fleet.locator('[data-key=remove-device]').waitFor();
  } finally {
    await page.unroute('**/api/v1/devices', pending);
    await page.unroute('**/api/v1/setup', missing);
  }
  await page.locator('#reload').click();
  await setup.waitFor();
}

async function removeLast(page, id) {
  const fleet = page.locator('#fleet');
  const name = 'Lab TV';
  assert.deepEqual((await devices(page)).map(one => one.id), [id]);
  await removeDevice(page, id, name);
  await page.reload();
  await fleet.locator('h2').filter({ hasText: 'No devices' }).waitFor();
  assert.deepEqual(await devices(page), []);
  assert.equal(await fleet.locator('input[name=device], [data-key=remove-device]').count(), 0);
  await page.locator('#apps [data-id]').first().waitFor();
  await fleet.locator('[data-key=add-device]').click();
  const add = page.locator('dialog.devices[open]');
  await add.locator('input[name=name]').fill(name);
  await add.locator('label').filter({ hasText: 'Apple TV' }).click();
  await add.locator('button[type=submit]').click();
  await fleet.locator('h2').filter({ hasText: name }).waitFor();
  await fleet.locator('[data-key=remove-device]').waitFor();
  const [fresh] = await devices(page);
  assert.notEqual(fresh.id, id);
  assert(!fresh.ready);
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
}

async function setup(page, upload) {
  await page.locator('#account-open').click();
  await page.locator('#account').getByRole('button', { name: 'Sign in', exact: true }).click();
  await page.locator('#account-email').fill('fixture@example.invalid');
  await page.locator('#account-password').fill('mock-browser-input');
  // The first run uses the real helper. Close before submitting.
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('#account-password:visible').count(), 0);
  await page.locator('#fleet [data-key=setup]').click();
  const receiver = page.locator('dialog.setup[open]');
  await receiver.locator('#setup-site').fill('https://store.example');
  await receiver.locator('[data-key=receive]').click();
  const digits = receiver.locator('.digits');
  await digits.waitFor();
  assert(/^\d{8}$/.test(await digits.textContent()), 'expected a one-time pairing code');
  await receiver.locator('[data-key=cancel]').click();
  await digits.waitFor({ state: 'hidden' });
  await receiver.locator('[data-key=receive]').waitFor();
  await page.keyboard.press('Escape');
  await page.locator('#sources-open').click();
  await page.locator('dialog[open] input[type=url]').fill('https://example.invalid/test.ipa');
  await page.getByRole('button', { name: 'Preview', exact: true }).click();
  await page.getByRole('button', { name: 'Import into library' }).waitFor();
  await page.keyboard.press('Escape');
  await page.locator('#fleet [data-key=add-device]').click();
  const add = page.locator('dialog.devices');
  await add.locator('input[name=name]').fill('Travel TV');
  await add.locator('label').filter({ hasText: 'Apple TV' }).click();
  await add.locator('button[type=submit]').click();
  const tv = page.locator('dialog.setup[open]');
  // Still on the real helper. Neither fallback needs the server to discover a TV.
  await tv.locator('[data-key=tv-find]').waitFor();
  await tv.getByRole('heading', { name: 'Connect to Tailscale' }).waitFor();
  await tv.locator('[data-key=by-file]').click();
  await tv.locator('input[type=file]').setInputFiles({
    name: 'TV.sltv', mimeType: 'application/octet-stream', buffer: Buffer.from('invalid'),
  });
  const id = await page.locator('#fleet input[name=device]:checked').inputValue();
  const rejected = page.waitForResponse(r => new URL(r.url()).pathname.endsWith('/devices/' + id + '/tv-pairing'));
  await tv.locator('[data-key=pair-tv]').click();
  assert.equal((await rejected).status(), 400);
  await tv.getByRole('alert').filter({ hasText: /isn’t a pairing file/ }).waitFor();
  await tv.locator('[data-key=by-file]').click();
  await tv.locator('[data-key=by-desktop]').click();
  const desktop = tv.locator('.by-desktop');
  await desktop.getByText(/Sync Apple TV pairing/).waitFor();
  await desktop.getByText('Travel TV', { exact: true }).waitFor();
  assert.equal(await desktop.locator('[data-key=copy-server]').count(), 0, 'never copy HTTP');
  const check = desktop.locator('[data-key=check-pairing]');
  await check.click();
  await tv.getByRole('alert').filter({ hasText: /No pairing saved yet/ }).waitFor();
  // A different client sends the same fixture that the CLI import test uses.
  await upload(id);
  await check.click();
  await tv.locator('.said').filter({ hasText: /Pairing saved. Continue setup/ }).waitFor();
  await tv.locator('[data-key=link]').waitFor();
  assert.equal(await tv.locator('[data-key=tv-find], [data-key=check-pairing]').count(), 0);
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
  console.log('PASS  Mobile Chrome picked up a separate Apple TV pairing upload without rescanning');
  await page.keyboard.press('Escape');
  await pendingRemoval(page, id);
  await removeDevice(page, id, 'Travel TV');
  await page.locator('#fleet [data-key=assets]').click();
  const files = page.locator('dialog.assets');
  await files.locator('[data-add=certificate]').click();
  await files.locator('input[name=password]').fill('mock-browser-input');
  await page.keyboard.press('Escape');
  await files.locator('input[name=password]').waitFor({ state: 'detached' });
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
}

async function pairTv(page) {
  // test-worker.py verifies the simulated helper mount before this run.
  const slot = await choose(page, 'Studio TV');
  const path = '/api/v1/devices/' + slot + '/tv-setup';
  const dialog = page.locator('dialog.setup[open]');
  const button = key => dialog.locator('[data-key="' + key + '"]');
  const code = dialog.locator('#tv-code');
  const secrets = new Set(['038517', '938517']);
  const surfaces = [];
  const calls = [];
  const record = request => {
    const url = new URL(request.url());
    surfaces.push(url.href);
    if (request.method() !== 'POST') return;
    if (url.pathname.endsWith('/tv-setup')) {
      calls.push(url.pathname === path ? request.postDataJSON().action : 'wrong device');
    } else if (url.pathname === '/api/v1/setup' && request.postDataJSON().action === 'link') {
      calls.push('link');
    }
  };
  const log = message => surfaces.push(message.text());
  page.on('request', record);
  page.on('console', log);

  async function submit(key, action, endpoint = path) {
    const [response] = await Promise.all([
      page.waitForResponse(r => new URL(r.url()).pathname === endpoint &&
        r.request().method() === 'POST' && r.request().postDataJSON().action === action),
      button(key).click(),
    ]);
    assert.equal(response.status(), 200);
    const reply = await response.json();
    if (reply.setupId) secrets.add(reply.setupId);
    return reply;
  }

  async function selectTv() {
    const found = await submit('tv-find', 'discover');
    assert.equal(found.status, 'choose');
    assert(found.setupId);
    const choice = dialog.getByRole('radio', { name: 'Screening Room' });
    await choice.waitFor();
    assert.equal(await dialog.locator('input[name=tv]:checked').count(), 0);
    await choice.check();
    const challenge = await submit('tv-choose', 'select');
    assert.equal(challenge.status, 'code');
    assert.equal(challenge.setupId, found.setupId);
    await code.waitFor();
    assert.equal(await code.inputValue(), '');
    assert.equal(await code.getAttribute('autocomplete'), 'off');
    return found.setupId;
  }

  await page.locator('#fleet [data-key=setup]').click();
  await dialog.getByText(/Remote App and Devices/).filter({ visible: true }).waitFor();
  await dialog.getByRole('heading', { name: 'Check the device connection' }).waitFor();
  assert.equal(await dialog.getByRole('heading', { name: /Connect to Tailscale/ }).count(), 0);
  const cancelled = await selectTv();
  await code.fill('938517');
  assert.deepEqual(await submit('cancel', 'cancel'), { status: 'ok' });
  await button('tv-find').waitFor();
  assert.equal(await code.count(), 0);

  assert.notEqual(await selectTv(), cancelled);
  await code.fill('038517');
  assert.deepEqual(await submit('tv-pair', 'code'), { status: 'ok' });
  const address = dialog.locator('#setup-address');
  await address.waitFor();
  assert.equal(await code.count(), 0);
  assert.equal(await dialog.locator('[data-key=link], [data-key=tailscale]').count(), 0);
  assert.equal(await address.inputValue(), '');
  await address.fill('100.64.0.32');
  const probe = await submit('probe', 'probe', '/api/v1/setup');
  assert.equal(probe.network, 'external');
  assert(probe.enrolled && probe.linked && probe.setupId);
  await button('probe').filter({ hasText: 'Check again' }).waitFor();
  assert.deepEqual(calls, ['discover', 'select', 'cancel', 'discover', 'select', 'code']);
  surfaces.push(await page.evaluate(() => JSON.stringify([
    location.href, history.state, document.cookie, localStorage, sessionStorage,
    document.documentElement.outerHTML, [...document.querySelectorAll('input')].map(input => input.value),
  ])));
  assert([...secrets].every(secret => surfaces.every(text => !text.includes(secret))), 'TV setup data exposed');
  page.off('request', record);
  page.off('console', log);
  await page.keyboard.press('Escape');
}

async function signIn(page) {
  const account = page.locator('#account');
  await page.locator('#account-open').click();
  await account.getByRole('button', { name: 'Sign in', exact: true }).click();
  await page.locator('#account-email').fill('fixture@example.invalid');
  await page.locator('#account-password').fill('mock-browser-input');
  await account.locator('button[type=submit]').click();
  await account.getByRole('button', { name: /Text the number ending in 42/ }).click();
  await account.getByText(/sent to your phone by text message/).waitFor();
  for (const code of ['111111', '473829']) {
    await page.locator('#account-code').fill(code);
    await account.getByRole('button', { name: 'Verify' }).click();
    if (code === '111111') {
      await account.locator('[role=alert]').waitFor();
      assert.equal(await page.locator('#account-code').inputValue(), '');
    }
  }
  await account.getByText('Team ABCDE12345').waitFor();
  await page.keyboard.press('Escape');
  assert(await page.evaluate(() => {
    const data = JSON.stringify([location.href, localStorage, sessionStorage]);
    return !data.includes('mock-browser-input') && !data.includes('473829');
  }));
}

// Every copy of an app, for either platform, is behind one row.
async function library(page, first, second, tvApp) {
  const row = page.locator('#apps .row');
  const versions = page.locator('#versions');
  const title = page.locator('.hero');
  await choose(page, 'Tablet');
  assert.equal(await row.count(), 1);
  assert.equal(await page.locator('#count').textContent(), '1');
  assert.equal(await row.getAttribute('data-id'), second);
  await row.getByText('iOS and tvOS · org.example.test', { exact: true }).waitFor();
  assert.deepEqual(await row.locator('.ver bdi').allTextContents(), ['iOS 1.2', 'tvOS 1.1']);
  const drawn = box => page.waitForFunction(selector => document.querySelector(selector)?.naturalWidth === 120, box + ' .tile img');
  await drawn('#apps');
  await page.locator('#search').fill('test.TVOS');
  assert.equal(await row.count(), 1);
  await page.locator('#search').fill('');

  await row.click();
  await title.getByText(/^iOS 1\.2/).waitFor();
  assert.deepEqual((await versions.locator('button bdi').allTextContents()).map(text => text.slice(0, 8)), ['iOS 1.1 ', 'tvOS 1.1']);
  await choose(page, 'Living room');
  await title.getByText(/^tvOS 1\.1/).waitFor();
  assert.equal(await row.getAttribute('data-id'), tvApp);
  await drawn('.hero'); // borrowed: this copy has no icon of its own
  assert.equal(await versions.locator('[data-id="' + tvApp + '"]').count(), 0);
  await choose(page, 'Tablet');
  await title.getByText(/^iOS 1\.2/).waitFor();

  // Another copy starts at its top, says when it doesn't fit the device, and is named by platform before it's deleted.
  const detail = page.locator('#detail');
  assert(await detail.evaluate(box => { box.scrollTop = box.scrollHeight; return box.scrollTop; }) > 0);
  await versions.locator('[data-id="' + tvApp + '"]').click();
  await title.getByText(/^tvOS 1\.1/).waitFor();
  assert.equal(await detail.evaluate(box => box.scrollTop), 0);
  assert.equal(await page.locator('#device [data-key=act]').getAttribute('aria-disabled'), 'true');
  assert.match(await page.locator('#device-why').textContent(), /This copy is for Apple TV.*Tablet.*Choose a copy for iOS/);
  assert(await page.locator('#device [data-key=export]').isDisabled());
  await page.locator('#delete').click();
  assert.match(await page.locator('#confirm-title').textContent(), /tvOS 1\.1/);
  await page.locator('#confirm-no').click();
  await choose(page, 'Living room');
  assert.doesNotMatch(await page.locator('#device').textContent(), /This copy is for/);
  await choose(page, 'Tablet');

  // The top of open details follows what the server learns about the copy.
  const list = await page.evaluate(async () => (await fetch('/api/v1/apps', { cache: 'no-store' })).json());
  for (const app of list.apps) Object.assign(app, { platform: undefined, hasIcon: false });
  const early = route => route.fulfill({ json: list });
  await page.route('**/api/v1/apps*', early);
  await page.reload();
  await row.click();
  await title.getByText(/^1\.2/).waitFor();
  assert.equal(await page.locator('.hero img').count(), 0);
  await page.unroute('**/api/v1/apps*', early);
  await page.locator('#reload').click();
  await title.getByText(/^iOS 1\.2/).waitFor();
  await drawn('.hero');

  // Nothing is cut off on a small phone.
  await page.locator('#detail .shut').click();
  await page.setViewportSize({ width: 320, height: 850 });
  assert(await row.locator('.ver bdi').evaluateAll(all => all.every(one => one.scrollWidth <= one.clientWidth)));
  assert.deepEqual(await row.locator('.ver bdi').allTextContents(), ['iOS 1.2', 'tvOS 1.1']);
  await page.setViewportSize({ width: 1100, height: 850 });
}

async function manage(page, first, second) {
  const detail = async id => {
    await page.locator('#apps .row').click();
    const other = page.locator('#versions [data-id="' + id + '"]');
    if (await other.count()) await other.click();
    await other.waitFor({ state: 'detached' });
  };
  const options = page.locator('dialog.options[open]');
  const device = page.locator('#device');
  const tablet = await choose(page, 'Tablet');
  assert.notEqual(tablet, 'default');
  await detail(first);
  await device.locator('[data-key=options]').click();
  await options.locator('input[name=name]').fill('Test App');
  await options.locator('input[name=version]').fill('2.0');
  await options.locator('input[name=olderVersions]').check();
  await options.locator('input[name=liquidGlass]').check();
  const strip = options.locator('input[name=stripAddons]');
  const share = options.locator('input[name=addon][value="Share.appex"]');
  const widget = options.locator('input[name=addon][value="Widget.appex"]');
  await share.uncheck();
  await strip.click();
  assert(await share.isDisabled());
  await strip.click();
  assert(!await share.isChecked());
  assert(await widget.isChecked());
  assert(await options.locator('select[name=entitlementsId]').isDisabled());
  await options.locator('input[name=singleProfile]').check();
  assert(await options.locator('select[name=entitlementsId]').isEnabled());
  await page.getByRole('button', { name: 'Apply options' }).click();
  async function act(name) {
    const response = operation(page);
    await device.locator('[data-key=act]').filter({ hasText: name }).click();
    if (name === 'Update') await page.locator('#confirm-yes').click();
    const reply = await response;
    assert.equal(reply.status(), 202);
    const op = await reply.json();
    assert.equal(op.deviceId, tablet);
    assert.equal(op.options.name, 'Test App');
    assert.equal(op.options.version, '2.0');
    assert(op.options.olderVersions && op.options.liquidGlass);
    assert(!op.options.stripAddons);
    assert.deepEqual(op.options.removedAddons, ['Share.appex']);
    assert.equal(op.options.singleProfile, true);
    await page.waitForFunction(async id => {
      const outcome = await (await fetch('/api/v1/operations/' + id)).json();
      return outcome.status === 'succeeded';
    }, op.id, { polling: 500 });
    await page.locator('[data-key=act]:not([aria-disabled=true])').filter({ hasText: 'Refresh' }).waitFor();
  }
  const installed = text => page.locator('#apps .row .badge.on').getByText(text).waitFor();
  await act('Install');
  await installed(/^Installed \W1\.1\W$/); // the row stands for 1.2, so it says that this is another version
  await detail(second);
  const calls = [];
  page.on('request', r => {
    if (r.method() === 'POST' && new URL(r.url()).pathname === '/api/v1/operations') calls.push(r.postDataJSON().action);
  });
  await device.locator('[data-key=act]').filter({ hasText: 'Update' }).click();
  await page.locator('#confirm-no').click();
  assert.deepEqual(calls, []);
  await act('Update');
  await installed(/^Installed$/);
  await act('Refresh');
  await device.locator('[data-key=export]').click();
  await options.locator('select[name=certificateId]').selectOption('keep');
  assert(await options.locator('input[name=name]').isDisabled());
  const exported = operation(page);
  await options.locator('button[type=submit]').click();
  const response = await exported;
  assert.equal(response.status(), 202);
  assert.equal((await response.json()).deviceId, tablet);
  assert.deepEqual(response.request().postDataJSON().options, { signing: 'keep' });
  const result = page.waitForEvent('download');
  await device.locator('[data-key=signed]').click();
  const download = await result;
  assert.match(download.suggestedFilename(), /-signed\.ipa$/);
  assert.equal(createHash('sha256').update(fs.readFileSync(await download.path())).digest('hex'), second);
  assert.deepEqual(calls, ['update', 'refresh', 'export']);
  await choose(page, 'iPhone or iPad');
  await device.locator('[data-key=act]').filter({ hasText: 'Install' }).waitFor();
  assert.equal(await device.locator('[data-key=signed]').count(), 0);
  await page.locator('#detail .shut').click();
  await page.setViewportSize({ width: 375, height: 850 });
  const badge = page.locator('#apps .badge.off').filter({ hasText: 'On ' });
  await badge.evaluate(one => { one.textContent = 'On the Living Room Apple TV'; });
  assert.equal(await badge.evaluate(one => {
    const text = document.createRange();
    text.selectNodeContents(one);
    return new Set([...text.getClientRects()].map(rect => Math.round(rect.top))).size;
  }), 1);
  await page.locator('#fleet [data-key=recent]').click();
  await page.locator('#fleet details').getByText(/Refreshed.*iOS 1\.2/).waitFor({ state: 'attached' });
  await page.setViewportSize({ width: 1100, height: 850 });
}

// Approving a computer, on a stub of the API: it needs people who sign in, and an app that listens. The files, the
// public ones among them and the page's policy are the real ones, from the Caddyfile. Nothing leaves this computer.
async function linking(browser) {
  const web = path.join(__dirname, '../apps/sidelight-web');
  const caddy = fs.readFileSync(path.join(web, 'Caddyfile'), 'utf8');
  const open = caddy.match(/path (\/signin .*)/)[1].split(' ');
  const policy = caddy.match(/Content-Security-Policy "([^"]+)"/)[1];
  const types = { js: 'text/javascript', css: 'text/css', html: 'text/html', png: 'image/png' };
  const code = 'c'.repeat(64), state = 'a'.repeat(64), id = 'd'.repeat(64), challenge = 'B'.repeat(43);
  const person = { id: 'e'.repeat(64), name: 'Ada', email: 'ada@example.invalid' };
  const stub = { mode: 'oidc', role: 'admin', links: [], approved: [], removed: [], refuse: null };
  const read = async request => { let body = ''; for await (const part of request) body += part; return body && JSON.parse(body); };
  const answers = {
    'GET /me': () => ({ mode: stub.mode, role: stub.role, user: stub.mode === 'oidc' ? person : null }),
    'GET /capabilities': () => ({ uploadLimitBytes: 1000, install: false, refresh: false, update: false, export: false, webSetup: false }),
    'GET /apps': () => ({ apps: [] }), 'GET /devices': () => ({ devices: [] }),
    'GET /operations': () => ({ operations: [], installations: [] }), 'GET /assets': () => ({ assets: [] }),
    'GET /links': () => ({ links: stub.links }),
  };
  const server = http.createServer(async (request, response) => {
    const { pathname } = new URL(request.url, 'http://stub');
    const go = (to, cookie) => response.writeHead(302, { Location: to, ...(cookie && { 'Set-Cookie': 'session=1; Path=/; HttpOnly' }) }).end();
    const json = (status, value) => response.writeHead(status, { 'Content-Type': 'application/json' }).end(JSON.stringify(value));
    const signedIn = stub.mode === 'token' || /session=1/.test(request.headers.cookie ?? '');
    if (pathname === '/api/v1/auth/login') return go('/provider');
    if (pathname === '/provider') return response.writeHead(200, { 'Content-Type': 'text/html' }).end('<a href="/api/v1/auth/callback">Continue</a>');
    if (pathname === '/api/v1/auth/callback') return go('/', true);
    if (!signedIn && !open.includes(pathname)) return pathname.startsWith('/api/') ? json(401, { error: { code: 'unauthorized', message: 'Sign in' } }) : go('/signin');
    if (pathname.startsWith('/api/v1/')) {
      const route = request.method + ' ' + pathname.slice(7);
      if (route === 'POST /auth/link/approve') {
        assert.equal(request.headers['x-sidelight-user'], person.id);
        const body = await read(request);
        if (stub.refuse) return json(stub.refuse.status, { error: stub.refuse });
        stub.approved.push(body);
        return json(200, { code, expiresAt: new Date(Date.now() + 120000).toISOString() });
      }
      if (route === 'DELETE /links/' + id) { stub.removed.push(id); stub.links = []; return response.writeHead(204).end(); }
      return answers[route] ? json(200, answers[route]()) : json(404, { error: { code: 'not_found', message: 'Not found' } });
    }
    const name = pathname === '/' ? 'index.html' : pathname === '/signin' ? 'signin.html' : path.basename(pathname);
    const file = path.join(web, 'public', name);
    if (!fs.existsSync(file)) return response.writeHead(404).end();
    return response.writeHead(200, { 'Content-Type': types[name.split('.').pop()], 'Content-Security-Policy': policy, 'Cache-Control': 'no-store' }).end(fs.readFileSync(file));
  });
  const heard = [];
  const app = http.createServer((request, response) => {
    if (request.url.startsWith('/callback')) heard.push(request.url);
    response.writeHead(200, { 'Content-Type': 'text/html' }).end('<p>Return to Sidelight</p>');
  });
  const listen = one => new Promise(done => one.listen(0, '127.0.0.1', () => done(one.address().port)));
  const contexts = [];
  try {
    const origin = 'http://127.0.0.1:' + await listen(server);
    const port = await listen(app);
    const callback = 'http://127.0.0.1:' + port + '/callback**';
    const link = (name = 'Ada’s MacBook') => '/#link?' + new URLSearchParams({ port, state, challenge, name });
    const manage = '/#manage?' + new URLSearchParams({ port, state, challenge, link: id });
    const errors = [];
    const visit = async (at, signedIn = true) => {
      const context = await browser.newContext({ viewport: { width: 390, height: 850 } });
      contexts.push(context);
      if (signedIn) await context.addCookies([{ name: 'session', value: '1', url: origin }]);
      const page = await context.newPage();
      page.setDefaultTimeout(15000);
      page.on('pageerror', error => errors.push(error.message));
      page.on('console', message => { if (/Content Security Policy/.test(message.text())) errors.push(message.text()); });
      await page.goto(origin + at);
      return page;
    };
    const dialog = page => page.locator('dialog.linked[open]');
    const button = (page, name) => dialog(page).getByRole('button', { name, exact: true });
    const kept = page => page.evaluate(() => sessionStorage.getItem('handoff'));

    // Through the sign-in page and the provider, then an answer only after Approve.
    let page = await visit(link(), false);
    await page.waitForURL(origin + '/signin');
    assert(await kept(page));
    await page.locator('a.primary').click();
    await page.getByText('Continue').click();
    await button(page, 'Approve').waitFor();
    assert.equal(page.url(), origin + '/');
    await dialog(page).getByText('Ada’s MacBook', { exact: true }).waitFor();
    await dialog(page).getByText('ada@example.invalid').waitFor();
    await dialog(page).getByText(/30 days/).waitFor();
    assert.equal(await page.evaluate(() => document.activeElement.id), 'linked-title');
    await page.keyboard.press('Enter');
    assert.deepEqual([stub.approved, heard], [[], []], 'nothing is approved without a press on Approve');
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
    await button(page, 'Approve').click();
    await page.waitForURL(callback);
    assert.deepEqual(stub.approved.splice(0), [{ purpose: 'link', name: 'Ada’s MacBook', challenge }]);
    assert.deepEqual(heard.splice(0), ['/callback?code=' + code + '&state=' + state]);
    await page.goto(origin);
    await page.locator('#empty').waitFor();
    assert.equal(await kept(page), null);
    assert.equal(await dialog(page).count(), 0, 'asked once');

    // Refusing, and closing without an answer.
    page = await visit(link());
    await button(page, 'Don’t allow').click();
    await page.waitForURL(callback);
    assert.deepEqual(heard.splice(0), ['/callback?error=denied&state=' + state]);
    page = await visit(link());
    await button(page, 'Approve').waitFor();
    await page.keyboard.press('Escape');
    await page.locator('#toast').getByText(/Nothing was approved/).waitFor();
    assert.equal(await kept(page), null);

    // A newer request in the same tab, while the first one's answer is on its way.
    page = await visit(link());
    let release;
    const held = new Promise(done => { release = done; });
    await page.route('**/api/v1/auth/link/approve', async route => { await held; await route.continue(); }, { times: 1 });
    const slow = page.waitForRequest('**/api/v1/auth/link/approve');
    await button(page, 'Approve').click();
    await slow;
    await page.evaluate(next => { location.hash = next; }, link().slice(1).replace(state, 'f'.repeat(64)));
    await button(page, 'Approve').waitFor();
    const late = page.waitForResponse('**/api/v1/auth/link/approve');
    release();
    await (await late).finished();
    await page.waitForTimeout(100);
    assert.deepEqual(heard, [], 'the older answer goes nowhere');
    await button(page, 'Approve').click();
    await page.waitForURL(/callback/);
    assert.deepEqual(heard.splice(0), ['/callback?code=' + code + '&state=' + 'f'.repeat(64)]);
    stub.approved.length = 0;

    // Management: the server's name for the computer, and only for one's own.
    page = await visit(manage);
    await dialog(page).getByText(/isn’t linked to your account/).waitFor();
    assert.equal(await button(page, 'Approve').count(), 0);
    const soon = new Date(Date.now() + 86400000).toISOString();
    stub.links = [{ id, name: 'Name on the server', createdAt: new Date().toISOString(), expiresAt: soon }];
    page = await visit(manage);
    await dialog(page).getByText('Name on the server', { exact: true }).waitFor();
    await dialog(page).getByText(/up to 1 hour/).waitFor();
    await button(page, 'Approve').click();
    await page.waitForURL(callback);
    assert.deepEqual(stub.approved.splice(0), [{ purpose: 'manage', linkId: id, challenge }]);
    heard.length = 0;

    // The server's refusal stays on the page, and so does a request that waited too long.
    stub.refuse = { status: 409, code: 'too_many_links', message: 'Too many' };
    page = await visit(link());
    await button(page, 'Approve').click();
    await dialog(page).getByRole('alert').filter({ hasText: /already have 10/ }).waitFor();
    stub.refuse = null;
    // Another tab may have signed them in with another role. What was shown no longer holds.
    page = await visit(link());
    await button(page, 'Approve').waitFor();
    stub.role = 'user';
    await button(page, 'Approve').click();
    await dialog(page).getByRole('alert').filter({ hasText: /has changed/ }).waitFor();
    assert.deepEqual(stub.approved, []);
    stub.role = 'admin';
    page = await visit(link());
    await button(page, 'Approve').waitFor();
    await page.evaluate(() => {
      const now = Date.now();
      Date.now = () => now + 11 * 60000;
    });
    await button(page, 'Approve').click();
    await dialog(page).getByRole('alert').filter({ hasText: /took too long/ }).waitFor();
    assert.deepEqual([stub.approved, heard], [[], []]);

    // Nothing malformed is asked about, and the address never picks the host.
    const fields = { port, state, challenge, name: 'Mac' };
    const wrong = [{ port: 80 }, { port: 65536 }, { port: port + '@example.invalid' }, { state: 'short' }, { challenge: challenge + '=' },
      { name: '' }, { name: 'x'.repeat(61) }, { name: 'Mac\u202egnp' }, { name: 'a\nb' }, { host: 'example.invalid' }]
      .map(change => '/#link?' + new URLSearchParams({ ...fields, ...change }));
    wrong.push(link() + '&port=' + port, '/#link?port=' + port, manage.replace(id, 'nobody'));
    await Promise.all(wrong.map(async at => {
      const page = await visit(at);
      await page.locator('#empty').waitFor();
      assert.equal(await dialog(page).count(), 0, at);
      assert.equal(await kept(page), null, at);
      assert.equal(page.url(), origin + '/', at);
    }));

    // The list, from the account window and, with the owner token, from the library.
    page = await visit('/');
    await page.locator('#you-open').click();
    await page.getByRole('button', { name: 'Linked computers', exact: true }).click();
    await dialog(page).getByText('Name on the server').waitFor();
    await dialog(page).getByRole('button', { name: /^Remove .*Name on the server/ }).click();
    await page.locator('#confirm-yes').click();
    await dialog(page).getByText('No computers are linked.').waitFor();
    assert.deepEqual(stub.removed, [id]);
    stub.mode = 'token';
    page = await visit(link());
    await page.locator('#linked-open').click();
    await dialog(page).getByText('No computers are linked.').waitFor();
    assert.equal(await kept(page), null, 'the owner token is asked for in the app');
    assert.deepEqual([stub.approved, heard, errors], [[], [], []]);
    console.log('PASS  Mobile Chrome, linking a computer through sign-in, refusal, management, bad requests and removal');
  } finally {
    await Promise.all(contexts.map(context => context.close()));
    for (const one of [server, app]) { one.closeAllConnections(); one.close(); }
  }
}

async function exercise() {
  const { port, basic, first, second, last, tvApp, pairing, linking: alone } = JSON.parse(fs.readFileSync(0, 'utf8'));
  if (alone) {
    const browser = await chromium.launch({ headless: true, channel: 'chrome' });
    try { return await linking(browser); } finally { await browser.close(); }
  }
  assert(/^\d+$/.test(port));
  const origin = 'http://127.0.0.1:' + port;
  const password = Buffer.from(basic.slice(6), 'base64').toString().split(':')[1];
  const browser = await chromium.launch({ headless: true, channel: 'chrome' });
  try {
    const context = await browser.newContext({
      httpCredentials: { username: 'sidelight', password, origin },
      viewport: { width: first ? 1100 : 390, height: 850 },
    });
    const page = await context.newPage();
    const errors = [];
    page.setDefaultTimeout(20000);
    page.on('pageerror', error => errors.push(error.name));
    await page.route('**/*', route => {
      if (route.request().url().startsWith(origin + '/')) return route.continue();
      errors.push('unexpected external request');
      return route.abort();
    });
    await page.goto(origin);
    await page.locator('#sources-open').waitFor();
    if (last) {
      await page.locator('#sources-open').click();
      const usage = page.locator('dialog[open] .following').getByText(/Automatic imports kept/);
      await usage.waitFor();
      assert.match(await usage.textContent(), /0 of 10 releases, 0 GB \(unlimited\).*0 of 100 releases, 0 GB \(unlimited\)/);
      await page.keyboard.press('Escape');
      console.log('PASS  Mobile Chrome displays bounded release counts with unlimited storage');
      await removeLast(page, last);
      console.log('PASS  Mobile Chrome, last paired device removed, library retained and fresh setup required');
    } else if (first) {
      await signIn(page);
      await page.locator('#fleet [data-key=inventory]').click();
      const inventory = page.locator('#inventory');
      await inventory.getByText(/Fixture Phone.*iOS 18.0.*Developer Mode off/).waitFor();
      await inventory.getByText(/Expired and replaced/).waitFor();
      await inventory.getByText(/Team ABCDE12345.*Until/).waitFor();
      await page.keyboard.press('Escape');
      await library(page, first, second, tvApp);
      console.log('PASS  Chrome, one row for every copy of an app, by platform, with its icon');
      await manage(page, first, second);
      console.log('PASS  Chrome, simulated SMS and code retry, device choice, options, update, refresh and signed download');
      await pairTv(page);
      console.log('PASS  Chrome, simulated direct Apple TV pairing, cancellation, privacy and external probe');
    } else {
      await setup(page, async id => {
        const reply = await fetch(origin + '/api/v1/devices/' + encodeURIComponent(id) + '/tv-pairing', {
          method: 'POST', headers: { Authorization: 'Bearer ' + password, 'Content-Type': 'application/octet-stream' },
          body: Buffer.from(pairing, 'base64'), redirect: 'error',
        });
        assert.equal(reply.status, 200);
        assert.deepEqual(await reply.json(), { status: 'ok' });
      });
      console.log('PASS  Mobile Chrome, account, receiver, source preview, TV removal and cancellation, signing forms');
    }
    assert.deepEqual(errors, []);
  } finally {
    await browser.close();
  }
}

exercise().catch(error => {
  // Never print a request, credential, pairing code, or DOM snapshot on failure.
  console.error(error.name, error.stack?.split('\n').filter(line => line.includes('test-web.cjs:')).join('\n'));
  process.exitCode = 1;
});
