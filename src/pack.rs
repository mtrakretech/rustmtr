use crate::config::{encode_payload, split_payload, AppConfig};
use std::io::{BufRead, Write};
use std::path::PathBuf;

const HELP: &str = r#"rustpake — turn any URL into a fast desktop app (Rust + WebView2)

USAGE:
    rustpake <URL> [OPTIONS]
    rustpake                     (opens the GUI)

OPTIONS:
    -n, --name <NAME>            App name (default: derived from the domain)
    -i, --icon <FILE>            Icon file (.png/.ico/.jpg/.webp). Default: site favicon
    -o, --out <DIR>              Apps folder (default: C:\mtrrust if it exists, else <user folder>\rustpake).
                                 App goes in <DIR>\<Name>\
        --bulk <FILE>            Create many apps; each line: Name | URL | ext-link ext-link…
        --shortcut               Also create a desktop shortcut
        --no-tabs                Single page, no tabs
        --no-toolbar             Hide the top bar (tabs/extensions/pin/menu)
        --tab <URL>              Extra tab in the tab group (repeatable)
        --not-portable           Keep login data in %LOCALAPPDATA% instead of the app folder
    -W, --width <PX>             Window width  (default 1200)
    -H, --height <PX>            Window height (default 800)
        --min-width <PX>         Minimum width  (default 400)
        --min-height <PX>        Minimum height (default 300)
        --maximized              Start maximized
        --fullscreen             Start fullscreen
        --always-on-top          Keep window above others
        --no-resize              Fixed-size window
        --tray                   Close button hides to system tray
        --background-notifications Keep notifications running after closing the window
        --no-background-notifications Disable background notification mode
        --start-hidden           Start hidden in tray (implies --tray)
        --user-agent <UA>        Custom user agent
        --inject-css <FILE>      CSS file injected into every page
        --inject-js <FILE>       JS file injected into every page
        --zoom <FACTOR>          Page zoom, e.g. 1.25
        --allow-host <HOST>      Extra host kept inside the app (repeatable)
        --no-external-links      Open every link inside the app
        --multi-instance         Allow more than one window/process
        --no-context-menu        Disable right-click menu
        --devtools               Enable DevTools (Ctrl+Shift+I)
        --center                 Always open centred on the screen
        --no-multi-account       Hide "New tab with another account"
        --pin <PIN>              Lock the app with a PIN (Ctrl+Shift+L locks it)
        --lock-timeout <MIN>     Lock again N minutes after unlocking (0 = never, default 30)
    -e, --extension <LINK|ID>    Chrome Web Store link/id or local path (repeatable)
        --portable               Keep login data next to the exe (copy = carry login)
        --cli                    Text-mode interactive packer (no GUI)
        --update <EXE>           Rebuild an existing app with this version (keeps login/settings)
    -h, --help                   Show this help
    -V, --version                Show version

EXAMPLE:
    rustpake https://web.telegram.org/a/ --name Telegram --tray

IN-APP SHORTCUTS:
    F5 / Ctrl+R reload · F11 fullscreen · Ctrl+= / Ctrl+- / Ctrl+0 zoom
    Alt+Left / Alt+Right back/forward · Ctrl+Shift+I devtools (if enabled)
"#;

