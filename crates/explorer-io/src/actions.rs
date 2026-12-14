//! Applying actions: navigation, file operations, undo, the native
//! right-click menu and drag and drop.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use eio_core::{Location, SortKey, ViewMode};
use eio_shell::menu::{ContextMenu, MenuItem, Picked, EXTRA_FIRST};
use eio_shell::ops::{self, OpResult};
use eio_shell::KnownFolder;

use crate::app::{open_terminal, Action, ExplorerApp, MenuTarget, OpDone, Undo};
use crate::archive_ui::{self, ArcAction};
use crate::rename::BatchRename;

// Ids of the app's own entries in the native menu.
const X_NEW_TAB: u32 = EXTRA_FIRST;
const X_NEW_WINDOW: u32 = EXTRA_FIRST + 1;
const X_COPY_PATH: u32 = EXTRA_FIRST + 2;
const X_TERMINAL: u32 = EXTRA_FIRST + 3;
const X_REFRESH: u32 = EXTRA_FIRST + 4;
const X_NEW_FOLDER: u32 = EXTRA_FIRST + 5;
const X_NEW_TEXT: u32 = EXTRA_FIRST + 6;
const X_UNDO: u32 = EXTRA_FIRST + 7;
const X_SELECT_ALL: u32 = EXTRA_FIRST + 8;
const X_INVERT: u32 = EXTRA_FIRST + 9;
const X_COPY_TO: u32 = EXTRA_FIRST + 10;
const X_MOVE_TO: u32 = EXTRA_FIRST + 11;
const X_BATCH_RENAME: u32 = EXTRA_FIRST + 12;
const X_PASTE: u32 = EXTRA_FIRST + 13;
const X_LOCK: u32 = EXTRA_FIRST + 14;
const X_UNLOCK: u32 = EXTRA_FIRST + 15;
const X_CHANGE_PW: u32 = EXTRA_FIRST + 16;
const X_SHARE: u32 = EXTRA_FIRST + 17;
const X_VIEW: u32 = EXTRA_FIRST + 0x100;
const X_SORT: u32 = EXTRA_FIRST + 0x200;

/// Unique "base", "base (2)", ... name in `dir`.
pub fn unique_name(dir: &Path, base: &str, ext: &str) -> String {
    let mut n = 1;
    loop {
        let name = if n == 1 { format!("{base}{ext}") } else { format!("{base} ({n}){ext}") };
        if !dir.join(&name).exists() {
            return name;
        }
        n += 1;
    }
}

