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
    -o, --out <DIR>              Root folder (default: C:\mtrrust). App goes in <DIR>\<Name>\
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
            "--pin" => cfg.lock_pin = Some(crate::config::pin_hash(&val(&a)?)),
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
        None => fetch_favicon(&host),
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

/// Default root for apps: C:\mtrrust on Windows, ~/mtrrust elsewhere.
pub fn default_root() -> PathBuf {
    if cfg!(windows) {
        PathBuf::from(r"C:\mtrrust")
    } else {
        dirs::home_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("mtrrust")
    }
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
    let _ = (exe, name);
}

/// rustpake's own icon, drawn in code: orange rounded square with a white lightning bolt.
pub fn brand_icon() -> image::DynamicImage {
    let n = 256u32;
    let mut img = image::RgbaImage::new(n, n);
    let r = 56.0f32;
    // bolt polygon (in 0..256 space)
    let bolt = [
        (150.0, 28.0),
        (66.0, 142.0),
        (122.0, 142.0),
        (100.0, 228.0),
        (190.0, 106.0),
        (134.0, 106.0),
    ];
    let inside = |x: f32, y: f32| {
        let mut c = false;
        let mut j = bolt.len() - 1;
        for i in 0..bolt.len() {
            let (xi, yi) = bolt[i];
            let (xj, yj) = bolt[j];
            if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
                c = !c;
            }
            j = i;
        }
        c
    };
    for y in 0..n {
        for x in 0..n {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // rounded-square mask with soft edge
            let dx = (fx - n as f32 / 2.0).abs() - (n as f32 / 2.0 - r);
            let dy = (fy - n as f32 / 2.0).abs() - (n as f32 / 2.0 - r);
            let d = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt() - r + dx.max(dy).min(0.0);
            let a = (0.5 - d).clamp(0.0, 1.0);
            if a <= 0.0 {
                continue;
            }
            let t = (fx + fy) / (2.0 * n as f32);
            let (cr, cg, cb) = if inside(fx, fy) {
                (255.0, 250.0, 240.0)
            } else {
                (246.0 - 46.0 * t, 160.0 - 96.0 * t, 77.0 - 51.0 * t)
            };
            img.put_pixel(
                x,
                y,
                image::Rgba([cr as u8, cg as u8, cb as u8, (a * 255.0) as u8]),
            );
        }
    }
    image::DynamicImage::ImageRgba8(img)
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
    let mut program = program.to_vec();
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
    let tmp = exe.with_extension("exe.new");
    std::fs::write(&tmp, &program).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, exe).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{e} — is the app running? Quit it first (tray → Quit)")
    })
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
    }
    std::fs::remove_dir_all(dir).map_err(|e| format!("{e} — is the app running? Quit it first"))
}

fn fetch_favicon(host: &str) -> Option<image::DynamicImage> {
    let sources = [
        format!("https://www.google.com/s2/favicons?domain={host}&sz=256"),
        format!("https://icons.duckduckgo.com/ip3/{host}.ico"),
        format!("https://{host}/favicon.ico"),
    ];
    for src in sources {
        let Ok(mut resp) = ureq::get(&src).call() else {
            continue;
        };
        let Ok(body) = resp
            .body_mut()
            .with_config()
            .limit(5 * 1024 * 1024)
            .read_to_vec()
        else {
            continue;
        };
        if let Ok(img) = image::load_from_memory(&body) {
            if img.width() >= 16 {
                return Some(img);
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
