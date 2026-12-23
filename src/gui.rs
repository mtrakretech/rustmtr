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
    Stop { path: String },
    Kill { path: String },
    Usage { paths: Vec<String> },
    Settings { path: String },
    ExtOptions { path: String, id: String },
    Shortcut { path: String },
    Exts { root: String },
    ExtAdd { root: String, link: String },
    ExtRemove { root: String, id: String },
    ExtToggle { path: String, id: String, on: bool },
    OpenUrl { url: String },
    BrowseFolder { current: String },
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
    data_mb: f64,
    ext_mb: f64,
}

/// One PowerShell pass: for every app exe, its process tree (app + WebView2 processes):
/// RAM (private working set), CPU-ish not included, GPU % and dedicated GPU memory.
#[cfg(windows)]
const USAGE_PS: &str = r#"
$ErrorActionPreference = 'SilentlyContinue'
$exes = [Console]::In.ReadToEnd() | ConvertFrom-Json
$procs = Get-CimInstance Win32_Process -Property ProcessId,ParentProcessId,ExecutablePath,WorkingSetSize
$kids = @{}; foreach ($p in $procs) { $k = [int]$p.ParentProcessId; if (-not $kids[$k]) { $kids[$k] = @() }; $kids[$k] += $p }
$perf = @{}; foreach ($w in (Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Property IDProcess,WorkingSetPrivate)) { $perf[[int]$w.IDProcess] = [double]$w.WorkingSetPrivate }
$s = (Get-Counter -Counter '\GPU Engine(*)\Utilization Percentage','\GPU Process Memory(*)\Dedicated Usage' -ErrorAction SilentlyContinue).CounterSamples
$gpu = @{}; $vram = @{}
foreach ($c in $s) { if ($c.InstanceName -match 'pid_(\d+)_') { $id = [int]$matches[1]
  if ($c.Path -like '*utilization percentage') { $gpu[$id] = [double]$gpu[$id] + $c.CookedValue } else { $vram[$id] = [double]$vram[$id] + $c.CookedValue } } }
$out = @()
foreach ($e in $exes) {
  $roots = @($procs | Where-Object { $_.ExecutablePath -eq $e })
  $all = @(); $q = New-Object System.Collections.Queue; foreach ($r in $roots) { $q.Enqueue($r) }
  while ($q.Count) { $p = $q.Dequeue(); $all += $p; foreach ($c in @($kids[[int]$p.ProcessId])) { if ($c) { $q.Enqueue($c) } } }
  $ram = 0; $g = 0; $vm = 0
  foreach ($p in $all) { $id = [int]$p.ProcessId; $ram += $(if ($perf[$id]) { $perf[$id] } else { [double]$p.WorkingSetSize }); $g += [double]$gpu[$id]; $vm += [double]$vram[$id] }
  $out += [pscustomobject]@{ exe = $e; procs = $all.Count; ram = [math]::Round($ram / 1MB, 1); gpu = [math]::Round([math]::Min($g, 100), 1); vram = [math]::Round($vm / 1MB, 1) }
}
ConvertTo-Json -InputObject @($out) -Compress
"#;

/// Linux: walk /proc — every process whose exe is the app, plus all its descendants
/// (WebKitWebProcess / NetworkProcess). RAM = RSS; GPU is not available → 0.
#[cfg(not(windows))]
fn usage(paths: &[String]) -> serde_json::Value {
    let mut procs: Vec<(u32, u32, PathBuf, f64)> = vec![]; // pid, ppid, exe, rss bytes
    let page = 4096.0;
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let exe = std::fs::read_link(e.path().join("exe")).unwrap_or_default();
            let stat = std::fs::read_to_string(e.path().join("stat")).unwrap_or_default();
            let ppid = stat
                .rsplit_once(')')
                .and_then(|(_, r)| r.split_whitespace().nth(1)?.parse().ok())
                .unwrap_or(0);
            // PSS: shared libraries split between the processes that use them. RSS counts them
            // once per WebKit process, which doubled an app's RAM figure.
            let pss = std::fs::read_to_string(e.path().join("smaps_rollup"))
                .ok()
                .and_then(|t| {
                    t.lines()
                        .find_map(|l| l.strip_prefix("Pss:"))?
                        .split_whitespace()
                        .next()?
                        .parse::<f64>()
                        .ok()
                })
                .map(|kb| kb * 1024.0);
            let rss = pss.unwrap_or_else(|| {
                std::fs::read_to_string(e.path().join("statm"))
                    .ok()
                    .and_then(|s| s.split_whitespace().nth(1)?.parse::<f64>().ok())
                    .unwrap_or(0.0)
                    * page
            });
            procs.push((pid, ppid, exe, rss));
        }
    }
    let out: Vec<serde_json::Value> = paths
        .iter()
        .map(|p| {
            let target = std::fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
            let mut set: Vec<u32> = procs
                .iter()
                .filter(|x| x.2 == target)
                .map(|x| x.0)
                .collect();
            let mut i = 0;
            while i < set.len() {
                let parent = set[i];
                for x in &procs {
                    if x.1 == parent && !set.contains(&x.0) {
                        set.push(x.0);
                    }
                }
                i += 1;
            }
            let ram: f64 = procs
                .iter()
                .filter(|x| set.contains(&x.0))
                .map(|x| x.3)
                .sum();
            serde_json::json!({
                "exe": p,
                "procs": set.len(),
                "ram": (ram / 1_048_576.0 * 10.0).round() / 10.0,
                "gpu": 0.0,
                "vram": 0.0,
            })
        })
        .collect();
    serde_json::Value::Array(out)
}

