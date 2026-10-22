//! Core data model: the tag fields we edit and the in-memory representation
//! of one audio file in the File List.
//!
//! RE notes (Mp3tag.exe, Ghidra via REA):
//! * Mp3tag addresses tag fields by upper-case names such as `TITLE`,
//!   `ARTIST`, `ALBUM` and exposes them to format strings as `%title%`.
//! * "Technical" read-only values use a leading underscore, e.g. the strings
//!   `_filename`, `_filename_ext`, `_DIRECTORY`, `_TAG` and `_length` were
//!   found in `.rdata` (around 0x14093ff60 / 0x1409321a0 / 0x140957518).
//!   The export templates shipped next to the exe additionally use
//!   `%_path%`, `%_folderpath%`, `%_file_size%`, `%_file_mod_date%` and
//!   `%_length_seconds%`. We implement the same names so that existing
//!   Mp3tag format strings and `.mte` templates keep working.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::cover::{CoverEdit, CoverSummary};

/// The editable tag fields shown in the Tag Panel and File List.
///
/// Mp3tag supports arbitrary custom fields; to keep this project readable we
/// support the common "standard" fields. Adding a new one only requires a new
/// variant here plus a line in [`Field::ALL`], [`Field::key`], [`Field::label`]
/// and the mapping in `tag_io.rs`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Field {
    Title,
    Artist,
    Album,
    AlbumArtist,
    Year,
    Track,
    Disc,
    Genre,
    Comment,
    Composer,
}

impl Field {
    /// Every field, in the order the Tag Panel displays them.
    pub const ALL: [Field; 10] = [
        Field::Title,
        Field::Artist,
        Field::Album,
        Field::AlbumArtist,
        Field::Year,
        Field::Track,
        Field::Disc,
        Field::Genre,
        Field::Comment,
        Field::Composer,
    ];

    /// The lower-case placeholder name used in format strings: `%title%`.
    /// These match Mp3tag's field names so existing format strings work.
    pub fn key(self) -> &'static str {
        match self {
            Field::Title => "title",
            Field::Artist => "artist",
            Field::Album => "album",
            Field::AlbumArtist => "albumartist",
            Field::Year => "year",
            Field::Track => "track",
            Field::Disc => "discnumber",
            Field::Genre => "genre",
            Field::Comment => "comment",
            Field::Composer => "composer",
        }
    }

    /// Human readable label for the UI.
    pub fn label(self) -> &'static str {
        match self {
            Field::Title => "Title",
            Field::Artist => "Artist",
            Field::Album => "Album",
            Field::AlbumArtist => "Album Artist",
            Field::Year => "Year",
            Field::Track => "Track",
            Field::Disc => "Disc",
            Field::Genre => "Genre",
            Field::Comment => "Comment",
            Field::Composer => "Composer",
        }
    }

    /// Parse a field name as written in format strings or `.mta` action
    /// files (case-insensitive). Mp3tag also accepts a few aliases
    /// (e.g. `ALBUM ARTIST`, `BAND`), which we map here.
    pub fn from_key(name: &str) -> Option<Field> {
        let lower = name.trim().to_ascii_lowercase();
        let f = match lower.as_str() {
            "title" => Field::Title,
            "artist" => Field::Artist,
            "album" => Field::Album,
            "albumartist" | "album artist" | "band" => Field::AlbumArtist,
            "year" | "date" => Field::Year,
            "track" | "tracknumber" => Field::Track,
            "discnumber" | "disc" => Field::Disc,
            "genre" => Field::Genre,
            "comment" => Field::Comment,
            "composer" => Field::Composer,
            _ => return None,
        };
        Some(f)
    }
}

/// One audio file as shown in the File List.
///
/// `tags` is the *working copy*: edits made in the UI are applied here first
/// and `dirty` is set until the file is written back to disk.
#[derive(Clone, Debug)]
pub struct AudioFile {
    /// Absolute path of the file on disk.
    pub path: PathBuf,
    /// Current (possibly unsaved) tag values. Missing key == empty field.
    pub tags: BTreeMap<Field, String>,
    /// Which tag formats were found in the file, e.g. "ID3v2, ID3v1".
    /// Shown in the "Tag" column (Mp3tag's `%_tag%`).
    pub tag_types: String,
    /// Audio duration in whole seconds.
    pub duration_secs: u64,
    /// Audio bitrate in kbit/s (if the format reports one).
    pub bitrate_kbps: Option<u32>,
    /// Sample rate in Hz.
    pub sample_rate: Option<u32>,
    /// File size in bytes.
    pub file_size: u64,
    /// Last-modified timestamp of the file.
    pub modified: Option<SystemTime>,
    /// Summary of the embedded cover art (None = no pictures in the tag).
    pub cover: Option<CoverSummary>,
    /// Cover change waiting to be written by the next save.
    pub cover_edit: Option<CoverEdit>,
    /// `true` when `tags` or `cover_edit` contain changes that have not been
    /// saved yet.
    pub dirty: bool,
    /// Set when the file could not be parsed; displayed in the status bar.
    pub error: Option<String>,
}

impl AudioFile {
    /// Create an entry with no tag data (used when parsing fails, and in tests).
    pub fn empty(path: impl Into<PathBuf>) -> Self {
        AudioFile {
            path: path.into(),
            tags: BTreeMap::new(),
            tag_types: String::new(),
            duration_secs: 0,
            bitrate_kbps: None,
            sample_rate: None,
            file_size: 0,
            modified: None,
            cover: None,
            cover_edit: None,
            dirty: false,
            error: None,
        }
    }

