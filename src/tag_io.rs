//! Reading, writing and removing tags on disk.
//!
//! RE notes: Mp3tag.exe contains its own tag codecs (strings such as
//! "Invalid ID3v2.4 extended header", "Setting VorbisComment block failed.",
//! "APEv2", "ID3v1" were found in `.rdata`, and it statically links
//! "Xiph.Org libVorbis 1.3.7"). Re-implementing those parsers would be a huge
//! project by itself, so we delegate the byte-level work to the `lofty`
//! crate, which covers the same formats (ID3v1/v2, APEv2, Vorbis Comments,
//! MP4 ilst, RIFF INFO, AIFF text).
//!
//! lofty exposes a format-independent `Tag` with `ItemKey`s; we map our
//! [`Field`] enum onto those keys below.

use std::path::{Path, PathBuf};

use lofty::config::WriteOptions;
use lofty::error::{FileEncodingError, FileParseError};
// The prelude's `AudioFile` trait (needed for `.properties()`) is shadowed
// by our own `model::AudioFile` struct, so import the trait anonymously.
use lofty::TextEncoding;
use lofty::file::AudioFile as _;
use lofty::id3::v2::{Frame, FrameId, Id3v2Tag, TextInformationFrame};
use lofty::picture::{Picture, PictureType};
use lofty::prelude::*;
use lofty::tag::{Tag, TagType};

use crate::cover::{self, CoverEdit, CoverFormat, CoverSummary};
use crate::model::{AudioFile, Field};

/// Why reading, writing or removing a tag failed.
#[derive(Debug, thiserror::Error)]
pub enum TagIoError {
    /// lofty could not read or parse the file.
    #[error(transparent)]
    Parse(#[from] FileParseError),
    /// lofty could not write or strip a tag.
    #[error(transparent)]
    Encode(#[from] FileEncodingError),
    /// Opening the file for writing failed.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The container has no tag format lofty can write.
    #[error("file format does not support tags")]
    TagsUnsupported,
    /// A pending cover is not an image format tags can carry.
    #[error("cover is not a JPEG/PNG/GIF/BMP image")]
    UnsupportedCover,
}

/// File extensions we list in the File List (lower-case, without dot).
/// This mirrors the formats lofty can tag.
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    "mp3", "flac", "ogg", "oga", "opus", "spx", "m4a", "m4b", "mp4", "aac", "ape", "wv", "mpc",
    "wav", "aif", "aiff",
];

/// `true` if the path has one of the [`SUPPORTED_EXTENSIONS`].
pub fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Map a simple (single-key) field to lofty's generic `ItemKey`.
/// Track and Disc are handled separately because they are split into
/// "number" and "total" keys (`3/12`).
fn item_key(field: Field) -> ItemKey {
    match field {
        Field::Title => ItemKey::TrackTitle,
        Field::Artist => ItemKey::TrackArtist,
        Field::Album => ItemKey::AlbumTitle,
        Field::AlbumArtist => ItemKey::AlbumArtist,
        // ID3v2.4 TDRC / Vorbis DATE / MP4 ©day all map to RecordingDate.
        Field::Year => ItemKey::RecordingDate,
        Field::Track => ItemKey::TrackNumber,
        Field::Disc => ItemKey::DiscNumber,
        Field::Genre => ItemKey::Genre,
        Field::Comment => ItemKey::Comment,
        Field::Composer => ItemKey::Composer,
    }
}

/// For Track/Disc return the companion "total" key.
fn total_key(field: Field) -> Option<ItemKey> {
    match field {
        Field::Track => Some(ItemKey::TrackTotal),
        Field::Disc => Some(ItemKey::DiscTotal),
        _ => None,
    }
}

/// Human-friendly name of a tag format for the "Tag" column.
fn tag_type_name(t: TagType) -> &'static str {
    match t {
        TagType::Ape => "APEv2",
        TagType::Id3v1 => "ID3v1",
        TagType::Id3v2 => "ID3v2",
        TagType::Mp4Ilst => "MP4",
        TagType::VorbisComments => "Vorbis",
        TagType::RiffInfo => "RIFF",
        TagType::AiffText => "AIFF",
        _ => "Other",
    }
}

