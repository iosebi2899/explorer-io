//! Application state, frame layout and keyboard shortcuts. Actions are
//! applied in `actions.rs`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};

use egui::{Key, Modifiers, PointerButton, Pos2, Rect};
use eio_core::{Location, SortKey, ViewMode};
use eio_shell::{DriveInfo, KnownFolder};

use crate::archive_ui::{ArcAction, ArcState};
use crate::icons::Icons;
use crate::rename::BatchRename;
use crate::settings::Settings;
use crate::tab::Tab;
use crate::watch::Watch;
use crate::{chrome, nav, views};

/// What a right-click menu is for.
pub enum MenuTarget {
    /// The selected items of the active tab.
    Selection,
    /// The empty space of the active tab's folder.
    Background,
    /// One specific item (navigation tree, This PC tiles).
    Path(PathBuf),
}

/// Everything the UI can ask for. Widgets push actions; they are applied
/// after the frame is laid out, which keeps borrowing simple.
pub enum Action {
    /// Downloads "Sort into categories" switch.
    OrganizeDownloads(bool),
    Navigate(Location),
    NewTab(Location),
    CloseTab(usize),
    SelectTab(usize),
    Back,
    Forward,
    Up,
    Refresh,
    OpenSelected,
    Open(PathBuf, bool),
    Terminal(PathBuf),
    CopyText(String),
    Properties(PathBuf),
    SetView(ViewMode),
    SortBy(SortKey),
    EditAddress,
    FocusSearch,
    NewWindow(Location),
    Run(String),
    // File operations
    Copy,
    Cut,
    Paste(PathBuf),
    Delete { permanent: bool },
    StartRename,
    CommitRename(PathBuf, String),
    Rename(Vec<(PathBuf, String)>),
    BatchRename,
    NewFolder,
    NewTextFile,
    CopyTo,
    MoveTo,
    Undo,
    SelectAll,
    InvertSelection,
    ContextMenu(MenuTarget),
    DragOut,
    Drop { paths: Vec<PathBuf>, target: PathBuf },
    Archive(ArcAction),
}

/// How to reverse a finished operation.
pub enum Undo {
    /// (current path, previous name)
    Rename(Vec<(PathBuf, String)>),
    /// (current path, original folder, original name)
    Move(Vec<(PathBuf, PathBuf, String)>),
    /// Items that were created (copies, new folders): undo recycles them.
    Created(Vec<PathBuf>),
}

impl Undo {
    pub fn label(&self) -> &'static str {
        match self {
            Undo::Rename(_) => "rename",
            Undo::Move(_) => "move",
            Undo::Created(_) => "copy",
        }
    }
}

/// Result of a background file operation.
#[derive(Default)]
pub struct OpDone {
    pub undo: Option<Undo>,
    pub error: Option<String>,
    pub message: Option<String>,
    /// Folder to reload and the items to select in it.
    pub dir: Option<PathBuf>,
    pub select: Vec<String>,
}

pub struct AddressState {
    pub editing: bool,
    pub text: String,
    pub request_focus: bool,
}

pub struct NavState {
    /// Expanded tree nodes, keyed by (section, path).
    pub expanded: HashSet<(u8, PathBuf)>,
    pub children: HashMap<PathBuf, Vec<(String, PathBuf)>>,
    /// Archive files directly in a folder, shown after its subfolders.
    pub archives: HashMap<PathBuf, Vec<(String, PathBuf)>>,
}

/// Files being dragged over the window (from anywhere, including us).
#[derive(Default)]
pub struct DropState {
    /// Pointer position while files hover over the window.
    pub pos: Option<Pos2>,
    /// Folders under the pointer that accept a drop, registered by the views.
    pub zones: Vec<(Rect, PathBuf)>,
}

impl DropState {
    pub fn target_at(&self, pos: Pos2) -> Option<&PathBuf> {
        self.zones.iter().rev().find(|(r, _)| r.contains(pos)).map(|(_, p)| p)
    }
}

pub struct Toast {
    pub text: String,
    pub until: f64,
    pub error: bool,
}

pub struct ExplorerApp {
    pub ctx: egui::Context,
    pub hwnd: isize,
    pub tabs: Vec<Tab>,
    pub active: usize,
    next_tab_id: u64,
    pub settings: Settings,
    pub icons: Icons,
    pub known: Vec<(KnownFolder, PathBuf)>,
    pub home: Option<PathBuf>,
    pub drives: Vec<DriveInfo>,
    drives_rx: Option<Receiver<Vec<DriveInfo>>>,
    pub nav: NavState,
    pub actions: Vec<Action>,
    pub address: AddressState,
    pub search_focus: bool,
    pub subdir_cache: HashMap<PathBuf, Vec<(String, PathBuf)>>,
    title: String,

