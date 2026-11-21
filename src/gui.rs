//! Graphical packer: double-click rustpake.exe → form → "Create app".
//! Built with the same wry/WebView2 stack as the apps, so it adds ~0 MB.

use crate::config::AppConfig;
use serde::Deserialize;
use std::path::PathBuf;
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

enum UserEvent {
    Ipc(String),
    Js(String),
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
    let window = WindowBuilder::new()
        .with_title(format!("rustpake {}", env!("CARGO_PKG_VERSION")))
        .with_inner_size(LogicalSize::new(760, 860))
        .with_min_inner_size(LogicalSize::new(560, 600))
        .build(&event_loop)?;

    let html = PAGE
        .replace(
            "{{OUT}}",
            &default_out().display().to_string().replace('\\', "\\\\"),
        )
        .replace("{{VERSION}}", env!("CARGO_PKG_VERSION"));
    let mut ctx = wry::WebContext::new(Some(
        dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("rustpake")
            .join("_packer"),
    ));
    let p = proxy.clone();
    let builder = WebViewBuilder::new_with_web_context(&mut ctx)
        .with_html(html)
        .with_ipc_handler(move |req| {
            let _ = p.send_event(UserEvent::Ipc(req.body().clone()));
        });

    #[cfg(not(target_os = "linux"))]
    let webview = builder.build(&window)?;
    #[cfg(target_os = "linux")]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(window.default_vbox().unwrap())?
    };

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => *control_flow = ControlFlow::Exit,
            Event::UserEvent(UserEvent::Js(js)) => {
                let _ = webview.evaluate_script(&js);
            }
            Event::UserEvent(UserEvent::Ipc(body)) => match serde_json::from_str::<Msg>(&body) {
                Ok(Msg::Build(r)) => {
                    let p = proxy.clone();
                    std::thread::spawn(move || {
                        let t = std::time::Instant::now();
                        let js = match do_build(r) {
                            Ok((paths, errs)) => format!(
                                "onDone({}, {}, {})",
                                serde_json::to_string(
                                    &paths
                                        .iter()
                                        .map(|p| p.display().to_string())
                                        .collect::<Vec<_>>()
                                )
                                .unwrap(),
                                t.elapsed().as_millis(),
                                serde_json::to_string(&errs).unwrap()
                            ),
                            Err(e) => format!("onError({})", serde_json::to_string(&e).unwrap()),
                        };
                        let _ = p.send_event(UserEvent::Js(js));
                    });
                }
                Ok(Msg::Launch { path }) => {
                    let _ = std::process::Command::new(&path).spawn();
                }
                Ok(Msg::Reveal { path }) => {
                    #[cfg(windows)]
                    spawn("explorer", &[&format!("/select,{path}")]);
                    #[cfg(not(windows))]
                    spawn(
                        "xdg-open",
                        &[&std::path::Path::new(&path)
                            .parent()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default()],
                    );
                }
                Err(e) => {
                    let _ = webview.evaluate_script(&format!(
                        "onError({})",
                        serde_json::to_string(&e.to_string()).unwrap()
                    ));
                }
            },
            _ => {}
        }
    });
}

