// Signing in works without this. It puts the reason for a failed one into words, and keeps what the desktop app asked for
// until the person is back.
import { isHandoff, keep } from './handoff.js';

const WORDS = {
  denied: 'The sign-in was cancelled, or the sign-in service refused it.',
  not_allowed: 'You signed in, but your account isn’t in a group that can use this server. Ask an admin to add you, then sign in again, or use a different account.',
  expired: 'That sign-in took too long or was already used. Try again.',
  unavailable: 'The server couldn’t reach the sign-in service. Try again in a moment. If it keeps happening, tell an admin.',
  failed: 'The sign-in didn’t work. Try again. If it keeps happening, ask an admin to check the server’s log.',
};
if (isHandoff(location.hash)) {
  keep(location.hash);
  history.replaceState(null, '', location.pathname + location.search);
}
const code = new URLSearchParams(location.search).get('error');
if (code !== null) {
  const problem = document.getElementById('problem');
  problem.textContent = Object.hasOwn(WORDS, code) ? WORDS[code] : WORDS.failed;
  problem.hidden = false;
  // The sign-in service would otherwise bring the same account straight back.
  document.getElementById('switch').hidden = code !== 'not_allowed';
  history.replaceState(null, '', location.pathname); // so a reload doesn't bring an old problem back
}
