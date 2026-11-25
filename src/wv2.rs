//! Direct WebView2 extension control (real ids, enable/disable, add, remove) — Windows only.
//! wry loads extensions but doesn't expose them; we talk to ICoreWebView2Profile7 directly.

#[derive(Debug, Clone)]
pub struct RtExt {
    pub id: String,
    pub name: String,
    pub enabled: bool,
}

#[cfg(windows)]
mod imp {
    use super::RtExt;
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use webview2_com::{
        take_pwstr, BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
        ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
    };
    use windows::core::{Interface, HSTRING, PWSTR};
    use wry::{WebView, WebViewExtWindows};

    fn profile(view: &WebView) -> windows::core::Result<ICoreWebView2Profile7> {
        unsafe {
            view.webview()
                .cast::<ICoreWebView2_13>()?
                .Profile()?
                .cast::<ICoreWebView2Profile7>()
        }
    }

    fn with_list(
        view: &WebView,
        f: impl FnOnce(Vec<(RtExt, ICoreWebView2BrowserExtension)>) + 'static,
    ) -> Result<(), String> {
        let p = profile(view).map_err(|e| e.to_string())?;
        let handler =
            ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |_hr, list| {
                let mut out = vec![];
                if let Some(list) = list {
                    let mut n = 0u32;
                    unsafe {
                        let _ = list.Count(&mut n);
                        for i in 0..n {
                            let Ok(e) = list.GetValueAtIndex(i) else {
                                continue;
                            };
                            let (mut id, mut name) = (PWSTR::null(), PWSTR::null());
                            let mut en = windows::core::BOOL(0);
                            let _ = e.Id(&mut id);
                            let _ = e.Name(&mut name);
                            let _ = e.IsEnabled(&mut en);
                            out.push((
                                RtExt {
                                    id: take_pwstr(id),
                                    name: take_pwstr(name),
                                    enabled: en.as_bool(),
                                },
                                e,
                            ));
                        }
                    }
                }
                f(out);
                Ok(())
            }));
        unsafe { p.GetBrowserExtensions(&handler) }.map_err(|e| e.to_string())
    }

    pub fn list(view: &WebView, cb: impl FnOnce(Vec<RtExt>) + 'static) -> Result<(), String> {
        with_list(view, move |v| cb(v.into_iter().map(|(r, _)| r).collect()))
    }

    pub fn set_enabled(
        view: &WebView,
        id: &str,
        on: bool,
        done: impl FnOnce() + 'static,
    ) -> Result<(), String> {
        let id = id.to_string();
        with_list(view, move |v| {
            if let Some((_, e)) = v.into_iter().find(|(r, _)| r.id == id) {
                let h = BrowserExtensionEnableCompletedHandler::create(Box::new(move |_| {
                    done();
                    Ok(())
                }));
                unsafe {
                    let _ = e.Enable(on, &h);
                }
            }
        })
    }

    pub fn remove(view: &WebView, id: &str, done: impl FnOnce() + 'static) -> Result<(), String> {
        let id = id.to_string();
        with_list(view, move |v| {
            if let Some((_, e)) = v.into_iter().find(|(r, _)| r.id == id) {
                let h = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |_| {
                    done();
                    Ok(())
                }));
                unsafe {
                    let _ = e.Remove(&h);
                }
            } else {
                done();
            }
        })
    }

    pub fn add(
        view: &WebView,
        folder: &std::path::Path,
        done: impl FnOnce(Result<RtExt, String>) + 'static,
    ) -> Result<(), String> {
        let p = profile(view).map_err(|e| e.to_string())?;
        let h = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |hr, ext| {
            let r = match (hr, ext) {
                (Ok(()), Some(e)) => unsafe {
                    let (mut id, mut name) = (PWSTR::null(), PWSTR::null());
                    let _ = e.Id(&mut id);
                    let _ = e.Name(&mut name);
                    Ok(RtExt {
                        id: take_pwstr(id),
                        name: take_pwstr(name),
                        enabled: true,
                    })
                },
                (Err(e), _) => Err(e.to_string()),
                _ => Err("extension not added".into()),
            };
            done(r);
            Ok(())
        }));
        unsafe { p.AddBrowserExtension(&HSTRING::from(folder), &h) }.map_err(|e| e.to_string())
    }
}

#[cfg(not(windows))]
mod imp {
    use super::RtExt;
    use wry::WebView;
    pub fn list(_: &WebView, cb: impl FnOnce(Vec<RtExt>) + 'static) -> Result<(), String> {
        cb(vec![]);
        Ok(())
    }
    pub fn set_enabled(
        _: &WebView,
        _: &str,
        _: bool,
        done: impl FnOnce() + 'static,
    ) -> Result<(), String> {
        done();
        Ok(())
    }
    pub fn remove(_: &WebView, _: &str, done: impl FnOnce() + 'static) -> Result<(), String> {
        done();
        Ok(())
    }
    /// Linux: nothing to register — the app serves and injects extensions itself (extlinux.rs).
    pub fn add(
        _: &WebView,
        path: &std::path::Path,
        done: impl FnOnce(Result<RtExt, String>) + 'static,
    ) -> Result<(), String> {
        let folder = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let found = path.parent().and_then(|dir| {
            crate::ext::list(dir, &[], None)
                .into_iter()
                .find(|e| e.folder == folder)
        });
        done(match found {
            Some(e) => Ok(RtExt {
                id: e.id,
                name: e.name,
                enabled: true,
            }),
            None => Err("no manifest.json in the extension folder".into()),
        });
        Ok(())
    }
}

pub use imp::*;
