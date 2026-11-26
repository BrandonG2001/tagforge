//! Application state and the operations behind every menu item.
//!
//! The UI drawing code lives in `views.rs` (main window) and `dialogs.rs`
//! (pop-up windows). This file holds the *state* and the *logic* so that
//! drawing code stays simple: views read state and call methods here.
//!
//! RE notes - the main window layout mirrors Mp3tag's:
//! * menu bar: File / Edit / Convert / Actions / View / Help (`_C_MNU_FILE`,
//!   `_C_MNU_EDIT`, `_C_MNU_CON`, `_C_MNU_ACTIONS`, `_C_MNU_VIEW`, `_C_HELP`
//!   in English.lng),
//! * toolbar under the menu,
//! * Tag Panel docked on the left (`_C_MNU_VIEW_ID3` "Tag panel\tCtrl+Q"),
//! * File List filling the rest,
//! * status bar at the bottom.
//!
//! Keyboard shortcuts are taken from the same language file (e.g.
//! "Save tag\tCtrl+S", "Change directory...\tCtrl+D", "Refresh\tF5").

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

// `anyhow::Context` adds `.context()` / `.with_context()` to any `Result`,
// wrapping the error with a message such as the file name. `{e:#}` then
// prints the whole chain: "song.mp3: file format does not support tags".
use anyhow::{Context, anyhow};
use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::actions::ActionGroup;
use crate::convert::{self, FilenamePattern};
use crate::cover::{self, CoverEdit, CoverFormat};
use crate::export::Template;
use crate::filter::Filter;
use crate::model::{AudioFile, Field};
use crate::numbering::{self, NumberingOptions};
use crate::script::leading_int;
use crate::tag_io;
use crate::theme::ColorTheme;
use crate::undo::{self, History};
use crate::zoom::Zoom;

/// Shown in the Tag Panel when the selected files have different values.
/// Leaving a field at this text means "don't change this field".
pub const KEEP: &str = "< keep >";

/// JPEG quality used by "Adjust cover" (Mp3tag's "High" setting is similar).
const ADJUST_QUALITY: u8 = 90;

/// Longest side, in pixels, of the cover texture shown in the Tag Panel.
/// (The original image is kept untouched; this only limits GPU memory.)
const COVER_PREVIEW_PX: u32 = 512;

// ---------------------------------------------------------------------------
// Cover preview state
// ---------------------------------------------------------------------------

/// What the Tag Panel's cover box shows for the current selection.
pub enum CoverView {
    NoSelection,
    NoCover,
    /// Selected files have different covers, or only some have one.
    Varies {
        with_cover: usize,
    },
    /// One cover shared by all selected files (or a pending new one).
    Image(CoverImage),
    /// "Remove cover" was chosen but not saved yet.
    WillBeRemoved,
    Error(String),
}

/// A decoded cover ready to draw.
pub struct CoverImage {
    /// GPU texture with the (down-scaled) image.
    pub texture: egui::TextureHandle,
    /// Original image bytes (for Extract and Adjust).
    pub data: Arc<Vec<u8>>,
    /// Original pixel size.
    pub width: u32,
    pub height: u32,
    pub format: Option<CoverFormat>,
    /// `true` for a pending (not yet saved) cover.
    pub unsaved: bool,
}

impl CoverView {
    /// Decode `data` and upload it as a texture.
    fn image(ctx: &egui::Context, data: Arc<Vec<u8>>, unsaved: bool) -> CoverView {
        match cover::decode_for_display(&data, COVER_PREVIEW_PX) {
            Ok((w, h, rgba)) => {
                let pixels =
                    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                let texture = ctx.load_texture("cover_art", pixels, egui::TextureOptions::LINEAR);
                let (width, height) = cover::dimensions(&data).unwrap_or((w, h));
                CoverView::Image(CoverImage {
                    texture,
                    format: CoverFormat::detect(&data),
                    data,
                    width,
                    height,
                    unsaved,
                })
            }
            Err(e) => CoverView::Error(format!("Cannot display cover: {e}")),
        }
    }
}

// ---------------------------------------------------------------------------
// File List columns
// ---------------------------------------------------------------------------

/// Columns of the File List.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Column {
    Filename,
    Title,
    Artist,
    Album,
    Track,
    Year,
    Genre,
    AlbumArtist,
    Comment,
    Length,
    Bitrate,
    /// Embedded cover art summary, e.g. "JPEG 84 KB".
    Cover,
    Tag,
    Path,
}

impl Column {
    pub const ALL: [Column; 14] = [
        Column::Filename,
        Column::Title,
        Column::Artist,
        Column::Album,
        Column::Track,
        Column::Year,
        Column::Genre,
        Column::AlbumArtist,
        Column::Comment,
        Column::Length,
        Column::Bitrate,
        Column::Cover,
        Column::Tag,
        Column::Path,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Column::Filename => "Filename",
            Column::Title => "Title",
            Column::Artist => "Artist",
            Column::Album => "Album",
            Column::Track => "Track",
            Column::Year => "Year",
            Column::Genre => "Genre",
            Column::AlbumArtist => "Album Artist",
            Column::Comment => "Comment",
            Column::Length => "Length",
            Column::Bitrate => "Bitrate",
            Column::Cover => "Cover",
            Column::Tag => "Tag",
            Column::Path => "Path",
        }
    }

    /// Starting width in points (the user can resize columns).
    pub fn initial_width(self) -> f32 {
        match self {
            Column::Filename => 220.0,
            Column::Title | Column::Artist | Column::Album => 160.0,
            Column::AlbumArtist | Column::Comment => 120.0,
            Column::Path => 260.0,
            Column::Genre => 90.0,
            Column::Tag => 90.0,
            Column::Cover => 100.0,
            Column::Track | Column::Year | Column::Length | Column::Bitrate => 55.0,
        }
    }

    /// Text shown in the cell for `file`.
    pub fn text(self, file: &AudioFile) -> String {
        match self {
            Column::Filename => file.filename_ext(),
            Column::Title => file.get(Field::Title).to_string(),
            Column::Artist => file.get(Field::Artist).to_string(),
            Column::Album => file.get(Field::Album).to_string(),
            Column::Track => file.get(Field::Track).to_string(),
            Column::Year => file.get(Field::Year).to_string(),
            Column::Genre => file.get(Field::Genre).to_string(),
            Column::AlbumArtist => file.get(Field::AlbumArtist).to_string(),
            Column::Comment => file.get(Field::Comment).replace(['\r', '\n'], " "),
            Column::Length => file.length_string(),
            Column::Bitrate => file.bitrate_kbps.map(|b| b.to_string()).unwrap_or_default(),
            Column::Cover => file.cover_text(),
            Column::Tag => file.tag_types.clone(),
            Column::Path => file.folder_path(),
        }
    }

    /// Ordering used when sorting by this column. Numeric columns compare
    /// numerically ("2" < "10"); text compares case-insensitively.
    pub fn compare(self, a: &AudioFile, b: &AudioFile) -> std::cmp::Ordering {
        let primary = match self {
            Column::Track | Column::Year => {
                leading_int(&self.text(a)).cmp(&leading_int(&self.text(b)))
            }
            Column::Length => a.duration_secs.cmp(&b.duration_secs),
            Column::Bitrate => a.bitrate_kbps.cmp(&b.bitrate_kbps),
            // Files without a cover first, then by cover size.
            Column::Cover => {
                let size = |f: &AudioFile| f.cover.as_ref().map(|c| c.bytes);
                size(a).cmp(&size(b))
            }
            _ => self
                .text(a)
                .to_lowercase()
                .cmp(&self.text(b).to_lowercase()),
        };
        // Tie-break on path so the order is stable and predictable.
        primary.then_with(|| a.path.cmp(&b.path))
    }
}

