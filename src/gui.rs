//! rustpake GUI: app manager + creator + shared extension library.
//! Double-click rustpake.exe → this window. Built on the same WebView2 stack (adds ~0 MB).

use crate::config::{read_app, AppConfig};
use crate::ext;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    window::WindowBuilder,
};
use wry::WebViewBuilder;

#[derive(Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum Msg {
    Build(Req),
    Launch { path: String },
    Reveal { path: String },
    Apps { root: String },
    Update { path: String },
    UpdateAll { root: String },
    Delete { path: String },
    Settings { path: String },
    Shortcut { path: String },
    Exts { root: String },
    ExtAdd { root: String, link: String },
    ExtRemove { root: String, id: String },
    ExtToggle { path: String, id: String, on: bool },
    OpenUrl { url: String },
}

enum UserEvent {
    Ipc(String),
    Js(String),
}

#[derive(Serialize)]
struct AppInfo {
    name: String,
    exe: String,
    url: String,
    icon: Option<String>,
    extensions: Vec<String>,
    built_with: String,
    outdated: bool,
    running: bool,
    tabs: bool,
    tray: bool,
    portable: bool,
    size_mb: f64,
}

fn dir_size(p: &Path) -> u64 {
    std::fs::read_dir(p)
        .map(|rd| {
            rd.flatten()
                .map(|e| match e.file_type() {
                    Ok(t) if t.is_dir() => dir_size(&e.path()),
                    _ => e.metadata().map(|m| m.len()).unwrap_or(0),
                })
                .sum()
        })
        .unwrap_or(0)
}

fn is_running(name: &str) -> bool {
    let port = crate::runtime::instance_port(name);
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        std::time::Duration::from_millis(60),
    )
    .is_ok()
}

/// Every app under `root` (`<root>\<Name>\<Name>.exe`). Folders starting with `_` are skipped.
fn list_apps(root: &Path) -> Vec<AppInfo> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir(root) else {
        return out;
    };
    let mut dirs: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort_by_key(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase()));
    for d in dirs {
        let dname = d
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if dname.starts_with('_') {
            continue;
        }
        let ext = if cfg!(windows) { ".exe" } else { "" };
        let mut exe = d.join(format!("{dname}{ext}"));
        if !exe.exists() {
            // any exe in the folder that is a rustpake app
            match std::fs::read_dir(&d).ok().and_then(|rd| {
                rd.flatten().map(|e| e.path()).find(|p| {
                    p.extension().map(|x| x == "exe").unwrap_or(false) && read_app(p).is_some()
                })
            }) {
                Some(p) => exe = p,
                None => continue,
            }
        }
        let Some(cfg) = read_app(&exe) else { continue };
        out.push(AppInfo {
            icon: cfg
                .icon_png
                .as_deref()
                .map(|b| format!("data:image/png;base64,{}", ext::b64(b))),
            running: is_running(&cfg.name),
            outdated: cfg.built_with != env!("CARGO_PKG_VERSION"),
            built_with: if cfg.built_with.is_empty() {
                "old".into()
            } else {
                cfg.built_with.clone()
            },
            size_mb: dir_size(&d) as f64 / 1_048_576.0,
            exe: exe.display().to_string(),
            name: cfg.name,
            url: cfg.url,
            extensions: cfg.extensions,
            tabs: cfg.tabs,
            tray: cfg.tray,
            portable: cfg.portable,
        });
    }
    out
}

fn js_call(f: &str, v: impl Serialize) -> String {
    format!(
        "{f}({})",
        serde_json::to_string(&v).unwrap_or_else(|_| "null".into())
    )
}

fn ext_state(root: &Path) -> serde_json::Value {
    let lib = ext::list(&root.join("_extensions"), &[], None);
    let apps: Vec<_> = list_apps(root)
        .into_iter()
        .map(|a| serde_json::json!({ "name": a.name, "exe": a.exe, "icon": a.icon, "entries": a.extensions }))
        .collect();
    // Which library extensions each app uses (by id)
    let used: Vec<_> = apps
        .iter()
        .map(|a| {
            let entries: Vec<String> =
                serde_json::from_value(a["entries"].clone()).unwrap_or_default();
            lib.iter()
                .filter(|e| {
                    entries
                        .iter()
                        .any(|x| ext::entry_matches(x, &e.id, &e.folder))
                })
                .map(|e| e.id.clone())
                .collect::<Vec<_>>()
        })
        .collect();
    serde_json::json!({ "lib": lib, "apps": apps, "used": used })
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Req {
    url: String,
    name: String,
    out: String,
    icon: Option<Vec<u8>>,
    width: u32,
    height: u32,
    zoom: f64,
    user_agent: String,
    inject_css: String,
    tray: bool,
    start_hidden: bool,
    maximized: bool,
    always_on_top: bool,
    single_instance: bool,
    external_links: bool,
    devtools: bool,
    no_context_menu: bool,
    portable: bool,
    extensions: String,
    tabs: bool,
    toolbar: bool,
    tab_urls: String,
    shortcut: bool,
    /// Bulk mode: one app per line `Name | URL | ext ext`.
    bulk: String,
}

fn default_out() -> PathBuf {
    crate::pack::default_root()
}

fn lines(s: &str) -> Vec<String> {
    s.lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect()
}

/// Close the console window Windows opens when the exe is double-clicked from Explorer.
fn hide_own_console() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
        let mut ids = [0u32; 4];
        // Only us attached → console was created just for this process (double-click).
        if GetConsoleProcessList(ids.as_mut_ptr(), 4) <= 1 {
            FreeConsole();
        }
    }
}

