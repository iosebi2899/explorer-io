//! Command palette (` / F1): one box that finds commands, places
//! (known folders, drives) and the items in the current folder by fuzzy
//! matching. Up/Down pick, Enter runs, Esc closes.

use eio_core::{Location, SortKey, ViewMode};
use egui::{vec2, Color32, Frame, Id, Key, Margin, Modifiers, Order, RichText, ScrollArea, Sense, Stroke, TextEdit};

use crate::app::{Action, ExplorerApp};
use crate::{glyph, theme};

enum Run {
    Cmd(fn(&mut ExplorerApp)),
    Act(fn(&ExplorerApp) -> Action),
    Go(Location),
    /// Open (or browse into) an item of the current folder.
    Item(std::path::PathBuf, bool),
}

struct Item {
    label: String,
    detail: String,
    icon: &'static str,
    run: Run,
}

#[derive(Default)]
pub struct Palette {
    pub open: bool,
    query: String,
    sel: usize,
    items: Vec<Item>,
    focus: bool,
}

/// (label, shortcut, icon, what it does)
type CmdDef = (&'static str, &'static str, &'static str, Run);

fn commands() -> Vec<CmdDef> {
    use Run::{Act, Cmd};
    vec![
        ("New tab", "Ctrl+T", glyph::ADD, Act(|a| Action::NewTab(a.tab().loc.clone()))),
        ("Close tab", "Ctrl+W", glyph::CLOSE, Act(|a| Action::CloseTab(a.active))),
        ("New window", "Ctrl+N", glyph::ADD, Act(|a| Action::NewWindow(a.tab().loc.clone()))),
        ("Go back", "Alt+Left", glyph::BACK, Act(|_| Action::Back)),
        ("Go forward", "Alt+Right", glyph::FORWARD, Act(|_| Action::Forward)),
        ("Go up a level", "Alt+Up", glyph::UP, Act(|_| Action::Up)),
        ("Refresh", "F5", glyph::REFRESH, Act(|_| Action::Refresh)),
        ("Edit address", "Ctrl+L", glyph::FOLDER, Act(|_| Action::EditAddress)),
        ("Search", "Ctrl+F", glyph::SEARCH, Act(|_| Action::FocusSearch)),
        ("New folder", "Ctrl+Shift+N", glyph::FOLDER, Act(|_| Action::NewFolder)),
        ("New text document", "", glyph::DOCUMENT, Act(|_| Action::NewTextFile)),
        ("Copy", "Ctrl+C", glyph::COPY, Act(|_| Action::Copy)),
        ("Cut", "Ctrl+X", glyph::CUT, Act(|_| Action::Cut)),
        ("Rename", "F2", glyph::RENAME, Act(|_| Action::StartRename)),
        ("Batch rename (find/replace, regex, numbering)", "", glyph::RENAME, Act(|_| Action::BatchRename)),
        ("Delete", "Del", glyph::DELETE, Act(|_| Action::Delete { permanent: false })),
        ("Delete permanently", "Shift+Del", glyph::DELETE, Act(|_| Action::Delete { permanent: true })),
        ("Copy to folder…", "", glyph::COPY, Act(|_| Action::CopyTo)),
        ("Move to folder…", "", glyph::CUT, Act(|_| Action::MoveTo)),
        ("Undo", "Ctrl+Z", glyph::UNDO, Act(|_| Action::Undo)),
        ("Select all", "Ctrl+A", glyph::DOCUMENT, Act(|_| Action::SelectAll)),
        ("Invert selection", "", glyph::DOCUMENT, Act(|_| Action::InvertSelection)),
        ("Open in Terminal", "", glyph::TERMINAL, Cmd(|a| {
            if let Some(p) = a.tab().loc.path() {
                let p = p.to_path_buf();
                a.actions.push(Action::Terminal(p));
            }
        })),
        ("Copy path", "Ctrl+Shift+C", glyph::COPY, Cmd(|a| {
            let paths: Vec<String> = a.tab().selected_paths().iter().map(|p| format!("\"{}\"", p.display())).collect();
            let text = if paths.is_empty() {
                a.tab().loc.path().map(|p| format!("\"{}\"", p.display())).unwrap_or_default()
            } else {
                paths.join("\r\n")
            };
            a.actions.push(Action::CopyText(text));
        })),
        ("Properties", "Alt+Enter", glyph::DOCUMENT, Cmd(|a| {
            let target = a.tab().selected_paths().into_iter().next().or_else(|| a.tab().loc.path().map(|p| p.to_path_buf()));
            if let Some(p) = target {
                a.actions.push(Action::Properties(p));
            }
        })),
        ("Settings", "Ctrl+,", glyph::EYE, Cmd(|a| a.open_settings())),
        ("Quick Look", "Space", glyph::PREVIEW, Cmd(|a| a.quicklook.toggle())),
        ("Toggle preview pane", "Alt+P", glyph::PREVIEW, Cmd(|a| a.settings.show_preview = !a.settings.show_preview)),
        ("Toggle dual pane", "Ctrl+\\", glyph::VIEW_ICONS, Cmd(|a| a.toggle_split())),
        ("Share to phone (QR code / Quick Share)", "", glyph::PHONE, Cmd(|a| a.open_phone_share(a.tab().selected_paths()))),
        ("Lock folder with password", "", glyph::LOCK, Cmd(|a| {
            let sel = a.tab().selected_paths();
            match sel.first().filter(|p| p.is_dir()).cloned().or_else(|| a.tab().loc.path().map(|p| p.to_path_buf())) {
                Some(d) => a.ask_lock(d),
                None => a.toast("Select a folder to lock.", true),
            }
        })),
        ("Switch pane", "Tab", glyph::VIEW_ICONS, Cmd(|a| a.switch_pane())),
        ("Copy selection to other pane", "Shift+F5", glyph::COPY, Cmd(|a| a.to_other_pane(true))),
        ("Move selection to other pane", "Shift+F6", glyph::CUT, Cmd(|a| a.to_other_pane(false))),
        ("Calculate folder sizes", "Ctrl+Shift+S", glyph::FOLDER, Cmd(|a| a.calc_folder_sizes())),
        ("Compute file hashes (CRC32, MD5, SHA-1, SHA-256)", "Ctrl+Shift+H", glyph::DOCUMENT, Cmd(|a| a.open_hashes())),
        ("Toggle hidden items", "", glyph::EYE, Cmd(|a| {
            a.settings.show_hidden = !a.settings.show_hidden;
            for t in &mut a.tabs {
                t.dirty = true;
            }
        })),
        ("Toggle file name extensions", "", glyph::EYE, Cmd(|a| a.settings.show_extensions = !a.settings.show_extensions)),
        ("View: Details", "Ctrl+Shift+6", glyph::VIEW_DETAILS, Act(|_| Action::SetView(ViewMode::Details))),
        ("View: Large icons", "Ctrl+Shift+2", glyph::VIEW_ICONS, Act(|_| Action::SetView(ViewMode::LargeIcons))),
        ("Sort by name", "", glyph::SORT, Act(|_| Action::SortBy(SortKey::Name))),
        ("Sort by date modified", "", glyph::SORT, Act(|_| Action::SortBy(SortKey::Modified))),
        ("Sort by type", "", glyph::SORT, Act(|_| Action::SortBy(SortKey::Type))),
        ("Sort by size", "", glyph::SORT, Act(|_| Action::SortBy(SortKey::Size))),
        ("Archive: extract here", "", glyph::ARCHIVE, Act(|a| Action::Archive(crate::archive_ui::ArcAction::ExtractHere(a.tab().selected_paths())))),
        ("Archive: add to archive…", "", glyph::ARCHIVE, Act(|a| Action::Archive(crate::archive_ui::ArcAction::AddDialog(a.tab().selected_paths())))),
        ("Archive: test", "", glyph::ARCHIVE, Act(|a| Action::Archive(crate::archive_ui::ArcAction::Test(a.tab().selected_paths())))),
    ]
}

/// Fuzzy score of `q` (lowercase) in `text`; None if it doesn't match.
/// Substrings beat scattered letters; earlier and word-start hits win.
pub fn score(text: &str, q: &str) -> Option<i32> {
    if q.is_empty() {
        return Some(0);
    }
    let t = text.to_lowercase();
    if let Some(pos) = t.find(q) {
        let word_start = pos == 0 || !t.as_bytes()[pos - 1].is_ascii_alphanumeric();
        return Some(1000 - pos as i32 + if word_start { 200 } else { 0 } - t.len() as i32 / 4);
    }
    // Every query word must appear somewhere ("ext here").
    let words: Vec<&str> = q.split_whitespace().collect();
    if words.len() > 1 && words.iter().all(|w| t.contains(w)) {
        return Some(600 - t.len() as i32 / 4);
    }
    // Letters in order ("cfs" = Calculate Folder Sizes).
    let mut score = 0;
    let mut chars = t.char_indices().peekable();
    let mut prev: Option<usize> = None;
    for qc in q.chars().filter(|c| !c.is_whitespace()) {
        loop {
            let (i, c) = chars.next()?;
            if c == qc {
                let boundary = i == 0 || !t[..i].ends_with(|p: char| p.is_alphanumeric());
                score += if boundary { 30 } else { 5 };
                if prev.is_some_and(|p| p + c.len_utf8() >= i) {
                    score += 10;
                }
                prev = Some(i);
                break;
            }
        }
    }
    Some(score)
}

impl Palette {
    fn toggle(&mut self, app_items: Vec<Item>) {
        self.open = !self.open;
        self.query.clear();
        self.sel = 0;
        self.items = app_items;
        self.focus = true;
    }
}

fn build(app: &ExplorerApp) -> Vec<Item> {
    let mut items: Vec<Item> = commands()
        .into_iter()
        .map(|(label, keys, icon, run)| Item { label: label.into(), detail: keys.into(), icon, run })
        .collect();
    for (k, p) in &app.known {
        items.push(Item { label: format!("Go to {}", k.label()), detail: p.display().to_string(), icon: glyph::FOLDER, run: Run::Go(Location::Path(p.clone())) });
    }
    items.push(Item { label: "Go to This PC".into(), detail: String::new(), icon: glyph::PC, run: Run::Go(Location::ThisPc) });
    for d in &app.drives {
        items.push(Item { label: format!("Go to {}", d.display), detail: d.root.display().to_string(), icon: glyph::DRIVE, run: Run::Go(Location::Path(d.root.clone())) });
    }
    let tab = app.tab();
    for &i in tab.view.iter().take(5000) {
        let e = &tab.entries[i];
        if e.inner.is_some() {
            continue;
        }
        items.push(Item {
            label: e.name.clone(),
            detail: if e.is_dir { "Folder".into() } else { e.type_name.to_string() },
            icon: if e.is_dir { glyph::FOLDER } else { glyph::DOCUMENT },
            run: Run::Item(e.path.clone(), e.is_dir),
        });
    }
    items
}

impl ExplorerApp {
    pub fn toggle_palette(&mut self) {
        let items = if self.palette.open { Vec::new() } else { build(self) };
        self.palette.toggle(items);
    }
}

pub fn show(app: &mut ExplorerApp, ctx: &egui::Context) {
    if !app.palette.open {
        return;
    }
    let q = app.palette.query.trim().to_lowercase();
    let mut hits: Vec<(i32, usize)> = app
        .palette
        .items
        .iter()
        .enumerate()
        .filter_map(|(i, it)| score(&it.label, &q).map(|s| (s, i)))
        .collect();
    // Stable: equal scores keep the list order (commands first).
    hits.sort_by(|a, b| b.0.cmp(&a.0));
    hits.truncate(200);

    let (mut close, mut run) = (false, None);
    ctx.input_mut(|i| {
        if take_toggle_key(i) || i.consume_key(Modifiers::NONE, Key::Escape) {
            close = true;
        }
        if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
            app.palette.sel += 1;
        }
        if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
            app.palette.sel = app.palette.sel.saturating_sub(1);
        }
        if i.consume_key(Modifiers::NONE, Key::Enter) {
            run = hits.get(app.palette.sel).map(|h| h.1);
        }
    });
    app.palette.sel = app.palette.sel.min(hits.len().saturating_sub(1));

    let screen = ctx.screen_rect();
    let width = 640.0_f32.min(screen.width() - 40.0);
    let resp = egui::Area::new(Id::new("palette")).order(Order::Foreground).fixed_pos(egui::pos2(screen.center().x - width / 2.0, screen.top() + 90.0)).show(ctx, |ui| {
        Frame::none()
            .fill(theme::BG_RAISED)
            .stroke(Stroke::new(1.0_f32, theme::BORDER))
            .rounding(8.0)
            .shadow(egui::epaint::Shadow { offset: vec2(0.0, 6.0), blur: 24.0, spread: 0.0, color: Color32::from_black_alpha(140) })
            .inner_margin(Margin::same(8.0))
            .show(ui, |ui| {
                ui.set_width(width);
                let edit = ui.add(
                    TextEdit::singleline(&mut app.palette.query)
                        .hint_text("Type a command, a place, or a file name…")
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(8.0, 6.0))
                        .font(egui::FontId::proportional(15.0)),
                );
                if app.palette.focus {
                    edit.request_focus();
                    app.palette.focus = false;
                }
                if edit.changed() {
                    app.palette.sel = 0;
                }
                ui.add_space(4.0);
                ScrollArea::vertical().max_height(420.0).auto_shrink([false, true]).show(ui, |ui| {
                    if hits.is_empty() {
                        ui.label(RichText::new("No matches").color(theme::TEXT_DIM));
                    }
                    for (row, &(_, i)) in hits.iter().enumerate() {
                        let it = &app.palette.items[i];
                        let selected = row == app.palette.sel;
                        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                        if selected || r.hovered() {
                            ui.painter().rect_filled(rect, 4.0, if selected { theme::selected() } else { theme::hover() });
                        }
                        if selected && r.rect.is_positive() {
                            r.scroll_to_me(None);
                        }
                        let p = ui.painter();
                        let cy = rect.center().y;
                        p.text(egui::pos2(rect.left() + 10.0, cy), egui::Align2::LEFT_CENTER, it.icon, glyph::font(14.0), theme::TEXT_DIM);
                        p.text(egui::pos2(rect.left() + 34.0, cy), egui::Align2::LEFT_CENTER, &it.label, egui::FontId::proportional(14.0), theme::TEXT);
                        p.text(egui::pos2(rect.right() - 10.0, cy), egui::Align2::RIGHT_CENTER, &it.detail, egui::FontId::proportional(12.5), theme::TEXT_DIM);
                        if r.clicked() {
                            run = Some(i);
                        }
                    }
                });
            });
    });
    if resp.response.clicked_elsewhere() {
        close = true;
    }
    if let Some(i) = run {
        let item = app.palette.items.swap_remove(i);
        app.toggle_palette();
        match item.run {
            Run::Cmd(f) => f(app),
            Run::Act(f) => {
                let a = f(app);
                app.actions.push(a);
            }
            Run::Go(loc) => app.actions.push(Action::Navigate(loc)),
            Run::Item(path, true) => app.actions.push(Action::Navigate(Location::Path(path))),
            Run::Item(path, false) => app.actions.push(Action::Open(path, false)),
        }
    } else if close {
        app.toggle_palette();
    }
}

