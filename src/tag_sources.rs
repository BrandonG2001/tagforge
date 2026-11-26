//! Tag Sources > MusicBrainz: the lookup dialog, its background worker, and
//! applying a release to the selected files.
//!
//! Workflow (same as Mp3tag's Tag Sources):
//! 1. Select the files of one album and open the dialog. Artist and album
//!    are pre-filled from their tags (ALBUMARTIST preferred, like Mp3tag).
//! 2. Search -> list of matching releases. Releases whose track count equals
//!    the number of selected files are marked with a check.
//! 3. Pick a release -> its track list is shown next to your files, with the
//!    cover. Fix the pairing (arrows, "Match by title", ...), choose which
//!    fields to write, and Apply. Apply can be undone with Ctrl+Z.
//!
//! All network calls run on a background thread so the window never
//! freezes; results come back over a channel and are picked up each frame.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

use eframe::egui::{self, RichText};

use crate::app::{Dialog, TagForgeApp};
use crate::cover::{self, CoverEdit};
use crate::model::{AudioFile, Field};
use crate::musicbrainz::{self, CoverSize, LookupError, Release, ReleaseSummary, TrackRef};
use crate::script::leading_int;
use crate::undo::History;

/// Size of the cover preview texture in the dialog.
const PREVIEW_PX: u32 = 300;

/// Results sent back by the worker thread.
enum Msg {
    Search(Result<Vec<ReleaseSummary>, LookupError>),
    // Boxed: a full release is much larger than the other messages.
    Release(Result<Box<Release>, LookupError>),
    Cover(Result<Option<Vec<u8>>, LookupError>),
}

/// Cover of the chosen release.
enum CoverState {
    None,
    Loading,
    /// The Cover Art Archive has no front cover for this release.
    Missing,
    Ready {
        data: Arc<Vec<u8>>,
        texture: egui::TextureHandle,
        width: u32,
        height: u32,
    },
    Failed(String),
}

/// One row of the file/track matching list. Row `k` is paired with
/// track `k` of the release; `None` means "no file for this track".
/// Files are stored by path so a File List refresh can't mix them up.
type Slot = Option<PathBuf>;

/// State of the lookup dialog (lives inside `Dialog::Lookup`).
pub struct LookupDialog {
    pub artist: String,
    pub album: String,
    slots: Vec<Slot>,
    results: Vec<ReleaseSummary>,
    searched: bool,
    release: Option<Release>,
    cover: CoverState,
    /// What the worker is doing ("Searching..."), shown with a spinner.
    busy: Option<String>,
    error: Option<String>,
    rx: Option<Receiver<Msg>>,
}

impl LookupDialog {
    /// Pre-fill from the selected files.
    fn new(files: &[&AudioFile]) -> Self {
        let first = files.first();
        // Like Mp3tag: prefer ALBUMARTIST, fall back to ARTIST.
        let artist = first
            .map(|f| {
                let aa = f.get(Field::AlbumArtist);
                if aa.is_empty() {
                    f.get(Field::Artist)
                } else {
                    aa
                }
                .to_string()
            })
            .unwrap_or_default();
        let album = first
            .map(|f| f.get(Field::Album).to_string())
            .unwrap_or_default();
        LookupDialog {
            artist,
            album,
            slots: initial_order(files).into_iter().map(Some).collect(),
            results: Vec::new(),
            searched: false,
            release: None,
            cover: CoverState::None,
            busy: None,
            error: None,
            rx: None,
        }
    }

    /// The files in the dialog, in slot order, without gaps.
    fn file_paths(&self) -> Vec<PathBuf> {
        self.slots.iter().flatten().cloned().collect()
    }