// ---------------------------------------------------------------------------
// Persisted settings
// ---------------------------------------------------------------------------

/// Everything that survives a restart. Stored by eframe in its app-data
/// folder (`%APPDATA%\tagforge` on Windows).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Main-window zoom level (the new feature).
    pub zoom: Zoom,
    /// Colour theme (View > Theme). Older settings files without it load
    /// as Dark thanks to `#[serde(default)]` on the struct.
    pub theme: ColorTheme,
    /// Last folder picked in a dialog (Change *or* Add directory); used as
    /// the start folder for the next folder dialog.
    pub last_dir: Option<PathBuf>,
    /// Folder shown in the File List when the app was last used (set by
    /// Change directory / command line, not by Add directory).
    pub last_opened_dir: Option<PathBuf>,
    /// Re-open `last_opened_dir` on start-up (File menu toggle).
    pub reopen_last_dir: bool,
    /// Include sub-folders when opening a folder.
    pub recursive: bool,
    pub tag_to_filename_format: String,
    pub filename_to_tag_format: String,
    /// Target field key for Tag -> Tag (e.g. "albumartist").
    pub tag_to_tag_field: String,
    pub tag_to_tag_format: String,
    /// Folder with `*.mta` action groups.
    pub actions_dir: PathBuf,
    /// Folder with `*.mte` export templates.
    pub export_dir: PathBuf,
    pub show_tag_panel: bool,
    pub hidden_columns: Vec<Column>,
    /// Options of the Auto-numbering wizard.
    pub numbering: NumberingOptions,
    /// Field choices and cover size for MusicBrainz lookups.
    pub lookup: crate::musicbrainz::LookupOptions,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            zoom: Zoom::default(),
            theme: ColorTheme::default(),
            last_dir: None,
            last_opened_dir: None,
            reopen_last_dir: true,
            recursive: true,
            tag_to_filename_format: "%artist% - %title%".into(),
            filename_to_tag_format: "%artist% - %title%".into(),
            tag_to_tag_field: Field::AlbumArtist.key().into(),
            tag_to_tag_format: "$if2(%albumartist%,%artist%)".into(),
            actions_dir: default_data_dir("actions"),
            export_dir: default_data_dir("export"),
            show_tag_panel: true,
            hidden_columns: vec![Column::Comment, Column::Path],
            numbering: NumberingOptions::default(),
            lookup: crate::musicbrainz::LookupOptions::default(),
        }
    }
}

/// Locate the bundled `data/<sub>` folder: next to the executable for an
/// installed build, otherwise relative to the working directory (which is
/// the project root under `cargo run`).
fn default_data_dir(sub: &str) -> PathBuf {
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf))
    {
        let p = dir.join("data").join(sub);
        if p.is_dir() {
            return p;
        }
    }
    std::env::current_dir()
        .unwrap_or_default()
        .join("data")
        .join(sub)
}

// ---------------------------------------------------------------------------
// Dialogs, background loading, Tag Panel state
// ---------------------------------------------------------------------------

/// Which pop-up window is open (at most one at a time).
pub enum Dialog {
    TagToFilename,
    FilenameToTag,
    TagToTag,
    /// Actions: index of the highlighted `.mta` file in the list.
    Actions {
        selected: Option<usize>,
    },
    /// Export: highlighted template and "selected files only" option.
    Export {
        selected: Option<usize>,
        only_selected: bool,
    },
    ConfirmRemoveTags,
    /// Tools > Auto-numbering wizard (Ctrl+K).
    AutoNumber,
    /// Tag Sources > MusicBrainz (boxed: the state is fairly large).
    Lookup(Box<crate::tag_sources::LookupDialog>),
    /// "Do you want to save the changes?" - `then` runs after Save/Don't save.
    Unsaved {
        then: Option<Deferred>,
    },
    About,
}

/// Messages from the background loader thread.
enum LoadMsg {
    File(AudioFile),
    Done,
}

/// In-progress background load.
struct Loading {
    rx: Receiver<LoadMsg>,
    /// Paths already in the list (to skip duplicates when appending).
    known: HashSet<PathBuf>,
    count: usize,
}

/// Editable values shown in the Tag Panel for the current selection.
#[derive(Default)]
pub struct TagPanel {
    pub values: BTreeMap<Field, String>,
    /// File name without extension (only editable for a single file).
    pub filename: String,
    /// The selection these values were loaded for. `None` forces a reload.
    loaded_for: Option<Vec<usize>>,
    /// Values as loaded from the files, to detect real edits.
    original_values: BTreeMap<Field, String>,
    original_filename: String,
    /// File List anchor row when the values were loaded (restored if the
    /// user cancels a selection change).
    anchor: Option<usize>,
    /// Cover change made in the panel, applied to the selection on Save.
    pub cover_edit: Option<CoverEdit>,
}

impl TagPanel {
    /// Does the panel hold changes that are not written to the files yet?
    /// Compares against the loaded values, so typing something and deleting
    /// it again does not count as a change.
    pub fn is_modified(&self) -> bool {
        self.cover_edit.is_some()
            || self.filename != self.original_filename
            || self.values.iter().any(|(field, v)| {
                self.original_values
                    .get(field)
                    .map_or(!v.is_empty(), |o| o != v)
            })
    }

    /// "Don't save": put the loaded values back.
    fn discard(&mut self) {
        self.values = self.original_values.clone();
        self.filename = self.original_filename.clone();
        self.cover_edit = None;
    }

    /// After saving: what is shown now *is* what's on disk.
    fn mark_clean(&mut self) {
        self.original_values = self.values.clone();
        self.original_filename = self.filename.clone();
        self.cover_edit = None;
    }
}

/// An action postponed by the "unsaved changes" prompt. It runs after the
/// user chose Save or Don't save (and is dropped on Cancel).
pub type Deferred = Box<dyn FnOnce(&mut TagForgeApp, &egui::Context)>;

// ---------------------------------------------------------------------------
// The application
// ---------------------------------------------------------------------------