/// Read one file from disk into an [`AudioFile`].
///
/// Never fails: unreadable files are still listed (like Mp3tag does) but
/// carry an `error` message so the user can see what went wrong.
pub fn read_file(path: &Path) -> AudioFile {
    let mut file = AudioFile::empty(path);

    // Basic filesystem metadata first, it is available even for broken files.
    if let Ok(meta) = std::fs::metadata(path) {
        file.file_size = meta.len();
        file.modified = meta.modified().ok();
    }

    let tagged = match lofty::read_from_path(path) {
        Ok(t) => t,
        Err(e) => {
            file.error = Some(e.to_string());
            return file;
        }
    };

    // Technical properties (Length, Bitrate, Sample rate columns).
    let props = tagged.properties();
    file.duration_secs = props.duration().as_secs();
    file.bitrate_kbps = props.audio_bitrate().or(props.overall_bitrate());
    file.sample_rate = props.sample_rate();

    // List all tag formats present, primary first.
    file.tag_types = tagged
        .tags()
        .iter()
        .map(|t| tag_type_name(t.tag_type()))
        .collect::<Vec<_>>()
        .join(", ");

    // Prefer the file's primary tag (e.g. ID3v2 for MP3); fall back to any
    // other tag (e.g. a lone ID3v1 tag).
    let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) else {
        return file;
    };

    for field in Field::ALL {
        let mut value = tag.get_string(item_key(field)).unwrap_or("").to_string();
        // Year: older ID3v2.3 files may only carry TYER, exposed as `Year`.
        if field == Field::Year && value.is_empty() {
            value = tag.get_string(ItemKey::Year).unwrap_or("").to_string();
        }
        // Track/Disc: present as "n/total" like Mp3tag does.
        if let Some(tk) = total_key(field)
            && let Some(total) = tag.get_string(tk).filter(|t| !t.is_empty())
        {
            value = format!("{value}/{total}");
        }
        if !value.is_empty() {
            file.tags.insert(field, value);
        }
    }

    // Cover art: remember only a summary (see `CoverSummary` for why).
    if let Some(front) = front_picture(tag) {
        file.cover = Some(CoverSummary {
            hash: cover::hash_bytes(front.data()),
            bytes: front.data().len(),
            format: CoverFormat::detect(front.data()),
            count: tag.picture_count() as usize,
        });
    }
    file
}

/// The picture shown as "the cover": the first front cover, or the first
/// picture of any type if the tag has no front cover.
fn front_picture(tag: &Tag) -> Option<&Picture> {
    tag.pictures()
        .iter()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or_else(|| tag.pictures().first())
}

/// Load the cover image bytes of one file (for display or extraction).
/// `Ok(None)` means the file has no cover.
///
/// # Errors
///
/// Returns [`TagIoError::Parse`] if the file cannot be parsed.
pub fn read_cover(path: &Path) -> Result<Option<Vec<u8>>, TagIoError> {
    let tagged = lofty::read_from_path(path)?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag());
    Ok(tag.and_then(front_picture).map(|p| p.data().to_vec()))
}

/// Apply a pending cover change to a lofty tag (used by [`write_file`]).
fn apply_cover_edit(tag: &mut Tag, edit: &CoverEdit) -> Result<(), TagIoError> {
    match edit {
        CoverEdit::Set(data) => {
            let format = CoverFormat::detect(data).ok_or(TagIoError::UnsupportedCover)?;
            // Replace the front cover only. Back covers, booklets etc. stay.
            // A file whose only picture has type "Other" is treated as having
            // that as its front cover (many taggers write "Other"), so it is
            // replaced instead of ending up with two covers.
            let only_other = tag
                .pictures()
                .iter()
                .all(|p| p.pic_type() == PictureType::Other);
            tag.remove_picture_type(PictureType::CoverFront);
            if only_other {
                tag.remove_picture_type(PictureType::Other);
            }
            let picture = Picture::unchecked(data.to_vec())
                .pic_type(PictureType::CoverFront)
                .mime_type(format.mime())
                .build();
            tag.push_picture(picture);
        }
        CoverEdit::Remove => {
            // Mp3tag's "Remove all covers": drop every picture.
            while tag.picture_count() > 0 {
                tag.remove_picture(0);
            }
        }
    }
    Ok(())
}

