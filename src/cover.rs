//! Cover art helpers: detecting image formats, loading image files,
//! decoding for display, resizing ("Adjust cover"), and finding folder images.
//!
//! RE notes: Mp3tag's language file lists the cover features this module
//! re-creates:
//! * `_C_MNU_COVER_ADD` "Add cover...\tCtrl+Alt+A", `_C_MNU_COVER_REPLACE`,
//!   `_C_MNU_COVERS_REMOVE` "Remove all covers", `_C_MNU_COVER_ADJUST`
//! * `_M_STR_COVERVARIES` "Cover varies" and
//!   `_C_MANAGECOVERS_ACC_COVERINSOMEFILES` "Cover in {1} files"
//!   (multi-selection display)
//! * `_M_STR_ACTION_ADJUSTCOVER_*` "Adjust cover": max size, quality, format
//! * `_M_STR_ACTION_IMPORTCOVER` "Import cover from file" and
//!   `_M_STR_ACTION_EXPORTCOVER` "Export cover to file"
//!
//! Reading and writing pictures inside tags happens in `tag_io.rs`. This
//! module only deals with image bytes.

use std::hash::{Hash, Hasher};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::{ImageFormat, imageops::FilterType};
use lofty::picture::MimeType;

/// Why loading, decoding or re-encoding a cover image failed.
#[derive(Debug, thiserror::Error)]
pub enum CoverError {
    /// The image file could not be read.
    #[error("{}: {source}", path.display())]
    Io {
        /// The image file.
        path: PathBuf,
        /// The underlying OS error.
        source: std::io::Error,
    },
    /// The file is not one of the formats tags can carry.
    #[error("{}: not a JPEG/PNG/GIF/BMP image", .0.display())]
    NotAnImage(PathBuf),
    /// The file looks like an image but its header is truncated or corrupt.
    #[error("{}: {source}", path.display())]
    Corrupt {
        /// The image file.
        path: PathBuf,
        /// The decoder's error.
        source: image::ImageError,
    },
    /// Decoding or encoding in-memory image bytes failed.
    #[error(transparent)]
    Image(#[from] image::ImageError),
}

/// Image formats we accept as cover art (the ones tag formats commonly use).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverFormat {
    Jpeg,
    Png,
    Gif,
    Bmp,
}

impl CoverFormat {
    /// Sniff the format from the first bytes ("magic numbers"), not from
    /// a file extension, since covers inside tags have no file name.
    pub fn detect(data: &[u8]) -> Option<CoverFormat> {
        match image::guess_format(data).ok()? {
            ImageFormat::Jpeg => Some(CoverFormat::Jpeg),
            ImageFormat::Png => Some(CoverFormat::Png),
            ImageFormat::Gif => Some(CoverFormat::Gif),
            ImageFormat::Bmp => Some(CoverFormat::Bmp),
            _ => None,
        }
    }

    /// Short label for the UI and the Cover column.
    pub fn label(self) -> &'static str {
        match self {
            CoverFormat::Jpeg => "JPEG",
            CoverFormat::Png => "PNG",
            CoverFormat::Gif => "GIF",
            CoverFormat::Bmp => "BMP",
        }
    }

    /// File extension used by "Extract cover".
    pub fn extension(self) -> &'static str {
        match self {
            CoverFormat::Jpeg => "jpg",
            CoverFormat::Png => "png",
            CoverFormat::Gif => "gif",
            CoverFormat::Bmp => "bmp",
        }
    }

    /// The MIME type stored next to the picture in the tag.
    pub fn mime(self) -> MimeType {
        match self {
            CoverFormat::Jpeg => MimeType::Jpeg,
            CoverFormat::Png => MimeType::Png,
            CoverFormat::Gif => MimeType::Gif,
            CoverFormat::Bmp => MimeType::Bmp,
        }
    }
}

/// A short description of a file's cover, kept for every file in the list.
/// The image bytes themselves are *not* kept in memory (a library can have
/// thousands of files with ~100 KB-1 MB covers each). They are read from
/// disk again when the cover has to be shown.
#[derive(Clone, Debug, PartialEq)]
pub struct CoverSummary {
    /// Hash of the front cover's bytes, used to tell whether several
    /// selected files share the *same* cover.
    pub hash: u64,
    /// Size of the front cover in bytes.
    pub bytes: usize,
    /// Detected format of the front cover (None = unknown/unsupported).
    pub format: Option<CoverFormat>,
    /// Number of pictures in the tag (front, back, booklet...).
    pub count: usize,
}

impl CoverSummary {
    /// Text for the Cover column, e.g. "JPEG 84 KB" or "PNG 1.2 MB (+2)".
    pub fn describe(&self) -> String {
        let fmt = self.format.map_or("?", CoverFormat::label);
        let extra = if self.count > 1 {
            format!(" (+{})", self.count - 1)
        } else {
            String::new()
        };
        format!("{fmt} {}{extra}", human_size(self.bytes))
    }
}

/// A cover change that has not been written yet.
#[derive(Clone, Debug, PartialEq)]
pub enum CoverEdit {
    /// Replace the front cover with these image bytes. `Arc` makes it cheap
    /// to apply the same image to many selected files.
    Set(Arc<Vec<u8>>),
    /// Remove all pictures from the tag.
    Remove,
}

/// Stable hash of image bytes (only compared within one run, so the
/// std hasher is fine).
pub fn hash_bytes(data: &[u8]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}

/// "1.2 MB" / "84 KB" / "512 B".
pub fn human_size(bytes: usize) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", bytes / 1024)
    } else {
        format!("{bytes} B")
    }
}