pub struct TagForgeApp {
    /// All files in the list (order of loading). Other structures refer to
    /// files by their index in this vector.
    pub(crate) files: Vec<AudioFile>,
    /// Indices into `files` that pass the filter, in display (sort) order.
    pub(crate) visible: Vec<usize>,
    /// Selected indices into `files`.
    pub(crate) selected: BTreeSet<usize>,
    /// Row position (in `visible`) where the last plain/ctrl click happened,
    /// used as the start of a Shift+click range.
    pub(crate) anchor: Option<usize>,
    /// Row the File List should scroll to on the next frame.
    pub(crate) scroll_to: Option<usize>,
    /// Current sort column and direction (`true` = ascending).
    pub(crate) sort: Option<(Column, bool)>,
    pub(crate) filter_text: String,
    /// Ask the filter box to grab keyboard focus (F3).
    pub(crate) focus_filter: bool,
    pub(crate) panel: TagPanel,
    /// Cover box contents for the current selection.
    pub(crate) cover_view: CoverView,
    /// Set when `cover_view` must be rebuilt (selection/pending cover changed).
    cover_view_stale: bool,
    pub(crate) settings: Settings,
    pub(crate) dialog: Option<Dialog>,
    /// One-line message in the status bar.
    pub(crate) status: String,
    /// Errors from the last operation, shown in a closable window.
    pub(crate) errors: Vec<anyhow::Error>,
    loading: Option<Loading>,
    /// Folder currently shown (for the window title and Refresh).
    pub(crate) current_dir: Option<PathBuf>,
    /// Undo / redo stacks (Ctrl+Z / Ctrl+Y).
    pub(crate) history: History,
    /// Set once the user confirmed closing despite unsaved changes.
    allow_close: bool,
}

