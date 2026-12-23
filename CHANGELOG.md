# Changelog

## v1.1.21
- Viola on Linux: replace racing wheel fallback with one immediate scroll per uncancelled vertical event; preserve nested containers, horizontal and zoom gestures.
- Linux X11/XWayland: explicitly publish the website icon as _NET_WM_ICON on window mapping, retaining the existing launcher association.

## v1.1.20
- Linux NVIDIA: use CPU rasterization and disable hardware acceleration for packed web views to avoid SkiaGPUWorker EGL crashes; set RUSTPAKE_GPU=1 to opt back in.
- Viola: repair dropped vertical wheel chaining in nested scrolling areas and same-origin calendar frames.
- Linux: associate app windows with their existing desktop launcher so the website icon appears in the taskbar; restore icon on reopening.

## v1.1.19
- Viola: request desktop notification permission independently of unsupported Web Push; add a preview test using the newest unread announcement.
- Linux: add a Viola notification permission menu, remember the explicit choice per profile, and initialize it before page navigation without clearing login data.

## v1.1.18
- Background notifications mode keeps the browser alive after the window closes, including restored tabs. Enabled by default for Viola Workspace, configurable for other apps. Explicit Quit completely stops it.
- Start-on-login can launch the notification process in the background without opening a window. Reopening the app focuses its existing profile rather than creating a duplicate process.
- Existing app updates retain login data and settings; no notification permission is granted automatically.

## v1.1.17
- Windows: change the current site's saved notification permission directly from the app menu, without clearing login data; log native notification delivery events.
- Viola Workspace: when Web Push cannot subscribe, poll its existing authenticated inbox while the unlocked app stays open and display real website notifications with title, body and icon. A native push subscription takes priority. No background delivery while the process is closed.

## v1.1.16
- Packed app tabs prompt for notifications, camera, microphone, location and other permissions exposed by the web engine.
- Enable WebKitGTK media capture; replace unconditional Windows clipboard access with a permission prompt.

## v1.1.15
- Check GitHub Releases when the packer starts and automatically install a newer Windows build.
- Preserve packed app behavior: app-data executables do not replace themselves with the packer.

## v1.1.14 — 2026-11-26
- Pages can scroll again where a box inside them scrolls sideways (e.g. code blocks on gpui.rs): the
  Ctrl+wheel zoom listener now exists only while Ctrl is held (an always-on one stopped WebKit
  passing the wheel on to the page)