/// Returns the created exe paths (one, or many in bulk mode) and per-line errors.
fn do_build(r: Req) -> Result<(Vec<PathBuf>, Vec<String>), String> {
    let is_bulk = !r.bulk.trim().is_empty();
    if !is_bulk && r.url.trim().is_empty() {
        return Err("Please enter a URL".into());
    }
    let cfg = AppConfig {
        width: if r.width >= 300 { r.width } else { 1200 },
        height: if r.height >= 200 { r.height } else { 800 },
        zoom: if r.zoom > 0.2 { r.zoom } else { 1.0 },
        user_agent: (!r.user_agent.trim().is_empty()).then(|| r.user_agent.trim().to_string()),
        inject_css: (!r.inject_css.trim().is_empty()).then(|| r.inject_css.clone()),
        tray: r.tray || r.start_hidden,
        start_hidden: r.start_hidden,
        maximized: r.maximized,
        always_on_top: r.always_on_top,
        single_instance: r.single_instance,
        external_links: r.external_links,
        devtools: r.devtools,
        disable_context_menu: r.no_context_menu,
        portable: r.portable,
        extensions: lines(&r.extensions),
        tabs: r.tabs,
        toolbar: r.toolbar,
        tab_urls: lines(&r.tab_urls),
        ..Default::default()
    };
    let icon = match r.icon {
        Some(bytes) if !bytes.is_empty() => {
            Some(image::load_from_memory(&bytes).map_err(|e| format!("Icon: {e}"))?)
        }
        _ => None,
    };
    let out = if r.out.trim().is_empty() {
        default_out()
    } else {
        PathBuf::from(r.out.trim())
    };
    if is_bulk {
        let (mut ok, mut errs) = (vec![], vec![]);
        for res in crate::pack::bulk_build(&r.bulk, &cfg, &out, r.shortcut) {
            match res {
                Ok(p) => ok.push(p),
                Err(e) => errs.push(e),
            }
        }
        if ok.is_empty() && !errs.is_empty() {
            return Err(errs.join("\n"));
        }
        return Ok((ok, errs));
    }
    let name = r.name.trim();
    let exe = crate::pack::build(
        cfg,
        r.url.trim().to_string(),
        (!name.is_empty()).then(|| name.to_string()),
        icon,
        out,
    )?;
    if r.shortcut {
        crate::pack::create_shortcut(&exe, &exe.file_stem().unwrap_or_default().to_string_lossy());
    }
    Ok((vec![exe], vec![]))
}