/// Write the working copy of `file.tags` back to disk.
///
/// Only the file's primary tag format is written (e.g. ID3v2.4 for MP3,
/// Vorbis Comments for FLAC/OGG). If the file has no tag yet, one is created.
///
/// # Errors
///
/// Returns [`TagIoError::Parse`] or [`TagIoError::Encode`] if the file
/// cannot be parsed or saved,
/// [`TagIoError::TagsUnsupported`] if it cannot hold a tag, and
/// [`TagIoError::UnsupportedCover`] for a pending cover of the wrong format.
pub fn write_file(file: &AudioFile) -> Result<(), TagIoError> {
    let mut tagged = lofty::read_from_path(&file.path)?;

    let tag_type = tagged.primary_tag_type();
    if tagged.primary_tag().is_none() {
        tagged.insert_tag(Tag::new(tag_type));
    }
    let tag = tagged
        .primary_tag_mut()
        .ok_or(TagIoError::TagsUnsupported)?;

    for field in Field::ALL {
        let value = file.get(field).trim();
        let key = item_key(field);

        // Always clear the old value(s) first so stale data cannot survive.
        tag.remove_key(key);
        if field == Field::Year {
            tag.remove_key(ItemKey::Year);
        }
        if let Some(tk) = total_key(field) {
            tag.remove_key(tk);
            if value.is_empty() {
                continue;
            }
            // Split "3/12" into number + total.
            let (num, total) = match value.split_once('/') {
                Some((n, t)) => (n.trim(), t.trim()),
                None => (value, ""),
            };
            if !num.is_empty() {
                tag.insert_text(key, num.to_string());
            }
            if !total.is_empty() {
                tag.insert_text(tk, total.to_string());
            }
            continue;
        }
        if !value.is_empty() {
            tag.insert_text(key, value.to_string());
        }
    }

    if let Some(edit) = &file.cover_edit {
        apply_cover_edit(tag, edit)?;
    }

    // ID3v2 (MP3, WAV, AIFF): lofty's generic tag turns track/disc numbers
    // into integers, so "01/04" would be written as "1/4". Mp3tag stores
    // exactly what you type, so write those two frames as raw text.
    if tag.tag_type() == TagType::Id3v2 {
        let mut id3: Id3v2Tag = tag.clone().into();
        for (field, frame_id) in [(Field::Track, "TRCK"), (Field::Disc, "TPOS")] {
            let value = file.get(field).trim();
            if value.is_empty() {
                continue; // already removed above
            }
            let id = FrameId::new(frame_id).expect("TRCK and TPOS are valid frame ids");
            id3.remove(&id).for_each(drop);
            id3.insert(Frame::Text(TextInformationFrame::new(
                id,
                TextEncoding::UTF8,
                value.to_string(),
            )));
        }
        id3.save_to_path(&file.path, WriteOptions::default())?;
        return Ok(());
    }

    tag.save_to_path(&file.path, WriteOptions::default())?;
    Ok(())
}

/// Remove *all* tag formats from a file (Mp3tag: File > Remove tag, Ctrl+R).
///
/// # Errors
///
/// Returns [`TagIoError::Parse`] if the file cannot be parsed,
/// [`TagIoError::Encode`] if a tag cannot be stripped, and [`TagIoError::Io`] if it cannot be opened for
/// writing.
pub fn remove_tags(path: &Path) -> Result<(), TagIoError> {
    let tagged = lofty::read_from_path(path)?;
    let types: Vec<TagType> = tagged.tags().iter().map(|t| t.tag_type()).collect();
    for t in types {
        // Workaround: lofty 0.25's `TagType::remove_from_path` opens the file
        // read-only and then fails with "failed to write to file". Opening a
        // read+write handle ourselves and using `remove_from` works.
        let mut handle = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?;
        t.remove_from(&mut handle, WriteOptions::default())?;
    }
    Ok(())
}