pub fn cli() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        return crate::gui::run().or_else(|e| {
            eprintln!("GUI failed ({e}), falling back to text mode");
            interactive()
        });
    }
    if args.len() == 1 && args[0] == "--cli" {
        return interactive();
    }
    let mut cfg = AppConfig::default();
    let mut url: Option<String> = None;
    let mut name: Option<String> = None;
    let mut icon: Option<PathBuf> = None;
    let mut out = default_root();
    let mut bulk: Option<PathBuf> = None;
    let mut shortcut = false;

    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut val = |flag: &str| it.next().ok_or_else(|| format!("{flag} needs a value"));
        match a.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(());
            }
            "-V" | "--version" => {
                println!("rustpake {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "-n" | "--name" => name = Some(val(&a)?),
            "-i" | "--icon" => icon = Some(val(&a)?.into()),
            "-o" | "--out" => out = val(&a)?.into(),
            "-W" | "--width" => cfg.width = num(&val(&a)?)?,
            "-H" | "--height" => cfg.height = num(&val(&a)?)?,
            "--min-width" => cfg.min_width = num(&val(&a)?)?,
            "--min-height" => cfg.min_height = num(&val(&a)?)?,
            "--maximized" => cfg.maximized = true,
            "--fullscreen" => cfg.fullscreen = true,
            "--always-on-top" => cfg.always_on_top = true,
            "--no-resize" => cfg.resizable = false,
            "--tray" => cfg.tray = true,
            "--background-notifications" => cfg.background_notifications = Some(true),
            "--no-background-notifications" => cfg.background_notifications = Some(false),
            "--start-hidden" => {
                cfg.start_hidden = true;
                cfg.tray = true;
            }
            "--user-agent" => cfg.user_agent = Some(val(&a)?),
            "--inject-css" => cfg.inject_css = Some(read_text(&val(&a)?)?),
            "--inject-js" => cfg.inject_js = Some(read_text(&val(&a)?)?),
            "--zoom" => cfg.zoom = val(&a)?.parse().map_err(|_| "bad --zoom")?,
            "--allow-host" => cfg.allow_hosts.push(val(&a)?),
            "--no-external-links" => cfg.external_links = false,
            "--multi-instance" => cfg.single_instance = false,
            "--no-context-menu" => cfg.disable_context_menu = true,
            "--devtools" => cfg.devtools = true,
            "--center" => cfg.center = true,
            "--no-multi-account" => cfg.multi_account = false,
            "--pin" => {
                let p = val(&a)?;
                cfg.lock_pin_len = p.trim().chars().count();
                cfg.lock_pin = Some(crate::config::pin_hash(&p));
            }
            "--lock-timeout" => {
                cfg.lock_timeout = val(&a)?
                    .parse()
                    .map_err(|_| "bad --lock-timeout (minutes)")?
            }
            "-e" | "--extension" => cfg.extensions.push(val(&a)?),
            "--portable" => cfg.portable = true,
            "--not-portable" => cfg.portable = false,
            "--bulk" => bulk = Some(val(&a)?.into()),
            "--list-extensions" => {
                // Diagnostics: list extensions installed in an app's data folder.
                let dir = PathBuf::from(val(&a)?);
                println!(
                    "{}",
                    serde_json::to_string_pretty(&crate::ext::list(&dir, &[], None))
                        .unwrap_or_default()
                );
                return Ok(());
            }
            "--brand" => {
                let out = PathBuf::from(val(&a)?);
                brand_self(&out)?;
                println!("✔ {}", out.display());
                return Ok(());
            }
            "--update" => {
                // Rebuild an existing app exe with this version (keeps JSON, login, extensions).
                let exe = PathBuf::from(val(&a)?);
                update_app(&exe)?;
                println!("✔ updated {}", exe.display());
                return Ok(());
            }
            "--shortcut" => shortcut = true,
            "--no-tabs" => cfg.tabs = false,
            "--no-toolbar" => cfg.toolbar = false,
            "--tab" => cfg.tab_urls.push(val(&a)?),
            s if s.starts_with('-') => return Err(format!("unknown option {s} (see --help)")),
            s => url = Some(s.to_string()),
        }
    }
    if let Some(file) = bulk {
        let text =
            std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
        let mut failed = 0;
        for r in bulk_build(&text, &cfg, &out, shortcut) {
            if let Err(e) = r {
                eprintln!("✖ {e}");
                failed += 1;
            }
        }
        return if failed == 0 {
            Ok(())
        } else {
            Err(format!("{failed} app(s) failed"))
        };
    }
    let url = url.ok_or("missing URL (see --help)")?;
    let icon = match icon {
        Some(p) => Some(image::open(&p).map_err(|e| format!("icon {}: {e}", p.display()))?),
        None => None,
    };
    let exe = build(cfg, url, name.clone(), icon, out)?;
    if shortcut {
        create_shortcut(&exe, &exe.file_stem().unwrap_or_default().to_string_lossy());
    }
    Ok(())
}

fn interactive() -> Result<(), String> {
    println!(
        "rustpake {} — URL to desktop app\n",
        env!("CARGO_PKG_VERSION")
    );
    let url = prompt("URL (e.g. https://web.telegram.org/a/): ")?;
    if url.is_empty() {
        print!("{HELP}");
        pause_if_double_clicked();
        return Ok(());
    }
    let name = prompt("App name (Enter = auto): ")?;
    let tray = prompt("Hide to tray on close? [y/N]: ")?;
    let mut cfg = AppConfig::default();
    cfg.tray = tray.eq_ignore_ascii_case("y");
    let out = default_root();
    let r = build(cfg, url, (!name.is_empty()).then_some(name), None, out).map(|_| ());
    pause_if_double_clicked();
    r
}

