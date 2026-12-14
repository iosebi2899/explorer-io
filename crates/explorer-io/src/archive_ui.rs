//! WinRAR-style archive features: browse archives as folders, extract
//! (here / to folder / smart), add and create (ZIP, 7z, TAR...), passwords,
//! split volumes, test, convert, delete from archive, archive info, and
//! background jobs with progress and cancel.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::SystemTime;

use eio_archive as arc;
use eio_archive::{ArchiveInfo, ArcError, CreateOptions, ExtractOptions, Format, Overwrite, Progress};
use eio_core::{Entry, Location};
use egui::{Align2, Button, Color32, ProgressBar, RichText, Vec2};
use eio_shell::menu::MenuItem;

use crate::app::ExplorerApp;
use crate::theme;

// ---------------------------------------------------------------------------
// Passwords and cached listings
// ---------------------------------------------------------------------------

fn passwords() -> &'static Mutex<HashMap<PathBuf, String>> {
    static P: OnceLock<Mutex<HashMap<PathBuf, String>>> = OnceLock::new();
    P.get_or_init(Default::default)
}

/// Password entered for this archive during this session.
pub fn password_for(file: &Path) -> Option<String> {
    passwords().lock().unwrap().get(file).cloned()
}

pub fn set_password(file: &Path, pw: String) {
    passwords().lock().unwrap().insert(file.to_path_buf(), pw);
}

type Cache = Mutex<HashMap<PathBuf, (Option<SystemTime>, Arc<ArchiveInfo>)>>;

fn cache() -> &'static Cache {
    static C: OnceLock<Cache> = OnceLock::new();
    C.get_or_init(Default::default)
}

/// Archive index, cached until the file changes.
pub fn info(file: &Path) -> Result<Arc<ArchiveInfo>, ArcError> {
    let mtime = std::fs::metadata(file).and_then(|m| m.modified()).ok();
    if let Some((t, info)) = cache().lock().unwrap().get(file) {
        if *t == mtime {
            return Ok(info.clone());
        }
    }
    let pw = password_for(file);
    let info = Arc::new(arc::list(file, pw.as_deref())?);
    cache().lock().unwrap().insert(file.to_path_buf(), (mtime, info.clone()));
    Ok(info)
}

pub fn invalidate(file: &Path) {
    cache().lock().unwrap().remove(file);
}

/// The items directly inside `inner` of an archive, as folder entries.
pub fn list_dir(file: &Path, inner: &str) -> Result<Vec<Entry>, ArcError> {
    let info = info(file)?;
    Ok(info
        .children(inner)
        .filter(|e| !e.path.is_empty())
        .map(|e| Entry::archived(file, &e.path, e.is_dir, e.size, e.packed, e.modified, e.encrypted))
        .collect())
}

pub fn is_password_error(e: &ArcError) -> bool {
    matches!(e, ArcError::PasswordRequired | ArcError::WrongPassword)
}

/// Archive name without its extension(s): "a.tar.gz" -> "a".
pub fn stem(file: &Path) -> String {
    arc::archive_stem(file)
}

/// Error text a tab gets when an archive listing needs a password.
pub const PASSWORD_MARK: &str = "\u{1}password";

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

pub enum ArcAction {
    Browse(PathBuf),
    ExtractDialog { archives: Vec<PathBuf>, only: Option<Vec<String>>, strip: Option<String> },
    ExtractHere(Vec<PathBuf>),
    ExtractSmart(Vec<PathBuf>),
    Test(Vec<PathBuf>),
    Info(PathBuf),
    Convert(PathBuf),
    AddDialog(Vec<PathBuf>),
    AddQuick(Vec<PathBuf>, Format),
    /// Add files into the archive folder shown in the active tab.
    AddInto { archive: PathBuf, inner: String, sources: Vec<PathBuf> },
    /// Inside an archive: ask, then delete the selected entries.
    DeleteSelected,
    /// Inside an archive: extract selection to temp and put it on the clipboard.
    CopySelected,
    /// Inside an archive: extract selection to temp and drag it out.
    DragSelected,
    /// Inside an archive: open an entry (folder: browse; file: extract to temp and open).
    OpenEntry { inner: String, is_dir: bool },
}

/// A background archive operation.
pub struct Job {
    pub title: String,
    pub progress: Progress,
    rx: Receiver<JobResult>,
}

#[derive(Default)]
pub struct JobResult {
    pub message: String,
    pub error: bool,
    /// Folders to reload.
    pub reload: Vec<PathBuf>,
    /// Archives whose cached listing is now stale.
    pub changed_archive: Option<PathBuf>,
    /// Ask for a password and retry with this action.
    pub needs_password: Option<(PathBuf, PwThen)>,
}

#[derive(Clone)]
pub enum PwThen {
    Browse,
    ExtractHere,
    ExtractSmart,
    Test,
}

