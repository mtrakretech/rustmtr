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
    -o, --out <DIR>              Output folder (default: current folder)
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
    -e, --extension <LINK|ID>    Chrome Web Store link/id or local path (repeatable)
        --portable               Keep login data next to the exe (copy = carry login)
        --cli                    Text-mode interactive packer (no GUI)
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
    let mut out = std::env::current_dir().map_err(|e| e.to_string())?;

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
            "-e" | "--extension" => cfg.extensions.push(val(&a)?),
            "--portable" => cfg.portable = true,
            s if s.starts_with('-') => return Err(format!("unknown option {s} (see --help)")),
            s => url = Some(s.to_string()),
        }
    }
    let url = url.ok_or("missing URL (see --help)")?;
    let icon = match icon {
        Some(p) => Some(image::open(&p).map_err(|e| format!("icon {}: {e}", p.display()))?),
        None => None,
    };
    build(cfg, url, name, icon, out).map(|_| ())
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
    let out = std::env::current_dir().map_err(|e| e.to_string())?;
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

    // ---- exe --------------------------------------------------------------------------------
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let bytes = std::fs::read(&me).map_err(|e| e.to_string())?;
    let (program, _) = split_payload(&bytes);
    let mut program = program.to_vec();

    match editpe::Image::parse(program.clone()) {
        Ok(mut pe) => {
            if let Some(img) = &img {
                let mut res = pe.resource_directory().cloned().unwrap_or_default();
                if res.set_main_icon(img).is_ok() {
                    let _ = pe.set_resource_directory(res);
                }
            }
            // IMAGE_SUBSYSTEM_WINDOWS_GUI = 2 → no console window for the packed app.
            pe.set_subsystem(2);
            let mut buf = Vec::new();
            if pe.write_writer(&mut buf).is_ok() {
                program = buf;
            }
        }
        Err(e) => eprintln!("note: could not edit exe resources ({e}); icon/subsystem unchanged"),
    }

    program.extend(encode_payload(&cfg));
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let ext = if cfg!(windows) { ".exe" } else { "" };
    let file_stem: String = cfg
        .name
        .chars()
        .map(|c| if r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    let target = out.join(format!("{file_stem}{ext}"));
    std::fs::write(&target, &program).map_err(|e| format!("write {}: {e}", target.display()))?;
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
}
