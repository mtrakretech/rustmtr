//! rustpake — turn any URL into a tiny, fast desktop app.
//!
//! One binary, two modes:
//! * **Packer** (no payload attached): `rustpake <url> --name Foo` copies itself to `Foo.exe`,
//!   swaps the icon, flips it to a GUI app and appends the config. No compiler, no Node — packing takes < 1s.
//! * **App** (payload attached at the end of the exe): opens the URL in a native WebView2 window
//!   with a persistent profile, so logins survive reboots.

mod config;
mod ext;
mod gui;
mod pack;
mod runtime;
mod wv2;

fn main() {
    // Linux: GNOME/KDE ignore "always on top" and window positions for native Wayland clients.
    // Run through XWayland (X11) instead, where pin, centring and restored positions work.
    // RUSTPAKE_WAYLAND=1 keeps native Wayland.
    #[cfg(target_os = "linux")]
    if std::env::var_os("GDK_BACKEND").is_none()
        && std::env::var_os("RUSTPAKE_WAYLAND").is_none()
        && std::env::var_os("DISPLAY").is_some()
    {
        std::env::set_var("GDK_BACKEND", "x11");
    }
    match config::read_embedded() {
        Some(cfg) => {
            if let Err(e) = runtime::run(cfg) {
                runtime::fatal(&format!("{e}"));
            }
        }
        None => {
            if let Err(e) = pack::cli() {
                eprintln!("error: {e}");
                pack::pause_if_double_clicked();
                std::process::exit(1);
            }
        }
    }
}