impl TagForgeApp {
    /// Called once by eframe at start-up.
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Restore persisted settings (zoom level, formats, folders...).
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, eframe::APP_KEY))
            .unwrap_or_default();

        // egui has built-in Ctrl+/- zoom handling. We turn it off and do it
        // ourselves (zoom.rs) so the level is clamped, shown in the status
        // bar and saved with the rest of the settings.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        settings.zoom.apply(&cc.egui_ctx);
        settings.theme.apply(&cc.egui_ctx);

        let mut app = TagForgeApp {
            files: Vec::new(),
            visible: Vec::new(),
            selected: BTreeSet::new(),
            anchor: None,
            scroll_to: None,
            sort: None,
            filter_text: String::new(),
            focus_filter: false,
            panel: TagPanel::default(),
            cover_view: CoverView::NoSelection,
            cover_view_stale: false,
            settings,
            dialog: None,
            status: "Open a folder with File > Change directory (Ctrl+D) or drop files here."
                .into(),
            errors: Vec::new(),
            loading: None,
            current_dir: None,
            history: History::default(),
            allow_close: false,
        };

        // `tagforge <folder or file>...` opens those paths on start-up
        // (similar to Mp3tag's `/fp:<path>` command-line switch).
        // Command-line paths win over re-opening the last folder.
        let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
        match args.as_slice() {
            [dir] if dir.is_dir() => app.open_folder(dir.clone(), &cc.egui_ctx),
            [] => {
                // Re-open the folder from last time, if enabled and it still
                // exists (it may have been renamed, deleted, or be on a drive
                // that isn't connected right now).
                if app.settings.reopen_last_dir
                    && let Some(dir) = app.settings.last_opened_dir.clone()
                {
                    if dir.is_dir() {
                        app.open_folder(dir, &cc.egui_ctx);
                    } else {
                        app.status = format!(
                            "Last folder {} no longer exists - use File > Change directory.",
                            dir.display()
                        );
                    }
                }
            }
            _ => app.start_loading(args, false, &cc.egui_ctx),
        }
        app
    }

    /// Show `dir` in the File List (replacing the current list), remember it
    /// for the next start-up and put it in the window title.
    pub(crate) fn open_folder(&mut self, dir: PathBuf, ctx: &egui::Context) {
        self.current_dir = Some(dir.clone());
        self.settings.last_opened_dir = Some(dir.clone());
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(format!(
            "tagforge - {}",
            dir.display()
        )));
        self.start_loading(vec![dir], false, ctx);
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.loading.is_some()
    }

    pub(crate) fn loaded_count(&self) -> usize {
        self.loading.as_ref().map_or(0, |l| l.count)
    }

    // -----------------------------------------------------------------------
    // Loading
    // -----------------------------------------------------------------------

    // -----------------------------------------------------------------------
    // Unsaved Tag Panel changes
    // -----------------------------------------------------------------------

    /// Show the "Do you want to save the changes?" prompt; `then` runs after
    /// the user picks Save or Don't save.
    fn ask_unsaved(&mut self, then: Deferred) {
        self.dialog = Some(Dialog::Unsaved { then: Some(then) });
    }

    /// Guard for operations that would overwrite or throw away Tag Panel
    /// edits. Returns `true` if the operation must stop *now* because the
    /// prompt was shown; `retry` re-runs it once the user has decided.
    ///
    /// Typical use at the top of an operation:
    /// `if self.defer_if_unsaved(|app, ctx| app.refresh(ctx)) { return; }`
    /// After Save/Don't save the panel is clean, so the retry goes through.
    pub(crate) fn defer_if_unsaved(
        &mut self,
        retry: impl FnOnce(&mut TagForgeApp, &egui::Context) + 'static,
    ) -> bool {
        if !self.panel.is_modified() {
            return false;
        }
        self.ask_unsaved(Box::new(retry));
        true
    }

    /// Open a dialog that operates on the selection, asking about unsaved
    /// Tag Panel edits first.
    pub(crate) fn open_dialog(&mut self, dialog: Dialog) {
        if self.panel.is_modified() {
            self.ask_unsaved(Box::new(move |app, _| app.dialog = Some(dialog)));
        } else {
            self.dialog = Some(dialog);
        }
    }

    /// Prompt answered: save or discard, then run the postponed action.
    pub(crate) fn resolve_unsaved(
        &mut self,
        save: bool,
        then: Option<Deferred>,
        ctx: &egui::Context,
    ) {
        if save {
            self.save_panel();
        } else {
            self.panel.discard();
            self.cover_view_stale = true;
        }
        if let Some(then) = then {
            then(self, ctx);
        }
    }

    /// The window's close button: ask first if there are unsaved edits.
    fn handle_close_request(&mut self, ctx: &egui::Context) {
        let requested = ctx.input(|i| i.viewport().close_requested());
        if requested && !self.allow_close && self.panel.is_modified() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.ask_unsaved(Box::new(|app, ctx| {
                app.allow_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }));
        }
    }

    // -----------------------------------------------------------------------
    // Undo / Redo
    // -----------------------------------------------------------------------

    /// Edit > Undo (Ctrl+Z).
    pub(crate) fn undo(&mut self, ctx: &egui::Context) {
        if self.defer_if_unsaved(|app, ctx| app.undo(ctx)) {
            return;
        }
        let Some(entry) = self.history.pop_undo() else {
            self.status = "Nothing to undo.".into();
            return;
        };
        let label = entry.label.clone();
        let applied = undo::apply(entry);
        self.after_restore(&applied.moved);
        self.history.push_redo(applied.inverse);
        self.finish(
            &format!("Undo \"{label}\":"),
            applied.moved.len(),
            applied.errors,
        );
        ctx.request_repaint();
    }

    /// Edit > Redo (Ctrl+Y).
    pub(crate) fn redo(&mut self, ctx: &egui::Context) {
        if self.defer_if_unsaved(|app, ctx| app.redo(ctx)) {
            return;
        }
        let Some(entry) = self.history.pop_redo() else {
            self.status = "Nothing to redo.".into();
            return;
        };
        let label = entry.label.clone();
        let applied = undo::apply(entry);
        self.after_restore(&applied.moved);
        self.history.push_undo(applied.inverse);
        self.finish(
            &format!("Redo \"{label}\":"),
            applied.moved.len(),
            applied.errors,
        );
        ctx.request_repaint();
    }

    /// Refresh the File List rows of files restored by undo/redo (they may
    /// have been renamed back, so look them up by their old path).
    fn after_restore(&mut self, moved: &[(PathBuf, PathBuf)]) {
        let index: HashMap<PathBuf, usize> = self
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.clone(), i))
            .collect();
        for (old, new) in moved {
            if let Some(&i) = index.get(old) {
                self.files[i] = tag_io::read_file(new);
            }
        }
    }

    // -----------------------------------------------------------------------
    // Auto-numbering
    // -----------------------------------------------------------------------

    /// Tools > Auto-numbering wizard: write track (and disc) numbers to the
    /// selection in File List order, using `settings.numbering`.
    pub(crate) fn apply_auto_number(&mut self) {
        let sel = self.selected_in_order();
        let paths: Vec<&Path> = sel.iter().map(|&i| self.files[i].path.as_path()).collect();
        let numbers = numbering::assign(&paths, &self.settings.numbering);
        let pending = History::begin(&self.files, &sel, "Auto-numbering", false);
        for (&i, n) in sel.iter().zip(numbers) {
            self.files[i].set(Field::Track, n.track);
            if let Some(disc) = n.disc {
                self.files[i].set(Field::Disc, disc);
            }
        }
        let mut errors = Vec::new();
        let written = self.write_files(&sel, &mut errors);
        self.history.commit(&self.files, pending);
        self.finish("Numbered", written, errors);
    }

    // -----------------------------------------------------------------------
    // Loading
    // -----------------------------------------------------------------------

    /// File > Change directory (replace = true) / Add directory (false).
    pub(crate) fn pick_directory(&mut self, ctx: &egui::Context, replace: bool) {
        // Replacing the list would drop unsaved Tag Panel edits.
        if replace && self.defer_if_unsaved(move |app, ctx| app.pick_directory(ctx, replace)) {
            return;
        }
        let mut dialog = rfd::FileDialog::new();
        if let Some(dir) = &self.settings.last_dir {
            dialog = dialog.set_directory(dir);
        }
        if let Some(dir) = dialog.pick_folder() {
            self.settings.last_dir = Some(dir.clone());
            if replace {
                self.open_folder(dir, ctx);
            } else {
                self.start_loading(vec![dir], true, ctx);
            }
        }
    }

    /// Load folders and/or files on a background thread so the UI stays
    /// responsive for large libraries. Results arrive in [`Self::poll_loading`].
    pub(crate) fn start_loading(&mut self, paths: Vec<PathBuf>, append: bool, ctx: &egui::Context) {
        if !append {
            self.files.clear();
            self.visible.clear();
            self.selected.clear();
            self.panel.loaded_for = None;
        }
        let known: HashSet<PathBuf> = self.files.iter().map(|f| f.path.clone()).collect();
        let recursive = self.settings.recursive;
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let mut sent = 0usize;
            // Send one file; returns false if the UI dropped the receiver
            // (e.g. the user started another load), which ends the thread.
            let mut send = |path: &Path| -> bool {
                let ok = tx.send(LoadMsg::File(tag_io::read_file(path))).is_ok();
                sent += 1;
                if sent.is_multiple_of(64) {
                    ctx.request_repaint(); // wake the UI to show progress
                }
                ok
            };
            for p in paths {
                if p.is_dir() {
                    for f in tag_io::scan_directory(&p, recursive) {
                        if !send(&f) {
                            return;
                        }
                    }
                } else if tag_io::is_supported(&p) && !send(&p) {
                    return;
                }
            }
            let _ = tx.send(LoadMsg::Done);
            ctx.request_repaint();
        });

        self.loading = Some(Loading {
            rx,
            known,
            count: 0,
        });
        self.status = "Reading files...".into();
    }

    /// Move files from the loader thread into the list. Called every frame.
    pub(crate) fn poll_loading(&mut self, ctx: &egui::Context) {
        let Some(loading) = &mut self.loading else {
            return;
        };
        let mut done = false;
        // Cap the work per frame so the UI keeps repainting smoothly.
        for _ in 0..2000 {
            match loading.rx.try_recv() {
                Ok(LoadMsg::File(f)) => {
                    if loading.known.insert(f.path.clone()) {
                        self.files.push(f);
                        loading.count += 1;
                    }
                }
                Ok(LoadMsg::Done) | Err(TryRecvError::Disconnected) => {
                    done = true;
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
        if done {
            let n = loading.count;
            self.loading = None;
            let broken = self.files.iter().filter(|f| f.error.is_some()).count();
            self.status = if broken > 0 {
                format!("Loaded {n} file(s); {broken} could not be read (shown in red).")
            } else {
                format!("Loaded {n} file(s).")
            };
        } else {
            ctx.request_repaint();
        }
        self.refresh_view();
    }

    /// View > Refresh (F5): re-read every listed file from disk.
    pub(crate) fn refresh(&mut self, ctx: &egui::Context) {
        if self.defer_if_unsaved(|app, ctx| app.refresh(ctx)) {
            return;
        }
        let paths: Vec<PathBuf> = match &self.current_dir {
            Some(dir) => vec![dir.clone()],
            None => self.files.iter().map(|f| f.path.clone()).collect(),
        };
        self.start_loading(paths, false, ctx);
    }

    // -----------------------------------------------------------------------
    // View: filter, sort, selection
    // -----------------------------------------------------------------------

    /// Recompute `visible` from the filter and sort settings.
    pub(crate) fn refresh_view(&mut self) {
        let filter = Filter::parse(&self.filter_text);
        let mut v: Vec<usize> = (0..self.files.len())
            .filter(|&i| filter.matches(&self.files[i]))
            .collect();
        if let Some((col, asc)) = self.sort {
            let files = &self.files;
            v.sort_by(|&a, &b| {
                let o = col.compare(&files[a], &files[b]);
                if asc { o } else { o.reverse() }
            });
        }
        // Never keep hidden files selected - operations would otherwise
        // silently touch files the user can't see.
        let shown: HashSet<usize> = v.iter().copied().collect();
        self.selected.retain(|i| shown.contains(i));
        if self.anchor.is_some_and(|a| a >= v.len()) {
            self.anchor = None;
        }
        self.visible = v;
    }

    /// Clicking a column header: sort ascending, click again for descending.
    pub(crate) fn toggle_sort(&mut self, col: Column) {
        self.sort = match self.sort {
            Some((c, asc)) if c == col => Some((col, !asc)),
            _ => Some((col, true)),
        };
        self.anchor = None;
        self.refresh_view();
    }

    /// Selected file indices in display order.
    pub(crate) fn selected_in_order(&self) -> Vec<usize> {
        self.visible
            .iter()
            .copied()
            .filter(|i| self.selected.contains(i))
            .collect()
    }

    /// Mouse click on File List row `pos` (position in `visible`), with
    /// Windows Explorer style Ctrl/Shift behaviour.
    pub(crate) fn click_row(&mut self, pos: usize, mods: egui::Modifiers) {
        let Some(&idx) = self.visible.get(pos) else {
            return;
        };
        if mods.shift
            && let Some(anchor) = self.anchor
        {
            if !mods.command {
                self.selected.clear();
            }
            let (lo, hi) = (anchor.min(pos), anchor.max(pos));
            self.selected.extend(&self.visible[lo..=hi]);
            return;
        }
        if mods.command {
            if !self.selected.remove(&idx) {
                self.selected.insert(idx);
            }
        } else {
            self.selected.clear();
            self.selected.insert(idx);
        }
        self.anchor = Some(pos);
    }

    /// Arrow-key navigation: move the single selection by `delta` rows.
    pub(crate) fn move_selection(&mut self, delta: isize) {
        if self.visible.is_empty() {
            return;
        }
        let current = self.anchor.unwrap_or(0) as isize;
        let pos = (current + delta).clamp(0, self.visible.len() as isize - 1) as usize;
        self.selected.clear();
        self.selected.insert(self.visible[pos]);
        self.anchor = Some(pos);
        self.scroll_to = Some(pos);
    }

    pub(crate) fn select_all(&mut self) {
        self.selected = self.visible.iter().copied().collect();
    }

    /// Edit > Invert selection (Ctrl+Shift+A).
    pub(crate) fn invert_selection(&mut self) {
        self.selected = self
            .visible
            .iter()
            .copied()
            .filter(|i| !self.selected.contains(i))
            .collect();
    }

    /// File > Remove (Del): take files out of the list (not off the disk).
    pub(crate) fn remove_selected_from_list(&mut self) {
        // Indices shift after removal, so pending edits must be resolved first.
        if self.defer_if_unsaved(|app, _| app.remove_selected_from_list()) {
            return;
        }
        let sel = std::mem::take(&mut self.selected);
        let old = std::mem::take(&mut self.files);
        self.files = old
            .into_iter()
            .enumerate()
            .filter(|(i, _)| !sel.contains(i))
            .map(|(_, f)| f)
            .collect();
        self.anchor = None;
        self.panel.loaded_for = None;
        self.status = format!("Removed {} file(s) from the list.", sel.len());
        self.refresh_view();
    }

    // -----------------------------------------------------------------------
    // Tag Panel
    // -----------------------------------------------------------------------

    /// Re-populate the Tag Panel when the selection changed. Fields that
    /// differ between selected files show [`KEEP`].
    ///
    /// If the selection changed while the panel has unsaved edits, the old
    /// selection is put back and the user is asked first; the new selection
    /// is applied after Save / Don't save, or dropped on Cancel.
    pub(crate) fn reload_panel_if_needed(&mut self) {
        let sel = self.selected_in_order();
        if self.panel.loaded_for.as_ref() == Some(&sel) {
            return;
        }
        if let Some(old) = self.panel.loaded_for.clone()
            && self.panel.is_modified()
            && old.iter().all(|&i| i < self.files.len())
        {
            // However the selection changed (click, keys, filter...), undo it
            // for now and remember the new one.
            let new_selection = std::mem::replace(&mut self.selected, old.into_iter().collect());
            let new_anchor = std::mem::replace(&mut self.anchor, self.panel.anchor);
            self.ask_unsaved(Box::new(move |app, _| {
                app.selected = new_selection;
                app.anchor = new_anchor;
            }));
            return;
        }
        self.panel.values.clear();
        for field in Field::ALL {
            let mut values = sel.iter().map(|&i| self.files[i].get(field));
            let shown = match values.next() {
                None => String::new(),
                Some(first) if values.all(|v| v == first) => first.to_string(),
                Some(_) => KEEP.to_string(),
            };
            self.panel.values.insert(field, shown);
        }
        self.panel.filename = match sel.as_slice() {
            [] => String::new(),
            [one] => self.files[*one].filename(),
            _ => KEEP.to_string(),
        };
        self.panel.loaded_for = Some(sel);
        self.panel.anchor = self.anchor;
        self.panel.mark_clean();
        self.cover_view_stale = true;
    }

    // -----------------------------------------------------------------------
    // Cover art (Tag Panel cover box + Cover menu)
    // -----------------------------------------------------------------------

    /// Rebuild the cover preview for the current selection. This runs only
    /// when the selection or the pending cover changes, because it may read
    /// the image from disk and upload a texture to the GPU.
    pub(crate) fn refresh_cover_view(&mut self, ctx: &egui::Context) {
        let sel = self.selected_in_order();
        self.cover_view = if sel.is_empty() {
            CoverView::NoSelection
        } else {
            match &self.panel.cover_edit {
                Some(CoverEdit::Remove) => CoverView::WillBeRemoved,
                Some(CoverEdit::Set(data)) => CoverView::image(ctx, data.clone(), true),
                None => {
                    let hashes: Vec<Option<u64>> = sel
                        .iter()
                        .map(|&i| self.files[i].cover.as_ref().map(|c| c.hash))
                        .collect();
                    let with_cover = hashes.iter().filter(|h| h.is_some()).count();
                    let all_same = hashes.windows(2).all(|w| w[0] == w[1]);
                    if with_cover == 0 {
                        CoverView::NoCover
                    } else if with_cover == sel.len() && all_same {
                        // Same cover everywhere: show it (read from the first file).
                        match tag_io::read_cover(&self.files[sel[0]].path) {
                            Ok(Some(data)) => CoverView::image(ctx, Arc::new(data), false),
                            Ok(None) => CoverView::NoCover,
                            Err(e) => CoverView::Error(e.to_string()),
                        }
                    } else {
                        // Mp3tag: "Cover varies" / "Cover in {1} files".
                        CoverView::Varies { with_cover }
                    }
                }
            }
        };
    }

    /// Set a pending cover for the selection (written on Save).
    fn set_pending_cover(&mut self, edit: CoverEdit) {
        if self.selected.is_empty() {
            self.status = "Select one or more files first.".into();
            return;
        }
        self.panel.cover_edit = Some(edit);
        self.cover_view_stale = true;
    }

    /// Add/Replace cover (Ctrl+Alt+A): pick an image file.
    pub(crate) fn pick_cover_file(&mut self) {
        if self.selected.is_empty() {
            self.status = "Select one or more files first.".into();
            return;
        }
        let mut dialog =
            rfd::FileDialog::new().add_filter("Images", &["jpg", "jpeg", "png", "gif", "bmp"]);
        if let Some(&i) = self.selected.iter().next()
            && let Some(dir) = self.files[i].path.parent()
        {
            dialog = dialog.set_directory(dir);
        }
        if let Some(path) = dialog.pick_file() {
            self.load_pending_cover(&path);
        }
    }

    /// Load an image file as the pending cover (also used for drag & drop).
    fn load_pending_cover(&mut self, path: &Path) {
        match cover::load_image_file(path) {
            Ok(data) => {
                self.set_pending_cover(CoverEdit::Set(data));
                self.status = "Cover added - press Save (Ctrl+S) to write it.".into();
            }
            Err(e) => self.status = e.to_string(),
        }
    }

    /// Remove cover: mark all pictures of the selection for removal.
    pub(crate) fn remove_cover_pending(&mut self) {
        self.set_pending_cover(CoverEdit::Remove);
        self.status = "Cover will be removed - press Save (Ctrl+S) to write.".into();
    }

    /// Adjust cover: shrink the displayed cover to `max_side` px (JPEG).
    pub(crate) fn adjust_pending_cover(&mut self, max_side: u32) {
        let CoverView::Image(img) = &self.cover_view else {
            self.status = "Adjusting needs one cover shared by all selected files.".into();
            return;
        };
        match cover::adjust(&img.data, max_side, ADJUST_QUALITY) {
            Ok(out) => {
                let (before, after) = (img.data.len(), out.len());
                self.set_pending_cover(CoverEdit::Set(Arc::new(out)));
                self.status = format!(
                    "Cover adjusted to max {max_side}px: {} -> {} (unsaved).",
                    cover::human_size(before),
                    cover::human_size(after)
                );
            }
            Err(e) => self.status = format!("Could not adjust cover: {e}"),
        }
    }

    /// Extract cover: save the displayed cover to an image file.
    pub(crate) fn extract_cover(&mut self) {
        let CoverView::Image(img) = &self.cover_view else {
            self.status = "No single cover to extract.".into();
            return;
        };
        let ext = img.format.map_or("jpg", CoverFormat::extension);
        let mut dialog = rfd::FileDialog::new().set_file_name(format!("cover.{ext}"));
        if let Some(&i) = self.selected.iter().next()
            && let Some(dir) = self.files[i].path.parent()
        {
            dialog = dialog.set_directory(dir);
        }
        if let Some(out) = dialog.save_file() {
            self.status = match std::fs::write(&out, img.data.as_slice()) {
                Ok(()) => format!("Cover saved to {}", out.display()),
                Err(e) => format!("Could not save cover: {e}"),
            };
        }
    }

    /// Cover > Import from folder image: for each selected file, embed the
    /// `cover.jpg` / `folder.jpg` / ... found next to it, then save.
    /// (Mp3tag action "Import cover from file".)
    pub(crate) fn import_folder_covers(&mut self) {
        if self.defer_if_unsaved(|app, _| app.import_folder_covers()) {
            return;
        }
        let sel = self.selected_in_order();
        let pending = History::begin(&self.files, &sel, "Import cover", true);
        // Many files share a folder; load each folder's image only once.
        let mut cache: HashMap<PathBuf, Option<Arc<Vec<u8>>>> = HashMap::new();
        let mut errors = Vec::new();
        for &i in &sel {
            let dir = self.files[i]
                .path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default();
            let image = cache
                .entry(dir.clone())
                .or_insert_with(|| {
                    cover::find_folder_image(&dir).and_then(|p| match cover::load_image_file(&p) {
                        Ok(d) => Some(d),
                        Err(e) => {
                            errors.push(e.into());
                            None
                        }
                    })
                })
                .clone();
            match image {
                Some(data) => self.files[i].set_cover(CoverEdit::Set(data)),
                None => errors.push(anyhow!(
                    "{}: no cover/folder/front image in {}",
                    self.files[i].filename_ext(),
                    dir.display()
                )),
            }
        }
        let written = self.write_files(&sel, &mut errors);
        self.history.commit(&self.files, pending);
        self.finish("Imported cover into", written, errors);
    }

    /// Cover > Export to folder: write each selected file's cover as
    /// `cover.<ext>` next to it. Existing images are never overwritten, so
    /// an album folder gets one file even when every track has the cover.
    /// (Mp3tag action "Export cover to file".)
    pub(crate) fn export_folder_covers(&mut self) {
        let mut errors = Vec::new();
        let mut written = 0;
        let mut skipped = 0;
        for i in self.selected_in_order() {
            let file = &self.files[i];
            let Some(summary) = &file.cover else { continue };
            let ext = summary.format.map_or("jpg", CoverFormat::extension);
            let target = file.path.with_file_name(format!("cover.{ext}"));
            if target.exists() {
                skipped += 1;
                continue;
            }
            match tag_io::read_cover(&file.path).with_context(|| file.filename_ext()) {
                Ok(Some(data)) => {
                    match std::fs::write(&target, data)
                        .with_context(|| target.display().to_string())
                    {
                        Ok(()) => written += 1,
                        Err(e) => errors.push(e),
                    }
                }
                Ok(None) => {}
                Err(e) => errors.push(e),
            }
        }
        self.finish(
            &format!("Exported cover images ({skipped} already existed) from"),
            written,
            errors,
        );
    }

    /// Cover > Adjust all covers: shrink every selected file's cover to
    /// `max_side` px, even when the files have different covers.
    pub(crate) fn adjust_all_covers(&mut self, max_side: u32) {
        if self.defer_if_unsaved(move |app, _| app.adjust_all_covers(max_side)) {
            return;
        }
        let sel = self.selected_in_order();
        let pending = History::begin(&self.files, &sel, "Adjust covers", true);
        let mut errors = Vec::new();
        // Files in one album usually share the same image; adjust it once.
        let mut done: HashMap<u64, Arc<Vec<u8>>> = HashMap::new();
        for &i in &sel {
            let Some(hash) = self.files[i].cover.as_ref().map(|c| c.hash) else {
                continue;
            };
            if let Some(out) = done.get(&hash) {
                self.files[i].set_cover(CoverEdit::Set(out.clone()));
                continue;
            }
            let result = tag_io::read_cover(&self.files[i].path)
                .map_err(anyhow::Error::from)
                .and_then(|data| {
                    // `Option::context` turns `None` into an error.
                    let data = data.context("no cover")?;
                    Ok(cover::adjust(&data, max_side, ADJUST_QUALITY)?)
                })
                .with_context(|| self.files[i].filename_ext());
            match result {
                Ok(out) => {
                    let out = Arc::new(out);
                    done.insert(hash, out.clone());
                    self.files[i].set_cover(CoverEdit::Set(out));
                }
                Err(e) => errors.push(e),
            }
        }
        let written = self.write_files(&sel, &mut errors);
        self.history.commit(&self.files, pending);
        self.finish("Adjusted covers in", written, errors);
    }

    /// File > Save tag (Ctrl+S): apply Tag Panel values to all selected
    /// files and write them.
    pub(crate) fn save_panel(&mut self) {
        let sel = self.selected_in_order();
        if sel.is_empty() {
            self.status = "No files selected.".into();
            return;
        }
        // Snapshot before applying anything (covers only if one is changing).
        let with_covers = self.panel.cover_edit.is_some();
        let pending = History::begin(&self.files, &sel, "Save tag", with_covers);
        for &i in &sel {
            for (field, value) in &self.panel.values {
                if value != KEEP {
                    self.files[i].set(*field, value.trim());
                }
            }
            // A pending cover change from the Tag Panel goes to every
            // selected file (the image bytes are shared via Arc).
            if let Some(edit) = &self.panel.cover_edit {
                self.files[i].set_cover(edit.clone());
            }
        }
        let mut errors = Vec::new();
        let written = self.write_files(&sel, &mut errors);

        // The Filename field renames the file (single selection only).
        if let [i] = sel[..]
            && self.panel.filename != KEEP
        {
            let stem = convert::sanitize_component(&self.panel.filename);
            if !stem.is_empty() && stem != self.files[i].filename() {
                let target = path_with_stem(&self.files[i].path, &stem);
                if let Err(e) = convert::rename_file(&mut self.files[i], &target)
                    .with_context(|| self.files[i].filename_ext())
                {
                    errors.push(e);
                }
            }
        }
        self.history.commit(&self.files, pending);
        self.panel.mark_clean();
        self.finish("Saved", written, errors);
    }

    /// Write every *dirty* file among `indices`. Returns how many were written.
    pub(crate) fn write_files(
        &mut self,
        indices: &[usize],
        errors: &mut Vec<anyhow::Error>,
    ) -> usize {
        let mut written = 0;
        for &i in indices {
            let file = &mut self.files[i];
            if !file.dirty {
                continue;
            }
            match tag_io::write_file(file).with_context(|| file.filename_ext()) {
                Ok(()) => {
                    // Re-read so the list shows what is *really* stored now
                    // (new cover summary, values normalised by the format).
                    *file = tag_io::read_file(&file.path);
                    written += 1;
                }
                Err(e) => errors.push(e),
            }
        }
        written
    }

    /// Common tail of every batch operation: status line, error list,
    /// Tag Panel reload and re-sort.
    pub(crate) fn finish(&mut self, verb: &str, count: usize, errors: Vec<anyhow::Error>) {
        self.status = if errors.is_empty() {
            format!("{verb} {count} file(s).")
        } else {
            format!("{verb} {count} file(s); {} error(s).", errors.len())
        };
        self.errors = errors;
        self.panel.loaded_for = None;
        self.refresh_view();
    }

    /// File > Remove tag (Ctrl+R), after confirmation.
    pub(crate) fn remove_tags_selected(&mut self) {
        let mut errors = Vec::new();
        let mut count = 0;
        let sel = self.selected_in_order();
        let pending = History::begin(&self.files, &sel, "Remove tag", true);
        for i in sel {
            let path = self.files[i].path.clone();
            match tag_io::remove_tags(&path).with_context(|| path.display().to_string()) {
                Ok(()) => {
                    // Re-read so technical info and the Tag column update.
                    self.files[i] = tag_io::read_file(&path);
                    count += 1;
                }
                Err(e) => errors.push(e),
            }
        }
        self.history.commit(&self.files, pending);
        self.finish("Removed tags from", count, errors);
    }

    // -----------------------------------------------------------------------
    // Converters
    // -----------------------------------------------------------------------

    /// Convert > Tag - Filename (Alt+1).
    pub(crate) fn apply_tag_to_filename(&mut self) {
        let format = self.settings.tag_to_filename_format.clone();
        let mut errors = Vec::new();
        let mut count = 0;
        let sel = self.selected_in_order();
        let pending = History::begin(&self.files, &sel, "Tag - Filename", false);
        for i in sel {
            let file = &mut self.files[i];
            let result = convert::tag_to_filename(file, &format)
                .and_then(|target| convert::rename_file(file, &target))
                .with_context(|| file.filename_ext());
            match result {
                Ok(()) => count += 1,
                Err(e) => errors.push(e),
            }
        }
        self.history.commit(&self.files, pending);
        self.finish("Renamed", count, errors);
    }

    /// Convert > Filename - Tag (Alt+2).
    pub(crate) fn apply_filename_to_tag(&mut self) {
        let pattern = match FilenamePattern::compile(&self.settings.filename_to_tag_format) {
            Ok(p) => p,
            Err(e) => {
                self.status = format!("Invalid pattern: {e}");
                return;
            }
        };
        let sel = self.selected_in_order();
        let pending = History::begin(&self.files, &sel, "Filename - Tag", false);
        let mut errors = Vec::new();
        for &i in &sel {
            match pattern
                .extract(&self.files[i])
                .with_context(|| self.files[i].filename_ext())
            {
                Ok(values) => {
                    for (field, value) in values {
                        self.files[i].set(field, value);
                    }
                }
                Err(e) => errors.push(e),
            }
        }
        let written = self.write_files(&sel, &mut errors);
        self.history.commit(&self.files, pending);
        self.finish("Tagged", written, errors);
    }

    /// Convert > Tag - Tag (Alt+5).
    pub(crate) fn apply_tag_to_tag(&mut self) {
        let Some(field) = Field::from_key(&self.settings.tag_to_tag_field) else {
            self.status = "Choose a target field.".into();
            return;
        };
        let format = self.settings.tag_to_tag_format.clone();
        let sel = self.selected_in_order();
        let pending = History::begin(&self.files, &sel, "Tag - Tag", false);
        let mut errors = Vec::new();
        for &i in &sel {
            match convert::tag_to_tag(&self.files[i], &format)
                .with_context(|| self.files[i].filename_ext())
            {
                Ok(v) => self.files[i].set(field, v),
                Err(e) => errors.push(e),
            }
        }
        let written = self.write_files(&sel, &mut errors);
        self.history.commit(&self.files, pending);
        self.finish("Updated", written, errors);
    }

    // -----------------------------------------------------------------------
    // Actions & export
    // -----------------------------------------------------------------------

    /// Run one `.mta` action group on the selection.
    pub(crate) fn run_action_group(&mut self, path: &Path) {
        let group = match ActionGroup::load(path) {
            Ok(g) => g,
            Err(e) => {
                self.status = format!("Could not load {}: {e}", path.display());
                return;
            }
        };
        let sel = self.selected_in_order();
        let pending = History::begin(&self.files, &sel, &format!("Action {}", group.name), false);
        let mut errors = Vec::new();
        for &i in &sel {
            let outcome = group.apply(&mut self.files[i]);
            if let Some(stem) = outcome.new_stem {
                let stem = convert::sanitize_component(&stem);
                let target = path_with_stem(&self.files[i].path, &stem);
                if let Err(e) = convert::rename_file(&mut self.files[i], &target)
                    .with_context(|| self.files[i].filename_ext())
                {
                    errors.push(e);
                }
            }
        }
        let written = self.write_files(&sel, &mut errors);
        self.history.commit(&self.files, pending);
        self.finish(
            &format!("Action \"{}\" updated", group.name),
            written,
            errors,
        );
    }

    /// File > Export (Ctrl+E) with the chosen template.
    pub(crate) fn export(&mut self, template_path: &Path, only_selected: bool) {
        let template = match Template::load(template_path) {
            Ok(t) => t,
            Err(e) => {
                self.status = format!("Template error: {e}");
                return;
            }
        };
        let indices = if only_selected {
            self.selected_in_order()
        } else {
            self.visible.clone()
        };
        let files: Vec<&AudioFile> = indices.iter().map(|&i| &self.files[i]).collect();
        let text = match template.render(&files) {
            Ok(t) => t,
            Err(e) => {
                self.status = format!("Template error: {e}");
                return;
            }
        };
        let mut dialog = rfd::FileDialog::new()
            .set_file_name(template.default_name.as_deref().unwrap_or("export.txt"));
        if let Some(dir) = &self.current_dir {
            dialog = dialog.set_directory(dir);
        }
        let Some(out) = dialog.save_file() else {
            return; // user cancelled
        };
        self.status = match std::fs::write(&out, template.encode(&text)) {
            Ok(()) => format!("Exported {} file(s) to {}", files.len(), out.display()),
            Err(e) => format!("Export failed: {e}"),
        };
    }

    // -----------------------------------------------------------------------
    // Keyboard shortcuts & drag-and-drop
    // -----------------------------------------------------------------------

    /// Global shortcuts (mirroring Mp3tag's). Called once per frame.
    pub(crate) fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, Modifiers};
        // Keys like Delete / arrows / Ctrl+A must not fire while the user
        // is typing in a text field.
        let typing = ctx.memory(|m| m.focused().is_some());

        let mut cmd = None;
        ctx.input_mut(|i| {
            let ctrl_shift = Modifiers::COMMAND | Modifiers::SHIFT;
            // Ctrl+Alt+A must be tested before Ctrl+A, because egui ignores
            // an extra Alt when matching Ctrl+A.
            if i.consume_key(Modifiers::COMMAND | Modifiers::ALT, Key::A) {
                cmd = Some(Shortcut::AddCover);
            } else if i.consume_key(Modifiers::COMMAND, Key::S) {
                cmd = Some(Shortcut::Save);
            } else if i.consume_key(Modifiers::COMMAND, Key::D) {
                cmd = Some(Shortcut::ChangeDir);
            } else if i.consume_key(Modifiers::NONE, Key::F5) {
                cmd = Some(Shortcut::Refresh);
            } else if i.consume_key(Modifiers::COMMAND, Key::R) {
                cmd = Some(Shortcut::RemoveTags);
            } else if i.consume_key(Modifiers::COMMAND, Key::E) {
                cmd = Some(Shortcut::Export);
            } else if i.consume_key(Modifiers::COMMAND, Key::Q) {
                cmd = Some(Shortcut::TogglePanel);
            } else if i.consume_key(Modifiers::NONE, Key::F3) {
                cmd = Some(Shortcut::Filter);
            } else if i.consume_key(Modifiers::ALT, Key::Num1) {
                cmd = Some(Shortcut::Dialog(Dialog::TagToFilename));
            } else if i.consume_key(Modifiers::ALT, Key::Num2) {
                cmd = Some(Shortcut::Dialog(Dialog::FilenameToTag));
            } else if i.consume_key(Modifiers::ALT, Key::Num5) {
                cmd = Some(Shortcut::Dialog(Dialog::TagToTag));
            } else if i.consume_key(Modifiers::ALT, Key::Num6) {
                cmd = Some(Shortcut::Dialog(Dialog::Actions { selected: None }));
            } else if i.consume_key(Modifiers::COMMAND, Key::K) {
                cmd = Some(Shortcut::Dialog(Dialog::AutoNumber));
            } else if !typing {
                // Ctrl+Z / Ctrl+Y only outside text fields - inside a field
                // they keep their usual meaning (undo typing).
                if i.consume_key(Modifiers::COMMAND, Key::Z) {
                    cmd = Some(Shortcut::Undo);
                } else if i.consume_key(Modifiers::COMMAND, Key::Y) {
                    cmd = Some(Shortcut::Redo);
                // Most specific first: Ctrl+Shift+A before Ctrl+A.
                } else if i.consume_key(ctrl_shift, Key::A) {
                    cmd = Some(Shortcut::Invert);
                } else if i.consume_key(Modifiers::COMMAND, Key::A) {
                    cmd = Some(Shortcut::SelectAll);
                } else if i.consume_key(Modifiers::NONE, Key::Delete) {
                    cmd = Some(Shortcut::RemoveFromList);
                } else if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
                    cmd = Some(Shortcut::Move(1));
                } else if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
                    cmd = Some(Shortcut::Move(-1));
                }
            }
        });

        match cmd {
            Some(Shortcut::AddCover) => self.pick_cover_file(),
            Some(Shortcut::Save) => self.save_panel(),
            Some(Shortcut::ChangeDir) => self.pick_directory(ctx, true),
            Some(Shortcut::Refresh) => self.refresh(ctx),
            Some(Shortcut::RemoveTags) if !self.selected.is_empty() => {
                self.open_dialog(Dialog::ConfirmRemoveTags)
            }
            Some(Shortcut::Undo) => self.undo(ctx),
            Some(Shortcut::Redo) => self.redo(ctx),
            Some(Shortcut::Export) => {
                self.dialog = Some(Dialog::Export {
                    selected: None,
                    only_selected: false,
                })
            }
            Some(Shortcut::TogglePanel) => {
                self.settings.show_tag_panel = !self.settings.show_tag_panel
            }
            Some(Shortcut::Filter) => self.focus_filter = true,
            Some(Shortcut::Dialog(d)) => self.open_dialog(d),
            Some(Shortcut::SelectAll) => self.select_all(),
            Some(Shortcut::Invert) => self.invert_selection(),
            Some(Shortcut::RemoveFromList) if !self.selected.is_empty() => {
                self.remove_selected_from_list()
            }
            Some(Shortcut::Move(d)) => self.move_selection(d),
            _ => {}
        }
    }

    /// Files/folders dropped onto the window are added to the list.
    /// A dropped *image* becomes the pending cover of the selected files
    /// instead (like dropping an image on Mp3tag's cover box).
    pub(crate) fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let mut paths: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                // On some platforms a drop has no path (only bytes); skip those.
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        let is_image = |p: &PathBuf| {
            p.extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .is_some_and(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "gif" | "bmp"))
        };
        if let Some(image) = paths.iter().find(|p| is_image(p)).cloned() {
            self.load_pending_cover(&image);
            paths.retain(|p| !is_image(p));
        }
        if !paths.is_empty() {
            self.start_loading(paths, true, ctx);
        }
    }
}