/// Read an image file from disk for use as a cover. Rejects files that are
/// not JPEG/PNG/GIF/BMP or that cannot be decoded.
///
/// # Errors
///
/// Returns [`CoverError::Io`] if the file cannot be read,
/// [`CoverError::NotAnImage`] for other formats and [`CoverError::Corrupt`]
/// if the image header is damaged.
pub fn load_image_file(path: &Path) -> Result<Arc<Vec<u8>>, CoverError> {
    let io_error = |source| CoverError::Io {
        path: path.to_path_buf(),
        source,
    };
    let data = std::fs::read(path).map_err(io_error)?;
    if CoverFormat::detect(&data).is_none() {
        return Err(CoverError::NotAnImage(path.to_path_buf()));
    }
    // Decode the header to catch truncated or corrupt files early.
    image::ImageReader::new(Cursor::new(&data))
        .with_guessed_format()
        .map_err(io_error)?
        .into_dimensions()
        .map_err(|source| CoverError::Corrupt {
            path: path.to_path_buf(),
            source,
        })?;
    Ok(Arc::new(data))
}

/// Pixel size of an image without fully decoding it.
pub fn dimensions(data: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(Cursor::new(data))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// Decode image bytes to RGBA pixels for display, scaled down so the longer
/// side is at most `max_side` pixels (the texture doesn't need more).
/// Returns (width, height, rgba bytes).
///
/// # Errors
///
/// Returns [`CoverError::Image`] if the bytes cannot be decoded.
pub fn decode_for_display(data: &[u8], max_side: u32) -> Result<(u32, u32, Vec<u8>), CoverError> {
    let img = image::load_from_memory(data)?;
    let img = if img.width() > max_side || img.height() > max_side {
        img.thumbnail(max_side, max_side)
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Ok((rgba.width(), rgba.height(), rgba.into_raw()))
}

/// "Adjust cover": shrink an image so its longer side is at most `max_side`
/// pixels (keeping the aspect ratio), then re-encode it as JPEG at `quality`
/// (1-100). Images already small enough are re-encoded but not enlarged.
///
/// This matches Mp3tag's "Scale proportionally" + "max. size" mode. Its other
/// modes (crop/scale to square, keep original format) are not implemented.
///
/// # Errors
///
/// Returns [`CoverError::Image`] if decoding or JPEG encoding fails.
pub fn adjust(data: &[u8], max_side: u32, quality: u8) -> Result<Vec<u8>, CoverError> {
    let img = image::load_from_memory(data)?;
    let img = if img.width() > max_side || img.height() > max_side {
        img.resize(max_side, max_side, FilterType::Lanczos3)
    } else {
        img
    };
    // JPEG has no alpha channel; flatten to RGB first.
    let rgb = image::DynamicImage::ImageRgb8(img.to_rgb8());
    let mut out = Vec::new();
    let encoder =
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality.clamp(1, 100));
    rgb.write_with_encoder(encoder)?;
    Ok(out)
}

/// File names (without extension) checked by "Import cover from folder",
/// in priority order. These are the names most players and rippers use.
const FOLDER_IMAGE_NAMES: &[&str] = &["cover", "folder", "front", "albumart", "album"];
const FOLDER_IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "gif", "bmp"];

/// Find a cover image in `dir`, such as `cover.jpg` or `Folder.png` (the
/// name is matched case-insensitively). Returns None if there is none.
pub fn find_folder_image(dir: &Path) -> Option<PathBuf> {
    let entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .collect();
    for name in FOLDER_IMAGE_NAMES {
        for p in &entries {
            let stem = crate::model::stem_of(p).to_ascii_lowercase();
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            if stem == *name && FOLDER_IMAGE_EXTS.contains(&ext.as_str()) {
                return Some(p.clone());
            }
        }
    }
    None
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A small solid-colour PNG generated on the fly (no binary fixtures).
    pub(crate) fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([200, 30, 30, 255]));
        let mut out = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    #[test]
    fn detects_formats() {
        assert_eq!(CoverFormat::detect(&png(4, 4)), Some(CoverFormat::Png));
        assert_eq!(CoverFormat::detect(b"not an image"), None);
    }

    #[test]
    fn adjust_shrinks_and_converts_to_jpeg() {
        let big = png(1200, 600);
        let out = adjust(&big, 500, 85).unwrap();
        assert_eq!(CoverFormat::detect(&out), Some(CoverFormat::Jpeg));
        assert_eq!(dimensions(&out), Some((500, 250)));
        // Small images are not enlarged.
        let small = adjust(&png(100, 100), 500, 85).unwrap();
        assert_eq!(dimensions(&small), Some((100, 100)));
    }

    #[test]
    fn display_decode_is_bounded() {
        let (w, h, rgba) = decode_for_display(&png(1000, 500), 256).unwrap();
        assert_eq!((w, h), (256, 128));
        assert_eq!(rgba.len(), (w * h * 4) as usize);
    }

    #[test]
    fn finds_folder_image() {
        let dir = std::env::temp_dir().join(format!("tagforge_cover_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.txt"), "x").unwrap();
        assert_eq!(find_folder_image(&dir), None);
        std::fs::write(dir.join("Folder.PNG"), png(2, 2)).unwrap();
        std::fs::write(dir.join("cover.jpg"), png(2, 2)).unwrap();
        // "cover" has priority over "folder".
        assert_eq!(find_folder_image(&dir), Some(dir.join("cover.jpg")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sizes() {
        assert_eq!(human_size(500), "500 B");
        assert_eq!(human_size(86_000), "83 KB");
        assert_eq!(human_size(1_300_000), "1.2 MB");
    }
}