#[cfg(windows)]
fn usage(paths: &[String]) -> serde_json::Value {
    use std::io::Write;
    let mut cmd = crate::runtime::hidden("powershell");
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", USAGE_PS])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped());
    let Ok(mut child) = cmd.spawn() else {
        return serde_json::json!([]);
    };
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(serde_json::to_string(paths).unwrap_or_default().as_bytes());
    }
    child
        .wait_with_output()
        .ok()
        .and_then(|o| serde_json::from_slice(&o.stdout).ok())
        .unwrap_or_else(|| serde_json::json!([]))
}

/// Linux force stop: SIGKILL every process running this exe (WebKit helpers die with it).
#[cfg(not(windows))]
fn kill_app(exe: &Path) -> Result<(), String> {
    let target = std::fs::canonicalize(exe).map_err(|e| e.to_string())?;
    let mut n = 0;
    for e in std::fs::read_dir("/proc")
        .map_err(|e| e.to_string())?
        .flatten()
    {
        if e.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        if std::fs::read_link(e.path().join("exe")).ok().as_ref() == Some(&target) {
            let pid = e.file_name().to_string_lossy().to_string();
            let _ = crate::runtime::hidden("kill").args(["-9", &pid]).status();
            n += 1;
        }
    }
    if n > 0 {
        Ok(())
    } else {
        Err("not running".into())
    }
}