pub struct AddDialog {
    sources: Vec<PathBuf>,
    dir: PathBuf,
    name: String,
    format: Format,
    level: u32,
    password: String,
    password2: String,
    show_password: bool,
    encrypt_names: bool,
    split: bool,
    split_mb: String,
    comment: String,
    solid: bool,
    delete_sources: bool,
    /// Convert this archive instead of adding files.
    convert_from: Option<PathBuf>,
}

pub struct ExtractDialog {
    archives: Vec<PathBuf>,
    dest: String,
    overwrite: Overwrite,
    password: String,
    only: Option<Vec<String>>,
    strip: Option<String>,
    subfolder: bool,
}

pub struct PasswordDialog {
    file: PathBuf,
    text: String,
    then: PwThen,
    wrong: bool,
    focus: bool,
}

#[derive(Default)]
pub struct ArcState {
    pub jobs: Vec<Job>,
    add: Option<AddDialog>,
    extract: Option<ExtractDialog>,
    password: Option<PasswordDialog>,
    info: Option<(PathBuf, Arc<ArchiveInfo>)>,
    confirm_delete: Option<(PathBuf, Vec<String>)>,
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn describe(e: &ArcError) -> String {
    match e {
        ArcError::PasswordRequired => "This archive needs a password".into(),
        ArcError::WrongPassword => "Wrong password".into(),
        ArcError::Cancelled => "Cancelled".into(),
        other => other.to_string(),
    }
}

impl ExplorerApp {
    fn spawn_job(&mut self, title: String, f: impl FnOnce(&Progress) -> JobResult + Send + 'static) {
        let progress = Progress::new();
        let (tx, rx) = channel();
        let p = progress.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            eio_shell::ensure_com();
            let r = f(&p);
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.arc.jobs.push(Job { title, progress, rx });
    }

    /// Selected entries of an archive tab: (archive, entry paths).
    fn archive_selection(&self) -> Option<(PathBuf, String, Vec<String>)> {
        let (file, inner) = self.tab().loc.archive()?;
        let entries = self.tab().selection().iter().filter_map(|e| e.inner.clone()).collect();
        Some((file.to_path_buf(), inner.to_string(), entries))
    }

    pub fn archive_action(&mut self, action: ArcAction) {
        match action {
            ArcAction::Browse(file) => self.navigate(Location::Archive { file, inner: String::new() }, None),
            ArcAction::ExtractDialog { archives, only, strip } => {
                let first = &archives[0];
                let parent = first.parent().map(Path::to_path_buf).unwrap_or_default();
                let dest = if archives.len() == 1 { parent.join(stem(first)) } else { parent };
                let password = password_for(first).unwrap_or_default();
                self.arc.extract = Some(ExtractDialog {
                    archives,
                    dest: dest.display().to_string(),
                    overwrite: Overwrite::RenameNew,
                    password,
                    only,
                    strip,
                    subfolder: false,
                });
            }
            ArcAction::ExtractHere(list) => {
                for file in list {
                    self.quick_extract(file, PwThen::ExtractHere);
                }
            }
            ArcAction::ExtractSmart(list) => {
                for file in list {
                    self.quick_extract(file, PwThen::ExtractSmart);
                }
            }
            ArcAction::Test(list) => {
                for file in list {
                    self.quick_extract(file, PwThen::Test);
                }
            }
            ArcAction::Info(file) => match info(&file) {
                Ok(i) => self.arc.info = Some((file, i)),
                Err(e) if is_password_error(&e) => self.ask_password(file, PwThen::Browse, false),
                Err(e) => self.toast(describe(&e), true),
            },
            ArcAction::Convert(file) => {
                let mut d = AddDialog::new(vec![file.clone()]);
                d.name = stem(&file);
                d.format = if arc::detect(&file) == Some(Format::Zip) { Format::SevenZ } else { Format::Zip };
                d.convert_from = Some(file);
                self.arc.add = Some(d);
            }
            ArcAction::AddDialog(sources) => {
                if !sources.is_empty() {
                    self.arc.add = Some(AddDialog::new(sources));
                }
            }
            ArcAction::AddQuick(sources, format) => {
                if sources.is_empty() {
                    return;
                }
                let d = AddDialog { format, ..AddDialog::new(sources) };
                self.start_create(d);
            }
            ArcAction::AddInto { archive, inner, sources } => {
                let pw = password_for(&archive);
                let title = format!("Adding to {}", file_name(&archive));
                let dir = archive.parent().map(Path::to_path_buf);
                self.spawn_job(title, move |p| {
                    let r = arc::add(&archive, &sources, &inner, pw.as_deref(), 6, p);
                    JobResult {
                        message: match &r {
                            Ok(()) => format!("Added {} item(s) to {}", sources.len(), file_name(&archive)),
                            Err(e) => describe(e),
                        },
                        error: r.is_err(),
                        reload: dir.into_iter().collect(),
                        changed_archive: Some(archive),
                        ..Default::default()
                    }
                });
            }
            ArcAction::DeleteSelected => {
                if let Some((file, _, entries)) = self.archive_selection() {
                    if !entries.is_empty() {
                        self.arc.confirm_delete = Some((file, entries));
                    }
                }
            }
            ArcAction::CopySelected => {
                if let Some(paths) = self.extract_selection_to_temp() {
                    match eio_shell::clipboard::set_files(&paths, false) {
                        Ok(()) => self.toast(format!("Copied {} item(s) from the archive", paths.len()), false),
                        Err(e) => self.toast(e.to_string(), true),
                    }
                }
            }
            ArcAction::DragSelected => {
                if let Some(paths) = self.extract_selection_to_temp() {
                    if self.hwnd != 0 {
                        let _ = eio_shell::dnd::drag_files(&paths, self.hwnd);
                        self.release_pointer = true;
                    }
                }
            }
            ArcAction::OpenEntry { inner, is_dir } => {
                let Some((file, _)) = self.tab().loc.archive() else { return };
                let file = file.to_path_buf();
                if is_dir {
                    self.navigate(Location::Archive { file, inner }, None);
                    return;
                }
                let pw = password_for(&file);
                let title = format!("Opening {}", inner.rsplit('/').next().unwrap_or(&inner));
                self.spawn_job(title, move |_| match arc::extract_to_temp(&file, &inner, pw.as_deref()) {
                    Ok(path) => {
                        let _ = eio_shell::open(&path);
                        JobResult::default()
                    }
                    Err(e) => JobResult { message: describe(&e), error: true, ..Default::default() },
                });
            }
        }
    }

