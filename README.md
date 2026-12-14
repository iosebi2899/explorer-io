# explorer-io

A fast Windows file explorer written in Rust (egui + windows-rs).

## Build and run

```powershell
cargo run --release
cargo run --release -- "C:\Some\Folder"
cargo run --release -- "C:\Some\archive.zip"   # opens inside the archive
```

Requires Rust (stable, MSVC) and the Visual Studio C++ Build Tools.

## Layout

| Crate | What it holds |
|---|---|
| `crates/eio-shell` | Windows shell wrappers: icons/thumbnails, file operations (IFileOperation), clipboard, native right-click menu, drag and drop |
| `crates/eio-core` | File-system model: locations (folders, This PC, inside archives), listing, natural sort, formatting |
| `crates/eio-archive` | Archives: ZIP, 7z, RAR (read-only), TAR/TAR.GZ/BZ2/XZ/ZST, GZ/BZ2/XZ/ZST |
| `crates/explorer-io` | The app: tabs, toolbar, address bar, navigation pane, views |

## Keyboard

| Keys | Action |
|---|---|
| Alt+Left / Backspace, Alt+Right, Alt+Up | Back, forward, up |
| Ctrl+L / Alt+D / F4 | Edit address (paths, `%VARS%`, `shell:downloads`, or a command) |
| Ctrl+F / Ctrl+E / F3 | Search: typing filters this folder, Enter searches all subfolders (`*`/`?` wildcards, several words = all must match), Esc stops |
| Space | Quick Look: the selected item large over the window (arrows move, Esc/Space closes, Enter opens) |
| Ctrl+Shift+P / F1 | Command palette: fuzzy-find any command, place, or item in this folder |
| Ctrl+\ | Dual pane on/off; Tab switches panes; Shift+F5 / Shift+F6 copy / move the selection to the other pane |
| Ctrl+Shift+S | Calculate folder sizes (selected folders, or all here); they show and sort in the Size column |
| Ctrl+Shift+H | File hashes: CRC32, MD5, SHA-1, SHA-256, with a "compare with" box |
| Alt+P | Preview pane (images, videos, PDFs via shell thumbnails, text files, archive and folder summaries) |
| Ctrl+T, Ctrl+W, Ctrl+Tab, Ctrl+N | New tab, close tab, next tab, new window |
| Ctrl+Shift+1…6 or Ctrl+wheel | View: XL / large / medium / small icons, list, details |
| F5 | Refresh |
| Enter, Alt+Enter | Open, Properties |
| Ctrl+Shift+C | Copy as path |
| Ctrl+C, Ctrl+X, Ctrl+V | Copy, cut, paste (works with Windows Explorer's clipboard) |
| Del, Shift+Del, Ctrl+D | Recycle, delete permanently |
| F2 | Rename (several selected: batch rename with regex, numbering, case) |
| Ctrl+Shift+N, Ctrl+Z | New folder, undo |
| Arrows, Home/End, PgUp/PgDn (+Shift/Ctrl), Ctrl+A, typing | Move, select, type-ahead find |
| Mouse back/forward buttons, middle-click | History, open folder in new tab |

## Archives (WinRAR-style)

- Browse ZIP, 7z, RAR, TAR and compressed TAR files like folders; open files inside them.
- Extract here, extract to "name\" (smart: no double folder), extract to a chosen folder, with overwrite/skip/keep-both.
- Create ZIP, 7z, TAR(.GZ/.BZ2/.XZ/.ZST), GZ/BZ2/XZ/ZST: compression level, password (AES-256), encrypted file names (7z),
  split volumes, solid 7z, ZIP comment, delete files after archiving.
- Add files to an archive (drop, paste or Add files…), delete entries, test integrity, archive info, convert between formats.
- Jobs run in the background with progress and cancel; passwords are asked for when needed.
- Not supported: creating or modifying RAR (proprietary format), self-extracting archives, recovery records.

Settings and the open tabs are saved to `%APPDATA%\explorer-io\settings.json`.