/// Force stop: kill the app and every process it started (WebView2), by exe name.
#[cfg(windows)]
fn kill_app(exe: &Path) -> Result<(), String> {
    let name = exe
        .file_name()
        .ok_or("bad path")?
        .to_string_lossy()
        .to_string();
    let out = crate::runtime::hidden("taskkill")
        .args(["/F", "/T", "/IM", &name])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Size of the extension data: shared extension folders + each profile's "Extension…" folders.
fn ext_data_size(root: &Path, app_dir: &Path, ids: &[String]) -> u64 {
    let mut n: u64 = ids
        .iter()
        .map(|id| dir_size(&root.join("_extensions").join(id)))
        .sum();
    let wv = app_dir.join("data").join("profile").join("EBWebView");
    if let Ok(rd) = std::fs::read_dir(&wv) {
        for prof in rd.flatten().filter(|e| e.path().is_dir()) {
            if let Ok(rd2) = std::fs::read_dir(prof.path()) {
                for d in rd2.flatten() {
                    if d.file_name().to_string_lossy().contains("Extension") {
                        n += if d.path().is_dir() {
                            dir_size(&d.path())
                        } else {
                            d.metadata().map(|m| m.len()).unwrap_or(0)
                        };
                    }
                }
            }
        }
    }
    n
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

/// Ask a running app to exit (through its single-instance port) and wait until it's gone,
/// so its exe can be replaced or deleted.
fn quit_app(exe: &Path) {
    let Some(cfg) = read_app(exe) else { return };
    if !is_running(&cfg.name) {
        return;
    }
    let port = crate::runtime::instance_port(&cfg.name);
    if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
        use std::io::Write;
        let _ = s.write_all(b"quit");
    }
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if !is_running(&cfg.name) {
            break;
        }
    }
    // the process releases its exe a moment after closing the port
    std::thread::sleep(std::time::Duration::from_millis(700));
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
            data_mb: dir_size(&d.join("data")) as f64 / 1_048_576.0,
            ext_mb: ext_data_size(root, &d, &cfg.extensions) as f64 / 1_048_576.0,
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

/// Wait for a launched app in the background so it doesn't stay a zombie process after it exits.
fn reap(mut child: std::process::Child) {
    std::thread::spawn(move || {
        let _ = child.wait();
    });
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
    background_notifications: Option<bool>,
    start_hidden: bool,
    maximized: bool,
    always_on_top: bool,
    single_instance: bool,
    external_links: bool,
    devtools: bool,
    no_context_menu: bool,
    center: bool,
    #[serde(default = "yes")]
    multi_account: bool,
    lock_pin: String,
    lock_timeout: u64,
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
        background_notifications: r.background_notifications,
        start_hidden: r.start_hidden,
        maximized: r.maximized,
        always_on_top: r.always_on_top,
        single_instance: r.single_instance,
        external_links: r.external_links,
        devtools: r.devtools,
        disable_context_menu: r.no_context_menu,
        center: r.center,
        multi_account: r.multi_account,
        lock_pin: (!r.lock_pin.trim().is_empty()).then(|| crate::config::pin_hash(&r.lock_pin)),
        lock_pin_len: r.lock_pin.trim().chars().count(),
        lock_timeout: r.lock_timeout,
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

/// Linux folder picker: zenity (GNOME) or kdialog (KDE). None = cancelled.
#[cfg(not(windows))]
fn pick_folder(current: &str) -> Option<String> {
    let start = format!("{}/", current.trim_end_matches('/'));
    let tries: [(&str, Vec<&str>); 2] = [
        (
            "zenity",
            vec![
                "--file-selection",
                "--directory",
                "--title=Folder for your apps",
                "--filename",
                &start,
            ],
        ),
        ("kdialog", vec!["--getexistingdirectory", current]),
    ];
    for (cmd, args) in tries {
        if let Ok(out) = crate::runtime::hidden(cmd)
            .args(&args)
            .stdout(std::process::Stdio::piped())
            .output()
        {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            return (!s.is_empty()).then_some(s);
        }
    }
    None
}

/// Windows folder picker (via PowerShell, no extra dependency). None = cancelled.
#[cfg(windows)]
fn pick_folder(current: &str) -> Option<String> {
    let script = format!(
        "Add-Type -AssemblyName System.Windows.Forms;$d=New-Object System.Windows.Forms.FolderBrowserDialog;$d.Description='Folder for your apps';$d.UseDescriptionForTitle=$true;$d.SelectedPath='{}';$f=New-Object System.Windows.Forms.Form;$f.TopMost=$true;if($d.ShowDialog($f) -eq 'OK'){{[Console]::Out.Write($d.SelectedPath)}}",
        current.replace('\'', "''")
    );
    let out = crate::runtime::hidden("powershell")
        .args(["-NoProfile", "-STA", "-NonInteractive", "-Command", &script])
        .stdout(std::process::Stdio::piped())
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn spawn(cmd: &str, args: &[&str]) {
    let mut c = std::process::Command::new(cmd);
    c.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    let _ = c.spawn().map(reap);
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
        .with_min_inner_size(LogicalSize::new(640, 480))
        .with_window_icon({
            let i = crate::pack::brand_icon()
                .resize(64, 64, image::imageops::FilterType::Triangle)
                .to_rgba8();
            let (w, h) = i.dimensions();
            tao::window::Icon::from_rgba(i.into_raw(), w, h).ok()
        })
        .build(&event_loop)?;

    let page = if cfg!(windows) {
        PAGE.to_string()
    } else {
        PAGE.replace("fast Windows app", "fast desktop app")
            .replace("Start with Windows", "Start on login")
            .replace(
                "Click to add from your library, or paste Chro",
                "Windows only — ignored on Linux (WebKitGTK has no extension support). Click to add from your library, or paste Chro",
            )
    };
    let html = page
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
                        // The app must not inherit our test/debug env, nor our (detached, invalid)
                        // console handles — that made CreateProcess fail with os error 50.
                        c.env_remove("RUSTPAKE_DEBUG_PORT")
                            .env_remove("RUSTPAKE_PAGE")
                            .stdin(std::process::Stdio::null())
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null());
                        match c.spawn().map(reap) {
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
                    Ok(Msg::BrowseFolder { current }) => bg(p, Box::new(move || match pick_folder(&current) {
                        Some(f) => js_call("onFolder", f),
                        None => "void 0".into(),
                    })),
                    Ok(Msg::Apps { root }) => bg(p, Box::new(move || js_call("onApps", list_apps(Path::new(&root))))),
                    Ok(Msg::Update { path }) => bg(
                        p,
                        Box::new(move || match { quit_app(Path::new(&path)); crate::pack::update_app(Path::new(&path)) } {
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
                                quit_app(Path::new(&a.exe));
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
                        Box::new(move || match { quit_app(Path::new(&path)); crate::pack::delete_app(Path::new(&path)) } {
                            Ok(()) => js_call("toast", "✔ App deleted".to_string()) + ";refreshApps()",
                            Err(e) => js_call("toast", format!("✖ {e}")),
                        }),
                    ),
                    Ok(Msg::Stop { path }) => bg(
                        p,
                        Box::new(move || {
                            let Some(name) = read_app(Path::new(&path)).map(|c| c.name) else {
                                return js_call("toast", "✖ Not a rustpake app".to_string());
                            };
                            quit_app(Path::new(&path));
                            if is_running(&name) {
                                js_call("toast", "✖ The app did not close — try Force stop".to_string()) + ";refreshApps()"
                            } else {
                                js_call("toast", format!("✔ {name} closed")) + ";refreshApps()"
                            }
                        }),
                    ),
                    Ok(Msg::Kill { path }) => bg(
                        p,
                        Box::new(move || match kill_app(Path::new(&path)) {
                            Ok(()) => js_call("toast", "✔ Force stopped (all its processes ended)".to_string()) + ";refreshApps()",
                            Err(e) => js_call("toast", format!("✖ {e}")) + ";refreshApps()",
                        }),
                    ),
                    Ok(Msg::Usage { paths }) => bg(p, Box::new(move || js_call("onUsage", usage(&paths)))),
                    Ok(Msg::Settings { path }) => {
                        let json = Path::new(&path).with_extension("json");
                        // Apps write their JSON on first launch; make sure there is one to edit.
                        if !json.exists() {
                            if let Some(cfg) = read_app(Path::new(&path)) {
                                let _ = crate::config::write_settings(&cfg, &json);
                            }
                        }
                        // Open the app's own Settings screen (it has "Edit JSON…" for the raw file).
                        // Running → ask it over its single-instance port; else start it with --settings.
                        let asked = read_app(Path::new(&path))
                            .filter(|c| c.single_instance && is_running(&c.name))
                            .and_then(|c| std::net::TcpStream::connect(("127.0.0.1", crate::runtime::instance_port(&c.name))).ok())
                            .map(|mut s| {
                                use std::io::Write;
                                s.write_all(b"settings").is_ok()
                            })
                            .unwrap_or(false);
                        if !asked {
                            let mut c = std::process::Command::new(&path);
                            c.arg("--settings")
                                .env_remove("RUSTPAKE_DEBUG_PORT")
                                .env_remove("RUSTPAKE_PAGE")
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null());
                            if let Some(d) = Path::new(&path).parent() {
                                c.current_dir(d);
                            }
                            if let Err(e) = c.spawn().map(reap) {
                                let _ = webview.evaluate_script(&js_call("toast", format!("✖ Could not open settings: {e}")));
                            } else {
                                bg(p, Box::new(|| {
                                    std::thread::sleep(std::time::Duration::from_millis(1500));
                                    "refreshApps()".into()
                                }));
                            }
                        }
                    }
                    Ok(Msg::ExtOptions { path, id }) => {
                        // The extension's options page lives inside an app that uses it.
                        let asked = read_app(Path::new(&path))
                            .filter(|c| c.single_instance && is_running(&c.name))
                            .and_then(|c| std::net::TcpStream::connect(("127.0.0.1", crate::runtime::instance_port(&c.name))).ok())
                            .map(|mut s| {
                                use std::io::Write;
                                s.write_all(format!("extopts:{id}").as_bytes()).is_ok()
                            })
                            .unwrap_or(false);
                        if !asked {
                            let mut c = std::process::Command::new(&path);
                            c.arg("--ext-options")
                                .arg(&id)
                                .env_remove("RUSTPAKE_DEBUG_PORT")
                                .env_remove("RUSTPAKE_PAGE")
                                .stdin(std::process::Stdio::null())
                                .stdout(std::process::Stdio::null())
                                .stderr(std::process::Stdio::null());
                            if let Some(d) = Path::new(&path).parent() {
                                c.current_dir(d);
                            }
                            if let Err(e) = c.spawn().map(reap) {
                                let _ = webview.evaluate_script(&js_call("toast", format!("✖ Could not open the app: {e}")));
                            }
                        }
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

/// Manager UI (HTML/CSS/JS in its own file so it can be checked with `node --check`).
const PAGE: &str = include_str!("gui_page.html");

fn yes() -> bool {
    true
}
