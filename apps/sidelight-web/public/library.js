// Which copies in the library are the same app, and which copy is the newest. Nothing here changes what the server
// keeps: limits, defaults and installs go by each copy's own bundle ID and platform.

export const PLATFORMS = { ios: 'iOS', tvos: 'tvOS' };

/** Some publishers give each platform a bundle ID of its own, like org.example.app.ios and org.example.app.tvos. */
const baseOf = (bundleId) => bundleId.replace(/^(.+)\.(ios|tvos)$/i, '$1');
const nameOf = (app) => app.name.trim().toLocaleLowerCase();

const trimmed = (digits) => digits.replace(/^0+/, '');
const byNumber = (l, r) => l.length - r.length || (l < r ? -1 : l > r ? 1 : 0); // any length, so never as a number

/** "2.0-beta" is below "2.0", "beta.9" below "beta.10", and a version without a number below every other. */
function parts(version) {
  const [, digits, rest] = /^\s*v?([\d.]*)([^+]*)/i.exec(version); // what follows a + says nothing about the order
  return { numbers: digits.split('.').map(trimmed), rest: rest.trim().toLowerCase().match(/\d+|\D+/g) ?? [], whole: digits !== '' && rest.trim() === '' };
}

function compareVersions(a, b) {
  const [left, right] = [parts(a), parts(b)];
  for (let i = 0; i < Math.max(left.numbers.length, right.numbers.length); i += 1) {
    const order = byNumber(left.numbers[i] ?? '', right.numbers[i] ?? '');
    if (order) return order;
  }
  if (left.whole !== right.whole) return left.whole - right.whole;
  for (let i = 0; i < Math.max(left.rest.length, right.rest.length); i += 1) {
    const [l, r] = [left.rest[i] ?? '', right.rest[i] ?? ''];
    const order = /^\d/.test(l) && /^\d/.test(r) ? byNumber(trimmed(l), trimmed(r)) : l < r ? -1 : l > r ? 1 : 0;
    if (order) return order;
  }
  return 0;
}

const added = (app) => Date.parse(app.uploadedAt) || 0;
const newestFirst = (a, b) => compareVersions(b.version, a.version) || compareVersions(b.build, a.build) || added(b) - added(a);

/** One group for each app: { key, bundleIds, base, apps, newest }. The same bundle ID is the same app, whatever a version
    calls itself. Different ones have to differ only in the platform at their end, and share a name. `apps` has the newest
    first. `newest` holds the newest for each platform, and a newer one that doesn't say its platform. */
export function groupApps(apps) {
  const bundles = new Map();
  for (const app of apps) bundles.set(app.bundleId, [...(bundles.get(app.bundleId) ?? []), app]);
  const found = [];
  // Each ID has to share a name with every other one. Those with a platform come first, as they belong together the most.
  const plain = (bundleId) => baseOf(bundleId) === bundleId;
  for (const bundleId of [...bundles.keys()].sort((a, b) => plain(a) - plain(b) || (a < b ? -1 : 1))) {
    const copies = bundles.get(bundleId);
    const [base, names] = [baseOf(bundleId), copies.map(nameOf)];
    const same = found.filter((other) => other.base === base && other.names.every((set) => names.some((name) => set.has(name))));
    if (same.length === 1) {
      same[0].apps.push(...copies);
      same[0].names.push(new Set(names));
    } else found.push({ base, names: [new Set(names)], apps: [...copies] }); // also if it could be either of two apps
  }
  return found.map(({ base, apps: copies }) => {
    const sorted = copies.sort(newestFirst);
    const newest = Object.keys(PLATFORMS).map((platform) => sorted.find((app) => app.platform === platform)).filter(Boolean);
    if (!newest.includes(sorted[0])) newest.push(sorted[0]);
    const bundleIds = [...new Set(sorted.map((app) => app.bundleId))].sort();
    return { key: bundleIds[0], bundleIds, base, apps: sorted, newest };
  }).sort((a, b) => Math.max(...b.apps.map(added)) - Math.max(...a.apps.map(added)));
}