    /// Items cut to the clipboard (drawn faded).
    pub cut: HashSet<PathBuf>,
    pub undo: Vec<Undo>,
    pub ops_tx: Sender<OpDone>,
    ops_rx: Receiver<OpDone>,
    pub toasts: Vec<Toast>,
    pub batch: Option<BatchRename>,
    watch: Watch,
    pub drop: DropState,
    /// An OLE drag just ended: tell egui the mouse button is up.
    pub release_pointer: bool,
    pub arc: ArcState,
    pub preview: crate::preview::Preview,
    pub quicklook: crate::quicklook::QuickLook,
    pub media: crate::media::Media,
    pub vault: crate::vault_ui::VaultUi,
    pub phone: crate::phone::PhoneShare,
    pub palette: crate::palette::Palette,
    pub tools: crate::tools::Tools,
    pub settings_ui: crate::settings_ui::SettingsUi,
    /// Dual pane: the id of the tab shown in the other pane, and its side.
    pub other: Option<u64>,
    pub other_left: bool,
}

impl ExplorerApp {
    pub fn new(cc: &eframe::CreationContext<'_>, start: Option<PathBuf>) -> Self {
        let ctx = cc.egui_ctx.clone();
        eio_shell::ensure_com();
        let settings = Settings::load();
        let known = KnownFolder::QUICK_ACCESS
            .iter()
            .filter_map(|k| k.path().map(|p| (*k, p)))
            .collect();
        let hwnd = window_handle(cc);
        if hwnd != 0 {
            eio_shell::hook::install(hwnd);
            eio_shell::enable_dark_menus();
        }
        let (ops_tx, ops_rx) = channel();

        let mut app = Self {
            icons: Icons::new(&ctx),
            watch: Watch::new(&ctx),
            ctx,
            hwnd,
            tabs: Vec::new(),
            active: 0,
            next_tab_id: 1,
            known,
            home: KnownFolder::Profile.path(),
            drives: Vec::new(),
            drives_rx: None,
            nav: NavState { expanded: HashSet::new(), children: HashMap::new(), archives: HashMap::new() },
            actions: Vec::new(),
            address: AddressState { editing: false, text: String::new(), request_focus: false },
            search_focus: false,
            subdir_cache: HashMap::new(),
            title: String::new(),
            cut: HashSet::new(),
            undo: Vec::new(),
            ops_tx,
            ops_rx,
            toasts: Vec::new(),
            batch: None,
            drop: DropState::default(),
            release_pointer: false,
            arc: ArcState::default(),
            preview: Default::default(),
            quicklook: Default::default(),
            media: Default::default(),
            vault: Default::default(),
            phone: Default::default(),
            palette: Default::default(),
            tools: Default::default(),
            settings_ui: Default::default(),
            other: None,
            other_left: false,
            settings,
        };
        app.refresh_drives();

        let mut select: Option<String> = None;
        let start_locs: Vec<Location> = match start {
            // An archive opens inside it, like a folder.
            Some(p) if p.is_file() && eio_archive::is_archive(&p) => vec![Location::Archive { file: p, inner: String::new() }],
            // A file: open its folder with the file selected (explorer /select).
            Some(p) if p.is_file() => {
                select = p.file_name().map(|n| n.to_string_lossy().into_owned());
                vec![Location::Path(p.parent().map(Path::to_path_buf).unwrap_or(p))]
            }
            Some(p) => vec![Location::Path(p)],
            None if app.settings.restore_session && !app.settings.session_tabs.is_empty() => {
                app.settings.session_tabs.clone()
            }
            None => vec![Location::ThisPc],
        };
        for loc in start_locs {
            let loc = match loc {
                Location::Path(p) if !p.exists() => Location::ThisPc,
                Location::Archive { file, .. } if !file.exists() => Location::ThisPc,
                // Don't re-run old searches at start-up; show their folder.
                Location::Search { root, .. } if root.exists() => Location::Path(root),
                Location::Search { .. } => Location::ThisPc,
                other => other,
            };
            app.open_tab(loc);
        }
        if let Some(name) = select {
            app.tab_mut().set_pending_focus(Some(name));
        }
        app.active = app.settings.session_active.min(app.tabs.len() - 1);
        app
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    /// Index of the tab in the other pane, if dual pane is on.
    pub fn other_index(&self) -> Option<usize> {
        let id = self.other?;
        self.tabs.iter().position(|t| t.id == id).filter(|&i| i != self.active)
    }

    /// Dual pane on/off. Turning it on opens the current folder in a new
    /// tab on the right.
    pub fn toggle_split(&mut self) {
        if self.other_index().is_some() {
            self.other = None;
            return;
        }
        let tab = Tab::new(self.next_tab_id, self.tab().loc.clone(), &self.settings, &self.ctx);
        self.next_tab_id += 1;
        self.other = Some(tab.id);
        self.other_left = false;
        self.tabs.insert(self.active + 1, tab);
    }

    /// Make the other pane the active one.
    pub fn switch_pane(&mut self) {
        if let Some(o) = self.other_index() {
            self.other = Some(self.tabs[self.active].id);
            self.active = o;
            self.other_left = !self.other_left;
            self.address.editing = false;
        }
    }

    /// The other pane's folder, for "copy/move to other pane".
    pub fn other_folder(&self) -> Option<PathBuf> {
        self.other_index().and_then(|i| self.tabs[i].loc.path().map(Path::to_path_buf))
    }

    pub fn open_tab(&mut self, loc: Location) {
        let tab = Tab::new(self.next_tab_id, loc, &self.settings, &self.ctx);
        self.next_tab_id += 1;
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
    }

    pub fn refresh_drives(&mut self) {
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            eio_shell::ensure_com();
            let _ = tx.send(eio_shell::drives());
            ctx.request_repaint();
        });
        self.drives_rx = Some(rx);
    }

    pub fn drive_label(&self, root: &Path) -> Option<&str> {
        self.drives.iter().find(|d| d.root == root).map(|d| d.display.as_str())
    }

    pub fn toast(&mut self, text: impl Into<String>, error: bool) {
        let until = self.ctx.input(|i| i.time) + if error { 6.0 } else { 3.5 };
        self.toasts.push(Toast { text: text.into(), until, error });
    }

    fn save_session(&mut self) {
        self.settings.session_tabs = self.tabs.iter().map(|t| t.loc.clone()).collect();
        self.settings.session_active = self.active;
        self.settings.save();
    }

    /// Reload every tab showing `dir` (keeping selection), and forget
    /// cached sub-folder lists for it.
    pub fn reload_dir(&mut self, dir: &Path, select: Option<Vec<String>>) {
        let ctx = self.ctx.clone();
        for t in &mut self.tabs {
            if t.loc.path() == Some(dir) {
                t.refresh(&ctx);
                if let Some(names) = &select {
                    if !names.is_empty() {
                        t.select_after_load(names.clone());
                    }
                }
            }
        }
        self.nav.children.remove(dir);
        self.nav.archives.remove(dir);
        self.subdir_cache.remove(dir);
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.drives_rx {
            if let Ok(d) = rx.try_recv() {
                self.drives = d;
                self.drives_rx = None;
            }
        }
        for t in &mut self.tabs {
            t.poll();
        }
        while let Ok(done) = self.ops_rx.try_recv() {
            // Search results don't re-run after an operation: drop the
            // ones that were moved, renamed or deleted.
            for t in &mut self.tabs {
                if matches!(t.loc, Location::Search { .. }) {
                    let before = t.entries.len();
                    t.entries.retain(|e| e.path.exists());
                    t.dirty |= t.entries.len() != before;
                }
            }
            if let Some(u) = done.undo {
                self.undo.push(u);
            }
            if let Some(e) = done.error {
                self.toast(e, true);
            }
            if let Some(m) = done.message {
                self.toast(m, false);
            }
            if let Some(dir) = done.dir {
                self.reload_dir(&dir, Some(done.select));
            }
        }
        let now = ctx.input(|i| i.time);
        let dirs: Vec<PathBuf> = self.tabs.iter().filter_map(|t| t.loc.path().map(Path::to_path_buf)).collect();
        self.watch.sync(dirs.iter().map(PathBuf::as_path));
        for dir in self.watch.poll(now, ctx) {
            self.reload_dir(&dir, None);
        }
        self.toasts.retain(|t| t.until > now);
        if !self.toasts.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
    }

    // ----- keyboard ---------------------------------------------------------

    fn handle_keys(&mut self, ctx: &egui::Context) {
        if self.palette.open {
            return; // the palette takes the keyboard
        }
        let text_focus = ctx.memory(|m| m.focused().is_some());
        let paste = eio_shell::hook::take_paste();
        let mut acts = Vec::new();
        // App methods to run once the input is released.
        let mut later: Vec<fn(&mut ExplorerApp)> = Vec::new();

        ctx.input_mut(|i| {
            let alt = Modifiers::ALT;
            let cmd = Modifiers::COMMAND;
            let shift = Modifiers::SHIFT;
            let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;

            // Work everywhere, even while typing.
            if i.consume_key(alt, Key::ArrowLeft) || i.pointer.button_pressed(PointerButton::Extra1) {
                acts.push(Action::Back);
            }
            if i.consume_key(alt, Key::ArrowRight) || i.pointer.button_pressed(PointerButton::Extra2) {
                acts.push(Action::Forward);
            }
            if i.consume_key(alt, Key::ArrowUp) {
                acts.push(Action::Up);
            }
            if i.consume_key(alt, Key::P) {
                self.settings.show_preview = !self.settings.show_preview;
            }
            // ` (the key under Esc, in any layout) or F1; not while typing in a box.
            if (!text_focus && crate::palette::take_toggle_key(i)) || i.consume_key(Modifiers::NONE, Key::F1) {
                later.push(ExplorerApp::toggle_palette);
            }
            if i.consume_key(cmd, Key::Comma) {
                later.push(ExplorerApp::open_settings);
            }
            if i.consume_key(cmd, Key::Backslash) {
                later.push(ExplorerApp::toggle_split);
            }
            if i.consume_key(cmd_shift, Key::S) {
                later.push(ExplorerApp::calc_folder_sizes);
            }
            if i.consume_key(cmd_shift, Key::H) {
                later.push(ExplorerApp::open_hashes);
            }
            if i.consume_key(shift, Key::F5) {
                later.push(|a| a.to_other_pane(true));
            }
            if i.consume_key(shift, Key::F6) {
                later.push(|a| a.to_other_pane(false));
            }
            if i.consume_key(Modifiers::NONE, Key::F5) || i.consume_key(cmd, Key::R) {
                acts.push(Action::Refresh);
            }
            if i.consume_key(cmd, Key::L) || i.consume_key(alt, Key::D) || i.consume_key(Modifiers::NONE, Key::F4) {
                acts.push(Action::EditAddress);
            }
            if i.consume_key(cmd, Key::F) || i.consume_key(cmd, Key::E) || i.consume_key(Modifiers::NONE, Key::F3) {
                acts.push(Action::FocusSearch);
            }
            if i.consume_key(cmd, Key::T) {
                acts.push(Action::NewTab(self.tabs[self.active].loc.clone()));
            }
            if i.consume_key(cmd, Key::W) {
                acts.push(Action::CloseTab(self.active));
            }
            if i.consume_key(cmd_shift, Key::N) {
                acts.push(Action::NewFolder);
            } else if i.consume_key(cmd, Key::N) {
                acts.push(Action::NewWindow(self.tabs[self.active].loc.clone()));
            }
            if i.consume_key(cmd_shift, Key::Tab) {
                let n = self.tabs.len();
                acts.push(Action::SelectTab((self.active + n - 1) % n));
            } else if i.consume_key(cmd, Key::Tab) {
                acts.push(Action::SelectTab((self.active + 1) % self.tabs.len()));
            }
            let views = [
                (Key::Num1, ViewMode::ExtraLargeIcons),
                (Key::Num2, ViewMode::LargeIcons),
                (Key::Num3, ViewMode::MediumIcons),
                (Key::Num4, ViewMode::SmallIcons),
                (Key::Num5, ViewMode::List),
                (Key::Num6, ViewMode::Details),
            ];
            for (k, v) in views {
                if i.consume_key(cmd_shift, k) {
                    acts.push(Action::SetView(v));
                }
            }
            // Ctrl + mouse wheel cycles views, like Explorer.
            let zoom = i.zoom_delta();
            if zoom != 1.0 && !text_focus {
                let modes = ViewMode::ALL;
                let cur = modes.iter().position(|m| *m == self.tabs[self.active].view_mode).unwrap_or(5);
                let next = if zoom > 1.0 { cur.saturating_sub(1) } else { (cur + 1).min(modes.len() - 1) };
                if next != cur {
                    acts.push(Action::SetView(modes[next]));
                }
            }

            if text_focus {
                return;
            }
            if self.other.is_some() && i.consume_key(Modifiers::NONE, Key::Tab) {
                later.push(ExplorerApp::switch_pane);
            }

            // List keys: only when no text box has focus.
            let tab = &mut self.tabs[self.active];
            // Inside an archive the archive file stands in for the folder.
            let folder = tab.loc.path().or(tab.loc.archive().map(|(f, _)| f)).map(Path::to_path_buf);
            let n = tab.view.len();
            for e in &i.events {
                match e {
                    egui::Event::Copy => acts.push(Action::Copy),
                    egui::Event::Cut => acts.push(Action::Cut),
                    _ => {}
                }
            }
            if paste {
                if let Some(f) = &folder {
                    acts.push(Action::Paste(f.clone()));
                }
            }
            if i.consume_key(shift, Key::Delete) {
                acts.push(Action::Delete { permanent: true });
            }
            if i.consume_key(Modifiers::NONE, Key::Delete) || i.consume_key(cmd, Key::D) {
                acts.push(Action::Delete { permanent: false });
            }
            if i.consume_key(Modifiers::NONE, Key::F2) {
                acts.push(if tab.selected.len() > 1 { Action::BatchRename } else { Action::StartRename });
            }
            if i.consume_key(cmd, Key::Z) {
                acts.push(Action::Undo);
            }
            if i.consume_key(Modifiers::NONE, Key::Backspace) {
                acts.push(Action::Back);
            }
            if i.consume_key(cmd, Key::A) {
                tab.select_all();
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                acts.push(Action::OpenSelected);
                if self.quicklook.open {
                    self.quicklook.toggle();
                }
            }
            if i.consume_key(alt, Key::Enter) {
                let target = tab.selection().first().map(|e| e.path.clone()).or(folder.clone());
                if let Some(p) = target {
                    acts.push(Action::Properties(p));
                }
            }
            if i.consume_key(cmd_shift, Key::C) {
                let paths: Vec<String> = tab.selection().iter().map(|e| format!("\"{}\"", e.path.display())).collect();
                if !paths.is_empty() {
                    acts.push(Action::CopyText(paths.join("\r\n")));
                }
            }
            // Quick Look: Space opens and closes; Esc closes before it
            // clears the selection; Enter opens the item and closes it.
            if i.consume_key(Modifiers::NONE, Key::Space) && n > 0 {
                if !self.quicklook.open && tab.selected.is_empty() {
                    let c = tab.cursor.unwrap_or(0);
                    tab.select_only(c);
                }
                self.quicklook.toggle();
            }
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                if self.quicklook.open {
                    self.quicklook.toggle();
                } else {
                    tab.clear_selection();
                }
            }
            if n > 0 {
                let grid = !matches!(tab.view_mode, ViewMode::Details);
                let cols = if grid { tab.grid_cols.max(1) } else { 1 };
                let page = ((tab.viewport_h / 26.0) as usize).max(1) * cols;
                let cur = tab.cursor.unwrap_or(0);
                let started = tab.cursor.is_some();
                for m in [Modifiers::NONE, Modifiers::SHIFT, cmd, cmd_shift] {
                    let mut to = None;
                    if i.consume_key(m, Key::ArrowDown) {
                        to = Some(if started { (cur + cols).min(n - 1) } else { 0 });
                    }
                    if i.consume_key(m, Key::ArrowUp) {
                        to = Some(cur.saturating_sub(cols));
                    }
                    if grid && i.consume_key(m, Key::ArrowRight) {
                        to = Some((cur + 1).min(n - 1));
                    }
                    if grid && i.consume_key(m, Key::ArrowLeft) {
                        to = Some(cur.saturating_sub(1));
                    }
                    if i.consume_key(m, Key::Home) {
                        to = Some(0);
                    }
                    if i.consume_key(m, Key::End) {
                        to = Some(n - 1);
                    }
                    if i.consume_key(m, Key::PageDown) {
                        to = Some((cur + page).min(n - 1));
                    }
                    if i.consume_key(m, Key::PageUp) {
                        to = Some(cur.saturating_sub(page));
                    }
                    if let Some(to) = to {
                        tab.move_cursor(to, m);
                    }
                }
                if i.consume_key(cmd, Key::Space) {
                    if let Some(c) = tab.cursor {
                        tab.toggle(c);
                    }
                }
                // Type-ahead find.
                let now = i.time;
                let typed: Vec<String> = i
                    .events
                    .iter()
                    .filter_map(|e| match e {
                        egui::Event::Text(t) if !t.trim().is_empty() => Some(t.clone()),
                        _ => None,
                    })
                    .collect();
                for t in typed {
                    tab.type_to_find(&t, now);
                }
            }
        });
        self.actions.extend(acts);
        for f in later {
            f(self);
        }
    }

    /// Copy or move the selection into the other pane's folder.
    pub fn to_other_pane(&mut self, copy: bool) {
        let Some(dest) = self.other_folder() else {
            self.toast("Turn on dual pane (Ctrl+\\) with a folder open in the other pane", true);
            return;
        };
        let srcs = self.tab().selected_paths();
        if srcs.is_empty() || self.tab().loc.path().is_none() {
            self.toast("Select items in a folder first", true);
            return;
        }
        self.transfer(srcs, dest, copy);
    }

    // ----- drag and drop --------------------------------------------------

    fn track_drop(&mut self, ctx: &egui::Context) {
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        self.drop.zones.clear();
        self.drop.pos = None;
        if hovering && self.hwnd != 0 {
            if let Some((x, y)) = eio_shell::dnd::cursor_in_window(self.hwnd) {
                let ppp = ctx.pixels_per_point();
                self.drop.pos = Some(Pos2::new(x as f32 / ppp, y as f32 / ppp));
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    fn handle_dropped(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if dropped.is_empty() {
            return;
        }
        let pos = eio_shell::dnd::cursor_in_window(self.hwnd).map(|(x, y)| {
            let ppp = ctx.pixels_per_point();
            Pos2::new(x as f32 / ppp, y as f32 / ppp)
        });
        let target = pos
            .and_then(|p| self.drop.target_at(p).cloned())
            .or_else(|| self.tab().loc.path().or(self.tab().loc.archive().map(|(f, _)| f)).map(Path::to_path_buf));
        if let Some(target) = target {
            self.actions.push(Action::Drop { paths: dropped, target });
        }
    }
}

fn window_handle(cc: &eframe::CreationContext<'_>) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

pub fn open_terminal(dir: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x10;
    let wt = std::process::Command::new("wt.exe").arg("-d").arg(dir).spawn();
    if wt.is_err() {
        let _ = std::process::Command::new("powershell.exe")
            .current_dir(dir)
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn();
    }
}

impl eframe::App for ExplorerApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.icons.pump(ctx);
        self.poll_background(ctx);
        self.poll_jobs();
        self.poll_tools();
        self.organize_tick(ctx);
        let show_hidden = self.settings.show_hidden;
        for idx in [Some(self.active), self.other_index()].into_iter().flatten() {
            let t = &mut self.tabs[idx];
            if t.dirty {
                crate::tools::fill_sizes(&self.tools.sizes, t);
                t.rebuild_view(show_hidden);
            }
        }

        self.handle_keys(ctx);
        self.track_drop(ctx);

        let title = format!("{} - explorer-io", self.tab().title(&self.drives));
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }

        chrome::tab_strip(self, ctx);
        chrome::toolbar(self, ctx);
        chrome::command_bar(self, ctx);
        chrome::status_bar(self, ctx);
        nav::nav_pane(self, ctx);
        crate::preview::pane(self, ctx);
        views::content(self, ctx);
        chrome::toasts(self, ctx);
        self.archive_windows(ctx);
        crate::quicklook::show(self, ctx);
        self.hash_window(ctx);
        self.settings_window(ctx);
        self.vault_windows(ctx);
        self.phone_window(ctx);
        crate::palette::show(self, ctx);
        chrome::resize_edges(ctx);
        // The video is a native window above egui: hide it under dialogs and menus.
        let covered = self.palette.open
            || self.settings_ui.open
            || self.tools.hashes.is_some()
            || self.batch.is_some()
            || self.vault.is_open()
            || self.phone.is_open()
            || (!self.quicklook.open && ctx.memory(|m| m.any_popup_open()));
        if covered {
            self.media.hide();
        }
        self.media.end_frame(ctx);

        if let Some(b) = &mut self.batch {
            if let Some(changes) = b.show(ctx) {
                if !changes.is_empty() {
                    self.actions.push(Action::Rename(changes));
                }
            }
            if !b.open {
                self.batch = None;
            }
        }

        self.handle_dropped(ctx);
        self.apply_actions();
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        // The OLE drag loop swallowed the mouse-up; replay it.
        if std::mem::take(&mut self.release_pointer) {
            let pos = raw
                .events
                .iter()
                .rev()
                .find_map(|e| if let egui::Event::PointerMoved(p) = e { Some(*p) } else { None })
                .unwrap_or(Pos2::ZERO);
            raw.events.push(egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_session();
        crate::peek::cleanup();
    }
}
