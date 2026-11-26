//! The "Convert" menu: Tag -> Filename, Filename -> Tag and Tag -> Tag.
//!
//! RE notes: the English language file shipped with Mp3tag lists these menu
//! entries as `_C_MNU_CON_TTF` (Tag - Filename, Alt+1), `_C_MNU_CON_FTT`
//! (Filename - Tag, Alt+2), `_C_MNU_CON_FTF` (Filename - Filename, Alt+3),
//! `_C_MNU_CON_TFF` (Text file - Tag, Alt+4) and `_C_MNU_CON_TTT`
//! (Tag - Tag, Alt+5). We implement the three most used ones with the same
//! keyboard shortcuts.
//!
//! All functions here are *pure* (they compute results but never touch the
//! disk) except [`rename_file`]. That lets the UI show a preview first.

use std::path::{Path, PathBuf};

use regex::Regex;

use crate::model::{AudioFile, Field};
use crate::script::{self, INVALID_FILENAME_CHARS, ScriptError};

/// Why a Tag -> Filename, Filename -> Tag or rename step failed.
#[derive(Debug, thiserror::Error)]
pub enum ConvertError {
    /// The format string has a syntax error. `#[from]` lets `?` convert a
    /// `ScriptError` into this variant automatically.
    #[error(transparent)]
    Script(#[from] ScriptError),
    /// Tag -> Filename rendered nothing usable as a name.
    #[error("The format string produced an empty file name")]
    EmptyFileName,
    /// The rename target is taken by another file.
    #[error("{} already exists", .0.display())]
    AlreadyExists(PathBuf),
    /// Creating the target folder or renaming failed.
    #[error("{}: {source}", path.display())]
    Io {
        /// The path being created or renamed to.
        path: PathBuf,
        /// The underlying OS error.
        source: std::io::Error,
    },
    /// A Filename -> Tag pattern with a `%` that is never closed.
    #[error("Unterminated %placeholder% in pattern")]
    UnterminatedPattern,
    /// The pattern compiled to an invalid regular expression.
    #[error(transparent)]
    Regex(#[from] regex::Error),
    /// The file name does not fit the Filename -> Tag pattern.
    #[error("\"{0}\" does not match the pattern")]
    NoMatch(String),
}

// ---------------------------------------------------------------------------
// Tag -> Filename
// ---------------------------------------------------------------------------

/// Compute the new path for `file` from a format string such as
/// `%artist% - %title%` or `%album%\$num(%track%,2) %title%`.
///
/// * A backslash in the result creates sub-folders (relative to the file's
///   current folder), exactly like Mp3tag.
/// * Characters illegal in Windows file names are removed from each path
///   component, and trailing dots/spaces are trimmed.
/// * The original extension is always kept.
///
/// # Errors
///
/// Returns [`ConvertError::Script`] for a format syntax error and
/// [`ConvertError::EmptyFileName`] if nothing usable was rendered.
pub fn tag_to_filename(file: &AudioFile, format: &str) -> Result<PathBuf, ConvertError> {
    let rendered = script::render(format, &|n| file.placeholder(n))?;

    // Detect an absolute target like "D:\Music\..." before sanitising, since
    // the ':' in the drive letter would otherwise be stripped.
    let (base, rest): (PathBuf, &str) = match absolute_prefix(&rendered) {
        Some(prefix_len) => (
            PathBuf::from(&rendered[..prefix_len]),
            &rendered[prefix_len..],
        ),
        None => (
            file.path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default(),
            rendered.as_str(),
        ),
    };

    let components: Vec<String> = rest
        .split(['\\', '/'])
        .map(sanitize_component)
        .filter(|c| !c.is_empty())
        .collect();
    let Some((name, dirs)) = components.split_last() else {
        return Err(ConvertError::EmptyFileName);
    };

    let mut path = base;
    for d in dirs {
        path.push(d);
    }
    let ext = file.extension();
    if ext.is_empty() {
        path.push(name);
    } else {
        path.push(format!("{name}.{ext}"));
    }
    Ok(path)
}

/// Length of a leading `X:\` drive prefix (Windows absolute path), if any.
fn absolute_prefix(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
    {
        Some(3)
    } else {
        None
    }
}

/// Remove characters that Windows forbids in a path component.
pub fn sanitize_component(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .filter(|c| !INVALID_FILENAME_CHARS.contains(c) && !c.is_control())
        .collect();
    // Windows silently drops trailing dots and spaces, which would confuse
    // later lookups, so trim them ourselves.
    cleaned.trim().trim_end_matches(['.', ' ']).to_string()
}

/// Rename `file` on disk to `new_path`, creating sub-folders as needed, and
/// update `file.path` on success. Refuses to overwrite an existing file.
///
/// # Errors
///
/// Returns [`ConvertError::AlreadyExists`] if `new_path` is taken, or
/// [`ConvertError::Io`] if a folder cannot be created or the rename fails.
pub fn rename_file(file: &mut AudioFile, new_path: &Path) -> Result<(), ConvertError> {
    if file.path == new_path {
        return Ok(());
    }
    // A case-only rename ("a.mp3" -> "A.mp3") reports "exists" on Windows,
    // so only treat it as a conflict when the paths differ ignoring case.
    let same_ignoring_case = file
        .path
        .to_string_lossy()
        .eq_ignore_ascii_case(&new_path.to_string_lossy());
    if new_path.exists() && !same_ignoring_case {
        return Err(ConvertError::AlreadyExists(new_path.to_path_buf()));
    }
    if let Some(parent) = new_path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| ConvertError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    std::fs::rename(&file.path, new_path).map_err(|source| ConvertError::Io {
        path: new_path.to_path_buf(),
        source,
    })?;
    file.path = new_path.to_path_buf();
    Ok(())
}

// ---------------------------------------------------------------------------
// Filename -> Tag
// ---------------------------------------------------------------------------

/// A compiled Filename -> Tag pattern such as `%track% - %artist% - %title%`.
///
/// Each `%field%` becomes a lazy regex capture group; literal text between
/// placeholders must match exactly. `%dummy%` (or any unknown name) matches
/// text that should be ignored - the same convention Mp3tag uses.
pub struct FilenamePattern {
    regex: Regex,
    /// For capture group `i + 1`: the field it fills (None = ignore).
    groups: Vec<Option<Field>>,
    /// Number of path components the pattern spans (1 + number of `\`).
    components: usize,
}

impl FilenamePattern {
    /// Compile a pattern such as `%track% - %artist% - %title%`.
    ///
    /// # Errors
    ///
    /// Returns [`ConvertError::UnterminatedPattern`] for an unclosed `%`, or
    /// [`ConvertError::Regex`] if the generated regex is rejected.
    pub fn compile(pattern: &str) -> Result<Self, ConvertError> {
        let mut regex_src = String::from("^");
        let mut groups = Vec::new();
        let mut rest = pattern;
        while let Some(start) = rest.find('%') {
            regex_src.push_str(&escape_literal(&rest[..start]));
            let after = &rest[start + 1..];
            let end = after.find('%').ok_or(ConvertError::UnterminatedPattern)?;
            let name = &after[..end];
            regex_src.push_str("(.*?)");
            groups.push(Field::from_key(name));
            rest = &after[end + 1..];
        }
        regex_src.push_str(&escape_literal(rest));
        regex_src.push('$');

        let components = pattern.matches(['\\', '/']).count() + 1;
        let regex = Regex::new(&regex_src)?;
        Ok(FilenamePattern {
            regex,
            groups,
            components,
        })
    }

    /// Apply the pattern to a file's name (without extension). Returns the
    /// field values that would be set.
    ///
    /// # Errors
    ///
    /// Returns [`ConvertError::NoMatch`] if the name doesn't fit.
    pub fn extract(&self, file: &AudioFile) -> Result<Vec<(Field, String)>, ConvertError> {
        let subject = trailing_components(&file.path, self.components);
        let caps = self
            .regex
            .captures(&subject)
            .ok_or_else(|| ConvertError::NoMatch(subject.clone()))?;
        let mut out = Vec::with_capacity(self.groups.len());
        for (i, field) in self.groups.iter().enumerate() {
            if let (Some(field), Some(m)) = (field, caps.get(i + 1)) {
                out.push((*field, m.as_str().trim().to_string()));
            }
        }
        Ok(out)
    }
}

/// Escape literal pattern text for the regex, treating `/` and `\` as the
/// same path separator.
fn escape_literal(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '\\' | '/' => r"[\\/]".to_string(),
            other => regex::escape(&other.to_string()),
        })
        .collect()
}