/// Internal: result of shortcut detection, executed after the input lock
/// is released (we can't call `&mut self` methods inside `input_mut`).
enum Shortcut {
    AddCover,
    Undo,
    Redo,
    Save,
    ChangeDir,
    Refresh,
    RemoveTags,
    Export,
    TogglePanel,
    Filter,
    Dialog(Dialog),
    SelectAll,
    Invert,
    RemoveFromList,
    Move(isize),
}

/// `C:\a\old.mp3` + "new" -> `C:\a\new.mp3`.
fn path_with_stem(path: &Path, stem: &str) -> PathBuf {
    let name = match path.extension() {
        Some(ext) => format!("{stem}.{}", ext.to_string_lossy()),
        None => stem.to_string(),
    };
    path.with_file_name(name)
}

impl eframe::App for TagForgeApp {
    /// Called every frame: process input, then draw.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();

        // Zoom first so this frame's shortcuts are consumed before any
        // text field sees them, then push the factor into egui.
        self.settings.zoom.handle_input(&ctx);
        self.settings.zoom.apply(&ctx);

        self.poll_loading(&ctx);
        self.handle_dropped_files(&ctx);
        self.handle_shortcuts(&ctx);
        self.handle_close_request(&ctx);
        self.reload_panel_if_needed();
        if self.cover_view_stale {
            self.cover_view_stale = false;
            self.refresh_cover_view(&ctx);
        }

        // Panels must be added outside-in: top, bottom, sides, then centre.
        self.menu_bar(ui);
        self.toolbar(ui);
        self.status_bar(ui);
        if self.settings.show_tag_panel {
            self.tag_panel(ui);
        }
        self.file_list(ui);
        self.dialogs(&ctx);
    }

    /// Persist settings (zoom, formats, folders) between runs.
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, eframe::APP_KEY, &self.settings);
    }
}
