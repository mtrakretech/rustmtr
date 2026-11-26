//! Linux (WebKitGTK) extension support — partial, since WebKit can't run Chrome extensions:
//! * `rpext://<id>/<path>` serves the unpacked extension files (popup / options pages, images).
//! * A small `chrome.*` shim (`ext_shim.js`): storage (saved per app), i18n, runtime.getURL /
//!   getManifest, and messages between the extension's pages and its content scripts.
//! * Manifest content scripts / CSS are injected into tabs as WebKit user scripts (ISOLATED world
//!   scripts get their own script world per extension, like Chrome).
//! Background service workers are not run.

use crate::ext::ExtInfo;
use gtk::gio;
use gtk::glib;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use webkit2gtk::{
    SecurityManagerExt, URISchemeRequestExt, UserContentInjectedFrames, UserContentManagerExt,
    UserScript, UserScriptInjectionTime, UserStyleLevel, UserStyleSheet, WebContextExt, WebViewExt,
};

const SHIM: &str = include_str!("ext_shim.js");
pub const SCHEME: &str = "rpext";

#[derive(Default)]
struct State {
    /// extension id -> (folder, enabled)
    exts: HashMap<String, (PathBuf, bool)>,
    storage_dir: PathBuf,
    /// Change / message log for the shim's poll: (seq, ext id, event).
    events: Vec<(u64, String, serde_json::Value)>,
    seq: u64,
    /// The app's active tab {url, title, icon} for extension pages.
    active: serde_json::Value,
    session: HashMap<String, serde_json::Map<String, serde_json::Value>>,
    /// Pending "open the options page" / "open url" requests for the app loop.
    requests: Vec<(String, String)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

/// Where per-extension storage is saved (`<app>/data/ext_storage`).
pub fn set_storage_dir(dir: PathBuf) {
    with(|s| s.storage_dir = dir);
}

/// The installed extensions (call whenever the list changes).
pub fn set_exts(ext_dir: &Path, exts: &[ExtInfo]) {
    with(|s| {
        s.exts = exts
            .iter()
            .map(|e| (e.id.clone(), (ext_dir.join(&e.folder), e.enabled)))
            .collect()
    });
}

/// The app's active tab (popups ask for it with tabs.query).
pub fn set_active(url: &str, title: &str, icon: &str) {
    with(|s| s.active = serde_json::json!({ "url": url, "title": title, "icon": icon }));
}

/// Requests from extension pages (`options` / `open`) for the app's event loop.
pub fn take_requests() -> Vec<(String, String)> {
    with(|s| std::mem::take(&mut s.requests))
}

fn folder(id: &str) -> Option<PathBuf> {
    with(|s| s.exts.get(id).map(|(f, _)| f.clone()))
}

fn mime(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "mp3" => "audio/mpeg",
        "mp4" => "video/mp4",
        "wasm" => "application/wasm",
        "txt" => "text/plain",
        "xml" => "application/xml",
        _ => "application/octet-stream",
    }
}