- Linux: ad blockers work. Extensions' `declarativeNetRequest` block lists are turned into WebKit
  content blockers (compiled once, then cached in `data/content-filters`), and `chrome.scripting`
  is real: registered content scripts (uBO Lite's YouTube ad scriptlets and cosmetic filters),
  `insertCSS`, `executeScript`. adblock-tester.com: 46/100 → 100/100 with uBO Lite; YouTube's
  player ad data is removed. Per-app / disabled extensions turn their blocking off
- Linux: the background page now gets messages sent while it was still starting (first page's
  content scripts were ignored); tabs have real ids for extensions
- Windows: built on Linux with mingw when CI is unavailable — `WebView2Loader.dll` sits next to
  rustpake.exe and is copied next to every app
- `RUSTPAKE_EVAL=<js>` test hook: prints that expression's JSON in each tab after page loads

## v1.1.13 — 2026-11-26
- Dashboard: apps it launched no longer stay behind as zombie processes after they exit

## v1.1.12 — 2026-11-26
- Settings could save an empty value (`"sleep_tabs_after": null`) into the app's JSON, and one bad
  value made the whole settings file fail to load; Settings no longer writes it and apps now ignore such values
- Linux extensions: no more busy polling — extension pages / content scripts are woken by the app when
  something changes (was 8 checks a second per background page; ~40× fewer wake-ups)

## v1.1.11 — 2026-11-25
- Much less memory with many tabs: restored tabs stay asleep until you open them, and background tabs
  unused for 10 minutes go to sleep (Linux: their web process ends, freeing all of its memory) and
  reload when opened. Tabs playing sound stay awake. Settings → Pages → "Sleep unused tabs" (Never … 1 hour)
- Test: 4 YouTube tabs at start 828 MB instead of ~2 GB

## v1.1.10 — 2026-11-25
- Linux: less memory — the toolbar, lock screen, Settings and extension pages now share one web
  process instead of one each (~45-70 MB saved per view; 7 processes → 3-4 for an app with extensions)
- Linux: the dashboard's RAM figure is real (PSS): it counted shared libraries once per process, so
  an app looked about twice as big as it is

## v1.1.9 — 2026-11-25
- Same as v1.1.8, whose Windows build failed (a Linux-only setting broke it)

## v1.1.8 — 2026-11-25
- Toolbar: a 🧩 Extensions button (like Chrome) lists every extension — show/hide each on the toolbar,
  open, options, on/off, remove; plus Chrome Web Store… and Manage extensions…
- Chrome Web Store opens inside the app (🧩 menu, or Settings → Extensions → Web Store); its
  "Add to Chrome" button — and a floating "Add to this app" button — installs into the app
- Linux: extension popups size to their content like Chrome and see the app's real page
  (uBlock Origin Lite showed "not a website"); popups get replies from the extension's background
- Linux: switching an extension on/off no longer removed the app's own page scripts (shortcuts, titles)

## v1.1.7 — 2026-11-25
- Each app's **Settings** has an **Extensions** section, like chrome://extensions: switch each extension
  on/off for that app, open its page or options, open its store page, remove it, or add one by link
- Dashboard → Extensions: an **Options** button per extension (opens it inside an app that uses it)
- Linux: extensions work (partly): content scripts and CSS run in pages (in their own script world),
  popup / options pages open, background scripts run in a hidden page, and chrome.storage / i18n /
  runtime messages work. Network-blocking APIs (declarativeNetRequest, e.g. uBlock Origin Lite) don't

## v1.1.6 — 2026-11-25
- Linux + NVIDIA: videos (YouTube, Twitch, …) play — the page process crashed in the NVIDIA GL driver
  through WebKit's GStreamer GL video sink, which left the page frozen; that sink is now off on NVIDIA
- A page whose web process crashes is reloaded automatically (and logged to data/app.log) instead of
  staying frozen
- Linux: sign-in redirects, ads and other iframes no longer open in the browser — only real link clicks
  to other sites do; youtu.be, t.me, x.com/t.co … count as the same site
## v1.1.5 — 2026-11-25
- Linux: downloads are saved again (to Downloads, with a "Downloaded …" message) — WebKitGTK needs a
  file:// destination
- Linux: pages scroll normally (the tab area is no longer inside a GtkScrolledWindow)
- Popups and new-window links (sign-in windows, target=_blank) open inside the app instead of the browser
- Linux: a message tells you when the GStreamer codecs videos need (YouTube) are missing:
  `sudo apt install gstreamer1.0-plugins-bad gstreamer1.0-libav`

## v1.1.4 — 2026-11-24
- Apps reopen at the size you left them (Linux: they came back smaller / wider every launch)
- **Start in the centre** is on by default and centres every launch: on the monitor the window was on,
  or the one under the mouse for a new app; windows always fit on the monitor
- Manager → ⚙ Settings opens the app's own Settings screen (starts the app if needed, after the PIN if
  locked); the raw JSON is still there under "Edit JSON…"

## v1.1.3 — 2026-11-24
- Linux: **Pin on top works** — apps run through XWayland on Wayland desktops (GNOME/KDE ignore
  "always on top" and window positions for native Wayland apps); `RUSTPAKE_WAYLAND=1` keeps native Wayland
- Linux: floating toolbar is one solid colour (no lighter box around it, also when the window is unfocused),
  fades in/out smoothly, and leaves nothing behind when it hides

## v1.1.2 — 2026-11-24
- Linux/Wayland: pages are sized to the real window content (no strip under the title bar, no clipped
  right/bottom edge); the window no longer grows a little on every launch
- Floating toolbar also appears when the mouse leaves the page through the top (towards the title bar)
- ⋮ / tray menu regrouped (window · tabs · settings & lock · extensions · desktop · data · quit);
  on Linux the shortcuts are a right-aligned column
- New app: options grouped into Window / Browsing / App; "Start in the centre" and "DevTools" on by default

## v1.1.1 — 2026-11-24
- Linux: the page fills the whole window again after resize / maximize (no grey strip at the bottom)
- Linux: the floating toolbar appears at the top edge, hides when the mouse leaves, shows above new tabs
  and is transparent around the pill (toolbar, lock and settings sit in their own top layer)
- Linux: the Settings screen no longer shows over the page at startup; the PIN lock shows and unlocks correctly
- Linux: windows open centred at the right size; updating an app keeps it executable
- Toolbar also hides when the mouse goes back into the page (all platforms)
- Dark dropdowns and number boxes in the manager and Settings (no light system widgets);
  Linux wording ("Start on login", "desktop app", extensions are Windows-only)

