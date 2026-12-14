# explorer-io

A fast Windows file explorer written in Rust (egui + windows-rs).

## Build and run

```powershell
cargo run --release
cargo run --release -- "C:\Some\Folder"
```

Requires Rust (stable, MSVC) and the Visual Studio C++ Build Tools.

## Layout

| Crate | What it holds |
|---|---|
| `crates/eio-shell` | Windows shell wrappers: icons/thumbnails, type names, drives, known folders, open/properties |
| `crates/eio-core` | File-system model: locations, listing, natural sort, formatting |
| `crates/explorer-io` | The app: tabs, toolbar, address bar, navigation pane, views |

## Keyboard

| Keys | Action |
|---|---|
| Alt+Left / Backspace, Alt+Right, Alt+Up | Back, forward, up |
| Ctrl+L / Alt+D / F4 | Edit address (paths, `%VARS%`, `shell:downloads`, or a command) |
| Ctrl+F / Ctrl+E / F3 | Search this folder |
| Ctrl+T, Ctrl+W, Ctrl+Tab, Ctrl+N | New tab, close tab, next tab, new window |
| Ctrl+Shift+1…6 or Ctrl+wheel | View: XL / large / medium / small icons, list, details |
| F5 | Refresh |
| Enter, Alt+Enter | Open, Properties |
| Ctrl+Shift+C | Copy as path |
| Arrows, Home/End, PgUp/PgDn (+Shift/Ctrl), Ctrl+A, typing | Move, select, type-ahead find |
| Mouse back/forward buttons, middle-click | History, open folder in new tab |

Settings and the open tabs are saved to `%APPDATA%\explorer-io\settings.json`.