#[cfg(test)]
mod tests {
    use super::score;

    #[test]
    fn fuzzy() {
        assert!(score("Calculate folder sizes", "cfs").is_some());
        assert!(score("Calculate folder sizes", "folder").unwrap() > score("Calculate folder sizes", "cfs").unwrap());
        assert!(score("Archive: extract here", "ext here").is_some());
        assert!(score("Refresh", "xyz").is_none());
        assert!(score("New tab", "new").unwrap() > score("Renew", "new").unwrap());
    }
}

/// The key left of 1, under Esc, found by its position so it works in every
/// keyboard layout (` in English, „ in Georgian, ё in Russian…). When it is
/// pressed (no Ctrl/Alt), its key event and the character it typed are
/// removed so nothing else sees them.
pub fn take_toggle_key(i: &mut egui::InputState) -> bool {
    let hit = i.events.iter().any(|e| {
        matches!(e, egui::Event::Key { physical_key: Some(Key::Backtick), pressed: true, modifiers, .. }
            if !modifiers.ctrl && !modifiers.alt && !modifiers.command)
    });
    if hit {
        i.events.retain(|e| match e {
            egui::Event::Key { physical_key: Some(Key::Backtick), .. } => false,
            egui::Event::Text(_) => false,
            _ => true,
        });
    }
    hit
}