pub fn build(
    mut cfg: AppConfig,
    url: String,
    name: Option<String>,
    icon: Option<image::DynamicImage>,
    out: PathBuf,
) -> Result<PathBuf, String> {
    let started = std::time::Instant::now();
    let url = if url.contains("://") {
        url
    } else {
        format!("https://{url}")
    };
    let host = host_of(&url).ok_or("could not parse host from URL")?;
    cfg.name = name.unwrap_or_else(|| title_from_host(&host));
    cfg.url = url;

    // ---- icon -------------------------------------------------------------------------------
    let img = match icon {
        Some(i) => Some(i),
        None => fetch_favicon(&cfg.url, &host),
    };
    if let Some(img) = &img {
        let mut png = Vec::new();
        img.resize(256, 256, image::imageops::FilterType::Lanczos3)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .map_err(|e| e.to_string())?;
        cfg.icon_png = Some(png);
    } else {
        eprintln!("note: no icon found, using default");
    }

    cfg.built_with = env!("CARGO_PKG_VERSION").to_string();
    let mut program = app_program(img.as_ref(), true)?;
    program.extend(encode_payload(&cfg));
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let file_stem: String = cfg
        .name
        .chars()
        .map(|c| if r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    // Every app gets its own folder: <root>\<Name>\{Name.exe, Name.json, data\}
    let app_dir = out.join(&file_stem);
    std::fs::create_dir_all(&app_dir).map_err(|e| format!("{}: {e}", app_dir.display()))?;
    let target = app_dir.join(format!("{file_stem}{ext}"));
    std::fs::write(&target, &program).map_err(|e| {
        format!(
            "write {}: {e} (is the app still running? quit it from the tray first)",
            target.display()
        )
    })?;
    copy_loader(&app_dir);
    // Pre-install extensions so the folder is complete before it's ever run or shared.
    if !cfg.extensions.is_empty() {
        let (dir, prune) = if cfg.shared_extensions {
            (out.join("_extensions"), false)
        } else {
            (app_dir.join("data").join("extensions"), true)
        };
        if cfg.shared_extensions || cfg.portable {
            for e in crate::ext::sync(&cfg.extensions, &dir, prune) {
                eprintln!("extension: {e}");
            }
        }
    }
    crate::config::write_settings(&cfg, &target.with_extension("json"))
        .map_err(|e| format!("write settings: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
    }
    println!(
        "✔ {} → {} ({:.1} MB) in {} ms",
        cfg.url,
        target.display(),
        program.len() as f64 / 1_048_576.0,
        started.elapsed().as_millis()
    );
    println!(
        "  settings (edit, no rebuild): {}",
        target.with_extension("json").display()
    );
    if !cfg.portable {
        println!("  profile/login data: {}", cfg.data_dir().display());
    }
    Ok(target)
}

/// Default root for apps (works on any PC, whatever its drive letters):
/// 1. the folder rustpake.exe runs from, if it is portable (`rustpake.portable`) or already holds apps,
/// 2. `C:\mtrrust` if it exists (earlier versions), 3. `<user folder>\rustpake`.
pub fn default_root() -> PathBuf {
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|p| p.to_path_buf()))
    {
        // portable zip ships a `rustpake.portable` marker: keep everything next to the exe
        let has_apps = dir.join("rustpake.portable").is_file()
            || dir.join("_extensions").is_dir()
            || std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.flatten().any(|e| {
                        let n = e.file_name().to_string_lossy().to_string();
                        e.path()
                            .join(format!("{n}{}", std::env::consts::EXE_SUFFIX))
                            .is_file()
                            && e.path().join("data").is_dir()
                    })
                })
                .unwrap_or(false);
        if has_apps {
            return dir;
        }
    }
    let legacy = PathBuf::from(r"C:\mtrrust");
    if cfg!(windows) && legacy.is_dir() {
        return legacy;
    }
    dirs::home_dir()
        .or_else(dirs::document_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("rustpake")
}

