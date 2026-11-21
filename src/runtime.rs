//! The packed app: window + toolbar (tabs, extensions, pin, menu) + one WebView2 per tab.

use crate::config::{patch_settings, settings_path, AppConfig};
use crate::ext::{self, ExtInfo};
use crate::pack::host_of;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use tao::{
    dpi::{LogicalPosition, LogicalSize, PhysicalPosition, PhysicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget},
    window::{Fullscreen, Icon, Window, WindowBuilder},
};
use tray_icon::{
    menu::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu},
    MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
};
use wry::{NewWindowResponse, Rect, WebContext, WebView, WebViewBuilder};

/// Toolbar height in logical pixels.
const BAR: f64 = 38.0;

/// Hosts that must stay inside the app (and may open real popups) so sign-in flows work.
const AUTH_HOSTS: &[&str] = &[
    "accounts.google.com",
    "accounts.youtube.com",
    "google.com",
    "gstatic.com",
    "googleusercontent.com",
    "login.microsoftonline.com",
    "login.live.com",
    "appleid.apple.com",
    "facebook.com",
    "github.com",
    "auth0.com",
    "okta.com",
    "recaptcha.net",
    "hcaptcha.com",
    "challenges.cloudflare.com",
];

#[derive(Debug)]
enum UserEvent {
    Show,
    /// IPC from the toolbar (tab = None) or a tab's page.
    Ipc {
        tab: Option<u32>,
        msg: String,
    },
    NewTab(String),
    Load {
        tab: u32,
        url: String,
    },
    Menu(MenuEvent),
    Tray(TrayIconEvent),
}

#[derive(Serialize, Deserialize, Default)]
struct WindowState {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    maximized: bool,
    zoom: f64,
}

#[derive(Serialize, Deserialize, Default)]
struct Session {
    tabs: Vec<String>,
    active: usize,
}

struct Tab {
    id: u32,
    view: WebView,
    title: String,
    url: String,
    icon: String,
}

#[derive(Clone)]
enum Action {
    Show,
    NewTab,
    CloseTab,
    Pin,
    Reload,
    ExtPopup(String),
    ExtOptions(String),
    ExtToggle(String),
    Autostart,
    Shortcut,
    Settings,
    Folder,
    ClearData,
    Quit,
}

pub fn fatal(msg: &str) -> ! {
    eprintln!("rustpake: {msg}");
    if let Some(cfg) = crate::config::read_embedded() {
        let _ = std::fs::create_dir_all(cfg.data_dir());
        let _ = std::fs::write(cfg.data_dir().join("error.log"), msg);
    }
    std::process::exit(1);
}

/// Deterministic localhost port per app name, used as a single-instance lock.
fn instance_port(name: &str) -> u16 {
    let mut h: u32 = 2166136261;
    for b in name.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    40000 + (h % 20000) as u16
}

