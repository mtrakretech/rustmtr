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
    /// PNG bytes of the window/tray icon.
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
            icon_png: None,
        }
    }
}

impl AppConfig {
    /// Folder that holds the WebView2 profile (cookies, localStorage, IndexedDB) and window state.
    /// `%LOCALAPPDATA%\rustpake\<name>` — survives reboots and app updates.
    pub fn data_dir(&self) -> PathBuf {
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

pub fn read_embedded() -> Option<AppConfig> {
    let exe = std::env::current_exe().ok()?;
    let bytes = std::fs::read(exe).ok()?;
    let (_, payload) = split_payload(&bytes);
    serde_json::from_slice(payload?).ok()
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
    fn no_payload() {
        assert!(split_payload(b"MZ plain exe without trailer").1.is_none());
    }
}