/// Recursively collect all supported audio files below `dir`, sorted by path.
/// Mp3tag's "Change directory" also includes sub-directories by default.
pub fn scan_directory(dir: &Path, recursive: bool) -> Vec<PathBuf> {
    let walker = walkdir::WalkDir::new(dir)
        .max_depth(if recursive { usize::MAX } else { 1 })
        .follow_links(false);
    let mut out: Vec<PathBuf> = walker
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file() && is_supported(e.path()))
        .map(|e| e.into_path())
        .collect();
    out.sort();
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Build a tiny but valid 8 kHz mono 16-bit PCM WAV file (0.1 s of silence).
    pub(crate) fn write_test_wav(path: &Path) {
        let samples: u32 = 800;
        let data_len = samples * 2;
        let mut b = Vec::new();
        b.extend_from_slice(b"RIFF");
        b.extend_from_slice(&(36 + data_len).to_le_bytes());
        b.extend_from_slice(b"WAVEfmt ");
        b.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
        b.extend_from_slice(&1u16.to_le_bytes()); // PCM
        b.extend_from_slice(&1u16.to_le_bytes()); // mono
        b.extend_from_slice(&8000u32.to_le_bytes()); // sample rate
        b.extend_from_slice(&16000u32.to_le_bytes()); // byte rate
        b.extend_from_slice(&2u16.to_le_bytes()); // block align
        b.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        b.extend_from_slice(b"data");
        b.extend_from_slice(&data_len.to_le_bytes());
        b.resize(b.len() + data_len as usize, 0);
        std::fs::write(path, b).unwrap();
    }

    /// End-to-end: write tags to a real file, read them back, remove them.
    #[test]
    fn round_trip_on_disk() {
        let dir = std::env::temp_dir().join(format!("tagforge_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.wav");
        write_test_wav(&path);

        let mut file = read_file(&path);
        assert!(file.error.is_none(), "{:?}", file.error);
        assert_eq!(file.sample_rate, Some(8000));

        file.set(Field::Title, "Bohemian Rhapsody");
        file.set(Field::Artist, "Queen");
        // Leading zeros must survive (ID3v2 path writes TRCK as raw text).
        file.set(Field::Track, "03/12");
        file.set(Field::Year, "1975");
        write_file(&file).unwrap();

        let back = read_file(&path);
        assert_eq!(back.get(Field::Title), "Bohemian Rhapsody");
        assert_eq!(back.get(Field::Artist), "Queen");
        assert_eq!(back.get(Field::Track), "03/12");
        assert_eq!(back.get(Field::Year), "1975");
        assert!(!back.tag_types.is_empty());

        // Clearing a field must remove it from the file.
        let mut edit = back.clone();
        edit.set(Field::Artist, "");
        write_file(&edit).unwrap();
        assert_eq!(read_file(&path).get(Field::Artist), "");

        // Cover art: add, replace, read back, remove.
        let red = crate::cover::tests::png(64, 64);
        let mut c = read_file(&path);
        c.set_cover(CoverEdit::Set(std::sync::Arc::new(red.clone())));
        write_file(&c).unwrap();
        let with_cover = read_file(&path);
        let summary = with_cover.cover.clone().expect("cover written");
        assert_eq!(summary.format, Some(CoverFormat::Png));
        assert_eq!(summary.count, 1);
        assert_eq!(read_cover(&path).unwrap().as_deref(), Some(&red[..]));

        let small = crate::cover::tests::png(8, 8);
        let mut r = with_cover.clone();
        r.set_cover(CoverEdit::Set(std::sync::Arc::new(small.clone())));
        write_file(&r).unwrap();
        let replaced = read_file(&path);
        assert_eq!(
            replaced.cover.as_ref().unwrap().count,
            1,
            "replaced, not added"
        );
        assert_eq!(read_cover(&path).unwrap().as_deref(), Some(&small[..]));

        let mut d = replaced.clone();
        d.set_cover(CoverEdit::Remove);
        write_file(&d).unwrap();
        assert!(read_file(&path).cover.is_none());
        assert_eq!(read_cover(&path).unwrap(), None);

        remove_tags(&path).unwrap();
        let stripped = read_file(&path);
        assert_eq!(stripped.get(Field::Title), "");
        assert!(stripped.tag_types.is_empty(), "{}", stripped.tag_types);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