    /// Read a field value ("" when absent).
    pub fn get(&self, field: Field) -> &str {
        self.tags.get(&field).map(String::as_str).unwrap_or("")
    }

    /// Change a field value in the working copy. Empty strings remove the
    /// field. Marks the file dirty only if the value really changed.
    pub fn set(&mut self, field: Field, value: impl Into<String>) {
        let value = value.into();
        if self.get(field) == value {
            return;
        }
        if value.is_empty() {
            self.tags.remove(&field);
        } else {
            self.tags.insert(field, value);
        }
        self.dirty = true;
    }

    /// Queue a cover change for the next save and mark the file dirty.
    pub fn set_cover(&mut self, edit: CoverEdit) {
        // Removing a cover that doesn't exist is not a change.
        if edit == CoverEdit::Remove && self.cover.is_none() {
            self.cover_edit = None;
            return;
        }
        self.cover_edit = Some(edit);
        self.dirty = true;
    }

    /// Text for the Cover column: what's in the file, or the pending change.
    pub fn cover_text(&self) -> String {
        match (&self.cover_edit, &self.cover) {
            (Some(CoverEdit::Set(_)), _) => "(new cover, unsaved)".into(),
            (Some(CoverEdit::Remove), _) => "(removed, unsaved)".into(),
            (None, Some(c)) => c.describe(),
            (None, None) => String::new(),
        }
    }

    /// File name without extension (Mp3tag: `%_filename%`).
    pub fn filename(&self) -> String {
        stem_of(&self.path)
    }

    /// File name including extension (Mp3tag: `%_filename_ext%`).
    pub fn filename_ext(&self) -> String {
        self.path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Extension without the dot, e.g. "mp3" (Mp3tag: `%_extension%`).
    pub fn extension(&self) -> String {
        self.path
            .extension()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Folder that contains the file, with a trailing separator
    /// (Mp3tag: `%_folderpath%`).
    pub fn folder_path(&self) -> String {
        match self.path.parent() {
            Some(p) => {
                let mut s = p.to_string_lossy().into_owned();
                if !s.ends_with(std::path::MAIN_SEPARATOR) {
                    s.push(std::path::MAIN_SEPARATOR);
                }
                s
            }
            None => String::new(),
        }
    }

    /// Name of the containing folder only (Mp3tag: `%_directory%`).
    pub fn directory(&self) -> String {
        self.path
            .parent()
            .and_then(Path::file_name)
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Duration formatted as `m:ss` (or `h:mm:ss`) like the Length column.
    pub fn length_string(&self) -> String {
        let s = self.duration_secs;
        if s >= 3600 {
            format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
        } else {
            format!("{}:{:02}", s / 60, s % 60)
        }
    }

    /// Resolve a `%placeholder%` name (without the percent signs) to its
    /// value. Returns `None` for unknown names; callers treat that as "".
    ///
    /// This is the single lookup point used by the scripting engine, the
    /// converters, the filter and the exporter.
    pub fn placeholder(&self, name: &str) -> Option<String> {
        let lower = name.to_ascii_lowercase();
        if let Some(field) = Field::from_key(&lower) {
            return Some(self.get(field).to_string());
        }
        let v = match lower.as_str() {
            "_filename" => self.filename(),
            "_filename_ext" => self.filename_ext(),
            "_extension" => self.extension(),
            "_path" => self.path.to_string_lossy().into_owned(),
            "_folderpath" => self.folder_path(),
            "_directory" => self.directory(),
            "_parent_directory" => self
                .path
                .parent()
                .and_then(Path::parent)
                .and_then(Path::file_name)
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            "_length" => self.length_string(),
            "_length_seconds" => self.duration_secs.to_string(),
            "_bitrate" => self.bitrate_kbps.map(|b| b.to_string()).unwrap_or_default(),
            "_samplerate" => self.sample_rate.map(|r| r.to_string()).unwrap_or_default(),
            "_file_size" => self.file_size.to_string(),
            "_file_mod_date" => self
                .modified
                .map(|t| {
                    let dt: chrono::DateTime<chrono::Local> = t.into();
                    dt.format("%d.%m.%Y %H:%M").to_string()
                })
                .unwrap_or_default(),
            "_tag" => self.tag_types.clone(),
            // Number of embedded pictures; e.g. filter with `_covers:0`.
            "_covers" => self.cover.as_ref().map_or(0, |c| c.count).to_string(),
            _ => return None,
        };
        Some(v)
    }
}

/// File stem helper shared by several modules.
pub fn stem_of(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_marks_dirty_only_on_change() {
        let mut f = AudioFile::empty("C:/music/a.mp3");
        f.set(Field::Title, "");
        assert!(!f.dirty, "setting empty on empty is not a change");
        f.set(Field::Title, "Song");
        assert!(f.dirty);
        assert_eq!(f.get(Field::Title), "Song");
    }

    #[test]
    fn placeholders_resolve() {
        let mut f = AudioFile::empty("C:/music/Band/01 Song.mp3");
        f.set(Field::Artist, "Band");
        f.duration_secs = 125;
        assert_eq!(f.placeholder("ARTIST").as_deref(), Some("Band"));
        assert_eq!(f.placeholder("_filename").as_deref(), Some("01 Song"));
        assert_eq!(f.placeholder("_extension").as_deref(), Some("mp3"));
        assert_eq!(f.placeholder("_directory").as_deref(), Some("Band"));
        assert_eq!(f.placeholder("_length").as_deref(), Some("2:05"));
        assert_eq!(f.placeholder("nope"), None);
    }
}
