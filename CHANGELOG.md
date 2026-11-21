# Changelog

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
