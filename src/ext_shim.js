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
  let fast = 0;
  const send = (msg, f) =>
    done(
      call('send', { data: msg === undefined ? null : msg, src: src }).then(
        (r) =>
          new Promise((res) => {
            if (!r || !r.mid) return res(undefined);
            waiting[r.mid] = res;
            fast = Date.now() + 5000;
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
  const tab = () => ({ id: 1, index: 0, windowId: 1, active: true, highlighted: true, pinned: false, incognito: false, url: location.href, title: document.title, status: 'complete' });
  const tabs = {
    query: (q, f) => done(Promise.resolve([tab()]), f),
    get: (id, f) => done(Promise.resolve(tab()), f),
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
  let busy = false;
  const tick = () => {
    if (busy || (document.hidden && !E.bg && seq >= 0)) return;
    busy = true;
    poll().finally(() => { busy = false; });
  };
  tick();
  setInterval(() => { if (Date.now() < fast || E.bg) tick(); }, 120);
  setInterval(tick, 700);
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