/// One app per line: `Name | URL | ext-link ext-link …` (name and extensions optional;
/// a bare URL works too). Lines starting with # are ignored.
pub fn parse_bulk(text: &str) -> Vec<(Option<String>, String, Vec<String>)> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let parts: Vec<&str> = l.split('|').map(str::trim).collect();
            // `Name | URL | exts`, but the name is optional: `URL | exts` works too.
            let looks_url = |s: &str| s.contains("://") || (s.contains('.') && !s.contains(' '));
            let (name, url, exts) = match parts.as_slice() {
                [url] => (None, *url, ""),
                [a, b] if looks_url(a) && !looks_url(b) => (None, *a, *b),
                [a, b] if looks_url(a) && crate::ext::parse_id(b).is_some() => (None, *a, *b),
                [name, url] => (Some(*name), *url, ""),
                [name, url, exts, ..] => (Some(*name), *url, *exts),
                [] => (None, "", ""),
            };
            (
                name.filter(|n| !n.is_empty()).map(String::from),
                url.to_string(),
                exts.split([' ', ',', ';'])
                    .filter(|e| !e.is_empty())
                    .map(String::from)
                    .collect(),
            )
        })
        .collect()
}

pub fn bulk_build(
    text: &str,
    base: &AppConfig,
    out: &std::path::Path,
    shortcut: bool,
) -> Vec<Result<PathBuf, String>> {
    parse_bulk(text)
        .into_iter()
        .map(|(name, url, exts)| {
            let mut cfg = base.clone();
            cfg.extensions.extend(exts);
            let exe = build(cfg, url.clone(), name, None, out.to_path_buf())
                .map_err(|e| format!("{url}: {e}"))?;
            if shortcut {
                create_shortcut(&exe, &exe.file_stem().unwrap_or_default().to_string_lossy());
            }
            Ok(exe)
        })
        .collect()
}

/// Desktop shortcut (.lnk) pointing at the exe.
pub fn create_shortcut(exe: &std::path::Path, name: &str) {
    #[cfg(windows)]
    {
        let Some(desktop) = dirs::desktop_dir() else {
            return;
        };
        let lnk = desktop.join(format!("{name}.lnk"));
        let q = |p: &std::path::Path| p.display().to_string().replace('\'', "''");
        let dir = exe.parent().map(q).unwrap_or_default();
        let script = format!(
            "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}');$s.TargetPath='{}';$s.WorkingDirectory='{}';$s.IconLocation='{},0';$s.Save()",
            q(&lnk), q(exe), dir, q(exe)
        );
        let _ = crate::runtime::hidden("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .status();
    }
    #[cfg(not(windows))]
    {
        let entry = desktop_entry(exe, name);
        let file = format!("rustpake-{}.desktop", safe_name(name));
        // App launcher menu (GNOME Activities / KDE menu) + the desktop.
        if let Some(apps) = dirs::data_dir().map(|d| d.join("applications")) {
            let _ = std::fs::create_dir_all(&apps);
            let _ = std::fs::write(apps.join(&file), &entry);
        }
        if let Some(desktop) = dirs::desktop_dir() {
            let p = desktop.join(&file);
            if std::fs::write(&p, &entry).is_ok() {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755));
                // GNOME: mark it trusted so it launches without the "untrusted" prompt.
                let _ = crate::runtime::hidden("gio")
                    .args(["set", &p.display().to_string(), "metadata::trusted", "true"])
                    .status();
            }
        }
    }
}

/// File-name-safe form of an app name.
pub fn safe_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Linux `.desktop` launcher for an app (icon = `<app dir>/<Name>.png`, written here).
#[cfg(not(windows))]
pub fn ensure_desktop_icon(exe: &std::path::Path) -> PathBuf {
    let dir = exe.parent().unwrap_or(std::path::Path::new("."));
    let icon = dir.join(format!(
        "{}.png",
        exe.file_stem().unwrap_or_default().to_string_lossy()
    ));
    if !icon.is_file() {
        let img = crate::config::read_app(exe)
            .and_then(|c| c.icon_png)
            .and_then(|b| image::load_from_memory(&b).ok())
            .unwrap_or_else(brand_icon);
        let _ = img.save_with_format(&icon, image::ImageFormat::Png);
    }
    icon
}

#[cfg(not(windows))]
pub fn desktop_entry(exe: &std::path::Path, name: &str) -> String {
    let dir = exe.parent().unwrap_or(std::path::Path::new("."));
    let icon = ensure_desktop_icon(exe);
    let q = |p: &std::path::Path| format!("\"{}\"", p.display().to_string().replace('"', "\\\""));
    format!(
        "[Desktop Entry]\nType=Application\nName={name}\nExec={}\nPath={}\nIcon={}\nTerminal=false\nCategories=Network;WebBrowser;\nStartupWMClass={}\n",
        q(exe),
        dir.display(),
        icon.display(),
        format!("rustpake-{}", safe_name(name))
    )
}

