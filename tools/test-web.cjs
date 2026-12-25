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

async function setup(page) {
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
  await tv.locator('input[type=file]').setInputFiles({
    name: 'TV.sltv', mimeType: 'application/octet-stream', buffer: Buffer.from('invalid'),
  });
  const id = await page.locator('#fleet input[name=device]:checked').inputValue();
  const rejected = page.waitForResponse(r => new URL(r.url()).pathname.endsWith('/devices/' + id + '/tv-pairing'));
  await tv.locator('[data-key=pair-tv]').click();
  assert.equal((await rejected).status(), 400);
  await tv.getByRole('alert').filter({ hasText: /isn’t a pairing file/ }).waitFor();
  await page.keyboard.press('Escape');
  await page.locator('#fleet [data-key=assets]').click();
  const files = page.locator('dialog.assets');
  await files.locator('[data-add=certificate]').click();
  await files.locator('input[name=password]').fill('mock-browser-input');
  await page.keyboard.press('Escape');
  await files.locator('input[name=password]').waitFor({ state: 'detached' });
  assert(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth));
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

async function manage(page, first, second) {
  const detail = id => page.locator('[data-id="' + id + '"]').click();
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
  await act('Install');
  await detail(second);
  const calls = [];
  page.on('request', r => {
    if (r.method() === 'POST' && new URL(r.url()).pathname === '/api/v1/operations') calls.push(r.postDataJSON().action);
  });
  await device.locator('[data-key=act]').filter({ hasText: 'Update' }).click();
  await page.locator('#confirm-no').click();
  assert.deepEqual(calls, []);
  await act('Update');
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
}

async function exercise() {
  const { port, basic, first, second } = JSON.parse(fs.readFileSync(0, 'utf8'));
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
    if (first) {
      await signIn(page);
      await page.locator('#fleet [data-key=inventory]').click();
      const inventory = page.locator('#inventory');
      await inventory.getByText(/Fixture Phone.*iOS 18.0.*Developer Mode off/).waitFor();
      await inventory.getByText(/Expired and replaced/).waitFor();
      await inventory.getByText(/Team ABCDE12345.*Until/).waitFor();
      await page.keyboard.press('Escape');
      await manage(page, first, second);
      console.log('PASS  Chrome, simulated SMS and code retry, device choice, options, update, refresh and signed download');
    } else {
      await setup(page);
      console.log('PASS  Mobile Chrome, account form, receiver and cancellation, source preview, TV and signing forms');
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
