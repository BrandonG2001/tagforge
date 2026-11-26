//! Drawing the main window: menu bar, toolbar, Tag Panel, File List and
//! status bar. Everything here only *reads* state and calls methods on
//! [`TagForgeApp`]; the actual logic lives in `app.rs`.

use eframe::egui::{self, Align, Button, Layout, RichText, TextEdit};
use egui_extras::{Column as TableColumn, TableBuilder};

use crate::app::{Column, CoverView, Dialog, KEEP, TagForgeApp};
use crate::cover::{self, CoverFormat};
use crate::model::Field;
use crate::theme::ColorTheme;
use crate::zoom::{MAX_ZOOM, MIN_ZOOM};

impl TagForgeApp {
    // -----------------------------------------------------------------------
    // Menu bar
    // -----------------------------------------------------------------------

    pub(crate) fn menu_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::Panel::top("menu_bar").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                // ---- File ----
                ui.menu_button("File", |ui| {
                    if menu_item(ui, "Change directory...", "Ctrl+D") {
                        self.pick_directory(&ctx, true);
                    }
                    if menu_item(ui, "Add directory...", "") {
                        self.pick_directory(&ctx, false);
                    }
                    ui.checkbox(&mut self.settings.recursive, "Include sub-directories");
                    ui.checkbox(
                        &mut self.settings.reopen_last_dir,
                        "Open last folder on start-up",
                    );
                    ui.separator();
                    if menu_item(ui, "Save tag", "Ctrl+S") {
                        self.save_panel();
                    }
                    if menu_item(ui, "Remove tag", "Ctrl+R") && !self.selected.is_empty() {
                        self.open_dialog(Dialog::ConfirmRemoveTags);
                    }
                    if menu_item(ui, "Remove from list", "Del") {
                        self.remove_selected_from_list();
                    }
                    ui.separator();
                    if menu_item(ui, "Export...", "Ctrl+E") {
                        self.dialog = Some(Dialog::Export {
                            selected: None,
                            only_selected: false,
                        });
                    }
                    ui.separator();
                    if menu_item(ui, "Exit", "Alt+F4") {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });

                // ---- Edit ----
                ui.menu_button("Edit", |ui| {
                    // Undo/Redo entries name the operation, like Mp3tag.
                    let undo_text = match self.history.undo_label() {
                        Some(l) => format!("Undo {l}"),
                        None => "Undo".to_string(),
                    };
                    let undo_enabled = self.history.undo_label().is_some();
                    if ui
                        .add_enabled(undo_enabled, Button::new(undo_text).shortcut_text("Ctrl+Z"))
                        .clicked()
                    {
                        ui.close();
                        self.undo(&ctx);
                    }
                    let redo_text = match self.history.redo_label() {
                        Some(l) => format!("Redo {l}"),
                        None => "Redo".to_string(),
                    };
                    let redo_enabled = self.history.redo_label().is_some();
                    if ui
                        .add_enabled(redo_enabled, Button::new(redo_text).shortcut_text("Ctrl+Y"))
                        .clicked()
                    {
                        ui.close();
                        self.redo(&ctx);
                    }
                    ui.separator();
                    if menu_item(ui, "Select all", "Ctrl+A") {
                        self.select_all();
                    }
                    if menu_item(ui, "Invert selection", "Ctrl+Shift+A") {
                        self.invert_selection();
                    }
                    if menu_item(ui, "Filter", "F3") {
                        self.focus_filter = true;
                    }
                });

                // ---- Convert ----
                ui.menu_button("Convert", |ui| {
                    if menu_item(ui, "Tag - Filename...", "Alt+1") {
                        self.open_dialog(Dialog::TagToFilename);
                    }
                    if menu_item(ui, "Filename - Tag...", "Alt+2") {
                        self.open_dialog(Dialog::FilenameToTag);
                    }
                    if menu_item(ui, "Tag - Tag...", "Alt+5") {
                        self.open_dialog(Dialog::TagToTag);
                    }
                });

                // ---- Cover ----
                ui.menu_button("Cover", |ui| {
                    ui.label(RichText::new("Selection (via Tag Panel)").weak().small());
                    self.cover_menu_items(ui);
                    ui.separator();
                    ui.label(RichText::new("Batch (writes immediately)").weak().small());
                    if menu_item(
                        ui,
                        "Import from folder image (cover.jpg, folder.jpg...)",
                        "",
                    ) {
                        self.import_folder_covers();
                    }
                    if menu_item(ui, "Export to folder as cover.jpg", "") {
                        self.export_folder_covers();
                    }
                    ui.menu_button("Adjust all covers", |ui| {
                        adjust_size_items(ui, |px| self.adjust_all_covers(px));
                    });
                });

                // ---- Actions ----
                ui.menu_button("Actions", |ui| {
                    if menu_item(ui, "Actions...", "Alt+6") {
                        self.open_dialog(Dialog::Actions { selected: None });
                    }
                });

                // ---- Tag Sources (online lookups) ----
                ui.menu_button("Tag Sources", |ui| {
                    if menu_item(ui, "MusicBrainz...", "") {
                        self.open_lookup();
                    }
                    ui.label(
                        RichText::new("Select one album's files first.")
                            .weak()
                            .small(),
                    );
                });

                // ---- Tools ----
                ui.menu_button("Tools", |ui| {
                    if menu_item(ui, "Auto-numbering wizard...", "Ctrl+K") {
                        self.open_dialog(Dialog::AutoNumber);
                    }
                });

                // ---- View (includes the new Zoom submenu) ----
                ui.menu_button("View", |ui| {
                    if menu_item(ui, "Refresh", "F5") {
                        self.refresh(&ctx);
                    }
                    ui.checkbox(&mut self.settings.show_tag_panel, "Tag panel  (Ctrl+Q)");
                    ui.menu_button("Columns", |ui| {
                        for col in Column::ALL {
                            let mut shown = !self.settings.hidden_columns.contains(&col);
                            if ui.checkbox(&mut shown, col.label()).changed() {
                                if shown {
                                    self.settings.hidden_columns.retain(|c| *c != col);
                                } else {
                                    self.settings.hidden_columns.push(col);
                                }
                            }
                        }
                    });
                    ui.separator();
                    ui.menu_button("Theme", |ui| {
                        for theme in ColorTheme::ALL {
                            if ui
                                .radio_value(&mut self.settings.theme, theme, theme.label())
                                .clicked()
                            {
                                theme.apply(&ctx);
                            }
                        }
                    });
                    ui.menu_button("Zoom", |ui| {
                        let zoom = &mut self.settings.zoom;
                        if ui
                            .add_enabled(
                                zoom.can_zoom_in(),
                                Button::new("Zoom in").shortcut_text("Ctrl++"),
                            )
                            .clicked()
                        {
                            zoom.zoom_in();
                        }
                        if ui
                            .add_enabled(
                                zoom.can_zoom_out(),
                                Button::new("Zoom out").shortcut_text("Ctrl+-"),
                            )
                            .clicked()
                        {
                            zoom.zoom_out();
                        }
                        if ui
                            .add(Button::new("Reset zoom (100%)").shortcut_text("Ctrl+0"))
                            .clicked()
                        {
                            zoom.reset();
                        }
                        ui.separator();
                        // Quick presets.
                        for pct in [75u32, 100, 125, 150, 200] {
                            let f = pct as f32 / 100.0;
                            if ui
                                .selectable_label(zoom.percent() == pct, format!("{pct}%"))
                                .clicked()
                            {
                                zoom.set(f);
                            }
                        }
                        ui.label(RichText::new("Tip: Ctrl + mouse wheel").weak());
                    });
                });

                // ---- Help ----
                ui.menu_button("Help", |ui| {
                    if ui.button("About").clicked() {
                        self.dialog = Some(Dialog::About);
                        ui.close();
                    }
                });
            });
        });
    }

    // -----------------------------------------------------------------------
    // Toolbar
    // -----------------------------------------------------------------------

    pub(crate) fn toolbar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui
                    .button("📂 Open")
                    .on_hover_text("Change directory (Ctrl+D)")
                    .clicked()
                {
                    self.pick_directory(&ctx, true);
                }
                if ui.button("➕ Add").on_hover_text("Add directory").clicked() {
                    self.pick_directory(&ctx, false);
                }
                let save_label = if self.panel.is_modified() {
                    "💾 Save*"
                } else {
                    "💾 Save"
                };
                if ui
                    .button(save_label)
                    .on_hover_text("Save tag (Ctrl+S)")
                    .clicked()
                {
                    self.save_panel();
                }
                if ui.button("🔄").on_hover_text("Refresh (F5)").clicked() {
                    self.refresh(&ctx);
                }
                let undo_hint = self
                    .history
                    .undo_label()
                    .map_or("Undo (Ctrl+Z)".to_string(), |l| {
                        format!("Undo {l} (Ctrl+Z)")
                    });
                if ui
                    .add_enabled(self.history.undo_label().is_some(), Button::new("↶"))
                    .on_hover_text(undo_hint)
                    .clicked()
                {
                    self.undo(&ctx);
                }
                let redo_hint = self
                    .history
                    .redo_label()
                    .map_or("Redo (Ctrl+Y)".to_string(), |l| {
                        format!("Redo {l} (Ctrl+Y)")
                    });
                if ui
                    .add_enabled(self.history.redo_label().is_some(), Button::new("↷"))
                    .on_hover_text(redo_hint)
                    .clicked()
                {
                    self.redo(&ctx);
                }
                ui.separator();
                if ui
                    .button("Tag→File")
                    .on_hover_text("Tag - Filename (Alt+1)")
                    .clicked()
                {
                    self.open_dialog(Dialog::TagToFilename);
                }
                if ui
                    .button("File→Tag")
                    .on_hover_text("Filename - Tag (Alt+2)")
                    .clicked()
                {
                    self.open_dialog(Dialog::FilenameToTag);
                }
                if ui
                    .button("Tag→Tag")
                    .on_hover_text("Tag - Tag (Alt+5)")
                    .clicked()
                {
                    self.open_dialog(Dialog::TagToTag);
                }
                if ui
                    .button("🌐 Lookup")
                    .on_hover_text("Tag Sources: look up the selected album on MusicBrainz")
                    .clicked()
                {
                    self.open_lookup();
                }
                if ui
                    .button("# Number")
                    .on_hover_text("Auto-numbering wizard (Ctrl+K)")
                    .clicked()
                {
                    self.open_dialog(Dialog::AutoNumber);
                }
                if ui
                    .button("⚙ Actions")
                    .on_hover_text("Actions (Alt+6)")
                    .clicked()
                {
                    self.open_dialog(Dialog::Actions { selected: None });
                }
                if ui
                    .button("📤 Export")
                    .on_hover_text("Export (Ctrl+E)")
                    .clicked()
                {
                    self.dialog = Some(Dialog::Export {
                        selected: None,
                        only_selected: false,
                    });
                }
                ui.separator();

                // Filter box (F3 focuses it). Re-filter on every edit.
                ui.label("Filter:");
                let resp = ui.add(
                    TextEdit::singleline(&mut self.filter_text)
                        .hint_text("text, artist:name, -exclude")
                        .desired_width(220.0),
                );
                if self.focus_filter {
                    resp.request_focus();
                    self.focus_filter = false;
                }
                if resp.changed() {
                    self.refresh_view();
                }
                if !self.filter_text.is_empty() && ui.small_button("✖").clicked() {
                    self.filter_text.clear();
                    self.refresh_view();
                }
            });
        });
    }

    // -----------------------------------------------------------------------
    // Status bar (includes the zoom controls)
    // -----------------------------------------------------------------------

    pub(crate) fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status_bar").show(ui, |ui| {
            ui.horizontal(|ui| {
                if self.is_loading() {
                    ui.spinner();
                    ui.label(format!("Reading... {} file(s)", self.loaded_count()));
                } else {
                    ui.label(&self.status);
                }

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    // Right-to-left: the first widget is the right-most.
                    let zoom = &mut self.settings.zoom;
                    if ui
                        .add_enabled(zoom.can_zoom_in(), Button::new("+").small())
                        .on_hover_text("Zoom in (Ctrl++)")
                        .clicked()
                    {
                        zoom.zoom_in();
                    }
                    // Clicking the percentage resets to 100 %.
                    if ui
                        .add(
                            Button::new(format!("{}%", zoom.percent()))
                                .small()
                                .frame(false),
                        )
                        .on_hover_text(format!(
                            "Zoom {:.0}%-{:.0}%. Click to reset (Ctrl+0), Ctrl+wheel to zoom",
                            MIN_ZOOM * 100.0,
                            MAX_ZOOM * 100.0
                        ))
                        .clicked()
                    {
                        zoom.reset();
                    }
                    if ui
                        .add_enabled(zoom.can_zoom_out(), Button::new("−").small())
                        .on_hover_text("Zoom out (Ctrl+-)")
                        .clicked()
                    {
                        zoom.zoom_out();
                    }
                    ui.label("Zoom:");
                    ui.separator();

                    // Totals, like Mp3tag's status bar.
                    let total_secs: u64 = self
                        .visible
                        .iter()
                        .map(|&i| self.files[i].duration_secs)
                        .sum();
                    ui.label(format!(
                        "{} selected | {} file(s) | {}:{:02}:{:02}",
                        self.selected.len(),
                        self.visible.len(),
                        total_secs / 3600,
                        (total_secs / 60) % 60,
                        total_secs % 60
                    ));
                });
            });
        });
    }

    // -----------------------------------------------------------------------
    // Tag Panel
    // -----------------------------------------------------------------------

    pub(crate) fn tag_panel(&mut self, ui: &mut egui::Ui) {
        egui::Panel::left("tag_panel")
            .resizable(true)
            .default_size(280.0)
            .min_size(180.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(4.0);
                    let n = self.selected.len();
                    ui.label(
                        RichText::new(match n {
                            0 => "No file selected".to_string(),
                            1 => "1 file selected".to_string(),
                            n => format!("{n} files selected"),
                        })
                        .strong(),
                    );
                    if n > 1 {
                        ui.label(
                            RichText::new(format!("Fields showing \"{KEEP}\" stay unchanged."))
                                .weak()
                                .small(),
                        );
                    }
                    ui.add_space(6.0);

                    ui.add_enabled_ui(n > 0, |ui| {
                        self.cover_box(ui);
                        ui.add_space(6.0);
                        for field in Field::ALL {
                            ui.label(field.label());
                            let value = self.panel.values.entry(field).or_default();
                            let edit = if field == Field::Comment {
                                TextEdit::multiline(value).desired_rows(3)
                            } else {
                                TextEdit::singleline(value)
                            };
                            // No change tracking needed here: the panel
                            // compares against the loaded values (is_modified).
                            ui.add(edit.desired_width(f32::INFINITY));
                        }
                        ui.add_space(4.0);
                        ui.label("Filename");
                        ui.add_enabled_ui(n == 1, |ui| {
                            ui.add(
                                TextEdit::singleline(&mut self.panel.filename)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                        ui.add_space(8.0);
                        let label = if self.panel.is_modified() {
                            "Save (Ctrl+S) *"
                        } else {
                            "Save (Ctrl+S)"
                        };
                        if ui
                            .add_sized([ui.available_width(), 28.0], Button::new(label))
                            .clicked()
                        {
                            self.save_panel();
                        }
                    });
                });
            });
    }

    // -----------------------------------------------------------------------
    // Cover box (top of the Tag Panel)
    // -----------------------------------------------------------------------

    /// Square preview of the selection's cover, with an info line and
    /// buttons. Click the box to add/replace, right-click for all options,
    /// or drop an image file anywhere on the window.
    fn cover_box(&mut self, ui: &mut egui::Ui) {
        let side = ui.available_width().min(240.0);
        let (rect, resp) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::click());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);

        // Message for every state except an actual image.
        let message = match &self.cover_view {
            CoverView::Image(img) => {
                // Fit the image inside the square, keeping its aspect ratio.
                let tex = img.texture.size_vec2();
                let scale = (rect.width() / tex.x).min(rect.height() / tex.y);
                let fitted = egui::Rect::from_center_size(rect.center(), tex * scale);
                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                painter.image(img.texture.id(), fitted, uv, egui::Color32::WHITE);
                None
            }
            CoverView::NoSelection => Some("No file selected".to_string()),
            CoverView::NoCover => Some("No cover\n\nClick or drop an image".to_string()),
            CoverView::Varies { .. } => Some("Cover varies".to_string()),
            CoverView::WillBeRemoved => Some("Cover will be removed\n(press Save)".to_string()),
            CoverView::Error(e) => Some(e.clone()),
        };
        if let Some(text) = message {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                text,
                egui::FontId::proportional(13.0),
                ui.visuals().weak_text_color(),
            );
        }

        let resp = resp.on_hover_text("Click to add/replace the cover. Right-click for more.");
        if resp.clicked() {
            self.pick_cover_file();
        }
        resp.context_menu(|ui| self.cover_menu_items(ui));

        // Info line under the box.
        let n = self.selected.len();
        let info = match &self.cover_view {
            CoverView::Image(img) => {
                let mut s = format!(
                    "{} {}×{}, {}",
                    img.format.map_or("?", CoverFormat::label),
                    img.width,
                    img.height,
                    cover::human_size(img.data.len())
                );
                if img.unsaved {
                    s.push_str("  (unsaved)");
                } else if n > 1 {
                    s.push_str("  - cover in all files");
                }
                s
            }
            CoverView::Varies { with_cover } => match with_cover {
                1 => "Cover in 1 file".to_string(),
                c if *c == n => "Different covers in all files".to_string(),
                c => format!("Cover in {c} of {n} files"),
            },
            _ => String::new(),
        };
        if !info.is_empty() {
            ui.label(RichText::new(info).small());
        }

        ui.horizontal_wrapped(|ui| {
            let has_image = matches!(self.cover_view, CoverView::Image(_));
            if ui.small_button("Add / Replace...").clicked() {
                self.pick_cover_file();
            }
            if ui.small_button("Remove").clicked() {
                self.remove_cover_pending();
            }
            if ui
                .add_enabled(has_image, Button::new("Extract...").small())
                .clicked()
            {
                self.extract_cover();
            }
            // (Wrapping the menu button in `add_enabled_ui` would give it a
            // squeezed child layout, so draw a disabled stand-in instead.)
            if has_image {
                ui.menu_button(RichText::new("Adjust ▾").small(), |ui| {
                    adjust_size_items(ui, |px| self.adjust_pending_cover(px));
                });
            } else {
                ui.add_enabled(false, Button::new("Adjust ▾").small());
            }
        });
    }

    /// Entries shared by the cover box's right-click menu and the menu bar.
    fn cover_menu_items(&mut self, ui: &mut egui::Ui) {
        let has_image = matches!(self.cover_view, CoverView::Image(_));
        if menu_item(ui, "Add / Replace cover...", "Ctrl+Alt+A") {
            self.pick_cover_file();
        }
        if menu_item(ui, "Remove cover", "") {
            self.remove_cover_pending();
        }
        if ui
            .add_enabled(has_image, Button::new("Extract cover..."))
            .clicked()
        {
            ui.close();
            self.extract_cover();
        }
        ui.add_enabled_ui(has_image, |ui| {
            ui.menu_button("Adjust cover", |ui| {
                adjust_size_items(ui, |px| self.adjust_pending_cover(px));
            });
        });
        ui.label(
            RichText::new("Changes above are written on Save (Ctrl+S).")
                .weak()
                .small(),
        );
    }

    // -----------------------------------------------------------------------
    // File List
    // -----------------------------------------------------------------------

    pub(crate) fn file_list(&mut self, ui: &mut egui::Ui) {
        egui::CentralPanel::default().show(ui, |ui| {
            if self.files.is_empty() && !self.is_loading() {
                ui.centered_and_justified(|ui| {
                    ui.label(
                        RichText::new("Drop folders or audio files here,\nor use File > Change directory (Ctrl+D).")
                            .weak()
                            .size(16.0),
                    );
                });
                return;
            }

            let columns: Vec<Column> = Column::ALL
                .into_iter()
                .filter(|c| !self.settings.hidden_columns.contains(c))
                .collect();
            if columns.is_empty() {
                ui.label("All columns are hidden (View > Columns).");
                return;
            }
            // Row height follows the font size, so it scales with zoom too.
            let row_height = ui.text_style_height(&egui::TextStyle::Body) + 6.0;
            let error_color = ui.visuals().error_fg_color;

            // Interactions are recorded here and applied after drawing,
            // because the table closures borrow `self` immutably.
            let mut clicked_row: Option<usize> = None;
            let mut clicked_header: Option<Column> = None;

            let mut table = TableBuilder::new(ui)
                .id_salt("file_list")
                .striped(true)
                .resizable(true)
                .sense(egui::Sense::click())
                .cell_layout(Layout::left_to_right(Align::Center));
            if let Some(row) = self.scroll_to.take() {
                table = table.scroll_to_row(row, None);
            }
            for (i, col) in columns.iter().enumerate() {
                let c = if i + 1 == columns.len() {
                    TableColumn::remainder()
                } else {
                    TableColumn::initial(col.initial_width())
                };
                table = table.column(c.at_least(30.0).clip(true).resizable(true));
            }

            let sort = self.sort;
            let files = &self.files;
            let visible = &self.visible;
            let selected = &self.selected;

            table
                .header(row_height, |mut header| {
                    for col in &columns {
                        header.col(|ui| {
                            let arrow = match sort {
                                Some((c, true)) if c == *col => " ⏶",
                                Some((c, false)) if c == *col => " ⏷",
                                _ => "",
                            };
                            let text = RichText::new(format!("{}{arrow}", col.label())).strong();
                            if ui.add(Button::new(text).frame(false)).clicked() {
                                clicked_header = Some(*col);
                            }
                        });
                    }
                })
                .body(|body| {
                    body.rows(row_height, visible.len(), |mut row| {
                        let pos = row.index();
                        let file = &files[visible[pos]];
                        row.set_selected(selected.contains(&visible[pos]));
                        for col in &columns {
                            row.col(|ui| {
                                let mut text = RichText::new(col.text(file));
                                if file.error.is_some() {
                                    text = text.color(error_color);
                                }
                                let label = egui::Label::new(text).truncate().selectable(false);
                                let resp = ui.add(label);
                                if let (Column::Filename, Some(err)) = (col, &file.error) {
                                    resp.on_hover_text(err);
                                }
                            });
                        }
                        if row.response().clicked() {
                            clicked_row = Some(pos);
                        }
                    });
                });

            if let Some(col) = clicked_header {
                self.toggle_sort(col);
            }
            if let Some(pos) = clicked_row {
                let mods = ui.input(|i| i.modifiers);
                self.click_row(pos, mods);
            }
        });
    }
}

/// Size choices for "Adjust cover" (Mp3tag: "Scale proportionally" with a
/// "max. size"). Calls `apply` with the chosen longest side in pixels.
fn adjust_size_items(ui: &mut egui::Ui, mut apply: impl FnMut(u32)) {
    for px in [500u32, 800, 1000, 1200] {
        if ui.button(format!("Max {px}×{px} px (JPEG)")).clicked() {
            ui.close();
            apply(px);
        }
    }
}

/// A menu entry with a right-aligned shortcut hint. Closes the menu when
/// clicked and returns `true`.
fn menu_item(ui: &mut egui::Ui, text: &str, shortcut: &str) -> bool {
    let clicked = ui.add(Button::new(text).shortcut_text(shortcut)).clicked();
    if clicked {
        ui.close();
    }
    clicked
}