/// rustpake's own icon (assets/rustpake.png; the .ico is embedded by build.rs).
pub fn brand_icon() -> image::DynamicImage {
    image::load_from_memory(include_bytes!("../assets/rustpake.png"))
        .unwrap_or_else(|_| image::DynamicImage::new_rgba8(1, 1))
}

/// Write a copy of this exe with rustpake's icon embedded (`rustpake --brand out.exe`, used by CI).
pub fn brand_self(out: &std::path::Path) -> Result<(), String> {
    let program = app_program(Some(&brand_icon()), false)?;
    std::fs::write(out, program).map_err(|e| e.to_string())
}

/// This rustpake's own program bytes with the app icon set and the GUI subsystem.
fn app_program(img: Option<&image::DynamicImage>, gui: bool) -> Result<Vec<u8>, String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&me).map_err(|e| e.to_string())?;
    let (program, _) = split_payload(&bytes);
    #[allow(unused_mut)]
    let mut program = program.to_vec();
    // Linux/macOS binaries are not PE files: nothing to edit (the icon goes in the .desktop file).
    #[cfg(not(windows))]
    let _ = (img, gui);
    #[cfg(windows)]
    match editpe::Image::parse(program.clone()) {
        Ok(mut pe) => {
            if let Some(img) = img {
                let mut res = pe.resource_directory().cloned().unwrap_or_default();
                if res.set_main_icon(img).is_ok() {
                    let _ = pe.set_resource_directory(res);
                }
            }
            // IMAGE_SUBSYSTEM_WINDOWS_GUI = 2 → no console window for the packed app.
            if gui {
                pe.set_subsystem(2);
            }
            let mut buf = Vec::new();
            if pe.write_writer(&mut buf).is_ok() {
                program = buf;
            }
        }
        Err(e) => eprintln!("note: could not edit exe resources ({e}); icon/subsystem unchanged"),
    }
    Ok(program)
}

/// Rebuild an existing app's exe with this rustpake version. Keeps its JSON settings,
/// login data and extensions untouched.
pub fn update_app(exe: &std::path::Path) -> Result<(), String> {
    let bytes = std::fs::read(exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let (_, payload) = split_payload(&bytes);
    let mut cfg: AppConfig = payload
        .and_then(|p| serde_json::from_slice(p).ok())
        .ok_or("not a rustpake app")?;
    cfg.built_with = env!("CARGO_PKG_VERSION").to_string();
    let img = cfg
        .icon_png
        .as_deref()
        .and_then(|b| image::load_from_memory(b).ok());
    let mut program = app_program(img.as_ref(), true)?;
    program.extend(encode_payload(&cfg));
    // Write next to it then swap, so a failure never leaves a broken exe.
    if let Some(d) = exe.parent() {
        copy_loader(d);
    }
    let tmp = exe.with_extension("rpnew");
    std::fs::write(&tmp, &program).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755));
    }
    std::fs::rename(&tmp, exe).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{e} — is the app running? Quit it first (tray → Quit)")
    })
}

