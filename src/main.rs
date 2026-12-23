//! rustpake — turn any URL into a tiny, fast desktop app.
//!
//! One binary, two modes:
//! * **Packer** (no payload attached): `rustpake <url> --name Foo` copies itself to `Foo.exe`,
//!   swaps the icon, flips it to a GUI app and appends the config. No compiler, no Node — packing takes < 1s.
//! * **App** (payload attached at the end of the exe): opens the URL in a native WebView2 window
//!   with a persistent profile, so logins survive reboots.

mod config;
#[cfg(target_os = "linux")]
mod dnr;
mod ext;
#[cfg(target_os = "linux")]
mod extlinux;
mod gui;
mod pack;
#[cfg(any(windows, target_os = "linux"))]
mod permissions;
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
    // Linux + NVIDIA driver: the web process crashes (SIGFPE in libnvidia-eglcore, from
    // gst_gl_framebuffer_attach) as soon as a video plays through WebKit's GStreamer GL sink —
    // the page then looks frozen. Use the non-GL video sink, and keep GStreamer off the NVDEC
    // decoders. (WEBKIT_DISABLE_DMABUF_RENDERER is NOT used: it segfaults the app.)
    #[cfg(target_os = "linux")]
    if std::path::Path::new("/proc/driver/nvidia").exists() {
        // NVIDIA EGL crashes in WebKit 2.52's SkiaGPUWorker even without video.
        // CPU rasterization avoids that driver path while retaining normal compositing.
        if std::env::var_os("RUSTPAKE_GPU").is_none()
            && std::env::var_os("WEBKIT_SKIA_ENABLE_CPU_RENDERING").is_none()
        {
            std::env::set_var("WEBKIT_SKIA_ENABLE_CPU_RENDERING", "1");
        }
        if std::env::var_os("WEBKIT_GST_DISABLE_GL_SINK").is_none() {
            std::env::set_var("WEBKIT_GST_DISABLE_GL_SINK", "1");
        }
        let nv = [
            "nvh264dec",
            "nvh265dec",
            "nvav1dec",
            "nvvp8dec",
            "nvvp9dec",
            "nvh264sldec",
            "nvh265sldec",
            "nvav1sldec",
            "nvvp9sldec",
            "nvmpegvideodec",
            "nvmpeg2videodec",
            "nvmpeg4videodec",
        ]
        .map(|d| format!("{d}:NONE"))
        .join(",");
        let rank = match std::env::var("GST_PLUGIN_FEATURE_RANK") {
            Ok(r) if !r.is_empty() => format!("{nv},{r}"),
            _ => nv,
        };
        std::env::set_var("GST_PLUGIN_FEATURE_RANK", rank);
    }
    // The packer checks GitHub on launch. Packed website apps carry a payload and
    // must not replace themselves with the un-packed manager executable.
    if config::read_embedded().is_none() {
        if let Err(e) = pack::update_self() {
            eprintln!("Update check: {e}");
        }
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
