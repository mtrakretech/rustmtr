use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Trailer appended to a packed exe: `[json][u64 LE length][MAGIC]`.
pub const MAGIC: &[u8; 8] = b"RPAKE01\0";

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct AppConfig {
    pub name: String,
    pub url: String,
    pub width: u32,
    pub height: u32,
    pub min_width: u32,
    pub min_height: u32,
    pub resizable: bool,
    pub maximized: bool,
    pub fullscreen: bool,
    pub always_on_top: bool,
    /// Minimize to the system tray instead of quitting when the window is closed.
    pub tray: bool,
    /// Keep a background browser process after closing the window. None enables it for Viola.
    pub background_notifications: Option<bool>,
    /// Start hidden in the tray (useful with Windows autostart).
    pub start_hidden: bool,
    pub devtools: bool,
    pub user_agent: Option<String>,
    pub inject_css: Option<String>,
    pub inject_js: Option<String>,
    /// Zoom factor (1.0 = 100%).
    pub zoom: f64,
    /// Open links to other domains in the default browser.
    pub external_links: bool,
    /// Extra hosts treated as "internal" (stay inside the app).
    pub allow_hosts: Vec<String>,
    /// Single instance: a second launch focuses the running window.
    pub single_instance: bool,
    pub disable_context_menu: bool,
    /// Chrome Web Store links / extension IDs / local paths (unpacked folder, .crx or .zip).
    pub extensions: Vec<String>,
    /// Extension ids that are installed but switched off (tray / ⋮ menu toggles this).
    pub disabled_extensions: Vec<String>,
    /// Extension ids kept off the toolbar (still in the 🧩 menu).
    pub hidden_extensions: Vec<String>,
    /// Keep the browser profile, logins and extensions in `data\` next to the exe (default).
    /// Copying the app folder to another PC then carries everything.
    pub portable: bool,
    /// Use the shared extension library `<root>\\_extensions` (one copy for all apps;
    /// each app chooses which ones it uses via `extensions`). false = private copy in data\\.
    pub shared_extensions: bool,
    /// rustpake version that built this exe (used to offer updates).
    pub built_with: String,
    /// Top bar with tabs, extension buttons, pin and menu.
    pub toolbar: bool,
    /// Allow several tabs in one window (tab group).
    pub tabs: bool,
    /// Page opened by ＋ / Ctrl+T. Empty = `url`.
    pub new_tab_url: Option<String>,
    /// Tabs opened on first launch (tab group). Empty = just `url`.
    pub tab_urls: Vec<String>,
    /// Reopen the tabs that were open last time.
    pub restore_tabs: bool,
    /// Unload a background tab after this many minutes unused (0 = never). Frees its memory;
    /// it reloads when you open it again. Tabs playing sound are kept.
    pub sleep_tabs_after: u64,
    /// Extra size factor for the top bar (1.0 = Chrome-like 40px; Windows DPI scaling is applied on top).
    pub toolbar_scale: f64,
    /// "hover": floating controls that appear at the top edge (default), "bar": fixed top bar.
    pub toolbar_style: String,
    /// Open the window centred on the screen every launch (size is still remembered).
    pub center: bool,
    /// Allow tabs signed in to another account (separate cookies / login per account tab).
    pub multi_account: bool,
    /// PIN lock: sha256 of the PIN (see `pin_hash`). None = no lock.
    pub lock_pin: Option<String>,
    /// Number of characters in the PIN (0 = unknown): the lock screen unlocks as soon as it is typed.
    pub lock_pin_len: usize,
    /// Lock again this many minutes after unlocking. 0 = never (only on start / Ctrl+Shift+L).
    pub lock_timeout: u64,
    /// Keyboard shortcut overrides: action → "Ctrl+T / Ctrl+N" ("" = no shortcut). See runtime::KEYS.
    pub shortcuts: std::collections::BTreeMap<String, String>,
    /// PNG bytes of the window/tray icon (embedded only, never written to the JSON).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon_png: Option<Vec<u8>>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            name: "App".into(),
            url: "https://example.com".into(),
            width: 1200,
            height: 800,
            min_width: 400,
            min_height: 300,
            resizable: true,
            maximized: false,
            fullscreen: false,
            always_on_top: false,
            tray: false,
            background_notifications: None,
            start_hidden: false,
            devtools: false,
            user_agent: None,
            inject_css: None,
            inject_js: None,
            zoom: 1.0,
            external_links: true,
            allow_hosts: vec![],
            single_instance: true,
            disable_context_menu: false,
            extensions: vec![],
            disabled_extensions: vec![],
            sleep_tabs_after: 10,
            hidden_extensions: vec![],
            portable: true,
            shared_extensions: true,
            built_with: String::new(),
            toolbar: true,
            tabs: true,
            new_tab_url: None,
            tab_urls: vec![],
            restore_tabs: true,
            toolbar_scale: 1.0,
            toolbar_style: "hover".into(),
            center: true,
            multi_account: true,
            lock_pin: None,
            lock_pin_len: 0,
            lock_timeout: 30,
            shortcuts: Default::default(),
            icon_png: None,
        }
    }
}