/// Fetch the latest public Windows build and replace this installation without touching app data.
pub fn update_self() -> Result<String, String> {
    let release_text =
        ureq::get("https://api.github.com/repos/mtrakretech/rustmtr/releases/latest")
            .header("User-Agent", "rustpake-updater")
            .call()
            .map_err(|e| format!("GitHub release check failed: {e}"))?
            .body_mut()
            .read_to_string()
            .map_err(|e| format!("Invalid GitHub release response: {e}"))?;
    let release: serde_json::Value = serde_json::from_str(&release_text)
        .map_err(|e| format!("Invalid GitHub release response: {e}"))?;
    let tag = release["tag_name"]
        .as_str()
        .ok_or("GitHub release has no tag")?;
    let version = tag.strip_prefix('v').unwrap_or(tag);
    let current = env!("CARGO_PKG_VERSION");
    let parts = |v: &str| {
        v.split('.')
            .map(|n| n.parse::<u64>().unwrap_or(0))
            .collect::<Vec<_>>()
    };
    if parts(version) <= parts(current) {
        return Ok(format!("rustpake is already up to date ({current})"));
    }
    let asset = release["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|a| a["name"] == "rustpake.exe"))
        .ok_or("Latest GitHub release has no rustpake.exe asset")?;
    let url = asset["browser_download_url"]
        .as_str()
        .ok_or("Release asset has no download URL")?;
    let bytes = ureq::get(url)
        .header("User-Agent", "rustpake-updater")
        .call()
        .map_err(|e| format!("Download failed: {e}"))?
        .body_mut()
        .with_config()
        .limit(100 * 1024 * 1024)
        .read_to_vec()
        .map_err(|e| format!("Download failed: {e}"))?;
    if bytes.len() < 1024 || !bytes.starts_with(b"MZ") {
        return Err("Downloaded file is not a valid Windows executable".into());
    }
    let expected = asset["digest"]
        .as_str()
        .and_then(|d| d.strip_prefix("sha256:"));
    if let Some(expected) = expected {
        use sha2::{Digest, Sha256};
        let actual = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if actual != expected {
            return Err("Downloaded executable failed the GitHub SHA-256 check".into());
        }
    }
    let current = std::env::current_exe().map_err(|e| e.to_string())?;
    let staged = current.with_extension("update.exe");
    std::fs::write(&staged, &bytes).map_err(|e| format!("Could not stage update: {e}"))?;
    let script = format!(
        "$ErrorActionPreference='Stop'; Start-Sleep -Seconds 2; $ok=$false; for($i=0;$i -lt 15;$i++){{ try {{ Move-Item -LiteralPath '{}' -Destination '{}' -Force; $ok=$true; break }} catch {{ Start-Sleep -Milliseconds 500 }} }}; if(-not $ok){{ exit 1 }}; Start-Process -FilePath '{}'",
        staged.display().to_string().replace('\'', "''"),
        current.display().to_string().replace('\'', "''"),
        current.display().to_string().replace('\'', "''"),
    );
    #[cfg(windows)]
    {
        std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &script,
            ])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| format!("Could not start installer: {e}"))?;
        std::process::exit(0);
    }
    #[cfg(not(windows))]
    {
        let _ = script;
        let _ = std::fs::remove_file(staged);
        Err("Self-update is supported only on Windows".into())
    }
}

/// Builds linked against the WebView2 loader DLL (mingw) need it next to every app exe.
/// MSVC builds link it statically and ship no DLL, so this does nothing there.
fn copy_loader(dir: &std::path::Path) {
    let Some(src) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("WebView2Loader.dll")))
    else {
        return;
    };
    let dst = dir.join("WebView2Loader.dll");
    if src.is_file() && src != dst && !dst.is_file() {
        let _ = std::fs::copy(&src, &dst);
    }
}

/// Delete an app folder (exe, json, data) and its desktop shortcut.
pub fn delete_app(exe: &std::path::Path) -> Result<(), String> {
    let dir = exe.parent().ok_or("bad path")?;
    let name = exe
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    if let Some(d) = dirs::desktop_dir() {
        let _ = std::fs::remove_file(d.join(format!("{name}.lnk")));
        let _ = std::fs::remove_file(d.join(format!("rustpake-{}.desktop", safe_name(&name))));
    }
    if let Some(d) = dirs::data_dir() {
        let f = format!("rustpake-{}.desktop", safe_name(&name));
        let _ = std::fs::remove_file(d.join("applications").join(f));
    }
    if let Some(d) = dirs::config_dir() {
        let f = format!("rustpake-{}.desktop", safe_name(&name));
        let _ = std::fs::remove_file(d.join("autostart").join(f));
    }
    std::fs::remove_dir_all(dir).map_err(|e| format!("{e} — is the app running? Quit it first"))
}

fn get_bytes(url: &str) -> Option<Vec<u8>> {
    let mut resp = ureq::get(url).call().ok()?;
    resp.body_mut()
        .with_config()
        .limit(5 * 1024 * 1024)
        .read_to_vec()
        .ok()
}

/// Resolve `href` (absolute, `//host`, `/path` or relative) against the page URL.
fn join_url(base: &str, href: &str) -> String {
    let href = href.trim();
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.into();
    }
    let scheme = base.split("://").next().unwrap_or("https");
    if let Some(r) = href.strip_prefix("//") {
        return format!("{scheme}://{r}");
    }
    let origin_end = base
        .find("://")
        .map(|i| i + 3 + base[i + 3..].find('/').unwrap_or(base.len() - i - 3))
        .unwrap_or(base.len());
    if href.starts_with('/') {
        return format!("{}{href}", &base[..origin_end]);
    }
    let path = base.split(['?', '#']).next().unwrap_or(base);
    let rel = href.trim_start_matches("./");
    match path.rfind('/').filter(|&i| i >= origin_end) {
        Some(i) => format!("{}{rel}", &path[..=i]),
        None => format!("{}/{rel}", &base[..origin_end]),
    }
}