/// Register `rpext://` on this view's web context (once per context).
fn register_scheme(view: &webkit2gtk::WebView) {
    let Some(ctx) = view.context() else { return };
    let ctx = &ctx;
    thread_local! {
        static DONE: std::cell::RefCell<Vec<usize>> = Default::default();
    }
    let key =
        glib::translate::ToGlibPtr::<*mut webkit2gtk::ffi::WebKitWebContext>::to_glib_none(ctx).0
            as usize;
    if DONE.with(|d| {
        let mut d = d.borrow_mut();
        let seen = d.contains(&key);
        d.push(key);
        seen
    }) {
        return;
    }
    if let Some(sm) = ctx.security_manager() {
        sm.register_uri_scheme_as_secure(SCHEME);
        sm.register_uri_scheme_as_cors_enabled(SCHEME);
    }
    ctx.register_uri_scheme(SCHEME, |req| {
        let uri = req.uri().map(|u| u.to_string()).unwrap_or_default();
        let rest = uri.strip_prefix("rpext://").unwrap_or("");
        let rest = rest.split(['?', '#']).next().unwrap_or("");
        let (id, path) = rest.split_once('/').unwrap_or((rest, ""));
        let path = percent_decode(path);
        if path == BG_PAGE {
            if let Some(html) = folder(id).and_then(|f| bg_html(&f)) {
                let bytes = html.into_bytes();
                let len = bytes.len() as i64;
                let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
                req.finish(&stream, len, Some("text/html"));
                return;
            }
        }
        let ok = !path.split('/').any(|p| p == "..")
            && folder(id).is_some_and(|f| f.join(&path).is_file());
        if !ok {
            let mut e = glib::Error::new(gio::IOErrorEnum::NotFound, "not found");
            req.finish_error(&mut e);
            return;
        }
        let file = folder(id).unwrap().join(&path);
        let bytes = std::fs::read(file).unwrap_or_default();
        let len = bytes.len() as i64;
        let stream = gio::MemoryInputStream::from_bytes(&glib::Bytes::from_owned(bytes));
        req.finish(&stream, len, Some(mime(&path)));
    });
}

const BG_PAGE: &str = "_rustpake_background.html";

/// Page that runs the extension's background script(s), if it has any.
fn bg_html(dir: &Path) -> Option<String> {
    let m = read_json(&dir.join("manifest.json"))?;
    let bg = &m["background"];
    let tag = |src: &str, module: bool| {
        format!(
            "<script src=\"/{}\"{}></script>",
            src.trim_start_matches('/').replace('"', "%22"),
            if module { " type=\"module\"" } else { "" }
        )
    };
    let body = if let Some(sw) = bg["service_worker"].as_str() {
        let module = bg["type"].as_str() == Some("module");
        let mut out = String::new();
        if !module {
            // importScripts() can't load synchronously from a custom scheme in a page: load the
            // files it names (string literals) first, as normal script tags.
            let sw_path = sw.trim_start_matches('/');
            let base = sw_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            let code = std::fs::read_to_string(dir.join(sw_path)).unwrap_or_default();
            for part in code.split("importScripts(").skip(1) {
                let args = part.split(')').next().unwrap_or("");
                for a in args.split(',') {
                    let a = a.trim().trim_matches(|c| c == '"' || c == '\'' || c == '`');
                    if a.is_empty() || a.contains(['(', ' ', '+']) {
                        continue;
                    }
                    let p = if let Some(abs) = a.strip_prefix('/') {
                        abs.to_string()
                    } else if base.is_empty() {
                        a.to_string()
                    } else {
                        format!("{base}/{a}")
                    };
                    out.push_str(&tag(&p, false));
                }
            }
        }
        out.push_str(&tag(sw, module));
        out
    } else if let Some(list) = bg["scripts"].as_array() {
        list.iter()
            .filter_map(|v| v.as_str())
            .map(|s| tag(s, false))
            .collect()
    } else {
        return None;
    };
    Some(format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"></head><body>{body}</body></html>"
    ))
}

/// URL of the extension's background page (None if it has no background script / page).
pub fn background_url(id: &str) -> Option<String> {
    let dir = folder(id)?;
    let m = read_json(&dir.join("manifest.json"))?;
    if let Some(p) = m["background"]["page"].as_str() {
        return Some(format!("{SCHEME}://{id}/{}", p.trim_start_matches('/')));
    }
    bg_html(&dir)?;
    Some(format!("{SCHEME}://{id}/{BG_PAGE}"))
}

