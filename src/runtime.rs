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
static UI_SCALE: std::sync::OnceLock<f64> = std::sync::OnceLock::new();

/// Extra toolbar scale from the `toolbar_scale` setting. Everything is in logical pixels, so
/// Windows DPI scaling is already applied by WebView2/tao — the screen width is NOT used.
fn ui_scale() -> f64 {
    *UI_SCALE.get().unwrap_or(&1.0)
}

/// Floating toolbar that appears when the mouse reaches the top edge (`toolbar_style: "hover"`).
static HOVER: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

fn hover_mode() -> bool {
    *HOVER.get().unwrap_or(&false)
}

/// Where the floating toolbar sits: centred near the top.
fn pill_rect(w: f64) -> Rect {
    // Grows with the number of tabs (up to the window width) so tab titles stay readable.
    let n = TAB_COUNT.load(std::sync::atomic::Ordering::Relaxed).max(1) as f64;
    let pw = (w - 16.0).min((720.0 + 170.0 * n) * ui_scale()).max(200.0);
    // + room for the shadow (the view is transparent around the pill)
    rect(
        ((w - pw) / 2.0).max(0.0),
        5.0,
        pw,
        if cfg!(target_os = "linux") {
            bar_height()
        } else {
            bar_height() + 8.0 * ui_scale()
        },
    )
}

