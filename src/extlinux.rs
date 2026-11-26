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
    /// declarativeNetRequest state per extension (enabled rulesets, dynamic + session rules).
    dnr: HashMap<String, Dnr>,
    /// scripting.registerContentScripts() entries per extension (kept across restarts, like Chrome).
    scripts: HashMap<String, Vec<serde_json::Value>>,
    /// Work for the GTK side once a call is answered.
    effects: Vec<Effect>,
}

#[derive(Default, Clone)]
struct Dnr {
    enabled: Vec<String>,
    dynamic: Vec<serde_json::Value>,
    session: Vec<serde_json::Value>,
}

enum Effect {
    /// Rule lists changed: rebuild the compiled content blockers.
    Filters,
    /// Registered content scripts changed: inject the new set into every tab.
    Reattach,
    /// Add / remove a style sheet in one tab (scripting.insertCSS / removeCSS).
    Css { tab: u64, css: String, remove: bool },
    /// Run JS in a tab's page.
    Run { tab: u64, js: String },
}

fn strs(v: &serde_json::Value) -> Vec<String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|x| x.as_str().map(String::from))
        .collect()
}

fn write_atomic(f: &Path, text: &str) {
    if let Some(d) = f.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = f.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(tmp, f);
    }
}

fn dnr_of<'a>(s: &'a mut State, id: &str) -> &'a mut Dnr {
    if !s.dnr.contains_key(id) {
        let d = match read_json(&s.storage_dir.join(format!("{id}.dnr.json"))) {
            Some(v) => Dnr {
                enabled: strs(&v["enabled"]),
                dynamic: v["dynamic"].as_array().cloned().unwrap_or_default(),
                session: vec![],
            },
            None => Dnr {
                enabled: s
                    .exts
                    .get(id)
                    .map(|(f, _)| crate::dnr::default_enabled(f))
                    .unwrap_or_default(),
                ..Default::default()
            },
        };
        s.dnr.insert(id.to_string(), d);
    }
    s.dnr.get_mut(id).unwrap()
}

fn save_dnr(s: &State, id: &str) {
    if let Some(d) = s.dnr.get(id) {
        let v = serde_json::json!({ "enabled": d.enabled, "dynamic": d.dynamic });
        write_atomic(
            &s.storage_dir.join(format!("{id}.dnr.json")),
            &v.to_string(),
        );
    }
}

fn scripts_of<'a>(s: &'a mut State, id: &str) -> &'a mut Vec<serde_json::Value> {
    if !s.scripts.contains_key(id) {
        let v = read_json(&s.storage_dir.join(format!("{id}.scripts.json")))
            .and_then(|v| v.as_array().cloned())
            .unwrap_or_default();
        s.scripts.insert(id.to_string(), v);
    }
    s.scripts.get_mut(id).unwrap()
}

