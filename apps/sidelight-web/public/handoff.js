// What the Sidelight desktop app asks for when it opens this server in a browser: #link?… or #manage?…
// It is kept in this tab while the person signs in. Nothing here approves anything, and nothing here is secret.

const KEY = 'handoff';
const LIFE = 10 * 60_000; // the app stops listening then
const HEX = /^[0-9a-f]{64}$/;
// The server refuses the same: text that could make a name read as something else.
const UNSAFE = /[\p{Cc}\u061c\u200e\u200f\u2028-\u202e\u2066-\u2069]/u;

const CHECKS = {
  port: (value) => /^[1-9]\d{3,4}$/.test(value) && Number(value) >= 1024 && Number(value) <= 65535,
  state: (value) => HEX.test(value),
  challenge: (value) => /^[A-Za-z0-9_-]{43}$/.test(value),
  name: (value) => value !== '' && value === value.trim() && [...value].length <= 60 && !UNSAFE.test(value),
  link: (value) => HEX.test(value),
};
const FIELDS = { link: ['port', 'state', 'challenge', 'name'], manage: ['port', 'state', 'challenge', 'link'] };

export const isHandoff = (hash) => /^#(link|manage)\?/.test(hash);

/** Every field exactly once, each as it has to be, or null. */
function parse(hash) {
  if (!isHandoff(hash) || hash.length > 2048) return null;
  const at = hash.indexOf('?');
  const purpose = hash.slice(1, at);
  const given = [...new URLSearchParams(hash.slice(at + 1))];
  const fields = Object.fromEntries(given);
  const wanted = FIELDS[purpose];
  if (given.length !== wanted.length || !wanted.every((name) => Object.hasOwn(fields, name) && CHECKS[name](fields[name]))) return null;
  return { purpose, ...fields };
}

export function forget() { sessionStorage.removeItem(KEY); }

/** Keeps what the address asks for, in place of anything older. False if it can't be used. */
export function keep(hash) {
  forget();
  if (!parse(hash)) return false;
  sessionStorage.setItem(KEY, JSON.stringify({ at: Date.now(), hash }));
  return true;
}

/** What is still being asked for, checked again, or null. */
export function pending() {
  try {
    const { at, hash } = JSON.parse(sessionStorage.getItem(KEY));
    const age = Date.now() - at;
    const asked = age >= 0 && age < LIFE ? parse(hash) : null;
    if (asked) return asked;
  } catch { /* nothing kept, or not by this page */ }
  forget();
  return null;
}

/** Where the app listens. Always this computer, whatever the address said. */
export const answerTo = ({ port, state }, answer) => `http://127.0.0.1:${Number(port)}/callback?${new URLSearchParams({ ...answer, state })}`;
