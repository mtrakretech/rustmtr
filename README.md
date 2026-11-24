# rustpake

Turn any URL into a tiny, fast Windows desktop app — like [Pake](https://github.com/tw93/pake), but **packing takes under a second** and needs no Rust, Node or compiler on your machine.

```powershell
rustpake https://web.telegram.org/a/ --name Telegram --tray
# ✔ https://web.telegram.org/a/ → Telegram.exe (2.5 MB) in 621 ms
```

## Download

From the **[latest release](https://github.com/mtrakretech/rustmtr/releases/latest)** pick one:

| File | For |
|---|---|
| **`rustpake-setup.msi`** | Normal install: Start menu + desktop shortcut, uninstall from Settings → Apps. No admin rights needed (installs for the current user). |
| **`rustpake-portable.zip`** | Unzip anywhere (USB stick, `D:\`, …) and run `rustpake.exe`. Apps are created next to it. |
| **`rustpake.exe`** | The single exe on its own. |

Needs Windows 10/11 with Microsoft Edge WebView2 (built into Windows 11 and most Windows 10 PCs). Nothing else.

**Where apps go:** `C:\mtrrust` if that folder already exists, the portable folder when using the zip, otherwise
`C:\Users\<you>\rustpake` — so it works on any PC whatever its drive letters. Change it any time with the 📂 button
(the manager remembers your choice).

## Linux (Ubuntu 22.04+ / Debian / Fedora …)

Download **`rustpake-linux-x86_64`** from the release (or build it, below), then:

```bash
sudo apt install libwebkit2gtk-4.1-0 libayatana-appindicator3-1   # runtime libs (most desktops have them)
chmod +x rustpake-linux-x86_64 && ./rustpake-linux-x86_64          # manager window
./rustpake-linux-x86_64 https://web.telegram.org/a/ --name Telegram --tray --shortcut
```

Everything works the same as on Windows. These parts differ:
- Apps are a single file with no `.exe` extension, in `~/rustpake/<Name>/` by default.
- **Create desktop shortcut** adds a `.desktop` launcher to the app menu (Activities) and to the desktop.
- **Start on login** writes `~/.config/autostart/rustpake-<Name>.desktop`.
- The web engine is WebKitGTK instead of WebView2, so **Chrome extensions are not supported**
  (they are ignored, and everything else works). The manager shows RAM per app but no GPU figures.
- Copy link uses `wl-copy` (Wayland) or `xclip`/`xsel` (X11). The folder picker uses `zenity` or `kdialog`.

Build: `sudo apt install build-essential pkg-config libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev libxdo-dev libsoup-3.0-dev`
then `cargo build --release` → `target/release/rustpake`.

## The manager (double-click `rustpake.exe`)

- **📦 My apps** — every app with **Running / Stopped**, live **RAM**, **GPU** (+ video memory), **disk** and
  **extension data** use. ▶ Launch / Show · ⏹ Close · ✖ Force stop (ends all its processes) · ⬆ Update (keeps login) ·
  ⚙ Settings · 📁 Folder · 🔗 Shortcut · 🗑 Delete — with clear confirm dialogs.
- **➕ New app** — URL + presets, icon (the site's own transparent icon automatically), extensions, options:
  tray, tabs, toolbar, start centred / maximized, pinned, multiple accounts, **PIN lock** + auto-lock time …
- **📚 Bulk create** — `Name | URL | extensions`, one per line.
- **🧩 Extensions** — a shared library: add a Chrome Web Store link once, switch it on per app.

## Inside every app

- **Floating toolbar** — move the mouse to the top edge: ← → ⟳, tabs, zoom, extensions, 📌 pin, ⛶ fullscreen,
  ⧉ copy link, ↗ open in browser, 🔒 lock, ⋮ menu. Click the current tab to edit its address
  (`"toolbar_style": "bar"` for a fixed bar).
- **Tabs** — many tabs with mouse-wheel scrolling; reopen closed tabs with Ctrl+Shift+T.
- **Multiple accounts** — 👤+ / Ctrl+Shift+N opens a tab with its own separate login (numbered badge), even for the
  same site. Restored after a restart.
- **PIN lock** — the page stays hidden until the PIN is entered; Ctrl+Shift+L locks; locks again after
  5 min … 30 days, or never.
- **Settings** (⋮ → Settings…, Ctrl+,) — PIN, window, toolbar, tabs, pages, zoom, user agent and **every keyboard
  shortcut** (click one and press the new keys).
- **Chrome shortcuts** — Ctrl+T/W, Ctrl+Tab, Ctrl+1…9, Ctrl+L, F5/Ctrl+R, Ctrl+Shift+R, Alt+←/→, F11 (Esc leaves),
  Ctrl+±/0, Ctrl+P, Ctrl+F, F12 …
- Tray, single instance, start with Windows, portable `data\` folder (copy the app folder = login included).

## Command line

```powershell
rustpake https://web.telegram.org/a/ --name Telegram --tray --center --pin 1234 --lock-timeout 60
rustpake --help                                   # all options
rustpake --update C:\mtrrust\Telegram\Telegram.exe  # rebuild an app with this version, keeps login
```

## Benchmarks (tested)

| | rustpake | Pake (Tauri) | Electron |
|---|---|---|---|
| Pack time | **0.2–0.6 s** | minutes (Rust compile) | minutes |
| App size | **2.5 MB** | ~5 MB | 100+ MB |
| Needs Rust/Node to pack | **No** | Yes | Yes |

Measured: GitHub Actions `windows-latest` → 193 ms; local Windows 11 PC → 621 ms, 2.5 MB `Telegram.exe`.

## How it works

`rustpake.exe` is one binary with two modes:

| Mode | When | What it does |
|---|---|---|
| **Packer** | no config attached | Copies itself to `<Name>.exe`, sets the exe icon (site favicon or `--icon`), switches it to a GUI app (no console), and appends the app config to the end of the file. |
| **App** | config attached | Opens the URL in a native **WebView2** window (Edge/Chromium engine built into Windows 10/11). |

No per-app compile step → instant packing. Each app is a few MB instead of 100+ MB Electron.

## Stays logged in after reboot

Each app gets its own persistent browser profile at:

```
%LOCALAPPDATA%\rustpake\<Name>\profile    ← cookies, localStorage, IndexedDB (Telegram session lives here)
%LOCALAPPDATA%\rustpake\<Name>\window.json ← window size/position/zoom
```

Log in once; restart your PC; you're still logged in. Delete that folder to log out / reset.

## Where apps live

Every app gets its own folder (default root **`C:\mtrrust`**):

```
C:\mtrrust\
├─ Telegram\
│  ├─ Telegram.exe       ← double-click
│  ├─ Telegram.json      ← settings (edit, no rebuild)
│  └─ data\              ← login/profile, extensions, tabs, window state
└─ Snapchat\ …
```

**Share:** copy the app folder to another PC and double-click the exe. There's nothing to install:
the C runtime is built in and WebView2 ships with Windows 10/11. If you copy `data\` as well,
the other PC is already logged in, so treat that folder like a password. Leave it out (or use
⋮ → *Clear data & log out* first) to share a logged-out copy.

## The app window

```
┌──────────────────────────────────────────────────────────────────┐
│ [🟦 Chats ×] [🟦 Channel ×]  ＋  │ 🧩 🛡️  📌  ⋮                     │  ← top bar
├──────────────────────────────────────────────────────────────────┤
│                         website                                  │
```

- **Tabs**: `＋`, `Ctrl+T`, `Ctrl+W`, `Ctrl+Tab`, middle-click a tab to close. Open tabs come back next launch.
- **Links**: right-click a link → *Open link in new tab / Open in browser / Copy link address*;
  middle-click or `Ctrl+click` opens a new tab. Links to other sites open in your browser.
- **← → ⟳ 🌐**: back, forward, reload, address bar (`Ctrl+L`) to change the tab's link. Real
  addresses (`example.com`, `localhost:3000`, `192.168.1.1`) open in the app; anything else is a
  Google search.
- **＋ new tab** opens `new_tab_url` (default: the app's URL). Right-click ＋ to change it.
- **Extension buttons**: click to open the extension's popup (e.g. uBlock's on/off switch) in a small
  window centred over the app. **Right-click** for Open · Options · Enabled ✓ · Web Store · folder ·
  Remove · Manage extensions… (enable/disable is instant, no restart).
- **📌 Pin**: keep the window on top (`Ctrl+Shift+P`). Handy for a small Snapchat or chat window.
- **⋮ menu** (same as the tray menu): new/close tab, reload, pin, **Extensions** (open, options,
  enable/disable), **Start with Windows**, **Create desktop shortcut**, edit settings, open app
  folder, clear data & log out, quit.
- **Sign-in popups** (Google, Microsoft, Apple, Facebook, GitHub, captchas) open as real popup
  windows so "Sign in with Google" works.

By default the controls float: move the mouse to the top edge of the window and they appear
(`"toolbar_style": "hover"`); use `"toolbar_style": "bar"` for a fixed bar. Turn it off with `"toolbar": false` or tabs with `"tabs": false` in the JSON. The bar is
Chrome-sized (40 px at 100% Windows scaling); make it bigger or smaller with `"toolbar_scale": 1.2`.

## Bulk create

GUI → **Bulk create**, or `rustpake --bulk apps.txt`. One app per line:

```
# Name | URL | extension links (space separated)
Telegram | https://web.telegram.org/a/
Snapchat | https://web.snapchat.com | https://chromewebstore.google.com/detail/ublock-origin-lite/ddkjiahejlhfcafbddmgiahcphecmpfh
WhatsApp | https://web.whatsapp.com
https://chatgpt.com
```

## Settings JSON — change anything without rebuilding

Every app gets a `<Name>.json` next to its `.exe` (created by the packer, or on first launch).
Edit it (tray → **Edit settings…** or `Ctrl+,`), restart the app, done — no rebuild.

```json
{
  "url": "https://web.telegram.org/a/",
  "tray": true,
  "zoom": 1.1,
  "always_on_top": false,
  "extensions": [
    "https://chromewebstore.google.com/detail/ublock-origin-lite/ddkjiahejlhfcafbddmgiahcphecmpfh",
    "https://chromewebstore.google.com/detail/dark-reader/eimadpbcbfnmbkopoojfekhnkhdbieeh"
  ],
  "disabled_extensions": [],
  "tabs": true,
  "tab_urls": ["https://web.telegram.org/a/", "https://web.telegram.org/a/#@durov"],
  "restore_tabs": true,
  "toolbar": true,
  "toolbar_scale": 1.0,
  "portable": true
}
```

Any key you leave out falls back to what was set when the app was packed. Don't change `name`
unless you want a fresh profile (the login folder is named after it).

### Share with another PC

Copy the whole app folder (`C:\mtrrust\Telegram\`) → double-click the exe on the other PC.

- `"portable": true` (default): login + extensions live in `data\` inside the app folder, so they travel with it.
- `"portable": false`: login stays in `%LOCALAPPDATA%\rustpake\<Name>` and each PC logs in separately.

## Chrome extensions

Paste Chrome Web Store links (or IDs) into the GUI's *Extensions* box, the JSON `extensions` list,
or the CLI (`-e <link>`, repeatable). Local unpacked folders, `.crx` and `.zip` files work too.
Removing an entry from the list uninstalls it on next launch.

```powershell
rustpake https://www.youtube.com --name YouTube `
  -e https://chromewebstore.google.com/detail/ublock-origin-lite/ddkjiahejlhfcafbddmgiahcphecmpfh
```

Uses WebView2's extension support (needs WebView2 Runtime 120+, current on Windows 10/11).
WebView2 supports most popular extensions (ad blockers, dark mode, password managers); extensions
that rely on Chrome-only APIs or a toolbar popup may be limited. Problems are logged to
`<data folder>\extensions.log` (tray → **Open data folder**).

## Features

- ⚡ Sub-second packing, few-MB apps, fast startup (system WebView2)
- 🔐 Persistent sessions per app (isolated profiles — run many accounts/apps side by side)
- 🪟 Remembers window size, position, maximized state and zoom
- 🧷 Single instance — launching again focuses the existing window
- 📥 System tray mode (`--tray`): close hides to tray; tray menu Show / Reload / Always-on-top / Quit
- 🚀 `--start-hidden` for autostart-in-tray
- 🔗 External links open in your default browser; same-site popups stay in the app
- ⬇️ Downloads go straight to your Downloads folder
- 🏷️ Window title mirrors page title (unread counters like `(3) Telegram`)
- 🎨 Inject custom CSS / JS, custom user agent, default zoom
- ⌨️ Shortcuts: `F5`/`Ctrl+R` reload · `F11` fullscreen · `Ctrl+= / Ctrl+- / Ctrl+0` zoom · `Alt+←/→` back/forward · `Ctrl+T/W/Tab` tabs · `Ctrl+Shift+P` pin · `Ctrl+,` settings · `Ctrl+Shift+I` DevTools (with `--devtools`)
- 🔔 Web notifications, clipboard, media autoplay
- 🧩 Chrome extensions from Web Store links (e.g. uBlock Origin Lite)
- 📝 Per-app JSON settings, editable without rebuild; exe + json fully shareable
- 💼 Portable mode (login travels with the exe)

## Usage

```
rustpake <URL> [OPTIONS]
rustpake                      # double-click → interactive mode
```

| Option | Description |
|---|---|
| `-n, --name <NAME>` | App name (default: from domain) |
| `-i, --icon <FILE>` | `.png/.ico/.jpg/.webp` icon (default: site favicon) |
| `-o, --out <DIR>` | Root folder (default `C:\\mtrrust`); app goes in `<DIR>\\<Name>\\` |
| `--bulk <FILE>` | Create many apps (`Name \| URL \| ext …` per line) |
| `--shortcut` | Desktop shortcut |
| `--tab <URL>` | Extra tab in the tab group (repeatable) |
| `--no-tabs` / `--no-toolbar` | Single page / hide top bar |
| `--not-portable` | Keep login in %LOCALAPPDATA% |
| `-W/-H <PX>` | Window width/height (default 1200×800) |
| `--min-width/--min-height` | Minimum size |
| `--maximized` / `--fullscreen` / `--always-on-top` / `--no-resize` | Window behaviour |
| `--tray` / `--start-hidden` | Tray mode |
| `--user-agent <UA>` | Custom UA |
| `--inject-css <FILE>` / `--inject-js <FILE>` | Customize the page |
| `--zoom <F>` | Default zoom, e.g. `1.25` |
| `--allow-host <HOST>` | Extra domain kept inside the app (repeatable) |
| `--no-external-links` | Keep every link inside the app |
| `--multi-instance` | Allow several windows |
| `--no-context-menu` | Disable right-click |
| `--devtools` | Enable DevTools |
| `-e, --extension <LINK>` | Chrome Web Store link/id or local path (repeatable) |
| `--update <APP.exe>` | Rebuild an existing app with this version (keeps login + settings) |

### Examples

```powershell
rustpake https://web.telegram.org/a/ --name Telegram --tray
rustpake https://web.whatsapp.com --name WhatsApp --tray --allow-host whatsapp.net
rustpake https://chatgpt.com --name ChatGPT --maximized
rustpake https://mail.google.com --name Gmail --allow-host accounts.google.com --icon gmail.png
```

**Start with Windows:** press `Win+R` → `shell:startup` → put a shortcut to `Telegram.exe` there (pack with `--start-hidden` to start in tray).

## Build via GitHub Actions

`.github/workflows/release.yml` runs on every push to `main`:

1. `cargo test` + `cargo build --release` on `windows-latest`
2. Packs **Telegram.exe** from `https://web.telegram.org/a/` with the fresh binary
3. Smoke-tests it (app must keep running 15 s and create its profile)
4. Uploads `rustpake.exe` + `Telegram.exe` as the **rustpake-windows** artifact

**Pack any site from the browser:** Actions → *build* → *Run workflow* → enter URL, name and flags.

**Release:** push a tag → binaries attached to a GitHub Release automatically:

```powershell
git pull
git tag v0.1.1
git push origin v0.1.1
```

Bump the number each release (`v0.1.2`, `v0.2.0`, …). Also update `version` in `Cargo.toml` so `rustpake --version` matches.

## Build locally

```powershell
cargo build --release
.\target\release\rustpake.exe https://web.telegram.org/a/ --name Telegram --tray
```

Requirements: Windows 10/11 with WebView2 Runtime (preinstalled on Windows 11 and updated Windows 10). Linux/macOS builds also work (WebKitGTK / WKWebView).

## Notes

- The packed exe is unsigned, so SmartScreen may warn on first run → *More info → Run anyway*.
- Approach inspired by [rust-anything](https://github.com/erkamyaman/rust-anything)'s workflow: small verified steps, unit tests for the payload format, and a CI smoke test that proves the packed app actually runs.

## License

MIT
