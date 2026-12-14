//! Batch rename dialog: find & replace (optionally regex), numbering,
//! letter case, prefix/suffix, with a live preview and conflict check.

use std::collections::HashSet;
use std::path::PathBuf;

use egui::{Color32, RichText};

use crate::theme;

#[derive(Default, PartialEq, Clone, Copy)]
pub enum Case {
    #[default]
    Keep,
    Lower,
    Upper,
    Title,
}

pub struct BatchRename {
    pub items: Vec<PathBuf>,
    pub find: String,
    pub replace: String,
    pub regex: bool,
    pub match_case: bool,
    pub include_ext: bool,
    pub numbering: bool,
    pub pattern: String,
    pub start: u32,
    pub digits: usize,
    pub case: Case,
    pub prefix: String,
    pub suffix: String,
    pub open: bool,
}

impl BatchRename {
    pub fn new(items: Vec<PathBuf>) -> Self {
        Self {
            items,
            find: String::new(),
            replace: String::new(),
            regex: false,
            match_case: false,
            include_ext: false,
            numbering: false,
            pattern: "{name} ({n})".into(),
            start: 1,
            digits: 1,
            case: Case::Keep,
            prefix: String::new(),
            suffix: String::new(),
            open: true,
        }
    }

    fn split(name: &str, is_dir: bool) -> (&str, &str) {
        if is_dir {
            return (name, "");
        }
        match name.rfind('.') {
            Some(i) if i > 0 => (&name[..i], &name[i..]),
            _ => (name, ""),
        }
    }

    /// New names for every item, or an error message for a bad regex.
    pub fn preview(&self) -> Result<Vec<String>, String> {
        let re = if self.find.is_empty() {
            None
        } else {
            let pat = if self.regex { self.find.clone() } else { regex::escape(&self.find) };
            let pat = if self.match_case { pat } else { format!("(?i){pat}") };
            Some(regex::Regex::new(&pat).map_err(|e| e.to_string())?)
        };
        let mut out = Vec::new();
        for (k, p) in self.items.iter().enumerate() {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let (stem, ext) = Self::split(&name, p.is_dir());
            let (mut base, ext) = if self.include_ext { (name.clone(), String::new()) } else { (stem.to_string(), ext.to_string()) };
            if let Some(re) = &re {
                base = re.replace_all(&base, self.replace.as_str()).into_owned();
            }
            if self.numbering {
                let n = format!("{:0width$}", self.start as usize + k, width = self.digits.max(1));
                base = self.pattern.replace("{name}", &base).replace("{n}", &n);
            }
            base = match self.case {
                Case::Keep => base,
                Case::Lower => base.to_lowercase(),
                Case::Upper => base.to_uppercase(),
                Case::Title => title_case(&base),
            };
            out.push(format!("{}{}{}{}", self.prefix, base, self.suffix, ext));
        }
        Ok(out)
    }

    /// Draw the dialog. Returns the renames to apply when the user confirms.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<Vec<(PathBuf, String)>> {
        let mut result = None;
        let mut open = self.open;
        egui::Window::new(format!("Rename {} items", self.items.len()))
            .open(&mut open)
            .collapsible(false)
            .default_width(560.0)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Grid::new("rename_grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
                    ui.label("Find");
                    ui.text_edit_singleline(&mut self.find);
                    ui.end_row();
                    ui.label("Replace with");
                    ui.text_edit_singleline(&mut self.replace);
                    ui.end_row();
                    ui.label("");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.regex, "Regular expression");
                        ui.checkbox(&mut self.match_case, "Match case");
                        ui.checkbox(&mut self.include_ext, "Include extension");
                    });
                    ui.end_row();
                    ui.label("Numbering");
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut self.numbering, "");
                        ui.add_enabled(self.numbering, egui::TextEdit::singleline(&mut self.pattern).desired_width(160.0));
                        ui.add_enabled(self.numbering, egui::DragValue::new(&mut self.start).prefix("start "));
                        ui.add_enabled(self.numbering, egui::DragValue::new(&mut self.digits).range(1..=6).prefix("digits "));
                    });
                    ui.end_row();
                    ui.label("");
                    ui.label(RichText::new("{name} = current name, {n} = number").size(12.0).color(theme::TEXT_DIM));
                    ui.end_row();
                    ui.label("Case");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut self.case, Case::Keep, "Keep");
                        ui.radio_value(&mut self.case, Case::Lower, "lower");
                        ui.radio_value(&mut self.case, Case::Upper, "UPPER");
                        ui.radio_value(&mut self.case, Case::Title, "Title");
                    });
                    ui.end_row();
                    ui.label("Prefix / suffix");
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.prefix).desired_width(120.0));
                        ui.add(egui::TextEdit::singleline(&mut self.suffix).desired_width(120.0));
                    });
                    ui.end_row();
                });
                ui.separator();

                let preview = self.preview();
                let mut ok = true;
                match &preview {
                    Err(e) => {
                        ok = false;
                        ui.colored_label(Color32::LIGHT_RED, format!("Invalid pattern: {e}"));
                    }
                    Ok(names) => {
                        let mut seen = HashSet::new();
                        egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                            egui::Grid::new("rename_preview").striped(true).num_columns(2).show(ui, |ui| {
                                for (p, new) in self.items.iter().zip(names) {
                                    let old = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                                    let bad = new.is_empty()
                                        || new.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
                                        || !seen.insert(new.to_lowercase());
                                    if bad {
                                        ok = false;
                                    }
                                    ui.label(RichText::new(old).color(theme::TEXT_DIM));
                                    ui.label(RichText::new(new).color(if bad { Color32::LIGHT_RED } else { theme::TEXT }));
                                    ui.end_row();
                                }
                            });
                        });
                    }
                }
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.add_enabled(ok, egui::Button::new("Rename")).clicked() {
                        if let Ok(names) = preview {
                            let changes: Vec<(PathBuf, String)> = self
                                .items
                                .iter()
                                .cloned()
                                .zip(names)
                                .filter(|(p, n)| p.file_name().map(|o| o.to_string_lossy() != n.as_str()).unwrap_or(true))
                                .collect();
                            result = Some(changes);
                        }
                    }
                    if ui.button("Cancel").clicked() {
                        self.open = false;
                    }
                });
            });
        if !open || result.is_some() {
            self.open = false;
        }
        result
    }
}

fn title_case(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut start = true;
    for c in s.chars() {
        if start {
            out.extend(c.to_uppercase());
        } else {
            out.extend(c.to_lowercase());
        }
        start = c.is_whitespace() || c == '-' || c == '_';
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_and_number() {
        let mut b = BatchRename::new(vec![PathBuf::from("C:/nope/a photo.JPG"), PathBuf::from("C:/nope/b photo.JPG")]);
        b.find = "photo".into();
        b.replace = "pic".into();
        b.numbering = true;
        b.pattern = "{name}_{n}".into();
        b.digits = 2;
        assert_eq!(b.preview().unwrap(), vec!["a pic_01.JPG", "b pic_02.JPG"]);
        b.case = Case::Title;
        assert_eq!(b.preview().unwrap()[0], "A Pic_01.JPG");
    }
}
