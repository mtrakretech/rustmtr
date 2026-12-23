//! Native permission prompts for packed website tabs.
use wry::WebView;

#[cfg(windows)]
mod platform {
    use super::*;
    use std::cell::RefCell;
    use webview2_com::Microsoft::Web::WebView2::Win32::*;
    use windows::core::{Interface, HSTRING, PWSTR};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    use wry::WebViewExtWindows;

    thread_local! {
        static PENDING: RefCell<Vec<Box<dyn FnOnce()>>> = RefCell::new(Vec::new());
    }

    // Modal dialogs must run outside WebView2's COM event callback.
    pub fn drain() {
        let pending = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
        for f in pending {
            f();
        }
    }

    fn label(kind: COREWEBVIEW2_PERMISSION_KIND) -> Option<&'static str> {
        Some(match kind {
            COREWEBVIEW2_PERMISSION_KIND_MICROPHONE => "use your microphone",
            COREWEBVIEW2_PERMISSION_KIND_CAMERA => "use your camera",
            COREWEBVIEW2_PERMISSION_KIND_GEOLOCATION => "access your location",
            COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS => "show notifications",
            COREWEBVIEW2_PERMISSION_KIND_CLIPBOARD_READ => "read your clipboard",
            COREWEBVIEW2_PERMISSION_KIND_LOCAL_FONTS => "access local fonts",
            COREWEBVIEW2_PERMISSION_KIND_OTHER_SENSORS => "access device sensors",
            COREWEBVIEW2_PERMISSION_KIND_MIDI_SYSTEM_EXCLUSIVE_MESSAGES => "access MIDI devices",
            COREWEBVIEW2_PERMISSION_KIND_MULTIPLE_AUTOMATIC_DOWNLOADS => {
                "download multiple files automatically"
            }
            COREWEBVIEW2_PERMISSION_KIND_FILE_READ_WRITE => "read or write selected files",
            COREWEBVIEW2_PERMISSION_KIND_AUTOPLAY => "autoplay media",
            COREWEBVIEW2_PERMISSION_KIND_WINDOW_MANAGEMENT => "manage windows and displays",
            _ => return None,
        })
    }

    pub fn attach(view: &WebView, wake: impl Fn() + 'static) -> windows::core::Result<()> {
        unsafe {
            if let Ok(web) = view.webview().cast::<ICoreWebView2_24>() {
                let _ = web.add_NotificationReceived(
                    &webview2_com::NotificationReceivedEventHandler::create(Box::new(|_, _| {
                        crate::runtime::applog("WebView2 notification received");
                        Ok(())
                    })),
                    &mut 0,
                );
            }
            view.webview().add_PermissionRequested(
                &webview2_com::PermissionRequestedEventHandler::create(Box::new(move |_, args| {
                    let Some(args) = args else { return Ok(()) };
                    let mut kind = COREWEBVIEW2_PERMISSION_KIND::default();
                    args.PermissionKind(&mut kind)?;
                    let Some(label) = label(kind) else {
                        return Ok(());
                    };
                    let mut uri = PWSTR::null();
                    args.Uri(&mut uri)?;
                    let uri = webview2_com::take_pwstr(uri);
                    let deferral = args.GetDeferral()?;
                    PENDING.with(|p| {
                        p.borrow_mut().push(Box::new(move || {
                            let title: Vec<u16> =
                                "Website permission".encode_utf16().chain([0]).collect();
                            let message: Vec<u16> = format!(
                                "{uri}

Allow this site to {label}?"
                            )
                            .encode_utf16()
                            .chain([0])
                            .collect();
                            let allow = MessageBoxW(
                                std::ptr::null_mut(),
                                message.as_ptr(),
                                title.as_ptr(),
                                MB_YESNO
                                    | MB_ICONQUESTION
                                    | MB_DEFBUTTON2
                                    | MB_SETFOREGROUND
                                    | MB_TOPMOST,
                            ) == IDYES;
                            let _ = args.SetState(if allow {
                                COREWEBVIEW2_PERMISSION_STATE_ALLOW
                            } else {
                                COREWEBVIEW2_PERMISSION_STATE_DENY
                            });
                            if let Ok(a) = args.cast::<ICoreWebView2PermissionRequestedEventArgs2>()
                            {
                                let _ = a.SetHandled(true);
                            }
                            if let Ok(a) = args.cast::<ICoreWebView2PermissionRequestedEventArgs3>()
                            {
                                let _ = a.SetSavesInProfile(true);
                            }
                            let _ = deferral.Complete();
                        }))
                    });
                    wake();
                    Ok(())
                })),
                &mut 0,
            )
        }
    }
    pub fn notification_settings(view: &WebView) -> Result<(), String> {
        let url = view.url().map_err(|e| e.to_string())?;
        let uri = url::Url::parse(&url).map_err(|e| e.to_string())?;
        if !matches!(uri.scheme(), "http" | "https") {
            return Err("Open a website first".into());
        }
        let origin = uri.origin().ascii_serialization();
        let title: Vec<u16> = "Website notifications".encode_utf16().chain([0]).collect();
        let message: Vec<u16> = format!("{origin}: Allow notifications? Yes = Allow, No = Block, Cancel = keep current setting.").encode_utf16().chain([0]).collect();
        unsafe {
            let profile = view
                .webview()
                .cast::<ICoreWebView2_13>()
                .and_then(|v| v.Profile())
                .and_then(|p| p.cast::<ICoreWebView2Profile4>())
                .map_err(|e| e.to_string())?;
            let answer = MessageBoxW(
                std::ptr::null_mut(),
                message.as_ptr(),
                title.as_ptr(),
                MB_YESNOCANCEL | MB_ICONQUESTION | MB_DEFBUTTON3 | MB_SETFOREGROUND | MB_TOPMOST,
            );
            let state = match answer {
                IDYES => COREWEBVIEW2_PERMISSION_STATE_ALLOW,
                IDNO => COREWEBVIEW2_PERMISSION_STATE_DENY,
                _ => return Ok(()),
            };
            let handler =
                webview2_com::SetPermissionStateCompletedHandler::create(Box::new(move |result| {
                    crate::runtime::applog(&format!(
                        "Notification permission for {origin}: {result:?}"
                    ));
                    Ok(())
                }));
            profile
                .SetPermissionState(
                    COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS,
                    &HSTRING::from(uri.origin().ascii_serialization()),
                    state,
                    &handler,
                )
                .map_err(|e| e.to_string())
        }
    }
}

