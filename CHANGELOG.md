# Changelog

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