    /// Extract the selected archive entries to a temp folder (blocking;
    /// used for copy and drag-out). Returns the extracted top-level paths.
    fn extract_selection_to_temp(&mut self) -> Option<Vec<PathBuf>> {
        let (file, inner, entries) = self.archive_selection()?;
        if entries.is_empty() {
            return None;
        }
        let stamp = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dest = std::env::temp_dir().join("explorer-io").join(format!("x{stamp}"));
        let pw = password_for(&file);
        let strip = (!inner.is_empty()).then(|| inner.clone());
        let opts = ExtractOptions { password: pw.as_deref(), overwrite: Overwrite::Always, only: Some(&entries), strip_prefix: strip.as_deref() };
        match arc::extract(&file, &dest, &opts, &Progress::new()) {
            Ok(_) => Some(
                entries
                    .iter()
                    .map(|e| {
                        let rel = strip.as_deref().and_then(|s| e.strip_prefix(s)).map(|r| r.trim_start_matches('/')).unwrap_or(e);
                        dest.join(rel.replace('/', "\\"))
                    })
                    .filter(|p| p.exists())
                    .collect(),
            ),
            Err(e) => {
                self.toast(describe(&e), true);
                None
            }
        }
    }

    fn ask_password(&mut self, file: PathBuf, then: PwThen, wrong: bool) {
        self.arc.password = Some(PasswordDialog { file, text: String::new(), then, wrong, focus: true });
    }

    /// Extract here / smart extract / test, asking for a password if needed.
    fn quick_extract(&mut self, file: PathBuf, kind: PwThen) {
        let pw = password_for(&file);
        let name = file_name(&file);
        let parent = file.parent().map(Path::to_path_buf).unwrap_or_default();
        let title = match kind {
            PwThen::Test => format!("Testing {name}"),
            _ => format!("Extracting {name}"),
        };
        self.spawn_job(title, move |p| {
            let retry = |e: &ArcError| is_password_error(e).then(|| (file.clone(), kind.clone()));
            match kind {
                PwThen::Test => match arc::test(&file, pw.as_deref(), p) {
                    Ok(r) if r.errors.is_empty() => JobResult { message: format!("No errors found in {name} ({} entries)", r.entries), ..Default::default() },
                    Ok(r) => JobResult {
                        message: format!("{name}: {} error(s)\n{}", r.errors.len(), r.errors.iter().take(5).cloned().collect::<Vec<_>>().join("\n")),
                        error: true,
                        ..Default::default()
                    },
                    Err(e) => JobResult { message: describe(&e), error: true, needs_password: retry(&e), ..Default::default() },
                },
                _ => {
                    let dest = if matches!(kind, PwThen::ExtractSmart) {
                        match arc::list(&file, pw.as_deref()) {
                            Ok(info) => arc::smart_destination(&file, &info, &parent),
                            Err(e) => return JobResult { message: describe(&e), error: true, needs_password: retry(&e), ..Default::default() },
                        }
                    } else {
                        parent.clone()
                    };
                    let opts = ExtractOptions { password: pw.as_deref(), overwrite: Overwrite::RenameNew, only: None, strip_prefix: None };
                    match arc::extract(&file, &dest, &opts, p) {
                        Ok(r) => JobResult {
                            message: if r.errors.is_empty() {
                                format!("Extracted {} file(s) from {name}", r.files)
                            } else {
                                format!("Extracted {} file(s) from {name}, {} error(s)", r.files, r.errors.len())
                            },
                            error: !r.errors.is_empty(),
                            reload: vec![parent.clone(), dest],
                            ..Default::default()
                        },
                        Err(e) => JobResult { message: describe(&e), error: !matches!(e, ArcError::Cancelled), needs_password: retry(&e), reload: vec![parent.clone()], ..Default::default() },
                    }
                }
            }
        });
    }

