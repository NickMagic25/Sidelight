// Invoked by test-worker.py --browser with its ephemeral loopback project.
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const fs = require('node:fs');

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

/** Several files of one release. The replies are stand-ins, so nothing is fetched or saved. */
async function severalFiles(page) {
  const key = digit => digit.repeat(64);
  const files = ['ios', 'tvos', 'extra'].map((name, i) => ({ key: key(String(i + 1)), name: name + '.ipa', version: 'v2', bundleId: '', prerelease: false }));
  const more = ['a', 'b', 'c'].map(name => ({ key: key(name), name: 'other-' + name + '.ipa', version: 'v2', bundleId: '', prerelease: false }));
  let sent = [], replies = [];
  const url = 'https://github.com/example/app';
  const fake = async route => {
    const request = route.request();
    if (request.method() !== 'POST') return route.fulfill({ json: { sources: [] } });
    const body = request.postDataJSON();
    if (body.action === 'preview') return route.fulfill({ json: { kind: 'github', choices: [...files, ...more] } });
    sent.push(body);
    const reply = replies.shift();
    return reply ? route.fulfill(reply) : route.abort();
  };
  const imported = file => ({ json: { app: { id: file.key }, duplicate: false,
    source: { id: file.key, url, appId: file.key, bundleId: 'org.example.app' } } });
  const refused = { status: 422, json: { error: { code: 'invalid_ipa', message: 'Invalid' } } };
  const dialog = page.locator('dialog.sheet.extra[open]').filter({ has: page.locator('#sources-title') });
  const box = name => dialog.getByRole('checkbox', { name: new RegExp('^' + name) });
  const open = async () => {
    await dialog.locator('input[type=url]').fill(url);
    await dialog.getByRole('button', { name: 'Preview', exact: true }).click();
    await box('ios').waitFor();
  };
  await page.route('**/api/v1/sources', fake);
  try {
    await page.locator('#sources-open').click();
    await open();
    const one = dialog.getByRole('button', { name: 'Import into library', exact: true });
    assert(await one.isDisabled());
    // Ticked out of order, and one of them hidden by a search.
    await box('tvos').check();
    assert(await one.isEnabled());
    await dialog.locator('input[type=search]').fill('ios');
    await box('ios').check();
    await dialog.locator('input[type=search]').fill('other');
    assert.equal(await dialog.locator('input[name=release]:checked').count(), 0);
    await dialog.getByRole('switch', { name: /Follow/ }).check();
    replies = [imported(files[0]), imported(files[1])];
    await dialog.getByRole('button', { name: 'Import 2 files into library' }).click();
    await dialog.getByText('All 2 files are in your library.').waitFor();
    assert.deepEqual(sent, files.slice(0, 2).map(file => ({
      action: 'import', url, key: file.key, follow: true, includePrereleases: false })));

    // A refused file doesn't stop the next one. A lost reply stops the rest, and nothing is sent twice.
    for (const [first, attention, count] of [[refused, '1 of 3 files needs', 3], [null, '3 of 3 files need', 1]]) {
      sent = [];
      replies = first ? [first, imported(files[1]), imported(files[2])] : [];
      await open();
      for (const name of ['ios', 'tvos', 'extra']) await box(name).check();
      await dialog.getByRole('button', { name: 'Import 3 files into library' }).click();
      await dialog.getByRole('alert').filter({ hasText: attention }).waitFor();
      assert.equal(sent.length, count);
      assert.equal(await dialog.getByText(/Not started/).count(), first ? 0 : 2);
    }
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
  } finally {
    await page.unroute('**/api/v1/sources', fake);
    await page.keyboard.press('Escape');
  }
  console.log('PASS  Mobile Chrome imported several files from one link, one at a time');
}

async function setup(page, upload) {
  await severalFiles(page);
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
  await page.locator('#account-email').fill('fixture@example.invalid\u200b');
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
  await options.locator('input[name=ellekit]').check();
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
    assert(op.options.olderVersions && op.options.ellekit);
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

async function exercise() {
  const { port, basic, first, second, last, tvApp, pairing } = JSON.parse(fs.readFileSync(0, 'utf8'));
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
