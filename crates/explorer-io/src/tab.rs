//! One browsing tab: location, history, listing and selection.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

use egui::Modifiers;
use eio_core::{Entry, Location, SortKey, ViewMode};

use crate::settings::Settings;

#[derive(Clone)]
struct HistoryItem {
    loc: Location,
    scroll: f32,
    focus: Option<String>,
}

/// Messages from a listing thread, tagged with the load generation.
enum Load {
    /// A whole folder (or its error).
    All(std::io::Result<Vec<Entry>>),
    /// More search results.
    More(Vec<Entry>),
    /// The search is complete.
    Finished,
}

type LoadResult = (u64, Load);

/// An item being renamed in place.
pub struct InlineRename {
    pub name: String,
    pub text: String,
    /// First frame: focus the editor and select the name without extension.
    pub start: bool,
}

pub struct Tab {
    pub id: u64,
    pub loc: Location,
    history: Vec<HistoryItem>,
    hist_idx: usize,

    pub entries: Vec<Entry>,
    /// Indices into `entries` of the visible items, in display order.
    pub view: Vec<usize>,
    pub dirty: bool,
    pub loading: bool,
    pub error: Option<String>,

    pub selected: HashSet<String>,
    pub cursor: Option<usize>,
    anchor: Option<usize>,

    pub view_mode: ViewMode,
    pub sort: SortKey,
    pub sort_ascending: bool,
    pub filter: String,

    pub scroll: f32,
    pub viewport_h: f32,
    pub pending_scroll: Option<f32>,
    pub ensure_visible: bool,
    pub grid_cols: usize,
    pub renaming: Option<InlineRename>,
    pending_rename: Option<String>,

    rx: Option<Receiver<LoadResult>>,
    /// Stops the running search walk.
    search_cancel: Option<Arc<AtomicBool>>,
    generation: u64,
    pending_focus: Option<String>,
    restore_selection: Option<HashSet<String>>,
    type_buf: String,
    type_time: f64,
}

impl Tab {
    pub fn new(id: u64, loc: Location, settings: &Settings, ctx: &egui::Context) -> Self {
        let mut t = Self {
            id,
            loc: loc.clone(),
            history: vec![HistoryItem { loc, scroll: 0.0, focus: None }],
            hist_idx: 0,
            entries: Vec::new(),
            view: Vec::new(),
            dirty: false,
            loading: false,
            error: None,
            selected: HashSet::new(),
            cursor: None,
            anchor: None,
            view_mode: settings.view,
            sort: settings.sort,
            sort_ascending: settings.sort_ascending,
            filter: String::new(),
            scroll: 0.0,
            viewport_h: 0.0,
            pending_scroll: None,
            ensure_visible: false,
            grid_cols: 1,
            renaming: None,
            pending_rename: None,
            rx: None,
            search_cancel: None,
            generation: 0,
            pending_focus: None,
            restore_selection: None,
            type_buf: String::new(),
            type_time: 0.0,
        };
        t.load(ctx, None, 0.0);
        t
    }

    pub fn title(&self, drives: &[eio_shell::DriveInfo]) -> String {
        match &self.loc {
            Location::ThisPc => "This PC".into(),
            Location::Path(p) => match p.file_name() {
                Some(n) => n.to_string_lossy().into_owned(),
                None => drives
                    .iter()
                    .find(|d| d.root == *p)
                    .map(|d| d.display.clone())
                    .unwrap_or_else(|| p.to_string_lossy().into_owned()),
            },
            Location::Archive { file, inner } => match inner.rsplit('/').next().filter(|s| !s.is_empty()) {
                Some(n) => n.to_string(),
                None => file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            },
            Location::Search { query, .. } => format!("Search: {query}"),
        }
    }

    fn load(&mut self, ctx: &egui::Context, focus: Option<String>, scroll: f32) {
        self.generation += 1;
        self.entries.clear();
        self.view.clear();
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.error = None;
        self.filter.clear();
        self.pending_focus = focus;
        self.pending_scroll = Some(scroll);
        self.restore_selection = None;
        self.renaming = None;
        self.pending_rename = None;
        self.start_listing(ctx);
    }