    /// Run `job` on a background thread. Starting a new job drops the old
    /// receiver, so late answers from an abandoned job are ignored.
    fn spawn(
        &mut self,
        ctx: &egui::Context,
        busy: &str,
        job: impl FnOnce(&Sender<Msg>) + Send + 'static,
    ) {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            job(&tx);
            ctx.request_repaint(); // wake the UI to show the result
        });
        self.rx = Some(rx);
        self.busy = Some(busy.to_string());
        self.error = None;
    }

    fn start_search(&mut self, ctx: &egui::Context) {
        let (artist, album) = (self.artist.clone(), self.album.clone());
        self.spawn(ctx, "Searching MusicBrainz...", move |tx| {
            let _ = tx.send(Msg::Search(musicbrainz::search(&artist, &album)));
        });
    }

    /// Load release details, then its cover (if it has one and covers are
    /// wanted). Both results arrive as separate messages.
    fn start_release(
        &mut self,
        ctx: &egui::Context,
        id: String,
        size: CoverSize,
        want_cover: bool,
    ) {
        self.cover = if want_cover {
            CoverState::Loading
        } else {
            CoverState::None
        };
        self.spawn(ctx, "Loading release...", move |tx| {
            let result = musicbrainz::release(&id);
            let has_front = result.as_ref().is_ok_and(|r| r.cover_art_archive.front);
            let _ = tx.send(Msg::Release(result.map(Box::new)));
            if want_cover {
                let cover = if has_front {
                    musicbrainz::cover(&id, size)
                } else {
                    Ok(None)
                };
                let _ = tx.send(Msg::Cover(cover));
            }
        });
    }

    fn start_cover(&mut self, ctx: &egui::Context, size: CoverSize) {
        let Some(release) = &self.release else { return };
        if !release.cover_art_archive.front {
            self.cover = CoverState::Missing;
            return;
        }
        let id = release.id.clone();
        self.cover = CoverState::Loading;
        self.spawn(ctx, "Downloading cover...", move |tx| {
            let _ = tx.send(Msg::Cover(musicbrainz::cover(&id, size)));
        });
    }

    /// Pick up finished work from the worker thread.
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(rx) = &self.rx else { return };
        let mut finished = false;
        let mut messages = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(m) => messages.push(m),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    finished = true;
                    break;
                }
            }
        }
        for m in messages {
            match m {
                Msg::Search(Ok(results)) => {
                    self.results = results;
                    self.searched = true;
                }
                Msg::Release(Ok(release)) => {
                    self.release = Some(*release);
                    if matches!(self.cover, CoverState::Loading) {
                        self.busy = Some("Downloading cover...".into());
                    }
                }
                Msg::Cover(Ok(Some(bytes))) => self.cover = decode_cover(ctx, bytes),
                Msg::Cover(Ok(None)) => self.cover = CoverState::Missing,
                Msg::Cover(Err(e)) => self.cover = CoverState::Failed(e.to_string()),
                Msg::Search(Err(e)) | Msg::Release(Err(e)) => {
                    self.error = Some(e.to_string());
                    if matches!(self.cover, CoverState::Loading) {
                        self.cover = CoverState::None;
                    }
                }
            }
        }
        if finished {
            self.rx = None;
            self.busy = None;
        } else {
            // Keep polling while work is in flight.
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

/// Decode downloaded image bytes into a texture for the preview.
fn decode_cover(ctx: &egui::Context, bytes: Vec<u8>) -> CoverState {
    match cover::decode_for_display(&bytes, PREVIEW_PX) {
        Ok((w, h, rgba)) => {
            let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
            let texture = ctx.load_texture("lookup_cover", image, egui::TextureOptions::LINEAR);
            let (width, height) = cover::dimensions(&bytes).unwrap_or((w, h));
            CoverState::Ready {
                data: Arc::new(bytes),
                texture,
                width,
                height,
            }
        }
        Err(e) => CoverState::Failed(format!("Cover could not be decoded: {e}")),
    }
}

// ---------------------------------------------------------------------------
// Matching files to tracks (pure functions, unit-tested below)
// ---------------------------------------------------------------------------

/// Order files for matching: by their DISCNUMBER/TRACK tags when every file
/// has a track number, otherwise as they appear in the File List.
pub fn initial_order(files: &[&AudioFile]) -> Vec<PathBuf> {
    let mut v: Vec<&AudioFile> = files.to_vec();
    if v.iter().all(|f| leading_int(f.get(Field::Track)) > 0) {
        v.sort_by_key(|f| {
            (
                leading_int(f.get(Field::Disc)),
                leading_int(f.get(Field::Track)),
                f.path.clone(),
            )
        });
    }
    v.into_iter().map(|f| f.path.clone()).collect()
}

/// Lower-case words of `s` (letters/digits only), for fuzzy comparison.
fn words(s: &str) -> Vec<String> {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// How well a file fits a track title, 0.0-1.0: the share of the title's
/// words found in the file's TITLE tag, or else in its file name.
fn title_score(file: &AudioFile, track_title: &str) -> f32 {
    let wanted = words(track_title);
    if wanted.is_empty() {
        return 0.0;
    }
    let tag = file.get(Field::Title);
    let source = if tag.is_empty() {
        file.filename()
    } else {
        tag.to_string()
    };
    let have: HashSet<String> = words(&source).into_iter().collect();
    let hits = wanted.iter().filter(|w| have.contains(*w)).count();
    hits as f32 / wanted.len() as f32
}

/// Pair files with tracks by comparing names (Match by title).
///
/// Greedy: the best (file, track) pairs are taken first, each file and
/// track used once, and only pairs where at least 60 % of the title's words
/// match count. Returns one slot per track (`None` = no file found), plus
/// the unmatched files appended at the end so nothing is lost.
pub fn match_by_title(files: &[&AudioFile], tracks: &[TrackRef]) -> Vec<Slot> {
    let mut candidates: Vec<(f32, usize, usize)> = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        for (ti, t) in tracks.iter().enumerate() {
            let s = title_score(f, &t.title);
            if s >= 0.6 {
                candidates.push((s, fi, ti));
            }
        }
    }
    // Best scores first; ties keep file/track order (stable sort).
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut slots: Vec<Slot> = vec![None; tracks.len()];
    let mut used = vec![false; files.len()];
    for (_, fi, ti) in candidates {
        if !used[fi] && slots[ti].is_none() {
            slots[ti] = Some(files[fi].path.clone());
            used[fi] = true;
        }
    }
    for (fi, f) in files.iter().enumerate() {
        if !used[fi] {
            slots.push(Some(f.path.clone()));
        }
    }
    slots
}

/// Shorten long text for table cells.
fn short(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(max - 1).collect::<String>())
    }
}

