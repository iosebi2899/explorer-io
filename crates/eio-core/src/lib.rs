//! The file-system model of explorer-io: locations, directory listings,
//! sorting and the text formats shown in the UI.

use std::cmp::Ordering;
use std::os::windows::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

pub const ATTR_READONLY: u32 = 0x1;
pub const ATTR_HIDDEN: u32 = 0x2;
pub const ATTR_SYSTEM: u32 = 0x4;
pub const ATTR_DIRECTORY: u32 = 0x10;
pub const ATTR_REPARSE: u32 = 0x400;

/// Where a tab is pointing.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Location {
    ThisPc,
    Path(PathBuf),
}

impl Location {
    pub fn path(&self) -> Option<&Path> {
        match self {
            Location::Path(p) => Some(p),
            Location::ThisPc => None,
        }
    }

    /// The location one level up. A drive root goes to This PC.
    pub fn parent(&self) -> Option<Location> {
        match self {
            Location::ThisPc => None,
            Location::Path(p) => match p.parent() {
                Some(parent) if parent != p && !parent.as_os_str().is_empty() => {
                    Some(Location::Path(parent.to_path_buf()))
                }
                _ => Some(Location::ThisPc),
            },
        }
    }
}

/// Clickable path segments for the address bar: `(label, full path)`.
/// The root segment's label is the raw root (`C:\`, `\\server\share`).
pub fn path_segments(p: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut acc = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Prefix(pre) => acc.push(pre.as_os_str()),
            Component::RootDir => {
                acc.push("\\");
                out.push((acc.to_string_lossy().trim_end_matches('\\').to_string(), acc.clone()));
            }
            Component::Normal(n) => {
                acc.push(n);
                out.push((n.to_string_lossy().into_owned(), acc.clone()));
            }
            _ => {}
        }
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SortKey {
    #[default]
    Name,
    Modified,
    Type,
    Size,
}

impl SortKey {
    pub const ALL: [SortKey; 4] = [SortKey::Name, SortKey::Modified, SortKey::Type, SortKey::Size];

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Name => "Name",
            SortKey::Modified => "Date modified",
            SortKey::Type => "Type",
            SortKey::Size => "Size",
        }
    }

    /// Direction used the first time a column is clicked.
    pub fn default_ascending(self) -> bool {
        matches!(self, SortKey::Name | SortKey::Type)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ViewMode {
    ExtraLargeIcons,
    LargeIcons,
    MediumIcons,
    SmallIcons,
    List,
    #[default]
    Details,
}

impl ViewMode {
    pub const ALL: [ViewMode; 6] = [
        ViewMode::ExtraLargeIcons,
        ViewMode::LargeIcons,
        ViewMode::MediumIcons,
        ViewMode::SmallIcons,
        ViewMode::List,
        ViewMode::Details,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ViewMode::ExtraLargeIcons => "Extra large icons",
            ViewMode::LargeIcons => "Large icons",
            ViewMode::MediumIcons => "Medium icons",
            ViewMode::SmallIcons => "Small icons",
            ViewMode::List => "List",
            ViewMode::Details => "Details",
        }
    }
}

/// One item in a folder.
pub struct Entry {
    pub name: String,
    /// Null-terminated UTF-16 name, for natural sorting.
    pub wide: Vec<u16>,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub attrs: u32,
    /// Lower-case extension without the dot; empty for folders.
    pub ext: String,
    pub type_name: Arc<str>,
    pub modified_text: String,
}

impl Entry {
    pub fn is_hidden(&self) -> bool {
        self.attrs & ATTR_HIDDEN != 0
    }

    pub fn is_system(&self) -> bool {
        self.attrs & ATTR_SYSTEM != 0
    }

    /// The name as shown when extensions are hidden.
    pub fn display_name(&self, show_ext: bool) -> &str {
        if show_ext || self.is_dir || self.ext.is_empty() {
            return &self.name;
        }
        let cut = self.name.len() - self.ext.len() - 1;
        if cut == 0 {
            &self.name
        } else {
            &self.name[..cut]
        }
    }
}