    fn start_create(&mut self, d: AddDialog) {
        let ext = d.format.extension();
        let mut dest = d.dir.join(format!("{}.{ext}", d.name));
        if d.convert_from.is_none() && dest.exists() && d.format != Format::Zip {
            dest = d.dir.join(crate::actions::unique_name(&d.dir, &d.name, &format!(".{ext}")));
        }
        let opts = CreateOptions {
            format: d.format,
            level: d.level,
            password: (!d.password.is_empty()).then(|| d.password.clone()),
            encrypt_names: d.encrypt_names,
            volume_size: if d.split { d.split_mb.trim().parse::<f64>().ok().map(|mb| (mb * 1024.0 * 1024.0) as u64).filter(|b| *b > 0) } else { None },
            comment: (!d.comment.trim().is_empty()).then(|| d.comment.clone()),
            solid: d.solid,
            delete_sources: d.delete_sources,
        };
        let name = file_name(&dest);
        let dir = d.dir.clone();
        let sources = d.sources.clone();
        match d.convert_from {
            Some(src) => {
                let pw_in = password_for(&src);
                self.spawn_job(format!("Converting to {name}"), move |p| {
                    let r = arc::convert(&src, &dest, pw_in.as_deref(), &opts, p);
                    JobResult {
                        message: match &r {
                            Ok(()) => format!("Created {name}"),
                            Err(e) => describe(e),
                        },
                        error: r.is_err(),
                        reload: vec![dir],
                        ..Default::default()
                    }
                });
            }
            None => {
                // Adding to an existing ZIP appends, like WinRAR's "Add to".
                let append = dest.exists() && d.format == Format::Zip;
                self.spawn_job(format!("Creating {name}"), move |p| {
                    let r = if append {
                        arc::add(&dest, &sources, "", opts.password.as_deref(), opts.level, p)
                    } else {
                        arc::create(&dest, &sources, &opts, p)
                    };
                    JobResult {
                        message: match &r {
                            Ok(()) => format!("Created {name}"),
                            Err(e) => describe(e),
                        },
                        error: r.is_err(),
                        reload: vec![dir],
                        changed_archive: Some(dest),
                        ..Default::default()
                    }
                });
            }
        }
    }

