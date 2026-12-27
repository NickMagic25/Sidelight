// This tab uses the server's existing installation list. There is no notification service or saved preference.
const HOUR = 60 * 60 * 1000;
const WARNING = 48 * HOUR;

export function expiryReminders({ $, el, icon, when, appById, openItem, whereIs, isElsewhere, recheck }) {
  const supported = window.isSecureContext && typeof Notification === 'function' && typeof Notification.requestPermission === 'function';
  const heading = el('h2', { 'aria-live': 'polite', tabindex: '-1' });
  const list = el('ul', {});
  const more = el('button', { type: 'button', class: 'link', hidden: true, 'aria-expanded': 'false' });
  const toggle = el('input', { type: 'checkbox', role: 'switch', 'aria-describedby': 'reminder-help' });
  const help = el('p', { class: 'fine', id: 'reminder-help', role: 'status' },
    'Get a warning up to 48 hours before expiry while this tab is open. Notifications omit app names.');
  const section = el('section', { class: 'reminders', 'aria-label': 'Expiry reminders', hidden: true },
    heading, list, more, supported ? el('label', { class: 'toggle' }, 'Browser reminders', toggle) : null, supported ? help : null);
  $('fleet').after(section);

  let active = false, cleared = false, expanded = false;
  let shown = '', due = [], notification, timer;
  let lastSent = 0;
  const sent = new Set();
  const key = (item) => [item.deviceId, item.appId, item.expiresAt].join('/');

  function draw() {
    const held = list.contains(document.activeElement) ? document.activeElement.dataset.item : null;
    const visible = expanded ? due : due.slice(0, 3);
    list.replaceChildren(...visible.map((item) => {
      const { appId, bundleId, expiresAt } = item;
      const app = appById(appId);
      const details = el('span', {}, el('bdi', {}, app?.name || bundleId),
        el('time', { datetime: expiresAt }, `Expires ${when(expiresAt, true)}${whereIs(item)}`));
      return el('li', {}, app
        ? el('button', { type: 'button', 'data-item': `${item.deviceId}/${appId}`, on: { click: () => openItem(item) } }, details, icon('chev'))
        : details);
    }));
    more.hidden = due.length <= 3;
    more.setAttribute('aria-expanded', String(expanded));
    more.textContent = expanded ? 'Show less' : `Show all ${due.length}`;
    if (held) (list.querySelector(`[data-item="${CSS.escape(held)}"]`) ?? heading).focus({ preventScroll: true });
  }
  more.addEventListener('click', () => { expanded = !expanded; draw(); });

  function dismiss() {
    notification?.close();
    notification = null;
    clearTimeout(timer);
  }
  function disable(reason) {
    dismiss();
    active = toggle.checked = false;
    help.textContent = reason;
  }
  const leave = () => disable('Browser reminders are off for this tab.');
  addEventListener('pagehide', leave);
  toggle.addEventListener('change', async () => {
    if (!toggle.checked) {
      disable('Browser reminders are off for this tab.');
      return;
    }
    toggle.disabled = true;
    try {
      const permission = Notification.permission === 'default' ? await Notification.requestPermission() : Notification.permission;
      if (cleared || !toggle.checked) return;
      if (permission !== 'granted') {
        disable('Notifications weren’t allowed. This page will still show upcoming expirations.');
        return;
      }
      active = true;
      help.textContent = 'On while this tab is open and awake. Notifications omit app names.';
      recheck();
    } catch {
      disable('Browser notifications are unavailable. Check this page for upcoming expirations.');
    } finally { toggle.disabled = false; }
  });

  function update(fleet) {
    if (cleared || !fleet.known || fleet.error) return;
    const now = Date.now();
    const managed = fleet.installations.filter((item) => !isElsewhere(item));
    const dated = managed.filter((item) => Date.parse(item.expiresAt) > now);
    due = dated.filter((item) => Date.parse(item.expiresAt) <= now + WARNING)
      .sort((a, b) => Date.parse(a.expiresAt) - Date.parse(b.expiresAt));
    section.hidden = !due.length && !(supported && (managed.length || active));
    // Preserve keyboard focus and announce changes only when the set or its dates change, not on every poll.
    const state = JSON.stringify(due.map((item) => [key(item), appById(item.appId)?.name, whereIs(item)]));
    if (shown !== state) {
      shown = state;
      heading.hidden = !due.length;
      heading.textContent = !due.length ? '' : due.length === 1 ? 'One app expires within 48 hours' : `${due.length} apps expire within 48 hours`;
      if (due.length <= 3) expanded = false;
      draw();
    }
    if (!active) return;
    if (Notification.permission !== 'granted') {
      disable('Browser notifications are blocked. This page still shows upcoming expirations.');
      return;
    }
    // One generic notification per batch. Never repeat an app’s warning for the same expiry in this tab.
    clearTimeout(timer);
    const fresh = due.some((item) => !sent.has(key(item)));
    if (!due.length) dismiss();
    if (fresh && now - lastSent >= HOUR) {
      try {
        dismiss();
        notification = new Notification('Sidelight', {
          body: 'Review upcoming app expirations in Sidelight.', tag: 'sidelight-expiry',
        });
        lastSent = now;
        for (const item of due) sent.add(key(item));
      } catch {
        disable('This browser can’t show notifications from this tab. Check this page for upcoming expirations.');
        return;
      }
    }
    // Normal polling pauses in a hidden tab. At the next deadline, refresh first in case the server renewed it.
    let next = fresh && now < lastSent + HOUR ? lastSent + HOUR : Infinity;
    for (const item of dated) {
      const expires = Date.parse(item.expiresAt);
      next = Math.min(next, expires > now + WARNING ? expires - WARNING : expires);
    }
    if (Number.isFinite(next)) timer = setTimeout(recheck, Math.min(next - now + 1000, 2 ** 31 - 1));
  }

  return { update, clear() {
    cleared = true;
    removeEventListener('pagehide', leave);
    dismiss();
    due = [];
    shown = '';
    sent.clear();
    section.replaceChildren();
    section.remove();
  } };
}