fn save_scripts(s: &State, id: &str) {
    if let Some(v) = s.scripts.get(id) {
        let f = s.storage_dir.join(format!("{id}.scripts.json"));
        write_atomic(&f, &serde_json::Value::Array(v.clone()).to_string());
    }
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
pub fn set_active(view: &webkit2gtk::WebView, url: &str, title: &str, icon: &str) {
    let id = tab_id(view);
    with(|s| s.active = serde_json::json!({ "id": id, "url": url, "title": title, "icon": icon }));
}

fn active_tab() -> u64 {
    with(|s| s.active["id"].as_u64().unwrap_or(0))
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
fn handle(req: &serde_json::Value, url: &str, tab: Option<u64>) -> serde_json::Value {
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
                let ev = json!({ "kind": "msg", "mid": mid, "data": req["data"], "src": src, "url": url, "tab": tab });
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
            "dnr_get" => json!(dnr_of(s, id).enabled),
            "dnr_set" => {
                let d = dnr_of(s, id);
                let off = strs(&req["disable"]);
                d.enabled.retain(|x| !off.contains(x));
                for x in strs(&req["enable"]) {
                    if !d.enabled.contains(&x) {
                        d.enabled.push(x);
                    }
                }
                save_dnr(s, id);
                s.effects.push(Effect::Filters);
                Value::Null
            }
            "dnr_rules" => {
                let d = dnr_of(s, id);
                let list = if req["kind"] == "session" {
                    &d.session
                } else {
                    &d.dynamic
                };
                let ids: Vec<i64> = req["ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_i64())
                    .collect();
                Value::Array(
                    list.iter()
                        .filter(|r| {
                            ids.is_empty() || r["id"].as_i64().is_some_and(|i| ids.contains(&i))
                        })
                        .cloned()
                        .collect(),
                )
            }
            "dnr_update" => {
                let session = req["kind"] == "session";
                let d = dnr_of(s, id);
                let list = if session {
                    &mut d.session
                } else {
                    &mut d.dynamic
                };
                let mut gone: Vec<i64> = req["remove"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_i64())
                    .collect();
                let add = req["add"].as_array().cloned().unwrap_or_default();
                gone.extend(add.iter().filter_map(|r| r["id"].as_i64()));
                list.retain(|r| !r["id"].as_i64().is_some_and(|i| gone.contains(&i)));
                list.extend(add);
                if !session {
                    save_dnr(s, id);
                }
                s.effects.push(Effect::Filters);
                Value::Null
            }
            "cs_get" => {
                let ids = strs(&req["ids"]);
                Value::Array(
                    scripts_of(s, id)
                        .iter()
                        .filter(|c| {
                            ids.is_empty()
                                || c["id"].as_str().is_some_and(|i| ids.iter().any(|x| x == i))
                        })
                        .cloned()
                        .collect(),
                )
            }
            "cs_reg" | "cs_upd" | "cs_unreg" => {
                let op = req["op"].as_str().unwrap_or("");
                let list = scripts_of(s, id);
                let before = list.clone();
                if op == "cs_unreg" {
                    let ids = strs(&req["ids"]);
                    list.retain(|c| {
                        !ids.is_empty()
                            && !c["id"].as_str().is_some_and(|i| ids.iter().any(|x| x == i))
                    });
                } else {
                    for c in req["scripts"].as_array().into_iter().flatten() {
                        let cid = c["id"].as_str().unwrap_or("");
                        match list.iter_mut().find(|x| x["id"].as_str() == Some(cid)) {
                            Some(old) if op == "cs_upd" => {
                                if let (Some(o), Some(n)) = (old.as_object_mut(), c.as_object()) {
                                    for (k, v) in n {
                                        o.insert(k.clone(), v.clone());
                                    }
                                }
                            }
                            Some(old) => *old = c.clone(),
                            None => list.push(c.clone()),
                        }
                    }
                }
                if *list != before {
                    save_scripts(s, id);
                    s.effects.push(Effect::Reattach);
                }
                Value::Null
            }
            "css" => {
                let dir = s.exts.get(id).map(|(f, _)| f.clone());
                let mut css = req["css"].as_str().unwrap_or("").to_string();
                for f in strs(&req["files"]) {
                    if let Some(t) = dir.as_ref().and_then(|d| {
                        std::fs::read_to_string(d.join(f.trim_start_matches('/'))).ok()
                    }) {
                        css.push('\n');
                        css.push_str(&t);
                    }
                }
                let tab = req["tab"]
                    .as_u64()
                    .unwrap_or(s.active["id"].as_u64().unwrap_or(0));
                if !css.trim().is_empty() {
                    s.effects.push(Effect::Css {
                        tab,
                        css,
                        remove: req["remove"] == true,
                    });
                }
                Value::Null
            }
            "reload" => {
                let tab = req["tab"]
                    .as_u64()
                    .unwrap_or(s.active["id"].as_u64().unwrap_or(0));
                s.effects.push(Effect::Run {
                    tab,
                    js: "location.reload()".into(),
                });
                Value::Null
            }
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
    /// The app's tabs with the ids extensions see (tabs.query, sender.tab.id, insertCSS target).
    static TABS: std::cell::RefCell<Vec<(u64, glib::WeakRef<webkit2gtk::WebView>)>> = Default::default();
}

/// Stable id for a tab view (registered on first use).
fn tab_id(view: &webkit2gtk::WebView) -> u64 {
    TABS.with(|t| {
        let mut t = t.borrow_mut();
        t.retain(|(_, w)| w.upgrade().is_some());
        if let Some((id, _)) = t.iter().find(|(_, w)| w.upgrade().as_ref() == Some(view)) {
            return *id;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        t.push((id, glib::object::ObjectExt::downgrade(view)));
        id
    })
}

fn tab_id_known(view: &webkit2gtk::WebView) -> Option<u64> {
    TABS.with(|t| {
        t.borrow()
            .iter()
            .find(|(_, w)| w.upgrade().as_ref() == Some(view))
            .map(|(i, _)| *i)
    })
}

/// Test hook: `RUSTPAKE_EVAL=<js>` prints the JSON of that expression in every tab after each
/// page load (e.g. to check what extension scripts did to a page).
fn eval_hook(view: &webkit2gtk::WebView) {
    let Ok(js) = std::env::var("RUSTPAKE_EVAL") else {
        return;
    };
    view.connect_load_changed(move |v, ev| {
        if ev != webkit2gtk::LoadEvent::Finished {
            return;
        }
        let uri = v.uri().map(|u| u.to_string()).unwrap_or_default();
        let code = format!(
            "(function(){{try{{return JSON.stringify({js})}}catch(e){{return 'error: '+e}}}})()"
        );
        let v2 = v.clone();
        glib::timeout_add_seconds_local_once(3, move || {
            v2.evaluate_javascript(&code, None, None, None::<&gio::Cancellable>, move |r| {
                use javascriptcore::ValueExt;
                let out = r
                    .map(|v| v.to_str().to_string())
                    .unwrap_or_else(|e| format!("error: {e}"));
                eprintln!("eval {uri}: {out}");
            });
        });
    });
}

fn tab_view(id: u64) -> Option<webkit2gtk::WebView> {
    TABS.with(|t| {
        t.borrow()
            .iter()
            .find(|(i, _)| *i == id)
            .and_then(|(_, w)| w.upgrade())
    })
}

fn all_tabs() -> Vec<webkit2gtk::WebView> {
    TABS.with(|t| t.borrow().iter().filter_map(|(_, w)| w.upgrade()).collect())
}

/// Do what the last calls asked for on the GTK side.
fn run_effects() {
    let effects = with(|s| std::mem::take(&mut s.effects));
    let mut filters = false;
    let mut reattach = false;
    for e in effects {
        match e {
            Effect::Filters => filters = true,
            Effect::Reattach => reattach = true,
            Effect::Run { tab, js } => {
                if let Some(v) = tab_view(tab) {
                    v.evaluate_javascript(&js, None, None, None::<&gio::Cancellable>, |_| {});
                }
            }
            Effect::Css { tab, css, remove } => tab_css(tab, css, remove),
        }
    }
    if filters {
        filters::refresh();
    }
    if reattach {
        for v in all_tabs() {
            attach_tab(&v);
        }
    }
}

/// scripting.insertCSS / removeCSS: a constructed style sheet adopted by the tab's page. It
/// applies right away (a WebKit user style sheet only reaches pages loaded after it) and, unlike a
/// <style> element, isn't blocked by the page's CSP.
fn tab_css(tab: u64, css: String, remove: bool) {
    let Some(view) = tab_view(tab) else { return };
    if std::env::var_os("RUSTPAKE_TRACE").is_some() {
        let head: String = css.chars().take(160).collect();
        eprintln!(
            "extlinux: css for tab {tab} (remove={remove}): {} bytes: {}",
            css.len(),
            head.replace('\n', " ")
        );
    }
    let js = format!(
        "(function(c,rm){{const m=window.__rpxCss||(window.__rpxCss=new Map());\
         if(rm){{const s=m.get(c);if(s){{document.adoptedStyleSheets=document.adoptedStyleSheets.filter(x=>x!==s);m.delete(c)}}return}}\
         if(m.has(c))return;const s=new CSSStyleSheet();s.replaceSync(c);m.set(c,s);\
         document.adoptedStyleSheets=[...document.adoptedStyleSheets,s]}})({},{})",
        serde_json::Value::String(css),
        remove
    );
    view.evaluate_javascript(&js, None, None, None::<&gio::Cancellable>, |_| {});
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
        let i = req["i"].as_u64().unwrap_or(0);
        let world = if page {
            None
        } else {
            req["ext"].as_str().map(|e| format!("rpext-{e}"))
        };
        if req["op"] == "exec" {
            exec(&req, &view, world, i);
            return;
        }
        let tab = (!page).then(|| tab_id(&view));
        let reply = handle(&req, &url, tab);
        view.evaluate_javascript(
            &format!("window.__rpx&&__rpx.r({i},{reply})"),
            world.as_deref(),
            None,
            None::<&gio::Cancellable>,
            |_| {},
        );
        run_effects();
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

/// scripting.executeScript: run code / files in a tab, answer with [{frameId, result}].
fn exec(
    req: &serde_json::Value,
    caller: &webkit2gtk::WebView,
    reply_world: Option<String>,
    i: u64,
) {
    use javascriptcore::ValueExt;
    let id = req["ext"].as_str().unwrap_or("").to_string();
    let enabled = with(|s| s.exts.get(&id).is_some_and(|(_, on)| *on));
    let dir = folder(&id);
    let tab = req["tab"].as_u64().unwrap_or_else(active_tab);
    let answer = {
        let caller = glib::object::ObjectExt::downgrade(caller);
        move |v: String| {
            if let Some(c) = caller.upgrade() {
                c.evaluate_javascript(
                    &format!("window.__rpx&&__rpx.r({i},{v})"),
                    reply_world.as_deref(),
                    None,
                    None::<&gio::Cancellable>,
                    |_| {},
                );
            }
        }
    };
    let (Some(dir), Some(view), true) = (dir, tab_view(tab), enabled) else {
        answer("[]".into());
        return;
    };
    let mut code = String::new();
    for f in strs(&req["files"]) {
        if let Ok(t) = std::fs::read_to_string(dir.join(f.trim_start_matches('/'))) {
            code.push_str(&t);
            code.push_str("\n;\n");
        }
    }
    let body = if let Some(func) = req["func"].as_str() {
        let args = if req["args"].is_array() {
            req["args"].to_string()
        } else {
            "[]".into()
        };
        format!("{code}\nreturn ({func})(...{args});")
    } else {
        format!("{code}\nreturn undefined;")
    };
    // The result comes back as JSON text (promises are not awaited).
    let js = format!(
        "(function(){{try{{const r=(function(){{{body}\n}})();return JSON.stringify(r===undefined?null:r)}}catch(e){{return 'null'}}}})()"
    );
    let world = if req["world"] == "MAIN" {
        None
    } else {
        // The extension's isolated world in that tab, with the chrome.* shim.
        let w = format!("rpext-{id}");
        listen(&view, vec![Some(w.clone())]);
        view.evaluate_javascript(
            &shim(&id, &dir, false),
            Some(&w),
            None,
            None::<&gio::Cancellable>,
            |_| {},
        );
        Some(w)
    };
    view.evaluate_javascript(
        &js,
        world.as_deref(),
        None,
        None::<&gio::Cancellable>,
        move |r| {
            let v = r
                .ok()
                .map(|v| v.to_str().to_string())
                .unwrap_or_else(|| "null".into());
            let v =
                serde_json::from_str::<serde_json::Value>(&v).unwrap_or(serde_json::Value::Null);
            answer(serde_json::json!([{ "frameId": 0, "result": v }]).to_string());
        },
    );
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
    if tab_id_known(view).is_none() {
        eval_hook(view);
    }
    tab_id(view);
    if std::env::var_os("RUSTPAKE_TRACE").is_some() {
        if let Some(st) = WebViewExt::settings(view) {
            webkit2gtk::SettingsExt::set_enable_write_console_messages_to_stdout(&st, true);
        }
    }
    let Some(ucm) = view.user_content_manager() else {
        return false;
    };
    // Network blocking (declarativeNetRequest rules, compiled for WebKit).
    filters::apply(&ucm);
    filters::refresh();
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
        // Manifest content scripts, then the ones registered at runtime (scripting API; same
        // fields in camelCase).
        let mut cs: Vec<serde_json::Value> =
            m["content_scripts"].as_array().cloned().unwrap_or_default();
        for r in with(|s| scripts_of(s, &id).clone()) {
            cs.push(serde_json::json!({
                "matches": r["matches"],
                "exclude_matches": r["excludeMatches"],
                "all_frames": r["allFrames"],
                "run_at": r["runAt"],
                "world": r["world"],
                "js": r["js"],
                "css": r["css"],
            }));
        }
        if cs.is_empty() {
            continue;
        }
        let world = format!("rpext-{id}");
        let mut uses_world = false;
        for c in &cs {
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

/// Compiled WebKit content blockers made from extensions' declarativeNetRequest rules.
/// Compiling takes a few seconds the first time; WebKit keeps the result on disk
/// (`data/content-filters`), so later starts just load it.
mod filters {
    use super::*;
    use glib::translate::ToGlibPtr;
    use std::cell::RefCell;
    use std::collections::HashSet;
    use webkit2gtk::ffi as wk;

    struct Filter(*mut wk::WebKitUserContentFilter);
    impl Drop for Filter {
        fn drop(&mut self) {
            unsafe { wk::webkit_user_content_filter_unref(self.0) }
        }
    }

    thread_local! {
        static STORE: RefCell<Option<*mut wk::WebKitUserContentFilterStore>> = const { RefCell::new(None) };
        /// extension id -> (identifier, compiled filter)
        static READY: RefCell<HashMap<String, (String, Filter)>> = Default::default();
        static BUSY: RefCell<HashSet<String>> = Default::default();
    }

    struct Job {
        id: String,
        ident: String,
        dir: PathBuf,
        enabled: Vec<String>,
        extra: Vec<serde_json::Value>,
        bytes: Option<glib::Bytes>,
    }

    fn trace(m: &str) {
        if std::env::var_os("RUSTPAKE_TRACE").is_some() {
            eprintln!("filters: {m}");
        }
    }

    fn store_path() -> PathBuf {
        let dir = with(|s| s.storage_dir.clone());
        dir.parent().unwrap_or(&dir).join("content-filters")
    }

    fn store() -> *mut wk::WebKitUserContentFilterStore {
        STORE.with(|st| {
            *st.borrow_mut().get_or_insert_with(|| {
                let path = store_path();
                let _ = std::fs::create_dir_all(&path);
                let c =
                    std::ffi::CString::new(path.to_string_lossy().as_bytes()).unwrap_or_default();
                unsafe { wk::webkit_user_content_filter_store_new(c.as_ptr()) }
            })
        })
    }

    /// Enabled extensions with rules: (id, identifier, folder, enabled rulesets, dynamic+session).
    fn wanted() -> Vec<Job> {
        use std::hash::{Hash, Hasher};
        let ids = enabled();
        let mut out = vec![];
        for id in ids {
            let Some(dir) = folder(&id) else { continue };
            let Some(m) = read_json(&dir.join("manifest.json")) else {
                continue;
            };
            let has_static = m["declarative_net_request"]["rule_resources"].is_array();
            let d = with(|s| dnr_of(s, &id).clone());
            // Only rule kinds WebKit can use (redirect rules etc. don't force a rebuild).
            let mut extra: Vec<serde_json::Value> = d
                .dynamic
                .iter()
                .chain(d.session.iter())
                .filter(|r| crate::dnr::convertible(r))
                .cloned()
                .collect();
            extra.sort_by_key(|r| r.to_string());
            if !has_static && extra.is_empty() {
                continue;
            }
            let mut h = std::collections::hash_map::DefaultHasher::new();
            crate::dnr::VERSION.hash(&mut h);
            m["version"].to_string().hash(&mut h);
            d.enabled.hash(&mut h);
            serde_json::Value::Array(extra.clone())
                .to_string()
                .hash(&mut h);
            out.push(Job {
                ident: format!("rp-{id}-{:016x}", h.finish()),
                id,
                dir,
                enabled: d.enabled,
                extra,
                bytes: None,
            });
        }
        out
    }

    /// Bring the compiled filters in line with the enabled extensions / rules.
    pub fn refresh() {
        let want = wanted();
        let dropped = READY.with(|r| {
            let mut r = r.borrow_mut();
            let n = r.len();
            r.retain(|id, _| want.iter().any(|w| &w.id == id));
            r.len() != n
        });
        if dropped {
            apply_all();
        }
        for job in want {
            let have = READY.with(|r| {
                r.borrow()
                    .get(&job.id)
                    .is_some_and(|(i, _)| *i == job.ident)
            });
            if have || !BUSY.with(|b| b.borrow_mut().insert(job.ident.clone())) {
                continue;
            }
            let c = std::ffi::CString::new(job.ident.as_str()).unwrap_or_default();
            let st = store();
            let data = Box::into_raw(Box::new(job)) as glib::ffi::gpointer;
            unsafe {
                wk::webkit_user_content_filter_store_load(
                    st,
                    c.as_ptr(),
                    std::ptr::null_mut(),
                    Some(on_load),
                    data,
                )
            };
        }
    }

    unsafe extern "C" fn on_load(
        src: *mut glib::gobject_ffi::GObject,
        res: *mut gio::ffi::GAsyncResult,
        data: glib::ffi::gpointer,
    ) {
        let job = Box::from_raw(data as *mut Job);
        let mut err = std::ptr::null_mut();
        let f = wk::webkit_user_content_filter_store_load_finish(src as *mut _, res, &mut err);
        if !err.is_null() {
            glib::ffi::g_error_free(err);
        }
        if !f.is_null() {
            trace(&format!("loaded {}", job.ident));
            install(*job, f);
            return;
        }
        // Not compiled yet: convert off the main thread, then let WebKit compile it.
        let job = *job;
        std::thread::spawn(move || {
            let t = std::time::Instant::now();
            let built = crate::dnr::build(&job.dir, &job.enabled, &job.extra);
            if let Some((_, n)) = &built {
                trace(&format!(
                    "{}: {n} rules converted in {:?}",
                    job.id,
                    t.elapsed()
                ));
            }
            let json = built.map(|(j, _)| j);
            let (id, ident) = (job.id, job.ident);
            glib::MainContext::default().invoke(move || save(id, ident, json));
        });
    }

    fn save(id: String, ident: String, json: Option<String>) {
        let Some(json) = json else {
            BUSY.with(|b| b.borrow_mut().remove(&ident));
            if READY.with(|r| r.borrow_mut().remove(&id).is_some()) {
                apply_all();
            }
            return;
        };
        let bytes = glib::Bytes::from_owned(json.into_bytes());
        let c = std::ffi::CString::new(ident.as_str()).unwrap_or_default();
        let job = Job {
            id,
            ident,
            dir: PathBuf::new(),
            enabled: vec![],
            extra: vec![],
            bytes: Some(bytes),
        };
        let gb: *mut glib::ffi::GBytes = job.bytes.as_ref().unwrap().to_glib_none().0;
        let data = Box::into_raw(Box::new(job)) as glib::ffi::gpointer;
        unsafe {
            wk::webkit_user_content_filter_store_save(
                store(),
                c.as_ptr(),
                gb,
                std::ptr::null_mut(),
                Some(on_save),
                data,
            )
        };
    }

    unsafe extern "C" fn on_save(
        src: *mut glib::gobject_ffi::GObject,
        res: *mut gio::ffi::GAsyncResult,
        data: glib::ffi::gpointer,
    ) {
        let job = Box::from_raw(data as *mut Job);
        let mut err = std::ptr::null_mut();
        let f = wk::webkit_user_content_filter_store_save_finish(src as *mut _, res, &mut err);
        if !err.is_null() {
            let msg = std::ffi::CStr::from_ptr((*err).message)
                .to_string_lossy()
                .into_owned();
            eprintln!(
                "rustpake: content blocker for {} not compiled: {msg}",
                job.id
            );
            glib::ffi::g_error_free(err);
        }
        if f.is_null() {
            BUSY.with(|b| b.borrow_mut().remove(&job.ident));
            return;
        }
        trace(&format!("compiled {}", job.ident));
        install(*job, f);
    }

    fn install(job: Job, f: *mut wk::WebKitUserContentFilter) {
        BUSY.with(|b| b.borrow_mut().remove(&job.ident));
        // Still wanted? (disabled while compiling)
        if !enabled().contains(&job.id) {
            unsafe { wk::webkit_user_content_filter_unref(f) };
            return;
        }
        READY.with(|r| {
            r.borrow_mut()
                .insert(job.id.clone(), (job.ident.clone(), Filter(f)))
        });
        // Older compiled versions of this extension's list are dead weight on disk.
        let prefix = format!("ContentRuleList-rp-{}-", job.id);
        let keep = format!("ContentRuleList-{}", job.ident);
        if let Ok(rd) = std::fs::read_dir(store_path()) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with(&prefix) && n != keep {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        apply_all();
    }

    /// Put the current filters on one tab's content manager.
    pub fn apply(ucm: &webkit2gtk::UserContentManager) {
        ucm.remove_all_filters();
        let p: *mut wk::WebKitUserContentManager = ucm.to_glib_none().0;
        READY.with(|r| {
            for (_, f) in r.borrow().values() {
                unsafe { wk::webkit_user_content_manager_add_filter(p, f.0) };
            }
        });
    }

    fn apply_all() {
        for v in all_tabs() {
            if let Some(u) = v.user_content_manager() {
                apply(&u);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn decode() {
        assert_eq!(super::percent_decode("a%20b/c.html"), "a b/c.html");
        assert_eq!(super::percent_decode("x%"), "x%");
    }
}