fn spawn(cmd: &str, args: &[&str]) {
    let mut c = std::process::Command::new(cmd);
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let _ = c.spawn();
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    hide_own_console();
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    // Open at ~80% of the screen, centred, whatever the resolution / scaling.
    let (mut w, mut h, mut x, mut y) = (1180.0, 820.0, 100.0, 60.0);
    if let Some(m) = event_loop.primary_monitor() {
        let sz: LogicalSize<f64> = m.size().to_logical(m.scale_factor());
        w = (sz.width * 0.8).clamp(900.0, 2200.0);
        h = (sz.height * 0.85).clamp(620.0, 1500.0);
        let pos: tao::dpi::LogicalPosition<f64> = m.position().to_logical(m.scale_factor());
        x = pos.x + (sz.width - w) / 2.0;
        y = pos.y + (sz.height - h) / 2.0;
    }
    let window = WindowBuilder::new()
        .with_title(format!("rustpake {}", env!("CARGO_PKG_VERSION")))
        .with_inner_size(LogicalSize::new(w, h))
        .with_position(tao::dpi::LogicalPosition::new(x, y))
        .with_min_inner_size(LogicalSize::new(820, 560))
        .build(&event_loop)?;

    let html = PAGE
        .replace(
            "{{OUT}}",
            // Goes into an HTML attribute (value="…"), not a JS string: HTML-escape only.
            &default_out()
                .display()
                .to_string()
                .replace('&', "&amp;")
                .replace('"', "&quot;")
                .replace('<', "&lt;"),
        )
        .replace("{{VERSION}}", env!("CARGO_PKG_VERSION"))
        .replace(
            "{{START}}",
            &std::env::var("RUSTPAKE_PAGE").unwrap_or_else(|_| "apps".into()),
        );
    let mut ctx = wry::WebContext::new(Some(
        dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("rustpake")
            .join("_packer"),
    ));
    let p = proxy.clone();
    #[allow(unused_mut)]
    let mut builder = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_html(html)
        .with_ipc_handler(move |req| {
            let _ = p.send_event(UserEvent::Ipc(req.body().clone()));
        });
    // Testing hook (same as the apps): RUSTPAKE_DEBUG_PORT exposes the page over CDP.
    #[cfg(windows)]
    if let Ok(port) = std::env::var("RUSTPAKE_DEBUG_PORT") {
        use wry::WebViewBuilderExtWindows;
        builder = builder.with_additional_browser_args(&format!("--remote-debugging-port={port}"));
    }

    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window)?;
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().unwrap())?
    };

    // Run slow work off the UI thread, then call a JS function with the result.
    let bg = move |p: tao::event_loop::EventLoopProxy<UserEvent>,
                   f: Box<dyn FnOnce() -> String + Send>| {
        std::thread::spawn(move || {
            let js = f();
            let _ = p.send_event(UserEvent::Js(js));
        });
    };

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *control_flow = ControlFlow::Exit,
            Event::UserEvent(UserEvent::Js(js)) => {
                let _ = webview.evaluate_script(&js);
            }
            Event::UserEvent(UserEvent::Ipc(body)) => {
                let p = proxy.clone();
                match serde_json::from_str::<Msg>(&body) {
                    Ok(Msg::Build(r)) => bg(
                        p,
                        Box::new(move || {
                            let t = std::time::Instant::now();
                            match do_build(r) {
                                Ok((paths, errs)) => format!(
                                    "onDone({}, {}, {})",
                                    serde_json::to_string(
                                        &paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>()
                                    )
                                    .unwrap(),
                                    t.elapsed().as_millis(),
                                    serde_json::to_string(&errs).unwrap()
                                ),
                                Err(e) => js_call("onError", e),
                            }
                        }),
                    ),
                    Ok(Msg::Launch { path }) => {
                        let mut c = std::process::Command::new(&path);
                        if let Some(d) = Path::new(&path).parent() {
                            c.current_dir(d);
                        }
                        // The app must not inherit our test/debug env.
                        c.env_remove("RUSTPAKE_DEBUG_PORT").env_remove("RUSTPAKE_PAGE");
                        match c.spawn() {
                            Ok(_) => bg(p, Box::new(|| {
                                std::thread::sleep(std::time::Duration::from_millis(1500));
                                "refreshApps()".into()
                            })),
                            Err(e) => {
                                let _ = webview.evaluate_script(&js_call("toast", format!("✖ Could not start {path}: {e}")));
                            }
                        }
                    }
                    Ok(Msg::Reveal { path }) => {
                        #[cfg(windows)]
                        spawn("explorer", &[&format!("/select,{path}")]);
                        #[cfg(not(windows))]
                        spawn("xdg-open", &[&Path::new(&path).parent().map(|p| p.display().to_string()).unwrap_or_default()]);
                    }
                    Ok(Msg::OpenUrl { url }) => crate::runtime::open_external(&url),
                    Ok(Msg::Apps { root }) => bg(p, Box::new(move || js_call("onApps", list_apps(Path::new(&root))))),
                    Ok(Msg::Update { path }) => bg(
                        p,
                        Box::new(move || match crate::pack::update_app(Path::new(&path)) {
                            Ok(()) => js_call("toast", format!("✔ Updated {}", Path::new(&path).file_stem().unwrap_or_default().to_string_lossy())) + ";refreshApps()",
                            Err(e) => js_call("toast", format!("✖ {e}")),
                        }),
                    ),
                    Ok(Msg::UpdateAll { root }) => bg(
                        p,
                        Box::new(move || {
                            let apps = list_apps(Path::new(&root));
                            let (mut ok, mut errs) = (0, vec![]);
                            for a in apps.iter().filter(|a| a.outdated) {
                                match crate::pack::update_app(Path::new(&a.exe)) {
                                    Ok(()) => ok += 1,
                                    Err(e) => errs.push(format!("{}: {e}", a.name)),
                                }
                            }
                            let msg = if errs.is_empty() {
                                format!("✔ Updated {ok} app(s)")
                            } else {
                                format!("✖ Updated {ok}, failed: {}", errs.join("; "))
                            };
                            js_call("toast", msg) + ";refreshApps()"
                        }),
                    ),
                    Ok(Msg::Delete { path }) => bg(
                        p,
                        Box::new(move || match crate::pack::delete_app(Path::new(&path)) {
                            Ok(()) => js_call("toast", "✔ App deleted".to_string()) + ";refreshApps()",
                            Err(e) => js_call("toast", format!("✖ {e}")),
                        }),
                    ),
                    Ok(Msg::Settings { path }) => {
                        let json = Path::new(&path).with_extension("json");
                        // Apps write their JSON on first launch; make sure there is one to edit.
                        if !json.exists() {
                            if let Some(cfg) = read_app(Path::new(&path)) {
                                let _ = crate::config::write_settings(&cfg, &json);
                            }
                        }
                        #[cfg(windows)]
                        let _ = std::process::Command::new("notepad").arg(&json).spawn();
                        #[cfg(not(windows))]
                        crate::runtime::open_external(&json.display().to_string());
                    }
                    Ok(Msg::Shortcut { path }) => bg(
                        p,
                        // PowerShell takes ~1 s — keep the window responsive.
                        Box::new(move || {
                            let exe = PathBuf::from(&path);
                            let name = exe.file_stem().unwrap_or_default().to_string_lossy().to_string();
                            crate::pack::create_shortcut(&exe, &name);
                            let ok = dirs::desktop_dir().map(|d| d.join(format!("{name}.lnk")).exists()).unwrap_or(false);
                            js_call("toast", if ok { format!("✔ Desktop shortcut created: {name}") } else { "✖ Could not create the shortcut".to_string() })
                        }),
                    ),
                    Ok(Msg::Exts { root }) => bg(p, Box::new(move || js_call("onExts", ext_state(Path::new(&root))))),
                    Ok(Msg::ExtAdd { root, link }) => bg(
                        p,
                        Box::new(move || {
                            let dir = Path::new(&root).join("_extensions");
                            match ext::install_one(&link, &dir) {
                                Ok(_) => js_call("toast", "✔ Added to library — now switch it on for your apps".to_string()),
                                Err(e) => js_call("toast", format!("✖ {e}")),
                            }
                            .to_string()
                                + ";"
                                + &js_call("onExts", ext_state(Path::new(&root)))
                        }),
                    ),
                    Ok(Msg::ExtRemove { root, id }) => bg(
                        p,
                        Box::new(move || {
                            let root = Path::new(&root);
                            let lib = ext::list(&root.join("_extensions"), &[], None);
                            if let Some(e) = lib.iter().find(|e| e.id == id) {
                                let _ = std::fs::remove_dir_all(root.join("_extensions").join(&e.folder));
                                for a in list_apps(root) {
                                    let left: Vec<String> = a
                                        .extensions
                                        .iter()
                                        .filter(|x| !ext::entry_matches(x, &e.id, &e.folder))
                                        .cloned()
                                        .collect();
                                    if left.len() != a.extensions.len() {
                                        let _ = crate::config::patch_settings_at(
                                            &Path::new(&a.exe).with_extension("json"),
                                            serde_json::json!({ "extensions": left }),
                                        );
                                    }
                                }
                            }
                            js_call("toast", "✔ Removed from library and all apps".to_string())
                                + ";"
                                + &js_call("onExts", ext_state(root))
                        }),
                    ),
                    Ok(Msg::ExtToggle { path, id, on }) => {
                        let exe = PathBuf::from(&path);
                        if let Some(cfg) = read_app(&exe) {
                            let root = exe.parent().and_then(|d| d.parent()).map(|r| r.to_path_buf()).unwrap_or_default();
                            let lib = ext::list(&root.join("_extensions"), &[], None);
                            let folder = lib.iter().find(|e| e.id == id).map(|e| e.folder.clone()).unwrap_or_default();
                            let mut entries = cfg.extensions.clone();
                            entries.retain(|x| !ext::entry_matches(x, &id, &folder));
                            if on {
                                entries.push(format!("https://chromewebstore.google.com/detail/{id}"));
                            }
                            let mut disabled = cfg.disabled_extensions.clone();
                            disabled.retain(|d| d != &id);
                            let _ = crate::config::patch_settings_at(
                                &exe.with_extension("json"),
                                serde_json::json!({ "extensions": entries, "disabled_extensions": disabled, "shared_extensions": true }),
                            );
                            let note = if is_running(&cfg.name) { " — restart the app to apply" } else { "" };
                            let _ = webview.evaluate_script(&js_call(
                                "toast",
                                format!("✔ {} {}{note}", if on { "Enabled for" } else { "Disabled for" }, cfg.name),
                            ));
                        }
                    }
                    Err(e) => {
                        let _ = webview.evaluate_script(&js_call("onError", e.to_string()));
                    }
                }
            }
            _ => {}
        }
    });
}