/// The last `n` path components of `path`, without the file extension,
/// joined by `\`. E.g. n=2 on `C:\Music\Queen\01 Song.mp3` -> `Queen\01 Song`.
fn trailing_components(path: &Path, n: usize) -> String {
    let stem = crate::model::stem_of(path);
    let mut parts = vec![stem];
    let mut dir = path.parent();
    while parts.len() < n {
        match dir {
            Some(d) => {
                if let Some(name) = d.file_name() {
                    parts.push(name.to_string_lossy().into_owned());
                }
                dir = d.parent();
            }
            None => break,
        }
    }
    parts.reverse();
    parts.join("\\")
}

// ---------------------------------------------------------------------------
// Tag -> Tag
// ---------------------------------------------------------------------------

/// Compute a new value for one field from a format string, e.g. set
/// ALBUMARTIST to `$if2(%albumartist%,%artist%)`.
///
/// # Errors
///
/// Returns a [`ScriptError`] if `format` has a syntax error.
pub fn tag_to_tag(file: &AudioFile, format: &str) -> Result<String, ScriptError> {
    script::render(format, &|n| file.placeholder(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> AudioFile {
        let mut f = AudioFile::empty(r"C:\Music\Queen\03 - Queen - Bohemian Rhapsody.mp3");
        f.set(Field::Artist, "Queen");
        f.set(Field::Title, "Bohemian: Rhapsody?");
        f.set(Field::Track, "3/12");
        f.set(Field::Album, "A Night at the Opera");
        f
    }

    #[test]
    fn tag_to_filename_sanitises_and_keeps_extension() {
        let p = tag_to_filename(&sample(), "$num(%track%,2) %artist% - %title%").unwrap();
        assert!(p.ends_with("03 Queen - Bohemian Rhapsody.mp3"), "{p:?}");
    }

    #[test]
    fn tag_to_filename_creates_subfolders() {
        let p = tag_to_filename(&sample(), r"%album%\%title%").unwrap();
        let s = p.to_string_lossy().replace('/', "\\");
        assert!(
            s.ends_with(r"A Night at the Opera\Bohemian Rhapsody.mp3"),
            "{s}"
        );
    }

    #[test]
    fn filename_to_tag_basic() {
        let pat = FilenamePattern::compile("%track% - %artist% - %title%").unwrap();
        let got = pat.extract(&sample()).unwrap();
        assert_eq!(
            got,
            vec![
                (Field::Track, "03".into()),
                (Field::Artist, "Queen".into()),
                (Field::Title, "Bohemian Rhapsody".into()),
            ]
        );
    }

    #[test]
    fn filename_to_tag_with_folder_and_dummy() {
        let pat = FilenamePattern::compile(r"%album%\%dummy% - %dummy% - %title%").unwrap();
        let got = pat.extract(&sample()).unwrap();
        assert_eq!(
            got,
            vec![
                (Field::Album, "Queen".into()),
                (Field::Title, "Bohemian Rhapsody".into())
            ]
        );
    }

    #[test]
    fn filename_to_tag_mismatch() {
        let pat = FilenamePattern::compile("%artist% __ %title%").unwrap();
        assert!(matches!(
            pat.extract(&sample()),
            Err(ConvertError::NoMatch(_))
        ));
    }
}