pub fn hidden(cmd: &str) -> std::process::Command {
    #[allow(unused_mut)]
    let mut c = std::process::Command::new(cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

pub fn open_external(url: &str) {
    #[cfg(windows)]
    let _ = hidden("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let _ = hidden("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = hidden("xdg-open").arg(url).spawn();
}

fn open_settings(path: Option<&Path>) {
    let Some(p) = path else { return };
    #[cfg(windows)]
    let _ = std::process::Command::new("notepad").arg(p).spawn();
    #[cfg(not(windows))]
    open_external(&p.display().to_string());
}

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

fn autostart_enabled(name: &str) -> bool {
    cfg!(windows)
        && hidden("reg")
            .args(["query", RUN_KEY, "/v", name])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
}

fn set_autostart(name: &str, on: bool) {
    let exe = std::env::current_exe().unwrap_or_default();
    if on {
        let _ = hidden("reg")
            .args([
                "add",
                RUN_KEY,
                "/v",
                name,
                "/t",
                "REG_SZ",
                "/d",
                &format!("\"{}\"", exe.display()),
                "/f",
            ])
            .status();
    } else {
        let _ = hidden("reg")
            .args(["delete", RUN_KEY, "/v", name, "/f"])
            .status();
    }
}

/// Relaunch this exe (used after changing extensions / clearing data).
fn restart() -> ! {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).arg("--restarted").spawn();
    }
    std::process::exit(0);
}

/// "Registrable-ish" domain: last two labels (web.telegram.org → telegram.org).
fn base_domain(host: &str) -> String {
    let p: Vec<&str> = host.split('.').collect();
    if p.len() <= 2 {
        host.to_string()
    } else {
        p[p.len() - 2..].join(".")
    }
}

fn host_matches(url: &str, domains: &[String]) -> bool {
    let Some(h) = host_of(url) else { return false };
    domains
        .iter()
        .any(|d| h == *d || h.ends_with(&format!(".{d}")))
}

fn is_http(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

fn load_icon(png: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(png).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some((img.into_raw(), w, h))
}

const PAGE_JS: &str = r#"
(() => {
  if (window.__rustpake || window.top !== window) return; window.__rustpake = true;
  const send = (m) => window.ipc && window.ipc.postMessage(m);
  window.addEventListener('keydown', (e) => {
    const k = e.key, c = e.ctrlKey || e.metaKey;
    if (k === 'F11') { e.preventDefault(); send('fullscreen'); }
    else if (k === 'F5' || (c && !e.shiftKey && (k === 'r' || k === 'R'))) { e.preventDefault(); location.reload(); }
    else if (c && (k === '=' || k === '+')) { e.preventDefault(); send('zoom_in'); }
    else if (c && k === '-') { e.preventDefault(); send('zoom_out'); }
    else if (c && k === '0') { e.preventDefault(); send('zoom_reset'); }
    else if (e.altKey && k === 'ArrowLeft') { e.preventDefault(); history.back(); }
    else if (e.altKey && k === 'ArrowRight') { e.preventDefault(); history.forward(); }
    else if (c && e.shiftKey && (k === 'I' || k === 'i')) { e.preventDefault(); send('devtools'); }
    else if (c && e.shiftKey && (k === 'P' || k === 'p')) { e.preventDefault(); send('pin'); }
    else if (c && k === ',') { e.preventDefault(); send('settings'); }
    else if (c && (k === 't' || k === 'T')) { e.preventDefault(); send('newtab:'); }
    else if (c && (k === 'w' || k === 'W')) { e.preventDefault(); send('closetab'); }
    else if (c && k === 'Tab') { e.preventDefault(); send(e.shiftKey ? 'prevtab' : 'nexttab'); }
  }, true);

  // Report title / url / favicon to the toolbar.
  let last = '';
  const report = () => {
    const ic = document.querySelector('link[rel~="icon"]');
    const s = JSON.stringify([document.title, location.href, ic ? ic.href : location.origin + '/favicon.ico']);
    if (s !== last) { last = s; send('info:' + s); }
  };
  setInterval(report, 1000);
  window.addEventListener('load', report);

  // Middle-click / Ctrl+click on a link → new tab.
  const linkOf = (e) => e.target && e.target.closest && e.target.closest('a[href]');
  window.addEventListener('auxclick', (e) => {
    const a = linkOf(e); if (a && e.button === 1 && /^https?:/.test(a.href)) { e.preventDefault(); send('newtab:' + a.href); }
  }, true);
  window.addEventListener('click', (e) => {
    const a = linkOf(e); if (a && (e.ctrlKey || e.metaKey) && /^https?:/.test(a.href)) { e.preventDefault(); e.stopPropagation(); send('newtab:' + a.href); }
  }, true);

  // Right-click on a link → our menu (other right-clicks keep the normal menu).
  let menu;
  const close = () => { if (menu) { menu.remove(); menu = null; } };
  window.addEventListener('contextmenu', (e) => {
    close();
    const a = linkOf(e); if (!a || !/^https?:/.test(a.href)) return;
    e.preventDefault();
    const href = a.href;
    menu = document.createElement('div');
    const root = menu.attachShadow({ mode: 'closed' });
    const dark = matchMedia('(prefers-color-scheme: dark)').matches;
    root.innerHTML = `<style>
      .m{position:fixed;z-index:2147483647;min-width:210px;padding:5px;border-radius:9px;font:13px "Segoe UI",system-ui,sans-serif;
         background:${dark?'#2b2d31':'#fff'};color:${dark?'#e8e8e8':'#1d1d1f'};box-shadow:0 8px 28px rgba(0,0,0,.28);border:1px solid ${dark?'#3a3c42':'#ddd'}}
      .i{padding:7px 12px;border-radius:6px;cursor:default;white-space:nowrap}.i:hover{background:${dark?'#3b3e45':'#eef0f3'}}
      .s{height:1px;margin:4px 6px;background:${dark?'#3a3c42':'#e5e5e5'}}</style>
      <div class="m"><div class="i" data-a="tab">Open link in new tab</div><div class="i" data-a="ext">Open link in browser</div>
      <div class="s"></div><div class="i" data-a="copy">Copy link address</div></div>`;
    const m = root.querySelector('.m');
    m.style.left = Math.min(e.clientX, innerWidth - 220) + 'px';
    m.style.top = Math.min(e.clientY, innerHeight - 120) + 'px';
    m.addEventListener('mousedown', (ev) => ev.stopPropagation());
    m.addEventListener('click', (ev) => {
      const act = ev.target.dataset.a; close();
      if (act === 'tab') send('newtab:' + href);
      else if (act === 'ext') send('external:' + href);
      else if (act === 'copy') navigator.clipboard.writeText(href).catch(() => {});
    });
    document.documentElement.appendChild(menu);
  }, true);
  window.addEventListener('mousedown', close, true);
  window.addEventListener('blur', close);
  window.addEventListener('keydown', (e) => { if (e.key === 'Escape') close(); }, true);
})();
"#;

const BAR_HTML: &str = r##"<!doctype html><html><head><meta charset="utf-8"><style>
:root{--bg:#f1f3f4;--tab:#fff;--tx:#1f1f1f;--mut:#5f6368;--hov:#e2e4e7;--acc:#e2862a}
@media (prefers-color-scheme:dark){:root{--bg:#1f2023;--tab:#35363a;--tx:#e8eaed;--mut:#9aa0a6;--hov:#2d2e31}}
*{box-sizing:border-box}html,body{margin:0;height:100%;overflow:hidden;background:var(--bg);color:var(--tx);font:12.5px "Segoe UI",system-ui,sans-serif;user-select:none}
.bar{display:flex;align-items:center;height:100%;padding:0 6px;gap:4px}
.tabs{display:flex;gap:3px;flex:1;min-width:0;overflow-x:auto;scrollbar-width:none;align-items:center;height:100%}
.tab{display:flex;align-items:center;gap:7px;height:30px;padding:0 6px 0 10px;border-radius:8px;min-width:60px;max-width:220px;flex:0 1 200px;cursor:default}
.tab:hover{background:var(--hov)}.tab.on{background:var(--tab);box-shadow:0 1px 2px rgba(0,0,0,.15)}
.tab img{width:16px;height:16px;flex:none}.tab span{flex:1;overflow:hidden;white-space:nowrap;text-overflow:ellipsis}
.x{width:20px;height:20px;border-radius:50%;display:grid;place-items:center;color:var(--mut);flex:none;font-size:14px}.x:hover{background:var(--hov);color:var(--tx)}
.title{flex:1;min-width:0;overflow:hidden;white-space:nowrap;text-overflow:ellipsis;padding:0 8px;color:var(--mut)}
.b{width:30px;height:30px;border-radius:8px;display:grid;place-items:center;cursor:default;flex:none;color:var(--mut);font-size:16px}
.b:hover{background:var(--hov);color:var(--tx)}.b img{width:18px;height:18px}.b.on{color:var(--acc);background:var(--hov)}
.b.off img{filter:grayscale(1);opacity:.4}
.sep{width:1px;height:18px;background:var(--hov);margin:0 2px}
</style></head><body><div class="bar">
<div class="tabs" id="tabs"></div><div class="b" id="add" title="New tab (Ctrl+T)">＋</div>
<div class="sep"></div><div id="exts" style="display:flex;gap:2px"></div>
<div class="b" id="pin" title="Pin on top (Ctrl+Shift+P)">📌</div>
<div class="b" id="menu" title="Menu">⋮</div></div>
<script>
const send = m => window.ipc.postMessage(m), $ = id => document.getElementById(id);
const esc = s => (s||'').replace(/[&<>"]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
function render(s) {
  $('add').style.display = s.tabs_enabled ? '' : 'none';
  if (s.tabs_enabled) {
    $('tabs').innerHTML = s.tabs.map(t => `<div class="tab ${t.active?'on':''}" data-id="${t.id}" title="${esc(t.title)}">
      <img src="${esc(t.icon)}" onerror="this.style.visibility='hidden'"><span>${esc(t.title||'New tab')}</span>
      ${s.tabs.length>1?`<div class="x" data-close="${t.id}">×</div>`:''}</div>`).join('');
  } else {
    const t = s.tabs.find(t => t.active) || {};
    $('tabs').innerHTML = `<div class="title">${esc(t.title)}</div>`;
  }
  $('exts').innerHTML = s.exts.map(e => `<div class="b ${e.enabled?'':'off'}" data-ext="${e.id}" title="${esc(e.name)}${e.enabled?(e.popup?'':' (no popup)'):' (disabled)'}">
      ${e.icon?`<img src="${e.icon}">`:'🧩'}</div>`).join('');
  $('pin').className = 'b' + (s.pinned ? ' on' : '');
  $('pin').title = (s.pinned ? 'Unpin' : 'Pin on top') + ' (Ctrl+Shift+P)';
}
document.addEventListener('mousedown', e => {
  const c = e.target.closest('[data-close]'); if (c) { send('close:' + c.dataset.close); return; }
  const t = e.target.closest('[data-id]');
  if (t) { if (e.button === 1) send('close:' + t.dataset.id); else send('tab:' + t.dataset.id); return; }
  const x = e.target.closest('[data-ext]'); if (x) { send('ext:' + x.dataset.ext); return; }
  if (e.target.closest('#add')) send('newtab:');
  else if (e.target.closest('#pin')) send('pin');
  else if (e.target.closest('#menu')) send('menu');
});
document.addEventListener('dblclick', e => { if (!e.target.closest('.tab,.b')) send('newtab:'); });
document.addEventListener('contextmenu', e => e.preventDefault());
send('ready');
</script></body></html>"##;

struct Ctx<'a> {
    cfg: &'a AppConfig,
    proxy: &'a EventLoopProxy<UserEvent>,
    ext_dir: &'a Path,
    internal: &'a [String],
}

/// Shared WebView2 settings — every webview in one profile must use identical options.
fn base_builder<'a>(web: &'a mut WebContext, c: &Ctx) -> WebViewBuilder<'a> {
    let mut b = WebViewBuilder::new_with_web_context(web)
        .with_devtools(c.cfg.devtools)
        .with_clipboard(true)
        .with_autoplay(true);
    if let Some(ua) = &c.cfg.user_agent {
        b = b.with_user_agent(ua);
    }
    #[cfg(windows)]
    {
        use wry::WebViewBuilderExtWindows;
        b = b
            .with_browser_extensions_enabled(true)
            .with_extensions_path(c.ext_dir)
            .with_default_context_menus(!c.cfg.disable_context_menu)
            .with_browser_accelerator_keys(c.cfg.devtools)
            .with_additional_browser_args(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --enable-features=OverlayScrollbar",
            );
    }
    #[cfg(not(windows))]
    let _ = c.ext_dir;
    b
}

fn build_child(b: WebViewBuilder, window: &Window) -> wry::Result<WebView> {
    #[cfg(not(target_os = "linux"))]
    {
        b.build_as_child(window)
    }
    #[cfg(target_os = "linux")]
    {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        b.build_gtk(window.default_vbox().unwrap())
    }
}

fn make_tab(
    web: &mut WebContext,
    window: &Window,
    c: &Ctx,
    id: u32,
    url: &str,
    bounds: Rect,
) -> wry::Result<WebView> {
    let mut init = String::from(PAGE_JS);
    if let Some(css) = &c.cfg.inject_css {
        init.push_str(&format!(
            "document.addEventListener('DOMContentLoaded',()=>{{const s=document.createElement('style');s.textContent={};document.head.appendChild(s);}});",
            serde_json::to_string(css).unwrap_or_default()
        ));
    }
    if let Some(js) = &c.cfg.inject_js {
        init.push_str(&format!(
            "\ndocument.addEventListener('DOMContentLoaded',()=>{{\n{js}\n}});"
        ));
    }
    let (p1, p2) = (c.proxy.clone(), c.proxy.clone());
    let (int1, int2) = (c.internal.to_vec(), c.internal.to_vec());
    let (ext_links, tabs) = (c.cfg.external_links, c.cfg.tabs);
    let b = base_builder(web, c)
        .with_url(url)
        .with_bounds(bounds)
        .with_initialization_script(init)
        .with_ipc_handler(move |req| {
            let _ = p1.send_event(UserEvent::Ipc {
                tab: Some(id),
                msg: req.body().clone(),
            });
        })
        .with_navigation_handler(move |url| {
            if ext_links && is_http(&url) && !host_matches(&url, &int1) {
                open_external(&url);
                return false;
            }
            true
        })
        .with_new_window_req_handler(move |url, features| {
            // Real popup (keeps window.opener) for sign-in flows and sized window.open() calls.
            let auth = AUTH_HOSTS
                .iter()
                .any(|h| host_matches(&url, &[h.to_string()]));
            if !is_http(&url) || auth || features.size.is_some() {
                return NewWindowResponse::Allow;
            }
            if ext_links && !host_matches(&url, &int2) {
                open_external(&url);
            } else if tabs {
                let _ = p2.send_event(UserEvent::NewTab(url));
            } else {
                let _ = p2.send_event(UserEvent::Load { tab: id, url });
            }
            NewWindowResponse::Deny
        })
        .with_download_started_handler(|url, path| {
            if let Some(dl) = dirs::download_dir() {
                let name = path
                    .file_name()
                    .map(|n| n.to_owned())
                    .or_else(|| {
                        url.rsplit('/')
                            .next()
                            .map(|s| s.split('?').next().unwrap_or(s).into())
                    })
                    .unwrap_or_else(|| "download".into());
                *path = dl.join(name);
            }
            true
        });
    build_child(b, window)
}

fn make_bar(web: &mut WebContext, window: &Window, c: &Ctx, bounds: Rect) -> wry::Result<WebView> {
    let p = c.proxy.clone();
    let b = base_builder(web, c)
        .with_html(BAR_HTML)
        .with_bounds(bounds)
        .with_ipc_handler(move |req| {
            let _ = p.send_event(UserEvent::Ipc {
                tab: None,
                msg: req.body().clone(),
            });
        });
    build_child(b, window)
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(w.max(1.0), h.max(1.0)).into(),
    }
}

fn win_size(w: &Window) -> (f64, f64) {
    let s: LogicalSize<f64> = w.inner_size().to_logical(w.scale_factor());
    (s.width, s.height)
}

pub fn run(cfg: AppConfig) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = cfg.data_dir();
    std::fs::create_dir_all(&data_dir)?;
    // "Clear data & log out" leaves a marker, handled before any webview exists.
    if data_dir.join(".clear").exists() {
        let _ = std::fs::remove_dir_all(data_dir.join("profile"));
        let _ = std::fs::remove_file(data_dir.join("session.json"));
        let _ = std::fs::remove_file(data_dir.join(".clear"));
    }
    let settings = settings_path();
    if let Some(sp) = &settings {
        if !sp.exists() {
            let _ = crate::config::write_settings(&cfg, sp);
        }
    }
    let ext_errors = ext::sync(&cfg.extensions, &cfg.disabled_extensions, &data_dir);
    let log = data_dir.join("extensions.log");
    if ext_errors.is_empty() {
        let _ = std::fs::remove_file(&log);
    } else {
        let _ = std::fs::write(&log, ext_errors.join("\n"));
    }
    let ext_dir = data_dir.join("extensions");
    let exts: Vec<ExtInfo> = ext::list(&data_dir);

    let state_file: PathBuf = data_dir.join("window.json");
    let session_file: PathBuf = data_dir.join("session.json");
    let mut state: WindowState = std::fs::read(&state_file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    if state.zoom <= 0.0 {
        state.zoom = cfg.zoom;
    }

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

    // ---- single instance ----------------------------------------------------------------------
    if cfg.single_instance {
        let port = instance_port(&cfg.name);
        let restarted = std::env::args().any(|a| a == "--restarted");
        let mut listener = TcpListener::bind(("127.0.0.1", port));
        for _ in 0..40 {
            if listener.is_ok() || !restarted {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
            listener = TcpListener::bind(("127.0.0.1", port));
        }
        match listener {
            Ok(listener) => {
                let p = proxy.clone();
                std::thread::spawn(move || {
                    for mut s in listener.incoming().flatten() {
                        let mut buf = [0u8; 8];
                        if s.read(&mut buf).is_ok() && buf.starts_with(b"show") {
                            let _ = p.send_event(UserEvent::Show);
                        }
                    }
                });
            }
            Err(_) => {
                if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
                    let _ = s.write_all(b"show");
                    return Ok(());
                }
            }
        }
    }

    // ---- window -----------------------------------------------------------------------------
    let icon_rgba = cfg.icon_png.as_deref().and_then(load_icon);
    let mut wb = WindowBuilder::new()
        .with_title(&cfg.name)
        .with_resizable(cfg.resizable)
        .with_always_on_top(cfg.always_on_top)
        .with_min_inner_size(LogicalSize::new(cfg.min_width, cfg.min_height))
        .with_visible(false);
    if state.width >= 200 && state.height >= 150 {
        wb = wb
            .with_inner_size(PhysicalSize::new(state.width, state.height))
            .with_position(PhysicalPosition::new(state.x, state.y))
            .with_maximized(state.maximized);
    } else {
        wb = wb
            .with_inner_size(LogicalSize::new(cfg.width, cfg.height))
            .with_maximized(cfg.maximized);
    }
    if let Some((rgba, w, h)) = &icon_rgba {
        wb = wb.with_window_icon(Icon::from_rgba(rgba.clone(), *w, *h).ok());
    }
    let window = wb.build(&event_loop)?;
    let mut fullscreen = cfg.fullscreen;
    if fullscreen {
        window.set_fullscreen(Some(Fullscreen::Borderless(None)));
    }

    // ---- webviews -----------------------------------------------------------------------------
    let mut web = WebContext::new(Some(data_dir.join("profile")));
    let mut internal: Vec<String> = cfg.allow_hosts.clone();
    for u in std::iter::once(&cfg.url).chain(cfg.tab_urls.iter()) {
        if let Some(h) = host_of(u) {
            internal.push(base_domain(&h));
        }
    }
    internal.extend(AUTH_HOSTS.iter().map(|s| s.to_string()));

    let session: Session = std::fs::read(&session_file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let (start_urls, mut active) = if cfg.tabs && cfg.restore_tabs && !session.tabs.is_empty() {
        (session.tabs.clone(), session.active)
    } else if cfg.tabs && !cfg.tab_urls.is_empty() {
        (cfg.tab_urls.clone(), 0)
    } else {
        (vec![cfg.url.clone()], 0)
    };

    let toolbar = cfg.toolbar;
    let bar_h = move |fs: bool| if toolbar && !fs { BAR } else { 0.0 };

    let mut next_id: u32 = 1;
    let mut tabs: Vec<Tab> = vec![];
    let bar;
    {
        let c = Ctx {
            cfg: &cfg,
            proxy: &proxy,
            ext_dir: &ext_dir,
            internal: &internal,
        };
        let (w, h) = win_size(&window);
        let top = bar_h(fullscreen);
        active = active.min(start_urls.len() - 1);
        for (i, u) in start_urls.iter().enumerate() {
            let view = make_tab(
                &mut web,
                &window,
                &c,
                next_id,
                u,
                rect(0.0, top, w, h - top),
            )?;
            let _ = view.zoom(state.zoom);
            if i != active {
                let _ = view.set_visible(false);
            }
            tabs.push(Tab {
                id: next_id,
                view,
                title: String::new(),
                url: u.clone(),
                icon: String::new(),
            });
            next_id += 1;
        }
        bar = if toolbar {
            Some(make_bar(&mut web, &window, &c, rect(0.0, 0.0, w, BAR))?)
        } else {
            None
        };
        if fullscreen {
            if let Some(b) = &bar {
                let _ = b.set_visible(false);
            }
        }
    }

    // ---- menu (tray + ⋮ button) -------------------------------------------------------------
    let mut actions: HashMap<MenuId, Action> = HashMap::new();
    let menu = Menu::new();
    let m_show = MenuItem::new(format!("Show {}", cfg.name), true, None);
    let m_new = MenuItem::new("New tab\tCtrl+T", cfg.tabs, None);
    let m_close = MenuItem::new("Close tab\tCtrl+W", cfg.tabs, None);
    let m_pin = CheckMenuItem::new("Pin on top\tCtrl+Shift+P", true, cfg.always_on_top, None);
    let m_reload = MenuItem::new("Reload\tCtrl+R", true, None);
    let m_ext = Submenu::new("Extensions", true);
    if exts.is_empty() {
        let _ = m_ext.append(&MenuItem::new(
            "No extensions — add links in settings",
            false,
            None,
        ));
    }
    for e in &exts {
        let sub = Submenu::new(&e.name, true);
        let open = MenuItem::new("Open", e.enabled && e.popup.is_some(), None);
        let opts = MenuItem::new("Options", e.enabled && e.options.is_some(), None);
        let toggle = CheckMenuItem::new("Enabled (restarts app)", true, e.enabled, None);
        actions.insert(open.id().clone(), Action::ExtPopup(e.id.clone()));
        actions.insert(opts.id().clone(), Action::ExtOptions(e.id.clone()));
        actions.insert(toggle.id().clone(), Action::ExtToggle(e.id.clone()));
        let _ = sub.append_items(&[&open, &opts, &toggle]);
        let _ = m_ext.append(&sub);
    }
    let m_auto = CheckMenuItem::new(
        "Start with Windows",
        cfg!(windows),
        autostart_enabled(&cfg.name),
        None,
    );
    let m_shortcut = MenuItem::new("Create desktop shortcut", cfg!(windows), None);
    let m_settings = MenuItem::new("Edit settings…\tCtrl+,", true, None);
    let m_folder = MenuItem::new("Open app folder", true, None);
    let m_clear = MenuItem::new("Clear data && log out", true, None);
    let m_quit = MenuItem::new("Quit", true, None);
    for (id, a) in [
        (m_show.id(), Action::Show),
        (m_new.id(), Action::NewTab),
        (m_close.id(), Action::CloseTab),
        (m_pin.id(), Action::Pin),
        (m_reload.id(), Action::Reload),
        (m_auto.id(), Action::Autostart),
        (m_shortcut.id(), Action::Shortcut),
        (m_settings.id(), Action::Settings),
        (m_folder.id(), Action::Folder),
        (m_clear.id(), Action::ClearData),
        (m_quit.id(), Action::Quit),
    ] {
        actions.insert(id.clone(), a);
    }
    let (s1, s2, s3, s4) = (
        PredefinedMenuItem::separator(),
        PredefinedMenuItem::separator(),
        PredefinedMenuItem::separator(),
        PredefinedMenuItem::separator(),
    );
    let _ = menu.append_items(&[
        &m_show,
        &s1,
        &m_new,
        &m_close,
        &m_reload,
        &m_pin,
        &s2,
        &m_ext,
        &s3,
        &m_auto,
        &m_shortcut,
        &m_settings,
        &m_folder,
        &m_clear,
        &s4,
        &m_quit,
    ]);
    let p1 = proxy.clone();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = p1.send_event(UserEvent::Menu(e));
    }));
    let _tray = if cfg.tray {
        let p2 = proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |e| {
            let _ = p2.send_event(UserEvent::Tray(e));
        }));
        let mut tb = TrayIconBuilder::new()
            .with_tooltip(&cfg.name)
            .with_menu(Box::new(menu.clone()));
        if let Some((rgba, w, h)) = &icon_rgba {
            if let Ok(i) = tray_icon::Icon::from_rgba(rgba.clone(), *w, *h) {
                tb = tb.with_icon(i);
            }
        }
        tb.build().ok()
    } else {
        None
    };

    if !cfg.start_hidden {
        window.set_visible(true);
        window.set_focus();
    }

    let main_id = window.id();
    let app_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.display().to_string()))
        .unwrap_or_else(|| data_dir.display().to_string());
    let mut zoom = state.zoom;
    let mut pinned = cfg.always_on_top;
    let mut popups: Vec<(tao::window::Window, WebView)> = vec![];
    let mut disabled = cfg.disabled_extensions.clone();

    event_loop.run(
        move |event, target: &EventLoopWindowTarget<UserEvent>, control_flow| {
            *control_flow = ControlFlow::Wait;

            // Queue of actions to run after matching the event (avoids borrow tangles).
            let mut todo: Vec<Action> = vec![];

            match event {
                Event::WindowEvent {
                    window_id, event, ..
                } if window_id != main_id => match event {
                    WindowEvent::CloseRequested => popups.retain(|(w, _)| w.id() != window_id),
                    WindowEvent::Resized(_) => {
                        if let Some((w, v)) = popups.iter().find(|(w, _)| w.id() == window_id) {
                            let (pw, ph) = win_size(w);
                            let _ = v.set_bounds(rect(0.0, 0.0, pw, ph));
                        }
                    }
                    _ => {}
                },
                Event::WindowEvent { event, .. } => match event {
                    WindowEvent::CloseRequested => {
                        save_window(&state_file, &window, zoom);
                        if cfg.tray {
                            window.set_visible(false);
                        } else {
                            *control_flow = ControlFlow::Exit;
                        }
                    }
                    WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                        layout(&window, &tabs, &bar, bar_h(fullscreen));
                        save_window(&state_file, &window, zoom);
                    }
                    WindowEvent::Moved(_) => save_window(&state_file, &window, zoom),
                    _ => {}
                },
                Event::UserEvent(ev) => match ev {
                    UserEvent::Show => todo.push(Action::Show),
                    UserEvent::NewTab(url) => {
                        if !cfg.tabs {
                            if let Some(t) = tabs.get(active) {
                                let _ = t.view.load_url(&url);
                            }
                        } else {
                            let c = Ctx {
                                cfg: &cfg,
                                proxy: &proxy,
                                ext_dir: &ext_dir,
                                internal: &internal,
                            };
                            let (w, h) = win_size(&window);
                            let top = bar_h(fullscreen);
                            if let Ok(view) = make_tab(
                                &mut web,
                                &window,
                                &c,
                                next_id,
                                &url,
                                rect(0.0, top, w, h - top),
                            ) {
                                let _ = view.zoom(zoom);
                                tabs.push(Tab {
                                    id: next_id,
                                    view,
                                    title: String::new(),
                                    url,
                                    icon: String::new(),
                                });
                                next_id += 1;
                                active = tabs.len() - 1;
                                activate(&tabs, active);
                                render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                                save_session(&session_file, &cfg, &tabs, active);
                            }
                        }
                    }
                    UserEvent::Load { tab, url } => {
                        if let Some(t) = tabs.iter().find(|t| t.id == tab) {
                            let _ = t.view.load_url(&url);
                        }
                    }
                    UserEvent::Ipc { tab, msg } => {
                        let (cmd, arg) = msg.split_once(':').unwrap_or((msg.as_str(), ""));
                        match cmd {
                            "ready" => render(&bar, &window, &cfg, &tabs, active, pinned, &exts),
                            "info" => {
                                if let (Some(id), Ok((title, url, icon))) =
                                    (tab, serde_json::from_str::<(String, String, String)>(arg))
                                {
                                    if let Some(t) = tabs.iter_mut().find(|t| t.id == id) {
                                        t.title = title;
                                        t.url = url;
                                        t.icon = icon;
                                    }
                                    render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                                    save_session(&session_file, &cfg, &tabs, active);
                                }
                            }
                            "tab" => {
                                if let Some(i) = arg
                                    .parse::<u32>()
                                    .ok()
                                    .and_then(|id| tabs.iter().position(|t| t.id == id))
                                {
                                    active = i;
                                    activate(&tabs, active);
                                    render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                                    save_session(&session_file, &cfg, &tabs, active);
                                }
                            }
                            "close" | "closetab" => {
                                let id = if cmd == "close" {
                                    arg.parse::<u32>().ok()
                                } else {
                                    tabs.get(active).map(|t| t.id)
                                };
                                if tabs.len() > 1 {
                                    if let Some(i) =
                                        id.and_then(|id| tabs.iter().position(|t| t.id == id))
                                    {
                                        tabs.remove(i);
                                        if i < active || active >= tabs.len() {
                                            active = active.saturating_sub(1);
                                        }
                                        activate(&tabs, active);
                                        render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                                        save_session(&session_file, &cfg, &tabs, active);
                                    }
                                }
                            }
                            "nexttab" | "prevtab" if tabs.len() > 1 => {
                                let n = tabs.len();
                                active = if cmd == "nexttab" {
                                    (active + 1) % n
                                } else {
                                    (active + n - 1) % n
                                };
                                activate(&tabs, active);
                                render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                            }
                            "newtab" => {
                                let url = if arg.is_empty() {
                                    cfg.url.clone()
                                } else {
                                    arg.to_string()
                                };
                                let _ = proxy.send_event(UserEvent::NewTab(url));
                            }
                            "external" => open_external(arg),
                            "ext" => todo.push(Action::ExtPopup(arg.to_string())),
                            "pin" => todo.push(Action::Pin),
                            "settings" => todo.push(Action::Settings),
                            "menu" => {
                                #[cfg(windows)]
                                {
                                    use tao::platform::windows::WindowExtWindows;
                                    use tray_icon::menu::ContextMenu;
                                    let (w, _) = win_size(&window);
                                    unsafe {
                                        menu.show_context_menu_for_hwnd(
                                            window.hwnd() as _,
                                            Some(LogicalPosition::new(w - 240.0, BAR).into()),
                                        );
                                    }
                                }
                            }
                            "fullscreen" => {
                                fullscreen = window.fullscreen().is_none();
                                window.set_fullscreen(if fullscreen {
                                    Some(Fullscreen::Borderless(None))
                                } else {
                                    None
                                });
                                layout(&window, &tabs, &bar, bar_h(fullscreen));
                            }
                            "zoom_in" | "zoom_out" | "zoom_reset" => {
                                zoom = match cmd {
                                    "zoom_in" => (zoom + 0.1).min(3.0),
                                    "zoom_out" => (zoom - 0.1).max(0.3),
                                    _ => 1.0,
                                };
                                for t in &tabs {
                                    let _ = t.view.zoom(zoom);
                                }
                                save_window(&state_file, &window, zoom);
                            }
                            "devtools" if cfg.devtools => {
                                if let Some(t) = tabs.get(active) {
                                    t.view.open_devtools();
                                }
                            }
                            _ => {}
                        }
                    }
                    UserEvent::Menu(e) => {
                        if let Some(a) = actions.get(&e.id).cloned() {
                            todo.push(a);
                        }
                    }
                    UserEvent::Tray(TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    }) => {
                        if window.is_visible() && !window.is_minimized() {
                            window.set_visible(false);
                        } else {
                            todo.push(Action::Show);
                        }
                    }
                    UserEvent::Tray(_) => {}
                },
                _ => {}
            }

            for a in todo {
                match a {
                    Action::Show => {
                        window.set_visible(true);
                        window.set_minimized(false);
                        window.set_focus();
                    }
                    Action::NewTab => {
                        let _ = proxy.send_event(UserEvent::NewTab(cfg.url.clone()));
                    }
                    Action::CloseTab => {
                        let _ = proxy.send_event(UserEvent::Ipc {
                            tab: None,
                            msg: "closetab".into(),
                        });
                    }
                    Action::Pin => {
                        pinned = !pinned;
                        window.set_always_on_top(pinned);
                        for (w, _) in &popups {
                            w.set_always_on_top(pinned);
                        }
                        m_pin.set_checked(pinned);
                        let _ = patch_settings(serde_json::json!({ "always_on_top": pinned }));
                        render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                    }
                    Action::Reload => {
                        if let Some(t) = tabs.get(active) {
                            let _ = t.view.reload();
                        }
                    }
                    Action::ExtPopup(ref id) | Action::ExtOptions(ref id) => {
                        let is_opts = matches!(a, Action::ExtOptions(_));
                        let Some(e) = exts.iter().find(|e| &e.id == id && e.enabled) else {
                            continue;
                        };
                        let url = if is_opts {
                            e.options.clone()
                        } else {
                            e.popup.clone().or(e.options.clone())
                        };
                        let Some(url) = url else { continue };
                        // Extension UI in a small window centred over the app.
                        let (pw, ph) = if is_opts || e.popup.is_none() {
                            (900.0, 700.0)
                        } else {
                            (420.0, 600.0)
                        };
                        let scale = window.scale_factor();
                        let wpos = window
                            .outer_position()
                            .unwrap_or_default()
                            .to_logical::<f64>(scale);
                        let (ww, wh) = win_size(&window);
                        let built = WindowBuilder::new()
                            .with_title(&e.name)
                            .with_inner_size(LogicalSize::new(pw, ph))
                            .with_position(LogicalPosition::new(
                                wpos.x + ((ww - pw) / 2.0).max(0.0),
                                wpos.y + ((wh - ph) / 2.0).max(0.0),
                            ))
                            .with_always_on_top(pinned)
                            .build(target);
                        if let Ok(pwin) = built {
                            let c = Ctx {
                                cfg: &cfg,
                                proxy: &proxy,
                                ext_dir: &ext_dir,
                                internal: &internal,
                            };
                            let b = base_builder(&mut web, &c)
                                .with_url(&url)
                                .with_bounds(rect(0.0, 0.0, pw, ph));
                            if let Ok(v) = build_child(b, &pwin) {
                                popups.push((pwin, v));
                            }
                        }
                    }
                    Action::ExtToggle(id) => {
                        if disabled.contains(&id) {
                            disabled.retain(|d| d != &id);
                        } else {
                            disabled.push(id);
                        }
                        let _ =
                            patch_settings(serde_json::json!({ "disabled_extensions": disabled }));
                        save_window(&state_file, &window, zoom);
                        restart();
                    }
                    Action::Autostart => {
                        set_autostart(&cfg.name, !autostart_enabled(&cfg.name));
                        m_auto.set_checked(autostart_enabled(&cfg.name));
                    }
                    Action::Shortcut => {
                        if let Ok(exe) = std::env::current_exe() {
                            crate::pack::create_shortcut(&exe, &cfg.name);
                        }
                    }
                    Action::Settings => open_settings(settings.as_deref()),
                    Action::Folder => open_external(&app_dir),
                    Action::ClearData => {
                        let _ = std::fs::write(data_dir.join(".clear"), b"1");
                        restart();
                    }
                    Action::Quit => {
                        save_window(&state_file, &window, zoom);
                        *control_flow = ControlFlow::Exit;
                    }
                }
            }
        },
    );
}

