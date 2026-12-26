// Which copies the web page shows as one app, and which it calls the newest. Run with: node --test tools/test-library.mjs
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { test } from 'node:test';
import { groupApps } from '../apps/sidelight-web/public/library.js';

let next = 0;
const copy = (bundleId, version, platform = '', more = {}) => ({
  id: `${next += 1}`, name: 'Nightjar', bundleId, version, build: '1', platform, uploadedAt: '2026-12-01T00:00:00Z', ...more,
});
const versions = (group) => group.apps.map((app) => app.version);

test('an app for both platforms is one app, whichever way it names them', () => {
  const apart = groupApps([
    copy('org.example.app.tvos', '8.1.3', 'tvos'), copy('org.example.app.ios', '8.1.5', 'ios'), copy('org.example.app.ios', '8.1.2', 'ios'),
  ]);
  assert.equal(apart.length, 1);
  assert.equal(apart[0].base, 'org.example.app');
  assert.equal(apart[0].key, 'org.example.app.ios');
  assert.deepEqual(versions(apart[0]), ['8.1.5', '8.1.3', '8.1.2']);
  assert.deepEqual(apart[0].newest.map((app) => [app.platform, app.version]), [['ios', '8.1.5'], ['tvos', '8.1.3']]);

  assert.equal(groupApps([copy('org.example.app', '1', 'ios'), copy('org.example.app', '1', 'tvos')]).length, 1);
  assert.equal(groupApps([copy('org.example.app', '1', 'ios'), copy('org.example.app.tvos', '1', 'tvos')]).length, 1);
});

test('unrelated apps stay apart', () => {
  const count = (...apps) => groupApps(apps).length;
  assert.equal(count(copy('org.one.app', '1'), copy('org.two.app', '1')), 2, 'the same name is not enough');
  assert.equal(count(copy('org.example.ios', '1', 'ios', { name: 'Chess' }), copy('org.example.tvos', '1', 'tvos', { name: 'Radio' })), 2, 'nor is the ID without its platform');
  assert.equal(count(copy('org.example.app.ios', '1'), copy('org.example.app.macos', '1')), 2);
  assert.equal(count(copy('org.example.appios', '1'), copy('org.example.apptvos', '1')), 2);
  assert.equal(count(copy('.ios', '1'), copy('.tvos', '1')), 2);
});

test('an ID without a platform never joins two different apps', () => {
  const chess = copy('a.b.ios', '1', 'ios', { name: 'Chess' });
  const radio = copy('a.b.tvos', '1', 'tvos', { name: 'Radio' });
  const both = [copy('a.b', '1', '', { name: 'Chess' }), copy('a.b', '2', '', { name: 'Radio' })];
  for (const apps of [[chess, radio, ...both], [...both, radio, chess]]) {
    assert.deepEqual(groupApps(apps).map((group) => group.bundleIds).sort(), [['a.b'], ['a.b.ios'], ['a.b.tvos']]);
  }
  assert.deepEqual(groupApps([both[0], radio, chess]).map((group) => group.bundleIds).sort(), [['a.b', 'a.b.ios'], ['a.b.tvos']]);
});

test('every ID in a group shares a name with every other', () => {
  const groups = groupApps([
    copy('a.b.ios', '2', 'ios', { name: 'Chess' }), copy('a.b.ios', '1', 'ios', { name: 'Radio' }),
    copy('a.b.tvos', '1', 'tvos', { name: 'Chess' }), copy('a.b', '1', '', { name: 'Radio' }),
  ]);
  assert.deepEqual(groups.map((group) => group.bundleIds).sort(), [['a.b'], ['a.b.ios', 'a.b.tvos']]);
});

test('a renamed version stays with its app', () => {
  const apps = [copy('a.b.ios', '2', 'ios', { name: 'New' }), copy('a.b.ios', '1', 'ios', { name: 'Old' }), copy('a.b.tvos', '1', 'tvos', { name: ' old ' })];
  for (const order of [apps, [...apps].reverse()]) assert.equal(groupApps(order).length, 1);
});

test('the newest is the highest version, not the last one added', () => {
  const sorted = (...list) => versions(groupApps(list.map((version) => copy('a.b', version)))[0]);
  assert.deepEqual(sorted('1.9', '1.10', 'v2', '1.10.1', '1.9.9'), ['v2', '1.10.1', '1.10', '1.9.9', '1.9']);
  assert.deepEqual(sorted('2.0-beta', '1.9', '2.0', 'nightly', ''), ['2.0', '2.0-beta', '1.9', 'nightly', ''].map(String));
  assert.deepEqual(sorted('2.0-beta.9', '2.0-rc.1', '2.0-beta.10', '2.0', '2.0-beta', '2.0-Beta.11'),
    ['2.0', '2.0-rc.1', '2.0-Beta.11', '2.0-beta.10', '2.0-beta.9', '2.0-beta']);
  assert.deepEqual(sorted('2.0.0-rc.1+9', '2.0.0+ci.7', '1.9+ci.8'), ['2.0.0+ci.7', '2.0.0-rc.1+9', '1.9+ci.8']);
  assert.deepEqual(sorted('1.99999999999999999999', '1.100000000000000000000'), ['1.100000000000000000000', '1.99999999999999999999']);
  const [group] = groupApps([
    copy('a.b', '1.0', 'ios', { build: '9', uploadedAt: '2026-12-09T00:00:00Z' }),
    copy('a.b', '1', 'ios', { build: '10' }),
    copy('a.b', '1.0', 'ios', { build: '10', uploadedAt: '2026-12-02T00:00:00Z' }),
  ]);
  assert.deepEqual(group.apps.map((app) => app.build), ['10', '10', '9']);
  assert.equal(group.apps[0].uploadedAt, '2026-12-02T00:00:00Z');
});

test('apps added last come first, and copies without a platform still have a newest', () => {
  const groups = groupApps([copy('a.old', '1'), copy('a.new', '1', '', { uploadedAt: '2026-12-05T00:00:00Z' }), copy('a.new', '2')]);
  assert.deepEqual(groups.map((group) => group.key), ['a.new', 'a.old']);
  assert.equal(groups[0].newest[0].version, '2');
});

test('a newer copy that does not say its platform still counts as the newest', () => {
  const newest = (...apps) => groupApps(apps)[0].newest.map((app) => [app.platform, app.version]);
  const [ios, tvos] = [copy('a.b', '2', 'ios'), copy('a.b', '1', 'tvos')];
  assert.deepEqual(newest(ios, tvos, copy('a.b', '3')), [['ios', '2'], ['tvos', '1'], ['', '3']]);
  assert.deepEqual(newest(ios, tvos, copy('a.b', '1.5')), [['ios', '2'], ['tvos', '1']]);
});

test('the page has no lookbehind, which Safari before 16.4 refuses to load', () => {
  const folder = new URL('../apps/sidelight-web/public/', import.meta.url);
  for (const file of readdirSync(folder).filter((name) => name.endsWith('.js'))) {
    assert.doesNotMatch(readFileSync(new URL(file, folder), 'utf8'), /\(\?<[=!]/, file);
  }
});