impl AppConfig {
    pub fn background_notifications(&self) -> bool {
        self.background_notifications.unwrap_or_else(|| {
            self.url.starts_with("https://workspace.violakrd.com/")
                || self.url == "https://workspace.violakrd.com"
        })
    }

    /// Folder that holds the WebView2 profile (cookies, localStorage, IndexedDB) and window state.
    /// `%LOCALAPPDATA%\rustpake\<name>` — survives reboots and app updates.
    pub fn data_dir(&self) -> PathBuf {
        if self.portable {
            if let Some(dir) = exe_path().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
                return dir.join("data");
            }
        }
        let safe: String = self
            .name
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        dirs::data_local_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("rustpake")
            .join(safe)
    }
}

/// Stored form of a lock PIN (never the PIN itself).
pub fn pin_hash(pin: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(format!("rustpake-pin:{}", pin.trim()).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Split an exe's bytes into (program, Option<payload json>).
pub fn split_payload(bytes: &[u8]) -> (&[u8], Option<&[u8]>) {
    let n = bytes.len();
    if n < 16 || &bytes[n - 8..] != MAGIC {
        return (bytes, None);
    }
    let len = u64::from_le_bytes(bytes[n - 16..n - 8].try_into().unwrap()) as usize;
    if len > n - 16 {
        return (bytes, None);
    }
    let start = n - 16 - len;
    (&bytes[..start], Some(&bytes[start..n - 16]))
}

fn exe_path() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

/// `<exe dir>\<exe name>.json` — editable settings that override the embedded ones.
pub fn settings_path() -> Option<PathBuf> {
    exe_path().map(|p| p.with_extension("json"))
}

pub const SETTINGS_HELP: &str = "Edit and restart the app (no rebuild). Share the whole app folder (exe + json + data). extensions: Chrome Web Store links or IDs. portable: true keeps login/extensions in data\\ next to the exe. tabs/tab_urls: tab group. always_on_top: pin.";

/// Embedded config with the sidecar JSON (if any) merged on top.
pub fn read_embedded() -> Option<AppConfig> {
    read_app(&exe_path()?)
}

/// Read any rustpake app exe: embedded config + its `<name>.json` on top.
pub fn read_app(exe: &std::path::Path) -> Option<AppConfig> {
    let bytes = std::fs::read(exe).ok()?;
    let (_, payload) = split_payload(&bytes);
    let mut base: serde_json::Value = serde_json::from_slice(payload?).ok()?;
    if let Some(sp) = Some(exe.with_extension("json")) {
        if let Ok(text) = std::fs::read_to_string(&sp) {
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(serde_json::Value::Object(over)) => {
                    if let serde_json::Value::Object(b) = &mut base {
                        for (k, v) in over {
                            if k != "icon_png" && k != "built_with" && !k.starts_with('_') {
                                b.insert(k, v);
                            }
                        }
                    }
                }
                _ => eprintln!("warning: {} is not valid JSON, ignoring", sp.display()),
            }
        }
    }
    match serde_json::from_value::<AppConfig>(base.clone()) {
        Ok(c) => Some(c),
        Err(e) => {
            // One bad value (e.g. null for a number) must not lose the whole settings file:
            // drop the nulls and fall back to the defaults for those fields.
            eprintln!("warning: settings: {e} — ignoring empty values");
            if let serde_json::Value::Object(b) = &mut base {
                b.retain(|_, v| !v.is_null());
            }
            serde_json::from_value(base).ok()
        }
    }
}

impl AppConfig {
    /// Where this app's extensions live (shared library or private).
    pub fn ext_dir(&self) -> PathBuf {
        if self.shared_extensions {
            if let Some(root) = exe_path().and_then(|p| Some(p.parent()?.parent()?.to_path_buf())) {
                return root.join("_extensions");
            }
        }
        self.data_dir().join("extensions")
    }
}

/// Update one or more keys in the settings JSON on disk (keeps the user's other edits).
pub fn patch_settings(patch: serde_json::Value) -> std::io::Result<()> {
    let Some(sp) = settings_path() else {
        return Ok(());
    };
    patch_settings_at(&sp, patch)
}

/// Same, for any app's settings file.
pub fn patch_settings_at(sp: &std::path::Path, patch: serde_json::Value) -> std::io::Result<()> {
    let mut v: serde_json::Value = std::fs::read_to_string(&sp)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let (serde_json::Value::Object(m), serde_json::Value::Object(p)) = (&mut v, patch) {
        for (k, val) in p {
            m.insert(k, val);
        }
    }
    std::fs::write(sp, serde_json::to_string_pretty(&v)?)
}

/// Write the settings JSON next to an exe (used by the packer and on first app launch).
pub fn write_settings(cfg: &AppConfig, path: &std::path::Path) -> std::io::Result<()> {
    let mut v = serde_json::to_value(AppConfig {
        icon_png: None,
        ..cfg.clone()
    })?;
    if let serde_json::Value::Object(m) = &mut v {
        m.insert("_help".into(), SETTINGS_HELP.into());
    }
    std::fs::write(path, serde_json::to_string_pretty(&v)?)
}

pub fn encode_payload(cfg: &AppConfig) -> Vec<u8> {
    let mut out = serde_json::to_vec(cfg).expect("serialize config");
    let len = out.len() as u64;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(MAGIC);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let cfg = AppConfig {
            name: "Telegram".into(),
            url: "https://web.telegram.org/a/".into(),
            ..Default::default()
        };
        let mut exe = b"MZfakeprogram".to_vec();
        exe.extend(encode_payload(&cfg));
        let (prog, payload) = split_payload(&exe);
        assert_eq!(prog, b"MZfakeprogram");
        let back: AppConfig = serde_json::from_slice(payload.unwrap()).unwrap();
        assert_eq!(back.url, cfg.url);
    }

    #[test]
    fn settings_json_has_no_icon_and_roundtrips() {
        let cfg = AppConfig {
            icon_png: Some(vec![1, 2, 3]),
            extensions: vec!["ddkjiahejlhfcafbddmgiahcphecmpfh".into()],
            ..Default::default()
        };
        let dir = std::env::temp_dir().join("rustpake_test.json");
        write_settings(&cfg, &dir).unwrap();
        let text = std::fs::read_to_string(&dir).unwrap();
        assert!(!text.contains("icon_png"));
        let back: AppConfig = serde_json::from_str(&text).unwrap();
        assert_eq!(back.extensions, cfg.extensions);
    }

    #[test]
    fn no_payload() {
        assert!(split_payload(b"MZ plain exe without trailer").1.is_none());
    }

    #[test]
    fn background_notifications_defaults_and_override() {
        let mut cfg = AppConfig::default();
        assert!(!cfg.background_notifications());
        cfg.url = "https://workspace.violakrd.com/".into();
        assert!(cfg.background_notifications());
        cfg.background_notifications = Some(false);
        assert!(!cfg.background_notifications());
        cfg.background_notifications = Some(true);
        cfg.url = "https://example.com".into();
        assert!(cfg.background_notifications());
    }
}
