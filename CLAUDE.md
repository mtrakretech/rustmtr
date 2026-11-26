# rustpake (repo: mtrakretech/rustmtr) — guide for Claude Code

Turns any URL into a small Windows desktop app (Rust + WebView2), like Pake but packing takes under a second.
Owner: MTR. Main target: **Windows 10/11**. Local checkout: `E:\rustmtr\rustmtr`. Apps install to `C:\mtrrust`.

## Always
- `git pull` before working. Commit small, focused fixes and push to `main`. Releases = tag `vX.Y.Z` → GitHub Actions
  builds and publishes `rustpake.exe`, `rustpake-setup.msi` (WiX v5, `installer/rustpake.wxs`),
  `rustpake-portable.zip` (+ `rustpake.portable` marker) and `Telegram.zip`.
- After every release's CI finishes, download its assets to `E:\rustmtr\releases\vX.Y.Z\`
  (`gh release download vX.Y.Z -R mtrakretech/rustmtr --clobber`). On Linux (`~/Projects/rustmtr/releases/vX.Y.Z/`)
  always follow with `chmod +x rustpake-linux-x86_64` — GitHub downloads drop the executable bit, and the
  file manager then says "Could Not Display … no app for Executable files".
- Bump `version` in `Cargo.toml` + add a `CHANGELOG.md` entry for every release.
- `cargo build --release` must have **0 warnings**; `cargo test` must pass; `cargo fmt`.
- Embedded HTML/JS lives in Rust raw strings. After editing JS, extract it and run `node --check` on it
  (a syntax error = a blank toolbar / dead GUI with no visible error).
- Test on the real machine: build, pack a test app, run it, check the folder and the `data\*.json` diagnostics.

## How it works
One binary, two modes (`src/main.rs`):
- **No payload attached** → packer: GUI (`gui.rs`) when started with no args, CLI (`pack.rs`) with args.
- **Payload attached** (`[json][u64 len]["RPAKE01\0"]` at the end of the exe, `config.rs`) → runs as the app (`runtime.rs`).

Packing = copy own exe, set the icon + GUI subsystem with `editpe`, append the config. No compiler is needed.

## Layout of a packed app
```
C:\mtrrust\
  rustpake.exe            packer GUI / CLI
  _extensions\<id>\       shared extension library (unpacked CRX, manifest "key" set so id = store id)
  <Name>\<Name>.exe       app
  <Name>\<Name>.json      settings; overrides the embedded config, edited live (patch_settings)
  <Name>\data\profile\    WebView2 user data (login), portable
  <Name>\data\window.json, session.json (tabs), extensions_runtime.json (diagnostics)
```

## Files
- `config.rs` — `AppConfig` (serde defaults!), payload read/write, `read_app(exe)`, settings JSON merge/patch,
  `data_dir()` (portable → `exe_dir\data`), `ext_dir()` (shared → `<root>\_extensions`).
- `pack.rs` — CLI, `build()`, `app_program()` (editpe), `update_app()`, `delete_app()`, bulk, favicon fetch,
  desktop shortcut (PowerShell WScript.Shell).
- `gui.rs` — rustpake manager window: My apps / New app / Bulk / Extensions. HTML in `src/gui_page.html` (include_str!, check with node --check).
  IPC: JSON `{cmd: ...}` → `enum Msg` (serde tag `cmd`, snake_case). Slow work runs in threads; results come back via `evaluate_script`.
  `RUSTPAKE_PAGE=new|bulk|exts` env var opens a page directly (for screenshots).
- `runtime.rs` — app window: tao window + child WebViews (one per tab) + toolbar WebView (`BAR_HTML`),
  page script `PAGE_JS` (shortcuts, title/url/favicon reporting, link right-click menu), muda menus
  (tray + ⋮ + extension right-click), Manage-extensions window (`MANAGE_HTML`), extension popup windows,
  single instance (localhost TCP port from the app name), autostart (HKCU Run), clear data (marker + restart),
  PIN lock overlay (`LOCK_HTML`), in-app Settings overlay (`src/app_settings.html`, IPC `s_ready`/`s_save`/`s_close`),
  account tabs (WebView2 profile `accountN`).
