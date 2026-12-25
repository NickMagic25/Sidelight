// Invoked by test-worker.py --browser with its ephemeral loopback project.
const { chromium } = require('playwright');
const assert = require('node:assert/strict');
const fs = require('node:fs');

async function setup(page) {
  await page.locator('#account-open').click();
  await page.locator('#account').getByRole('button', { name: 'Sign in', exact: true }).click();
  await page.locator('#account-email').fill('fixture@example.invalid');
  await page.locator('#account-password').fill('mock-browser-input');
  // This first worker is real. Close before sending anything to Apple.
  await page.keyboard.press('Escape');
  assert.equal(await page.locator('#account-password:visible').count(), 0);
  await page.locator('[data-key=setup]').click();
  await page.locator('#setup-site').fill('https://store.example');
  await page.locator('[data-key=receive]').click();
  const digits = page.locator('dialog .digits');
  await digits.waitFor();
  assert(/^\d{8}$/.test(await digits.textContent()), 'expected a one-time pairing code');
  await page.locator('dialog [data-key=cancel]').click();
  await digits.waitFor({ state: 'hidden' });
  await page.locator('[data-key=receive]').waitFor();
  await page.keyboard.press('Escape');
  await page.locator('#sources-open').click();
  await page.locator('dialog[open] input[type=url]').fill('https://example.invalid/test.ipa');
  await page.getByRole('button', { name: 'Preview', exact: true }).click();
  await page.getByRole('button', { name: 'Import into library' }).waitFor();
  await page.keyboard.press('Escape');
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

async function manage(page, origin, first, second) {
  const detail = id => page.locator('[data-id="' + id + '"]').click();
  await detail(first);
  await page.locator('[data-key=options]').click();
  await page.locator('dialog[open] input[type=text]').fill('Test App');
  const strip = page.getByRole('switch', { name: /Remove all add-ons/ });
  const share = page.getByRole('checkbox', { name: /Share/ });
  const widget = page.getByRole('checkbox', { name: /Widget/ });
  await share.uncheck();
  await strip.click();
  assert(await share.isDisabled());
  await strip.click();
  assert(!await share.isChecked());
  assert(await widget.isChecked());
  await page.getByRole('switch', { name: /Register only the main app/ }).click();
  await page.getByRole('button', { name: 'Apply options' }).click();
  async function act(name) {
    const response = page.waitForResponse(r =>
      r.url() === origin + '/api/v1/operations' && r.request().method() === 'POST');
    await page.locator('[data-key=act]').filter({ hasText: name }).click();
    if (name === 'Update') await page.locator('#confirm-yes').click();
    const reply = await response;
    assert.equal(reply.status(), 202);
    const op = await reply.json();
    assert.equal(op.options.name, 'Test App');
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
  await act('Update');
  await act('Refresh');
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
      await page.locator('[data-key=inventory]').click();
      const inventory = page.locator('#inventory');
      await inventory.getByText(/Fixture Phone.*iOS 18.0.*Developer Mode off/).waitFor();
      await inventory.getByText(/Expired and replaced/).waitFor();
      await inventory.getByText(/Team ABCDE12345.*Until/).waitFor();
      await page.keyboard.press('Escape');
      await manage(page, origin, first, second);
      console.log('PASS  Chrome through Caddy, simulated Apple SMS and code retry, install options, update and refresh');
    } else {
      await setup(page);
      console.log('PASS  Mobile Chrome, account form, real receiver code and cancellation, source preview');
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