/// Read a directory. Metadata comes from the directory enumeration itself,
/// so this needs no extra system call per file.
pub fn list_dir(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for de in std::fs::read_dir(dir)? {
        let Ok(de) = de else { continue };
        let name = de.file_name().to_string_lossy().into_owned();
        let md = de.metadata().ok();
        let attrs = md.as_ref().map_or(0, |m| m.file_attributes());
        let is_dir = attrs & ATTR_DIRECTORY != 0;
        let ext = if is_dir {
            String::new()
        } else {
            Path::new(&name)
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        };
        let modified = md.as_ref().and_then(|m| m.modified().ok());
        out.push(Entry {
            wide: name.encode_utf16().chain(Some(0)).collect(),
            path: de.path(),
            size: if is_dir { 0 } else { md.as_ref().map_or(0, |m| m.len()) },
            created: md.as_ref().and_then(|m| m.created().ok()),
            modified_text: modified.map(eio_shell::format_time).unwrap_or_default(),
            modified,
            type_name: eio_shell::type_name(&ext, is_dir),
            attrs,
            is_dir,
            ext,
            name,
        });
    }
    Ok(out)
}

/// Sub-folders of `dir`, naturally sorted: used by the navigation tree and
/// the address-bar chevron menus.
pub fn list_subdirs(dir: &Path, show_hidden: bool) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut dirs: Vec<(String, PathBuf, Vec<u16>)> = rd
        .flatten()
        .filter_map(|de| {
            let attrs = de.metadata().ok()?.file_attributes();
            if attrs & ATTR_DIRECTORY == 0 {
                return None;
            }
            if !show_hidden && attrs & (ATTR_HIDDEN | ATTR_SYSTEM) != 0 {
                return None;
            }
            let name = de.file_name().to_string_lossy().into_owned();
            let wide = name.encode_utf16().chain(Some(0)).collect();
            Some((name, de.path(), wide))
        })
        .collect();
    dirs.sort_by(|a, b| eio_shell::compare_logical(&a.2, &b.2));
    dirs.into_iter().map(|(n, p, _)| (n, p)).collect()
}

/// Explorer ordering: folders first, then the key, then natural name order.
pub fn compare(a: &Entry, b: &Entry, key: SortKey) -> Ordering {
    b.is_dir
        .cmp(&a.is_dir)
        .then_with(|| match key {
            SortKey::Name => Ordering::Equal,
            SortKey::Modified => a.modified.cmp(&b.modified),
            SortKey::Type => a.type_name.to_lowercase().cmp(&b.type_name.to_lowercase()),
            SortKey::Size => a.size.cmp(&b.size),
        })
        .then_with(|| eio_shell::compare_logical(&a.wide, &b.wide))
}

pub fn sort_indices(entries: &[Entry], idx: &mut [usize], key: SortKey, ascending: bool) {
    idx.sort_by(|&x, &y| {
        let o = compare(&entries[x], &entries[y], key);
        if ascending {
            o
        } else {
            o.reverse()
        }
    });
}

fn group_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Size column text, as Explorer shows it: always whole KB, rounded up.
pub fn format_size_kb(bytes: u64) -> String {
    format!("{} KB", group_thousands(bytes.div_ceil(1024)))
}

/// Human-readable size for the status bar and drive tiles: "1.46 GB".
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["bytes", "KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    let digits = if v >= 100.0 { 0 } else if v >= 10.0 { 1 } else { 2 };
    format!("{v:.digits$} {}", UNITS[u])
}

/// Expand `%VARIABLE%` references, as the Run box and address bar do.
pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let var = &after[..end];
                match std::env::var(var) {
                    Ok(v) if !var.is_empty() => out.push_str(&v),
                    _ => {
                        out.push('%');
                        out.push_str(var);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(format_size_kb(0), "0 KB");
        assert_eq!(format_size_kb(1), "1 KB");
        assert_eq!(format_size_kb(1024 * 1234 + 1), "1,235 KB");
        assert_eq!(format_size(1536), "1.50 KB");
        assert_eq!(format_size(500), "500 bytes");
    }

    #[test]
    fn segments() {
        let s = path_segments(Path::new(r"C:\Users\me"));
        assert_eq!(s[0].1, PathBuf::from(r"C:\"));
        assert_eq!(s[2].0, "me");
    }

    #[test]
    fn parents() {
        let root = Location::Path(PathBuf::from(r"C:\"));
        assert_eq!(root.parent(), Some(Location::ThisPc));
        let sub = Location::Path(PathBuf::from(r"C:\Users"));
        assert_eq!(sub.parent(), Some(root));
    }

    #[test]
    fn env() {
        std::env::set_var("EIO_TEST", "x");
        assert_eq!(expand_env("%EIO_TEST%\\y"), "x\\y");
        assert_eq!(expand_env("100%"), "100%");
    }
}