const PAGE: &str = r##"<!doctype html>
<html><head><meta charset="utf-8"><title>rustpake</title>
<style>
:root{--bg:#0f1115;--card:#171a21;--line:#262b36;--text:#e7e9ee;--mut:#8b93a5;--acc:#e2862a;--ok:#3fb950;--err:#f85149}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--text);font:14px/1.45 "Segoe UI",system-ui,sans-serif}
.wrap{max-width:700px;margin:0 auto;padding:22px}
header{display:flex;align-items:center;gap:12px;margin-bottom:18px}
.logo{width:40px;height:40px;border-radius:10px;background:linear-gradient(135deg,#e2862a,#c4401a);display:grid;place-items:center;font-size:22px}
h1{font-size:20px;margin:0}
.sub{color:var(--mut);font-size:12.5px}
.card{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:16px;margin-bottom:14px}
label{display:block;font-size:12px;color:var(--mut);margin:0 0 5px}
input[type=text],input[type=number],textarea{width:100%;background:#0c0e12;border:1px solid var(--line);color:var(--text);border-radius:8px;padding:9px 11px;font:inherit;outline:none}
input:focus,textarea:focus{border-color:var(--acc)}
textarea{min-height:60px;resize:vertical;font-family:Consolas,monospace;font-size:12.5px}
.row{display:grid;grid-template-columns:1fr 1fr;gap:12px;margin-top:12px}
.row3{grid-template-columns:1fr 1fr 1fr}
.iconrow{display:flex;gap:12px;align-items:center;margin-top:12px}
.icon{width:56px;height:56px;border-radius:12px;background:#0c0e12;border:1px dashed var(--line);display:grid;place-items:center;overflow:hidden;flex:none;cursor:pointer}
.icon img{width:100%;height:100%;object-fit:contain}
.checks{display:grid;grid-template-columns:1fr 1fr;gap:8px 16px}
.checks label{display:flex;gap:8px;align-items:center;color:var(--text);font-size:13.5px;margin:0;cursor:pointer}
input[type=checkbox]{accent-color:var(--acc);width:16px;height:16px}
details summary{cursor:pointer;color:var(--mut);font-size:13px;user-select:none}
button{font:inherit;border:0;border-radius:9px;padding:10px 16px;cursor:pointer;background:#252a35;color:var(--text)}
button:hover{filter:brightness(1.15)}
.primary{background:var(--acc);color:#111;font-weight:600;width:100%;padding:13px;font-size:15px}
.primary:disabled{opacity:.6;cursor:wait}
.status{margin-top:12px;padding:12px;border-radius:10px;display:none}
.status.ok{display:block;background:#11261a;border:1px solid #23552f}
.status.err{display:block;background:#2a1416;border:1px solid #5c2328;color:#ffb3ad}
.path{font-family:Consolas,monospace;font-size:12px;color:var(--mut);word-break:break-all;margin:4px 0 10px}
.btns{display:flex;gap:8px}
.presets{display:flex;flex-wrap:wrap;gap:6px;margin-top:10px}
.chip{padding:5px 10px;font-size:12px;border-radius:20px;background:#0c0e12;border:1px solid var(--line)}
.small{font-size:11.5px;color:var(--mut);margin-top:6px}
.modes{display:flex;gap:6px;margin-bottom:12px}.mode{flex:1}.mode.on{background:var(--acc);color:#111;font-weight:600}
.row1{display:flex;gap:6px;align-items:center;margin-top:6px}.row1 button{padding:6px 10px}
code{background:#0c0e12;padding:1px 5px;border-radius:4px}
</style></head><body><div class="wrap">
<header><div class="logo">🦀</div><div><h1>rustpake <span class="sub">v{{VERSION}}</span></h1>
<div class="sub">Turn any website into a fast Windows app — stays logged in after restart.</div></div></header>

<div class="modes"><button class="mode on" data-m="single">Single app</button><button class="mode" data-m="bulk">Bulk create</button></div>
<div class="card" id="bulkcard" style="display:none">
  <label>One app per line — <code>Name | URL | extension links (space separated)</code></label>
  <textarea id="bulk" style="min-height:150px" placeholder="Telegram | https://web.telegram.org/a/
Snapchat | https://web.snapchat.com | https://chromewebstore.google.com/detail/ublock-origin-lite/ddkjiahejlhfcafbddmgiahcphecmpfh
WhatsApp | https://web.whatsapp.com
https://chatgpt.com"></textarea>
  <div class="small">Options and extensions below apply to every app. Each app gets its own folder.</div>
</div>
<div class="card" id="singlecard">
  <label>Website URL</label>
  <input id="url" type="text" placeholder="https://web.telegram.org/a/" autofocus>
  <div class="presets">
    <button class="chip" data-u="https://web.telegram.org/a/" data-n="Telegram">Telegram</button>
    <button class="chip" data-u="https://web.whatsapp.com" data-n="WhatsApp">WhatsApp</button>
    <button class="chip" data-u="https://chatgpt.com" data-n="ChatGPT">ChatGPT</button>
    <button class="chip" data-u="https://claude.ai" data-n="Claude">Claude</button>
    <button class="chip" data-u="https://mail.google.com" data-n="Gmail">Gmail</button>
    <button class="chip" data-u="https://www.youtube.com" data-n="YouTube">YouTube</button>
  </div>
  <div class="iconrow">
    <div class="icon" id="iconbox" title="Click to choose a custom icon"><span style="color:var(--mut)">icon</span></div>
    <div style="flex:1">
      <label>App name</label>
      <input id="name" type="text" placeholder="auto from domain">
      <div class="small">Icon: site favicon automatically — click the box to pick your own (.png .ico .jpg)</div>
    </div>
    <input id="iconfile" type="file" accept="image/*,.ico" hidden>
  </div>
</div>
<div class="card">
  <label>Install folder — each app goes in its own sub-folder (exe + json + data). Copy that folder to share.</label>
  <input id="out" type="text" value="{{OUT}}">
</div>

<div class="card">
  <div class="checks">
    <label><input type="checkbox" id="tray" checked> Hide to tray on close</label>
    <label><input type="checkbox" id="single_instance" checked> Single instance</label>
    <label><input type="checkbox" id="external_links" checked> External links in browser</label>
    <label><input type="checkbox" id="maximized"> Start maximized</label>
    <label><input type="checkbox" id="start_hidden"> Start hidden in tray</label>
    <label><input type="checkbox" id="always_on_top"> Always on top</label>
    <label><input type="checkbox" id="devtools"> Enable DevTools</label>
    <label><input type="checkbox" id="no_context_menu"> Disable right-click</label>
    <label><input type="checkbox" id="portable" checked> Portable (login + extensions in app folder)</label>
    <label><input type="checkbox" id="tabs" checked> Tabs (tab group, open links in new tab)</label>
    <label><input type="checkbox" id="toolbar" checked> Top bar (tabs · extensions · 📌 · ⋮)</label>
    <label><input type="checkbox" id="shortcut" checked> Desktop shortcut</label>
  </div>
  <div style="margin-top:14px"><label>Tab group — extra URLs opened as tabs on first launch, one per line (optional)</label>
    <textarea id="tab_urls" style="min-height:44px" placeholder="https://web.telegram.org/a/#@channel"></textarea></div>
  <div style="margin-top:14px"><label>Chrome extensions — paste Web Store links, one per line</label>
    <textarea id="extensions" placeholder="https://chromewebstore.google.com/detail/ublock-origin-lite/ddkjiahejlhfcafbddmgiahcphecmpfh"></textarea>
    <div class="presets"><button class="chip" id="ubo">+ uBlock Origin Lite</button></div>
    <div class="small">Installed automatically on first launch. Change later in the app's .json (no rebuild).</div>
  </div>
  <details style="margin-top:14px"><summary>Advanced</summary>
    <div class="row row3">
      <div><label>Width</label><input id="width" type="number" value="1200"></div>
      <div><label>Height</label><input id="height" type="number" value="800"></div>
      <div><label>Zoom</label><input id="zoom" type="number" step="0.05" value="1"></div>
    </div>
    <div style="margin-top:12px"><label>User agent (optional)</label><input id="user_agent" type="text"></div>
    <div style="margin-top:12px"><label>Custom CSS (optional)</label><textarea id="inject_css" placeholder="body { font-family: 'Noto Kufi Arabic'; }"></textarea></div>
  </details>
</div>

<button class="primary" id="go">⚡ Create app</button>
<div class="status" id="status"></div>
</div>
<script>
const $ = id => document.getElementById(id);
let iconBytes = null, last = null;
const host = u => { try { return new URL(u.includes('://') ? u : 'https://' + u).hostname } catch { return '' } };
function preview() {
  if (iconBytes) return;
  const h = host($('url').value.trim());
  $('iconbox').innerHTML = h ? `<img src="https://www.google.com/s2/favicons?domain=${h}&sz=128" onerror="this.remove()">` : '<span style="color:var(--mut)">icon</span>';
}
$('url').addEventListener('input', preview);
document.querySelectorAll('.chip').forEach(b => b.onclick = () => { $('url').value = b.dataset.u; $('name').value = b.dataset.n; iconBytes = null; preview(); });
$('ubo').onclick = () => { const l = 'https://chromewebstore.google.com/detail/ublock-origin-lite/ddkjiahejlhfcafbddmgiahcphecmpfh'; if (!$('extensions').value.includes('ddkjiahejlhfcafbddmgiahcphecmpfh')) $('extensions').value = ($('extensions').value.trim() + '\n' + l).trim(); };
$('iconbox').onclick = () => $('iconfile').click();
$('iconfile').onchange = async e => {
  const f = e.target.files[0]; if (!f) return;
  iconBytes = Array.from(new Uint8Array(await f.arrayBuffer()));
  $('iconbox').innerHTML = `<img src="${URL.createObjectURL(f)}">`;
};
$('url').addEventListener('keydown', e => { if (e.key === 'Enter') $('go').click() });
$('go').onclick = () => {
  const b = { cmd: 'build', icon: iconBytes };
  ['url','name','out','user_agent','inject_css','extensions','tab_urls'].forEach(k => b[k] = $(k).value);
  ['width','height'].forEach(k => b[k] = parseInt($(k).value) || 0);
  b.zoom = parseFloat($('zoom').value) || 1;
  ['tray','single_instance','external_links','maximized','start_hidden','always_on_top','devtools','no_context_menu','portable','tabs','toolbar','shortcut'].forEach(k => b[k] = $(k).checked);
  b.bulk = mode === 'bulk' ? $('bulk').value : '';
  $('go').disabled = true; $('go').textContent = 'Creating…';
  $('status').className = 'status';
  window.ipc.postMessage(JSON.stringify(b));
};
let mode = 'single';
document.querySelectorAll('.mode').forEach(m => m.onclick = () => {
  mode = m.dataset.m;
  document.querySelectorAll('.mode').forEach(x => x.classList.toggle('on', x === m));
  $('bulkcard').style.display = mode === 'bulk' ? '' : 'none';
  $('singlecard').style.display = mode === 'bulk' ? 'none' : '';
  $('go').textContent = mode === 'bulk' ? '⚡ Create all apps' : '⚡ Create app';
});
function reset() { $('go').disabled = false; $('go').textContent = mode === 'bulk' ? '⚡ Create all apps' : '⚡ Create app'; }
function onDone(paths, ms, errs) {
  reset(); last = paths[0];
  $('status').className = 'status ok';
  const rows = paths.map((p, i) => `<div class="row1"><div class="path" style="margin:0;flex:1"></div>
    <button data-l="${i}">▶ Launch</button><button data-r="${i}">📁</button></div>`).join('');
  $('status').innerHTML = `<b style="color:var(--ok)">✔ ${paths.length} app${paths.length>1?'s':''} created in ${ms} ms</b>
    <div class="small" style="margin:4px 0 10px">Settings JSON + data folder are inside each app folder — copy the whole folder to share.</div>${rows}
    ${errs.length?`<div style="color:var(--err);margin-top:8px;white-space:pre-wrap"></div>`:''}`;
  $('status').querySelectorAll('.path').forEach((d, i) => d.textContent = paths[i]);
  if (errs.length) $('status').lastElementChild.textContent = '✖ ' + errs.join('\n✖ ');
  $('status').querySelectorAll('[data-l]').forEach(b => b.onclick = () => ipc.postMessage(JSON.stringify({cmd:'launch', path: paths[b.dataset.l]})));
  $('status').querySelectorAll('[data-r]').forEach(b => b.onclick = () => ipc.postMessage(JSON.stringify({cmd:'reveal', path: paths[b.dataset.r]})));
}
function onError(msg) { reset(); $('status').className = 'status err'; $('status').textContent = '✖ ' + msg; }
</script></body></html>"##;