## v1.1.0 — 2026-11-24
- **Linux / Ubuntu support**: new `rustpake-linux-x86_64` download, with the manager, packing, tabs, toolbar, ⋮ menu, tray,
  PIN lock, settings and multiple accounts all working (WebKitGTK)
- Linux: desktop shortcut and app-menu launcher (`.desktop`), Start on login (XDG autostart), RAM per app and force stop
  in the manager, zenity/kdialog folder picker, copy link via wl-copy/xclip
- Chrome extensions remain Windows-only
- CI builds and smoke-tests the Linux binary on every push

## v1.0.3 — 2026-11-23
- PIN lock unlocks by itself as soon as the full PIN is typed (no Enter needed). Works for PINs set or
  changed from this version on; older PINs still use Enter until you set the PIN again

## v1.0.2 — 2026-11-23
- **Ctrl + mouse wheel zooms** smoothly in and out on every website (also touchpad pinch); the toolbar % updates
  and the zoom is remembered like Ctrl+/-

## v1.0.1 — 2026-11-22
- Portable zip always keeps apps next to `rustpake.exe`, even on a PC that already has `C:\mtrrust`

## v1.0.0 — 2026-11-22
- **Downloads for sharing**: `rustpake-setup.msi` (per-user install, Start menu + desktop shortcut, no admin),
  `rustpake-portable.zip` (apps live next to the exe) and the plain `rustpake.exe`
- **Smart default apps folder**: `C:\mtrrust` if it exists, the portable folder, else `<user folder>
ustpake` —
  works on PCs without a C: data drive; the manager remembers the folder you pick
