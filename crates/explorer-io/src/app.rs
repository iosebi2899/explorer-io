//! Application state, frame layout, keyboard shortcuts and actions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};

use egui::{Key, Modifiers, PointerButton};
use eio_core::{Location, SortKey, ViewMode};
use eio_shell::{DriveInfo, KnownFolder};

use crate::icons::Icons;
use crate::settings::Settings;
use crate::tab::Tab;
use crate::{chrome, nav, views};

/// Everything the UI can ask for. Widgets push actions; they are applied
/// after the frame is laid out, which keeps borrowing simple.
pub enum Action {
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
    OpenWith(PathBuf),
    Terminal(PathBuf),
    CopyText(String),
    Properties(PathBuf),
    SetView(ViewMode),
    SortBy(SortKey),
    EditAddress,
    FocusSearch,
    NewWindow(Location),
    Run(String),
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
}

pub struct ExplorerApp {
    pub ctx: egui::Context,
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

        let mut app = Self {
            icons: Icons::new(&ctx),
            ctx,
            tabs: Vec::new(),
            active: 0,
            next_tab_id: 1,
            known,
            home: KnownFolder::Profile.path(),
            drives: Vec::new(),
            drives_rx: None,
            nav: NavState { expanded: HashSet::new(), children: HashMap::new() },
            actions: Vec::new(),
            address: AddressState { editing: false, text: String::new(), request_focus: false },
            search_focus: false,
            subdir_cache: HashMap::new(),
            title: String::new(),
            settings,
        };
        app.refresh_drives();

        let start_locs: Vec<Location> = match start {
            Some(p) => vec![Location::Path(p)],
            None if app.settings.restore_session && !app.settings.session_tabs.is_empty() => {
                app.settings.session_tabs.clone()
            }
            None => vec![Location::ThisPc],
        };
        for loc in start_locs {
            let loc = match loc {
                Location::Path(p) if !p.exists() => Location::ThisPc,
                other => other,
            };
            app.open_tab(loc);
        }
        app.active = app.settings.session_active.min(app.tabs.len() - 1);
        app
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    fn open_tab(&mut self, loc: Location) {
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

    fn save_session(&mut self) {
        self.settings.session_tabs = self.tabs.iter().map(|t| t.loc.clone()).collect();
        self.settings.session_active = self.active;
        self.settings.save();
    }

    // ----- actions --------------------------------------------------------

    fn apply_actions(&mut self) {
        let ctx = self.ctx.clone();
        for action in std::mem::take(&mut self.actions) {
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
                    if i < self.tabs.len() {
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
                    self.subdir_cache.clear();
                    self.refresh_drives();
                    self.tab_mut().refresh(&ctx);
                }
                Action::OpenSelected => {
                    let items: Vec<(PathBuf, bool)> =
                        self.tab().selection().iter().map(|e| (e.path.clone(), e.is_dir)).collect();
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
                Action::Open(p, is_dir) => {
                    if is_dir {
                        self.navigate(Location::Path(p), None);
                    } else {
                        self.open_file(&p);
                    }
                }
                Action::OpenWith(p) => {
                    let _ = eio_shell::open_with(&p);
                }
                Action::Terminal(dir) => open_terminal(&dir),
                Action::CopyText(s) => ctx.output_mut(|o| o.copied_text = s),
                Action::Properties(p) => eio_shell::show_properties(&p),
                Action::SetView(v) => {
                    self.tab_mut().view_mode = v;
                    self.tab_mut().ensure_visible = true;
                    self.settings.view = v;
                }
                Action::SortBy(k) => {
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
                Action::EditAddress => {
                    self.address.editing = true;
                    self.address.text = match &self.tab().loc {
                        Location::ThisPc => "This PC".into(),
                        Location::Path(p) => p.to_string_lossy().into_owned(),
                    };
                    self.address.request_focus = true;
                }
                Action::FocusSearch => self.search_focus = true,
                Action::NewWindow(loc) => {
                    if let Ok(exe) = std::env::current_exe() {
                        let mut cmd = std::process::Command::new(exe);
                        if let Location::Path(p) = loc {
                            cmd.arg(p);
                        }
                        let _ = cmd.spawn();
                    }
                }
                Action::Run(input) => self.run_address(&input),
            }
        }
    }

    fn navigate(&mut self, loc: Location, select: Option<String>) {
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
            if let Some(cur) = self.tab().loc.path() {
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

    // ----- keyboard ---------------------------------------------------------

    fn handle_keys(&mut self, ctx: &egui::Context) {
        let text_focus = ctx.memory(|m| m.focused().is_some());
        let mut acts = Vec::new();

        ctx.input_mut(|i| {
            let alt = Modifiers::ALT;
            let cmd = Modifiers::COMMAND;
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
            if i.consume_key(cmd, Key::N) {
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

            // List keys: only when no text box has focus.
            let tab = &mut self.tabs[self.active];
            let n = tab.view.len();
            if i.consume_key(Modifiers::NONE, Key::Backspace) {
                acts.push(Action::Back);
            }
            if i.consume_key(cmd, Key::A) {
                tab.select_all();
            }
            if i.consume_key(Modifiers::NONE, Key::Enter) {
                acts.push(Action::OpenSelected);
            }
            if i.consume_key(alt, Key::Enter) {
                let target = tab.selection().first().map(|e| e.path.clone()).or_else(|| tab.loc.path().map(Path::to_path_buf));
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
            if i.consume_key(Modifiers::NONE, Key::Escape) {
                tab.clear_selection();
            }
            if n > 0 {
                let grid = !matches!(tab.view_mode, ViewMode::Details);
                let cols = if grid { tab.grid_cols.max(1) } else { 1 };
                let page = ((tab.viewport_h / 24.0) as usize).max(1) * cols;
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
    }
}

fn open_terminal(dir: &Path) {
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
        if let Some(rx) = &self.drives_rx {
            if let Ok(d) = rx.try_recv() {
                self.drives = d;
                self.drives_rx = None;
            }
        }
        for t in &mut self.tabs {
            t.poll();
        }
        let show_hidden = self.settings.show_hidden;
        if self.tab().dirty {
            self.tab_mut().rebuild_view(show_hidden);
        }

        self.handle_keys(ctx);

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
        views::content(self, ctx);

        self.apply_actions();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_session();
    }
}