/// Linux: fade a view in / out with GTK widget opacity (~160 ms). Newer fades cancel older ones.
#[cfg(target_os = "linux")]
fn fade(view: &WebView, show: bool) {
    use gtk::prelude::*;
    use wry::WebViewExtUnix;
    thread_local!(static GEN: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
    let g = GEN.with(|c| {
        c.set(c.get().wrapping_add(1));
        c.get()
    });
    let w = view.webview();
    if show && !w.is_visible() {
        w.set_opacity(0.0);
    }
    let from = w.opacity();
    let to = if show { 1.0 } else { 0.0 };
    let mut i = 0;
    gtk::glib::timeout_add_local(std::time::Duration::from_millis(16), move || {
        if GEN.with(|c| c.get()) != g {
            return gtk::glib::ControlFlow::Break;
        }
        i += 1;
        let t = (i as f64 / 10.0).min(1.0);
        let e = 1.0 - (1.0 - t).powi(3); // ease-out
        w.set_opacity(from + (to - from) * e);
        if t >= 1.0 {
            gtk::glib::ControlFlow::Break
        } else {
            gtk::glib::ControlFlow::Continue
        }
    });
}

/// Put a child WebView above its siblings (new tabs are created on top of the floating bar).
fn raise(view: &WebView) {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        };
        use wry::WebViewExtWindows;
        let mut hwnd = windows::Win32::Foundation::HWND::default();
        if view.controller().ParentWindow(&mut hwnd).is_ok() {
            SetWindowPos(
                hwnd.0 as _,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
    #[cfg(target_os = "linux")]
    {
        // WebKitWebView has its own GdkWindow: raising it puts it above its siblings for both
        // drawing and input (re-adding the widget to the GtkFixed would unrealize the page).
        use gtk::prelude::*;
        use wry::WebViewExtUnix;
        if let Some(gw) = view.webview().window() {
            gw.raise();
        }
    }
    #[cfg(target_os = "macos")]
    let _ = view;
}

/// Show / hide a child WebView. On Linux the views are `no_show_all` (so the window's show_all
/// can't reveal hidden overlays), which also blocks wry's set_visible(true) → show it directly.
fn vis(view: &WebView, on: bool) {
    let _ = view.set_visible(on);
    #[cfg(target_os = "linux")]
    if on {
        use gtk::prelude::*;
        use wry::WebViewExtUnix;
        view.webview().show();
    }
}

/// Position / size a child WebView. On Linux wry's set_bounds only does a one-off size_allocate,
/// so the next GTK layout snaps the view back to its first size (grey strip, toolbar in the wrong
/// place): also move it inside its GtkFixed and change its size request.
fn place(view: &WebView, r: Rect) {
    let _ = view.set_bounds(r);
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        use wry::WebViewExtUnix;
        let w = view.webview();
        let sf = w.scale_factor() as f64;
        let (x, y): (i32, i32) = r.position.to_logical::<i32>(sf).into();
        let (cw, ch): (i32, i32) = r.size.to_logical::<i32>(sf).into();
        if let Some(fixed) = w.parent().and_then(|p| p.downcast::<gtk::Fixed>().ok()) {
            fixed.move_(&w, x, y);
        }
        w.set_size_request(cw.max(1), ch.max(1));
    }
}

/// Toolbar height in logical pixels.
fn bar_height() -> f64 {
    (40.0 * ui_scale()).round()
}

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
    /// Content area of a window changed size (Linux size-allocate).
    #[cfg_attr(windows, allow(dead_code))]
    Relayout(tao::window::WindowId),
    Show,
    #[cfg(windows)]
    PermissionPrompt,
    /// IPC from the toolbar (tab = None) or a tab's page.
    Ipc {
        tab: Option<u32>,
        msg: String,
    },
    /// Open a tab: url, account (None = same account as the active tab).
    NewTab(String, Option<u32>),
    Load {
        tab: u32,
        url: String,
    },
    Menu(MenuEvent),
    Tray(TrayIconEvent),
    /// Real extension ids/states reported by WebView2.
    RtExts(Vec<crate::wv2::RtExt>),
    /// Extension downloaded/unpacked (folder, settings entry) → register with WebView2.
    ExtInstalled(Result<(PathBuf, String), String>),
    /// WebView2 finished adding an extension.
    ExtAdded(Result<crate::wv2::RtExt, String>, String),
    /// Something changed (enable/remove done) → refresh from WebView2.
    ExtsChanged,
    /// Startup registration of one extension folder finished.
    ExtLoaded(String, Result<crate::wv2::RtExt, String>),
    /// Hide the floating toolbar if nothing re-showed it since (generation number).
    HideBar(u64),
    /// Outro animation finished → really hide the floating toolbar.
    HideBarNow(u64),
    /// Periodic check for the PIN lock timeout.
    Tick,
    /// A download finished (ok, saved file path).
    Downloaded(bool, String),
    /// Linux: an extension page asked for its options page / a new tab.
    #[cfg_attr(windows, allow(dead_code))]
    ExtRequest,
    /// Message for the user, shown as a toast in the active tab.
    Notice(String),
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct WindowState {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    maximized: bool,
    zoom: f64,
    /// `zoom` from the settings when this was saved: editing the JSON zoom overrides the
    /// remembered Ctrl+/- zoom.
    cfg_zoom: f64,
}

#[derive(Serialize, Deserialize, Default)]
struct Session {
    tabs: Vec<String>,
    active: usize,
    /// Account of each tab (0 = main login). Same order as `tabs`.
    #[serde(default)]
    accounts: Vec<u32>,
}

struct Tab {
    id: u32,
    /// 0 = main login; N = separate WebView2 profile "accountN" (own cookies / login).
    account: u32,
    view: WebView,
    title: String,
    url: String,
    icon: String,
    /// Asleep: page unloaded to save memory (restored-but-unopened or idle tab); loads `url`
    /// again when activated.
    asleep: std::cell::Cell<bool>,
    /// When this tab was last the active one.
    seen: std::cell::Cell<std::time::Instant>,
}

#[derive(Clone)]
enum Action {
    Show,
    NewTab,
    NewAccountTab,
    CloseTab,
    Pin,
    Reload,
    ExtPopup(String),
    /// Show / hide an extension's toolbar button.
    ExtPin(String),
    /// The 🧩 toolbar menu with every extension.
    ExtsMenu,
    /// Open the Chrome Web Store in a tab.
    WebStore,
    ExtOptions(String),
    ExtToggle(String),
    ExtRemove(String),
    ExtStore(String),
    ExtFolder(String),
    ExtMenu(String),
    Manage,
    Autostart,
    Shortcut,
    Settings,
    SettingsJson,
    Notifications,
    NotificationPreview,
    Folder,
    ClearData,
    Quit,
    Lock,
    LockSettings,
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
pub fn instance_port(name: &str) -> u16 {
    let mut h: u32 = 2166136261;
    for b in name.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    40000 + (h % 20000) as u16
}

/// Append a line to `data\app.log` (diagnostics for things that fail silently).
pub(crate) fn applog(msg: &str) {
    if let Some(cfg) = crate::config::read_embedded() {
        let p = cfg.data_dir().join("app.log");
        if std::fs::metadata(&p)
            .map(|m| m.len() > 256 * 1024)
            .unwrap_or(false)
        {
            let _ = std::fs::remove_file(&p);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&p)
        {
            let _ = writeln!(f, "{msg}");
        }
    }
}

pub fn hidden(cmd: &str) -> std::process::Command {
    #[allow(unused_mut)]
    let mut c = std::process::Command::new(cmd);
    // Packed apps / the GUI have no console: children must not inherit invalid std handles
    // (PowerShell silently fails with them). `.output()` still captures, it overrides these.
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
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

#[cfg(windows)]
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Linux: XDG autostart entry `~/.config/autostart/rustpake-<name>.desktop`.
#[cfg(not(windows))]
fn autostart_file(name: &str) -> Option<PathBuf> {
    Some(
        dirs::config_dir()?
            .join("autostart")
            .join(format!("rustpake-{}.desktop", crate::pack::safe_name(name))),
    )
}

#[cfg(not(windows))]
fn autostart_enabled(name: &str) -> bool {
    autostart_file(name).map(|p| p.is_file()).unwrap_or(false)
}

#[cfg(not(windows))]
fn set_autostart(name: &str, on: bool, background: bool) {
    let Some(p) = autostart_file(name) else {
        return;
    };
    if on {
        let exe = std::env::current_exe().unwrap_or_default();
        let _ = std::fs::create_dir_all(p.parent().unwrap_or(Path::new(".")));
        let entry = crate::pack::desktop_entry(&exe, name);
        let entry = if background {
            let mut out = String::new();
            for line in entry.lines() {
                out.push_str(line);
                if line.starts_with("Exec=") {
                    out.push_str(" --background");
                }
                out.push(char::from(10));
            }
            out
        } else {
            entry
        };
        let _ = std::fs::write(&p, entry);
    } else {
        let _ = std::fs::remove_file(&p);
    }
}

#[cfg(windows)]
fn autostart_enabled(name: &str) -> bool {
    cfg!(windows)
        && hidden("reg")
            .args(["query", RUN_KEY, "/v", name])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
}

#[cfg(windows)]
fn set_autostart(name: &str, on: bool, background: bool) {
    let exe = std::env::current_exe().unwrap_or_default();
    if on {
        let command = format!(
            "{q}{}{q}{}",
            exe.display(),
            if background { " --background" } else { "" },
            q = char::from(34)
        );
        let _ = hidden("reg")
            .args([
                "add", RUN_KEY, "/v", name, "/t", "REG_SZ", "/d", &command, "/f",
            ])
            .status();
    } else {
        let _ = hidden("reg")
            .args(["delete", RUN_KEY, "/v", name, "/f"])
            .status();
    }
}

/// Put text on the Windows clipboard (CF_UNICODETEXT).
fn set_clipboard(text: &str) -> bool {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
        };
        use windows_sys::Win32::System::Memory::{
            GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
        };
        const CF_UNICODETEXT: u32 = 13;
        let w: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let mut opened = false;
        for _ in 0..10 {
            if OpenClipboard(std::ptr::null_mut()) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if !opened {
            return false;
        }
        EmptyClipboard();
        let h = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
        let mut ok = false;
        if !h.is_null() {
            let p = GlobalLock(h) as *mut u16;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                GlobalUnlock(h);
                ok = !SetClipboardData(CF_UNICODETEXT, h as _).is_null();
            }
        }
        CloseClipboard();
        ok
    }
    #[cfg(not(windows))]
    {
        // Wayland (wl-copy), then X11 (xclip / xsel).
        let tools: [(&str, &[&str]); 3] = [
            ("wl-copy", &[]),
            ("xclip", &["-selection", "clipboard"]),
            ("xsel", &["--clipboard", "--input"]),
        ];
        for (cmd, args) in tools {
            let child = hidden(cmd)
                .args(args)
                .stdin(std::process::Stdio::piped())
                .spawn();
            if let Ok(mut c) = child {
                if let Some(mut si) = c.stdin.take() {
                    let _ = si.write_all(text.as_bytes());
                }
                if c.wait().map(|s| s.success()).unwrap_or(false) {
                    return true;
                }
            }
        }
        false
    }
}

/// Menu item with a keyboard shortcut shown on the right. Windows: "Label\tKeys" (Win32 aligns
/// it). Linux: a real accelerator (GTK aligns it; see the dummy accel window in `run`).
fn item(label: &str, keys: &str, enabled: bool) -> MenuItem {
    #[cfg(target_os = "linux")]
    {
        MenuItem::new(label, enabled, keys.parse().ok())
    }
    #[cfg(not(target_os = "linux"))]
    {
        MenuItem::new(format!("{label}\t{keys}"), enabled, None)
    }
}

fn check_item(label: &str, keys: &str, checked: bool) -> CheckMenuItem {
    #[cfg(target_os = "linux")]
    {
        CheckMenuItem::new(label, true, checked, keys.parse().ok())
    }
    #[cfg(not(target_os = "linux"))]
    {
        CheckMenuItem::new(format!("{label}\t{keys}"), true, checked, None)
    }
}

/// Pop up a menu over the app window (⋮ menu, extension right-click menu).
fn show_menu(menu: &Menu, window: &Window, pos: Option<tao::dpi::Position>) {
    use tray_icon::menu::ContextMenu;
    #[cfg(windows)]
    unsafe {
        use tao::platform::windows::WindowExtWindows;
        menu.show_context_menu_for_hwnd(window.hwnd() as _, pos);
    }
    #[cfg(target_os = "linux")]
    {
        use tao::platform::unix::WindowExtUnix;
        menu.show_context_menu_for_gtk_window(window.gtk_window().as_ref(), pos);
    }
    #[cfg(target_os = "macos")]
    let _ = (menu, window, pos);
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

#[cfg(target_os = "linux")]
fn set_linux_window_icon(window: &Window) {
    use gtk::{gdk, prelude::*};
    use tao::platform::unix::WindowExtUnix;
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let path = crate::pack::ensure_desktop_icon(&exe);
    let gtk_window = window.gtk_window();
    let _ = gtk_window.set_icon_from_file(&path);
    let Ok(img) = image::open(path) else { return };
    let img = img
        .resize(128, 128, image::imageops::FilterType::Lanczos3)
        .into_rgba8();
    let mut pixels: Vec<std::os::raw::c_ulong> = vec![img.width() as _, img.height() as _];
    pixels.extend(
        img.pixels()
            .map(|p| u32::from_be_bytes([p[3], p[0], p[1], p[2]]) as std::os::raw::c_ulong),
    );
    let apply = move |w: &gtk::ApplicationWindow| {
        if let Some(gdk_window) = w.window() {
            if gdk_window.display().type_().name() == "GdkX11Display" {
                gdk::property_change(
                    &gdk_window,
                    &gdk::Atom::intern("_NET_WM_ICON"),
                    &gdk::Atom::intern("CARDINAL"),
                    32,
                    gdk::PropMode::Replace,
                    gdk::ChangeData::ULongs(&pixels),
                );
            }
        }
    };
    apply(&gtk_window);
    gtk_window.connect_map(move |w| apply(w));
}

/// Keyboard shortcuts: (action, default keys, label). Keys are "Ctrl+Alt+Shift+Key", several split by " / ".
pub const KEYS: &[(&str, &str, &str)] = &[
    ("newtab", "Ctrl+T", "New tab"),
    ("closetab", "Ctrl+W / Ctrl+F4", "Close tab"),
    ("reopentab", "Ctrl+Shift+T", "Reopen closed tab"),
    ("nexttab", "Ctrl+Tab / Ctrl+PageDown", "Next tab"),
    ("prevtab", "Ctrl+Shift+Tab / Ctrl+PageUp", "Previous tab"),
    ("tab1", "Ctrl+1", "Tab 1"),
    ("tab2", "Ctrl+2", "Tab 2"),
    ("tab3", "Ctrl+3", "Tab 3"),
    ("tab4", "Ctrl+4", "Tab 4"),
    ("tab5", "Ctrl+5", "Tab 5"),
    ("tab6", "Ctrl+6", "Tab 6"),
    ("tab7", "Ctrl+7", "Tab 7"),
    ("tab8", "Ctrl+8", "Tab 8"),
    ("tab9", "Ctrl+9", "Last tab"),
    ("newaccount", "Ctrl+Shift+N", "New tab with another account"),
    ("address", "Ctrl+L / Alt+D / F6", "Edit address"),
    ("reload", "F5 / Ctrl+R", "Reload"),
    (
        "hardreload",
        "Ctrl+Shift+R / Shift+F5 / Ctrl+F5",
        "Hard reload",
    ),
    ("back", "Alt+Left / Alt+Backspace", "Back"),
    ("forward", "Alt+Right", "Forward"),
    ("home", "Alt+Home", "Home page"),
    ("fullscreen", "F11", "Fullscreen"),
    ("zoom_in", "Ctrl+= / Ctrl+Shift+=", "Zoom in"),
    ("zoom_out", "Ctrl+- / Ctrl+Shift+-", "Zoom out"),
    ("zoom_reset", "Ctrl+0", "Reset zoom"),
    ("print", "Ctrl+P", "Print"),
    ("copyurl", "", "Copy page link"),
    ("devtools", "Ctrl+Shift+I / F12", "DevTools"),
    ("pin", "Ctrl+Shift+P", "Pin on top"),
    ("lock", "Ctrl+Shift+L", "Lock with PIN"),
    ("settings", "Ctrl+,", "Settings"),
    ("minimize", "", "Minimize / hide"),
    ("quitapp", "Ctrl+Shift+Q", "Quit app"),
];

/// Effective shortcuts (defaults + the app's overrides) as action → keys.
fn shortcut_list(
    cfg_keys: &std::collections::BTreeMap<String, String>,
) -> Vec<(String, String, String, String)> {
    KEYS.iter()
        .map(|(a, d, l)| {
            let cur = cfg_keys.get(*a).cloned().unwrap_or_else(|| d.to_string());
            (a.to_string(), cur, d.to_string(), l.to_string())
        })
        .collect()
}

/// Combo → action lookup table for the page / toolbar scripts.
fn keys_json(cfg_keys: &std::collections::BTreeMap<String, String>) -> String {
    let mut m = serde_json::Map::new();
    for (a, cur, _, _) in shortcut_list(cfg_keys) {
        for k in cur.split('/').map(str::trim).filter(|k| !k.is_empty()) {
            m.entry(k.to_string()).or_insert(a.clone().into());
        }
    }
    serde_json::Value::Object(m).to_string()
}

/// IPC commands a tab's web page may send (everything else is toolbar / manager only).
const TAB_CMDS: &[&str] = &[
    "info",
    "fullscreen",
    "zoom_in",
    "zoom_out",
    "zoom_reset",
    "zoom_by",
    "devtools",
    "pin",
    "settings",
    "newtab",
    "external",
    "address",
    "closetab",
    "nexttab",
    "prevtab",
    "hover",
    "unhover",
    "lock",
    "newaccount",
    "reopentab",
    "tabn",
    "hardreload",
    "home",
    "exitfs",
    "quitapp",
    "minimize",
    "copyurl",
    "store_add",
];

const PAGE_JS: &str = r#"
(() => {
  if (window.__rustpake || window.top !== window) return; window.__rustpake = true;
  const send = (m) => window.ipc && window.ipc.postMessage(m);
  // Keyboard shortcuts: combo → action table from the app (window.__rpKeys, changeable in Settings).
  const combo = (e) => {
    let k = e.key; if (!k || ['Control', 'Shift', 'Alt', 'Meta'].includes(k)) return '';
    let shift = e.shiftKey;
    if (k === '+') { k = '='; shift = false; }
    if (k.length === 1) k = k.toUpperCase(); else if (k.startsWith('Arrow')) k = k.slice(5); else if (k === ' ') k = 'Space';
    return (e.ctrlKey || e.metaKey ? 'Ctrl+' : '') + (e.altKey ? 'Alt+' : '') + (shift ? 'Shift+' : '') + k;
  };
  window.addEventListener('keydown', (e) => {
    if (e.key === 'Escape') send('exitfs');
    const a = (window.__rpKeys || {})[combo(e)]; if (!a) return;
    e.preventDefault(); e.stopPropagation();
    if (a === 'reload' || a === 'hardreload') location.reload();
    else if (a === 'back') history.back();
    else if (a === 'forward') history.forward();
    else if (a === 'print') window.print();
    else if (a === 'copyurl') send('copyurl');
    else if (a === 'newtab') send('newtab:');
    else if (/^tab\d$/.test(a)) send('tabn:' + a.slice(3));
    else send(a);
  }, true);

  // Small centred message at the top of the page (fullscreen hint, "Link copied").
  window.__rpToast = (html, ms = 2600) => {
    let h = document.getElementById('__rp_toast');
    if (!h) { h = document.createElement('div'); h.id = '__rp_toast'; (document.body || document.documentElement).appendChild(h); }
    const sh = h.shadowRoot || h.attachShadow({ mode: 'open' });
    sh.innerHTML = `<style>.t{position:fixed;left:50%;top:72px;z-index:2147483647;transform:translate(-50%,-14px);opacity:0;
      background:rgba(24,26,31,.92);color:#fff;font:14px "Segoe UI",system-ui,sans-serif;padding:11px 18px;border-radius:12px;
      box-shadow:0 8px 30px rgba(0,0,0,.35);border:1px solid rgba(255,255,255,.12);backdrop-filter:blur(8px);
      transition:opacity .22s ease,transform .3s cubic-bezier(.2,.9,.3,1.2);pointer-events:none;white-space:nowrap}
      .t.on{opacity:1;transform:translate(-50%,0)}kbd{font:600 12px "Segoe UI",sans-serif;padding:2px 8px;margin:0 3px;border-radius:6px;
      background:rgba(255,255,255,.14);border:1px solid rgba(255,255,255,.22);border-bottom-width:2px}</style><div class="t">${html}</div>`;
    const t = sh.querySelector('.t'); requestAnimationFrame(() => requestAnimationFrame(() => t.classList.add('on')));
    clearTimeout(h._t); h._t = setTimeout(() => t.classList.remove('on'), ms);
  };

  // Report title / url / favicon to the toolbar.
  let last = '';
  const report = () => {
    const ic = document.querySelector('link[rel~="icon"]');
    const s = JSON.stringify([document.title, location.href, ic ? ic.href : location.origin + '/favicon.ico']);
    if (s !== last) { last = s; send('info:' + s); }
  };
  setInterval(report, 1000);

  // Ctrl + mouse wheel / touchpad pinch → smooth zoom (small steps, batched per frame).
  // The non-passive listener is attached only while Ctrl is down: a permanent one makes WebKit
  // stop chaining wheel scrolls out of inner boxes (e.g. a sideways-scrolling code block).
  // Touchpad pinch arrives as ctrlKey wheel events without a keydown, hence the mousemove check.
  let zAcc = 0, zRaf = 0, zOn = false;
  const zWheel = (e) => {
    if (!e.ctrlKey) { zOff(); return; } e.preventDefault();
    zAcc += e.deltaMode === 1 ? e.deltaY * 33 : e.deltaY;
    if (!zRaf) zRaf = requestAnimationFrame(() => { zRaf = 0; const d = zAcc; zAcc = 0; if (d) send('zoom_by:' + (-d / 1000).toFixed(4)); });
  };
  const zOff = () => { if (zOn) { zOn = false; window.removeEventListener('wheel', zWheel, true); } };
  const zArm = () => { if (!zOn) { zOn = true; window.addEventListener('wheel', zWheel, { passive: false, capture: true }); } };
  window.addEventListener('keydown', (e) => { if (e.key === 'Control') zArm(); }, true);
  window.addEventListener('keyup', (e) => { if (e.key === 'Control') zOff(); }, true);
  window.addEventListener('blur', zOff);
  window.addEventListener('mousemove', (e) => { if (e.ctrlKey) zArm(); else zOff(); }, { passive: true, capture: true });
  document.addEventListener('visibilitychange', zOff);
  // Mouse at the top edge -> show the floating toolbar.
  let hv = 0;
  // Back in the page well below the toolbar → hide it (the toolbar's own mouseleave can be missed
  // when the pointer never entered it, e.g. a fast move on Linux/WebKitGTK).
  let shown = false;
  window.addEventListener('mousemove', (e) => {
    if (e.clientY < 8 && !e.buttons && Date.now() - hv > 400) { hv = Date.now(); shown = true; send('hover'); }
    else if (shown && e.clientY > 90) { shown = false; send('unhover'); }
  }, true);
  // Leaving the page through the top (into the title bar, or a fast flick past the top rows that
  // skips the y < 8 check) also shows the toolbar.
  document.documentElement.addEventListener('mouseleave', (e) => {
    if (e.clientY < 40 && !e.buttons && Date.now() - hv > 400) { hv = Date.now(); shown = true; send('hover'); }
  });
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
  window.addEventListener('mousedown', (e) => { if (menu && e.composedPath().includes(menu)) return; close(); }, true);
  window.addEventListener('blur', close);
  window.addEventListener('keydown', (e) => { if (e.key === 'Escape') close(); }, true);
})();
// Chrome Web Store inside the app: an "Add to this app" button on every extension's page.
(() => {
  if (location.hostname !== 'chromewebstore.google.com' || window.top !== window) return;
  const send = (m) => window.ipc && window.ipc.postMessage(m);
  let btn = null;
  const idOf = () => (location.pathname.match(/\/detail\/(?:[^/]+\/)?([a-p]{32})/) || [])[1];
  const sync = () => {
    const id = idOf();
    if (!document.body) return;
    if (!btn) {
      btn = document.createElement('button');
      btn.textContent = '＋ Add to this app';
      btn.style.cssText = 'position:fixed;z-index:2147483647;right:24px;bottom:24px;padding:12px 20px;border:0;border-radius:24px;background:#1a73e8;color:#fff;font:600 15px system-ui,sans-serif;box-shadow:0 4px 16px rgba(0,0,0,.35);cursor:pointer';
      btn.onclick = () => { const i = idOf(); if (i) { send('store_add:' + i); btn.textContent = 'Installing…'; btn.disabled = true; } };
      document.body.appendChild(btn);
    }
    if (btn.dataset.id !== (id || '')) { btn.dataset.id = id || ''; btn.textContent = '＋ Add to this app'; btn.disabled = false; }
    btn.style.display = id ? '' : 'none';
    // Google's own (greyed-out) "Add to Chrome" button installs into this app too.
    if (id) for (const b of document.querySelectorAll('button')) {
      if (b === btn || b.dataset.rp) continue;
      const t = (b.textContent || '').trim();
      if (!/^(Add to Chrome|Remove from Chrome)$/.test(t)) continue;
      b.dataset.rp = '1';
      b.disabled = false;
      b.removeAttribute('disabled');
      b.removeAttribute('aria-disabled');
      b.style.cssText += ';opacity:1;cursor:pointer;background:#1a73e8;color:#fff;border-radius:20px;pointer-events:auto';
      const span = [...b.querySelectorAll('span')].find((x) => /Chrome/.test(x.textContent || '') && !x.children.length);
      (span || b).textContent = 'Add to this app';
      b.addEventListener('click', (e) => { e.preventDefault(); e.stopImmediatePropagation(); btn.click(); }, true);
    }
  };
  setInterval(sync, 700);
  document.addEventListener('DOMContentLoaded', sync);
})();
"#;

const BAR_HTML: &str = r##"<!doctype html><html><head><meta charset="utf-8"><style>
:root{--bg:#f1f3f4;--tab:#fff;--tx:#1f1f1f;--mut:#5f6368;--hov:#e2e4e7;--acc:#e2862a}
@media (prefers-color-scheme:dark){:root{--bg:#1f2023;--tab:#35363a;--tx:#e8eaed;--mut:#9aa0a6;--hov:#2d2e31}}
*{box-sizing:border-box}/*ZOOM*/html,body{margin:0;height:100%;overflow:hidden;background:var(--bg);color:var(--tx);font:13px "Segoe UI",system-ui,sans-serif;user-select:none}
.bar{display:flex;align-items:center;height:100%;padding:0 6px;gap:4px}
.tabs{display:flex;gap:3px;flex:1;min-width:0;overflow-x:auto;scrollbar-width:none;align-items:center;height:100%}
.tab{display:flex;align-items:center;gap:6px;height:26px;padding:0 4px 0 9px;border-radius:7px;min-width:110px;max-width:240px;flex:1 1 200px;cursor:default}
.tab:hover{background:var(--hov)}.tab.on{background:var(--tab);box-shadow:0 1px 2px rgba(0,0,0,.15)}
.tab img{width:16px;height:16px;flex:none}.tab span{flex:1;overflow:hidden;white-space:nowrap;text-overflow:ellipsis}
.x{width:20px;height:20px;border-radius:50%;display:grid;place-items:center;color:var(--mut);flex:none;font-size:14px}.x:hover{background:var(--hov);color:var(--tx)}
.title{flex:1;min-width:0;overflow:hidden;white-space:nowrap;text-overflow:ellipsis;padding:0 8px;color:var(--mut)}
.b{width:28px;height:28px;border-radius:6px;display:grid;place-items:center;cursor:default;flex:none;color:var(--mut);font-size:16px}
.b:hover{background:var(--hov);color:var(--tx)}.b img{width:16px;height:16px}.b.on{color:var(--acc);background:var(--hov)}
.b.off img{filter:grayscale(1);opacity:.4}
.b svg{display:block}
.acc{flex:none;min-width:15px;height:15px;padding:0 3px;border-radius:8px;color:#fff;font-size:10px;line-height:15px;text-align:center;font-weight:700}.b.done{color:#3fb950}
.tab,.b,.x,.zv,.tabs .b{cursor:pointer}.tab.on span{cursor:text}
.sep{width:1px;height:18px;background:var(--hov);margin:0 2px}
.tabs .b{flex:none}
.zm{display:flex;align-items:center;gap:1px}.b.s{width:22px;font-size:15px}
.zv{min-width:40px;text-align:center;color:var(--mut);font-size:12px;cursor:default;border-radius:6px;padding:3px 0}.zv:hover{background:var(--hov);color:var(--tx)}
html.hover,html.hover body{background:transparent}
body.hover{padding:1px 3px 7px}
body.hover .bar{background:var(--bg);border:1px solid var(--hov);border-radius:10px;box-shadow:0 3px 10px rgba(0,0,0,.3);
  opacity:0;transform:translateY(-110%) scale(.96);transform-origin:50% 0;
  transition:opacity .16s ease,transform .2s cubic-bezier(.4,0,1,1)}
body.hover.in .bar{opacity:1;transform:none;transition:opacity .18s ease,transform .26s cubic-bezier(.2,.9,.25,1.15)}
body.hover .tab{height:26px}
/* Linux/WebKitGTK can't show other views through a transparent one: the view is exactly the pill,
   filled in one colour edge to edge; the window fades it (GTK opacity) instead of CSS. */
html.solid.hover,html.solid.hover body{background:var(--bg);height:100%}
html.solid body.hover{padding:0}
html.solid body.hover .bar{height:100%;box-sizing:border-box;border:1px solid var(--hov);border-radius:0;box-shadow:none;
  opacity:1;transform:none;transition:none}
.ab{display:none;flex:1;align-items:center;min-width:0;height:30px;padding:0 3px 0 10px;gap:2px;border-radius:9px;
  background:var(--tab);border:1px solid var(--hov);box-shadow:0 0 0 3px rgba(127,127,127,.12)}
.bar.editing .tabs{display:none}.bar.editing .ab{display:flex}
.ab .lk{flex:none;display:grid;place-items:center;color:var(--mut)}.ab .lk.sec{color:#3fb950}
.ab input#abin{flex:1;min-width:0;height:100%;border:0;background:transparent;color:var(--tx);padding:0 6px;font:inherit;outline:none}
.ab input#abin::selection{background:rgba(100,150,255,.35)}
.ab .ib{flex:none;width:26px;height:24px;display:grid;place-items:center;border:0;border-radius:6px;background:transparent;color:var(--mut);cursor:pointer;padding:0}
.ab .ib:hover{background:var(--hov);color:var(--tx)}
.ab .ib.go{color:var(--tx)}
.ab label.ib input{display:none}.ab label.ib:has(input:checked){background:var(--hov);color:var(--tx)}
.ab .kb{flex:none;font-size:11px;color:var(--mut);border:1px solid var(--hov);border-radius:4px;padding:0 5px;margin-right:2px}
</style></head><body><div class="bar">
<div class="b" id="back" title="Back (Alt+←)"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19 12H5M12 19l-7-7 7-7"/></svg></div><div class="b" id="fwd" title="Forward (Alt+→)"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14M12 5l7 7-7 7"/></svg></div><div class="b" id="reload" title="Reload (F5)"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-3-6.7L21 8"/><path d="M21 3v5h-5"/></svg></div>
<div class="b" id="addr" title="Address / change link (Ctrl+L) — or click the current tab"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="9"/><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18"/></svg></div>
<div class="tabs" id="tabs"></div>
<form class="ab" id="ab"><span class="lk" id="ablk"><svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="11" width="14" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg></span><input id="abin" spellcheck="false" autocomplete="off" placeholder="Type a link or search"><span class="kb">Enter</span><label class="ib" title="Also use as the new-tab (＋) page"><input type="checkbox" id="abnt"><svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 11l9-8 9 8"/><path d="M5 10v10h14V10"/></svg></label><button type="submit" class="ib go" title="Go (Enter)"><svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14M13 6l6 6-6 6"/></svg></button><button type="button" class="ib" id="abx" title="Cancel (Esc)"><svg viewBox="0 0 24 24" width="15" height="15" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 6l12 12M18 6L6 18"/></svg></button></form>
<div class="sep"></div>
<div class="zm"><div class="b s" id="zout" title="Zoom out (Ctrl+-)"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/></svg></div><div class="zv" id="zval" title="Reset zoom (Ctrl+0)">100%</div><div class="b s" id="zin" title="Zoom in (Ctrl+=)"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14M5 12h14"/></svg></div></div>
<div class="sep"></div><div id="exts" style="display:flex;gap:2px"></div>
<div class="b" id="pin" title="Pin on top (Ctrl+Shift+P)"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 17v5M9 3h6l-1 6 3 3v2H7v-2l3-3z"/></svg></div>
<div class="b" id="fs" title="Fullscreen (F11)"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M8 3H3v5M16 3h5v5M8 21H3v-5M16 21h5v-5"/></svg></div>
<div class="b" id="copy" title="Copy page link"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15V5a2 2 0 0 1 2-2h10"/></svg></div>
<div class="b" id="open" title="Open page in your browser"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14 3h7v7M21 3l-9 9M19 14v5a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h5"/></svg></div>
<div class="b" id="lockb" title="Lock with PIN (Ctrl+Shift+L)"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg></div>
<div class="b" id="menu" title="Menu"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="5" r="1.4" fill="currentColor"/><circle cx="12" cy="12" r="1.4" fill="currentColor"/><circle cx="12" cy="19" r="1.4" fill="currentColor"/></svg></div></div>
<script>
const send = m => window.ipc.postMessage(m), $ = id => document.getElementById(id);
const esc = s => (s||'').replace(/[&<>"]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
const host = u => { try { return new URL(u).hostname; } catch { return ''; } };
let newTab = '', cur = '', appIcon = '', hoverMode = false;
function setZoom(z) { $('zval').textContent = Math.round(z * 100) + '%'; }
const accColor = n => ['#e5534b','#3b82f6','#16a34a','#a855f7','#d97706','#0891b2','#db2777'][(n - 1) % 7];
function copied() { const c = $('copy'); c.classList.add('done'); c.title = 'Copied!'; setTimeout(() => { c.classList.remove('done'); c.title = 'Copy page link'; }, 1400); }
// Many tabs: the tab strip scrolls sideways with the mouse wheel; the active tab stays in view.
$('tabs').addEventListener('wheel', e => { if (Math.abs(e.deltaY) > Math.abs(e.deltaX)) { $('tabs').scrollLeft += e.deltaY; e.preventDefault(); } }, { passive: false });
new MutationObserver(() => { const t = document.querySelector('.tab.on'); if (t) t.scrollIntoView({ block: 'nearest', inline: 'nearest' }); }).observe($('tabs'), { childList: true });
function setHover(h) { hoverMode = h; document.body.classList.toggle('hover', h); document.documentElement.classList.toggle('hover', h); }
// Floating toolbar intro / outro animation (the window hides the view after the outro).
function intro() { if (document.body.classList.contains('in')) return; void document.body.offsetWidth; const go = () => document.body.classList.add('in'); requestAnimationFrame(go); setTimeout(go, 50); }
function outro() { document.body.classList.remove('in'); }
const editing = () => document.querySelector('.bar').classList.contains('editing');
document.documentElement.addEventListener('mouseleave', () => { if (hoverMode && !editing()) send('unhover'); });
document.documentElement.addEventListener('mouseenter', () => { if (hoverMode) send('hover'); });
function setAppIcon(u) { appIcon = u || ''; }
// Address-bar text → URL. Only treat it as a URL if it has a scheme, or a host with a real
// TLD (letters, 2+), or is localhost / an IPv4 address (optional port). Otherwise search.
function toUrl(u) {
  if (/^[a-z][a-z0-9+.-]*:\/\//i.test(u) || /^(about|data|javascript|mailto|file|edge|chrome):/i.test(u)) return u;
  if (!/\s/.test(u)) {
    const m = u.match(/^([^\/?#:@]+)(:\d{1,5})?([\/?#].*)?$/);
    if (m) {
      const h = m[1].toLowerCase();
      if (h === 'localhost' || /^\d{1,3}(\.\d{1,3}){3}$/.test(h)) return 'http://' + u;
      if (/^([a-z0-9-]+\.)+[a-z]{2,}$/i.test(h) || /^([a-z0-9-]+\.)+xn--[a-z0-9-]+$/i.test(h)) return 'https://' + u;
    }
  }
  return 'https://www.google.com/search?q=' + encodeURIComponent(u);
}
function setNewTab(u) { newTab = u; $('tabs').querySelector('#add') && ($('add').title = 'New tab: ' + u + ' (right-click to change)'); }
let editMode = 'url';
function edit(mode) {
  editMode = mode;
  $('abin').value = mode === 'newtab' ? newTab : cur;
  $('abnt').checked = mode === 'newtab';
  document.querySelector('.bar').classList.add('editing');
  $('ablk').classList.toggle('sec', /^https:/i.test($('abin').value));
  $('abin').focus(); $('abin').select();
}
// Click anywhere outside the address field (or into the page) → cancel editing.
document.addEventListener('mousedown', e => { if (editing() && !e.target.closest('#ab')) stopEdit(); }, true);
window.addEventListener('blur', () => { if (editing()) { stopEdit(); if (hoverMode) send('unhover'); } });
function stopEdit() { const was = document.querySelector('.bar').classList.contains('editing'); document.querySelector('.bar').classList.remove('editing'); if (was) send('focustab'); }
// Same shortcut table as the page (setKeys), for when the toolbar has keyboard focus.
let KEYS = {};
function setKeys(k) { KEYS = k || {}; }
const comboOf = (e) => {
  let k = e.key; if (!k || ['Control', 'Shift', 'Alt', 'Meta'].includes(k)) return '';
  let shift = e.shiftKey;
  if (k === '+') { k = '='; shift = false; }
  if (k.length === 1) k = k.toUpperCase(); else if (k.startsWith('Arrow')) k = k.slice(5); else if (k === ' ') k = 'Space';
  return (e.ctrlKey || e.metaKey ? 'Ctrl+' : '') + (e.altKey ? 'Alt+' : '') + (shift ? 'Shift+' : '') + k;
};
document.addEventListener('keydown', e => {
  const a = KEYS[comboOf(e)];
  const inField = e.target.closest && e.target.closest('#ab');
  if (!a || (inField && !['newtab', 'closetab', 'address', 'reopentab'].includes(a))) return;
  e.preventDefault();
  if (a === 'address') edit('url');
  else if (a === 'copyurl') send('copyurl');
  else if (a === 'newtab') send('newtab:');
  else if (/^tab\d$/.test(a)) send('tabn:' + a.slice(3));
  else send(a);
}, true);
$('ab').onsubmit = e => {
  e.preventDefault();
  let u = $('abin').value.trim(); if (!u) return stopEdit();
  u = toUrl(u);
  if ($('abnt').checked) send('setnewtab:' + u);
  // Right-click ＋ only changes the new tab page; it never navigates the current tab.
  if (editMode !== 'newtab') send('go:' + u);
  stopEdit();
};
$('abx').onclick = stopEdit;
$('abin').addEventListener('keydown', e => { if (e.key === 'Escape') stopEdit(); });
function render(s) {
  const act = s.tabs.find(t => t.active); cur = act ? act.url : '';
  if (s.tabs_enabled) {
    $('tabs').innerHTML = s.tabs.map(t => `<div class="tab ${t.active?'on':''}" data-id="${t.id}" title="${esc(t.title)}\n${esc(t.url)}">
      <img src="${esc(t.icon||appIcon)}" onerror="if(appIcon&&this.src!==appIcon)this.src=appIcon;else this.style.visibility='hidden'">${t.account?`<b class="acc" style="background:${accColor(t.account)}" title="Account ${t.account}">${t.account}</b>`:''}<span>${esc(t.title||host(t.url)||'New tab')}</span>
      ${s.tabs.length>1?`<div class="x" data-close="${t.id}">×</div>`:''}</div>`).join('') +
      `<div class="b" id="add" title="New tab: ${esc(newTab)} (right-click to change)"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 5v14M5 12h14"/></svg></div>` + (s.multi ? `<div class="b" id="addacc" title="New tab with another account (Ctrl+Shift+N)"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="9" cy="8" r="4"/><path d="M2 21a7 7 0 0 1 14 0M19 8v6M16 11h6"/></svg></div>` : '');
  } else {
    const t = s.tabs.find(t => t.active) || {};
    $('tabs').innerHTML = `<div class="title">${esc(t.title)}</div>`;
  }
  $('exts').innerHTML = s.exts.filter(e => !(s.hidden || []).includes(e.id)).map(e => `<div class="b ${e.enabled?'':'off'}" data-ext="${e.id}" title="${esc(e.name)}${e.enabled?'':' (disabled)'} — right-click for options">
      ${e.icon?`<img src="${e.icon}">`:'🧩'}</div>`).join('') +
    `<div class="b" id="extsmenu" title="Extensions — show/hide on the toolbar, options, Web Store"><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 3a2 2 0 0 1 4 0v2h4a1 1 0 0 1 1 1v4h-2a2 2 0 0 0 0 4h2v4a1 1 0 0 1-1 1h-4v-2a2 2 0 0 0-4 0v2H6a1 1 0 0 1-1-1v-4h2a2 2 0 0 0 0-4H5V6a1 1 0 0 1 1-1h4z"/></svg></div>`;
  $('pin').className = 'b' + (s.pinned ? ' on' : '');
  $('pin').title = (s.pinned ? 'Unpin' : 'Pin on top') + ' (Ctrl+Shift+P)';
}
document.addEventListener('mousedown', e => {
  const c = e.target.closest('[data-close]'); if (c) { send('close:' + c.dataset.close); return; }
  const t = e.target.closest('[data-id]');
  if (t) {
    if (e.button === 1) send('close:' + t.dataset.id);
    else if (e.button === 0 && t.classList.contains('on')) { e.preventDefault(); edit('url'); }
    else send('tab:' + t.dataset.id);
    return;
  }
  const x = e.target.closest('[data-ext]'); if (x) { if (e.button === 0) send('ext:' + x.dataset.ext); return; }
  if (e.target.closest('#extsmenu')) { if (e.button === 0) send('extsmenu'); return; }
  if (e.target.closest('#ab')) return;
  if (e.target.closest('#addr')) { e.preventDefault(); edit('url'); return; }
  if (e.target.closest('#add')) { if (e.button === 0) send('newtab:'); return; }
  if (e.target.closest('#addacc')) { if (e.button === 0) send('newaccount'); return; }
  else if (e.target.closest('#pin')) send('pin');
  else if (e.target.closest('#zin')) send('zoom_in');
  else if (e.target.closest('#zout')) send('zoom_out');
  else if (e.target.closest('#zval')) send('zoom_reset');
  else if (e.target.closest('#fs')) send('fullscreen');
  else if (e.target.closest('#copy')) send('copyurl');
  else if (e.target.closest('#lockb')) send('lock');
  else if (e.target.closest('#open')) { if (/^https?:/.test(cur)) send('external:' + cur); }
  else if (e.target.closest('#back')) send('back');
  else if (e.target.closest('#fwd')) send('forward');
  else if (e.target.closest('#reload')) send('reload');
  else if (e.target.closest('#menu')) {
    // where the ⋮ button is, as a fraction of the toolbar (independent of zoom / scale)
    const r = $('menu').getBoundingClientRect(), W = window.innerWidth, H = window.innerHeight;
    send('menu:' + JSON.stringify([r.right / W, r.bottom / H]));
  }
});
document.addEventListener('dblclick', e => { if (!e.target.closest('.tab,.b,#ab')) send('newtab:'); });
window.addEventListener('message', () => {});
document.addEventListener('contextmenu', e => {
  if (e.target.closest('#ab')) return;
  e.preventDefault();
  if (e.target.closest('#add')) { edit('newtab'); return; }
  const x = e.target.closest('[data-ext]'); if (x) send('extmenu:' + x.dataset.ext);
});
send('ready');
</script></body></html>"##;

type Internal = std::sync::Arc<std::sync::RwLock<Vec<String>>>;

/// Keep this URL's site inside the app: the user opened it on purpose (typed it, new tab page,
/// restored tab, "Open link in new tab"), so `external_links` must not bounce it to the browser.
fn allow_host(internal: &Internal, url: &str) {
    if let Some(h) = host_of(url) {
        if let Ok(mut v) = internal.write() {
            let d = base_domain(&h);
            for a in std::iter::once(d.as_str()).chain(site_aliases(&d).iter().copied()) {
                if !v.iter().any(|x| x == a) {
                    v.push(a.to_string());
                }
            }
        }
    }
}

/// Other domains that belong to the same site (short links, media / image hosts).
fn site_aliases(domain: &str) -> &'static [&'static str] {
    match domain {
        "youtube.com" | "youtu.be" => &[
            "youtube.com",
            "youtu.be",
            "youtube-nocookie.com",
            "ytimg.com",
            "googlevideo.com",
        ],
        "telegram.org" | "t.me" => &["telegram.org", "t.me", "telegram.me"],
        "twitter.com" | "x.com" => &["twitter.com", "x.com", "t.co", "twimg.com"],
        "whatsapp.com" | "whatsapp.net" => &["whatsapp.com", "whatsapp.net", "wa.me"],
        "facebook.com" | "fb.com" => &["facebook.com", "fb.com", "fbcdn.net", "messenger.com"],
        "instagram.com" => &["instagram.com", "cdninstagram.com"],
        "discord.com" => &["discord.com", "discord.gg", "discordapp.com"],
        _ => &[],
    }
}

struct Ctx<'a> {
    cfg: &'a AppConfig,
    proxy: &'a EventLoopProxy<UserEvent>,
    internal: &'a Internal,
}

/// Shared WebView2 settings — every webview in one profile must use identical options.
fn base_builder<'a>(web: &'a mut WebContext, c: &Ctx) -> WebViewBuilder<'a> {
    let mut b = WebViewBuilder::new_with_web_context(web)
        .with_devtools(c.cfg.devtools)
        .with_autoplay(true);
    if let Some(ua) = &c.cfg.user_agent {
        b = b.with_user_agent(ua);
    }
    #[cfg(windows)]
    {
        use wry::WebViewBuilderExtWindows;
        let mut args = String::from(
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --enable-features=OverlayScrollbar",
        );
        // Testing hook: RUSTPAKE_DEBUG_PORT=9222 exposes the WebViews over CDP.
        if let Some(port) = std::env::var("RUSTPAKE_DEBUG_PORT")
            .ok()
            .and_then(|p| p.parse::<u16>().ok())
        {
            args.push_str(&format!(" --remote-debugging-port={port}"));
        }
        b = b
            .with_browser_extensions_enabled(true)
            .with_default_context_menus(!c.cfg.disable_context_menu)
            // Ctrl+F find, Ctrl+P print etc. (our own shortcut table runs first in the page)
            .with_browser_accelerator_keys(true)
            .with_additional_browser_args(&args);
    }
    b
}

// Linux: every WebKitGTK view gets its own web process (~45-70 MB each). The app's own small
// views (toolbar, lock, settings, extension pages) share one process instead.
#[cfg(target_os = "linux")]
thread_local! {
    static UI_PROC: std::cell::RefCell<Option<webkit2gtk::WebView>> = const { std::cell::RefCell::new(None) };
}

/// Builder for an app-UI view: shares the UI web process (Linux).
fn ui_builder(b: WebViewBuilder) -> WebViewBuilder {
    #[cfg(target_os = "linux")]
    if let Some(v) = UI_PROC.with(|p| p.borrow().clone()) {
        use wry::WebViewBuilderExtUnix;
        return b.with_related_view(v);
    }
    b
}

/// Build an app-UI view (see `ui_builder`); the first one becomes the shared process.
fn build_ui(b: WebViewBuilder, window: &Window, top: bool) -> wry::Result<WebView> {
    let v = build_child_layer(ui_builder(b), window, top)?;
    #[cfg(target_os = "linux")]
    UI_PROC.with(|p| {
        use wry::WebViewExtUnix;
        let mut p = p.borrow_mut();
        if p.is_none() {
            *p = Some(v.webview());
        }
    });
    Ok(v)
}

fn build_child(b: WebViewBuilder, window: &Window) -> wry::Result<WebView> {
    build_child_layer(b, window, false)
}

/// `top` = toolbar / lock / settings: always drawn above the tabs, even tabs opened later.
fn build_child_layer(b: WebViewBuilder, window: &Window, top: bool) -> wry::Result<WebView> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = top;
        b.build_as_child(window)
    }
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        use tao::platform::unix::WindowExtUnix;
        use wry::{WebViewBuilderExtUnix, WebViewExtUnix};
        // Views are positioned with set_bounds, which wry only honours inside a gtk::Fixed.
        // Two layers in a gtk::Overlay: tabs below; toolbar + overlays above. GtkFixed paints
        // children in the order they were added, so one layer would put new tabs over the bar.
        // The top layer passes input through where it has no view.
        let vbox = window.default_vbox().unwrap();
        let existing = vbox
            .children()
            .into_iter()
            .find_map(|w| w.downcast::<gtk::Layout>().ok())
            .and_then(|l| l.children().into_iter().next())
            .and_then(|o| o.downcast::<gtk::Overlay>().ok());
        let overlay = existing.unwrap_or_else(|| {
            // GtkLayout: the window can shrink below the views' current size (a bare GtkFixed
            // would force its children's size on it). Not a GtkScrolledWindow — that one
            // handles (kinetic) scroll events itself, so pages stopped scrolling.
            let lay = gtk::Layout::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
            let o = gtk::Overlay::new();
            o.add(&gtk::Fixed::new());
            let upper = gtk::Fixed::new();
            o.add_overlay(&upper);
            o.set_overlay_pass_through(&upper, true);
            lay.put(&o, 0, 0);
            // The overlay always fills the layout (GtkLayout gives children only their request).
            let o2 = o.clone();
            lay.connect_size_allocate(move |l, a| {
                let (w, h) = (a.width(), a.height());
                if o2.size_request() != (w, h) {
                    // A resize queued inside size-allocate is dropped: do it right after.
                    let (o3, l3) = (o2.clone(), l.clone());
                    gtk::glib::idle_add_local_once(move || {
                        o3.set_size_request(w, h);
                        l3.set_size(w.max(1) as u32, h.max(1) as u32);
                    });
                }
            });
            let sw = lay;
            vbox.pack_start(&sw, true, true, 0);
            let id = window.id();
            let last = std::cell::Cell::new((0, 0));
            vbox.connect_size_allocate(move |_, a| {
                if last.replace((a.width(), a.height())) != (a.width(), a.height()) {
                    if let Some(p) = RELAYOUT.lock().ok().and_then(|g| g.clone()) {
                        let _ = p.send_event(UserEvent::Relayout(id));
                    }
                }
            });
            sw.show_all();
            o
        });
        let base = overlay.child();
        let fixed = overlay
            .children()
            .into_iter()
            .filter_map(|w| w.downcast::<gtk::Fixed>().ok())
            .find(|f| (f.upcast_ref::<gtk::Widget>() != base.as_ref().unwrap()) == top)
            .expect("rustpake layer");
        let v = b.build_gtk(&fixed)?;
        if std::path::Path::new("/proc/driver/nvidia").exists()
            && std::env::var_os("RUSTPAKE_GPU").is_none()
        {
            use webkit2gtk::{HardwareAccelerationPolicy, SettingsExt, WebViewExt};
            if let Some(settings) = WebViewExt::settings(&v.webview()) {
                settings.set_hardware_acceleration_policy(HardwareAccelerationPolicy::Never);
            }
        }
        // tao's window.set_visible(true) calls show_all(), which would reveal hidden views
        // (settings / lock overlays, inactive tabs). Only explicit set_visible shows them.
        v.webview().set_no_show_all(true);
        Ok(v)
    }
}

fn make_tab(
    web: &mut WebContext,
    window: &Window,
    c: &Ctx,
    id: u32,
    account: u32,
    url: &str,
    bounds: Rect,
) -> wry::Result<WebView> {
    let mut init = format!("window.__rpKeys={};", keys_json(&c.cfg.shortcuts));
    init.push_str(PAGE_JS);
    if let Some(css) = &c.cfg.inject_css {
        init.push_str(&format!(
            "document.addEventListener('DOMContentLoaded',()=>{{const s=document.createElement('style');s.textContent={};document.head.appendChild(s);}});",
            serde_json::to_string(css).unwrap_or_default()
        ));
    }
    // Custom JS is a separate script: a syntax error in it must not kill the app's shortcuts.
    let user_js = c
        .cfg
        .inject_js
        .as_ref()
        .map(|js| format!("document.addEventListener('DOMContentLoaded',()=>{{\n{js}\n}});"));
    let (p1, p2, p3) = (c.proxy.clone(), c.proxy.clone(), c.proxy.clone());
    let (int1, int2) = (c.internal.clone(), c.internal.clone());
    let (ext_links, tabs) = (c.cfg.external_links, c.cfg.tabs);
    // Linux: WebKitGTK has no profile names — each extra account gets its own WebContext
    // (own data folder data/profile/accountN), created once and kept for the app's lifetime.
    #[cfg(target_os = "linux")]
    let web: &mut WebContext = if account > 0 {
        thread_local! {
            static ACCOUNTS: std::cell::RefCell<HashMap<u32, *mut WebContext>> = Default::default();
        }
        let dir = c
            .cfg
            .data_dir()
            .join("profile")
            .join(format!("account{account}"));
        let ptr = ACCOUNTS.with(|m| {
            *m.borrow_mut()
                .entry(account)
                .or_insert_with(|| Box::into_raw(Box::new(WebContext::new(Some(dir)))))
        });
        // SAFETY: leaked on purpose (lives as long as the app); only used on the UI thread,
        // and never borrowed twice at once (make_tab builds one webview at a time).
        unsafe { &mut *ptr }
    } else {
        web
    };
    #[cfg(target_os = "linux")]
    let profile = web.data_directory().unwrap_or(Path::new(".")).to_path_buf();
    #[allow(unused_mut)]
    let mut b = base_builder(web, c)
        .with_bounds(bounds)
        .with_initialization_script(init);
    #[cfg(target_os = "linux")]
    {
        b = b.with_initialization_script_for_main_only(include_str!("webkit_scroll.js"), false);
    }
    #[cfg(not(target_os = "linux"))]
    {
        b = b.with_url(url);
    }
    #[cfg(windows)]
    if account > 0 {
        use wry::WebViewBuilderExtWindows;
        b = b.with_profile_name(format!("account{account}"));
    }
    let b = b.with_initialization_script(include_str!("viola_notifications.js"));
    let b = match user_js {
        Some(js) => b.with_initialization_script(js),
        None => b,
    };
    let b = b
        .with_ipc_handler(move |req| {
            let _ = p1.send_event(UserEvent::Ipc {
                tab: Some(id),
                msg: req.body().clone(),
            });
        })
        .with_new_window_req_handler(move |url, features| {
            // Real popup (keeps window.opener) for sign-in flows and sized window.open() calls.
            let auth = AUTH_HOSTS
                .iter()
                .any(|h| host_matches(&url, &[h.to_string()]));
            if !is_http(&url) || auth || features.size.is_some() {
                return NewWindowResponse::Allow;
            }
            // Popups / target=_blank stay inside the app (new tab), even for other sites —
            // only plain link clicks to other sites go to the browser (`external_links`).
            let _ = (ext_links, &int2);
            if tabs {
                let _ = p2.send_event(UserEvent::NewTab(url, Some(account)));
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
            // WebKitGTK 4.1's webkit_download_set_destination takes a URI, but wry passes the
            // plain path — the download then fails silently. Hand wry a file:// URI instead.
            #[cfg(target_os = "linux")]
            if let Ok(uri) = gtk::glib::filename_to_uri(&*path, None) {
                *path = PathBuf::from(uri.as_str());
            }
            true
        })
        .with_download_completed_handler(move |_url, path, ok| {
            let name = path
                .as_ref()
                .map(|p| {
                    let s = p.display().to_string();
                    #[cfg(target_os = "linux")]
                    let s = gtk::glib::filename_from_uri(&s)
                        .map(|(f, _)| f.display().to_string())
                        .unwrap_or(s);
                    s
                })
                .unwrap_or_default();
            let _ = p3.send_event(UserEvent::Downloaded(ok, name));
        });
    // Plain link clicks to other sites → default browser (`external_links`).
    // Windows: NavigationStarting is top-level only.
    #[cfg(not(target_os = "linux"))]
    let b = b.with_navigation_handler(move |url| {
        if ext_links
            && is_http(&url)
            && !host_matches(&url, &int1.read().unwrap_or_else(|e| e.into_inner()))
        {
            open_external(&url);
            return false;
        }
        true
    });
    let view = build_child(b, window)?;
    #[cfg(windows)]
    {
        let proxy = c.proxy.clone();
        if let Err(e) = crate::permissions::attach(&view, move || {
            let _ = proxy.send_event(UserEvent::PermissionPrompt);
        }) {
            applog(&format!("permission handler: {e}"));
        }
    }
    #[cfg(target_os = "linux")]
    crate::permissions::attach(&view, profile);
    // Linux: wry's navigation handler also fires for every iframe (ads, Google sign-in helper
    // frames), which sent those to the browser and broke YouTube sign-in. Only real link clicks
    // in the page count; redirects and iframes stay inside.
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::Cast;
        use webkit2gtk::{
            NavigationPolicyDecisionExt, NavigationType, PolicyDecisionExt, PolicyDecisionType,
            URIRequestExt, WebViewExt,
        };
        use wry::WebViewExtUnix;
        // Install permission handlers and extension scripts before navigating the first page.
        crate::extlinux::attach_tab(&view.webview());
        view.webview().load_uri(url);
        // A crashed web process leaves the last frame on screen (looks frozen): log it and
        // reload the page (at most a few times in a row).
        {
            let tries = std::rc::Rc::new(std::cell::Cell::new(0u32));
            view.webview()
                .connect_web_process_terminated(move |wv, reason| {
                    // Ended on purpose (sleeping tab): it reloads when opened again.
                    if reason == webkit2gtk::WebProcessTerminationReason::TerminatedByApi {
                        return;
                    }
                    applog(&format!(
                        "web process terminated: {reason:?} ({})",
                        wv.uri().unwrap_or_default()
                    ));
                    if tries.get() < 3 {
                        tries.set(tries.get() + 1);
                        wv.reload();
                    }
                });
        }
        view.webview().connect_decide_policy(move |_, d, t| {
            if !ext_links || t != PolicyDecisionType::NavigationAction {
                return false;
            }
            let Some(nd) = d.downcast_ref::<webkit2gtk::NavigationPolicyDecision>() else {
                return false;
            };
            let Some(a) = nd.navigation_action() else {
                return false;
            };
            if a.navigation_type() != NavigationType::LinkClicked {
                return false;
            }
            let Some(url) = a.request().and_then(|r| r.uri()).map(|u| u.to_string()) else {
                return false;
            };
            if is_http(&url) && !host_matches(&url, &int1.read().unwrap_or_else(|e| e.into_inner()))
            {
                open_external(&url);
                d.ignore();
                return true;
            }
            false
        });
    }
    Ok(view)
}

/// Linux: (re)start the background pages so exactly the enabled extensions have one.
#[cfg(target_os = "linux")]
fn start_backgrounds(
    web: &mut WebContext,
    window: &Window,
    c: &Ctx,
    mut old: Vec<(String, WebView)>,
) -> Vec<(String, WebView)> {
    use wry::WebViewExtUnix;
    let want = crate::extlinux::enabled();
    old.retain(|(id, _)| want.contains(id));
    for id in want {
        if old.iter().any(|(x, _)| *x == id) {
            continue;
        }
        let Some(url) = crate::extlinux::background_url(&id) else {
            continue;
        };
        let b = base_builder(web, c).with_bounds(rect(0.0, 0.0, 1.0, 1.0));
        match build_ui(b, window, false) {
            Ok(v) => {
                let _ = v.set_visible(false);
                crate::extlinux::attach_page(&v.webview(), &id, true);
                let _ = v.load_url(&url);
                old.push((id, v));
            }
            Err(e) => applog(&format!("extension background {id}: {e}")),
        }
    }
    old
}

/// Linux: content scripts are fixed per view → re-create the tabs' scripts by reloading
/// them after an extension was enabled / disabled / removed.
#[cfg(target_os = "linux")]
fn reload_ext_tabs(tabs: &[Tab]) {
    use webkit2gtk::WebViewExt;
    use wry::WebViewExtUnix;
    for t in tabs {
        let wv = t.view.webview();
        crate::extlinux::attach_tab(&wv);
        wv.reload();
    }
}

fn make_bar(web: &mut WebContext, window: &Window, c: &Ctx, bounds: Rect) -> wry::Result<WebView> {
    let p = c.proxy.clone();
    let b = base_builder(web, c)
        .with_html(BAR_HTML.replace("/*ZOOM*/", &format!("body{{zoom:{:.3}}}", ui_scale())))
        .with_bounds(bounds)
        // Floating pill: transparent around its rounded corners / shadow, and for the fade.
        .with_transparent(hover_mode())
        .with_ipc_handler(move |req| {
            let _ = p.send_event(UserEvent::Ipc {
                tab: None,
                msg: req.body().clone(),
            });
        });
    build_ui(b, window, true)
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(w.max(1.0), h.max(1.0)).into(),
    }
}

fn win_size(w: &Window) -> (f64, f64) {
    // Linux/Wayland: tao's inner_size includes the client-side decorations (title bar + shadow
    // margins), so views sized from it overflow and get clipped. Use what GTK gives the content.
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        use tao::platform::unix::WindowExtUnix;
        if let Some(vb) = w.default_vbox() {
            let a = vb.allocation();
            if a.width() > 1 && a.height() > 1 {
                return (a.width() as f64, a.height() as f64);
            }
        }
    }
    let s: LogicalSize<f64> = w.inner_size().to_logical(w.scale_factor());
    (s.width, s.height)
}

/// Extension ids not shown on the toolbar (`hidden_extensions`).
static HIDDEN_EXTS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
/// Linux: GTK settles the content size after tao's Resized event, so a size-allocate hook asks
/// the event loop to lay the views out again (see build_child_layer).
#[cfg(target_os = "linux")]
static RELAYOUT: std::sync::Mutex<Option<EventLoopProxy<UserEvent>>> = std::sync::Mutex::new(None);

/// Linux extension shim: wake the event loop for `extlinux::take_requests`.
#[cfg(target_os = "linux")]
pub fn ext_request() {
    if let Some(p) = RELAYOUT.lock().ok().and_then(|g| g.clone()) {
        let _ = p.send_event(UserEvent::ExtRequest);
    }
}

pub fn run(cfg: AppConfig) -> Result<(), Box<dyn std::error::Error>> {
    let background = cfg.background_notifications();
    let use_tray = cfg.tray || background;
    let background_launch = background && std::env::args().any(|a| a == "--background");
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
    let ext_dir = cfg.ext_dir();
    let ext_errors = ext::sync(&cfg.extensions, &ext_dir, !cfg.shared_extensions);
    let log = data_dir.join("extensions.log");
    if ext_errors.is_empty() {
        let _ = std::fs::remove_file(&log);
    } else {
        let _ = std::fs::write(&log, ext_errors.join("\n"));
    }
    let mut exts: Vec<ExtInfo> =
        ext::list(&ext_dir, &cfg.disabled_extensions, Some(&cfg.extensions));
    #[cfg(target_os = "linux")]
    {
        crate::extlinux::set_storage_dir(data_dir.join("ext_storage"));
        crate::extlinux::set_exts(&ext_dir, &exts);
    }

    let state_file: PathBuf = data_dir.join("window.json");
    let session_file: PathBuf = data_dir.join("session.json");
    let mut state: WindowState = std::fs::read(&state_file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let cfg_zoom = if cfg.zoom > 0.0 { cfg.zoom } else { 1.0 };
    // Older window.json files have no cfg_zoom: the settings zoom was the 1.0 default then.
    let prev_cfg_zoom = if state.cfg_zoom > 0.0 {
        state.cfg_zoom
    } else {
        1.0
    };
    if state.zoom <= 0.0 || (prev_cfg_zoom - cfg_zoom).abs() > 1e-6 {
        state.zoom = cfg_zoom;
    }
    if (state.cfg_zoom - cfg_zoom).abs() > 1e-6 {
        state.cfg_zoom = cfg_zoom;
        if let Ok(b) = serde_json::to_vec(&state) {
            let _ = std::fs::write(&state_file, b);
        }
    }

    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    #[cfg(target_os = "linux")]
    if let Ok(mut g) = RELAYOUT.lock() {
        *g = Some(proxy.clone());
    }

    // `--settings` (rustpake manager → ⚙): open the in-app Settings screen once the app is up.
    let want_settings = std::env::args().any(|a| a == "--settings");
    let mut settings_pending = want_settings;
    // rustpake manager → extension "Options": open that extension's options page once ready.
    let mut ext_opts_pending: Option<String> = {
        let a: Vec<String> = std::env::args().collect();
        a.iter()
            .position(|x| x == "--ext-options")
            .and_then(|i| a.get(i + 1).cloned())
    };
    // ---- single instance ----------------------------------------------------------------------
    if cfg.single_instance || background {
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
                        let mut buf = [0u8; 64];
                        if let Ok(n) = s.read(&mut buf) {
                            if let Some(id) = buf[..n].strip_prefix(b"extopts:") {
                                let id = String::from_utf8_lossy(id).to_string();
                                let _ = p.send_event(UserEvent::Show);
                                let _ = p.send_event(UserEvent::Ipc {
                                    tab: None,
                                    msg: format!("m_options:{id}"),
                                });
                            } else if buf.starts_with(b"show") {
                                let _ = p.send_event(UserEvent::Show);
                            } else if buf.starts_with(b"settings") {
                                // rustpake manager → ⚙ Settings: show the in-app Settings screen.
                                let _ = p.send_event(UserEvent::Show);
                                let _ = p.send_event(UserEvent::Ipc {
                                    tab: None,
                                    msg: "settings".into(),
                                });
                            } else if buf.starts_with(b"quit") {
                                // rustpake manager asks us to exit (before update / delete).
                                let _ = p.send_event(UserEvent::Ipc {
                                    tab: None,
                                    msg: "quit".into(),
                                });
                            }
                        }
                    }
                });
            }
            Err(_) => {
                if let Ok(mut s) = TcpStream::connect(("127.0.0.1", port)) {
                    if background_launch {
                        return Ok(());
                    }
                    let msg = match &ext_opts_pending {
                        Some(id) => format!("extopts:{id}").into_bytes(),
                        None if want_settings => b"settings".to_vec(),
                        None => b"show".to_vec(),
                    };
                    let _ = s.write_all(&msg);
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
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        use tao::platform::unix::WindowExtUnix;
        // GTK may omit _NET_WM_ICON on windows created while hidden. Explicitly set
        // the launcher PNG before mapping, including apps launched in background mode.
        set_linux_window_icon(&window);
        // Match the existing installed .desktop file, even for names with spaces.
        use gtk::glib::translate::ToGlibPtr;
        let wmclass =
            std::ffi::CString::new(format!("rustpake-{}", crate::pack::safe_name(&cfg.name)))
                .unwrap();
        unsafe {
            gtk::ffi::gtk_window_set_wmclass(
                window
                    .gtk_window()
                    .upcast_ref::<gtk::Window>()
                    .to_glib_none()
                    .0,
                wmclass.as_ptr(),
                wmclass.as_ptr(),
            );
        }
        // Refresh only an existing launcher, preserving the user's shortcut choice.
        if let Some(apps) = dirs::data_dir() {
            let launcher = apps.join("applications").join(format!(
                "rustpake-{}.desktop",
                crate::pack::safe_name(&cfg.name)
            ));
            if let Ok(entry) = std::fs::read_to_string(&launcher) {
                let updated = entry
                    .lines()
                    .map(|line| {
                        if line.starts_with("StartupWMClass=") {
                            format!(
                                "StartupWMClass=rustpake-{}",
                                crate::pack::safe_name(&cfg.name)
                            )
                        } else {
                            line.to_string()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(&char::from(10).to_string())
                    + &char::from(10).to_string();
                if updated != entry {
                    let _ = std::fs::write(&launcher, updated);
                }
            }
        }
    }
    // Centre every launch (`center`), or when the saved position is off-screen (monitor unplugged,
    // resolution changed). Uses the size we asked for: before the window is shown GTK/X11 report a
    // bogus outer size, and resizing to it made the window come back smaller / wider every launch.
    if !state.maximized {
        let has_state = state.width >= 200 && state.height >= 150;
        // Point that picks the monitor: the saved window, else the mouse (where the user launched it).
        let (cx, cy) = if has_state {
            (state.x + 60, state.y + 20)
        } else {
            window
                .cursor_position()
                .map(|p| (p.x as i32, p.y as i32))
                .unwrap_or((state.x + 60, state.y + 20))
        };
        let on_screen = has_state
            && window.available_monitors().any(|m| {
                let (p, s) = (m.position(), m.size());
                cx >= p.x && cy >= p.y && cx < p.x + s.width as i32 && cy < p.y + s.height as i32
            });
        if cfg.center || (has_state && !on_screen) {
            let m = window
                .available_monitors()
                .find(|m| {
                    let (p, s) = (m.position(), m.size());
                    cx >= p.x
                        && cy >= p.y
                        && cx < p.x + s.width as i32
                        && cy < p.y + s.height as i32
                })
                .or_else(|| window.current_monitor())
                .or_else(|| window.primary_monitor());
            if let Some(m) = m {
                let (p, s) = (m.position(), m.size());
                let want: PhysicalSize<u32> = if has_state {
                    PhysicalSize::new(state.width, state.height)
                } else {
                    LogicalSize::new(cfg.width, cfg.height).to_physical(m.scale_factor())
                };
                // keep it fully on this monitor (title bar / panels need some room)
                let w = want.width.min(s.width * 95 / 100).max(300);
                let h = want.height.min(s.height * 90 / 100).max(200);
                if (w, h) != (want.width, want.height) {
                    window.set_inner_size(PhysicalSize::new(w, h));
                }
                window.set_outer_position(PhysicalPosition::new(
                    p.x + (s.width as i32 - w as i32) / 2,
                    p.y + (s.height as i32 - h as i32) / 2,
                ));
            }
        }
    }
    let ts = if cfg.toolbar_scale.is_finite() && cfg.toolbar_scale > 0.0 {
        cfg.toolbar_scale.clamp(0.75, 2.0)
    } else {
        1.0
    };
    let _ = UI_SCALE.set(ts);
    let _ = HOVER.set(cfg.toolbar && cfg.toolbar_style.trim().eq_ignore_ascii_case("hover"));
    let mut fullscreen = cfg.fullscreen;
    if fullscreen {
        window.set_fullscreen(Some(Fullscreen::Borderless(None)));
    }

    // ---- webviews -----------------------------------------------------------------------------
    let mut web = WebContext::new(Some(data_dir.join("profile")));
    let mut internal: Vec<String> = cfg.allow_hosts.clone();
    for u in std::iter::once(&cfg.url).chain(cfg.tab_urls.iter()) {
        if let Some(h) = host_of(u) {
            let d = base_domain(&h);
            internal.extend(site_aliases(&d).iter().map(|a| a.to_string()));
            internal.push(d);
        }
    }
    internal.extend(AUTH_HOSTS.iter().map(|s| s.to_string()));
    internal.push("chromewebstore.google.com".into());
    let internal: Internal = std::sync::Arc::new(std::sync::RwLock::new(internal));

    let session: Session = std::fs::read(&session_file)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let (start_urls, mut active): (Vec<String>, usize) =
        if cfg.tabs && cfg.restore_tabs && !session.tabs.is_empty() {
            (session.tabs.clone(), session.active)
        } else if cfg.tabs && !cfg.tab_urls.is_empty() {
            (cfg.tab_urls.clone(), 0)
        } else {
            (vec![cfg.url.clone()], 0)
        };

    for u in start_urls.iter().chain(cfg.new_tab_url.iter()) {
        allow_host(&internal, u);
    }
    let toolbar = cfg.toolbar;
    let bar_h = move |fs: bool| {
        if toolbar && !fs && !hover_mode() {
            bar_height()
        } else {
            0.0
        }
    };

    let mut next_id: u32 = 1;
    let mut tabs: Vec<Tab> = vec![];
    let bar;
    let lock_view;
    let set_view;
    {
        let c = Ctx {
            cfg: &cfg,
            proxy: &proxy,
            internal: &internal,
        };
        let (w, h) = win_size(&window);
        let top = bar_h(fullscreen);
        active = active.min(start_urls.len() - 1);
        for (i, u) in start_urls.iter().enumerate() {
            let account =
                if cfg.multi_account && cfg.tabs && cfg.restore_tabs && !session.tabs.is_empty() {
                    session.accounts.get(i).copied().unwrap_or(0)
                } else {
                    0
                };
            // Restored background tabs stay asleep until opened (like Chrome).
            let sleep = i != active && !background;
            let view = make_tab(
                &mut web,
                &window,
                &c,
                next_id,
                account,
                if sleep { "about:blank" } else { u },
                rect(0.0, top, w, h - top),
            )?;
            let _ = view.zoom(state.zoom);
            if i != active || cfg.lock_pin.is_some() {
                vis(&view, false);
            }
            tabs.push(Tab {
                id: next_id,
                account,
                view,
                title: String::new(),
                url: u.clone(),
                icon: String::new(),
                asleep: std::cell::Cell::new(sleep),
                seen: std::cell::Cell::new(std::time::Instant::now()),
            });
            next_id += 1;
        }
        bar = if toolbar {
            Some(make_bar(
                &mut web,
                &window,
                &c,
                if hover_mode() {
                    pill_rect(w)
                } else {
                    rect(0.0, 0.0, w, bar_height())
                },
            )?)
        } else {
            None
        };
        if fullscreen || hover_mode() || cfg.lock_pin.is_some() {
            if let Some(b) = &bar {
                vis(&b, false);
            }
        }
        lock_view = {
            let p = c.proxy.clone();
            let b = base_builder(&mut web, &c)
                .with_html(LOCK_HTML.replace("/*PINLEN*/0", &cfg.lock_pin_len.to_string()))
                .with_bounds(rect(0.0, 0.0, w, h))
                .with_visible(cfg.lock_pin.is_some())
                .with_ipc_handler(move |req| {
                    let _ = p.send_event(UserEvent::Ipc {
                        tab: None,
                        msg: req.body().clone(),
                    });
                });
            build_ui(b, &window, true)?
        };
        // In-app Settings screen (⋮ → Settings…): PIN, window, toolbar, pages.
        set_view = {
            let p = c.proxy.clone();
            let b = base_builder(&mut web, &c)
                .with_html(if cfg!(windows) {
                    APP_SETTINGS_HTML.to_string()
                } else {
                    APP_SETTINGS_HTML.replace("Start with Windows", "Start on login")
                })
                .with_bounds(rect(0.0, 0.0, w, h))
                .with_visible(false)
                .with_ipc_handler(move |req| {
                    let _ = p.send_event(UserEvent::Ipc {
                        tab: None,
                        msg: req.body().clone(),
                    });
                });
            build_ui(b, &window, true)?
        };
    }

    // ---- menu (tray + ⋮ button) -------------------------------------------------------------
    let mut actions: HashMap<MenuId, Action> = HashMap::new();
    let menu = Menu::new();
    let m_show = MenuItem::new(format!("Show {}", cfg.name), true, None);
    let m_new = item("New tab", "Ctrl+T", cfg.tabs);
    let m_newacc = item(
        "New tab with another account",
        "Ctrl+Shift+N",
        cfg.tabs && cfg.multi_account,
    );
    let m_close = item("Close tab", "Ctrl+W", cfg.tabs);
    let m_pin = check_item("Pin on top", "Ctrl+Shift+P", cfg.always_on_top);
    let m_reload = item("Reload", "Ctrl+R", true);
    let m_ext = Submenu::new("Extensions", true);
    let m_manage = MenuItem::new("Manage extensions…", true, None);
    actions.insert(m_manage.id().clone(), Action::Manage);
    let _ = m_ext.append(&m_manage);
    let _ = m_ext.append(&PredefinedMenuItem::separator());
    let mut ext_checks: HashMap<String, CheckMenuItem> = HashMap::new();
    for e in &exts {
        let sub = Submenu::new(&e.name, true);
        let open = MenuItem::new("Open", e.popup.is_some() || e.options.is_some(), None);
        let opts = MenuItem::new("Options", e.options.is_some(), None);
        let toggle = CheckMenuItem::new("Enabled", true, e.enabled, None);
        let remove = MenuItem::new("Remove", true, None);
        actions.insert(open.id().clone(), Action::ExtPopup(e.id.clone()));
        actions.insert(opts.id().clone(), Action::ExtOptions(e.id.clone()));
        actions.insert(toggle.id().clone(), Action::ExtToggle(e.id.clone()));
        actions.insert(remove.id().clone(), Action::ExtRemove(e.id.clone()));
        let _ = sub.append_items(&[&open, &opts, &toggle, &remove]);
        let _ = m_ext.append(&sub);
        ext_checks.insert(e.id.clone(), toggle);
    }
    let m_auto = CheckMenuItem::new(
        if cfg!(windows) {
            "Start with Windows"
        } else {
            "Start on login"
        },
        true,
        autostart_enabled(&cfg.name),
        None,
    );
    let m_shortcut = MenuItem::new("Create desktop shortcut", true, None);
    let m_settings = item("Settings…", "Ctrl+,", true);
    let m_notifications = MenuItem::new("Website notifications…", true, None);
    let m_notification_preview = MenuItem::new(
        "Test Viola notification preview",
        host_of(&cfg.url).as_deref() == Some("workspace.violakrd.com"),
        None,
    );
    let m_folder = MenuItem::new("Open app folder", true, None);
    let m_clear = MenuItem::new("Clear data && log out", true, None);
    let m_lock = item("Lock now", "Ctrl+Shift+L", true);
    let m_lockset = MenuItem::new("PIN lock…", true, None);
    let m_quit = MenuItem::new(
        if background {
            "Quit completely (stop notifications)"
        } else {
            "Quit"
        },
        true,
        None,
    );
    for (id, a) in [
        (m_show.id(), Action::Show),
        (m_new.id(), Action::NewTab),
        (m_newacc.id(), Action::NewAccountTab),
        (m_close.id(), Action::CloseTab),
        (m_pin.id(), Action::Pin),
        (m_reload.id(), Action::Reload),
        (m_auto.id(), Action::Autostart),
        (m_shortcut.id(), Action::Shortcut),
        (m_settings.id(), Action::Settings),
        (m_folder.id(), Action::Folder),
        (m_clear.id(), Action::ClearData),
        (m_lock.id(), Action::Lock),
        (m_lockset.id(), Action::LockSettings),
        (m_quit.id(), Action::Quit),
    ] {
        actions.insert(id.clone(), a);
    }
    actions.insert(m_notifications.id().clone(), Action::Notifications);
    actions.insert(
        m_notification_preview.id().clone(),
        Action::NotificationPreview,
    );
    let sep = PredefinedMenuItem::separator;
    let (s1, s2, s3, s4, s5, s6) = (sep(), sep(), sep(), sep(), sep(), sep());
    // Grouped: window · tabs · settings & security · extensions · desktop · data · quit
    let _ = menu.append_items(&[
        &m_show,
        &m_pin,
        &s1,
        &m_new,
        &m_newacc,
        &m_close,
        &m_reload,
        &s2,
        &m_settings,
        &m_notifications,
        &m_notification_preview,
        &m_lock,
        &m_lockset,
        &s3,
        &m_ext,
        &s4,
        &m_auto,
        &m_shortcut,
        &m_folder,
        &s5,
        &m_clear,
        &s6,
        &m_quit,
    ]);
    // Linux: GTK only draws the shortcut column (right-aligned) for items in an accelerator
    // group. Attach the menu to a hidden dummy window so the real window never grabs those
    // keys — the page's own (customizable) shortcut table keeps handling them.
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::*;
        let dummy = gtk::Window::new(gtk::WindowType::Toplevel);
        let vb = gtk::Box::new(gtk::Orientation::Vertical, 0);
        dummy.add(&vb);
        let _ = menu.init_for_gtk_window(&dummy, Some(&vb));
        std::mem::forget(dummy);
    }
    let p1 = proxy.clone();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = p1.send_event(UserEvent::Menu(e));
    }));
    let tray = if use_tray {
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
        } else {
            let img = crate::pack::brand_icon().into_rgba8();
            let (w, h) = img.dimensions();
            if let Ok(i) = tray_icon::Icon::from_rgba(img.into_raw(), w, h) {
                tb = tb.with_icon(i);
            }
        }
        tb.build().ok()
    } else {
        None
    };

    let can_hide = tray.is_some();
    if !(can_hide && (cfg.start_hidden || background_launch)) {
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
    // Linux: hidden background pages of the enabled extensions.
    #[cfg(target_os = "linux")]
    let mut bg_views: Vec<(String, WebView)> = {
        let c = Ctx {
            cfg: &cfg,
            proxy: &proxy,
            internal: &internal,
        };
        start_backgrounds(&mut web, &window, &c, vec![])
    };
    // (window, extension id) of each open extension page window.
    let mut popup_ext: Vec<(tao::window::WindowId, String)> = vec![];
    let mut ext_menu_ids: Vec<MenuId> = vec![];
    let mut disabled = cfg.disabled_extensions.clone();
    HIDDEN_EXTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone_from(&cfg.hidden_extensions);
    let mut ext_entries = cfg.extensions.clone();
    let mut rt_synced = false;
    let mut new_tab_url = cfg
        .new_tab_url
        .clone()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| cfg.url.clone());
    let mut pending_loads: usize = 0;
    let mut load_errors: Vec<String> = ext_errors.clone();
    let mut manage: Option<(Window, WebView)> = None;
    let mut manage_status = String::new();
    let mut bar_gen: u64 = 0;
    let mut pin = cfg.lock_pin.clone().filter(|p| !p.is_empty());
    let mut pin_len = cfg.lock_pin_len;
    let mut lock_timeout = cfg.lock_timeout;
    let mut locked = pin.is_some();
    LOCKED.store(locked, std::sync::atomic::Ordering::Relaxed);
    let mut unlocked_at = std::time::Instant::now();
    let mut lock_fails: u32 = 0;
    let mut shortcuts = cfg.shortcuts.clone();
    let mut closed: Vec<(String, u32)> = Vec::new();
    // Current settings as shown in the in-app Settings screen (updated on save).
    let mut live = serde_json::to_value(&cfg).unwrap_or_default();
    if let Some(o) = live.as_object_mut() {
        o.remove("icon_png");
    }
    {
        let p = proxy.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(15));
            if p.send_event(UserEvent::Tick).is_err() {
                break;
            }
        });
    }
    // Fallback icon for tabs whose page has no (loadable) favicon.
    let app_icon = cfg
        .icon_png
        .as_ref()
        .map(|b| format!("data:image/png;base64,{}", ext::b64(b)))
        .unwrap_or_default();

    let mut last_dl = (String::new(), std::time::Instant::now());
    // Linux: YouTube & co. need the GStreamer H.264 / VP9 / AV1 parsers (gstreamer1.0-plugins-bad).
    #[cfg(target_os = "linux")]
    {
        let p = proxy.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(4));
            let missing: Vec<&str> = ["h264parse", "vp9parse"]
                .into_iter()
                .filter(|e| {
                    !std::process::Command::new("gst-inspect-1.0")
                        .arg(e)
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status()
                        .map(|s| s.success())
                        .unwrap_or(true)
                })
                .collect();
            if !missing.is_empty() {
                applog(&format!("missing GStreamer elements: {missing:?}"));
                let _ = p.send_event(UserEvent::Notice(
                    "Videos need GStreamer codecs — run: <kbd>sudo apt install gstreamer1.0-plugins-bad gstreamer1.0-libav</kbd>".into(),
                ));
            }
        });
    }
    event_loop.run(
        move |event, target: &EventLoopWindowTarget<UserEvent>, control_flow| {
            *control_flow = ControlFlow::Wait;

            // Queue of actions to run after matching the event (avoids borrow tangles).
            let mut todo: Vec<Action> = vec![];

            match event {
                Event::WindowEvent {
                    window_id, event, ..
                } if window_id != main_id => match event {
                    WindowEvent::CloseRequested => {
                    popups.retain(|(w, _)| w.id() != window_id);
                    popup_ext.retain(|(w, _)| *w != window_id);
                    if manage.as_ref().map(|(w, _)| w.id()) == Some(window_id) {
                        manage = None;
                    }
                }
                    WindowEvent::Resized(_) => {
                        if let Some((w, v)) = popups.iter().chain(manage.iter()).find(|(w, _)| w.id() == window_id) {
                            let (pw, ph) = win_size(w);
                            place(&v, rect(0.0, 0.0, pw, ph));
                        }
                    }
                    _ => {}
                },
                Event::WindowEvent { event, .. } => match event {
                    WindowEvent::CloseRequested => {
                        save_window(&state_file, &window, zoom);
                        if can_hide {
                            window.set_visible(false);
                        } else if background {
                            window.set_minimized(true);
                        } else {
                            *control_flow = ControlFlow::Exit;
                        }
                    }
                    WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                        layout(&window, &tabs, &bar, bar_h(fullscreen));
                        let (lw, lh) = win_size(&window);
                        place(&lock_view, rect(0.0, 0.0, lw, lh));
                        place(&set_view, rect(0.0, 0.0, lw, lh));
                        save_window(&state_file, &window, zoom);
                    }
                    WindowEvent::Moved(_) => save_window(&state_file, &window, zoom),
                    _ => {}
                },
                Event::UserEvent(ev) => match ev {
                    UserEvent::Relayout(id) => {
                        if id == main_id {
                            layout(&window, &tabs, &bar, bar_h(fullscreen));
                            let (lw, lh) = win_size(&window);
                            place(&lock_view, rect(0.0, 0.0, lw, lh));
                            place(&set_view, rect(0.0, 0.0, lw, lh));
                        } else if let Some((w, v)) = popups.iter().chain(manage.iter()).find(|(w, _)| w.id() == id) {
                            let (pw, ph) = win_size(w);
                            place(v, rect(0.0, 0.0, pw, ph));
                        }
                    }
                    UserEvent::Show => todo.push(Action::Show),
                    #[cfg(windows)]
                    UserEvent::PermissionPrompt => crate::permissions::drain(),
                    UserEvent::NewTab(url, acc) => {
                        allow_host(&internal, &url);
                        let account = if cfg.multi_account {
                            acc.unwrap_or_else(|| tabs.get(active).map(|t| t.account).unwrap_or(0))
                        } else {
                            0
                        };
                        if !cfg.tabs {
                            if let Some(t) = tabs.get(active) {
                                let _ = t.view.load_url(&url);
                            }
                        } else {
                            let c = Ctx {
                                cfg: &cfg,
                                proxy: &proxy,
                                internal: &internal,
                            };
                            let (w, h) = win_size(&window);
                            let top = bar_h(fullscreen);
                            if let Ok(view) = make_tab(
                                &mut web,
                                &window,
                                &c,
                                next_id,
                                account,
                                &url,
                                rect(0.0, top, w, h - top),
                            ) {
                                let _ = view.zoom(zoom);
                                // A new account's profile needs the extensions registered too.
                                if account > 0 && rt_synced && !tabs.iter().any(|t| t.account == account) {
                                    for e in exts.iter().filter(|e| e.enabled) {
                                        let _ = crate::wv2::add(&view, &ext_dir.join(&e.folder), |_| {});
                                    }
                                }
                                tabs.push(Tab {
                                    id: next_id,
                                    account,
                                    view,
                                    title: String::new(),
                                    url,
                                    icon: String::new(),
                                    asleep: std::cell::Cell::new(false),
                                    seen: std::cell::Cell::new(std::time::Instant::now()),
                                });
                                next_id += 1;
                                active = tabs.len() - 1;
                                if !locked {
                                    activate(&tabs, active);
                                } else if let Some(t) = tabs.last() {
                                    vis(&t.view, false);
                                }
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
                        if std::env::var_os("RUSTPAKE_TRACE").is_some() { eprintln!("ipc {tab:?} {msg}"); }
                        // Web pages can call window.ipc too: they only get the page shortcuts
                        // (never settings, extensions, navigation of other tabs, etc.).
                        if tab.is_some() && !TAB_CMDS.contains(&cmd) {
                            return;
                        }
                        if matches!(cmd, "newtab" | "external") && !arg.is_empty() && !is_http(arg) {
                            return;
                        }
                        match cmd {
                            "ready" => {
                            BAR_LAST.lock().unwrap_or_else(|e| e.into_inner()).clear();
                            if let Some(b) = &bar {
                                let _ = b.evaluate_script(&format!(
                                    "{}setAppIcon({});setNewTab({});setZoom({zoom});setHover({});setKeys({})",
                                    if cfg!(target_os = "linux") { "document.documentElement.classList.add('solid');" } else { "" },
                                    serde_json::to_string(&app_icon).unwrap_or_default(),
                                    serde_json::to_string(&new_tab_url).unwrap_or_default(),
                                    hover_mode(),
                                    keys_json(&shortcuts)
                                ));
                            }
                            render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                            if settings_pending {
                                settings_pending = locked; // after the PIN, if locked
                                if !locked {
                                    todo.push(Action::Settings);
                                }
                            }
                            if !locked {
                                if let Some(id) = ext_opts_pending.take() {
                                    todo.push(Action::ExtOptions(id));
                                }
                            }
                            // Testing hook: show the floating toolbar without a mouse.
                            if let Some(v) = std::env::var_os("RUSTPAKE_SHOWBAR") {
                                let _ = proxy.send_event(UserEvent::Ipc { tab: Some(0), msg: "hover".into() });
                                // RUSTPAKE_SHOWBAR=<ms>: hide it again after that long (tests the fade-out)
                                if let Ok(ms) = v.to_string_lossy().parse::<u64>() {
                                    let p = proxy.clone();
                                    std::thread::spawn(move || {
                                        std::thread::sleep(std::time::Duration::from_millis(ms));
                                        let _ = p.send_event(UserEvent::Ipc { tab: Some(0), msg: "unhover".into() });
                                    });
                                }
                            }
                            if !rt_synced {
                                rt_synced = true;
                                // Register each extension with WebView2 ourselves so we get its
                                // real id (and the error, if WebView2 rejects it).
                                pending_loads = exts.len();
                                if pending_loads == 0 {
                                    let _ = proxy.send_event(UserEvent::ExtsChanged);
                                }
                                for e in &exts {
                                    let (p, folder) = (proxy.clone(), e.folder.clone());
                                    let r = crate::wv2::add(&tabs[0].view, &ext_dir.join(&e.folder), move |res| {
                                        let _ = p.send_event(UserEvent::ExtLoaded(folder, res));
                                    });
                                    if let Err(err) = r {
                                        let _ = proxy.send_event(UserEvent::ExtLoaded(e.folder.clone(), Err(err)));
                                    }
                                }
                            }
                        }
                            "info" => {
                                if let (Some(id), Ok((title, url, icon))) =
                                    (tab, serde_json::from_str::<(String, String, String)>(arg))
                                {
                                    if let Some(t) = tabs.iter_mut().find(|t| t.id == id) {
                                        if t.asleep.get() || url == "about:blank" {
                                            return;
                                        }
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
                                        let t = tabs.remove(i);
                                        closed.push((t.url.clone(), t.account));
                                        if closed.len() > 25 {
                                            closed.remove(0);
                                        }
                                        if i < active || active >= tabs.len() {
                                            active = active.saturating_sub(1);
                                        }
                                        activate(&tabs, active);
                                        render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                                        save_session(&session_file, &cfg, &tabs, active);
                                    }
                                }
                            }
                            "reopentab" if cfg.tabs => {
                                if let Some((u, acc)) = closed.pop() {
                                    let _ = proxy.send_event(UserEvent::NewTab(u, Some(acc)));
                                }
                            }
                            "tabn" => {
                                if let Ok(n) = arg.parse::<usize>() {
                                    let i = if n >= 9 { tabs.len().saturating_sub(1) } else { n.saturating_sub(1) };
                                    if i < tabs.len() && !locked {
                                        active = i;
                                        activate(&tabs, active);
                                        render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                                        save_session(&session_file, &cfg, &tabs, active);
                                    }
                                }
                            }
                            "hardreload" => {
                                if let Some(t) = tabs.get(active) {
                                    let _ = t.view.evaluate_script("location.reload()");
                                }
                            }
                            "home" => {
                                if let Some(t) = tabs.get(active) {
                                    let _ = t.view.load_url(&cfg.url);
                                }
                            }
                            "print" => {
                                if let Some(t) = tabs.get(active) {
                                    let _ = t.view.evaluate_script("window.print()");
                                }
                            }
                            "exitfs" if fullscreen => {
                                fullscreen = false;
                                window.set_fullscreen(None);
                                layout(&window, &tabs, &bar, bar_h(fullscreen));
                            }
                            "quitapp" => todo.push(Action::Quit),
                            "copyurl" => {
                                if let Some(t) = tabs.get(active) {
                                    let ok = set_clipboard(&t.url);
                                    if let Some(b) = &bar {
                                        let _ = b.evaluate_script(if ok { "copied()" } else { "" });
                                    }
                                    if ok {
                                        let _ = t.view.evaluate_script("window.__rpToast && __rpToast('Link copied')");
                                    }
                                }
                            }
                            "minimize" => {
                                if can_hide {
                                    window.set_visible(false);
                                } else {
                                    window.set_minimized(true);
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
                                save_session(&session_file, &cfg, &tabs, active);
                            }
                            "store_add" => {
                                // Only from a tab that really is on the Chrome Web Store.
                                let on_store = tab
                                    .and_then(|id| tabs.iter().find(|t| t.id == id))
                                    .is_some_and(|t| host_of(&t.url).as_deref() == Some("chromewebstore.google.com"));
                                if on_store && arg.len() == 32 && arg.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
                                    let _ = proxy.send_event(UserEvent::Notice("Installing the extension…".into()));
                                    let _ = proxy.send_event(UserEvent::Ipc {
                                        tab: None,
                                        msg: format!("m_add:https://chromewebstore.google.com/detail/{arg}"),
                                    });
                                }
                            }
                            "newtab" => {
                                let url = if arg.is_empty() {
                                    new_tab_url.clone()
                                } else {
                                    arg.to_string()
                                };
                                let acc = tab.and_then(|id| tabs.iter().find(|t| t.id == id)).map(|t| t.account);
                                let _ = proxy.send_event(UserEvent::NewTab(url, acc));
                            }
                            "newaccount" if cfg.multi_account && cfg.tabs => todo.push(Action::NewAccountTab),
                            "external" => open_external(arg),
                        "address" => {
                            if let Some(b) = &bar {
                                if hover_mode() {
                                    bar_gen += 1;
                                    vis(&b, true);
                                    raise(b);
                                    let _ = b.evaluate_script("intro()");
                                }
                                let _ = b.focus();
                                let _ = b.evaluate_script("edit('url')");
                            }
                        }
                        "go" if !arg.is_empty() => {
                            // A site the user typed stays inside the app (not sent to the browser).
                            allow_host(&internal, arg);
                            if let Some(t) = tabs.get(active) {
                                let _ = t.view.load_url(arg);
                                let _ = t.view.focus();
                            }
                        }
                        "setnewtab" if !arg.is_empty() => {
                            new_tab_url = arg.to_string();
                            allow_host(&internal, arg);
                            let _ = patch_settings(serde_json::json!({ "new_tab_url": new_tab_url }));
                            if let Some(b) = &bar {
                                let _ = b.evaluate_script(&format!("setNewTab({})", serde_json::to_string(&new_tab_url).unwrap_or_default()));
                            }
                        }
                        "back" | "forward" => {
                            if let Some(t) = tabs.get(active) {
                                let _ = t.view.evaluate_script(if cmd == "back" { "history.back()" } else { "history.forward()" });
                            }
                        }
                        "reload" => {
                            if let Some(t) = tabs.get(active) {
                                let _ = t.view.reload();
                            }
                        }
                        "hover" if hover_mode() => {
                            bar_gen += 1;
                            if let Some(b) = &bar {
                                let (w, _) = win_size(&window);
                                place(&b, pill_rect(w));
                                #[cfg(target_os = "linux")]
                                fade(b, true);
                                vis(&b, true);
                                raise(b);
                                let _ = b.evaluate_script("intro()");
                            }
                        }
                        "unhover" if hover_mode() => {
                            bar_gen += 1;
                            let (p, g) = (proxy.clone(), bar_gen);
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(600));
                                let _ = p.send_event(UserEvent::HideBar(g));
                            });
                        }
                        "focustab" => {
                            if let Some(t) = tabs.get(active) {
                                let _ = t.view.focus();
                            }
                        }
                            "ext" => todo.push(Action::ExtPopup(arg.to_string())),
                        "extmenu" => todo.push(Action::ExtMenu(arg.to_string())),
                        "extsmenu" => todo.push(Action::ExtsMenu),
                        "webstore" if tab.is_none() => {
                            vis(&set_view, false);
                            todo.push(Action::WebStore);
                        }
                        "m_pin" => todo.push(Action::ExtPin(arg.to_string())),
                        // ---- Manage extensions window ----
                        "m_ready" => render_manage(&manage, &exts, &manage_status),
                        "m_toggle" => todo.push(Action::ExtToggle(arg.to_string())),
                        "m_open" => todo.push(Action::ExtPopup(arg.to_string())),
                        "m_options" => todo.push(Action::ExtOptions(arg.to_string())),
                        "m_remove" => todo.push(Action::ExtRemove(arg.to_string())),
                        "m_store" => todo.push(Action::ExtStore(arg.to_string())),
                        "m_folder" => todo.push(Action::ExtFolder(arg.to_string())),
                        "m_add" => {
                            let item = arg.trim().to_string();
                            if ext::parse_id(&item).is_none() && !Path::new(&item).exists() {
                                manage_status = "✖ Paste a Chrome Web Store link, an extension id, or a folder/.crx path".into();
                            } else {
                                manage_status = "Installing…".into();
                                let (p, dir) = (proxy.clone(), ext_dir.clone());
                                std::thread::spawn(move || {
                                    let r = ext::install_one(&item, &dir).map(|path| (path, item));
                                    let _ = p.send_event(UserEvent::ExtInstalled(r));
                                });
                            }
                            render_manage(&manage, &exts, &manage_status);
                        render_set_exts(&set_view, &exts, &manage_status);
                        }
                            "pin" => todo.push(Action::Pin),
                            "lock" => todo.push(if pin.is_some() { Action::Lock } else { Action::LockSettings }),
                            "l_ready" if tab.is_none() => {
                                if locked {
                                    todo.push(Action::Lock);
                                }
                            }
                            "unlock" if tab.is_none() && locked => {
                                if pin.as_deref() == Some(crate::config::pin_hash(arg).as_str()) {
                                    locked = false;
                                    LOCKED.store(false, std::sync::atomic::Ordering::Relaxed);
                                    if settings_pending {
                                        settings_pending = false;
                                        todo.push(Action::Settings);
                                    }
                                    BAR_LAST.lock().unwrap_or_else(|e| e.into_inner()).clear();
                                    render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                                    lock_fails = 0;
                                    unlocked_at = std::time::Instant::now();
                                    vis(&lock_view, false);
                                    activate(&tabs, active);
                                    if let Some(b) = &bar {
                                        vis(&b, !hover_mode() && !fullscreen);
                                    }
                                    layout(&window, &tabs, &bar, bar_h(fullscreen));
                                } else {
                                    lock_fails += 1;
                                    let _ = lock_view.evaluate_script(&format!("bad({lock_fails})"));
                                }
                            }
                            "setpin" if tab.is_none() && !locked => {
                                #[derive(Deserialize)]
                                struct SetPin {
                                    pin: String,
                                    timeout: u64,
                                }
                                if let Ok(sp) = serde_json::from_str::<SetPin>(arg) {
                                    if !sp.pin.trim().is_empty() {
                                        pin = Some(crate::config::pin_hash(&sp.pin));
                                        pin_len = sp.pin.trim().chars().count();
                                    }
                                    lock_timeout = sp.timeout;
                                    unlocked_at = std::time::Instant::now();
                                    let _ = patch_settings(serde_json::json!({ "lock_pin": pin, "lock_pin_len": pin_len, "lock_timeout": lock_timeout }));
                                    let _ = lock_view.evaluate_script("saved()");
                                }
                            }
                            "removepin" if tab.is_none() && !locked => {
                                pin = None;
                                let _ = patch_settings(serde_json::json!({ "lock_pin": null, "lock_pin_len": 0 }));
                                let _ = lock_view.evaluate_script("saved()");
                            }
                            "l_close" if tab.is_none() && !locked => {
                                vis(&lock_view, false);
                                activate(&tabs, active);
                            }
                            "quit" if tab.is_none() => todo.push(Action::Quit),
                            "settings" => todo.push(Action::Settings),
                            "settings_json" if tab.is_none() => todo.push(Action::SettingsJson),
                            "s_ready" if tab.is_none() => {
                                let mut st = live.clone();
                                st["has_pin"] = pin.is_some().into();
                                st["lock_timeout"] = lock_timeout.into();
                                st["always_on_top"] = pinned.into();
                                st["autostart"] = autostart_enabled(&cfg.name).into();
                                if st["background_notifications"].is_null() {
                                    st["background_notifications"] = background.into();
                                }
                                st["lock_pin"] = serde_json::Value::Null;
                                st["keys"] = shortcut_list(&shortcuts)
                                    .into_iter()
                                    .map(|(a, cur, def, label)| serde_json::json!({"id": a, "keys": cur, "def": def, "label": label}))
                                    .collect();
                                let _ = set_view.evaluate_script(&format!("load({st})"));
                                render_set_exts(&set_view, &exts, &manage_status);
                            }
                            "s_close" if tab.is_none() => {
                                vis(&set_view, false);
                                if !locked {
                                    activate(&tabs, active);
                                }
                            }
                            "s_save" if tab.is_none() && !locked => 'save: {
                                let reply = |ok: bool, t: &str| {
                                    let _ = set_view.evaluate_script(&format!(
                                        "done({ok},{})",
                                        serde_json::to_string(t).unwrap_or_default()
                                    ));
                                };
                                let Ok(mut v) = serde_json::from_str::<serde_json::Value>(arg) else {
                                    break 'save;
                                };
                                let new_pin = v["pin"].as_str().unwrap_or("").trim().to_string();
                                let remove = v["remove_pin"].as_bool().unwrap_or(false);
                                let current = v["current"].as_str().unwrap_or("").to_string();
                                let restart_now = v["restart"].as_bool().unwrap_or(false);
                                if (remove || !new_pin.is_empty())
                                    && pin.is_some()
                                    && pin.as_deref() != Some(crate::config::pin_hash(&current).as_str())
                                {
                                    reply(false, "Current PIN is wrong — nothing was changed");
                                    break 'save;
                                }
                                if remove {
                                    pin = None;
                                    pin_len = 0;
                                } else if !new_pin.is_empty() {
                                    pin = Some(crate::config::pin_hash(&new_pin));
                                    pin_len = new_pin.chars().count();
                                }
                                let want_auto = v["autostart"].as_bool().unwrap_or(false);
                                if want_auto || want_auto != autostart_enabled(&cfg.name) {
                                    set_autostart(&cfg.name, want_auto, v["background_notifications"].as_bool().unwrap_or(background));
                                    m_auto.set_checked(want_auto);
                                }
                                if let Some(o) = v.as_object_mut() {
                                    for k in ["pin", "remove_pin", "current", "restart", "autostart"] {
                                        o.remove(k);
                                    }
                                    for k in ["new_tab_url", "user_agent"] {
                                        if o.get(k).and_then(|x| x.as_str()) == Some("") {
                                            o.insert(k.into(), serde_json::Value::Null);
                                        }
                                    }
                                    o.insert("lock_pin".into(), pin.clone().into());
                                    o.insert("lock_pin_len".into(), pin_len.into());
                                }
                                lock_timeout = v["lock_timeout"].as_u64().unwrap_or(lock_timeout);
                                unlocked_at = std::time::Instant::now();
                                if let Some(m) = v.get("shortcuts").and_then(|x| x.as_object()) {
                                    // keep only real changes from the defaults
                                    shortcuts = m
                                        .iter()
                                        .filter_map(|(k, x)| {
                                            let x = x.as_str()?.trim().to_string();
                                            let def = KEYS.iter().find(|d| d.0 == k)?.1;
                                            (x != def).then(|| (k.clone(), x))
                                        })
                                        .collect();
                                    v["shortcuts"] = serde_json::to_value(&shortcuts).unwrap_or_default();
                                    let kj = keys_json(&shortcuts);
                                    for t in &tabs {
                                        let _ = t.view.evaluate_script(&format!("window.__rpKeys={kj}"));
                                    }
                                    if let Some(b) = &bar {
                                        let _ = b.evaluate_script(&format!("setKeys({kj})"));
                                    }
                                }
                                let top = v["always_on_top"].as_bool().unwrap_or(pinned);
                                if top != pinned {
                                    todo.push(Action::Pin);
                                }
                                if let (Some(l), Some(o)) = (live.as_object_mut(), v.as_object()) {
                                    for (k, x) in o {
                                        l.insert(k.clone(), x.clone());
                                    }
                                }
                                match patch_settings(v) {
                                    Ok(()) if restart_now => restart(),
                                    Ok(()) => reply(
                                        true,
                                        if remove {
                                            "✔ Saved — PIN removed"
                                        } else {
                                            "✔ Saved. PIN, lock time, pin on top and start-on-login apply now; the rest after a restart"
                                        },
                                    ),
                                    Err(e) => reply(false, &format!("Could not save: {e}")),
                                }
                            }
                            "menu" => {
                                {
                                    let (w, _) = win_size(&window);
                                    let br = if hover_mode() { pill_rect(w) } else { rect(0.0, 0.0, w, bar_height()) };
                                    let (bx, by, bw, bh) = match (br.position, br.size) {
                                        (tao::dpi::Position::Logical(p), tao::dpi::Size::Logical(s)) => (p.x, p.y, s.width, s.height),
                                        _ => (0.0, 0.0, w, bar_height()),
                                    };
                                    let (fx, fy) = serde_json::from_str::<(f64, f64)>(arg).unwrap_or((1.0, 1.0));
                                    // Right edge of the menu under the right edge of the ⋮ button (menu ≈ 320 px wide).
                                    let mw = 320.0;
                                    let x = (bx + fx.clamp(0.0, 1.0) * bw - mw).clamp(0.0, (w - mw).max(0.0));
                                    // just under the toolbar (the floating pill's view has ~8 px of shadow below it)
                                    let _ = fy;
                                    let y = by + bh + 2.0;
                                    show_menu(&menu, &window, Some(LogicalPosition::new(x, y).into()));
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
                                if fullscreen {
                                    if let Some(t) = tabs.get(active) {
                                        let _ = t.view.evaluate_script(
                                            "window.__rpToast && __rpToast('Press <kbd>F11</kbd> or <kbd>Esc</kbd> to exit full screen', 3500)",
                                        );
                                    }
                                }
                            }
                            "zoom_in" | "zoom_out" | "zoom_reset" | "zoom_by" => {
                                zoom = match cmd {
                                    "zoom_in" => (zoom + 0.1).min(3.0),
                                    "zoom_out" => (zoom - 0.1).max(0.3),
                                    "zoom_by" => {
                                        let d = arg.parse::<f64>().ok().filter(|d| d.is_finite()).unwrap_or(0.0).clamp(-0.5, 0.5);
                                        // multiplicative, so steps feel even at any zoom level
                                        (zoom * (1.0 + d)).clamp(0.3, 3.0)
                                    }
                                    _ => 1.0,
                                };
                                for t in &tabs {
                                    let _ = t.view.zoom(zoom);
                                }
                                if let Some(b) = &bar {
                                    let _ = b.evaluate_script(&format!("setZoom({zoom})"));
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
                    UserEvent::RtExts(rt) => {
                    for e in exts.iter_mut() {
                        let m = rt
                            .iter()
                            .find(|r| Some(&r.id) == e.rt_id.as_ref() || r.id == e.id)
                            .or_else(|| rt.iter().find(|r| r.name.eq_ignore_ascii_case(&e.name)))
                            .or_else(|| rt.iter().find(|r| r.name.to_lowercase().contains(&e.name.to_lowercase())));
                        if let Some(r) = m {
                            e.rt_id = Some(r.id.clone());
                            if r.enabled != e.enabled {
                                let _ = crate::wv2::set_enabled(&tabs[0].view, &r.id, e.enabled, || {});
                            }
                        }
                    }
                    // Diagnostics: what WebView2 really loaded and which popup URL we'll open.
                    let diag: Vec<_> = exts
                        .iter()
                        .map(|e| serde_json::json!({
                            "name": e.name, "store_id": e.id, "runtime_id": e.rt_id,
                            "enabled": e.enabled, "popup": e.popup_url(), "options": e.options_url()
                        }))
                        .collect();
                    let all: Vec<_> = rt.iter().map(|r| serde_json::json!({"id": r.id, "name": r.name, "enabled": r.enabled})).collect();
                    let _ = std::fs::write(
                        data_dir.join("extensions_runtime.json"),
                        serde_json::to_string_pretty(&serde_json::json!({ "extensions": diag, "webview2": all, "errors": load_errors })).unwrap_or_default(),
                    );
                    render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                    render_manage(&manage, &exts, &manage_status);
                        render_set_exts(&set_view, &exts, &manage_status);
                }
                UserEvent::ExtLoaded(folder, res) => {
                    match res {
                        Ok(rt) => {
                            if let Some(e) = exts.iter_mut().find(|e| e.folder == folder) {
                                e.rt_id = Some(rt.id);
                            }
                        }
                        Err(err) => load_errors.push(format!("{folder}: {err}")),
                    }
                    pending_loads = pending_loads.saturating_sub(1);
                    if pending_loads == 0 {
                        let _ = proxy.send_event(UserEvent::ExtsChanged);
                    }
                }
                UserEvent::Notice(msg) => {
                    if let Some(t) = tabs.get(active) {
                        let _ = t.view.evaluate_script(&format!(
                            "window.__rpToast && __rpToast({}, 12000)",
                            serde_json::to_string(&msg).unwrap_or_default()
                        ));
                    }
                }
                UserEvent::Downloaded(ok, file) => {
                    // One WebKit context, a handler per tab: the same download reports once per tab.
                    if last_dl.0 == file && last_dl.1.elapsed().as_secs() < 3 {
                        return;
                    }
                    last_dl = (file.clone(), std::time::Instant::now());
                    applog(&format!("download {} {file}", if ok { "saved" } else { "FAILED" }));
                    if let Some(t) = tabs.get(active) {
                        let name = Path::new(&file)
                            .file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default();
                        let msg = if ok {
                            format!("Downloaded <b>{}</b> to Downloads", name.replace('<', "&lt;"))
                        } else {
                            "Download failed".to_string()
                        };
                        let _ = t.view.evaluate_script(&format!(
                            "window.__rpToast && __rpToast({}, 4000)",
                            serde_json::to_string(&msg).unwrap_or_default()
                        ));
                    }
                }
                UserEvent::ExtRequest => {
                    #[cfg(target_os = "linux")]
                    for (id, url) in crate::extlinux::take_requests() {
                        if let Some(sz) = url.strip_prefix("size:") {
                            // Popup asked to fit its content (like Chrome).
                            let mut it = sz.split('x').filter_map(|v| v.parse::<f64>().ok());
                            if let (Some(w), Some(h)) = (it.next(), it.next()) {
                                for (wid, _) in popup_ext.iter().filter(|(_, x)| *x == id) {
                                    if let Some((pw, v)) = popups.iter().find(|(w, _)| w.id() == *wid) {
                                        pw.set_inner_size(LogicalSize::new(w, h));
                                        let _ = v.set_bounds(rect(0.0, 0.0, w, h));
                                    }
                                }
                            }
                        } else if url.is_empty() {
                            todo.push(Action::ExtOptions(id));
                        } else if is_http(&url) {
                            let _ = proxy.send_event(UserEvent::NewTab(url, None));
                        } else if url.starts_with(&format!("rpext://{id}/")) {
                            todo.push(Action::ExtOptions(id));
                        }
                    }
                }
                UserEvent::Tick => {
                    if !background { sleep_idle_tabs(&tabs, active, cfg.sleep_tabs_after); }
                    if !locked {
                        for t in &tabs {
                            if !t.asleep.get() && host_of(&t.url).as_deref() == Some("workspace.violakrd.com") {
                                let _ = t.view.evaluate_script("window.__rpViolaPoll && window.__rpViolaPoll()");
                            }
                        }
                    }
                    if !locked
                        && pin.is_some()
                        && lock_timeout > 0
                        && unlocked_at.elapsed().as_secs() >= lock_timeout * 60
                    {
                        todo.push(Action::Lock);
                    }
                }
                UserEvent::HideBar(g) => {
                    if g == bar_gen {
                        if let Some(b) = &bar {
                            let _ = b.evaluate_script("outro()");
                            #[cfg(target_os = "linux")]
                            fade(b, false);
                        }
                        let p = proxy.clone();
                        std::thread::spawn(move || {
                            std::thread::sleep(std::time::Duration::from_millis(230));
                            let _ = p.send_event(UserEvent::HideBarNow(g));
                        });
                    }
                }
                UserEvent::HideBarNow(g) => {
                    if std::env::var_os("RUSTPAKE_TRACE").is_some() { eprintln!("hidebarnow {g} {bar_gen}"); }
                    if g == bar_gen {
                        if let Some(b) = &bar {
                            vis(&b, false);
                            // Linux: repaint what was under it (otherwise a stale dark box can stay).
                            #[cfg(target_os = "linux")]
                            {
                                use gtk::prelude::*;
                                use tao::platform::unix::WindowExtUnix;
                                window.gtk_window().queue_draw();
                            }
                        }
                    }
                }
                UserEvent::ExtsChanged => {
                    let p = proxy.clone();
                    let _ = crate::wv2::list(&tabs[0].view, move |v| {
                        let _ = p.send_event(UserEvent::RtExts(v));
                    });
                }
                UserEvent::ExtInstalled(r) => match r {
                    Ok((path, item)) => {
                        let p = proxy.clone();
                        let item2 = item.clone();
                        if let Err(e) = crate::wv2::add(&tabs[0].view, &path, move |res| {
                            let _ = p.send_event(UserEvent::ExtAdded(res, item2));
                        }) {
                            manage_status = format!("✖ {e}");
                            render_manage(&manage, &exts, &manage_status);
                        render_set_exts(&set_view, &exts, &manage_status);
                        }
                    }
                    Err(e) => {
                        manage_status = format!("✖ {e}");
                        render_manage(&manage, &exts, &manage_status);
                        render_set_exts(&set_view, &exts, &manage_status);
                    }
                },
                UserEvent::ExtAdded(r, item) => {
                    let mut added_rt: Option<crate::wv2::RtExt> = None;
                    match r {
                        Ok(rt) => {
                            added_rt = Some(rt.clone());
                            if !ext_entries.iter().any(|x| x.trim() == item.trim()) {
                                ext_entries.push(item);
                                let _ = patch_settings(serde_json::json!({ "extensions": ext_entries }));
                            }
                            manage_status = format!("✔ Added {}", rt.name);
                            let _ = proxy.send_event(UserEvent::Notice(manage_status.clone()));
                        }
                        Err(e) => manage_status = format!("✖ WebView2 could not load it: {e}"),
                    }
                    let mut fresh = ext::list(&ext_dir, &disabled, Some(&ext_entries));
                    for f in &mut fresh {
                        if let Some(old) = exts.iter().find(|e| e.folder == f.folder) {
                            f.rt_id = old.rt_id.clone();
                        }
                        if let Some(rt) = &added_rt {
                            if rt.name.eq_ignore_ascii_case(&f.name) && f.rt_id.is_none() {
                                f.rt_id = Some(rt.id.clone());
                            }
                        }
                    }
                    exts = fresh;
                    #[cfg(target_os = "linux")]
                    {
                        crate::extlinux::set_exts(&ext_dir, &exts);
                        reload_ext_tabs(&tabs);
                        let c = Ctx {
                            cfg: &cfg,
                            proxy: &proxy,
                            internal: &internal,
                        };
                        bg_views = start_backgrounds(&mut web, &window, &c, std::mem::take(&mut bg_views));
                    }
                    let _ = proxy.send_event(UserEvent::ExtsChanged);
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
                    Action::NewAccountTab => {
                        // Smallest account number not open right now (its saved login comes back).
                        let n = (1..).find(|n| !tabs.iter().any(|t| t.account == *n)).unwrap_or(1);
                        let _ = proxy.send_event(UserEvent::NewTab(new_tab_url.clone(), Some(n)));
                    }
                    Action::NewTab => {
                        let _ = proxy.send_event(UserEvent::NewTab(new_tab_url.clone(), None));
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
                            e.options_url()
                        } else {
                            e.popup_url().or(e.options_url())
                        };
                        let Some(url) = url else { continue };
                        // Clicking the button again closes its page (like Chrome's popups).
                        let open: Vec<_> = popup_ext.iter().filter(|(_, x)| x == id).map(|(w, _)| *w).collect();
                        if !open.is_empty() {
                            popups.retain(|(w, _)| !open.contains(&w.id()));
                            popup_ext.retain(|(_, x)| x != id);
                            if !is_opts {
                                continue;
                            }
                        }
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
                        applog(&format!("open extension page {url}"));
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
                                internal: &internal,
                            };
                            let b = base_builder(&mut web, &c).with_bounds(rect(0.0, 0.0, pw, ph));
                            // Linux: the chrome.* shim must be in place before the page loads.
                            #[cfg(not(target_os = "linux"))]
                            let b = b.with_url(&url);
                            match build_ui(b, &pwin, false) {
                                Ok(v) => {
                                    #[cfg(target_os = "linux")]
                                    {
                                        use wry::WebViewExtUnix;
                                        crate::extlinux::attach_page(&v.webview(), id, false);
                                        let _ = v.load_url(&url);
                                    }
                                    popup_ext.push((pwin.id(), id.clone()));
                                    popups.push((pwin, v));
                                }
                                Err(err) => applog(&format!("extension popup {url}: {err}")),
                            }
                        }
                    }
                    Action::ExtToggle(id) => {
                    if let Some(e) = exts.iter_mut().find(|e| e.id == id) {
                        e.enabled = !e.enabled;
                        let on = e.enabled;
                        if on {
                            disabled.retain(|d| d != &id);
                        } else if !disabled.contains(&id) {
                            disabled.push(id.clone());
                        }
                        let _ = patch_settings(serde_json::json!({ "disabled_extensions": disabled }));
                        if !on {
                            let gone: Vec<_> = popup_ext.iter().filter(|(_, x)| *x == id).map(|(w, _)| *w).collect();
                            popups.retain(|(w, _)| !gone.contains(&w.id()));
                            popup_ext.retain(|(_, x)| *x != id);
                        }
                        if let Some(c) = ext_checks.get(&id) {
                            c.set_checked(on);
                        }
                        let rt = e.rt_id.clone().unwrap_or_else(|| e.id.clone());
                        let p = proxy.clone();
                        let _ = crate::wv2::set_enabled(&tabs[0].view, &rt, on, move || {
                            let _ = p.send_event(UserEvent::ExtsChanged);
                        });
                        manage_status = format!("{} {}", if on { "Enabled" } else { "Disabled" }, e.name);
                        #[cfg(target_os = "linux")]
                        {
                            crate::extlinux::set_exts(&ext_dir, &exts);
                            reload_ext_tabs(&tabs);
                            let c = Ctx {
                                cfg: &cfg,
                                proxy: &proxy,
                                internal: &internal,
                            };
                            bg_views = start_backgrounds(&mut web, &window, &c, std::mem::take(&mut bg_views));
                        }
                        render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                        render_manage(&manage, &exts, &manage_status);
                        render_set_exts(&set_view, &exts, &manage_status);
                    }
                }
                Action::ExtRemove(id) => {
                    if let Some(i) = exts.iter().position(|e| e.id == id) {
                        let e = exts.remove(i);
                        let rt = e.rt_id.clone().unwrap_or_else(|| e.id.clone());
                        let _ = crate::wv2::remove(&tabs[0].view, &rt, || {});
                        let _ = std::fs::remove_dir_all(ext_dir.join(&e.folder));
                        ext_entries.retain(|x| !ext::entry_matches(x, &e.id, &e.folder));
                        disabled.retain(|d| d != &e.id);
                        let _ = patch_settings(serde_json::json!({
                            "extensions": ext_entries, "disabled_extensions": disabled
                        }));
                        let gone: Vec<_> = popup_ext.iter().filter(|(_, x)| *x == e.id).map(|(w, _)| *w).collect();
                        popups.retain(|(w, _)| !gone.contains(&w.id()));
                        popup_ext.retain(|(_, x)| *x != e.id);
                        manage_status = format!("Removed {}", e.name);
                        #[cfg(target_os = "linux")]
                        {
                            crate::extlinux::set_exts(&ext_dir, &exts);
                            reload_ext_tabs(&tabs);
                            let c = Ctx {
                                cfg: &cfg,
                                proxy: &proxy,
                                internal: &internal,
                            };
                            bg_views = start_backgrounds(&mut web, &window, &c, std::mem::take(&mut bg_views));
                        }
                        render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                        render_manage(&manage, &exts, &manage_status);
                        render_set_exts(&set_view, &exts, &manage_status);
                    }
                }
                Action::ExtStore(id) => {
                    if let Some(u) = exts.iter().find(|e| e.id == id).and_then(|e| e.store.clone()) {
                        open_external(&u);
                    }
                }
                Action::ExtFolder(id) => {
                    if let Some(e) = exts.iter().find(|e| e.id == id) {
                        open_external(&ext_dir.join(&e.folder).display().to_string());
                    }
                }
                Action::ExtMenu(id) => {
                    if let Some(e) = exts.iter().find(|e| e.id == id) {
                        // Forget the previous right-click menu's items.
                        for old in ext_menu_ids.drain(..) {
                            actions.remove(&old);
                        }
                        let m = Menu::new();
                        let title = MenuItem::new(&e.name, false, None);
                        let open = MenuItem::new("Open", e.enabled && (e.popup.is_some() || e.options.is_some()), None);
                        let opts = MenuItem::new("Options", e.enabled && e.options.is_some(), None);
                        let toggle = CheckMenuItem::new("Enabled", true, e.enabled, None);
                        let shown = !HIDDEN_EXTS.lock().unwrap_or_else(|e| e.into_inner()).contains(&id);
                        let pin_it = CheckMenuItem::new("Show on toolbar", true, shown, None);
                        let remove = MenuItem::new("Remove extension", true, None);
                        let store = MenuItem::new("Open in Chrome Web Store", e.store.is_some(), None);
                        let folder = MenuItem::new("Show extension folder", true, None);
                        let manage_it = MenuItem::new("Manage extensions…", true, None);
                        for (it, a) in [
                            (open.id(), Action::ExtPopup(id.clone())),
                            (opts.id(), Action::ExtOptions(id.clone())),
                            (toggle.id(), Action::ExtToggle(id.clone())),
                            (pin_it.id(), Action::ExtPin(id.clone())),
                            (remove.id(), Action::ExtRemove(id.clone())),
                            (store.id(), Action::ExtStore(id.clone())),
                            (folder.id(), Action::ExtFolder(id.clone())),
                            (manage_it.id(), Action::Manage),
                        ] {
                            ext_menu_ids.push(it.clone());
                            actions.insert(it.clone(), a);
                        }
                        let (x1, x2, x3) = (
                            PredefinedMenuItem::separator(),
                            PredefinedMenuItem::separator(),
                            PredefinedMenuItem::separator(),
                        );
                        let _ = m.append_items(&[
                            &title, &x1, &open, &opts, &toggle, &pin_it, &x2, &store, &folder, &remove, &x3, &manage_it,
                        ]);
                        show_menu(&m, &window, None);
                    }
                }
                Action::ExtPin(id) => {
                    let hidden = {
                        let mut h = HIDDEN_EXTS.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(i) = h.iter().position(|x| *x == id) {
                            h.remove(i);
                        } else {
                            h.push(id.clone());
                        }
                        h.clone()
                    };
                    let _ = patch_settings(serde_json::json!({ "hidden_extensions": hidden }));
                    render(&bar, &window, &cfg, &tabs, active, pinned, &exts);
                    render_set_exts(&set_view, &exts, &manage_status);
                }
                Action::WebStore => {
                    let _ = proxy.send_event(UserEvent::NewTab("https://chromewebstore.google.com/".into(), None));
                }
                Action::ExtsMenu => {
                    for old in ext_menu_ids.drain(..) {
                        actions.remove(&old);
                    }
                    let m = Menu::new();
                    let hidden = HIDDEN_EXTS.lock().unwrap_or_else(|e| e.into_inner()).clone();
                    let mut items: Vec<Box<dyn tray_icon::menu::IsMenuItem>> = vec![];
                    if exts.is_empty() {
                        items.push(Box::new(MenuItem::new("No extensions yet", false, None)));
                    }
                    for e in &exts {
                        let sub = Submenu::new(
                            format!("{}{}", e.name, if e.enabled { "" } else { "  (off)" }),
                            true,
                        );
                        let open = MenuItem::new("Open", e.enabled && (e.popup.is_some() || e.options.is_some()), None);
                        let opts = MenuItem::new("Options", e.enabled && e.options.is_some(), None);
                        let pin_it = CheckMenuItem::new("Show on toolbar", true, !hidden.contains(&e.id), None);
                        let toggle = CheckMenuItem::new("Enabled", true, e.enabled, None);
                        let remove = MenuItem::new("Remove", true, None);
                        for (it, a) in [
                            (open.id(), Action::ExtPopup(e.id.clone())),
                            (opts.id(), Action::ExtOptions(e.id.clone())),
                            (pin_it.id(), Action::ExtPin(e.id.clone())),
                            (toggle.id(), Action::ExtToggle(e.id.clone())),
                            (remove.id(), Action::ExtRemove(e.id.clone())),
                        ] {
                            ext_menu_ids.push(it.clone());
                            actions.insert(it.clone(), a);
                        }
                        let sep = PredefinedMenuItem::separator();
                        let _ = sub.append_items(&[&open, &opts, &pin_it, &toggle, &sep, &remove]);
                        items.push(Box::new(sub));
                    }
                    items.push(Box::new(PredefinedMenuItem::separator()));
                    let store = MenuItem::new("Chrome Web Store…", true, None);
                    let manage_it = MenuItem::new("Manage extensions…", true, None);
                    ext_menu_ids.push(store.id().clone());
                    actions.insert(store.id().clone(), Action::WebStore);
                    ext_menu_ids.push(manage_it.id().clone());
                    actions.insert(manage_it.id().clone(), Action::Manage);
                    items.push(Box::new(store));
                    items.push(Box::new(manage_it));
                    let refs: Vec<&dyn tray_icon::menu::IsMenuItem> = items.iter().map(|b| b.as_ref()).collect();
                    let _ = m.append_items(&refs);
                    show_menu(&m, &window, None);
                }
                Action::Manage => {
                    if let Some((w, _)) = &manage {
                        w.set_visible(true);
                        w.set_focus();
                    } else {
                        let (pw, ph) = (640.0, 560.0);
                        let scale = window.scale_factor();
                        let wpos = window.outer_position().unwrap_or_default().to_logical::<f64>(scale);
                        let (ww, wh) = win_size(&window);
                        if let Ok(mw) = WindowBuilder::new()
                            .with_title(format!("{} — Extensions", cfg.name))
                            .with_inner_size(LogicalSize::new(pw, ph))
                            .with_position(LogicalPosition::new(
                                wpos.x + ((ww - pw) / 2.0).max(0.0),
                                wpos.y + ((wh - ph) / 2.0).max(0.0),
                            ))
                            .with_always_on_top(pinned)
                            .build(target)
                        {
                            let c = Ctx { cfg: &cfg, proxy: &proxy, internal: &internal };
                            let p = proxy.clone();
                            let b = base_builder(&mut web, &c)
                                .with_html(MANAGE_HTML)
                                .with_bounds(rect(0.0, 0.0, pw, ph))
                                .with_ipc_handler(move |req| {
                                    let _ = p.send_event(UserEvent::Ipc { tab: None, msg: req.body().clone() });
                                });
                            if let Ok(v) = build_child(b, &mw) {
                                manage = Some((mw, v));
                            }
                        }
                    }
                }
                Action::Autostart => {
                        set_autostart(&cfg.name, !autostart_enabled(&cfg.name), background);
                        m_auto.set_checked(autostart_enabled(&cfg.name));
                    }
                    Action::Shortcut => {
                        if let Ok(exe) = std::env::current_exe() {
                            crate::pack::create_shortcut(&exe, &cfg.name);
                        }
                    }
                    Action::NotificationPreview => {
                        if !locked {
                            if let Some(t) = tabs.get(active) {
                                let _ = t.view.evaluate_script("window.__rpViolaPreview && window.__rpViolaPreview().then(console.info)");
                            }
                        }
                    }
                    Action::Notifications => {
                        if !locked {
                            if let Some(t) = tabs.get(active) {
                                #[cfg(windows)]
                                if let Err(e) = crate::permissions::notification_settings(&t.view) {
                                    applog(&format!("notification settings: {e}"));
                                }
                                #[cfg(target_os = "linux")]
                                {
                                    let mut profile = data_dir.join("profile");
                                    if t.account > 0 { profile = profile.join(format!("account{}", t.account)); }
                                    match crate::permissions::notification_settings(&t.view, &profile) {
                                        Ok(true) => restart(),
                                        Ok(false) => (),
                                        Err(e) => applog(&format!("notification settings: {e}")),
                                    }
                                }
                            }
                        }
                    }
                    Action::SettingsJson => open_settings(settings.as_deref()),
                    Action::Settings => {
                        if locked {
                            settings_pending = true; // opens right after the PIN
                        } else {
                            let (lw, lh) = win_size(&window);
                            place(&set_view, rect(0.0, 0.0, lw, lh));
                            for t in &tabs {
                                vis(&t.view, false);
                            }
                            vis(&set_view, true);
                            raise(&set_view);
                            let _ = set_view.focus();
                            let _ = set_view.evaluate_script("send('s_ready')");
                        }
                    }
                    Action::Folder => open_external(&app_dir),
                    Action::ClearData => {
                        let _ = std::fs::write(data_dir.join(".clear"), b"1");
                        restart();
                    }
                    Action::Lock => {
                        if pin.is_some() {
                            locked = true;
                            LOCKED.store(true, std::sync::atomic::Ordering::Relaxed);
                            window.set_title(&cfg.name);
                            for t in &tabs {
                                vis(&t.view, false);
                            }
                            if let Some(b) = &bar {
                                vis(&b, false);
                            }
                            for (w, _) in &popups {
                                w.set_visible(false);
                            }
                            vis(&set_view, false);
                            let (lw, lh) = win_size(&window);
                            place(&lock_view, rect(0.0, 0.0, lw, lh));
                            vis(&lock_view, true);
                            raise(&lock_view);
                            let _ = lock_view.focus();
                            let _ = lock_view.evaluate_script(&format!(
                                "pinLen={pin_len};show('unlock',true,{lock_timeout},{})",
                                serde_json::to_string(&cfg.name).unwrap_or_default()
                            ));
                        } else {
                            todo_lock_settings(&lock_view, &window, &cfg.name, false, lock_timeout);
                        }
                    }
                    Action::LockSettings => {
                        if !locked {
                            todo_lock_settings(&lock_view, &window, &cfg.name, pin.is_some(), lock_timeout);
                        }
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

/// The Extensions card of the in-app Settings screen.
fn render_set_exts(set_view: &WebView, exts: &[ExtInfo], status: &str) {
    let st = serde_json::json!({ "exts": exts, "status": status });
    let _ = set_view.evaluate_script(&format!("window.exts&&exts({st})"));
}

fn render_manage(manage: &Option<(Window, WebView)>, exts: &[ExtInfo], status: &str) {
    if let Some((_, v)) = manage {
        let st = serde_json::json!({ "exts": exts, "status": status });
        let _ = v.evaluate_script(&format!("render({st})"));
    }
}

const MANAGE_HTML: &str = r##"<!doctype html><html><head><meta charset="utf-8"><style>
:root{--bg:#f6f7f9;--card:#fff;--tx:#1f1f1f;--mut:#667;--line:#e3e5e8;--acc:#e2862a;--err:#d93025;--ok:#188038}
@media (prefers-color-scheme:dark){:root{--bg:#1b1c1f;--card:#26272b;--tx:#e8eaed;--mut:#9aa0a6;--line:#36373b}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--tx);font:13.5px "Segoe UI",system-ui,sans-serif}
.wrap{padding:18px}h2{margin:0 0 12px;font-size:17px}
.add{display:flex;gap:8px;margin-bottom:6px}
input{flex:1;padding:9px 11px;border-radius:8px;border:1px solid var(--line);background:var(--card);color:var(--tx);font:inherit;outline:none}
input:focus{border-color:var(--acc)}
button{font:inherit;padding:7px 12px;border-radius:8px;border:1px solid var(--line);background:var(--card);color:var(--tx);cursor:pointer}
button:hover{border-color:var(--acc)}.primary{background:var(--acc);border-color:var(--acc);color:#111;font-weight:600}
.status{min-height:20px;margin:4px 0 12px;color:var(--mut);font-size:12.5px}
.ext{display:flex;align-items:center;gap:12px;padding:12px;border:1px solid var(--line);background:var(--card);border-radius:12px;margin-bottom:8px}
.ext img{width:32px;height:32px}.ico{width:32px;height:32px;display:grid;place-items:center;font-size:22px}
.meta{flex:1;min-width:0}.name{font-weight:600}.id{font-size:11px;color:var(--mut);overflow:hidden;text-overflow:ellipsis;white-space:nowrap}
.ext.off img{filter:grayscale(1);opacity:.45}.btns{display:flex;gap:6px}
.sw{position:relative;width:38px;height:22px;flex:none;cursor:pointer}
.sw input{display:none}.sl{position:absolute;inset:0;background:#9aa0a6;border-radius:22px;transition:.15s}
.sl:before{content:"";position:absolute;width:16px;height:16px;left:3px;top:3px;background:#fff;border-radius:50%;transition:.15s}
.sw input:checked+.sl{background:var(--acc)}.sw input:checked+.sl:before{transform:translateX(16px)}
.empty{color:var(--mut);text-align:center;padding:30px}
</style></head><body><div class="wrap">
<h2>🧩 Extensions</h2>
<div class="add"><input id="link" placeholder="Paste Chrome Web Store link or extension id, then Add"><button class="primary" id="add">Add</button></div>
<div class="status" id="status"></div>
<div id="list"></div>
</div><script>
const send = m => window.ipc.postMessage(m), $ = id => document.getElementById(id);
const esc = s => (s||'').replace(/[&<>"]/g, c => ({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;'}[c]));
function render(s) {
  $('status').textContent = s.status || '';
  $('status').style.color = (s.status||'').startsWith('✖') ? 'var(--err)' : (s.status||'').startsWith('✔') ? 'var(--ok)' : '';
  $('list').innerHTML = s.exts.length ? s.exts.map(e => `<div class="ext ${e.enabled?'':'off'}">
    ${e.icon ? `<img src="${e.icon}">` : '<div class="ico">🧩</div>'}
    <div class="meta"><div class="name">${esc(e.name)}</div><div class="id">${esc(e.rt_id || e.id)}</div></div>
    <div class="btns">
      ${(e.popup||e.options) ? `<button data-a="open" data-id="${e.id}" ${e.enabled?'':'disabled'}>Open</button>` : ''}
      ${e.options ? `<button data-a="options" data-id="${e.id}" ${e.enabled?'':'disabled'}>Options</button>` : ''}
      ${e.store ? `<button data-a="store" data-id="${e.id}" title="Chrome Web Store">↗</button>` : ''}
      <button data-a="folder" data-id="${e.id}" title="Show folder">📁</button>
      <button data-a="remove" data-id="${e.id}" title="Remove">🗑</button>
    </div>
    <label class="sw" title="Enable / disable"><input type="checkbox" data-t="${e.id}" ${e.enabled?'checked':''}><span class="sl"></span></label>
  </div>`).join('') : '<div class="empty">No extensions yet — paste a Chrome Web Store link above.</div>';
}
document.addEventListener('click', e => {
  const b = e.target.closest('button[data-a]'); if (b) send('m_' + b.dataset.a + ':' + b.dataset.id);
});
document.addEventListener('change', e => { if (e.target.dataset.t) send('m_toggle:' + e.target.dataset.t); });
$('add').onclick = () => { const v = $('link').value.trim(); if (v) { send('m_add:' + v); $('link').value = ''; } };
$('link').addEventListener('keydown', e => { if (e.key === 'Enter') $('add').click(); });
send('m_ready');
</script></body></html>"##;

/// Show the PIN settings screen (set / change / remove PIN, timeout).
fn todo_lock_settings(
    lock_view: &WebView,
    window: &Window,
    name: &str,
    has_pin: bool,
    timeout: u64,
) {
    let (lw, lh) = win_size(window);
    place(&lock_view, rect(0.0, 0.0, lw, lh));
    vis(&lock_view, true);
    raise(lock_view);
    let _ = lock_view.focus();
    let _ = lock_view.evaluate_script(&format!(
        "show('set',{has_pin},{timeout},{})",
        serde_json::to_string(name).unwrap_or_default()
    ));
}

const APP_SETTINGS_HTML: &str = include_str!("app_settings.html");

const LOCK_HTML: &str = r##"<!doctype html><html><head><meta charset="utf-8"><style>
:root{--bg:#15171b;--card:#1e2127;--tx:#e9ebf0;--mut:#8d95a6;--line:#2c313a;--acc:#f08a2c;--err:#ff6b62;--ok:#3fb950}
@media (prefers-color-scheme:light){:root{--bg:#eef0f3;--card:#fff;--tx:#1d1f23;--mut:#666d7a;--line:#d9dce2}}
*{box-sizing:border-box}html,body{margin:0;height:100%;background:var(--bg);color:var(--tx);font:14px "Segoe UI",system-ui,sans-serif;user-select:none}
.w{height:100%;display:grid;place-items:center}
.c{width:min(360px,90vw);background:var(--card);border:1px solid var(--line);border-radius:16px;padding:28px;box-shadow:0 10px 40px rgba(0,0,0,.25);text-align:center}
.ic{width:52px;height:52px;margin:0 auto 12px;border-radius:14px;display:grid;place-items:center;background:var(--bg);color:var(--acc)}
h2{margin:0 0 4px;font-size:18px}p{margin:0 0 18px;color:var(--mut);font-size:13px}
input,select{width:100%;padding:11px 12px;border-radius:10px;border:1px solid var(--line);background:var(--bg);color:var(--tx);font:inherit;outline:none;margin-bottom:10px;text-align:center;letter-spacing:.2em}
select{letter-spacing:0;text-align:left}input:focus,select:focus{border-color:var(--acc)}
input::-ms-reveal,input::-ms-clear{display:none}
.pw{position:relative}.pw input{padding-right:44px;padding-left:44px}
.eye{position:absolute;right:6px;top:5px;width:34px;height:32px;margin:0;padding:0;border:0;border-radius:8px;background:transparent;color:var(--mut);display:grid;place-items:center;cursor:pointer}
.eye:hover{background:var(--card);color:var(--tx)}
label{display:block;text-align:left;font-size:12px;color:var(--mut);margin:4px 0 5px}
button{width:100%;padding:11px;border-radius:10px;border:1px solid var(--line);background:var(--bg);color:var(--tx);font:inherit;cursor:pointer;margin-top:6px}
button.p{background:var(--acc);border-color:var(--acc);color:#141414;font-weight:600}button:disabled{opacity:.5}
.msg{min-height:18px;font-size:12.5px;margin-top:8px}.err{color:var(--err)}.ok{color:var(--ok)}
.hide{display:none}.shake{animation:s .3s}@keyframes s{25%{transform:translateX(-6px)}75%{transform:translateX(6px)}}
</style></head><body><div class="w"><div class="c" id="c">
<div class="ic"><svg viewBox="0 0 24 24" width="26" height="26" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="11" width="16" height="10" rx="2"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg></div>
<div id="unlock"><h2 id="un">Locked</h2><p>Enter your PIN to unlock</p>
  <form id="uf"><div class="pw"><input id="upin" type="password" inputmode="numeric" autocomplete="off" placeholder="PIN"><button type="button" class="eye" id="ueye" title="Show PIN"><svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/></svg></button></div><button class="p" type="submit">Unlock</button></form>
  <div class="msg err" id="umsg"></div></div>
<div id="set" class="hide"><h2>PIN lock</h2><p id="sp">Protect this app with a PIN. Lock any time with Ctrl+Shift+L.</p>
  <form id="sf"><label>New PIN (4+ digits or characters)</label><input id="p1" type="password" autocomplete="off">
  <label>Repeat PIN</label><input id="p2" type="password" autocomplete="off">
  <label>Lock again after unlocking</label><select id="to">
    <option value="5">5 minutes</option><option value="10">10 minutes</option><option value="30">30 minutes</option>
    <option value="60">1 hour</option><option value="1440">1 day</option><option value="7200">5 days</option>
    <option value="43200">30 days</option><option value="0">Never (only at start / Ctrl+Shift+L)</option></select>
  <button class="p" type="submit">Save</button></form>
  <button id="rm" class="hide">Remove PIN</button><button id="cl">Close</button>
  <div class="msg" id="smsg"></div></div>
</div></div><script>
const send = m => window.ipc.postMessage(m), $ = id => document.getElementById(id);
let hasPin = false, pinLen = /*PINLEN*/0;
function show(mode, has, timeout, name) {
  hasPin = has;
  $('unlock').classList.toggle('hide', mode !== 'unlock'); $('set').classList.toggle('hide', mode !== 'set');
  $('un').textContent = (name || 'App') + ' is locked';
  $('umsg').textContent = ''; $('smsg').textContent = ''; $('upin').value = $('p1').value = $('p2').value = '';
  $('to').value = String(timeout); if (!$('to').value) $('to').value = '30';
  $('rm').classList.toggle('hide', !has);
  $('sp').textContent = has ? 'Change the PIN (leave empty to keep it) or the lock time.' : 'Protect this app with a PIN. Lock any time with Ctrl+Shift+L.';
  setTimeout(() => (mode === 'unlock' ? $('upin') : $('p1')).focus(), 50);
}
function bad(n) {
  const c = $('c'); c.classList.remove('shake'); void c.offsetWidth; c.classList.add('shake');
  $('upin').value = ''; const wait = n >= 5 ? Math.min(30, (n - 4) * 5) : 0;
  $('umsg').textContent = wait ? `Wrong PIN — wait ${wait}s` : 'Wrong PIN';
  if (wait) { $('upin').disabled = true; setTimeout(() => { $('upin').disabled = false; $('upin').focus(); $('umsg').textContent = ''; }, wait * 1000); }
  else $('upin').focus();
}
function saved() { $('smsg').className = 'msg ok'; $('smsg').textContent = '✔ Saved'; setTimeout(() => send('l_close'), 700); }
$('ueye').onclick = () => {
  const i = $('upin'), show = i.type === 'password';
  i.type = show ? 'text' : 'password';
  $('ueye').innerHTML = show ? '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3l18 18M10.6 5.1A10 10 0 0 1 12 5c6.5 0 10 7 10 7a17 17 0 0 1-3.2 4.2M6.6 6.6A17 17 0 0 0 2 12s3.5 7 10 7a9.7 9.7 0 0 0 4.4-1"/><path d="M9.9 9.9a3 3 0 0 0 4.2 4.2"/></svg>' : '<svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z"/><circle cx="12" cy="12" r="3"/></svg>';
  $('ueye').title = show ? 'Hide PIN' : 'Show PIN'; i.focus();
};
// PIN complete → unlock without pressing Enter (length saved with the PIN).
$('upin').addEventListener('input', () => { const v = $('upin').value.trim(); if (pinLen > 0 && v.length === pinLen) send('unlock:' + v); });
$('uf').onsubmit = e => { e.preventDefault(); const v = $('upin').value.trim(); if (v) send('unlock:' + v); };
$('sf').onsubmit = e => {
  e.preventDefault(); const a = $('p1').value.trim(), b = $('p2').value.trim(); $('smsg').className = 'msg err';
  if (!a && !hasPin) return $('smsg').textContent = 'Enter a PIN';
  if (a && a.length < 4) return $('smsg').textContent = 'At least 4 characters';
  if (a !== b) return $('smsg').textContent = 'PINs do not match';
  send('setpin:' + JSON.stringify({ pin: a, timeout: parseInt($('to').value) }));
};
$('rm').onclick = () => send('removepin');
$('cl').onclick = () => send('l_close');
document.addEventListener('keydown', e => { if (e.key === 'Escape' && !$('set').classList.contains('hide')) send('l_close'); });
send('l_ready');
</script></body></html>"##;

fn layout(window: &Window, tabs: &[Tab], bar: &Option<WebView>, top: f64) {
    let (w, h) = win_size(window);
    #[cfg(target_os = "linux")]
    if std::env::var_os("RUSTPAKE_TRACE").is_some() {
        use gtk::prelude::*;
        use tao::platform::unix::WindowExtUnix;
        fn dump(wd: &gtk::Widget, d: usize) {
            let a = wd.allocation();
            eprintln!(
                "{}{} {}x{}+{}+{} vis={}",
                "  ".repeat(d),
                wd.type_().name(),
                a.width(),
                a.height(),
                a.x(),
                a.y(),
                wd.is_visible()
            );
            if let Some(c) = wd.downcast_ref::<gtk::Container>() {
                for ch in c.children() {
                    dump(&ch, d + 1);
                }
            }
        }
        eprintln!("layout win {w}x{h}");
        dump(window.gtk_window().upcast_ref(), 0);
    }
    if let Some(b) = bar {
        if hover_mode() {
            place(&b, pill_rect(w));
        } else {
            vis(&b, top > 0.0);
            place(&b, rect(0.0, 0.0, w, bar_height()));
        }
    }
    for t in tabs {
        place(&t.view, rect(0.0, top, w, h - top));
    }
}

fn activate(tabs: &[Tab], i: usize) {
    for (j, t) in tabs.iter().enumerate() {
        vis(&t.view, j == i);
    }
    if let Some(t) = tabs.get(i) {
        t.seen.set(std::time::Instant::now());
        if t.asleep.replace(false) {
            let _ = t.view.load_url(&t.url);
        }
        let _ = t.view.focus();
    }
}

/// Put background tabs unused for `minutes` to sleep: their page is unloaded (Linux: the web
/// process is ended, freeing all of its memory). Tabs playing sound stay awake.
fn sleep_idle_tabs(tabs: &[Tab], active: usize, minutes: u64) {
    if minutes == 0 {
        return;
    }
    for (i, t) in tabs.iter().enumerate() {
        if i == active || t.asleep.get() || t.seen.get().elapsed().as_secs() < minutes * 60 {
            continue;
        }
        // Viola's Web Push fallback runs while the app is open, including background tabs.
        if host_of(&t.url).as_deref() == Some("workspace.violakrd.com") {
            continue;
        }
        #[cfg(target_os = "linux")]
        {
            use webkit2gtk::WebViewExt;
            use wry::WebViewExtUnix;
            let wv = t.view.webview();
            if wv.is_playing_audio() {
                continue;
            }
            t.asleep.set(true);
            wv.terminate_web_process();
            applog(&format!("tab asleep: {}", t.url));
        }
        // Windows: WebView2 can't tell if a tab plays sound through wry → leave it.
        #[cfg(not(target_os = "linux"))]
        let _ = t;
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
    if TAB_COUNT.swap(tabs.len(), std::sync::atomic::Ordering::Relaxed) != tabs.len()
        && hover_mode()
    {
        if let Some(b) = bar {
            place(&b, pill_rect(win_size(window).0));
        }
    }
    #[cfg(target_os = "linux")]
    if let Some(t) = tabs.get(active) {
        use wry::WebViewExtUnix;
        crate::extlinux::set_active(&t.view.webview(), &t.url, &t.title, &t.icon);
    }
    if let Some(b) = bar {
        let st = serde_json::json!({
            "tabs_enabled": cfg.tabs,
            "multi": cfg.multi_account,
            "pinned": pinned,
            "tabs": tabs.iter().enumerate().map(|(i, t)| serde_json::json!({
                "id": t.id, "title": t.title, "icon": t.icon, "url": t.url, "active": i == active, "account": t.account
            })).collect::<Vec<_>>(),
            "exts": exts,
            "hidden": *HIDDEN_EXTS.lock().unwrap_or_else(|e| e.into_inner()),
        });
        let js = format!("render({st})");
        // Re-rendering the bar replaces its DOM (eats clicks) — only do it when something changed.
        let mut last = BAR_LAST.lock().unwrap_or_else(|e| e.into_inner());
        if *last != js {
            let _ = b.evaluate_script(&js);
            *last = js;
        }
    }
    if LOCKED.load(std::sync::atomic::Ordering::Relaxed) {
        window.set_title(&cfg.name);
    } else if let Some(t) = tabs.get(active) {
        window.set_title(if t.title.is_empty() {
            &cfg.name
        } else {
            &t.title
        });
    }
}

static TAB_COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
/// Last toolbar state sent to the bar (cleared when the bar (re)loads).
static BAR_LAST: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
/// PIN lock active: the window title must not show the page title.
static LOCKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static SESSION_LAST: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());

fn save_session(file: &Path, cfg: &AppConfig, tabs: &[Tab], active: usize) {
    if cfg.tabs {
        let s = Session {
            tabs: tabs.iter().map(|t| t.url.clone()).collect(),
            active,
            accounts: tabs.iter().map(|t| t.account).collect(),
        };
        if let Ok(b) = serde_json::to_vec(&s) {
            let mut last = SESSION_LAST.lock().unwrap_or_else(|e| e.into_inner());
            if *last != b && std::fs::write(file, &b).is_ok() {
                *last = b;
            }
        }
    }
}

fn save_window(file: &Path, w: &Window, zoom: f64) {
    let mut s = std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice::<WindowState>(&b).ok())
        .unwrap_or_default();
    s.zoom = zoom;
    // Minimized / hidden-in-tray / fullscreen windows report a misleading maximized flag and
    // geometry — keep the last good values and only update the zoom.
    let reliable = w.is_visible() && !w.is_minimized() && w.fullscreen().is_none();
    let maximized = if reliable {
        w.is_maximized()
    } else {
        s.maximized
    };
    s.maximized = maximized;
    if reliable && !maximized {
        if let Ok(p) = w.outer_position() {
            if p.x > -10000 && p.y > -10000 {
                s.x = p.x;
                s.y = p.y;
            }
        }
        // Linux: inner_size includes CSD on Wayland; restoring it would grow the window every
        // launch — save the content size instead.
        #[cfg(target_os = "linux")]
        let sz: PhysicalSize<u32> = {
            let (cw, ch) = win_size(w);
            LogicalSize::new(cw, ch).to_physical(w.scale_factor())
        };
        #[cfg(not(target_os = "linux"))]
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