/// Value of attribute `name` inside one HTML tag.
fn attr(tag: &str, name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = low[from..].find(name) {
        let i = from + i;
        from = i + name.len();
        if i > 0 && !low.as_bytes()[i - 1].is_ascii_whitespace() {
            continue;
        }
        let Some(rest) = tag[i + name.len()..].trim_start().strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let q = rest.chars().next()?;
        return if q == '"' || q == '\'' {
            rest[1..].split(q).next().map(|v| v.to_string())
        } else {
            rest.split([' ', '>']).next().map(|v| v.to_string())
        };
    }
    None
}

/// Icon candidates from the page itself (web manifest icons, `<link rel=icon>`), best first.
fn page_icons(page: &str) -> Vec<String> {
    let mut out: Vec<(i32, String)> = Vec::new();
    if let Some(html) = get_bytes(page).map(|b| String::from_utf8_lossy(&b).into_owned()) {
        for part in html.split('<').skip(1) {
            let tag = part.split('>').next().unwrap_or("");
            if !tag.to_ascii_lowercase().starts_with("link") {
                continue;
            }
            let rel = attr(tag, "rel").unwrap_or_default().to_ascii_lowercase();
            let Some(href) = attr(tag, "href") else {
                continue;
            };
            let url = join_url(page, &href);
            if rel.contains("manifest") {
                let Some(m) = get_bytes(&url)
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                else {
                    continue;
                };
                for i in m["icons"].as_array().into_iter().flatten() {
                    let purpose = i["purpose"].as_str().unwrap_or("any");
                    let Some(src) = i["src"].as_str() else {
                        continue;
                    };
                    // maskable icons have a solid square background
                    if !purpose.contains("any") || src.ends_with(".svg") {
                        continue;
                    }
                    let size: i32 = i["sizes"]
                        .as_str()
                        .and_then(|s| s.split('x').next())
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(64);
                    out.push((1000 + size.min(512), join_url(&url, src)));
                }
            } else if rel.split_whitespace().any(|r| r == "icon") && !href.ends_with(".svg") {
                let size: i32 = attr(tag, "sizes")
                    .and_then(|s| s.split('x').next().and_then(|n| n.parse().ok()))
                    .unwrap_or(32);
                out.push((500 + size.min(512), url));
            } else if rel.contains("apple-touch-icon") {
                out.push((100, url)); // usually an opaque square: last resort
            }
        }
    }
    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().map(|x| x.1).collect()
}

/// Make a solid background that touches the edges transparent, so an icon served as JPEG or
/// as a flat square doesn't show as a white box in the taskbar / title bar.
fn clear_background(img: image::DynamicImage) -> image::DynamicImage {
    let mut im = img.to_rgba8();
    let (w, h) = im.dimensions();
    if w < 8 || h < 8 {
        return img;
    }
    let corners =
        [(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)].map(|(x, y)| *im.get_pixel(x, y));
    let bg = corners[0];
    let near = |p: &image::Rgba<u8>| (0..3).all(|i| (p[i] as i32 - bg[i] as i32).abs() <= 24);
    if !corners.iter().all(|c| c[3] >= 250 && near(c)) {
        return img;
    }
    let mut seen = vec![false; (w * h) as usize];
    let mut stack: Vec<(u32, u32)> = Vec::new();
    for x in 0..w {
        stack.push((x, 0));
        stack.push((x, h - 1));
    }
    for y in 0..h {
        stack.push((0, y));
        stack.push((w - 1, y));
    }
    let mut cleared = 0u32;
    while let Some((x, y)) = stack.pop() {
        let i = (y * w + x) as usize;
        if seen[i] {
            continue;
        }
        seen[i] = true;
        let p = *im.get_pixel(x, y);
        if p[3] < 250 || !near(&p) {
            continue;
        }
        im.put_pixel(x, y, image::Rgba([p[0], p[1], p[2], 0]));
        cleared += 1;
        if x > 0 {
            stack.push((x - 1, y));
        }
        if y > 0 {
            stack.push((x, y - 1));
        }
        if x + 1 < w {
            stack.push((x + 1, y));
        }
        if y + 1 < h {
            stack.push((x, y + 1));
        }
    }
    // Nearly everything was "background" → it's a flat full-square logo; keep it as is.
    if cleared > w * h * 9 / 10 {
        return img;
    }
    image::DynamicImage::ImageRgba8(im)
}