fn layout(window: &Window, tabs: &[Tab], bar: &Option<WebView>, top: f64) {
    let (w, h) = win_size(window);
    if let Some(b) = bar {
        let _ = b.set_visible(top > 0.0);
        let _ = b.set_bounds(rect(0.0, 0.0, w, BAR));
    }
    for t in tabs {
        let _ = t.view.set_bounds(rect(0.0, top, w, h - top));
    }
}

fn activate(tabs: &[Tab], i: usize) {
    for (j, t) in tabs.iter().enumerate() {
        let _ = t.view.set_visible(j == i);
    }
    if let Some(t) = tabs.get(i) {
        let _ = t.view.focus();
    }
}

fn render(
    bar: &Option<WebView>,
    window: &Window,
    cfg: &AppConfig,
    tabs: &[Tab],
    active: usize,
    pinned: bool,
    exts: &[ExtInfo],
) {
    if let Some(b) = bar {
        let st = serde_json::json!({
            "tabs_enabled": cfg.tabs,
            "pinned": pinned,
            "tabs": tabs.iter().enumerate().map(|(i, t)| serde_json::json!({
                "id": t.id, "title": t.title, "icon": t.icon, "active": i == active
            })).collect::<Vec<_>>(),
            "exts": exts,
        });
        let _ = b.evaluate_script(&format!("render({st})"));
    }
    if let Some(t) = tabs.get(active) {
        window.set_title(if t.title.is_empty() {
            &cfg.name
        } else {
            &t.title
        });
    }
}

fn save_session(file: &Path, cfg: &AppConfig, tabs: &[Tab], active: usize) {
    if cfg.tabs {
        let s = Session {
            tabs: tabs.iter().map(|t| t.url.clone()).collect(),
            active,
        };
        if let Ok(b) = serde_json::to_vec(&s) {
            let _ = std::fs::write(file, b);
        }
    }
}

fn save_window(file: &Path, w: &Window, zoom: f64) {
    let maximized = w.is_maximized();
    let mut s = std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice::<WindowState>(&b).ok())
        .unwrap_or_default();
    s.maximized = maximized;
    s.zoom = zoom;
    if !maximized && !w.is_minimized() && w.fullscreen().is_none() {
        if let Ok(p) = w.outer_position() {
            if p.x > -10000 && p.y > -10000 {
                s.x = p.x;
                s.y = p.y;
            }
        }
        let sz = w.inner_size();
        if sz.width > 0 {
            s.width = sz.width;
            s.height = sz.height;
        }
    }
    if let Ok(b) = serde_json::to_vec(&s) {
        let _ = std::fs::write(file, b);
    }
}
