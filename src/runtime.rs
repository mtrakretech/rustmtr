use crate::config::AppConfig;
use crate::pack::host_of;
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use tao::{
    dpi::{LogicalSize, PhysicalPosition, PhysicalSize},
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::{Fullscreen, Icon, Window, WindowBuilder},
};
use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent,
};
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

#[derive(Debug)]
enum UserEvent {
    Show,
    Load(String),
    Ipc(String),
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

pub fn fatal(msg: &str) -> ! {
    eprintln!("rustpake: {msg}");
    #[cfg(windows)]
    {
        // Tiny message box via PowerShell-free path: write a log next to the profile.
        if let Some(cfg) = crate::config::read_embedded() {
            let _ = std::fs::create_dir_all(cfg.data_dir());
            let _ = std::fs::write(cfg.data_dir().join("error.log"), msg);
        }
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

fn open_external(url: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", url])
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .spawn();
    }
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

/// Open the app's JSON settings in Notepad (changes apply on next launch).
fn open_settings(path: Option<&std::path::Path>) {
    let Some(p) = path else { return };
    #[cfg(windows)]
    let _ = std::process::Command::new("notepad").arg(p).spawn();
    #[cfg(not(windows))]
    open_external(&p.display().to_string());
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

fn is_internal(url: &str, base: &str, extra: &[String]) -> bool {
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return true; // about:, blob:, data:, javascript: …
    }
    let Some(h) = host_of(url) else { return true };
    let matches = |d: &str| h == d || h.ends_with(&format!(".{d}"));
    matches(base) || extra.iter().any(|d| matches(d))
}

fn load_icon(png: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(png).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some((img.into_raw(), w, h))
}

const SHORTCUTS_JS: &str = r#"
(() => {
  if (window.__rustpake) return; window.__rustpake = true;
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
    else if (c && k === ',') { e.preventDefault(); send('settings'); }
  }, true);
  // Mirror page title / unread counters ("(3) Telegram") into the window title.
  const t = () => send('title:' + document.title);
  new MutationObserver(t).observe(document.querySelector('title') || document.documentElement, { subtree: true, childList: true, characterData: true });
  window.addEventListener('load', t);
})();
"#;

pub fn run(cfg: AppConfig) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = cfg.data_dir();
    std::fs::create_dir_all(&data_dir)?;
    let settings = crate::config::settings_path();
    if let Some(sp) = &settings {
        if !sp.exists() {
            let _ = crate::config::write_settings(&cfg, sp);
        }
    }
    let ext_dir = data_dir.join("extensions");
    let ext_errors = crate::ext::sync(&cfg.extensions, &ext_dir);
    let log = data_dir.join("extensions.log");
    if ext_errors.is_empty() {
        let _ = std::fs::remove_file(&log);
    } else {
        let _ = std::fs::write(&log, ext_errors.join("\n"));
    }
    let state_file: PathBuf = data_dir.join("window.json");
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
        match TcpListener::bind(("127.0.0.1", port)) {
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
    if cfg.fullscreen {
        window.set_fullscreen(Some(Fullscreen::Borderless(None)));
    }

    // ---- webview (persistent profile = logins survive reboots) ------------------------------
    let mut ctx = WebContext::new(Some(data_dir.join("profile")));
    let base = host_of(&cfg.url)
        .map(|h| base_domain(&h))
        .unwrap_or_default();
    let mut init = String::from(SHORTCUTS_JS);
    if let Some(css) = &cfg.inject_css {
        init.push_str(&format!(
            "document.addEventListener('DOMContentLoaded',()=>{{const s=document.createElement('style');s.textContent={};document.head.appendChild(s);}});",
            serde_json::to_string(css)?
        ));
    }
    if let Some(js) = &cfg.inject_js {
        init.push_str(&format!(
            "\ndocument.addEventListener('DOMContentLoaded',()=>{{\n{js}\n}});"
        ));
    }

    let p_ipc = proxy.clone();
    let p_new = proxy.clone();
    let (b1, x1, ext1) = (base.clone(), cfg.allow_hosts.clone(), cfg.external_links);
    let (b2, x2, ext2) = (base.clone(), cfg.allow_hosts.clone(), cfg.external_links);

    let mut builder = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_url(&cfg.url)
        .with_initialization_script(init)
        .with_devtools(cfg.devtools)
        .with_clipboard(true)
        .with_autoplay(true)
        .with_focused(true)
        .with_ipc_handler(move |req| {
            let _ = p_ipc.send_event(UserEvent::Ipc(req.body().clone()));
        })
        .with_navigation_handler(move |url| {
            if ext1 && !is_internal(&url, &b1, &x1) {
                open_external(&url);
                return false;
            }
            true
        })
        .with_new_window_req_handler(move |url, _features| {
            if ext2 && !is_internal(&url, &b2, &x2) {
                open_external(&url);
            } else if url.starts_with("http") {
                let _ = p_new.send_event(UserEvent::Load(url));
            } else {
                return NewWindowResponse::Allow;
            }
            NewWindowResponse::Deny
        })
        .with_download_started_handler(|url, path| {
            // Save straight into the user's Downloads folder, keeping the suggested name.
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
    if let Some(ua) = &cfg.user_agent {
        builder = builder.with_user_agent(ua);
    }
    #[cfg(windows)]
    {
        use wry::WebViewBuilderExtWindows;
        builder = builder
            .with_browser_extensions_enabled(true)
            .with_extensions_path(&ext_dir)
            .with_default_context_menus(!cfg.disable_context_menu)
            .with_browser_accelerator_keys(cfg.devtools)
            // Faster startup / less background work.
            .with_additional_browser_args(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --enable-features=OverlayScrollbar",
            );
    }

    #[cfg(not(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    )))]
    let webview = builder.build(&window)?;
    #[cfg(any(
        target_os = "linux",
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd"
    ))]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().unwrap())?
    };
    let _ = webview.zoom(state.zoom);

    // ---- tray -------------------------------------------------------------------------------
    let item_show = MenuItem::new(format!("Show {}", cfg.name), true, None);
    let item_reload = MenuItem::new("Reload", true, None);
    let item_top = MenuItem::new("Toggle always on top", true, None);
    let item_settings = MenuItem::new("Edit settings…", true, None);
    let item_data = MenuItem::new("Open data folder", true, None);
    let item_quit = MenuItem::new("Quit", true, None);
    let _tray = if cfg.tray {
        let menu = Menu::new();
        let _ = menu.append_items(&[
            &item_show,
            &item_reload,
            &item_top,
            &PredefinedMenuItem::separator(),
            &item_settings,
            &item_data,
            &PredefinedMenuItem::separator(),
            &item_quit,
        ]);
        let p1 = proxy.clone();
        MenuEvent::set_event_handler(Some(move |e| {
            let _ = p1.send_event(UserEvent::Menu(e));
        }));
        let p2 = proxy.clone();
        TrayIconEvent::set_event_handler(Some(move |e| {
            let _ = p2.send_event(UserEvent::Tray(e));
        }));
        let mut tb = TrayIconBuilder::new()
            .with_tooltip(&cfg.name)
            .with_menu(Box::new(menu));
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

    let save = move |w: &Window, zoom: f64| {
        let maximized = w.is_maximized();
        let mut s = std::fs::read(&state_file)
            .ok()
            .and_then(|b| serde_json::from_slice::<WindowState>(&b).ok())
            .unwrap_or_default();
        s.maximized = maximized;
        s.zoom = zoom;
        if !maximized && !w.is_minimized() && w.fullscreen().is_none() {
            if let Ok(p) = w.outer_position() {
                // ignore off-screen minimized coordinates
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
            let _ = std::fs::write(&state_file, b);
        }
    };

    let show = |w: &Window| {
        w.set_visible(true);
        w.set_minimized(false);
        w.set_focus();
    };

    let data_dir_s = data_dir.display().to_string();
    let name = cfg.name.clone();
    let tray_enabled = cfg.tray;
    let mut zoom = state.zoom;
    let mut on_top = cfg.always_on_top;

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent { event, .. } => match event {
                WindowEvent::CloseRequested => {
                    save(&window, zoom);
                    if tray_enabled {
                        window.set_visible(false);
                    } else {
                        *control_flow = ControlFlow::Exit;
                    }
                }
                WindowEvent::Moved(_) | WindowEvent::Resized(_) => save(&window, zoom),
                _ => {}
            },
            Event::UserEvent(ev) => match ev {
                UserEvent::Show => show(&window),
                UserEvent::Load(u) => {
                    let _ = webview.load_url(&u);
                }
                UserEvent::Ipc(msg) => match msg.as_str() {
                    "fullscreen" => {
                        let fs = window.fullscreen().is_some();
                        window.set_fullscreen(if fs {
                            None
                        } else {
                            Some(Fullscreen::Borderless(None))
                        });
                    }
                    "zoom_in" | "zoom_out" | "zoom_reset" => {
                        zoom = match msg.as_str() {
                            "zoom_in" => (zoom + 0.1).min(3.0),
                            "zoom_out" => (zoom - 0.1).max(0.3),
                            _ => 1.0,
                        };
                        let _ = webview.zoom(zoom);
                        save(&window, zoom);
                    }
                    "settings" => open_settings(settings.as_deref()),
                    "devtools" => {
                        if cfg.devtools {
                            webview.open_devtools();
                        }
                    }
                    m if m.starts_with("title:") => {
                        let t = m[6..].trim();
                        window.set_title(if t.is_empty() { &name } else { t });
                    }
                    _ => {}
                },
                UserEvent::Menu(e) => {
                    if e.id == *item_show.id() {
                        show(&window);
                    } else if e.id == *item_reload.id() {
                        let _ = webview.reload();
                    } else if e.id == *item_top.id() {
                        on_top = !on_top;
                        window.set_always_on_top(on_top);
                    } else if e.id == *item_settings.id() {
                        open_settings(settings.as_deref());
                    } else if e.id == *item_data.id() {
                        open_external(&data_dir_s);
                    } else if e.id == *item_quit.id() {
                        save(&window, zoom);
                        *control_flow = ControlFlow::Exit;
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
                        show(&window);
                    }
                }
                UserEvent::Tray(_) => {}
            },
            _ => {}
        }
    });
}