fn fetch_favicon(page: &str, host: &str) -> Option<image::DynamicImage> {
    let mut sources = page_icons(page);
    sources.push(format!("https://{host}/favicon.ico"));
    sources.push(format!(
        "https://www.google.com/s2/favicons?domain={host}&sz=256"
    ));
    sources.push(format!("https://icons.duckduckgo.com/ip3/{host}.ico"));
    for src in sources {
        let Some(body) = get_bytes(&src) else {
            continue;
        };
        if let Ok(img) = image::load_from_memory(&body) {
            if img.width() >= 16 {
                return Some(clear_background(img));
            }
        }
    }
    None
}

pub fn host_of(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1)?;
    let host = rest.split(['/', '?', '#']).next()?;
    let host = host.rsplit('@').next()?.split(':').next()?;
    (!host.is_empty()).then(|| host.to_lowercase())
}

fn title_from_host(host: &str) -> String {
    let parts: Vec<&str> = host
        .split('.')
        .filter(|p| *p != "www" && *p != "web" && *p != "app")
        .collect();
    let base = if parts.len() >= 2 {
        parts[parts.len() - 2]
    } else {
        parts.first().copied().unwrap_or("App")
    };
    let mut c = base.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => "App".into(),
    }
}

fn num(s: &str) -> Result<u32, String> {
    s.parse().map_err(|_| format!("not a number: {s}"))
}

fn read_text(p: &str) -> Result<String, String> {
    std::fs::read_to_string(p).map_err(|e| format!("{p}: {e}"))
}

fn prompt(q: &str) -> Result<String, String> {
    print!("{q}");
    std::io::stdout().flush().ok();
    let mut s = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut s)
        .map_err(|e| e.to_string())?;
    Ok(s.trim().to_string())
}

/// When launched by double-click from Explorer, keep the console open so output is readable.
pub fn pause_if_double_clicked() {
    if std::env::args().len() <= 1 && std::env::var_os("PROMPT").is_none() {
        let _ = prompt("\nPress Enter to exit...");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_urls() {
        let p = "https://web.telegram.org/a/";
        assert_eq!(join_url(p, "./x.png"), "https://web.telegram.org/a/x.png");
        assert_eq!(join_url(p, "/f.ico"), "https://web.telegram.org/f.ico");
        assert_eq!(join_url(p, "//cdn.x/i.png"), "https://cdn.x/i.png");
        assert_eq!(join_url("https://a.com", "i.png"), "https://a.com/i.png");
        assert_eq!(
            attr(r#"link rel="icon" href='./a.png' sizes=32x32"#, "href").as_deref(),
            Some("./a.png")
        );
    }

    #[test]
    fn names() {
        assert_eq!(
            host_of("https://web.telegram.org/a/").unwrap(),
            "web.telegram.org"
        );
        assert_eq!(title_from_host("web.telegram.org"), "Telegram");
        assert_eq!(title_from_host("www.youtube.com"), "Youtube");
        assert_eq!(title_from_host("localhost"), "Localhost");
    }

    #[test]
    fn bulk_url_then_extensions() {
        let id = "ddkjiahejlhfcafbddmgiahcphecmpfh";
        let v = parse_bulk(&format!(
            "https://example.org | {id}
https://x.com | https://chromewebstore.google.com/detail/u/{id}
My.App | https://y.com"
        ));
        assert_eq!(
            v[0],
            (None, "https://example.org".into(), vec![id.to_string()])
        );
        assert_eq!(v[1].0, None);
        assert_eq!(v[1].1, "https://x.com");
        assert_eq!(
            v[2],
            (Some("My.App".into()), "https://y.com".into(), vec![])
        );
    }

    #[test]
    fn bulk_lines() {
        let v = parse_bulk("# comment\nhttps://a.com\nSnap | https://web.snapchat.com | id1, id2\n\nTG|https://web.telegram.org/a/");
        assert_eq!(v.len(), 3);
        assert_eq!(v[0], (None, "https://a.com".into(), vec![]));
        assert_eq!(
            v[1],
            (
                Some("Snap".into()),
                "https://web.snapchat.com".into(),
                vec!["id1".into(), "id2".into()]
            )
        );
        assert_eq!(v[2].0.as_deref(), Some("TG"));
    }
}