/// Enabled extension ids.
pub fn enabled() -> Vec<String> {
    let mut v: Vec<String> = with(|s| {
        s.exts
            .iter()
            .filter(|(_, (_, on))| *on)
            .map(|(id, _)| id.clone())
            .collect()
    });
    v.sort();
    v
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_json(p: &Path) -> Option<serde_json::Value> {
    let t = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()
}

/// The shim, filled in for one extension.
fn shim(id: &str, dir: &Path, bg: bool) -> String {
    let manifest = read_json(&dir.join("manifest.json")).unwrap_or_default();
    let loc = manifest["default_locale"]
        .as_str()
        .unwrap_or("en")
        .to_string();
    let lang = std::env::var("LANG")
        .unwrap_or_default()
        .split(['.', '@'])
        .next()
        .unwrap_or("")
        .to_string();
    let mut messages = serde_json::Map::new();
    // default locale first, then the user's language on top
    let mut locs = vec![loc];
    if !lang.is_empty() {
        locs.push(lang.split('_').next().unwrap_or("").to_string());
        locs.push(lang.clone());
    }
    for l in locs {
        if let Some(serde_json::Value::Object(m)) =
            read_json(&dir.join("_locales").join(&l).join("messages.json"))
        {
            for (k, v) in m {
                messages.insert(k.to_lowercase(), v);
            }
        }
    }
    messages.insert(
        "@@extension_id".into(),
        serde_json::json!({ "message": id }),
    );
    messages.insert("@@ui_locale".into(), serde_json::json!({ "message": "en" }));
    let e = serde_json::json!({ "id": id, "manifest": manifest, "messages": messages, "bg": bg });
    SHIM.replacen("__RPX_EXT__", &e.to_string(), 1)
}

fn storage_file(s: &State, id: &str, area: &str) -> PathBuf {
    s.storage_dir.join(format!("{id}.{area}.json"))
}

fn load_area(s: &State, id: &str, area: &str) -> serde_json::Map<String, serde_json::Value> {
    if area == "session" {
        return s.session.get(id).cloned().unwrap_or_default();
    }
    match read_json(&storage_file(s, id, area)) {
        Some(serde_json::Value::Object(m)) => m,
        _ => Default::default(),
    }
}

fn save_area(s: &mut State, id: &str, area: &str, m: serde_json::Map<String, serde_json::Value>) {
    if area == "session" {
        s.session.insert(id.to_string(), m);
        return;
    }
    let _ = std::fs::create_dir_all(&s.storage_dir);
    let f = storage_file(s, id, area);
    let tmp = f.with_extension("tmp");
    if std::fs::write(&tmp, serde_json::Value::Object(m).to_string()).is_ok() {
        let _ = std::fs::rename(tmp, f);
    }
}

fn push_event(s: &mut State, id: &str, ev: serde_json::Value) {
    s.seq += 1;
    let seq = s.seq;
    s.events.push((seq, id.to_string(), ev));
    if s.events.len() > 300 {
        let cut = s.events.len() - 300;
        s.events.drain(..cut);
    }
}

/// One shim call -> reply value.
fn handle(req: &serde_json::Value, url: &str) -> serde_json::Value {
    use serde_json::{json, Value};
    let id = req["ext"].as_str().unwrap_or("");
    let area = match req["area"].as_str().unwrap_or("local") {
        a @ ("local" | "sync" | "session" | "managed") => a,
        _ => "local",
    };
    let src = req["src"].clone();
    with(|s| {
        if !s.exts.get(id).is_some_and(|(_, on)| *on) {
            return Value::Null;
        }
        match req["op"].as_str().unwrap_or("") {
            "get" => Value::Object(load_area(s, id, area)),
            "set" | "remove" | "clear" => {
                if area == "managed" {
                    return json!({});
                }
                let mut m = load_area(s, id, area);
                let mut ch = serde_json::Map::new();
                match req["op"].as_str() {
                    Some("set") => {
                        if let Some(items) = req["items"].as_object() {
                            for (k, v) in items {
                                let old = m.insert(k.clone(), v.clone());
                                if old.as_ref() != Some(v) {
                                    let mut c = json!({ "newValue": v });
                                    if let Some(o) = old {
                                        c["oldValue"] = o;
                                    }
                                    ch.insert(k.clone(), c);
                                }
                            }
                        }
                    }
                    Some("remove") => {
                        for k in req["keys"].as_array().into_iter().flatten() {
                            if let Some(o) = k.as_str().and_then(|k| m.remove(k)) {
                                ch.insert(k.as_str().unwrap().into(), json!({ "oldValue": o }));
                            }
                        }
                    }
                    _ => {
                        for (k, o) in std::mem::take(&mut m) {
                            ch.insert(k, json!({ "oldValue": o }));
                        }
                    }
                }
                if !ch.is_empty() {
                    save_area(s, id, area, m);
                    let ev = json!({ "kind": "change", "area": area, "changes": ch, "src": src });
                    push_event(s, id, ev);
                }
                Value::Object(ch)
            }
            "send" => {
                let mid = s.seq + 1;
                let ev = json!({ "kind": "msg", "mid": mid, "data": req["data"], "src": src, "url": url });
                push_event(s, id, ev);
                json!({ "mid": mid })
            }
            "resp" => {
                let ev =
                    json!({ "kind": "resp", "to": req["to"], "data": req["data"], "src": src });
                push_event(s, id, ev);
                Value::Null
            }
            "poll" => {
                let since = req["seq"].as_i64().unwrap_or(-1);
                let events: Vec<Value> = if since < 0 {
                    vec![]
                } else {
                    s.events
                        .iter()
                        .filter(|(q, e, _)| *q as i64 > since && e == id)
                        .map(|(_, _, v)| v.clone())
                        .collect()
                };
                json!({ "seq": s.seq, "events": events })
            }
            "options" => {
                s.requests.push((id.to_string(), String::new()));
                crate::runtime::ext_request();
                Value::Null
            }
            "tab" => s.active.clone(),
            "size" => {
                let v = req["size"].as_str().unwrap_or("").to_string();
                s.requests.push((id.to_string(), format!("size:{v}")));
                crate::runtime::ext_request();
                Value::Null
            }
            "open" => {
                let u = req["url"].as_str().unwrap_or("").to_string();
                if !u.is_empty() {
                    s.requests.push((id.to_string(), u));
                    crate::runtime::ext_request();
                }
                Value::Null
            }
            _ => Value::Null,
        }
    })
}

/// Answer `rpx` messages from this view (in `world`, None = the page's own world).
/// What extlinux added to one view's UserContentManager (so it can be swapped without
/// touching wry's own scripts).
#[derive(Default)]
struct Added {
    scripts: Vec<UserScript>,
    sheets: Vec<UserStyleSheet>,
    worlds: Vec<Option<String>>,
    listening: bool,
}

thread_local! {
    /// Views that run extension code: (view, true = extension page in its own world).
    static LISTENERS: std::cell::RefCell<Vec<(glib::WeakRef<webkit2gtk::WebView>, bool)>> = Default::default();
    static ADDED: std::cell::RefCell<HashMap<usize, Added>> = Default::default();
}

fn ucm_key(ucm: &webkit2gtk::UserContentManager) -> usize {
    glib::translate::ToGlibPtr::<*mut webkit2gtk::ffi::WebKitUserContentManager>::to_glib_none(ucm)
        .0 as usize
}

/// Answer `rpx` messages from this view (in `world`, None = the page's own world).
/// Content-script replies go to world `rpext-<id>`, extension pages' to the page world.
fn listen(view: &webkit2gtk::WebView, worlds: Vec<Option<String>>) {
    let Some(ucm) = view.user_content_manager() else {
        return;
    };
    let page = worlds.contains(&None);
    let first = ADDED.with(|a| {
        let mut a = a.borrow_mut();
        let e = a.entry(ucm_key(&ucm)).or_default();
        for w in &worlds {
            if !e.worlds.contains(w) {
                match w {
                    Some(w) => ucm.register_script_message_handler_in_world("rpx", w),
                    None => ucm.register_script_message_handler("rpx"),
                };
                e.worlds.push(w.clone());
            }
        }
        !std::mem::replace(&mut e.listening, true)
    });
    if !first {
        return;
    }
    LISTENERS.with(|l| {
        let mut l = l.borrow_mut();
        l.retain(|(w, _)| w.upgrade().is_some());
        l.push((glib::object::ObjectExt::downgrade(view), page));
    });
    let weak = glib::object::ObjectExt::downgrade(view);
    ucm.connect_script_message_received(Some("rpx"), move |_, msg| {
        let Some(view) = weak.upgrade() else { return };
        let Some(js) = msg.js_value() else { return };
        let body = js.to_string();
        if std::env::var_os("RUSTPAKE_TRACE").is_some() {
            eprintln!("rpx {}", body.chars().take(160).collect::<String>());
        }
        let Some(req) = body
            .strip_prefix("rpx:")
            .and_then(|b| serde_json::from_str::<serde_json::Value>(b).ok())
        else {
            return;
        };
        let url = view.uri().map(|u| u.to_string()).unwrap_or_default();
        let reply = handle(&req, &url);
        let i = req["i"].as_u64().unwrap_or(0);
        let world = if page {
            None
        } else {
            req["ext"].as_str().map(|e| format!("rpext-{e}"))
        };
        view.evaluate_javascript(
            &format!("window.__rpx&&__rpx.r({i},{reply})"),
            world.as_deref(),
            None,
            None::<&gio::Cancellable>,
            |_| {},
        );
        // Something new for this extension's other pages: wake them up.
        if matches!(
            req["op"].as_str(),
            Some("set" | "remove" | "clear" | "send" | "resp")
        ) {
            if let Some(ext) = req["ext"].as_str() {
                wake(ext);
            }
        }
    });
}

fn wake(ext: &str) {
    let views: Vec<_> = LISTENERS.with(|l| {
        l.borrow()
            .iter()
            .filter_map(|(w, page)| Some((w.upgrade()?, *page)))
            .collect()
    });
    let world = format!("rpext-{ext}");
    for (v, page) in views {
        v.evaluate_javascript(
            "window.__rpx&&__rpx.w&&__rpx.w()",
            if page { None } else { Some(world.as_str()) },
            None,
            None::<&gio::Cancellable>,
            |_| {},
        );
    }
}

/// Chrome match pattern -> WebKit allow-list pattern.
fn pattern(p: &str) -> String {
    if p == "<all_urls>" {
        "*://*/*".into()
    } else {
        p.to_string()
    }
}

/// Inject every enabled extension's content scripts / CSS into this tab.
pub fn attach_tab(view: &webkit2gtk::WebView) -> bool {
    let exts: Vec<(String, PathBuf)> = with(|s| {
        let mut v: Vec<_> = s
            .exts
            .iter()
            .filter(|(_, (_, on))| *on)
            .map(|(id, (f, _))| (id.clone(), f.clone()))
            .collect();
        v.sort();
        v
    });
    register_scheme(view);
    if std::env::var_os("RUSTPAKE_TRACE").is_some() {
        if let Some(st) = WebViewExt::settings(view) {
            webkit2gtk::SettingsExt::set_enable_write_console_messages_to_stdout(&st, true);
        }
    }
    let Some(ucm) = view.user_content_manager() else {
        return false;
    };
    // Drop what we added before (enable / disable / remove re-attaches).
    ADDED.with(|a| {
        if let Some(e) = a.borrow_mut().get_mut(&ucm_key(&ucm)) {
            for sc in e.scripts.drain(..) {
                ucm.remove_script(&sc);
            }
            for sh in e.sheets.drain(..) {
                ucm.remove_style_sheet(&sh);
            }
        }
    });
    let record = |sc: Option<UserScript>, sh: Option<UserStyleSheet>| {
        ADDED.with(|a| {
            let mut a = a.borrow_mut();
            let e = a.entry(ucm_key(&ucm)).or_default();
            e.scripts.extend(sc);
            e.sheets.extend(sh);
        })
    };
    let mut worlds = vec![];
    let mut any = false;
    for (id, dir) in exts {
        let Some(m) = read_json(&dir.join("manifest.json")) else {
            continue;
        };
        let Some(cs) = m["content_scripts"].as_array() else {
            continue;
        };
        let world = format!("rpext-{id}");
        let mut uses_world = false;
        for c in cs {
            let strs = |k: &str| -> Vec<String> {
                c[k].as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str().map(String::from))
                    .collect()
            };
            let allow: Vec<String> = strs("matches").iter().map(|p| pattern(p)).collect();
            if allow.is_empty() {
                continue;
            }
            let block: Vec<String> = strs("exclude_matches").iter().map(|p| pattern(p)).collect();
            let allow_r: Vec<&str> = allow.iter().map(|s| s.as_str()).collect();
            let block_r: Vec<&str> = block.iter().map(|s| s.as_str()).collect();
            let frames = if c["all_frames"].as_bool().unwrap_or(false) {
                UserContentInjectedFrames::AllFrames
            } else {
                UserContentInjectedFrames::TopFrame
            };
            let time = if c["run_at"].as_str() == Some("document_start") {
                UserScriptInjectionTime::Start
            } else {
                UserScriptInjectionTime::End
            };
            for css in strs("css") {
                if let Ok(t) = std::fs::read_to_string(dir.join(css.trim_start_matches('/'))) {
                    let sheet =
                        UserStyleSheet::new(&t, frames, UserStyleLevel::Author, &allow_r, &block_r);
                    ucm.add_style_sheet(&sheet);
                    record(None, Some(sheet));
                    any = true;
                }
            }
            let mut code = String::new();
            for js in strs("js") {
                if let Ok(t) = std::fs::read_to_string(dir.join(js.trim_start_matches('/'))) {
                    code.push_str(&t);
                    code.push_str("\n;\n");
                }
            }
            if code.is_empty() {
                continue;
            }
            let script = if c["world"].as_str() == Some("MAIN") {
                UserScript::new(&code, frames, time, &allow_r, &block_r)
            } else {
                uses_world = true;
                let src = format!("{}\n;\n{code}", shim(&id, &dir, false));
                UserScript::for_world(&src, frames, time, &world, &allow_r, &block_r)
            };
            ucm.add_script(&script);
            record(Some(script), None);
            any = true;
        }
        if uses_world {
            worlds.push(Some(world));
        }
    }
    if std::env::var_os("RUSTPAKE_TRACE").is_some() {
        eprintln!("extlinux: content scripts={any} worlds={worlds:?}");
    }
    if !worlds.is_empty() {
        listen(view, worlds);
    }
    any
}

