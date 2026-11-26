// rustpake Linux extension shim: a small chrome.* stand-in for extension pages and
// content scripts. The E placeholder below is replaced with {id, manifest, messages} by extlinux.rs.
// Calls go to the app through window.webkit.messageHandlers.rpx; replies come back as __rpx.r().
(function () {
  const E = __RPX_EXT__;
  const g = typeof globalThis !== 'undefined' ? globalThis : window;
  if (!g.__rpx) {
    const cb = {};
    let n = 0;
    g.__rpx = {
      // The app calls w() when this extension has new changes / messages (no busy polling).
      wakers: [],
      w: () => g.__rpx.wakers.forEach((f) => f()),
      r: (i, v) => {
        const f = cb[i];
        delete cb[i];
        if (f) f(v);
      },
      call: (ext, op, a) =>
        new Promise((res) => {
          const i = ++n;
          cb[i] = res;
          try {
            g.webkit.messageHandlers.rpx.postMessage(
              'rpx:' + JSON.stringify(Object.assign({ op: op, ext: ext, i: i }, a || {}))
            );
          } catch (e) {
            delete cb[i];
            res(undefined);
          }
        }),
    };
  }
  const call = (op, a) => g.__rpx.call(E.id, op, a);
  const src = Math.random().toString(36).slice(2);
  const done = (p, f) => {
    if (typeof f === 'function') {
      p.then((v) => f(v), () => f());
      return undefined;
    }
    return p;
  };
  const ev = () => {
    const ls = [];
    return {
      addListener: (f) => { if (typeof f === 'function' && !ls.includes(f)) ls.push(f); },
      removeListener: (f) => { const i = ls.indexOf(f); if (i >= 0) ls.splice(i, 1); },
      hasListener: (f) => ls.includes(f),
      hasListeners: () => ls.length > 0,
      _list: () => ls.slice(),
      _fire: (...a) => {
        let r;
        for (const f of ls.slice()) {
          try { const x = f(...a); if (x !== undefined) r = x; } catch (e) { console.error(e); }
        }
        return r;
      },
    };
  };
  const onChanged = ev();
  const onMessage = ev();
  const pick = (all, keys) => {
    if (keys === null || keys === undefined) return Object.assign({}, all);
    const out = {};
    if (typeof keys === 'string') keys = [keys];
    if (Array.isArray(keys)) {
      for (const k of keys) if (k in all) out[k] = all[k];
    } else if (typeof keys === 'object') {
      for (const k of Object.keys(keys)) out[k] = k in all ? all[k] : keys[k];
    }
    return out;
  };
  const area = (name) => {
    const fire = (ch) => {
      if (ch && Object.keys(ch).length) {
        onChanged._fire(ch, name);
        a.onChanged._fire(ch);
      }
    };
    const a = {
      get: (keys, f) => {
        if (typeof keys === 'function') { f = keys; keys = null; }
        return done(call('get', { area: name }).then((all) => pick(all || {}, keys)), f);
      },
      getBytesInUse: (keys, f) => {
        if (typeof keys === 'function') f = keys;
        return done(Promise.resolve(0), f);
      },
      set: (items, f) =>
        done(call('set', { area: name, items: JSON.parse(JSON.stringify(items || {})), src: src }).then(fire), f),
      remove: (keys, f) =>
        done(call('remove', { area: name, keys: typeof keys === 'string' ? [keys] : keys || [], src: src }).then(fire), f),
      clear: (f) => done(call('clear', { area: name, src: src }).then(fire), f),
      setAccessLevel: () => Promise.resolve(),
      onChanged: ev(),
      QUOTA_BYTES: 10485760,
    };
    return a;
  };
  const storage = { local: area('local'), sync: area('sync'), session: area('session'), managed: area('managed'), onChanged: onChanged };
  const msgs = E.messages || {};
  const getMessage = (name, subs) => {
    const m = msgs[String(name).toLowerCase()];
    if (!m) return '';
    if (subs !== undefined && !Array.isArray(subs)) subs = [subs];
    subs = (subs || []).map(String);
    let t = String(m.message || '');
    const ph = m.placeholders || {};
    t = t.replace(/\$([A-Za-z0-9_@]+)\$/g, (all, k) => {
      const p = ph[k] || ph[k.toLowerCase()];
      if (!p) return all;
      return String(p.content || '').replace(/\$(\d)/g, (x, d) => subs[+d - 1] || '');
    });
    return t.replace(/\$(\d)/g, (x, d) => subs[+d - 1] || '').replace(/\$\$/g, '$');
  };
  const base = 'rpext://' + E.id + '/';
  const getURL = (p) => base + String(p || '').replace(/^\//, '');
  // A message goes to the extension's other pages (background, popup, content scripts);
  // the first sendResponse() comes back (or undefined after a few seconds).
  const waiting = {};
  const send = (msg, f) =>
    done(
      call('send', { data: msg === undefined ? null : msg, src: src }).then(
        (r) =>
          new Promise((res) => {
            if (!r || !r.mid) return res(undefined);
            waiting[r.mid] = res;
            setTimeout(() => { if (waiting[r.mid]) { delete waiting[r.mid]; res(undefined); } }, 5000);
          })
      ),
      f
    );
  const deliver = (e) => {
    let answered = false;
    const reply = (v) => {
      if (answered) return;
      answered = true;
      call('resp', { to: e.mid, data: v === undefined ? null : v, src: src });
    };
    const sender = { id: E.id, url: e.url || '', origin: e.url ? new URL(e.url).origin : '', tab: tab(), frameId: 0 };
    for (const l of onMessage._list()) {
      try {
        const x = l(e.data, sender, reply);
        if (x && typeof x.then === 'function') x.then(reply, () => reply());
      } catch (err) { console.error(err); }
    }
  };
  const port = (name) => ({ name: name || '', postMessage: () => {}, disconnect: () => {}, onMessage: ev(), onDisconnect: ev(), sender: { id: E.id } });
  const runtime = {
    id: E.id,
    lastError: undefined,
    getURL: getURL,
    getManifest: () => JSON.parse(JSON.stringify(E.manifest || {})),
    sendMessage: (a, b, c) => {
      // sendMessage([extensionId,] message [, options] [, callback])
      const args = [a, b, c].filter((x) => x !== undefined);
      const f = typeof args[args.length - 1] === 'function' ? args.pop() : undefined;
      const msg = args.length > 1 && typeof args[0] === 'string' && args[0] === E.id ? args[1] : args[0];
      return send(msg, f);
    },
    connect: (a, b) => port((b && b.name) || (a && a.name)),
    onMessage: onMessage,
    onConnect: ev(),
    onInstalled: ev(),
    onStartup: ev(),
    onSuspend: ev(),
    onUpdateAvailable: ev(),
    openOptionsPage: (f) => done(call('options'), f),
    getPlatformInfo: (f) => done(Promise.resolve({ os: 'linux', arch: 'x86-64', nacl_arch: 'x86-64' }), f),
    reload: () => location.reload(),
    setUninstallURL: (u, f) => done(Promise.resolve(), f),
  };
  const started = Date.now();
  // Extension pages (popup / options / background) see the app's active tab, like Chrome;
  // content scripts see their own page.
  const own = location.protocol !== 'rpext:';
  let active = { url: own ? location.href : '', title: own ? document.title : '', icon: '' };
  const tab = () => ({ id: 1, index: 0, windowId: 1, active: true, highlighted: true, pinned: false, incognito: false, url: own ? location.href : active.url, title: own ? document.title : active.title, favIconUrl: active.icon || undefined, status: 'complete' });
  const fresh = () => (own ? Promise.resolve(tab()) : call('tab').then((t) => { if (t) active = t; return tab(); }));
  const tabs = {
    query: (q, f) => done(fresh().then((t) => [t]), f),
    get: (id, f) => done(fresh(), f),
    getCurrent: (f) => done(Promise.resolve(undefined), f),
    sendMessage: (id, msg, o, f) => send(msg, typeof o === 'function' ? o : f),
    create: (o, f) => {
      const u = (o && o.url) || '';
      // A background page's "thanks for installing" site would replace the app's page: skip it.
      if (E.bg && /^https?:/i.test(u) && Date.now() - started < 15000) return done(Promise.resolve(tab()), f);
      return done(call('open', { url: u }), f);
    },
    update: (id, o, f) => done(Promise.resolve(tab()), typeof id === 'object' ? o : f),
    reload: () => location.reload(),
    onUpdated: ev(),
    onActivated: ev(),
    onRemoved: ev(),
    onCreated: ev(),
  };
  const chrome = {
    runtime: runtime,
    storage: storage,
    i18n: {
      getMessage: getMessage,
      getUILanguage: () => navigator.language || 'en',
      getAcceptLanguages: (f) => done(Promise.resolve([navigator.language || 'en']), f),
      detectLanguage: (t, f) => done(Promise.resolve({ isReliable: false, languages: [] }), f),
    },
    extension: { getURL: getURL, inIncognitoContext: false, getBackgroundPage: () => null, getViews: () => [] },
    tabs: tabs,
    windows: { getCurrent: (o, f) => done(Promise.resolve({ id: 1, focused: true }), typeof o === 'function' ? o : f), WINDOW_ID_CURRENT: -2 },
    permissions: {
      contains: (p, f) => done(Promise.resolve(true), f),
      request: (p, f) => done(Promise.resolve(true), f),
      getAll: (f) => done(Promise.resolve({ permissions: (E.manifest || {}).permissions || [], origins: [] }), f),
      onAdded: ev(),
      onRemoved: ev(),
    },
    action: { setIcon: () => Promise.resolve(), setBadgeText: () => Promise.resolve(), setBadgeBackgroundColor: () => Promise.resolve(), setTitle: () => Promise.resolve(), onClicked: ev() },
    contextMenus: { create: () => 0, update: () => {}, remove: () => {}, removeAll: () => {}, onClicked: ev() },
    commands: { getAll: (f) => done(Promise.resolve([]), f), onCommand: ev() },
    notifications: { create: (i, o, f) => done(Promise.resolve(typeof i === 'string' ? i : ''), typeof o === 'function' ? o : f), clear: (i, f) => done(Promise.resolve(true), f), onClicked: ev(), onClosed: ev(), onButtonClicked: ev() },
    scripting: { executeScript: (o, f) => done(Promise.resolve([]), f), insertCSS: (o, f) => done(Promise.resolve(), f), removeCSS: (o, f) => done(Promise.resolve(), f) },
    alarms: { create: () => {}, clear: (n, f) => done(Promise.resolve(true), f), get: (n, f) => done(Promise.resolve(undefined), f), getAll: (f) => done(Promise.resolve([]), f), onAlarm: ev() },
  };
  chrome.browserAction = chrome.action;
  chrome.pageAction = chrome.action;
  chrome.menus = chrome.contextMenus;
  g.chrome = chrome;
  g.browser = chrome;
  // Changes and messages from the other pages of this extension (popup <-> content scripts).
  let seq = -1;
  const poll = () =>
    call('poll', { seq: seq }).then((r) => {
      if (!r) return;
      if (seq >= 0) {
        for (const e of r.events || []) {
          if (e.src === src) continue;
          if (e.kind === 'change') {
            onChanged._fire(e.changes, e.area);
            if (storage[e.area]) storage[e.area].onChanged._fire(e.changes);
          } else if (e.kind === 'msg') {
            deliver(e);
          } else if (e.kind === 'resp' && waiting[e.to]) {
            const f = waiting[e.to];
            delete waiting[e.to];
            f(e.data === null ? undefined : e.data);
          }
        }
      }
      seq = r.seq;
    });
  let busy = false, again = false;
  const tick = () => {
    if (busy) { again = true; return; }
    busy = true;
    poll().finally(() => { busy = false; if (again) { again = false; tick(); } });
  };
  tick();
  g.__rpx.wakers.push(tick);
  // Safety net only; changes and messages arrive through __rpx.w().
  setInterval(() => { if (!document.hidden || E.bg) tick(); }, 10000);
  // Chrome sizes a toolbar popup to its content (max 800 x 600).
  const popup = ((E.manifest.action || E.manifest.browser_action || {}).default_popup || '').replace(/^\//, '');
  if (!own && !E.bg && popup && location.pathname.replace(/^\//, '') === popup.split(/[?#]/)[0]) {
    let last = '';
    const fit = () => {
      const de = document.documentElement;
      if (!document.body) return;
      const old = de.style.width;
      de.style.width = 'max-content';
      const w = Math.ceil(Math.max(document.body.getBoundingClientRect().width, de.getBoundingClientRect().width));
      de.style.width = old;
      // Height of the content itself (html/body are at least as tall as the window).
      let h = 0;
      for (const el of document.body.querySelectorAll('*')) {
        const cs = getComputedStyle(el);
        if (cs.position === 'fixed' || cs.display === 'none') continue;
        const r = el.getBoundingClientRect();
        if (r.height > 0) h = Math.max(h, r.bottom + scrollY);
      }
      h = Math.ceil(h + (parseFloat(getComputedStyle(document.body).marginBottom) || 0)) || de.scrollHeight;
      const k = Math.min(Math.max(w, 25), 800) + 'x' + Math.min(Math.max(h, 25), 600);
      if (k !== last) { last = k; call('size', { size: k }); }
    };
    addEventListener('load', () => { fit(); setTimeout(fit, 300); });
    if (typeof ResizeObserver !== 'undefined') {
      let t = 0;
      document.addEventListener('DOMContentLoaded', () => new ResizeObserver(() => { clearTimeout(t); t = setTimeout(fit, 100); }).observe(document.body));
    }
  }
  if (E.bg) {
    // Service-worker style globals for the background page.
    // The background page already loaded the files importScripts() names (extlinux.rs).
    if (!g.importScripts) g.importScripts = () => {};
    // First run: let the extension write its defaults (like Chrome's onInstalled "install").
    setTimeout(() => {
      call('get', { area: 'local' }).then((all) => {
        runtime.onStartup._fire();
        runtime.onInstalled._fire({ reason: all && Object.keys(all).length ? 'update' : 'install', previousVersion: undefined });
      });
    }, 300);
  }
})();