#[cfg(windows)]
pub use platform::{attach, drain, notification_settings};

#[cfg(target_os = "linux")]
pub fn attach(view: &WebView, profile: std::path::PathBuf) {
    use gtk::prelude::*;
    use webkit2gtk::SettingsExt;
    use webkit2gtk::*;
    use wry::WebViewExtUnix;

    let web = view.webview();
    // WebKitGTK leaves persistence of desktop notification permissions to its host.
    // Store only explicit settings for Viola's exact first-party origin.
    let saved = profile.join("viola-notification-permission");
    if let Some(context) = web.context() {
        use webkit2gtk::WebContextExt;
        let file = saved.clone();
        let initialize = move |context: &webkit2gtk::WebContext| {
            let origin = SecurityOrigin::for_uri("https://workspace.violakrd.com");
            match std::fs::read_to_string(&file).as_deref() {
                Ok("allow") => context.initialize_notification_permissions(&[&origin], &[]),
                Ok("deny") => context.initialize_notification_permissions(&[], &[&origin]),
                _ => {}
            }
        };
        initialize(&context);
        context.connect_initialize_notification_permissions(initialize);
    }
    if let Some(settings) = WebViewExt::settings(&web) {
        settings.set_enable_media_stream(true);
        settings.set_enable_webrtc(true);
    }
    web.connect_permission_request(|web, request| {
        let action = if let Some(media) = request.downcast_ref::<UserMediaPermissionRequest>() {
            match (media.is_for_audio_device(), media.is_for_video_device()) {
                (true, true) => "use your microphone and camera".into(),
                (true, false) => "use your microphone".into(),
                (false, true) => "use your camera".into(),
                (false, false) => "capture your screen".into(),
            }
        } else if request.is::<NotificationPermissionRequest>() {
            "show notifications".into()
        } else if request.is::<GeolocationPermissionRequest>() {
            "access your location".into()
        } else if request.is::<PointerLockPermissionRequest>() {
            "lock your mouse pointer".into()
        } else if request.is::<DeviceInfoPermissionRequest>() {
            "access media device information".into()
        } else if request.is::<MediaKeySystemPermissionRequest>() {
            "access protected media".into()
        } else if let Some(storage) = request.downcast_ref::<WebsiteDataAccessPermissionRequest>() {
            format!(
                "let {} access its website data on {}",
                storage.requesting_domain().unwrap_or_default(),
                storage.current_domain().unwrap_or_default()
            )
        } else {
            format!("use {}", request.type_().name())
        };
        let page = web.uri().unwrap_or_default();
        let parent = web
            .toplevel()
            .and_then(|w| w.downcast::<gtk::Window>().ok());
        let dialog = gtk::MessageDialog::new(
            parent.as_ref(),
            gtk::DialogFlags::MODAL,
            gtk::MessageType::Question,
            gtk::ButtonsType::None,
            &format!(
                "Page: {page}

Allow this page or an embedded site to {action}?"
            ),
        );
        dialog.set_title("Website permission");
        dialog.add_button("Deny", gtk::ResponseType::No);
        dialog.add_button("Allow", gtk::ResponseType::Yes);
        dialog.set_default_response(gtk::ResponseType::No);
        let request = request.clone();
        dialog.connect_response(move |dialog, response| {
            if response == gtk::ResponseType::Yes {
                request.allow();
            } else {
                request.deny();
            }
            dialog.close();
        });
        dialog.show_all();
        true
    });
}

#[cfg(target_os = "linux")]
pub fn notification_settings(view: &WebView, profile: &std::path::Path) -> Result<bool, String> {
    use gtk::prelude::*;
    use wry::WebViewExtUnix;
    let url = view.url().map_err(|e| e.to_string())?;
    if !url.starts_with("https://workspace.violakrd.com/") {
        return Err("Open Viola Workspace first".into());
    }
    let parent = view
        .webview()
        .toplevel()
        .and_then(|w| w.downcast::<gtk::Window>().ok());
    let dialog = gtk::MessageDialog::new(parent.as_ref(), gtk::DialogFlags::MODAL, gtk::MessageType::Question, gtk::ButtonsType::None, "Allow notifications from https://workspace.violakrd.com? The app will restart without clearing your login.");
    dialog.set_title("Website notifications");
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button("Block", gtk::ResponseType::No);
    dialog.add_button("Allow", gtk::ResponseType::Yes);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let result = dialog.run();
    dialog.close();
    let value = match result {
        gtk::ResponseType::Yes => "allow",
        gtk::ResponseType::No => "deny",
        _ => return Ok(false),
    };
    std::fs::write(profile.join("viola-notification-permission"), value)
        .map_err(|e| e.to_string())?;
    Ok(true)
}