/// An extension's own page (popup / options) in `view`: add the shim.
pub fn attach_page(view: &webkit2gtk::WebView, id: &str, bg: bool) {
    let Some(dir) = folder(id) else { return };
    register_scheme(view);
    if std::env::var_os("RUSTPAKE_TRACE").is_some() {
        eprintln!("extlinux: page for {id} (background={bg})");
        if let Some(st) = WebViewExt::settings(view) {
            webkit2gtk::SettingsExt::set_enable_write_console_messages_to_stdout(&st, true);
        }
        view.connect_load_failed(|_, _, uri, err| {
            eprintln!("extlinux: load failed {uri}: {err}");
            false
        });
    }
    let Some(ucm) = view.user_content_manager() else {
        return;
    };
    let s = shim(id, &dir, bg);
    // This view only ever shows the extension's own pages.
    let script = UserScript::new(
        &s,
        UserContentInjectedFrames::AllFrames,
        UserScriptInjectionTime::Start,
        &[],
        &[],
    );
    ucm.add_script(&script);
    listen(view, vec![None]);
}

#[cfg(test)]
mod tests {
    #[test]
    fn decode() {
        assert_eq!(super::percent_decode("a%20b/c.html"), "a b/c.html");
        assert_eq!(super::percent_decode("x%"), "x%");
    }
}
