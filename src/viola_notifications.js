// Viola uses Web Push, which may be unavailable even with Notification permission.
// Read the same authenticated inbox the site uses; show real Web Notifications while open.
(() => {
  if (window !== window.top || location.origin !== 'https://workspace.violakrd.com') return;
  if (!('Notification' in window)) return;
  let busy = false, user = null, seen = new Set(), baseline = false;
  let nativePush = false;
  let lastPoll = 0;
  // Viola's Web Push setup exits early on engines without PushManager. A real user
  // gesture is still needed to grant ordinary Web Notification permission.
  document.addEventListener('click', event => {
    if (!event.isTrusted || Notification.permission !== 'default') return;
    const button = event.target instanceof Element && event.target.closest('button');
    if (!button || !/^Enable (Notifications|notifications on this device|device alerts)$/i.test(button.textContent.trim())) return;
    Notification.requestPermission().then(permission => {
      if (permission === 'granted') { void poll(); window.dispatchEvent(new Event('focus')); }
    }).catch(console.debug);
  }, true);
  async function poll() {
    if (Notification.permission !== 'granted') { baseline = false; seen.clear(); return; }
    if (busy || Date.now() - lastPoll < 14000) return;
    lastPoll = Date.now();
    busy = true;
    try {
      const opts = {credentials:'same-origin', cache:'no-store', headers:{Accept:'application/json'}};
      const session = await fetch('/clients-calendar/workspace/session', opts);
      if (!session.ok) { user = null; baseline = false; seen.clear(); return; }
      const account = (await session.json()).user;
      if (!account?.id) { user = null; baseline = false; seen.clear(); return; }
      if (user !== account.id) { user = account.id; baseline = false; seen.clear(); }
      if (localStorage.getItem('viola_device_alerts_off_' + user) === '1') { baseline = false; seen.clear(); return; }
      // A real subscription is preferred. Do not generate duplicate alerts for it.
      const registration = await navigator.serviceWorker?.getRegistration();
      const subscription = await registration?.pushManager?.getSubscription().catch(() => null);
      if (subscription) { nativePush = true; baseline = false; seen.clear(); return; }
      if (nativePush) { nativePush = false; baseline = false; }
      const reply = await fetch('/clients-calendar/workspace/notifications/inbox', opts);
      if (!reply.ok) return;
      const {items} = await reply.json();
      if (!Array.isArray(items)) return;
      const previous = seen;
      seen = new Set(items.map(item => String(item.id)));
      if (!baseline) { baseline = true; return; }
      for (const item of items.slice().reverse()) {
        if (previous.has(String(item.id)) || item.read_at) continue;
        // Same profile, multiple tabs: reserve each alert before displaying it.
        const key = 'rustpake.viola.alert.' + user;
        const recent = JSON.parse(localStorage.getItem(key) || '[]');
        if (recent.includes(String(item.id))) continue;
        localStorage.setItem(key, JSON.stringify([...recent, String(item.id)].slice(-200)));
        const notice = new Notification(String(item.title || 'Viola Workspace'), {
          body: String(item.body || ''), icon:'/viola-app-192-v2.png',
          tag:'announcement-' + item.id, silent:item.sound === 'silent', dir:'auto'
        });
        notice.onclick = () => { notice.close(); window.focus(); location.href = '/?notifications=1'; };
      }
    } catch (e) { console.debug('rustpake Viola notification fallback:', e); }
    finally { busy = false; }
  }
  // The host also calls this every 15 seconds, including when minimized.
  Object.defineProperty(window, '__rpViolaPoll', {value:poll});
  // User-triggered test: replay the newest unread announcement without marking it read.
  Object.defineProperty(window, '__rpViolaPreview', {value:async () => {
    if (Notification.permission !== 'granted') return 'Permission not granted';
    const r = await fetch('/clients-calendar/workspace/notifications/inbox', {credentials:'same-origin',cache:'no-store',headers:{Accept:'application/json'}});
    if (!r.ok) return 'Inbox unavailable';
    const {items} = await r.json();
    const item = items?.find(i => !i.read_at);
    if (!item) return 'No unread announcements';
    const n = new Notification(String(item.title || 'Viola Workspace'), {body:String(item.body || ''),icon:'/viola-app-192-v2.png',dir:'auto',tag:'rustpake-preview'});
    n.onclick = () => {n.close();window.focus();location.href='/?notifications=1';};
    return 'Preview requested';
  }});
})();