fn mmss(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

// ---------------------------------------------------------------------------
// Dialog UI
// ---------------------------------------------------------------------------

impl TagForgeApp {
    /// Tag Sources > MusicBrainz...
    pub(crate) fn open_lookup(&mut self) {
        let sel = self.selected_in_order();
        if sel.is_empty() {
            self.status = "Select the files of one album first, then use Tag Sources.".into();
            return;
        }
        let files: Vec<&AudioFile> = sel.iter().map(|&i| &self.files[i]).collect();
        let dialog = LookupDialog::new(&files);
        self.open_dialog(Dialog::Lookup(Box::new(dialog)));
    }

    /// Draw the lookup dialog. Returns `false` when it should close.
    pub(crate) fn lookup_dialog(&mut self, ctx: &egui::Context, d: &mut LookupDialog) -> bool {
        d.poll(ctx);
        let mut open = true;
        let mut close = false;
        let mut apply = false;

        egui::Window::new("Tag Sources: MusicBrainz")
            .collapsible(false)
            .resizable(true)
            .default_size([940.0, 620.0])
            .open(&mut open)
            .show(ctx, |ui| {
                if d.release.is_some() {
                    self.release_page(ui, d, &mut apply, &mut close);
                } else {
                    self.search_page(ui, d);
                }
            });

        if apply {
            if let Some(release) = d.release.clone() {
                let cover = match (&d.cover, self.settings.lookup.cover) {
                    (CoverState::Ready { data, .. }, true) => Some(data.clone()),
                    _ => None,
                };
                self.apply_lookup(release, d.slots.clone(), cover);
            }
            return false;
        }
        open && !close
    }

    /// Step 1: search box and result list.
    fn search_page(&mut self, ui: &mut egui::Ui, d: &mut LookupDialog) {
        let ctx = ui.ctx().clone();
        let mut search = false;
        ui.horizontal(|ui| {
            ui.label("Artist:");
            let a = ui.add(egui::TextEdit::singleline(&mut d.artist).desired_width(220.0));
            ui.label("Album:");
            let b = ui.add(egui::TextEdit::singleline(&mut d.album).desired_width(260.0));
            let enter =
                (a.lost_focus() || b.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui
                .add_enabled(d.busy.is_none(), egui::Button::new("🔍 Search"))
                .clicked()
                || enter
            {
                search = true;
            }
        });
        if search {
            d.start_search(&ctx);
        }
        status_line(ui, d);
        let n = d.file_paths().len();
        ui.label(format!(
            "{n} file(s) selected. ✓ = release has exactly {n} track(s)."
        ));
        ui.separator();

        if d.searched && d.results.is_empty() && d.busy.is_none() && d.error.is_none() {
            ui.label("No releases found. Try fewer words or check the spelling.");
        }
        let mut load: Option<usize> = None;
        let link = ui.visuals().hyperlink_color;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .max_height((ui.available_height() - 30.0).max(120.0))
            .show(ui, |ui| {
                egui::Grid::new("mb_results")
                    .striped(true)
                    .num_columns(8)
                    .show(ui, |ui| {
                        if !d.results.is_empty() {
                            for h in [
                                "Score",
                                "Album (click to open)",
                                "Artist",
                                "Year",
                                "Country",
                                "Format",
                                "Tracks",
                                "Label",
                            ] {
                                ui.label(RichText::new(h).strong());
                            }
                            ui.end_row();
                        }
                        for (i, r) in d.results.iter().enumerate() {
                            ui.label(r.score.to_string());
                            // Album names look like links: click to open the release.
                            let title = RichText::new(short(&r.title, 44)).color(link).underline();
                            if ui
                                .add_enabled(
                                    d.busy.is_none(),
                                    egui::Button::new(title).frame(false),
                                )
                                .on_hover_text(format!("Open \"{}\"", r.title))
                                .clicked()
                            {
                                load = Some(i);
                            }
                            ui.label(short(&r.artist(), 30));
                            ui.label(r.year());
                            ui.label(r.country.clone().unwrap_or_default());
                            ui.label(short(&r.format(), 22));
                            if r.track_count as usize == n {
                                ui.label(
                                    RichText::new(format!("✓ {}", r.track_count))
                                        .color(egui::Color32::from_rgb(90, 200, 120)),
                                );
                            } else {
                                ui.label(r.track_count.to_string());
                            }
                            ui.label(short(&r.label(), 24));
                            ui.end_row();
                        }
                    });
            });
        if let Some(i) = load {
            let id = d.results[i].id.clone();
            let opts = &self.settings.lookup;
            d.start_release(&ctx, id, opts.cover_size, opts.cover);
        }
        ui.label(
            RichText::new("Data from MusicBrainz.org (CC0) · Covers from the Cover Art Archive")
                .weak()
                .small(),
        );
    }

    /// Step 2: the chosen release, file/track matching, options, Apply.
    fn release_page(
        &mut self,
        ui: &mut egui::Ui,
        d: &mut LookupDialog,
        apply: &mut bool,
        close: &mut bool,
    ) {
        let ctx = ui.ctx().clone();
        let Some(release) = d.release.clone() else {
            return;
        };
        let tracks = release.tracks();
        let index: HashMap<PathBuf, usize> = self
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.clone(), i))
            .collect();
        let file_of = |slot: &Slot| {
            slot.as_ref()
                .and_then(|p| index.get(p))
                .map(|&i| &self.files[i])
        };

        ui.horizontal(|ui| {
            if ui.button("◀ Back to results").clicked() {
                d.release = None;
                d.cover = CoverState::None;
            }
            ui.heading(short(
                &format!("{} – {}", release.artist(), release.title),
                80,
            ));
        });
        status_line(ui, d);
        ui.separator();

        // The middle part gets a bounded height so the options and the Apply
        // button below always stay visible, whatever the zoom level.
        let list_height = (ui.available_height() - 110.0).clamp(160.0, 460.0);
        let mut refetch_cover = false;
        let mut new_slots: Option<Vec<Slot>> = None;
        let mut swap: Option<(usize, usize)> = None;

        ui.horizontal_top(|ui| {
            // ---- Left: cover + release info ------------------------------
            ui.vertical(|ui| {
                ui.set_width(230.0);
                let side = 200.0;
                match &d.cover {
                    CoverState::Ready { texture, width, height, data } => {
                        let tex = texture.size_vec2();
                        let scale = (side / tex.x).min(side / tex.y);
                        ui.add(egui::Image::new(egui::load::SizedTexture::new(texture.id(), tex * scale)));
                        ui.label(RichText::new(format!("{width}×{height}, {}", cover::human_size(data.len()))).small());
                    }
                    CoverState::Loading => {
                        ui.add_sized([side, side], egui::Spinner::new());
                    }
                    CoverState::Missing => {
                        ui.label("No front cover in the Cover Art Archive.");
                    }
                    CoverState::Failed(e) => {
                        ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
                    }
                    CoverState::None => {
                        ui.label(RichText::new("Cover not requested.").weak());
                    }
                }
                ui.add_space(6.0);
                let opts = &self.settings.lookup;
                egui::Grid::new("mb_info").num_columns(2).show(ui, |ui| {
                    let mut row = |k: &str, v: String| {
                        ui.label(RichText::new(k).weak());
                        ui.label(v);
                        ui.end_row();
                    };
                    row("Year", release.year(opts.original_year));
                    row("Country", release.country.clone().unwrap_or_default());
                    row("Label", short(&release.label(), 24));
                    row("Genre", release.genre());
                    row("Discs / tracks", format!("{} / {}", release.media.len(), tracks.len()));
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Cover size:");
                    // Changing the size re-downloads the cover.
                    let size = &mut self.settings.lookup.cover_size;
                    egui::ComboBox::from_id_salt("mb_cover_size")
                        .selected_text(size.label())
                        .show_ui(ui, |ui| {
                            for s in CoverSize::ALL {
                                if ui.selectable_value(size, s, s.label()).changed() {
                                    refetch_cover = true;
                                }
                            }
                        });
                });
            });

            // (No vertical separator here: in a horizontal layout it would
            // stretch to the full window height and push Apply off-screen.)
            ui.add_space(12.0);

            // ---- Right: file <-> track matching ---------------------------
            ui.vertical(|ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Your files → release tracks").strong());
                    let files: Vec<&AudioFile> = d.slots.iter().filter_map(&file_of).collect();
                    if ui
                        .small_button("Match by title")
                        .on_hover_text("Pair files with tracks by comparing the file's title (or file name) with the track titles")
                        .clicked()
                    {
                        new_slots = Some(match_by_title(&files, &tracks));
                    }
                    if ui.small_button("Order by track tags").clicked() {
                        new_slots = Some(initial_order(&files).into_iter().map(Some).collect());
                    }
                    if ui.small_button("Order by filename").clicked() {
                        let mut paths = d.file_paths();
                        paths.sort_by_key(|p| p.file_name().map(|n| n.to_ascii_lowercase()));
                        new_slots = Some(paths.into_iter().map(Some).collect());
                    }
                });
                let file_count = d.file_paths().len();
                let pairs = d.slots.iter().zip(&tracks).filter(|(s, _)| s.is_some()).count();
                if pairs < file_count || file_count != tracks.len() {
                    ui.label(
                        RichText::new(format!(
                            "{file_count} file(s), {} track(s): {pairs} pair(s) will be tagged.",
                            tracks.len()
                        ))
                        .color(ui.visuals().warn_fg_color),
                    );
                }
                egui::ScrollArea::vertical()
                    .id_salt("mb_match")
                    .max_height(list_height)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        egui::Grid::new("mb_match_grid").striped(true).num_columns(6).show(ui, |ui| {
                            for k in 0..d.slots.len().max(tracks.len()) {
                                // Move buttons for the slot in this row.
                                ui.horizontal(|ui| {
                                    if k < d.slots.len() {
                                        if ui.add_enabled(k > 0, egui::Button::new("▲").small()).clicked() {
                                            swap = Some((k, k - 1));
                                        }
                                        if ui
                                            .add_enabled(k + 1 < d.slots.len(), egui::Button::new("▼").small())
                                            .clicked()
                                        {
                                            swap = Some((k, k + 1));
                                        }
                                    }
                                });
                                let file = d.slots.get(k).and_then(file_of);
                                match file {
                                    Some(f) => {
                                        ui.label(short(&f.filename_ext(), 40))
                                            .on_hover_text(f.path.display().to_string());
                                        ui.label(RichText::new(f.length_string()).weak());
                                    }
                                    None => {
                                        ui.label(RichText::new("(no file)").weak());
                                        ui.label("");
                                    }
                                }
                                ui.label("→");
                                match tracks.get(k) {
                                    Some(t) => {
                                        let num = if t.disc_total > 1 {
                                            format!("{}-{:02}", t.disc, t.track)
                                        } else {
                                            format!("{:02}", t.track)
                                        };
                                        ui.label(format!("{num}. {}", short(&t.title, 44)))
                                            .on_hover_text(&t.title);
                                        // Lengths differing by > 5 s usually mean a wrong match.
                                        let len = t.length_secs.map(mmss).unwrap_or_default();
                                        let mismatch = matches!((file, t.length_secs),
                                            (Some(f), Some(l)) if f.duration_secs > 0 && f.duration_secs.abs_diff(l) > 5);
                                        if mismatch {
                                            ui.label(RichText::new(len).color(ui.visuals().warn_fg_color))
                                                .on_hover_text("Length differs from your file by more than 5 seconds");
                                        } else {
                                            ui.label(RichText::new(len).weak());
                                        }
                                    }
                                    None => {
                                        ui.label(RichText::new("(not tagged - no track)").weak());
                                        ui.label("");
                                    }
                                }
                                ui.end_row();
                            }
                        });
                    });
            });
        });

        if let Some(slots) = new_slots {
            d.slots = slots;
        }
        if let Some((a, b)) = swap {
            d.slots.swap(a, b);
        }

        ui.separator();
        // ---- Field choices ------------------------------------------------
        let o = &mut self.settings.lookup;
        ui.horizontal_wrapped(|ui| {
            ui.label("Write:");
            ui.checkbox(&mut o.title, "Title");
            ui.checkbox(&mut o.artist, "Artist");
            ui.checkbox(&mut o.album, "Album");
            ui.checkbox(&mut o.album_artist, "Album Artist");
            ui.checkbox(&mut o.year, "Year");
            ui.checkbox(&mut o.original_year, "(original year)");
            ui.checkbox(&mut o.track, "Track");
            ui.checkbox(&mut o.pad_track, "(01)");
            ui.checkbox(&mut o.disc, "Disc");
            ui.checkbox(&mut o.genre, "Genre");
            if ui.checkbox(&mut o.cover, "Cover").changed() && o.cover {
                refetch_cover = true;
            }
        });
        if refetch_cover && self.settings.lookup.cover {
            d.start_cover(&ctx, self.settings.lookup.cover_size);
        }

        ui.separator();
        let pairs = d
            .slots
            .iter()
            .zip(&tracks)
            .filter(|(s, _)| s.is_some())
            .count();
        ui.horizontal(|ui| {
            let ready = pairs > 0 && d.busy.is_none();
            if ui
                .add_enabled(
                    ready,
                    egui::Button::new(format!("Apply to {pairs} file(s)")),
                )
                .on_disabled_hover_text("Wait for the download to finish")
                .clicked()
            {
                *apply = true;
            }
            if ui.button("Cancel").clicked() {
                *close = true;
            }
            ui.label(RichText::new("Can be undone with Ctrl+Z.").weak().small());
        });
    }

    /// Write a release's data to the files (slot `k` gets track `k`), plus
    /// the cover if given. Undoable.
    pub(crate) fn apply_lookup(
        &mut self,
        release: Release,
        slots: Vec<Slot>,
        cover: Option<Arc<Vec<u8>>>,
    ) {
        if self.panel.is_modified() {
            self.defer_if_unsaved(move |app, _| app.apply_lookup(release, slots, cover));
            return;
        }
        let pairs: Vec<(usize, TrackRef)> = {
            let index: HashMap<&Path, usize> = self
                .files
                .iter()
                .enumerate()
                .map(|(i, f)| (f.path.as_path(), i))
                .collect();
            slots
                .iter()
                .zip(release.tracks())
                .filter_map(|(slot, t)| {
                    let path = slot.as_ref()?;
                    index.get(path.as_path()).map(|&i| (i, t))
                })
                .collect()
        };
        let sel: Vec<usize> = pairs.iter().map(|(i, _)| *i).collect();
        let opts = self.settings.lookup.clone();
        let pending = History::begin(
            &self.files,
            &sel,
            "Tag source: MusicBrainz",
            cover.is_some(),
        );
        for (i, track) in &pairs {
            for (field, value) in release.tag_values(track, &opts) {
                self.files[*i].set(field, value);
            }
            if let Some(c) = &cover {
                self.files[*i].set_cover(CoverEdit::Set(c.clone()));
            }
        }
        let mut errors = Vec::new();
        let written = self.write_files(&sel, &mut errors);
        self.history.commit(&self.files, pending);
        self.finish("MusicBrainz: tagged", written, errors);
    }
}