- `build.rs` + `assets/rustpake.ico|png` — rustpake's own icon (embedded with winresource; `brand_icon()` loads the png).
- `ext.rs` — Web Store link → id, CRX download (clients2.google.com), CRX3 → zip, public key → manifest `key`,
  `list()` → `ExtInfo` (popup/options/icon), install/sync.
- `wv2.rs` — direct WebView2 COM (`ICoreWebView2Profile7`): list / add / enable / remove extensions with real
  runtime ids. wry's own `with_extensions_path` failed silently, so it is NOT used — extensions are added via `wv2::add`.

## Key versions
wry 0.57, tao 0.37, tray-icon 0.26 (muda), webview2-com 0.39, windows 0.62, editpe 0.2, ureq 3, zip.
Static CRT via `.cargo/config.toml` (no VC++ redistributable needed). CI: `.github/workflows/release.yml`
(windows-latest: test, build, VC runtime check, pack + smoke test, extension test, bulk test, GUI smoke).

## Linux (Ubuntu) port
Builds natively on Ubuntu (dual boot; checkout `~/Projects/rustmtr/rustmtr`). WebKitGTK instead of WebView2:
- Child webviews go into one `gtk::Fixed` per window (`build_child`). wry only honours `set_bounds` there.
- Extra accounts = separate leaked `WebContext` per account (`data/profile/accountN`, in `make_tab`).
- Linux impls behind `#[cfg(not(windows))]`: autostart/shortcut `.desktop` files (`pack::desktop_entry`),
  `/proc` usage + kill (`gui.rs`), zenity/kdialog picker, wl-copy/xclip clipboard, `show_menu` (gtk).
- `wv2.rs` (extensions) is Windows-only; editpe is a Windows-only dependency. Linux extensions = `extlinux.rs`:
  `rpext://<id>/…` scheme serves the files, `ext_shim.js` is the chrome.* stand-in (storage/i18n/messages via
  the `rpx` script-message handler + polling), content scripts = WebKit user scripts (ISOLATED → world
  `rpext-<id>`), background scripts run in a hidden page. Custom schemes can't do sync XHR.
- Linux ad blocking: `dnr.rs` converts DNR block/allow rules to WebKit content-blocker JSON (redirect,
  header and regex rules skipped — one bad regex makes WebKit reject the whole list); `extlinux::filters`
  compiles via `WebKitUserContentFilterStore` (FFI, cached by a hash of the inputs) and adds it to every
  tab. `scripting.registerContentScripts` entries are saved in `ext_storage/<id>.scripts.json` and injected
  like manifest content scripts. `insertCSS` = adopted constructed stylesheet (user sheets don't reach
  loaded pages; `<style>` hits CSP). Test: adblock-tester.com, `RUSTPAKE_EVAL='typeof ytInitialPlayerResponse.adPlacements'`.
- A permanent non-passive `wheel` listener in page JS breaks WebKit scroll chaining out of inner
  scroll boxes — only attach one while needed.
- Wayland: tao `inner_size` includes CSD (title bar + shadow) → `win_size` uses the GTK content allocation;
  a size-allocate hook sends `UserEvent::Relayout`. Two layers in a `gtk::Overlay` (tabs / bar+overlays).
- Linux runs apps with `GDK_BACKEND=x11` (XWayland, set in main.rs) so pin / positions work; WebKitGTK can't
  show sibling views through a transparent one → the bar is a solid pill (`html.solid`) faded with GTK opacity (`fade`).
- Test hooks: `RUSTPAKE_TRACE=1` (IPC + GTK widget tree on stderr), `RUSTPAKE_SHOWBAR=1` (show the floating
  toolbar at start). Visual tests: `Xvfb :77` + `xdotool` + `import` with `GDK_BACKEND=x11`; real Wayland
  screenshots via the xdg-desktop-portal Screenshot call (non-interactive).
- CI job `linux` (ubuntu-24.04, xvfb smoke test) publishes `rustpake-linux-x86_64`.

## Rules learned the hard way
- Every WebView in one profile must be created with identical environment options (`base_builder`).
- Child webviews: `build_as_child` + `set_bounds` on resize; logical coordinates.
- Don't re-render HTML lists on a timer if nothing changed (it eats clicks).
- In-page menus: close-on-mousedown must ignore clicks inside the menu (`composedPath`).
- Python/sed edits against rustfmt'd code silently miss — verify every edit applied.
