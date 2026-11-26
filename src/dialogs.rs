//! Pop-up windows: converters (with live preview), Actions, Export,
//! confirmation and About. Like Mp3tag, converters show what *would*
//! happen to the selected files before anything is written.

use std::path::PathBuf;

use eframe::egui::{self, RichText, TextEdit};

use crate::actions::{self, ActionGroup};
use crate::app::{Deferred, Dialog, TagForgeApp};
use crate::convert::{self, FilenamePattern};
use crate::export;
use crate::model::Field;

/// Maximum rows rendered in a preview table (keeps big selections snappy).
const PREVIEW_LIMIT: usize = 200;

/// What the user clicked in a dialog this frame.
#[derive(PartialEq)]
enum Choice {
    None,
    Ok,
    Cancel,
}

/// Shared window style for dialogs.
fn window(title: &str) -> egui::Window<'static> {
    egui::Window::new(title.to_string())
        .collapsible(false)
        .resizable(true)
        .default_size([600.0, 420.0])
}

/// OK / Cancel button row. `ok_enabled` greys out OK when there's nothing to do.
fn ok_cancel(ui: &mut egui::Ui, ok_text: &str, ok_enabled: bool) -> Choice {
    let mut choice = Choice::None;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(ok_enabled, egui::Button::new(ok_text))
            .clicked()
        {
            choice = Choice::Ok;
        }
        if ui.button("Cancel").clicked() {
            choice = Choice::Cancel;
        }
    });
    choice
}

/// Placeholder cheat-sheet shown under format-string inputs.
fn placeholder_help(ui: &mut egui::Ui) {
    ui.collapsing("Placeholders & functions", |ui| {
        ui.label(
            RichText::new(
                "%title% %artist% %album% %albumartist% %year% %track% %discnumber% %genre% \
                 %comment% %composer%\n\
                 %_filename% %_extension% %_directory% %_folderpath% %_length% %_bitrate%\n\
                 $num(%track%,2)  $upper(x) $lower(x) $caps(x)  $left(x,n) $right(x,n)\n\
                 $replace(x,from,to)  $regexp(x,expr,repl)  $if(cond,then,else) $if2(a,b)\n\
                 Use \\ in Tag - Filename to create sub-folders. 'quote' literal text.",
            )
            .monospace()
            .small(),
        );
    });
}

impl TagForgeApp {
    /// Draw whichever dialog is open, plus the error list window.
    pub(crate) fn dialogs(&mut self, ctx: &egui::Context) {
        self.errors_window(ctx);

        // Take the dialog out so the drawing code can borrow `self` freely;
        // put it back afterwards unless it was closed (or replaced).
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let keep_open = match &mut dialog {
            Dialog::TagToFilename => self.tag_to_filename_dialog(ctx),
            Dialog::FilenameToTag => self.filename_to_tag_dialog(ctx),
            Dialog::TagToTag => self.tag_to_tag_dialog(ctx),
            Dialog::Actions { selected } => self.actions_dialog(ctx, selected),
            Dialog::Export {
                selected,
                only_selected,
            } => self.export_dialog(ctx, selected, only_selected),
            Dialog::ConfirmRemoveTags => self.confirm_remove_dialog(ctx),
            Dialog::AutoNumber => self.auto_number_dialog(ctx),
            Dialog::Lookup(d) => self.lookup_dialog(ctx, d),
            Dialog::Unsaved { then } => self.unsaved_dialog(ctx, then),
            Dialog::About => about_dialog(ctx),
        };
        if keep_open && self.dialog.is_none() {
            self.dialog = Some(dialog);
        }
    }