const PAGE: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><title>rustpake</title>
<style>
:root{--bg:#0e1014;--side:#12151b;--card:#171b22;--card2:#1d222b;--line:#262c37;--text:#e8eaef;--mut:#8b93a5;--acc:#f08a2c;--acc2:#ffb067;--ok:#3fb950;--err:#ff6b62;--warn:#e3b341}
*{box-sizing:border-box}
html,body{margin:0;height:100%;background:var(--bg);color:var(--text);font:15px/1.5 "Segoe UI",system-ui,sans-serif}
body{zoom:var(--z,1)}
.app{display:flex;height:100vh}
aside{width:220px;background:var(--side);border-right:1px solid var(--line);display:flex;flex-direction:column;padding:16px 12px;flex:none}
.brand{display:flex;gap:10px;align-items:center;padding:4px 8px 18px}
.logo{width:36px;height:36px;border-radius:10px;background:linear-gradient(135deg,#f08a2c,#c4401a);display:grid;place-items:center;font-size:20px;box-shadow:0 4px 14px rgba(240,138,44,.35)}
.brand b{font-size:16px}.brand small{display:block;color:var(--mut);font-size:11px}
.nav{display:flex;flex-direction:column;gap:3px}
.nav a{display:flex;align-items:center;gap:10px;padding:9px 12px;border-radius:9px;color:var(--mut);cursor:pointer;user-select:none;text-decoration:none}
.nav a:hover{background:var(--card);color:var(--text)}.nav a.on{background:var(--card2);color:var(--text);box-shadow:inset 3px 0 0 var(--acc)}
.nav .count{margin-left:auto;font-size:11px;background:var(--line);border-radius:10px;padding:1px 7px}
.side-foot{margin-top:auto;color:var(--mut);font-size:11.5px;padding:8px}
.side-foot input{width:100%;margin-top:4px;font-size:12px;padding:6px 8px}
main{flex:1;overflow:auto}
.page{display:none;padding:28px 34px;max-width:1500px;margin:0 auto}.page.on{display:block}
#p-new,#p-bulk{max-width:1200px}
h1{font-size:22px;margin:0 0 4px}.sub{color:var(--mut);margin:0 0 20px}
.head{display:flex;align-items:flex-end;gap:10px;margin-bottom:18px}.head .grow{flex:1}
.card{background:var(--card);border:1px solid var(--line);border-radius:14px;padding:18px;margin-bottom:14px}
label.l{display:block;font-size:12px;color:var(--mut);margin:0 0 6px}
input[type=text],input[type=number],textarea{width:100%;background:#0b0d11;border:1px solid var(--line);color:var(--text);border-radius:9px;padding:10px 12px;font:inherit;outline:none}
input:focus,textarea:focus{border-color:var(--acc)}
textarea{min-height:70px;resize:vertical;font-family:Consolas,monospace;font-size:12.5px}
button,.btn{font:inherit;border:1px solid var(--line);border-radius:9px;padding:8px 14px;cursor:pointer;background:var(--card2);color:var(--text);white-space:nowrap}
button:hover{border-color:#3a4252;background:#232934}button:disabled{opacity:.5;cursor:default}
.primary{background:var(--acc);border-color:var(--acc);color:#141414;font-weight:600}.primary:hover{background:var(--acc2);border-color:var(--acc2)}
.danger:hover{border-color:var(--err);color:var(--err)}
.big{width:100%;padding:13px;font-size:15px}
.grid{display:grid;grid-template-columns:repeat(auto-fill,minmax(330px,1fr));gap:16px}
.appc{background:var(--card);border:1px solid var(--line);border-radius:14px;padding:16px;display:flex;flex-direction:column;gap:12px;transition:.15s}
.appc:hover{border-color:#353d4b;transform:translateY(-1px)}
.appc .top{display:flex;gap:12px;align-items:center}
.appc .ic{width:44px;height:44px;border-radius:11px;background:#0b0d11;display:grid;place-items:center;overflow:hidden;flex:none}
.appc .ic img{width:36px;height:36px;object-fit:contain}
.appc .nm{font-weight:600;font-size:15px;display:flex;align-items:center;gap:7px}
.appc .url{color:var(--mut);font-size:12.5px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.appc .top>div:last-child{min-width:0;flex:1}
.dot{width:8px;height:8px;border-radius:50%;background:#4a5263}.dot.run{background:var(--ok);box-shadow:0 0 8px var(--ok)}
.tags{display:flex;flex-wrap:wrap;gap:5px}.tag{font-size:11px;padding:2px 8px;border-radius:20px;background:#0b0d11;border:1px solid var(--line);color:var(--mut)}
.tag.upd{color:var(--warn);border-color:#5a4a1d}
.acts{display:flex;gap:6px;flex-wrap:wrap}.acts button{padding:6px 10px;font-size:12.5px}
.empty{text-align:center;color:var(--mut);padding:50px 20px;border:1px dashed var(--line);border-radius:14px}
.row{display:grid;grid-template-columns:1fr 1fr;gap:12px}.row3{display:grid;grid-template-columns:1fr 1fr 1fr;gap:12px}
.iconrow{display:flex;gap:14px;align-items:flex-end;margin-top:14px}
.iconbox{width:64px;height:64px;border-radius:14px;background:#0b0d11;border:1px dashed var(--line);display:grid;place-items:center;overflow:hidden;cursor:pointer;flex:none}
.iconbox img{width:100%;height:100%;object-fit:contain}
.presets{display:flex;flex-wrap:wrap;gap:6px;margin-top:10px}
.chip{padding:5px 11px;font-size:12px;border-radius:20px;background:#0b0d11}
.opts{display:grid;grid-template-columns:repeat(auto-fill,minmax(250px,1fr));gap:8px}
.opt{display:flex;gap:10px;align-items:flex-start;padding:10px 12px;border:1px solid var(--line);border-radius:10px;background:#0f1217;cursor:pointer}
.opt:hover{border-color:#353d4b}.opt b{display:block;font-weight:500}.opt small{color:var(--mut);font-size:11.5px}
input[type=checkbox]{accent-color:var(--acc);width:16px;height:16px;margin-top:2px;flex:none}
details summary{cursor:pointer;color:var(--mut);user-select:none;margin-top:4px}
.small{font-size:11.5px;color:var(--mut);margin-top:6px}
code{background:#0b0d11;padding:1px 6px;border-radius:5px;font-size:12px}
.extlib{display:flex;flex-direction:column;gap:10px}
.ext{display:flex;gap:14px;align-items:flex-start;background:var(--card);border:1px solid var(--line);border-radius:14px;padding:14px}
.ext>img,.ext>.ph{width:36px;height:36px;flex:none}.ext .ph{font-size:26px;display:grid;place-items:center}
.ext .body{flex:1;min-width:0}.ext .t{font-weight:600}.ext .i{font-size:11px;color:var(--mut)}
.toggles{display:flex;flex-wrap:wrap;gap:6px;margin-top:10px}
.tg{display:flex;align-items:center;gap:6px;padding:4px 10px 4px 6px;border-radius:20px;border:1px solid var(--line);background:#0b0d11;cursor:pointer;font-size:12.5px;user-select:none}
.tg img{width:16px;height:16px}.tg.on{border-color:var(--acc);background:#2a1d10;color:#ffd2a6}
.pick{display:flex;flex-wrap:wrap;gap:6px}
#toast{position:fixed;right:20px;bottom:20px;max-width:440px;padding:12px 16px;border-radius:11px;background:#1f252f;border:1px solid var(--line);box-shadow:0 10px 30px rgba(0,0,0,.4);opacity:0;transform:translateY(10px);transition:.2s;pointer-events:none;white-space:pre-wrap}
#toast.show{opacity:1;transform:none}
.status{margin-top:14px;padding:14px;border-radius:12px;display:none}
.status.ok{display:block;background:#10241a;border:1px solid #23552f}.status.err{display:block;background:#2a1416;border:1px solid #5c2328;color:#ffb3ad}
.res{display:flex;gap:6px;align-items:center;margin-top:6px}.res .p{flex:1;font-family:Consolas,monospace;font-size:12px;color:var(--mut);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.search{max-width:240px}
</style></head><body>
<div class="app">
<aside>
  <div class="brand"><div class="logo">🦀</div><div><b>rustpake</b><small>v{{VERSION}}</small></div></div>
  <nav class="nav">
    <a data-p="apps" class="on">📦 My apps <span class="count" id="napps">0</span></a>
    <a data-p="new">➕ New app</a>
    <a data-p="bulk">📚 Bulk create</a>
    <a data-p="exts">🧩 Extensions <span class="count" id="nexts">0</span></a>
  </nav>
  <div class="side-foot">Apps folder<input id="out" type="text" value="{{OUT}}"></div>
</aside>
<main>

<!-- ============ MY APPS ============ -->
<section class="page on" id="p-apps">
  <h1>My apps</h1><p class="sub">Each app is its own folder (exe + json + data) — copy the folder to share it.</p>
  <div class="head"><div class="grow"><input class="search" id="q" type="text" placeholder="🔍 Search apps…"></div>
    <button id="refresh" title="Refresh">⟳</button>
    <button id="updall">⬆ Update all</button>
    <button class="primary" onclick="go('new')">➕ New app</button></div>
  <div class="grid" id="apps"></div>
</section>

<!-- ============ NEW APP ============ -->
<section class="page" id="p-new">
  <h1>New app</h1><p class="sub">Paste a website — get a fast Windows app that stays logged in.</p>
  <div class="card">
    <label class="l">Website URL</label>
    <input id="url" type="text" placeholder="https://web.telegram.org/a/">
    <div class="presets">
      <button class="chip" data-u="https://web.telegram.org/a/" data-n="Telegram">Telegram</button>
      <button class="chip" data-u="https://web.whatsapp.com" data-n="WhatsApp">WhatsApp</button>
      <button class="chip" data-u="https://web.snapchat.com" data-n="Snapchat">Snapchat</button>
      <button class="chip" data-u="https://www.instagram.com" data-n="Instagram">Instagram</button>
      <button class="chip" data-u="https://chatgpt.com" data-n="ChatGPT">ChatGPT</button>
      <button class="chip" data-u="https://claude.ai" data-n="Claude">Claude</button>
      <button class="chip" data-u="https://mail.google.com" data-n="Gmail">Gmail</button>
      <button class="chip" data-u="https://www.youtube.com" data-n="YouTube">YouTube</button>
    </div>
    <div class="iconrow">
      <div class="iconbox" id="iconbox" title="Click to choose your own icon"><span style="color:var(--mut);font-size:12px">icon</span></div>
      <div style="flex:1"><label class="l">App name</label><input id="name" type="text" placeholder="auto from website"></div>
      <input id="iconfile" type="file" accept="image/*,.ico" hidden>
    </div>
    <div class="small">Icon = the site's favicon automatically. Click the box to use your own .png / .ico / .jpg.</div>
  </div>

  <div class="card">
    <label class="l">Extensions from your library (click to add)</label>
    <div class="pick" id="pickexts"><span class="small">Library is empty — add some on the Extensions page, or paste links below.</span></div>
    <label class="l" style="margin-top:12px">…or paste Chrome Web Store links (one per line)</label>
    <textarea id="extensions" placeholder="https://chromewebstore.google.com/detail/ublock-origin-lite/ddkjiahejlhfcafbddmgiahcphecmpfh"></textarea>
  </div>

  <div class="card">
    <div class="opts" id="optsbox"></div>
    <details style="margin-top:14px"><summary>Advanced</summary>
      <label class="l" style="margin-top:12px">Tab group — extra tabs opened on first launch (one URL per line)</label>
      <textarea id="tab_urls" style="min-height:50px"></textarea>
      <div class="row3" style="margin-top:12px">
        <div><label class="l">Width</label><input id="width" type="number" value="1200"></div>
        <div><label class="l">Height</label><input id="height" type="number" value="800"></div>
        <div><label class="l">Zoom</label><input id="zoom" type="number" step="0.05" value="1"></div>
      </div>
      <div style="margin-top:12px"><label class="l">User agent (e.g. a mobile UA for phone layout)</label><input id="user_agent" type="text"></div>
      <div style="margin-top:12px"><label class="l">Custom CSS</label><textarea id="inject_css" placeholder="body { font-family: 'Noto Kufi Arabic'; }"></textarea></div>
    </details>
  </div>
  <button class="primary big" id="go">⚡ Create app</button>
  <div class="status" id="status"></div>
</section>

<!-- ============ BULK ============ -->
<section class="page" id="p-bulk">
  <h1>Bulk create</h1><p class="sub">One app per line: <code>Name | URL | extension links (space separated)</code>. Options from <a href="#" onclick="go('new');return false" style="color:var(--acc)">New app</a> apply to all.</p>
  <div class="card"><textarea id="bulk" style="min-height:260px" placeholder="Telegram | https://web.telegram.org/a/
Snapchat | https://web.snapchat.com | https://chromewebstore.google.com/detail/ublock-origin-lite/ddkjiahejlhfcafbddmgiahcphecmpfh
WhatsApp | https://web.whatsapp.com
https://chatgpt.com"></textarea></div>
  <button class="primary big" id="gobulk">⚡ Create all apps</button>
  <div class="status" id="status2"></div>
</section>

<!-- ============ EXTENSIONS ============ -->
<section class="page" id="p-exts">
  <div class="head"><div class="grow"><h1>Extensions</h1><p class="sub" style="margin:0">One shared library in <code>_extensions</code>. Click an app chip to switch the extension on/off for that app.</p></div>
    <button id="erefresh" title="Refresh">⟳</button></div>
  <div class="card" style="display:flex;gap:8px">
    <input id="elink" type="text" placeholder="Paste Chrome Web Store link or extension id">
    <button class="primary" id="eadd">Add to library</button>
  </div>
  <div class="presets" style="margin:-4px 0 16px">
    <button class="chip" data-x="https://chromewebstore.google.com/detail/ublock-origin-lite/ddkjiahejlhfcafbddmgiahcphecmpfh">+ uBlock Origin Lite</button>
    <button class="chip" data-x="https://chromewebstore.google.com/detail/dark-reader/eimadpbcbfnmbkopoojfekhnkhdbieeh">+ Dark Reader</button>
    <button class="chip" data-x="https://chromewebstore.google.com/detail/enhancer-for-youtube/ponfpcnoihfmfllpaingbgckeeldkhle">+ Enhancer for YouTube</button>
    <button class="chip" data-x="https://chromewebstore.google.com/detail/bitwarden-password-manager/nngceckbapebfimnlniiiahkandclblb">+ Bitwarden</button>
  </div>
  <div class="extlib" id="extlib"></div>
</section>
</main></div>
<div id="toast"></div>

<script>
const $ = id => document.getElementById(id);
const send = o => window.ipc.postMessage(JSON.stringify(o));
const esc = s => String(s ?? '').replace(/[&<>"]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
const root = () => $('out').value.trim();
let apps = [], extstate = {lib:[],apps:[],used:[]}, iconBytes = null;

// ---------- navigation ----------
function go(p) {
  document.querySelectorAll('.nav a').forEach(a => a.classList.toggle('on', a.dataset.p === p));
  document.querySelectorAll('.page').forEach(s => s.classList.toggle('on', s.id === 'p-' + p));
  if (p === 'apps') refreshApps();
  if (p === 'exts' || p === 'new') refreshExts();
}
document.querySelectorAll('.nav a').forEach(a => a.onclick = () => go(a.dataset.p));
let tt; function toast(m) { const t = $('toast'); t.textContent = m; t.className = 'show'; t.style.borderColor = m.startsWith('✖') ? 'var(--err)' : m.startsWith('✔') ? '#23552f' : ''; clearTimeout(tt); tt = setTimeout(() => t.className = '', m.length > 80 ? 7000 : 3500); }

// ---------- my apps ----------
function refreshApps() { send({cmd:'apps', root: root()}); }
let lastApps = '';
function onApps(list) {
  const sig = JSON.stringify(list); if (sig === lastApps) return; lastApps = sig;
  apps = list; $('napps').textContent = list.length; renderApps();
  const n = list.filter(a => a.outdated).length;
  $('updall').textContent = n ? `⬆ Update all (${n})` : '⬆ Update all'; $('updall').disabled = !n;
}
function renderApps() {
  const q = $('q').value.toLowerCase();
  const list = apps.filter(a => !q || a.name.toLowerCase().includes(q) || a.url.toLowerCase().includes(q));
  $('apps').innerHTML = list.length ? list.map((a, i) => `<div class="appc">
    <div class="top"><div class="ic">${a.icon ? `<img src="${a.icon}">` : '🌐'}</div>
      <div style="min-width:0"><div class="nm"><span class="dot ${a.running?'run':''}" title="${a.running?'Running':'Not running'}"></span>${esc(a.name)}</div>
      <div class="url" title="${esc(a.url)}">${esc(a.url)}</div></div></div>
    <div class="tags">
      ${a.outdated ? `<span class="tag upd" title="Built with ${esc(a.built_with)}">update available</span>` : `<span class="tag">v${esc(a.built_with)}</span>`}
      ${a.extensions.length ? `<span class="tag">🧩 ${a.extensions.length}</span>` : ''}
      ${a.tabs ? '<span class="tag">tabs</span>' : ''}${a.tray ? '<span class="tag">tray</span>' : ''}
      <span class="tag">${a.size_mb.toFixed(1)} MB</span>
    </div>
    <div class="acts">
      <button class="primary" data-a="launch" data-i="${apps.indexOf(a)}">▶ ${a.running ? 'Show' : 'Launch'}</button>
      ${a.outdated ? `<button data-a="update" data-i="${apps.indexOf(a)}" title="Rebuild with v{{VERSION}} — keeps login & settings">⬆ Update</button>` : ''}
      <button data-a="settings" data-i="${apps.indexOf(a)}" title="Edit settings JSON">⚙</button>
      <button data-a="reveal" data-i="${apps.indexOf(a)}" title="Show folder">📁</button>
      <button data-a="shortcut" data-i="${apps.indexOf(a)}" title="Desktop shortcut">🔗</button>
      <button class="danger" data-a="delete" data-i="${apps.indexOf(a)}" title="Delete app">🗑</button>
    </div></div>`).join('')
    : `<div class="empty" style="grid-column:1/-1">No apps in <code>${esc(root())}</code> yet.<br><br><button class="primary" onclick="go('new')">➕ Create your first app</button></div>`;
}
$('q').oninput = renderApps;
$('refresh').onclick = refreshApps;
$('updall').onclick = () => { toast('Updating…'); send({cmd:'update_all', root: root()}); };
$('apps').addEventListener('click', e => {
  const b = e.target.closest('button[data-a]'); if (!b) return;
  const a = apps[b.dataset.i], act = b.dataset.a;
  if (act === 'shortcut') toast('Creating shortcut…');
  if (act === 'delete') { if (!confirm(`Delete "${a.name}"?\n\nThis removes its folder, settings and login data.`)) return; }
  if (act === 'update') toast('Updating ' + a.name + '…');
  if (act === 'launch') toast((a.running ? 'Showing ' : 'Launching ') + a.name + '…');
  if (act === 'settings') toast('Opening ' + a.name + '.json in Notepad…');
  if (act === 'reveal') toast('Opening folder…');
  send({cmd: act, path: a.exe});
});
$('out').onchange = () => { refreshApps(); refreshExts(); };

// ---------- new app ----------
const OPTS = [
  ['tray', 'Hide to tray on close', 'Keeps running in background', true],
  ['tabs', 'Tabs', 'Tab group, right-click link → new tab', true],
  ['toolbar', 'Top bar', '← → ⟳ · tabs · extensions · 📌 · ⋮', true],
  ['portable', 'Portable', 'Login + data inside the app folder', true],
  ['shortcut', 'Desktop shortcut', '', true],
  ['single_instance', 'Single instance', 'Second launch focuses the window', true],
  ['external_links', 'Other sites in browser', 'Links to other domains open in your browser', true],
  ['maximized', 'Start maximized', '', false],
  ['always_on_top', 'Pinned on top', 'Can toggle later with 📌', false],
  ['start_hidden', 'Start hidden in tray', 'Good with “Start with Windows”', false],
  ['devtools', 'DevTools', 'Ctrl+Shift+I', false],
  ['no_context_menu', 'Disable right-click', '', false],
];
$('optsbox').innerHTML = OPTS.map(([id, t, d, on]) => `<label class="opt"><input type="checkbox" id="${id}" ${on?'checked':''}><span><b>${t}</b>${d?`<small>${d}</small>`:''}</span></label>`).join('');
const host = u => { try { return new URL(u.includes('://') ? u : 'https://' + u).hostname } catch { return '' } };
function preview() {
  if (iconBytes) return;
  const h = host($('url').value.trim());
  $('iconbox').innerHTML = h ? `<img src="https://www.google.com/s2/favicons?domain=${h}&sz=128" onerror="this.remove()">` : '<span style="color:var(--mut);font-size:12px">icon</span>';
}
$('url').addEventListener('input', preview);
document.querySelectorAll('[data-u]').forEach(b => b.onclick = () => { $('url').value = b.dataset.u; $('name').value = b.dataset.n; iconBytes = null; preview(); });
$('iconbox').onclick = () => $('iconfile').click();
$('iconfile').onchange = async e => { const f = e.target.files[0]; if (!f) return; iconBytes = Array.from(new Uint8Array(await f.arrayBuffer())); $('iconbox').innerHTML = `<img src="${URL.createObjectURL(f)}">`; };
$('url').addEventListener('keydown', e => { if (e.key === 'Enter') $('go').click(); });
let picked = new Set();
function renderPick() {
  const lib = extstate.lib;
  $('pickexts').innerHTML = lib.length ? lib.map(e => `<span class="tg ${picked.has(e.id)?'on':''}" data-pick="${e.id}">${e.icon?`<img src="${e.icon}">`:'🧩'} ${esc(e.name)}</span>`).join('')
    : '<span class="small">Library is empty — add extensions on the <a href="#" onclick="go(\'exts\');return false" style="color:var(--acc)">Extensions</a> page, or paste links below.</span>';
}
$('pickexts').onclick = e => { const t = e.target.closest('[data-pick]'); if (!t) return; const id = t.dataset.pick; picked.has(id) ? picked.delete(id) : picked.add(id); renderPick(); };
function req(bulk) {
  const b = { cmd: 'build', icon: bulk ? null : iconBytes, bulk: bulk || '' };
  ['url','name','user_agent','inject_css','tab_urls'].forEach(k => b[k] = $(k).value);
  b.out = root();
  b.extensions = [...[...picked].map(id => 'https://chromewebstore.google.com/detail/' + id), ...$('extensions').value.split('\n')].filter(x => x.trim()).join('\n');
  ['width','height'].forEach(k => b[k] = parseInt($(k).value) || 0);
  b.zoom = parseFloat($('zoom').value) || 1;
  OPTS.forEach(([id]) => b[id] = $(id).checked);
  return b;
}
let target = 'status';
$('go').onclick = () => { target = 'status'; busy(true); send(req(null)); };
$('gobulk').onclick = () => { if (!$('bulk').value.trim()) return toast('✖ Add at least one line'); target = 'status2'; busy(true); send(req($('bulk').value)); };
function busy(on) { $('go').disabled = $('gobulk').disabled = on; $('go').textContent = on ? 'Creating…' : '⚡ Create app'; $('gobulk').textContent = on ? 'Creating…' : '⚡ Create all apps'; }
function onDone(paths, ms, errs) {
  busy(false);
  const s = $(target); s.className = 'status ok';
  s.innerHTML = `<b style="color:var(--ok)">✔ ${paths.length} app${paths.length>1?'s':''} created in ${ms} ms</b>` +
    paths.map((p, i) => `<div class="res"><span class="p"></span><button data-l="${i}">▶ Launch</button><button data-r="${i}">📁</button></div>`).join('') +
    (errs.length ? `<div style="color:var(--err);margin-top:8px;white-space:pre-wrap" class="errs"></div>` : '') +
    `<div style="margin-top:10px"><button onclick="go('apps')">📦 Go to My apps</button></div>`;
  s.querySelectorAll('.p').forEach((d, i) => d.textContent = paths[i]);
  if (errs.length) s.querySelector('.errs').textContent = '✖ ' + errs.join('\n✖ ');
  s.querySelectorAll('[data-l]').forEach(b => b.onclick = () => send({cmd:'launch', path: paths[b.dataset.l]}));
  s.querySelectorAll('[data-r]').forEach(b => b.onclick = () => send({cmd:'reveal', path: paths[b.dataset.r]}));
  refreshApps();
}
function onError(msg) { busy(false); toast('✖ ' + msg); const s = $(target); if ($('p-new').classList.contains('on') || $('p-bulk').classList.contains('on')) { s.className = 'status err'; s.textContent = '✖ ' + msg; } }

// ---------- extensions library ----------
function refreshExts() { send({cmd:'exts', root: root()}); }
function onExts(st) {
  extstate = st; $('nexts').textContent = st.lib.length; renderPick();
  $('extlib').innerHTML = st.lib.length ? st.lib.map(e => `<div class="ext">
    ${e.icon ? `<img src="${e.icon}">` : '<div class="ph">🧩</div>'}
    <div class="body"><div class="t">${esc(e.name)}</div><div class="i">${esc(e.id)}</div>
      <div class="toggles">${st.apps.length ? st.apps.map((a, i) => `<span class="tg ${st.used[i].includes(e.id)?'on':''}" data-app="${i}" data-ext="${e.id}" title="Click to ${st.used[i].includes(e.id)?'disable':'enable'} in ${esc(a.name)}">
        ${a.icon?`<img src="${a.icon}">`:'🌐'} ${esc(a.name)}</span>`).join('') : '<span class="small">No apps yet</span>'}</div></div>
    <div class="acts">${e.store?`<button data-store="${esc(e.store)}" title="Chrome Web Store">↗</button>`:''}<button class="danger" data-rm="${e.id}" title="Remove from library and all apps">🗑</button></div>
  </div>`).join('') : '<div class="empty">Your library is empty. Paste a Chrome Web Store link above, or use a quick-add button.</div>';
}
$('extlib').addEventListener('click', e => {
  const t = e.target.closest('[data-app]');
  if (t) { const a = extstate.apps[t.dataset.app], on = !t.classList.contains('on'); t.classList.toggle('on', on);
    const u = extstate.used[t.dataset.app]; on ? u.push(t.dataset.ext) : u.splice(u.indexOf(t.dataset.ext), 1);
    send({cmd:'ext_toggle', path: a.exe, id: t.dataset.ext, on}); return; }
  const r = e.target.closest('[data-rm]'); if (r) { if (confirm('Remove this extension from the library and from every app?')) send({cmd:'ext_remove', root: root(), id: r.dataset.rm}); return; }
  const s = e.target.closest('[data-store]'); if (s) send({cmd:'open_url', url: s.dataset.store});
});
$('eadd').onclick = () => { const v = $('elink').value.trim(); if (!v) return; toast('Downloading…'); send({cmd:'ext_add', root: root(), link: v}); $('elink').value = ''; };
$('elink').addEventListener('keydown', e => { if (e.key === 'Enter') $('eadd').click(); });
document.querySelectorAll('[data-x]').forEach(b => b.onclick = () => { toast('Downloading…'); send({cmd:'ext_add', root: root(), link: b.dataset.x}); });
$('erefresh').onclick = refreshExts;

refreshApps(); refreshExts();
if ('{{START}}' !== 'apps') go('{{START}}');
setInterval(() => { if ($('p-apps').classList.contains('on')) refreshApps(); }, 5000);

// ---------- automatic scaling for any screen size ----------
let userZoom = 1; try { userZoom = parseFloat(localStorage.getItem('rp_zoom')) || 1; } catch {}
function fit() {
  // Windows DPI scaling is already applied; only nudge for very small / large windows.
  const auto = Math.min(1.25, Math.max(0.9, window.innerWidth / 1400));
  const z = auto * userZoom;
  document.body.style.setProperty('--z', z.toFixed(3));
  // px inside a zoomed body are multiplied by z on every engine → divide to fill the window exactly
  document.querySelector('.app').style.height = (window.innerHeight / z) + 'px';
}
window.addEventListener('resize', fit); fit();
window.addEventListener('keydown', e => {
  if (!(e.ctrlKey || e.metaKey)) return;
  if (e.key === '=' || e.key === '+') userZoom = Math.min(2, userZoom + 0.1);
  else if (e.key === '-') userZoom = Math.max(0.6, userZoom - 0.1);
  else if (e.key === '0') userZoom = 1;
  else return;
  e.preventDefault(); try { localStorage.setItem('rp_zoom', userZoom); } catch {} fit();
  toast('Zoom ' + Math.round(userZoom * 100) + '%');
});
</script></body></html>
"##;