    /// Collect finished jobs. Called every frame.
    pub fn poll_jobs(&mut self) {
        let mut finished = Vec::new();
        self.arc.jobs.retain(|j| match j.rx.try_recv() {
            Ok(r) => {
                finished.push(r);
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(_) => false,
        });
        for r in finished {
            if let Some(a) = &r.changed_archive {
                invalidate(a);
                let ctx = self.ctx.clone();
                for t in &mut self.tabs {
                    if t.loc.archive().is_some_and(|(f, _)| f == a) {
                        t.refresh(&ctx);
                    }
                }
            }
            for dir in &r.reload {
                self.reload_dir(dir, None);
            }
            if let Some((file, then)) = r.needs_password {
                let wrong = password_for(&file).is_some();
                self.ask_password(file, then, wrong);
            } else if !r.message.is_empty() {
                self.toast(r.message, r.error);
            }
        }
        if self.arc.password.is_none() && self.tab().error.as_deref() == Some(PASSWORD_MARK) {
            if let Some((file, _)) = self.tab().loc.archive() {
                let file = file.to_path_buf();
                let wrong = password_for(&file).is_some();
                self.tab_mut().error = Some("This archive is encrypted. Enter its password to see its contents.".into());
                self.ask_password(file, PwThen::Browse, wrong);
            }
        }
        if !self.arc.jobs.is_empty() {
            self.ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }

    // ----- windows -------------------------------------------------------

    pub fn archive_windows(&mut self, ctx: &egui::Context) {
        self.jobs_window(ctx);
        self.add_window(ctx);
        self.extract_window(ctx);
        self.password_window(ctx);
        self.info_window(ctx);
        self.delete_window(ctx);
    }

    fn jobs_window(&mut self, ctx: &egui::Context) {
        if self.arc.jobs.is_empty() {
            return;
        }
        egui::Window::new("Operations")
            .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -40.0))
            .collapsible(true)
            .resizable(false)
            .default_width(360.0)
            .show(ctx, |ui| {
                for j in &self.arc.jobs {
                    ui.label(RichText::new(&j.title).strong());
                    let f = j.progress.fraction();
                    let text = if j.progress.total_bytes() > 0 {
                        format!("{} of {}", eio_core::format_size(j.progress.done_bytes()), eio_core::format_size(j.progress.total_bytes()))
                    } else {
                        "Working…".into()
                    };
                    ui.add(ProgressBar::new(f).text(text).desired_width(340.0));
                    let cur = j.progress.current();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(cur).size(12.0).color(theme::TEXT_DIM));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Cancel").clicked() {
                                j.progress.cancel();
                            }
                        });
                    });
                    ui.separator();
                }
            });
    }

    fn add_window(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.arc.add else { return };
        let mut open = true;
        let mut cancel = false;
        let mut start = false;
        let title = if d.convert_from.is_some() { "Convert archive" } else { "Add to archive" };
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .default_width(480.0)
            .show(ctx, |ui| {
                egui::Grid::new("add_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Archive name");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(260.0));
                        ui.label(format!(".{}", d.format.extension()));
                    });
                    ui.end_row();
                    ui.label("Folder");
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(d.dir.display().to_string()).color(theme::TEXT_DIM));
                    });
                    ui.end_row();
                    ui.label("Format");
                    egui::ComboBox::from_id_salt("fmt").selected_text(d.format.label()).show_ui(ui, |ui| {
                        for f in Format::CREATABLE {
                            ui.selectable_value(&mut d.format, *f, f.label());
                        }
                    });
                    ui.end_row();
                    ui.label("Compression");
                    let names = ["Store", "Fastest", "Fast", "Fast", "Normal", "Normal", "Normal", "Good", "Maximum", "Ultra"];
                    ui.add(egui::Slider::new(&mut d.level, 0..=9).custom_formatter(move |v, _| format!("{} ({})", names[v as usize], v as u32)));
                    ui.end_row();
                    if d.format.supports_password() {
                        ui.label("Password");
                        ui.horizontal(|ui| {
                            ui.add(egui::TextEdit::singleline(&mut d.password).password(!d.show_password).desired_width(200.0).hint_text("none"));
                            ui.checkbox(&mut d.show_password, "Show");
                        });
                        ui.end_row();
                        if !d.show_password && !d.password.is_empty() {
                            ui.label("Repeat");
                            ui.add(egui::TextEdit::singleline(&mut d.password2).password(true).desired_width(200.0));
                            ui.end_row();
                        }
                        if d.format == Format::SevenZ {
                            ui.label("");
                            ui.add_enabled(!d.password.is_empty(), egui::Checkbox::new(&mut d.encrypt_names, "Encrypt file names"));
                            ui.end_row();
                        }
                    }
                    ui.label("Split to volumes");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut d.split, "");
                        ui.add_enabled(d.split, egui::TextEdit::singleline(&mut d.split_mb).desired_width(80.0));
                        ui.label("MB");
                    });
                    ui.end_row();
                    if d.format == Format::SevenZ {
                        ui.label("");
                        ui.checkbox(&mut d.solid, "Solid archive");
                        ui.end_row();
                    }
                    if d.format == Format::Zip {
                        ui.label("Comment");
                        ui.add(egui::TextEdit::multiline(&mut d.comment).desired_rows(2).desired_width(260.0));
                        ui.end_row();
                    }
                    if d.convert_from.is_none() {
                        ui.label("");
                        ui.checkbox(&mut d.delete_sources, "Delete files after archiving");
                        ui.end_row();
                    }
                });
                ui.add_space(4.0);
                let pw_mismatch = !d.show_password && !d.password.is_empty() && d.password != d.password2;
                let single_stream = matches!(d.format, Format::Gz | Format::Bz2 | Format::Xz | Format::Zst);
                let bad_single = single_stream && (d.sources.len() != 1 || d.sources[0].is_dir());
                if pw_mismatch {
                    ui.colored_label(Color32::LIGHT_RED, "Passwords don't match");
                }
                if bad_single {
                    ui.colored_label(Color32::LIGHT_RED, format!("{} compresses a single file; use a TAR variant for folders", d.format.label()));
                }
                ui.label(RichText::new(format!("{} item(s)", d.sources.len())).size(12.0).color(theme::TEXT_DIM));
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.add_enabled(!pw_mismatch && !bad_single && !d.name.trim().is_empty(), Button::new("Create")).clicked() {
                        start = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if start {
            if let Some(d) = self.arc.add.take() {
                self.start_create(d);
            }
        } else if !open || cancel {
            self.arc.add = None;
        }
    }

    fn extract_window(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.arc.extract else { return };
        let mut open = true;
        let mut cancel = false;
        let mut start = false;
        let mut browse = false;
        egui::Window::new("Extract")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .default_width(500.0)
            .show(ctx, |ui| {
                ui.label(match d.archives.len() {
                    1 => format!("From {}", file_name(&d.archives[0])),
                    n => format!("From {n} archives"),
                });
                if let Some(only) = &d.only {
                    ui.label(RichText::new(format!("{} selected item(s)", only.len())).color(theme::TEXT_DIM));
                }
                ui.add_space(6.0);
                egui::Grid::new("extract_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Destination");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut d.dest).desired_width(320.0));
                        if ui.button("Browse…").clicked() {
                            browse = true;
                        }
                    });
                    ui.end_row();
                    if d.archives.len() > 1 {
                        ui.label("");
                        ui.checkbox(&mut d.subfolder, "Each archive into its own folder");
                        ui.end_row();
                    }
                    ui.label("If a file exists");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut d.overwrite, Overwrite::RenameNew, "Keep both");
                        ui.radio_value(&mut d.overwrite, Overwrite::Always, "Overwrite");
                        ui.radio_value(&mut d.overwrite, Overwrite::Skip, "Skip");
                    });
                    ui.end_row();
                    ui.label("Password");
                    ui.add(egui::TextEdit::singleline(&mut d.password).password(true).desired_width(200.0).hint_text("if needed"));
                    ui.end_row();
                });
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.add_enabled(!d.dest.trim().is_empty(), Button::new("Extract")).clicked() {
                        start = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if browse {
            let hwnd = self.hwnd;
            if let Some(d) = &mut self.arc.extract {
                if let Some(p) = eio_shell::pick_folder(hwnd, "Extract to", Some(Path::new(&d.dest))) {
                    d.dest = p.display().to_string();
                }
            }
        }
        if start {
            let Some(d) = self.arc.extract.take() else { return };
            let dest_root = PathBuf::from(d.dest.trim());
            for file in d.archives {
                if !d.password.is_empty() {
                    set_password(&file, d.password.clone());
                }
                let pw = password_for(&file);
                let dest = if d.subfolder { dest_root.join(stem(&file)) } else { dest_root.clone() };
                let (only, strip, overwrite) = (d.only.clone(), d.strip.clone(), d.overwrite);
                let name = file_name(&file);
                let parent = dest.parent().map(Path::to_path_buf);
                self.spawn_job(format!("Extracting {name}"), move |p| {
                    let opts = ExtractOptions { password: pw.as_deref(), overwrite, only: only.as_deref(), strip_prefix: strip.as_deref() };
                    match arc::extract(&file, &dest, &opts, p) {
                        Ok(r) => JobResult {
                            message: format!("Extracted {} file(s) to {}", r.files, dest.display()),
                            error: !r.errors.is_empty(),
                            reload: [Some(dest.clone()), parent].into_iter().flatten().collect(),
                            ..Default::default()
                        },
                        Err(e) => JobResult { message: describe(&e), error: !matches!(e, ArcError::Cancelled), ..Default::default() },
                    }
                });
            }
        } else if !open || cancel {
            self.arc.extract = None;
        }
    }

    fn password_window(&mut self, ctx: &egui::Context) {
        let Some(d) = &mut self.arc.password else { return };
        let mut open = true;
        let mut cancel = false;
        let mut ok = false;
        egui::Window::new("Enter password")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(format!("{} is encrypted.", file_name(&d.file)));
                if d.wrong {
                    ui.colored_label(Color32::LIGHT_RED, "The password was wrong. Try again.");
                }
                let r = ui.add(egui::TextEdit::singleline(&mut d.text).password(true).desired_width(280.0));
                if d.focus {
                    d.focus = false;
                    r.request_focus();
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    ok = true;
                }
                ui.horizontal(|ui| {
                    if ui.button("OK").clicked() {
                        ok = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if ok {
            let Some(d) = self.arc.password.take() else { return };
            set_password(&d.file, d.text);
            invalidate(&d.file);
            match d.then {
                PwThen::Browse => {
                    let ctx = self.ctx.clone();
                    let mut navigated = false;
                    for t in &mut self.tabs {
                        if t.loc.archive().is_some_and(|(f, _)| f == d.file) {
                            t.refresh(&ctx);
                            navigated = true;
                        }
                    }
                    if !navigated {
                        self.archive_action(ArcAction::Browse(d.file));
                    }
                }
                kind => self.quick_extract(d.file, kind),
            }
        } else if !open || cancel {
            self.arc.password = None;
        }
    }

    fn info_window(&mut self, ctx: &egui::Context) {
        let Some((file, info)) = &self.arc.info else { return };
        let mut open = true;
        egui::Window::new(format!("{} — information", file_name(file)))
            .open(&mut open)
            .collapsible(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .default_width(420.0)
            .show(ctx, |ui| {
                let files = info.entries.iter().filter(|e| !e.is_dir).count();
                let dirs = info.entries.len() - files;
                let size: u64 = info.entries.iter().map(|e| e.size).sum();
                let packed: u64 = info.entries.iter().map(|e| e.packed).sum();
                let on_disk = std::fs::metadata(file).map(|m| m.len()).unwrap_or(0);
                egui::Grid::new("info_grid").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    let mut row = |k: &str, v: String| {
                        ui.label(RichText::new(k).color(theme::TEXT_DIM));
                        ui.label(v);
                        ui.end_row();
                    };
                    row("Format", info.format.label().to_string());
                    row("Files", format!("{files}"));
                    row("Folders", format!("{dirs}"));
                    row("Total size", eio_core::format_size(size));
                    row("Packed size", eio_core::format_size(if packed > 0 { packed } else { on_disk }));
                    if size > 0 {
                        let p = if packed > 0 { packed } else { on_disk };
                        row("Ratio", format!("{:.0}%", p as f64 * 100.0 / size as f64));
                    }
                    row("Encrypted", if info.encrypted { "Yes" } else { "No" }.into());
                    row("Solid", if info.solid { "Yes" } else { "No" }.into());
                    row("Multi-volume", if info.multi_volume { "Yes" } else { "No" }.into());
                });
                if let Some(c) = &info.comment {
                    ui.separator();
                    ui.label(RichText::new("Comment").color(theme::TEXT_DIM));
                    ui.label(c);
                }
            });
        if !open {
            self.arc.info = None;
        }
    }

    fn delete_window(&mut self, ctx: &egui::Context) {
        let Some((file, entries)) = &self.arc.confirm_delete else { return };
        let mut open = true;
        let mut cancel = false;
        let mut go = false;
        egui::Window::new("Delete from archive")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                ui.label(format!("Permanently delete {} item(s) from {}?", entries.len(), file_name(file)));
                ui.label(RichText::new("This can't be undone.").color(theme::TEXT_DIM));
                ui.horizontal(|ui| {
                    if ui.button("Delete").clicked() {
                        go = true;
                    }
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                });
            });
        if go {
            let Some((file, entries)) = self.arc.confirm_delete.take() else { return };
            let pw = password_for(&file);
            self.spawn_job(format!("Deleting from {}", file_name(&file)), move |p| {
                let r = arc::delete(&file, &entries, pw.as_deref(), p);
                JobResult {
                    message: match &r {
                        Ok(()) => format!("Deleted {} item(s)", entries.len()),
                        Err(e) => describe(e),
                    },
                    error: r.is_err(),
                    changed_archive: Some(file),
                    ..Default::default()
                }
            });
        } else if !open || cancel {
            self.arc.confirm_delete = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Menus
// ---------------------------------------------------------------------------

const A: u32 = eio_shell::menu::EXTRA_FIRST + 0x300;
const A_OPEN: u32 = A;
const A_EXTRACT: u32 = A + 1;
const A_HERE: u32 = A + 2;
const A_SMART: u32 = A + 3;
const A_TEST: u32 = A + 4;
const A_INFO: u32 = A + 5;
const A_CONVERT: u32 = A + 6;
const A_ADD: u32 = A + 7;
const A_ZIP: u32 = A + 8;
const A_7Z: u32 = A + 9;
// Inside an archive.
const I_OPEN: u32 = A + 20;
const I_EXTRACT: u32 = A + 21;
const I_EXTRACT_ALL: u32 = A + 22;
const I_COPY: u32 = A + 23;
const I_DELETE: u32 = A + 24;
const I_ADD: u32 = A + 25;
const I_PASTE: u32 = A + 26;
const I_COPY_NAME: u32 = A + 27;
const I_UP: u32 = A + 28;

/// Archive entries for the right-click menu of real files and folders.
pub fn menu_items(paths: &[PathBuf]) -> Vec<MenuItem> {
    let mut items = Vec::new();
    if paths.is_empty() {
        return items;
    }
    let archives = paths.iter().all(|p| p.is_file() && arc::is_archive(p));
    let one = paths.len() == 1;
    let base = if one {
        let p = &paths[0];
        if p.is_dir() { file_name(p) } else { p.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default() }
    } else {
        paths[0].parent().and_then(|d| d.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Archive".into())
    };
    let mut sub = Vec::new();
    if archives {
        if one {
            sub.push(MenuItem::item(A_OPEN, "Open archive"));
        }
        sub.push(MenuItem::item(A_EXTRACT, "Extract files…"));
        sub.push(MenuItem::item(A_HERE, "Extract here"));
        sub.push(MenuItem::item(
            A_SMART,
            if one { format!("Extract to \"{}\\\"", stem(&paths[0])) } else { "Extract each to separate folder".into() },
        ));
        sub.push(MenuItem::item(A_TEST, "Test archive"));
        if one {
            sub.push(MenuItem::item(A_INFO, "Archive information"));
            sub.push(MenuItem::item(A_CONVERT, "Convert archive…"));
        }
        sub.push(MenuItem::Separator);
    }
    sub.push(MenuItem::item(A_ADD, "Add to archive…"));
    sub.push(MenuItem::item(A_ZIP, format!("Add to \"{base}.zip\"")));
    sub.push(MenuItem::item(A_7Z, format!("Add to \"{base}.7z\"")));
    if archives && one {
        // The common one stays on the top level, like WinRAR's.
        items.push(MenuItem::item(A_SMART, format!("Extract to \"{}\\\"", stem(&paths[0]))));
    }
    items.push(MenuItem::Sub { label: "Archive".into(), items: sub });
    items
}

impl ExplorerApp {
    /// Handle a pick from [`menu_items`]. Returns false if `id` isn't ours.
    pub fn archive_menu_pick(&mut self, id: u32, paths: &[PathBuf]) -> bool {
        let list = paths.to_vec();
        let action = match id {
            A_OPEN => ArcAction::Browse(list[0].clone()),
            A_EXTRACT => ArcAction::ExtractDialog { archives: list, only: None, strip: None },
            A_HERE => ArcAction::ExtractHere(list),
            A_SMART => ArcAction::ExtractSmart(list),
            A_TEST => ArcAction::Test(list),
            A_INFO => ArcAction::Info(list[0].clone()),
            A_CONVERT => ArcAction::Convert(list[0].clone()),
            A_ADD => ArcAction::AddDialog(list),
            A_ZIP => ArcAction::AddQuick(list, Format::Zip),
            A_7Z => ArcAction::AddQuick(list, Format::SevenZ),
            _ => return false,
        };
        self.archive_action(action);
        true
    }

    /// Right-click inside an archive view (entries are not shell items, so
    /// this is the app's own menu).
    pub fn archive_tab_menu(&mut self, background: bool) {
        let Some((file, inner)) = self.tab().loc.archive().map(|(f, i)| (f.to_path_buf(), i.to_string())) else { return };
        let sel: Vec<(String, bool)> = if background {
            Vec::new()
        } else {
            self.tab().selection().iter().filter_map(|e| e.inner.clone().map(|i| (i, e.is_dir))).collect()
        };
        let modifiable = arc::detect(&file).is_some_and(|f| f.can_modify());
        let mut items = Vec::new();
        if sel.is_empty() {
            items.push(MenuItem::item(I_EXTRACT_ALL, "Extract all…"));
            if modifiable {
                items.push(MenuItem::item(I_ADD, "Add files…"));
                if eio_shell::clipboard::has_files() {
                    items.push(MenuItem::item(I_PASTE, "Paste into archive\tCtrl+V"));
                }
            }
            items.push(MenuItem::Separator);
            items.push(MenuItem::item(A_TEST, "Test archive"));
            items.push(MenuItem::item(A_INFO, "Archive information"));
            items.push(MenuItem::item(A_CONVERT, "Convert archive…"));
            if !inner.is_empty() {
                items.push(MenuItem::Separator);
                items.push(MenuItem::item(I_UP, "Up one level"));
            }
        } else {
            items.push(MenuItem::Item { id: I_OPEN, label: "Open".into(), default: true });
            items.push(MenuItem::item(I_EXTRACT, "Extract to…"));
            items.push(MenuItem::item(I_COPY, "Copy\tCtrl+C"));
            if modifiable {
                items.push(MenuItem::item(I_DELETE, "Delete from archive\tDel"));
            }
            items.push(MenuItem::Separator);
            items.push(MenuItem::item(I_COPY_NAME, "Copy name"));
        }
        let Some(id) = eio_shell::menu::popup(self.hwnd, &items) else { return };
        match id {
            I_OPEN => {
                if let Some((inner, is_dir)) = sel.first().cloned() {
                    self.archive_action(ArcAction::OpenEntry { inner, is_dir });
                }
            }
            I_EXTRACT => {
                let only = sel.into_iter().map(|(i, _)| i).collect();
                let strip = (!inner.is_empty()).then_some(inner);
                self.archive_action(ArcAction::ExtractDialog { archives: vec![file], only: Some(only), strip });
            }
            I_EXTRACT_ALL => self.archive_action(ArcAction::ExtractDialog { archives: vec![file], only: None, strip: None }),
            I_COPY => self.archive_action(ArcAction::CopySelected),
            I_DELETE => self.archive_action(ArcAction::DeleteSelected),
            I_ADD => {
                if let Some(sources) = eio_shell::pick_files(self.hwnd, "Add to archive") {
                    self.archive_action(ArcAction::AddInto { archive: file, inner, sources });
                }
            }
            I_PASTE => {
                if let Some((sources, _)) = eio_shell::clipboard::get_files() {
                    self.archive_action(ArcAction::AddInto { archive: file, inner, sources });
                }
            }
            I_COPY_NAME => {
                let names: Vec<&str> = sel.iter().map(|(i, _)| i.rsplit('/').next().unwrap_or(i)).collect();
                let text = names.join("\r\n");
                self.ctx.output_mut(|o| o.copied_text = text);
            }
            I_UP => self.actions.push(crate::app::Action::Up),
            A_TEST => self.archive_action(ArcAction::Test(vec![file])),
            A_INFO => self.archive_action(ArcAction::Info(file)),
            A_CONVERT => self.archive_action(ArcAction::Convert(file)),
            _ => {}
        }
    }
}

impl AddDialog {
    fn new(sources: Vec<PathBuf>) -> Self {
        let dir = sources[0].parent().map(Path::to_path_buf).unwrap_or_default();
        let name = if sources.len() == 1 {
            let s = &sources[0];
            if s.is_dir() {
                file_name(s)
            } else {
                s.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            }
        } else {
            dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Archive".into())
        };
        Self {
            sources,
            dir,
            name,
            format: Format::Zip,
            level: 5,
            password: String::new(),
            password2: String::new(),
            show_password: false,
            encrypt_names: false,
            split: false,
            split_mb: "100".into(),
            comment: String::new(),
            solid: true,
            delete_sources: false,
            convert_from: None,
        }
    }
}