/// Spinner + busy text, or the last error.
fn status_line(ui: &mut egui::Ui, d: &LookupDialog) {
    if let Some(b) = &d.busy {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(b);
        });
    } else if let Some(e) = &d.error {
        ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str) -> AudioFile {
        AudioFile::empty(format!(r"C:\m\{name}.mp3"))
    }

    fn track(title: &str) -> TrackRef {
        TrackRef {
            disc: 1,
            disc_total: 1,
            track: 1,
            track_total: 1,
            title: title.into(),
            artist: String::new(),
            length_secs: None,
        }
    }

    fn names(slots: &[Slot]) -> Vec<String> {
        slots
            .iter()
            .map(|s| {
                s.as_ref()
                    .map(|p| crate::model::stem_of(p))
                    .unwrap_or("-".into())
            })
            .collect()
    }

    #[test]
    fn initial_order_uses_track_tags_when_complete() {
        let mk = |name: &str, disc: &str, track: &str| {
            let mut f = file(name);
            f.set(Field::Disc, disc);
            f.set(Field::Track, track);
            f
        };
        let a = mk("a", "2", "1");
        let b = mk("b", "1", "10");
        let c = mk("c", "1", "2");
        let order: Vec<Slot> = initial_order(&[&a, &b, &c]).into_iter().map(Some).collect();
        assert_eq!(names(&order), ["c", "b", "a"]);

        // One file without a track number: keep the File List order.
        let d = file("d");
        let order: Vec<Slot> = initial_order(&[&a, &d, &c]).into_iter().map(Some).collect();
        assert_eq!(names(&order), ["a", "d", "c"]);
    }

    #[test]
    fn matches_by_title_with_gaps_and_leftovers() {
        let f1 = file("01 - Queen - Bohemian Rhapsody");
        let f2 = file("02 - Queen - Love of My Life");
        let mut f3 = file("track3");
        f3.set(Field::Title, "You're My Best Friend"); // title tag wins over name
        let junk = file("unrelated recording");
        let tracks = [
            track("Death on Two Legs"),
            track("You’re My Best Friend"), // curly apostrophe still matches
            track("Love of My Life"),
            track("Bohemian Rhapsody"),
        ];
        let slots = match_by_title(&[&f1, &f2, &f3, &junk], &tracks);
        assert_eq!(
            names(&slots),
            [
                "-",
                "track3",
                "02 - Queen - Love of My Life",
                "01 - Queen - Bohemian Rhapsody",
                "unrelated recording", // unmatched files are kept at the end
            ]
        );
    }

    #[test]
    fn shortening() {
        assert_eq!(short("abc", 5), "abc");
        assert_eq!(short("abcdefgh", 5), "abcd…");
    }
}