- PIN lock screen: the 👁 button now shows / hides the PIN (Edge's own reveal icon is hidden)
- ⧉ Copy link works (native clipboard) and shows "Link copied"
- F11: a "Press F11 or Esc to exit full screen" hint, shown below the floating toolbar
- Floating toolbar grows with the number of tabs; tabs are wider and a bit shorter; the tab strip scrolls with the
  mouse wheel and keeps the active tab in view
- ⋮ menu always opens below the floating toolbar
- README rewritten

## v0.11.0 — 2026-11-22
- **Manager: Close and Force stop** for running apps (Force stop ends the app and all its WebView2 processes)
- **Manager: live usage per app** — RAM (app + WebView2 processes), GPU % and video memory, disk (folder / data),
  extension data (extension files + their stored data); refreshed every few seconds
- **New confirm dialogs** in the manager (delete, force stop, update a running app, remove extension)
- **All Chrome shortcuts**, changeable in Settings → Keyboard shortcuts (click, press keys; ↺ resets one; Reset all):
  Ctrl+T, Ctrl+W/Ctrl+F4, Ctrl+Shift+T (reopen closed tab), Ctrl+Tab/Ctrl+PgDn, Ctrl+Shift+Tab/Ctrl+PgUp,
  Ctrl+1…8, Ctrl+9, Ctrl+L/Alt+D/F6, F5/Ctrl+R, Ctrl+Shift+R/Shift+F5, Alt+←/→, Alt+Home, F11 (Esc leaves),
  Ctrl+=/-/0, Ctrl+P, Ctrl+F (find), Ctrl+Shift+I/F12, Ctrl+Shift+P/L/N, Ctrl+, , Ctrl+Shift+Q, plus copy link
  and minimize (no default key). Stored as `"shortcuts"` in the app JSON.
- ⋮ menu opens right under the ⋮ button at any window size, zoom and toolbar style
- "Update available" no longer shows for an app that was just updated (the JSON's `built_with` is ignored)

## v0.10.1 — 2026-11-22
- Settings → Pages: **Open links in new tabs** switch (off = links that open a new window load in the same tab)
- Toolbar: hand cursor on the tab close ✕, tabs and buttons (text cursor only on the current tab's title)
- Address editor closes when you click anywhere outside it (in the toolbar or in the page)

## v0.10.0 — 2026-11-22
- **Settings inside every app** (⋮ → Settings…, `Ctrl+,`): set, change or remove the PIN (the current PIN is required),
  auto-lock time, start centred / maximized / hidden, pin on top, hide to tray, start with Windows, toolbar on/off,
  floating or fixed style, toolbar size, reopen tabs, multiple accounts, new-tab page, other sites in browser,
  right-click menu, DevTools, default zoom, user agent. PIN, lock time, pin on top and Windows start apply at once;
  "Save & restart" applies the rest. "Edit JSON…" still opens the raw settings file.
- **New rustpake icon**, embedded in rustpake.exe at build time (`assets/rustpake.ico`, `build.rs`), so Explorer,
  the taskbar and shortcuts show it; also used for the manager window and as the fallback app icon

## v0.9.1 — 2026-11-22
- New, clean address editor: one rounded field with a lock icon (green for https), placeholder, Enter hint, and small
  icon buttons for "use as new-tab page" (home), Go (→) and Cancel (✕) — no orange button or checkbox any more

## v0.9.0 — 2026-11-22
- **Multiple accounts in one app**: 👤+ button, ⋮ → "New tab with another account" or `Ctrl+Shift+N` opens a tab
  with its own separate login (own cookies / storage), even for the same site. Each account tab has a coloured
  number badge; links opened from it stay in that account; account tabs come back after a restart with their login.
  On by default; turn off with the "Multiple accounts" option, `"multi_account": false` or `--no-multi-account`.
- **App icons without the white box**: the icon now comes from the site's own transparent PNG / ICO (web manifest,
  `<link rel=icon>`), and a solid background around a logo is made transparent. Fixes the white square in the
  title bar and taskbar.
- **Floating toolbar animation**: it slides and fades in when the mouse reaches the top and animates out when it leaves

## v0.8.0 — 2026-11-22
- **PIN lock**: protect an app with a PIN (manager "PIN lock" box, `--pin`, or ⋮ → PIN lock…). The page is hidden
  (window title too) until the PIN is entered. Lock any time with `Ctrl+Shift+L` or the 🔒 button. Locks again after
  5 min / 10 min / 30 min / 1 h / 1 day / 5 days / 30 days or never (`"lock_timeout"` minutes). Wrong PINs slow down.
- **Start in the centre** option (`"center": true`, `--center`)
- Toolbar icons redrawn as crisp, centred SVG icons
- Click the current tab's title to edit its address, like a browser address bar
- Manager: removed the orange marker on the selected page

## v0.7.0 — 2026-11-22
- **Floating toolbar** (new default, `"toolbar_style": "hover"`): move the mouse to the top edge and a
  compact control pill appears — ← → ⟳ address, tabs, zoom − % +, extensions, 📌 pin, ⛶ fullscreen,
  ⧉ copy link, ↗ open in browser, ⋮ menu. It hides when the mouse leaves; the page uses the whole
  window. `"toolbar_style": "bar"` keeps the classic fixed bar.
- **Launch from the manager works** again (it failed with "The request is not supported (os error 50)")
- **Update / Delete a running app**: the manager now closes the app first instead of failing
  with "file is being used by another process"
- **New manager UI**: clearer pages with numbered steps, labelled buttons (Launch, Update, Settings,
  Folder, Shortcut, Delete), running/stopped state, feedback for every action, sizes that adapt to any
  window (sidebar collapses on narrow windows), `Ctrl` `+`/`-`/`0` UI size
- **Browse… button** for the apps folder (Windows folder picker)
- rustpake.exe has its own icon (also the default icon for apps whose site has no favicon)

## v0.6.0 — 2026-11-22
- **Address bar**: only real addresses open as sites (scheme, a host with a letter TLD, `localhost`
  or an IP, optional port); anything else is a Google search (`hosting.rmr-soft` no longer opens a
  dead `https://hosting.rmr-soft`). Shows the current URL; `Esc` returns focus to the page.
- **Sites you open stay in the app**: typed addresses, the new tab page, restored tabs and
  "Open link in new tab" are no longer bounced to the default browser by `external_links`
  (restored tabs on another site used to load as a blank page)
- **Chrome-sized top bar**: 40 px, 13 px tab text, 16 px icons at 100% Windows scaling; scales only
  with Windows DPI (not screen width). New `toolbar_scale` setting (default `1.0`).
- Tabs fall back to the app icon when a site has no favicon (and to the host name without a title)
- Extension button toggles its popup (click again to close); disabling closes it
- Right-click ＋ only changes the new tab page (it also navigated the current tab)
- Toolbar keyboard shortcuts work when the bar has focus (`Ctrl+T/W/L/Tab`, `F11`, zoom, …)
- **Security**: web pages can only send page shortcuts to the app (previously any site could change
  settings, remove extensions or ask the app to open local files)
- Window state isn't saved while minimized / in the tray / fullscreen (it reopened oversized and
  un-maximized); a window saved off-screen is centred again
- `zoom` in the app JSON applies again (the remembered Ctrl +/- zoom used to override it forever)
- A broken `inject_js` no longer disables the app's shortcuts and tab titles
- GUI: desktop shortcut works (child processes had invalid handles), launch errors are shown,
  `URL | extensions` bulk lines no longer become an app named after the URL, apps folder shown
  without doubled backslashes, auto-zoom capped at 125% (`Ctrl` `+`/`-` still works)
- CLI: `rustpake --update <app.exe>` rebuilds an app with this version (keeps login and settings)
- Diagnostics: `datapp.log`; `RUSTPAKE_DEBUG_PORT=9222` exposes the WebViews over CDP for testing

## v0.5.2 — 2026-11-21
- **GUI fits any screen**: opens at ~80% of the monitor, centred; everything scales with the window
  (bigger text on large / high-res screens); `Ctrl` `+` `−` `0` for your own zoom (remembered)
- App cards: buttons no longer lose clicks during the auto-refresh; instant feedback toasts;
  errors are shown as toasts on every page
- App top bar scales up on large screens (taller bar, bigger text and icons)

## v0.5.1 — 2026-11-21
- ＋ sits right after the last tab (like Chrome)
- **Address bar**: 🌐 button or `Ctrl+L` / `F6` — edit the current tab's URL (or type a search)
- **New tab page**: right-click ＋ (or tick "New tab page" in the address bar) to change what ＋ /
  `Ctrl+T` opens — saved as `new_tab_url` in the app JSON
- No build warnings

## v0.5.0 — 2026-11-21
- **Extensions really load now**: registered through the WebView2 API (v0.4 relied on a path that
  silently failed). Popups open at the real extension id; load errors are logged.
- **Live extension control** (no restart): enable/disable/remove from the toolbar right-click menu,
  ⋮ → Extensions, or the new *Manage extensions* window (also adds new ones from a Web Store link)
- **Shared extension library** `C:\mtrrust\_extensions` — one copy, switched on/off per app
- Toolbar: **← → ⟳** back / forward / reload
- Fixed: "Open link in new tab" in the link right-click menu did nothing
- **New rustpake GUI**: sidebar with *My apps* (launch, update, settings, folder, shortcut, delete,
  running status, update-available badge, search, Update all), *New app*, *Bulk create*,
  *Extensions* (library + per-app toggles)
- Apps record which rustpake built them → one-click update keeps login, settings and extensions
- `data\extensions_runtime.json` diagnostics

## v0.4.0 — 2026-11-21
- **Tabs / tab groups** with restore; right-click link → new tab / browser / copy; middle & Ctrl+click
- **Top bar**: tabs, extension buttons (open popup), 📌 pin on top, ⋮ menu
- **Extension popups & options** in a centred window; enable/disable per extension from tray/⋮
- Extensions keep their Web Store id (key from CRX) so popups work
- **Sign-in popups** (Google, Microsoft, Apple, Facebook, GitHub, captchas) open as real popups
- **C:\mtrrust\<Name>\** folder per app (exe + json + data); portable by default
- Extensions pre-installed at pack time → app folder is complete and shareable
- **No VC++ runtime needed** (static CRT) — copy folder, double-click, works
- Tray/⋮: Start with Windows, desktop shortcut, open app folder, clear data & log out
- **Bulk create** (GUI tab + `--bulk file`), desktop shortcut option
- Release ships `rustpake.exe` + a ready `Telegram.zip` app folder

## v0.3.0 — 2026-11-21
- **Chrome extensions**: paste Web Store links (GUI, JSON or `-e`); auto-downloaded & unpacked on launch
- **Per-app `<Name>.json` settings** next to the exe — edit and restart, no rebuild
- Share `exe + json` to another PC; extensions install automatically there
- **Portable mode** (`--portable` / `"portable": true`): login data next to the exe
- Tray: *Edit settings…* and *Open data folder*; `Ctrl+,` opens settings
- CI test: installs uBlock Origin Lite from its Web Store link

## v0.2.0 — 2026-11-21
- **GUI packer**: double-click `rustpake.exe` → form with URL, name, icon picker, presets, options, Launch / Show in folder
- Apps saved to the Desktop by default
- Console window auto-closes when the GUI is opened from Explorer
- `--cli` flag for the text-mode prompt
- CI smoke-tests the GUI too

## v0.1.1 — 2026-11-21
- README: download link, quick start, tested benchmarks (621 ms pack, 2.5 MB exe)
- Version bump

## v0.1.0 — 2026-11-21
- First release: single-binary packer + runtime (Rust, wry/WebView2)
- Sub-second packing, favicon → exe icon, GUI subsystem for packed apps
- Persistent per-app profile (logins survive reboot), window state + zoom memory
- Tray mode, single instance, external links in browser, downloads to Downloads
- Custom CSS/JS, user agent, zoom, devtools, keyboard shortcuts
- GitHub Actions: test, build, pack Telegram.exe, smoke test, release on tag
