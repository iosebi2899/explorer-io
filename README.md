# explorer-io

A fast Windows file explorer written in Rust (egui + windows-rs).

## Download

Get **explorer-io-setup.exe** from the [latest release](https://github.com/iosebi2899/explorer-io/releases/latest)
and open it. It installs for your account only, with no administrator prompt, and can also make Win+E and
folders open in explorer-io (both off unless you tick them). Windows 10 or 11, 64-bit.

The setup isn't code-signed yet, so Windows may show "Windows protected your PC". Click **More info**, then
**Run anyway**. After that, explorer-io updates itself from Settings > Updates. Remove it from Windows
Settings > Apps, or from explorer-io's own Settings.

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
| ` (key under Esc, any layout) / F1 | Command palette: fuzzy-find any command, place, or item in this folder |
| Ctrl+\ | Dual pane on/off; Tab switches panes; Shift+F5 / Shift+F6 copy / move the selection to the other pane |
| Ctrl+Shift+S | Calculate folder sizes (selected folders, or all here); they show and sort in the Size column |
| Ctrl+, | Settings: view options, start-up, Win+E and folder integration, install / uninstall |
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
- Archives also expand in the navigation tree, and files inside them preview in the details pane and Quick Look
  (an extracted temporary copy, deleted on exit).

## More

- **Organise Downloads:** a switch at the top of the Downloads folder sorts files into Images, Videos, Documents,
  Archives, Installers, Music and Other, including new downloads while it is on. Switching it off moves every file back.
- **Share to phone** (Share button, right-click, or the palette): a QR code opens a page in the phone's browser to
  download the selected files or send files to this PC. Works with iPhone, iPad, Mac and Android on the same Wi-Fi, no
  app needed. "Send with Quick Share" hands files to Google's Quick Share for Windows when it is installed.
- **Lock folder with password** (right-click a folder): encrypts its files with AES-256 (key from the password with
  Argon2id). A locked folder shows an unlock screen. A forgotten password can't be recovered.
- Videos and audio play in Quick Look (autoplay) and the details pane, with play/pause, seek and volume.

Settings and the open tabs are saved to `%APPDATA%\explorer-io\settings.json`.

## Updates and releases

Settings > Updates checks [GitHub releases](https://github.com/iosebi2899/explorer-io/releases)
(automatically once a day, or with "Check now"). "Download and install" fetches `explorer-io.exe` from the
latest release, verifies it against the release's `explorer-io.exe.sha256`, and swaps it in for the installed
copy (the old exe is kept as `explorer-io.old.exe` until the next start). "Restart now" opens the new version
with your tabs.

To publish a release, bump `version` in the root `Cargo.toml`, commit, then push a matching tag:

```powershell
git tag v0.2.0
git push origin v0.2.0
```

The Release workflow builds `explorer-io.exe` and the setup on GitHub and publishes them with their
checksums. The setup comes from [installer/explorer-io.iss](installer/explorer-io.iss) (Inno Setup 6): it
copies the exe and runs `explorer-io.exe --install --silent`, adding `--win-e` / `--open-folders` for the
boxes ticked, so the app's own uninstaller removes everything. CI builds the setup on every pull request
and attaches it to the run.

## Install and Windows integration

To install from source instead, build and install for your user account (no administrator rights):

```powershell
.\scripts\install.ps1
```

This builds a release exe and runs `explorer-io.exe --install`, which copies it to
`%LOCALAPPDATA%\Programs\explorer-io`, adds a Start menu shortcut, an Apps & features entry and an
App Paths entry (so Win+R `explorer-io` works). Settings (Ctrl+,) then offers:

- **Win+E opens explorer-io**: the per-user Win+E override under `HKCU\Software\Classes\CLSID\{52205fd8-…}`.
- **Open folders in explorer-io**: an "Open in explorer-io" verb on folders and drives, made the default.

Both change only your user account, switch off in Settings, and are removed by uninstalling
(Settings > Uninstall, Apps & features, or `explorer-io.exe --uninstall`). Your settings file in
`%APPDATA%\explorer-io` is kept. explorer-io understands Explorer's `/select,<file>` and `/e,<folder>` arguments.