    fn errors_window(&mut self, ctx: &egui::Context) {
        if self.errors.is_empty() {
            return;
        }
        let mut open = true;
        window("Errors").open(&mut open).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                for e in &self.errors {
                    // `{e:#}` = the error with its context chain on one line.
                    ui.label(RichText::new(format!("{e:#}")).color(ui.visuals().error_fg_color));
                }
            });
        });
        if !open {
            self.errors.clear();
        }
    }

    // -----------------------------------------------------------------------
    // Converters
    // -----------------------------------------------------------------------

    fn tag_to_filename_dialog(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut choice = Choice::None;
        let sel = self.selected_in_order();
        window("Convert: Tag - Filename")
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("Format string:");
                ui.add(
                    TextEdit::singleline(&mut self.settings.tag_to_filename_format)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace),
                );
                placeholder_help(ui);
                ui.separator();
                ui.label(format!("Preview ({} file(s)):", sel.len()));
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        egui::Grid::new("ttf_preview").striped(true).show(ui, |ui| {
                            for &i in sel.iter().take(PREVIEW_LIMIT) {
                                let f = &self.files[i];
                                ui.label(f.filename_ext());
                                ui.label("→");
                                match convert::tag_to_filename(
                                    f,
                                    &self.settings.tag_to_filename_format,
                                ) {
                                    Ok(p) => {
                                        // Show the part relative to the current folder,
                                        // so sub-folder creation is visible.
                                        let base =
                                            f.path.parent().map(PathBuf::from).unwrap_or_default();
                                        let shown = p.strip_prefix(&base).unwrap_or(&p);
                                        ui.label(shown.display().to_string());
                                    }
                                    Err(e) => {
                                        ui.label(
                                            RichText::new(e.to_string())
                                                .color(ui.visuals().error_fg_color),
                                        );
                                    }
                                }
                                ui.end_row();
                            }
                        });
                    });
                ui.separator();
                choice = ok_cancel(ui, "Rename", !sel.is_empty());
            });
        match choice {
            Choice::Ok => {
                self.apply_tag_to_filename();
                false
            }
            Choice::Cancel => false,
            Choice::None => open,
        }
    }

    fn filename_to_tag_dialog(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut choice = Choice::None;
        let sel = self.selected_in_order();
        window("Convert: Filename - Tag")
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label("Format string (use %dummy% to skip parts, \\ to include folders):");
                ui.add(
                    TextEdit::singleline(&mut self.settings.filename_to_tag_format)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace),
                );
                ui.separator();
                let pattern = FilenamePattern::compile(&self.settings.filename_to_tag_format);
                match &pattern {
                    Err(e) => {
                        ui.label(RichText::new(e.to_string()).color(ui.visuals().error_fg_color));
                    }
                    Ok(pattern) => {
                        ui.label(format!("Preview ({} file(s)):", sel.len()));
                        egui::ScrollArea::vertical()
                            .max_height(260.0)
                            .show(ui, |ui| {
                                egui::Grid::new("ftt_preview").striped(true).show(ui, |ui| {
                                    for &i in sel.iter().take(PREVIEW_LIMIT) {
                                        let f = &self.files[i];
                                        ui.label(f.filename());
                                        match pattern.extract(f) {
                                            Ok(values) => {
                                                let s: Vec<String> = values
                                                    .iter()
                                                    .map(|(field, v)| {
                                                        format!("{}: {v}", field.label())
                                                    })
                                                    .collect();
                                                ui.label(s.join("  |  "));
                                            }
                                            Err(_) => {
                                                ui.label(
                                                    RichText::new("does not match")
                                                        .color(ui.visuals().warn_fg_color),
                                                );
                                            }
                                        }
                                        ui.end_row();
                                    }
                                });
                            });
                    }
                }
                ui.separator();
                choice = ok_cancel(ui, "Write tags", !sel.is_empty() && pattern.is_ok());
            });
        match choice {
            Choice::Ok => {
                self.apply_filename_to_tag();
                false
            }
            Choice::Cancel => false,
            Choice::None => open,
        }
    }

    fn tag_to_tag_dialog(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut choice = Choice::None;
        let sel = self.selected_in_order();
        window("Convert: Tag - Tag")
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Field:");
                    let current = Field::from_key(&self.settings.tag_to_tag_field);
                    egui::ComboBox::from_id_salt("ttt_field")
                        .selected_text(current.map_or("(choose)", Field::label))
                        .show_ui(ui, |ui| {
                            for f in Field::ALL {
                                if ui.selectable_label(current == Some(f), f.label()).clicked() {
                                    self.settings.tag_to_tag_field = f.key().to_string();
                                }
                            }
                        });
                });
                ui.label("Format string:");
                ui.add(
                    TextEdit::singleline(&mut self.settings.tag_to_tag_format)
                        .desired_width(f32::INFINITY)
                        .font(egui::TextStyle::Monospace),
                );
                placeholder_help(ui);
                ui.separator();
                let field = Field::from_key(&self.settings.tag_to_tag_field);
                ui.label(format!("Preview ({} file(s)):", sel.len()));
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        egui::Grid::new("ttt_preview").striped(true).show(ui, |ui| {
                            for &i in sel.iter().take(PREVIEW_LIMIT) {
                                let f = &self.files[i];
                                ui.label(field.map_or("", |fl| f.get(fl)));
                                ui.label("→");
                                match convert::tag_to_tag(f, &self.settings.tag_to_tag_format) {
                                    Ok(v) => ui.label(v),
                                    Err(e) => ui.label(
                                        RichText::new(e.to_string())
                                            .color(ui.visuals().error_fg_color),
                                    ),
                                };
                                ui.end_row();
                            }
                        });
                    });
                ui.separator();
                choice = ok_cancel(ui, "Apply", !sel.is_empty() && field.is_some());
            });
        match choice {
            Choice::Ok => {
                self.apply_tag_to_tag();
                false
            }
            Choice::Cancel => false,
            Choice::None => open,
        }
    }

    // -----------------------------------------------------------------------
    // Actions
    // -----------------------------------------------------------------------

    fn actions_dialog(&mut self, ctx: &egui::Context, selected: &mut Option<usize>) -> bool {
        let mut open = true;
        let mut run: Option<PathBuf> = None;
        let mut close = false;
        let groups = actions::list_groups(&self.settings.actions_dir);
        let n_sel = self.selected.len();

        window("Actions").open(&mut open).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(format!("Folder: {}", self.settings.actions_dir.display()));
                if ui.button("Change...").clicked()
                    && let Some(d) = rfd::FileDialog::new()
                        .set_directory(&self.settings.actions_dir)
                        .pick_folder()
                {
                    self.settings.actions_dir = d;
                    *selected = None;
                }
            });
            ui.separator();
            if groups.is_empty() {
                ui.label("No *.mta action groups found in this folder.");
            }
            ui.columns(2, |cols| {
                // Left: list of action groups.
                egui::ScrollArea::vertical()
                    .id_salt("groups")
                    .show(&mut cols[0], |ui| {
                        for (i, path) in groups.iter().enumerate() {
                            let name = crate::model::stem_of(path);
                            if ui.selectable_label(*selected == Some(i), name).clicked() {
                                *selected = Some(i);
                            }
                        }
                    });
                // Right: the actions inside the highlighted group.
                let ui = &mut cols[1];
                if let Some(path) = selected.and_then(|i| groups.get(i)) {
                    match ActionGroup::load(path) {
                        Ok(group) => {
                            for (i, a) in group.actions.iter().enumerate() {
                                ui.label(format!("{}. {}", i + 1, a.describe()));
                            }
                        }
                        Err(e) => {
                            ui.label(
                                RichText::new(e.to_string()).color(ui.visuals().error_fg_color),
                            );
                        }
                    }
                } else {
                    ui.label(RichText::new("Select an action group.").weak());
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                let target = selected.and_then(|i| groups.get(i));
                if ui
                    .add_enabled(
                        target.is_some() && n_sel > 0,
                        egui::Button::new(format!("Run on {n_sel} selected file(s)")),
                    )
                    .clicked()
                {
                    run = target.cloned();
                }
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        });

        if let Some(path) = run {
            self.run_action_group(&path);
            return false;
        }
        open && !close
    }

    // -----------------------------------------------------------------------
    // Export
    // -----------------------------------------------------------------------

    fn export_dialog(
        &mut self,
        ctx: &egui::Context,
        selected: &mut Option<usize>,
        only_selected: &mut bool,
    ) -> bool {
        let mut open = true;
        let mut go: Option<PathBuf> = None;
        let mut close = false;
        let templates = export::list_templates(&self.settings.export_dir);

        window("Export").open(&mut open).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(format!("Folder: {}", self.settings.export_dir.display()));
                if ui.button("Change...").clicked()
                    && let Some(d) = rfd::FileDialog::new()
                        .set_directory(&self.settings.export_dir)
                        .pick_folder()
                {
                    self.settings.export_dir = d;
                    *selected = None;
                }
            });
            ui.separator();
            if templates.is_empty() {
                ui.label("No *.mte export templates found in this folder.");
            }
            egui::ScrollArea::vertical()
                .max_height(220.0)
                .show(ui, |ui| {
                    for (i, path) in templates.iter().enumerate() {
                        let name = crate::model::stem_of(path);
                        if ui.selectable_label(*selected == Some(i), name).clicked() {
                            *selected = Some(i);
                        }
                    }
                });
            ui.separator();
            ui.checkbox(
                only_selected,
                format!("Selected files only ({})", self.selected.len()),
            );
            ui.horizontal(|ui| {
                let target = selected.and_then(|i| templates.get(i));
                if ui
                    .add_enabled(target.is_some(), egui::Button::new("Export..."))
                    .clicked()
                {
                    go = target.cloned();
                }
                if ui.button("Close").clicked() {
                    close = true;
                }
            });
        });

        if let Some(path) = go {
            self.export(&path, *only_selected);
            return false;
        }
        open && !close
    }

    // -----------------------------------------------------------------------
    // Auto-numbering wizard
    // -----------------------------------------------------------------------

    fn auto_number_dialog(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut choice = Choice::None;
        let sel = self.selected_in_order();
        window("Auto-numbering Wizard")
            .open(&mut open)
            .show(ctx, |ui| {
                let o = &mut self.settings.numbering;
                ui.label("Numbers are given in the File List's current order.");
                ui.add_space(4.0);
                egui::Grid::new("numbering_opts")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label("Start at:");
                        ui.add(egui::DragValue::new(&mut o.start).range(0..=9999));
                        ui.end_row();
                        ui.label("Leading zeros:");
                        egui::ComboBox::from_id_salt("digits")
                            .selected_text(match o.digits {
                                1 => "1, 2, 3",
                                2 => "01, 02, 03",
                                _ => "001, 002, 003",
                            })
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut o.digits, 1, "1, 2, 3");
                                ui.selectable_value(&mut o.digits, 2, "01, 02, 03");
                                ui.selectable_value(&mut o.digits, 3, "001, 002, 003");
                            });
                        ui.end_row();
                    });
                ui.checkbox(&mut o.with_total, "Add total (e.g. 03/12)");
                ui.checkbox(&mut o.per_folder, "Restart numbering for every folder");
                ui.checkbox(&mut o.set_disc, "Set disc number (1 per folder)");
                ui.separator();

                ui.label(format!("Preview ({} file(s)):", sel.len()));
                let paths: Vec<&std::path::Path> =
                    sel.iter().map(|&i| self.files[i].path.as_path()).collect();
                let numbers = crate::numbering::assign(&paths, &self.settings.numbering);
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        egui::Grid::new("numbering_preview")
                            .striped(true)
                            .show(ui, |ui| {
                                for (&i, n) in sel.iter().zip(&numbers).take(PREVIEW_LIMIT) {
                                    let f = &self.files[i];
                                    ui.label(f.filename_ext());
                                    ui.label(RichText::new(f.get(Field::Track)).weak());
                                    ui.label("→");
                                    ui.label(RichText::new(&n.track).strong());
                                    if let Some(disc) = &n.disc {
                                        ui.label(format!("disc {disc}"));
                                    }
                                    ui.end_row();
                                }
                            });
                    });
                ui.separator();
                choice = ok_cancel(ui, "Number files", !sel.is_empty());
            });
        match choice {
            Choice::Ok => {
                self.apply_auto_number();
                false
            }
            Choice::Cancel => false,
            Choice::None => open,
        }
    }

    // -----------------------------------------------------------------------
    // Unsaved changes prompt
    // -----------------------------------------------------------------------

    /// "Do you want to save the changes?" (Mp3tag `_M_STR_UNSAVED`).
    /// Modal, so the File List can't be clicked while it's open. Escape or
    /// clicking outside counts as Cancel.
    fn unsaved_dialog(&mut self, ctx: &egui::Context, then: &mut Option<Deferred>) -> bool {
        #[derive(PartialEq)]
        enum Answer {
            Save,
            Discard,
            Cancel,
        }
        let mut answer = None;
        let n = self.selected.len();
        let response = egui::Modal::new(egui::Id::unique("unsaved_changes")).show(ctx, |ui| {
            ui.set_max_width(380.0);
            ui.heading("Unsaved changes");
            ui.add_space(4.0);
            ui.label(format!(
                "The Tag Panel has changes for {n} file(s) that are not saved yet.\n\
                 Do you want to save the changes?"
            ));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if ui.button("Save").clicked() {
                    answer = Some(Answer::Save);
                }
                if ui.button("Don't save").clicked() {
                    answer = Some(Answer::Discard);
                }
                if ui.button("Cancel").clicked() {
                    answer = Some(Answer::Cancel);
                }
            });
        });
        if answer.is_none() && response.should_close() {
            answer = Some(Answer::Cancel);
        }
        match answer {
            Some(Answer::Save) => {
                self.resolve_unsaved(true, then.take(), ctx);
                false
            }
            Some(Answer::Discard) => {
                self.resolve_unsaved(false, then.take(), ctx);
                false
            }
            Some(Answer::Cancel) => false,
            None => true,
        }
    }

    // -----------------------------------------------------------------------
    // Confirmation
    // -----------------------------------------------------------------------

    fn confirm_remove_dialog(&mut self, ctx: &egui::Context) -> bool {
        let mut open = true;
        let mut choice = Choice::None;
        let n = self.selected.len();
        window("Remove tags")
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(format!(
                    "Remove ALL tags from {n} selected file(s)?\nThis cannot be undone."
                ));
                ui.add_space(8.0);
                choice = ok_cancel(ui, "Remove", n > 0);
            });
        match choice {
            Choice::Ok => {
                self.remove_tags_selected();
                false
            }
            Choice::Cancel => false,
            Choice::None => open,
        }
    }
}

fn about_dialog(ctx: &egui::Context) -> bool {
    let mut open = true;
    window("About tagforge").open(&mut open).show(ctx, |ui| {
        ui.heading("tagforge");
        ui.label(format!("Version {}", env!("CARGO_PKG_VERSION")));
        ui.add_space(6.0);
        ui.label(
            "A clean-room Rust re-implementation of the core Mp3tag workflow: \
             tag editing, Tag/Filename converters, action groups (*.mta) and \
             export templates (*.mte).",
        );
        ui.label(
            "Behaviour was reconstructed from Mp3tag 3.36.1's shipped data files and \
             strings recovered with Ghidra; no Mp3tag code is reused.",
        );
        ui.add_space(6.0);
        ui.label("New: zoom the main window with Ctrl +/-/0, Ctrl+wheel or View > Zoom.");
    });
    open
}