fn names_in(dir: &Path) -> HashSet<String> {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default()
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn plural(n: usize, what: &str) -> String {
    if n == 1 {
        format!("1 {what}")
    } else {
        format!("{n} {what}s")
    }
}

fn op_error(e: anyhow::Error) -> OpDone {
    OpDone { error: Some(e.to_string()), ..Default::default() }
}

impl ExplorerApp {
    /// Run a file operation on a worker thread (the shell shows its own
    /// progress and conflict dialogs there).
    fn run_op(&self, f: impl FnOnce(isize) -> OpDone + Send + 'static) {
        let tx = self.ops_tx.clone();
        let ctx = self.ctx.clone();
        let hwnd = self.hwnd;
        std::thread::spawn(move || {
            eio_shell::ensure_com();
            let _ = tx.send(f(hwnd));
            ctx.request_repaint();
        });
    }

    fn current_dir(&self) -> Option<PathBuf> {
        self.tab().loc.path().map(Path::to_path_buf)
    }

    pub fn apply_actions(&mut self) {
        let ctx = self.ctx.clone();
        for action in std::mem::take(&mut self.actions) {
            let action = match self.redirect_in_archive(action) {
                Some(a) => a,
                None => continue,
            };
            match action {
                Action::Navigate(loc) => self.navigate(loc, None),
                Action::NewTab(loc) => self.open_tab(loc),
                Action::CloseTab(i) => {
                    if self.tabs.len() == 1 {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    } else if i < self.tabs.len() {
                        self.tabs.remove(i);
                        if self.active > i || self.active >= self.tabs.len() {
                            self.active = self.active.saturating_sub(1);
                        }
                    }
                }
                Action::SelectTab(i) => {
                    if Some(i) == self.other_index() {
                        self.switch_pane();
                    } else if i < self.tabs.len() {
                        self.active = i;
                        self.address.editing = false;
                    }
                }
                Action::Back => {
                    self.icons.on_navigate();
                    self.tab_mut().back(&ctx);
                }
                Action::Forward => {
                    self.icons.on_navigate();
                    self.tab_mut().forward(&ctx);
                }
                Action::Up => {
                    self.icons.on_navigate();
                    self.tab_mut().up(&ctx);
                }
                Action::Refresh => {
                    self.icons.clear_items();
                    self.nav.children.clear();
                    self.nav.archives.clear();
                    self.subdir_cache.clear();
                    self.refresh_drives();
                    self.tab_mut().refresh(&ctx);
                }
                Action::OpenSelected => self.open_selected(),
                Action::Open(p, is_dir) => {
                    if is_dir {
                        self.navigate(Location::Path(p), None);
                    } else {
                        self.open_file(&p);
                    }
                }
                Action::Terminal(dir) => open_terminal(&dir),
                Action::CopyText(s) => ctx.output_mut(|o| o.copied_text = s),
                Action::Properties(p) => eio_shell::show_properties(&p),
                Action::SetView(v) => {
                    self.tab_mut().view_mode = v;
                    self.tab_mut().ensure_visible = true;
                    self.settings.view = v;
                }
                Action::SortBy(k) => self.sort_by(k),
                Action::EditAddress => {
                    self.address.editing = true;
                    self.address.text = match &self.tab().loc {
                        Location::ThisPc => "This PC".into(),
                        Location::Path(p) => p.to_string_lossy().into_owned(),
                        Location::Archive { file, inner } if inner.is_empty() => file.to_string_lossy().into_owned(),
                        Location::Archive { file, inner } => format!("{}\\{}", file.display(), inner.replace('/', "\\")),
                        Location::Search { root, .. } => root.to_string_lossy().into_owned(),
                    };
                    self.address.request_focus = true;
                }
                Action::FocusSearch => self.search_focus = true,
                Action::NewWindow(loc) => {
                    if let Ok(exe) = std::env::current_exe() {
                        let mut cmd = std::process::Command::new(exe);
                        match loc {
                            Location::Path(p) | Location::Archive { file: p, .. } | Location::Search { root: p, .. } => {
                                cmd.arg(p);
                            }
                            Location::ThisPc => {}
                        }
                        let _ = cmd.spawn();
                    }
                }
                Action::Run(input) => self.run_address(&input),

                Action::Copy | Action::Cut => {
                    let cut = matches!(action, Action::Cut);
                    let paths = self.tab().selected_paths();
                    if paths.is_empty() {
                        continue;
                    }
                    match eio_shell::clipboard::set_files(&paths, cut) {
                        Ok(()) => {
                            self.cut = if cut { paths.into_iter().collect() } else { HashSet::new() };
                        }
                        Err(e) => self.toast(e.to_string(), true),
                    }
                }
                Action::Paste(dest) => self.paste(dest),
                Action::Delete { permanent } => self.delete(permanent),
                Action::StartRename => self.tab_mut().start_rename(),
                Action::CommitRename(path, new) => {
                    let new = new.trim().to_string();
                    let old = file_name(&path);
                    if new.is_empty() || new == old {
                        continue;
                    }
                    self.rename(vec![(path, new)]);
                }
                Action::Rename(changes) => self.rename(changes),
                Action::BatchRename => {
                    let items = self.tab().selected_paths();
                    let in_search = matches!(self.tab().loc, Location::Search { .. });
                    if items.len() > 1 || (in_search && !items.is_empty()) {
                        self.batch = Some(BatchRename::new(items));
                    } else {
                        self.tab_mut().start_rename();
                    }
                }
                Action::NewFolder => self.new_item(true),
                Action::NewTextFile => self.new_item(false),
                Action::CopyTo | Action::MoveTo => {
                    let copy = matches!(action, Action::CopyTo);
                    let paths = self.tab().selected_paths();
                    if paths.is_empty() {
                        continue;
                    }
                    let title = if copy { "Copy items to" } else { "Move items to" };
                    if let Some(dest) = eio_shell::pick_folder(self.hwnd, title, self.current_dir().as_deref()) {
                        self.transfer(paths, dest, copy);
                    }
                }
                Action::Undo => self.undo(),
                Action::OrganizeDownloads(on) => self.set_organize(on),
                Action::SelectAll => self.tab_mut().select_all(),
                Action::InvertSelection => self.tab_mut().invert_selection(),
                Action::ContextMenu(target) => self.context_menu(target),
                Action::DragOut => {
                    let paths = self.tab().selected_paths();
                    if !paths.is_empty() && self.hwnd != 0 {
                        let _ = eio_shell::dnd::drag_files(&paths, self.hwnd);
                        self.release_pointer = true;
                        ctx.request_repaint();
                    }
                }
                Action::Drop { paths, target } => self.drop_files(paths, target),
                Action::Archive(a) => self.archive_action(a),
            }
        }
    }

    /// Inside an archive, file actions mean archive operations. Returns the
    /// action to apply normally, or None if it was handled (or is not
    /// possible there).
    fn redirect_in_archive(&mut self, action: Action) -> Option<Action> {
        // Search results are named by relative path: rename them with the
        // batch dialog (it works on full paths), and there is no folder to
        // create things in.
        if matches!(self.tab().loc, Location::Search { .. }) {
            match action {
                Action::StartRename => return Some(Action::BatchRename),
                Action::NewFolder | Action::NewTextFile => {
                    self.toast("Open a folder to create items in it.", false);
                    return None;
                }
                other => return Some(other),
            }
        }
        let Some((file, inner)) = self.tab().loc.archive().map(|(f, i)| (f.to_path_buf(), i.to_string())) else {
            return Some(action);
        };
        let selected: Vec<(String, bool)> = self.tab().selection().iter().filter_map(|e| e.inner.clone().map(|i| (i, e.is_dir))).collect();
        let a = match action {
            Action::OpenSelected => {
                let (dirs, files): (Vec<_>, Vec<_>) = selected.into_iter().partition(|(_, d)| *d);
                if let Some((d, _)) = dirs.into_iter().next() {
                    self.archive_action(ArcAction::OpenEntry { inner: d, is_dir: true });
                }
                for (f, _) in files {
                    self.archive_action(ArcAction::OpenEntry { inner: f, is_dir: false });
                }
                return None;
            }
            Action::Open(path, is_dir) if path.starts_with(&file) && path != file => {
                let entry = self.tab().entries.iter().find(|e| e.path == path).and_then(|e| e.inner.clone());
                match entry {
                    Some(inner) => ArcAction::OpenEntry { inner, is_dir },
                    None => return None,
                }
            }
            Action::Copy | Action::Cut => ArcAction::CopySelected,
            Action::DragOut => ArcAction::DragSelected,
            Action::Delete { .. } => ArcAction::DeleteSelected,
            Action::CopyTo => {
                if selected.is_empty() {
                    return None;
                }
                let strip = (!inner.is_empty()).then(|| inner.clone());
                ArcAction::ExtractDialog { archives: vec![file], only: Some(selected.into_iter().map(|(i, _)| i).collect()), strip }
            }
            Action::Paste(dest) if dest == file => match eio_shell::clipboard::get_files() {
                Some((sources, _)) => ArcAction::AddInto { archive: file, inner, sources },
                None => return None,
            },
            Action::Drop { paths, target } if target == file => ArcAction::AddInto { archive: file, inner, sources: paths },
            Action::ContextMenu(t) => {
                self.archive_tab_menu(matches!(t, MenuTarget::Background));
                return None;
            }
            Action::StartRename | Action::BatchRename | Action::NewFolder | Action::NewTextFile | Action::MoveTo => {
                self.toast("That isn't available inside an archive. Extract it first.", false);
                return None;
            }
            Action::Properties(p) if p.starts_with(&file) => ArcAction::Info(file),
            other => return Some(other),
        };
        self.archive_action(a);
        None
    }

    fn sort_by(&mut self, k: SortKey) {
        let tab = self.tab_mut();
        if tab.sort == k {
            tab.sort_ascending = !tab.sort_ascending;
        } else {
            tab.sort = k;
            tab.sort_ascending = k.default_ascending();
        }
        tab.dirty = true;
        tab.ensure_visible = true;
        let (s, a) = (tab.sort, tab.sort_ascending);
        self.settings.sort = s;
        self.settings.sort_ascending = a;
    }

    pub fn navigate(&mut self, loc: Location, select: Option<String>) {
        self.address.editing = false;
        self.icons.on_navigate();
        if loc == Location::ThisPc {
            self.refresh_drives();
        }
        let ctx = self.ctx.clone();
        let tab = self.tab_mut();
        tab.navigate(loc, &ctx);
        if select.is_some() {
            tab.set_pending_focus(select);
        }
    }

    fn open_selected(&mut self) {
        let items: Vec<(PathBuf, bool)> = self.tab().selection().iter().map(|e| (e.path.clone(), e.is_dir)).collect();
        let dirs: Vec<&(PathBuf, bool)> = items.iter().filter(|i| i.1).collect();
        // One folder: go into it. Several: each opens in its own tab.
        if dirs.len() == 1 {
            self.navigate(Location::Path(dirs[0].0.clone()), None);
        } else {
            for d in dirs {
                self.open_tab(Location::Path(d.0.clone()));
            }
        }
        for (p, is_dir) in &items {
            if !is_dir {
                self.open_file(p);
            }
        }
    }

    fn open_file(&mut self, path: &Path) {
        let is_lnk = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"));
        if is_lnk {
            if let Some(target) = eio_shell::resolve_shortcut(path) {
                if target.is_dir() {
                    self.navigate(Location::Path(target), None);
                    return;
                }
            }
        }
        if eio_archive::is_archive(path) {
            self.archive_action(ArcAction::Browse(path.to_path_buf()));
            return;
        }
        let path = path.to_path_buf();
        std::thread::spawn(move || {
            let _ = eio_shell::open(&path);
        });
    }

    /// Whatever was typed into the address bar: a path, a file, a shell
    /// alias, or a command to run.
    fn run_address(&mut self, input: &str) {
        let raw = input.trim().trim_matches('"');
        let lower = raw.to_lowercase();
        if raw.is_empty() || lower == "this pc" || lower == "shell:mycomputerfolder" {
            self.navigate(Location::ThisPc, None);
            return;
        }
        let alias = match lower.as_str() {
            "shell:desktop" => Some(KnownFolder::Desktop),
            "shell:downloads" => Some(KnownFolder::Downloads),
            "shell:personal" | "shell:documents" => Some(KnownFolder::Documents),
            "shell:my pictures" | "shell:pictures" => Some(KnownFolder::Pictures),
            "shell:my music" | "shell:music" => Some(KnownFolder::Music),
            "shell:my video" | "shell:videos" => Some(KnownFolder::Videos),
            "shell:profile" | "~" => Some(KnownFolder::Profile),
            "shell:appdata" => Some(KnownFolder::RoamingAppData),
            _ => None,
        };
        if let Some(p) = alias.and_then(|k| k.path()) {
            self.navigate(Location::Path(p), None);
            return;
        }
        let mut expanded = eio_core::expand_env(raw);
        if expanded.len() == 2 && expanded.ends_with(':') {
            expanded.push('\\');
        }
        let mut path = PathBuf::from(&expanded);
        if path.is_relative() {
            if let Some(cur) = self.current_dir() {
                let joined = cur.join(&path);
                if joined.exists() {
                    path = joined;
                }
            }
        }
        if path.is_dir() {
            self.navigate(Location::Path(path), None);
        } else if path.is_file() {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            if let Some(parent) = path.parent() {
                self.navigate(Location::Path(parent.to_path_buf()), name);
            }
        } else {
            // Not a path: let the shell run it (cmd, notepad, URLs...).
            self.address.editing = false;
            let cmd = raw.to_string();
            std::thread::spawn(move || {
                let _ = eio_shell::run(&cmd);
            });
        }
    }

    // ----- file operations ------------------------------------------------

    fn paste(&mut self, dest: PathBuf) {
        let Some((files, cut)) = eio_shell::clipboard::get_files() else {
            self.toast("Nothing to paste", false);
            return;
        };
        if cut {
            eio_shell::clipboard::clear();
            self.cut.clear();
        }
        self.transfer(files, dest, !cut);
    }

    /// Copy or move `srcs` into `dest`, recording undo and selecting the
    /// results.
    pub fn transfer(&mut self, srcs: Vec<PathBuf>, dest: PathBuf, copy: bool) {
        if !copy && srcs.iter().all(|s| s.parent() == Some(dest.as_path())) {
            return;
        }
        if srcs.iter().any(|s| dest.starts_with(s)) {
            self.toast("The destination folder is inside a source folder", true);
            return;
        }
        self.run_op(move |hwnd| {
            let before = names_in(&dest);
            let result = if copy { ops::copy(&srcs, &dest, hwnd) } else { ops::move_to(&srcs, &dest, hwnd) };
            let after = names_in(&dest);
            let mut created: Vec<String> = after.difference(&before).cloned().collect();
            created.sort();
            let undo = if copy {
                (!created.is_empty()).then(|| Undo::Created(created.iter().map(|n| dest.join(n)).collect()))
            } else {
                let moved: Vec<(PathBuf, PathBuf, String)> = srcs
                    .iter()
                    .filter(|s| !s.exists() && s.parent().is_some())
                    .map(|s| (dest.join(file_name(s)), s.parent().unwrap().to_path_buf(), file_name(s)))
                    .filter(|(now, _, _)| now.exists())
                    .collect();
                (!moved.is_empty()).then_some(Undo::Move(moved))
            };
            match result {
                Err(e) => OpDone { error: Some(e.to_string()), undo, dir: Some(dest), select: created, ..Default::default() },
                Ok(_) => OpDone { undo, dir: Some(dest), select: created, ..Default::default() },
            }
        });
    }

    fn delete(&mut self, permanent: bool) {
        let paths = self.tab().selected_paths();
        if paths.is_empty() {
            return;
        }
        let n = paths.len();
        let dir = self.current_dir();
        self.run_op(move |hwnd| match ops::delete(&paths, !permanent, hwnd) {
            Ok(OpResult::Done) => OpDone {
                message: Some(if permanent {
                    format!("Deleted {}", plural(n, "item"))
                } else {
                    format!("Moved {} to the Recycle Bin", plural(n, "item"))
                }),
                dir,
                ..Default::default()
            },
            Ok(OpResult::Aborted) => OpDone { dir, ..Default::default() },
            Err(e) => op_error(e),
        });
    }

    fn rename(&mut self, changes: Vec<(PathBuf, String)>) {
        let dir = changes[0].0.parent().map(Path::to_path_buf);
        self.run_op(move |hwnd| {
            let result = ops::rename(&changes, hwnd);
            let done: Vec<(PathBuf, String)> = changes
                .iter()
                .filter_map(|(p, new)| {
                    let now = p.with_file_name(new);
                    (now.exists() && !p.exists() || now == *p).then(|| (now, file_name(p)))
                })
                .collect();
            let select = changes.iter().map(|(_, n)| n.clone()).collect();
            OpDone {
                undo: (!done.is_empty()).then_some(Undo::Rename(done)),
                error: result.err().map(|e| e.to_string()),
                dir,
                select,
                ..Default::default()
            }
        });
    }

    fn new_item(&mut self, folder: bool) {
        let Some(dir) = self.current_dir() else { return };
        let name = if folder { unique_name(&dir, "New folder", "") } else { unique_name(&dir, "New Text Document", ".txt") };
        let path = dir.join(&name);
        let result = if folder { std::fs::create_dir(&path) } else { std::fs::write(&path, b"") };
        match result {
            Ok(()) => {
                self.undo.push(Undo::Created(vec![path]));
                self.reload_dir(&dir, None);
                self.tab_mut().rename_after_load(name);
            }
            Err(e) => self.toast(format!("Couldn't create {name}: {e}"), true),
        }
    }

    fn undo(&mut self) {
        let Some(u) = self.undo.pop() else {
            self.toast("Nothing to undo", false);
            return;
        };
        let label = u.label();
        self.run_op(move |hwnd| {
            let mut dirs: Vec<PathBuf> = Vec::new();
            let mut select: Vec<String> = Vec::new();
            let result = match &u {
                Undo::Rename(list) => {
                    let back: Vec<(PathBuf, String)> = list.iter().map(|(now, old)| (now.clone(), old.clone())).collect();
                    dirs.extend(list.iter().filter_map(|(p, _)| p.parent().map(Path::to_path_buf)));
                    select = list.iter().map(|(_, old)| old.clone()).collect();
                    ops::rename(&back, hwnd)
                }
                Undo::Move(list) => {
                    let mut r = Ok(OpResult::Done);
                    for (now, dir, name) in list {
                        dirs.push(dir.clone());
                        r = ops::move_as(now, dir, name, hwnd);
                        if r.is_err() {
                            break;
                        }
                    }
                    r
                }
                Undo::Created(list) => {
                    dirs.extend(list.iter().filter_map(|p| p.parent().map(Path::to_path_buf)));
                    let existing: Vec<PathBuf> = list.iter().filter(|p| p.exists()).cloned().collect();
                    if existing.is_empty() {
                        Ok(OpResult::Done)
                    } else {
                        ops::delete(&existing, true, hwnd)
                    }
                }
            };
            OpDone {
                message: result.is_ok().then(|| format!("Undid {label}")),
                error: result.err().map(|e| format!("Couldn't undo {label}: {e}")),
                dir: dirs.into_iter().next(),
                select,
                ..Default::default()
            }
        });
    }

    fn drop_files(&mut self, paths: Vec<PathBuf>, target: PathBuf) {
        if paths.iter().any(|p| *p == target) {
            return;
        }
        // Explorer's rule: same drive moves, another drive copies;
        // Ctrl forces a copy and Shift forces a move.
        let (ctrl, shift) = eio_shell::dnd::modifier_keys();
        let root = |p: &Path| p.components().next().map(|c| c.as_os_str().to_string_lossy().to_lowercase());
        let same_drive = paths.iter().all(|p| root(p) == root(&target));
        let copy = if ctrl { true } else if shift { false } else { !same_drive };
        self.transfer(paths, target, copy);
    }

    // ----- native context menu ------------------------------------------

    fn context_menu(&mut self, target: MenuTarget) {
        if self.hwnd == 0 {
            return;
        }
        let (_, shift) = eio_shell::dnd::modifier_keys();
        let (paths, background) = match target {
            MenuTarget::Selection => (self.tab().selected_paths(), None),
            MenuTarget::Path(p) => (vec![p], None),
            MenuTarget::Background => match self.current_dir() {
                Some(d) => (Vec::new(), Some(d)),
                None => return,
            },
        };
        let menu = match &background {
            Some(dir) => ContextMenu::for_background(self.hwnd, dir, shift),
            None if !paths.is_empty() => ContextMenu::for_items(self.hwnd, &paths, shift),
            None => return,
        };
        let menu = match menu {
            Ok(m) => m,
            Err(e) => {
                self.toast(format!("Couldn't open the menu: {e}"), true);
                return;
            }
        };

        let all_dirs = !paths.is_empty() && paths.iter().all(|p| p.is_dir());
        let mut extras = Vec::new();
        if background.is_some() {
            let tab = self.tab();
            let views = ViewMode::ALL
                .iter()
                .enumerate()
                .map(|(i, v)| MenuItem::item(X_VIEW + i as u32, mark(tab.view_mode == *v, v.label())))
                .collect();
            let sorts = SortKey::ALL
                .iter()
                .enumerate()
                .map(|(i, k)| MenuItem::item(X_SORT + i as u32, mark(tab.sort == *k, k.label())))
                .collect();
            extras.push(MenuItem::Sub { label: "View".into(), items: views });
            extras.push(MenuItem::Sub { label: "Sort by".into(), items: sorts });
            extras.push(MenuItem::item(X_REFRESH, "Refresh\tF5"));
            extras.push(MenuItem::Separator);
            if eio_shell::clipboard::has_files() {
                extras.push(MenuItem::item(X_PASTE, "Paste\tCtrl+V"));
            }
            if let Some(u) = self.undo.last() {
                extras.push(MenuItem::item(X_UNDO, format!("Undo {}\tCtrl+Z", u.label())));
            }
            extras.push(MenuItem::item(X_NEW_FOLDER, "New folder\tCtrl+Shift+N"));
            extras.push(MenuItem::item(X_NEW_TEXT, "New text document"));
            extras.push(MenuItem::Separator);
            extras.push(MenuItem::item(X_SELECT_ALL, "Select all\tCtrl+A"));
            extras.push(MenuItem::item(X_INVERT, "Invert selection"));
            extras.push(MenuItem::item(X_COPY_PATH, "Copy folder path"));
            extras.push(MenuItem::item(X_TERMINAL, "Open in Terminal"));
        } else {
            if all_dirs {
                extras.push(MenuItem::Item { id: X_NEW_TAB, label: "Open in new tab".into(), default: false });
                extras.push(MenuItem::item(X_NEW_WINDOW, "Open in new window"));
                if paths.len() == 1 {
                    extras.push(MenuItem::item(X_TERMINAL, "Open in Terminal"));
                }
            }
            extras.push(MenuItem::item(X_SHARE, "Share to phone…"));
            if all_dirs && paths.len() == 1 {
                if eio_vault::is_locked(&paths[0]) {
                    extras.push(MenuItem::item(X_UNLOCK, "Unlock…"));
                    extras.push(MenuItem::item(X_CHANGE_PW, "Change password…"));
                } else {
                    extras.push(MenuItem::item(X_LOCK, "Lock with password…"));
                }
            }
            extras.push(MenuItem::item(X_COPY_TO, "Copy to folder…"));
            extras.push(MenuItem::item(X_MOVE_TO, "Move to folder…"));
            if paths.len() > 1 {
                extras.push(MenuItem::item(X_BATCH_RENAME, "Rename all…\tF2"));
            }
            extras.push(MenuItem::Separator);
            extras.extend(archive_ui::menu_items(&paths));
        }
        menu.add_extras(&extras);

        let Some(picked) = menu.track() else { return };
        match picked {
            Picked::Extra(id) => {
                if !self.archive_menu_pick(id, &paths) {
                    self.menu_extra(id, &paths, background.as_deref());
                }
            }
            Picked::Shell { cmd, verb } => {
                if !self.intercept_verb(&verb, &paths, background.as_deref(), shift) {
                    if let Err(e) = menu.invoke(cmd) {
                        // Cancelled UAC prompts and similar end here; only report real failures.
                        if e.to_string().contains("0x800704C7") {
                            return;
                        }
                        self.toast(format!("Command failed: {e}"), true);
                    }
                }
            }
        }
    }

    /// Handle shell verbs the app does itself. Returns true if handled.
    fn intercept_verb(&mut self, verb: &str, paths: &[PathBuf], background: Option<&Path>, shift: bool) -> bool {
        let all_dirs = !paths.is_empty() && paths.iter().all(|p| p.is_dir());
        match verb {
            "open" | "explore" | "opennewwindow" | "opennewprocess" if all_dirs => {
                if verb == "open" || verb == "explore" {
                    self.navigate(Location::Path(paths[0].clone()), None);
                    for p in &paths[1..] {
                        self.open_tab(Location::Path(p.clone()));
                    }
                } else {
                    for p in paths {
                        self.actions.push(Action::NewWindow(Location::Path(p.clone())));
                    }
                }
                true
            }
            "rename" if background.is_none() => {
                self.actions.push(if paths.len() > 1 { Action::BatchRename } else { Action::StartRename });
                true
            }
            "delete" if background.is_none() => {
                self.actions.push(Action::Delete { permanent: shift });
                true
            }
            "copy" | "cut" if background.is_none() && self.tab().selected_paths() == paths => {
                self.actions.push(if verb == "cut" { Action::Cut } else { Action::Copy });
                true
            }
            "paste" => {
                let dest = background.map(Path::to_path_buf).or_else(|| paths.first().filter(|p| p.is_dir()).cloned());
                if let Some(d) = dest {
                    self.paste(d);
                    return true;
                }
                false
            }
            "newfolder" if background.is_some() => {
                self.new_item(true);
                true
            }
            _ => false,
        }
    }

    fn menu_extra(&mut self, id: u32, paths: &[PathBuf], background: Option<&Path>) {
        match id {
            X_LOCK => self.ask_lock(paths[0].clone()),
            X_UNLOCK => self.navigate(Location::Path(paths[0].clone()), None),
            X_CHANGE_PW => self.ask_change_password(paths[0].clone()),
            X_SHARE => self.open_phone_share(paths.to_vec()),
            X_NEW_TAB => {
                for p in paths {
                    self.open_tab(Location::Path(p.clone()));
                }
            }
            X_NEW_WINDOW => {
                for p in paths {
                    self.actions.push(Action::NewWindow(Location::Path(p.clone())));
                }
            }
            X_COPY_PATH => {
                let text = match background {
                    Some(d) => d.display().to_string(),
                    None => paths.iter().map(|p| format!("\"{}\"", p.display())).collect::<Vec<_>>().join("\r\n"),
                };
                self.ctx.output_mut(|o| o.copied_text = text);
            }
            X_TERMINAL => {
                if let Some(d) = background.map(Path::to_path_buf).or_else(|| paths.first().cloned()) {
                    open_terminal(&d);
                }
            }
            X_REFRESH => self.actions.push(Action::Refresh),
            X_PASTE => {
                if let Some(d) = background {
                    self.paste(d.to_path_buf());
                }
            }
            X_UNDO => self.undo(),
            X_NEW_FOLDER => self.new_item(true),
            X_NEW_TEXT => self.new_item(false),
            X_SELECT_ALL => self.tab_mut().select_all(),
            X_INVERT => self.tab_mut().invert_selection(),
            X_COPY_TO => self.actions.push(Action::CopyTo),
            X_MOVE_TO => self.actions.push(Action::MoveTo),
            X_BATCH_RENAME => self.actions.push(Action::BatchRename),
            v if (X_VIEW..X_VIEW + 6).contains(&v) => self.actions.push(Action::SetView(ViewMode::ALL[(v - X_VIEW) as usize])),
            s if (X_SORT..X_SORT + 4).contains(&s) => self.sort_by(SortKey::ALL[(s - X_SORT) as usize]),
            _ => {}
        }
    }
}

fn mark(on: bool, label: &str) -> String {
    if on {
        format!("• {label}")
    } else {
        format!("   {label}")
    }
}