    fn start_listing(&mut self, ctx: &egui::Context) {
        if let Some(c) = self.search_cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        match &self.loc {
            Location::ThisPc => {
                self.loading = false;
                self.rx = None;
            }
            Location::Search { root, query } => {
                let (tx, rx) = channel();
                let (root, query) = (root.clone(), eio_core::Query::parse(query));
                let generation = self.generation;
                let cancel = Arc::new(AtomicBool::new(false));
                self.search_cancel = Some(cancel.clone());
                self.entries.clear();
                self.dirty = true;
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    eio_shell::ensure_com();
                    eio_core::search(&root, &query, false, &cancel, |batch| {
                        let ok = tx.send((generation, Load::More(batch))).is_ok();
                        ctx.request_repaint();
                        ok
                    });
                    let _ = tx.send((generation, Load::Finished));
                    ctx.request_repaint();
                });
                self.rx = Some(rx);
                self.loading = true;
            }
            Location::Path(p) => {
                let (tx, rx) = channel();
                let path = p.clone();
                let generation = self.generation;
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    eio_shell::ensure_com();
                    let _ = tx.send((generation, Load::All(eio_core::list_dir(&path))));
                    ctx.request_repaint();
                });
                self.rx = Some(rx);
                self.loading = true;
            }
            Location::Archive { file, inner } => {
                let (tx, rx) = channel();
                let (file, inner) = (file.clone(), inner.clone());
                let generation = self.generation;
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    eio_shell::ensure_com();
                    let r = crate::archive_ui::list_dir(&file, &inner).map_err(|e| {
                        let msg = if crate::archive_ui::is_password_error(&e) { crate::archive_ui::PASSWORD_MARK.to_string() } else { e.to_string() };
                        std::io::Error::other(msg)
                    });
                    let _ = tx.send((generation, Load::All(r)));
                    ctx.request_repaint();
                });
                self.rx = Some(rx);
                self.loading = true;
            }
        }
    }

    /// Re-read the folder, keeping selection, filter and scroll position.
    pub fn refresh(&mut self, ctx: &egui::Context) {
        self.generation += 1;
        self.restore_selection = Some(self.selected.clone());
        self.pending_focus = self.cursor_name();
        self.pending_scroll = Some(self.scroll);
        self.start_listing(ctx);
    }

    /// Take a finished listing, if any.
    pub fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        let mut done = false;
        while let Ok((generation, msg)) = rx.try_recv() {
            if generation != self.generation {
                continue;
            }
            match msg {
                Load::All(Ok(entries)) => {
                    self.entries = entries;
                    self.error = None;
                    done = true;
                }
                Load::All(Err(e)) => {
                    self.entries.clear();
                    self.error = Some(e.to_string());
                    done = true;
                }
                Load::More(mut batch) => self.entries.append(&mut batch),
                Load::Finished => done = true,
            }
            self.dirty = true;
            if done {
                break;
            }
        }
        if done {
            self.rx = None;
            self.loading = false;
            self.search_cancel = None;
        }
    }

    pub fn searching(&self) -> bool {
        self.search_cancel.is_some()
    }

    /// Stop a running search (keeps what was found so far).
    pub fn stop_search(&mut self) {
        if let Some(c) = self.search_cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
    }

    pub fn rebuild_view(&mut self, show_hidden: bool) {
        let keep_cursor = self.cursor_name();
        let filter = self.filter.to_lowercase();
        self.view = (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                (show_hidden || !e.is_hidden())
                    && (filter.is_empty() || e.name.to_lowercase().contains(&filter))
            })
            .collect();
        eio_core::sort_indices(&self.entries, &mut self.view, self.sort, self.sort_ascending);
        self.dirty = false;

        let names: HashSet<&str> = self.view.iter().map(|&i| self.entries[i].name.as_str()).collect();
        if let Some(sel) = self.restore_selection.take() {
            self.selected = sel;
        }
        self.selected.retain(|n| names.contains(n.as_str()));
        self.cursor = keep_cursor.and_then(|n| self.index_of(&n));

        if let Some(name) = self.pending_focus.take() {
            if let Some(i) = self.index_of(&name) {
                if self.selected.is_empty() {
                    self.selected.insert(name);
                }
                self.cursor = Some(i);
                self.anchor = Some(i);
                self.ensure_visible = true;
            }
        }

        if let Some(name) = self.pending_rename.take() {
            if let Some(i) = self.index_of(&name) {
                self.select_only(i);
                self.ensure_visible = true;
                self.renaming = Some(InlineRename { text: name.clone(), name, start: true });
            }
        }
        if let Some(r) = &self.renaming {
            if self.index_of(&r.name).is_none() {
                self.renaming = None;
            }
        }
    }

    /// Start renaming the item under the cursor.
    pub fn start_rename(&mut self) {
        let Some(c) = self.cursor.filter(|&c| c < self.view.len()) else { return };
        let name = self.entry(c).name.clone();
        self.select_only(c);
        self.renaming = Some(InlineRename { text: name.clone(), name, start: true });
        self.ensure_visible = true;
    }

    /// After the next reload, select these items (e.g. pasted files).
    pub fn select_after_load(&mut self, names: Vec<String>) {
        self.pending_focus = names.first().cloned();
        self.restore_selection = Some(names.into_iter().collect());
    }

    /// After the next reload, rename this item in place (new folder).
    pub fn rename_after_load(&mut self, name: String) {
        self.pending_focus = Some(name.clone());
        self.pending_rename = Some(name);
    }

    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.view.iter().position(|&i| self.entries[i].name == name)
    }

    pub fn entry(&self, i: usize) -> &Entry {
        &self.entries[self.view[i]]
    }

    fn cursor_name(&self) -> Option<String> {
        self.cursor.and_then(|c| self.view.get(c)).map(|&i| self.entries[i].name.clone())
    }

    // ----- navigation ----------------------------------------------------

    fn remember_position(&mut self) {
        let focus = self.cursor_name();
        if let Some(h) = self.history.get_mut(self.hist_idx) {
            h.scroll = self.scroll;
            h.focus = focus;
        }
    }

    pub fn navigate(&mut self, loc: Location, ctx: &egui::Context) {
        if loc == self.loc {
            self.refresh(ctx);
            return;
        }
        self.remember_position();
        self.history.truncate(self.hist_idx + 1);
        self.history.push(HistoryItem { loc: loc.clone(), scroll: 0.0, focus: None });
        self.hist_idx = self.history.len() - 1;
        self.loc = loc;
        self.load(ctx, None, 0.0);
    }

    /// Item to select once the current listing arrives.
    pub fn set_pending_focus(&mut self, name: Option<String>) {
        self.pending_focus = name;
    }

    pub fn can_back(&self) -> bool {
        self.hist_idx > 0
    }

    pub fn can_forward(&self) -> bool {
        self.hist_idx + 1 < self.history.len()
    }

    pub fn back(&mut self, ctx: &egui::Context) {
        if self.can_back() {
            self.go_history(self.hist_idx - 1, ctx);
        }
    }

    pub fn forward(&mut self, ctx: &egui::Context) {
        if self.can_forward() {
            self.go_history(self.hist_idx + 1, ctx);
        }
    }

    fn go_history(&mut self, idx: usize, ctx: &egui::Context) {
        self.remember_position();
        self.hist_idx = idx;
        let h = self.history[idx].clone();
        self.loc = h.loc;
        self.load(ctx, h.focus, h.scroll);
    }

    /// Go to the parent folder and select the folder we came from.
    pub fn up(&mut self, ctx: &egui::Context) {
        let Some(parent) = self.loc.parent() else { return };
        let child = self.loc.path().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        self.navigate(parent, ctx);
        self.set_pending_focus(child);
    }

    // ----- selection -----------------------------------------------------

    pub fn select_only(&mut self, i: usize) {
        self.selected.clear();
        self.selected.insert(self.entry(i).name.clone());
        self.cursor = Some(i);
        self.anchor = Some(i);
    }

    fn select_range(&mut self, to: usize, additive: bool) {
        let from = self.anchor.unwrap_or(to).min(self.view.len().saturating_sub(1));
        if !additive {
            self.selected.clear();
        }
        let (a, b) = if from <= to { (from, to) } else { (to, from) };
        for k in a..=b {
            let name = self.entry(k).name.clone();
            self.selected.insert(name);
        }
        self.cursor = Some(to);
    }

    pub fn toggle(&mut self, i: usize) {
        let name = self.entry(i).name.clone();
        if !self.selected.remove(&name) {
            self.selected.insert(name);
        }
        self.cursor = Some(i);
        self.anchor = Some(i);
    }

    /// Mouse click with Explorer's modifier semantics.
    pub fn click(&mut self, i: usize, m: Modifiers) {
        if m.shift {
            self.select_range(i, m.command);
        } else if m.command {
            self.toggle(i);
        } else {
            self.select_only(i);
        }
    }

    /// Keyboard cursor move with Explorer's modifier semantics.
    pub fn move_cursor(&mut self, to: usize, m: Modifiers) {
        if self.view.is_empty() {
            return;
        }
        let to = to.min(self.view.len() - 1);
        if m.shift {
            self.select_range(to, m.command);
        } else if m.command {
            self.cursor = Some(to);
        } else {
            self.select_only(to);
        }
        self.ensure_visible = true;
    }

    pub fn select_all(&mut self) {
        self.selected = self.view.iter().map(|&i| self.entries[i].name.clone()).collect();
    }

    pub fn invert_selection(&mut self) {
        let all: HashSet<String> = self.view.iter().map(|&i| self.entries[i].name.clone()).collect();
        self.selected = all.difference(&self.selected).cloned().collect();
    }

    /// Paths of the selected items, in display order.
    pub fn selected_paths(&self) -> Vec<std::path::PathBuf> {
        self.selection().iter().map(|e| e.path.clone()).collect()
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
    }

    pub fn is_selected(&self, i: usize) -> bool {
        self.selected.contains(&self.entry(i).name)
    }

    /// Selected items in display order.
    pub fn selection(&self) -> Vec<&Entry> {
        self.view
            .iter()
            .map(|&i| &self.entries[i])
            .filter(|e| self.selected.contains(&e.name))
            .collect()
    }

    /// Type-ahead: jump to the next item whose name starts with what was typed.
    pub fn type_to_find(&mut self, text: &str, now: f64) {
        if now - self.type_time > 1.0 {
            self.type_buf.clear();
        }
        self.type_time = now;
        self.type_buf.push_str(&text.to_lowercase());
        let n = self.view.len();
        if n == 0 {
            return;
        }
        // A fresh single letter moves past the current item; a longer prefix refines it.
        let start = match self.cursor {
            Some(c) if self.type_buf.chars().count() == 1 => c + 1,
            Some(c) => c,
            None => 0,
        };
        for k in 0..n {
            let i = (start + k) % n;
            if self.entry(i).name.to_lowercase().starts_with(&self.type_buf) {
                self.select_only(i);
                self.ensure_visible = true;
                return;
            }
        }
    }

    /// Scroll so that row `row` (of height `row_h`) is visible.
    pub fn scroll_into_view(&mut self, row: usize, row_h: f32) {
        let top = row as f32 * row_h;
        let bottom = top + row_h;
        if top < self.scroll {
            self.pending_scroll = Some(top);
        } else if bottom > self.scroll + self.viewport_h && self.viewport_h > 0.0 {
            self.pending_scroll = Some(bottom - self.viewport_h);
        }
    }
}

impl Drop for Tab {
    fn drop(&mut self) {
        self.stop_search();
    }
}
