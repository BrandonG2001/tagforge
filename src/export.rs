//! Export (File > Export, Ctrl+E): render the File List through a template
//! into a text file (CSV, HTML, playlist, ...).
//!
//! RE notes - the template format (`*.mte`) was reconstructed from the
//! samples in Mp3tag's `export\` folder (csv.mte, txt_taglist.mte, ...)
//! and the commented `data\empty.mte`:
//!
//! * `$filename(name,encoding)` - first directive; default output name and
//!   encoding. If `name` contains no dot it is just the extension
//!   (csv.mte uses `$filename(csv,utf-16)`).
//! * `$loop(expr)` ... `$loopend()` - repeat the body once per distinct
//!   value of `expr`. Loops can be nested (artist -> album -> track).
//! * Everything else is a normal format string (see `script.rs`),
//!   evaluated against the first file of the current loop group. Outside
//!   loops that is the first file overall, which is how headers/footers can
//!   use globals such as `%_date%` and `%_app%`.
//!
//! Extra placeholders available in templates:
//! `%_app%`, `%_date%`, `%_total_files%`, `%_counter%` (1-based loop index).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::model::AudioFile;
use crate::script::{self, ScriptError};

/// Why loading, parsing or rendering an export template failed.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    /// The template file could not be read.
    #[error("{}: {source}", path.display())]
    Io {
        /// The template file.
        path: PathBuf,
        /// The underlying OS error.
        source: std::io::Error,
    },
    /// A `$loop(`, `$loopend(` or `$filename(` with no closing `)`.
    /// `&'static str` = a string literal baked into the program, so no
    /// allocation is needed.
    #[error("Unclosed {0}(")]
    UnclosedDirective(&'static str),
    /// `$loopend()` with no open loop.
    #[error("$loopend() without matching $loop()")]
    UnmatchedLoopEnd,
    /// `$loop()` that is never closed.
    #[error("$loop() without matching $loopend()")]
    UnclosedLoop,
    /// A format string inside the template has a syntax error.
    #[error(transparent)]
    Script(#[from] ScriptError),
}

/// Output text encoding selected by `$filename(...,encoding)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Encoding {
    Utf8,
    /// UTF-16 little endian with BOM (what Windows/Excel expect for "utf-16").
    Utf16,
}

/// One node of a parsed template.
#[derive(Clone, Debug, PartialEq)]
enum TNode {
    /// A format string chunk.
    Text(String),
    /// `$loop(key)` ... `$loopend()`.
    Loop { key: String, children: Vec<TNode> },
}

/// A parsed `.mte` template.
#[derive(Clone, Debug)]
pub struct Template {
    /// Default output file name (from `$filename`), if any.
    pub default_name: Option<String>,
    pub encoding: Encoding,
    nodes: Vec<TNode>,
}

impl Template {
    /// Read and parse a `.mte` file.
    ///
    /// # Errors
    ///
    /// Returns [`ExportError::Io`] if the file cannot be read, or a parse
    /// error as described for [`Template::parse`].
    pub fn load(path: &Path) -> Result<Self, ExportError> {
        let bytes = std::fs::read(path).map_err(|source| ExportError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Template::parse(&String::from_utf8_lossy(&bytes))
    }

    /// Parse template source text.
    ///
    /// # Errors
    ///
    /// Returns [`ExportError::UnclosedDirective`], [`ExportError::UnmatchedLoopEnd`]
    /// or [`ExportError::UnclosedLoop`] for malformed directives.
    pub fn parse(src: &str) -> Result<Self, ExportError> {
        let mut default_name = None;
        let mut encoding = Encoding::Utf8;

        // Stack of open loops: (loop key, children collected so far).
        // The bottom entry is the top-level document.
        let mut stack: Vec<(String, Vec<TNode>)> = vec![(String::new(), Vec::new())];
        let mut text = String::new();
        let mut i = 0;

        // Push collected literal text into the innermost open container.
        fn flush(text: &mut String, stack: &mut [(String, Vec<TNode>)]) {
            if !text.is_empty() {
                let top = stack.last_mut().expect("stack never empty");
                top.1.push(TNode::Text(std::mem::take(text)));
            }
        }

        while i < src.len() {
            let rest = &src[i..];
            // Look ahead a few characters (only needed at a '$') to detect
            // directives case-insensitively.
            let lower: String = if rest.starts_with('$') {
                rest.chars()
                    .take(10)
                    .collect::<String>()
                    .to_ascii_lowercase()
            } else {
                String::new()
            };

            if lower.starts_with("$loopend(") {
                // `$loopend()` closes the innermost loop.
                let close = matching_paren(rest, "$loopend".len())
                    .ok_or(ExportError::UnclosedDirective("$loopend"))?;
                flush(&mut text, &mut stack);
                // The bottom entry is the document itself, so a loop can only
                // be closed while at least two entries are on the stack.
                if stack.len() < 2 {
                    return Err(ExportError::UnmatchedLoopEnd);
                }
                let (key, children) = stack.pop().expect("stack has >= 2 entries");
                stack
                    .last_mut()
                    .expect("stack never empty")
                    .1
                    .push(TNode::Loop { key, children });
                i += close + 1;
            } else if lower.starts_with("$loop(") {
                let open = "$loop".len();
                let close =
                    matching_paren(rest, open).ok_or(ExportError::UnclosedDirective("$loop"))?;
                // Only the first argument (the grouping key) is used; Mp3tag
                // allows an optional second "max count" argument which we ignore.
                let inner = &rest[open + 1..close];
                let key = split_top_level_comma(inner).0.to_string();
                flush(&mut text, &mut stack);
                stack.push((key, Vec::new()));
                i += close + 1;
            } else if lower.starts_with("$filename(") {
                let open = "$filename".len();
                let close = matching_paren(rest, open)
                    .ok_or(ExportError::UnclosedDirective("$filename"))?;
                let (name, enc) = split_top_level_comma(&rest[open + 1..close]);
                let name = name.trim();
                if !name.is_empty() {
                    default_name = Some(if name.contains('.') {
                        name.to_string()
                    } else {
                        format!("export.{name}")
                    });
                }
                if enc.trim().to_ascii_lowercase().starts_with("utf-16") {
                    encoding = Encoding::Utf16;
                }
                i += close + 1;
            } else {
                // Copy one (possibly multi-byte) character.
                let ch = rest
                    .chars()
                    .next()
                    .expect("loop runs only while input remains");
                text.push(ch);
                i += ch.len_utf8();
            }
        }
        flush(&mut text, &mut stack);
        // `let [x] = ... else` destructures a vector holding exactly one
        // entry; anything else means a `$loop()` was left open.
        let Ok([(_, nodes)]) = <[_; 1]>::try_from(stack) else {
            return Err(ExportError::UnclosedLoop);
        };
        Ok(Template {
            default_name,
            encoding,
            nodes,
        })
    }

    /// Render the template for `files` (in File List order).
    ///
    /// # Errors
    ///
    /// Returns [`ExportError::Script`] if a format string in the template has
    /// a syntax error.
    pub fn render(&self, files: &[&AudioFile]) -> Result<String, ExportError> {
        let globals = Globals {
            date: chrono::Local::now().format("%d.%m.%Y").to_string(),
            total: files.len(),
        };
        render_nodes(&self.nodes, files, &globals, 0)
    }

    /// Encode rendered text into bytes ready to be written.
    pub fn encode(&self, text: &str) -> Vec<u8> {
        match self.encoding {
            Encoding::Utf8 => text.as_bytes().to_vec(),
            Encoding::Utf16 => {
                let mut out = vec![0xFF, 0xFE]; // BOM (little endian)
                for unit in text.encode_utf16() {
                    out.extend_from_slice(&unit.to_le_bytes());
                }
                out
            }
        }
    }
}

/// Values shared by the whole export run.
struct Globals {
    date: String,
    total: usize,
}

fn render_nodes(
    nodes: &[TNode],
    files: &[&AudioFile],
    globals: &Globals,
    counter: usize,
) -> Result<String, ExportError> {
    let mut out = String::new();
    // Resolver: special export variables first, then the group's first file.
    let resolve = |name: &str| -> Option<String> {
        match name.to_ascii_lowercase().as_str() {
            "_app" => Some(env!("CARGO_PKG_NAME").to_string()),
            "_date" => Some(globals.date.clone()),
            "_total_files" => Some(globals.total.to_string()),
            "_counter" => Some(counter.to_string()),
            _ => files.first().and_then(|f| f.placeholder(name)),
        }
    };
    for node in nodes {
        match node {
            TNode::Text(t) => out.push_str(&script::render(t, &resolve)?),
            TNode::Loop { key, children } => {
                let parsed = script::parse(key)?;
                // Group files by key, preserving first-appearance order so
                // the export follows the File List's current sort order.
                let mut order: Vec<String> = Vec::new();
                let mut groups: HashMap<String, Vec<&AudioFile>> = HashMap::new();
                for f in files {
                    let k = script::eval(&parsed, &|n| f.placeholder(n));
                    groups
                        .entry(k.clone())
                        .or_insert_with(|| {
                            order.push(k);
                            Vec::new()
                        })
                        .push(*f);
                }
                for (idx, k) in order.iter().enumerate() {
                    out.push_str(&render_nodes(children, &groups[k], globals, idx + 1)?);
                }
            }
        }
    }
    Ok(out)
}

/// Given `s` and the byte index of an opening '(', return the index of the
/// matching ')' (handling nesting and 'quoted' text).
fn matching_paren(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    let mut quoted = false;
    for (i, c) in s.char_indices().skip_while(|(i, _)| *i < open) {
        match c {
            '\'' => quoted = !quoted,
            '(' if !quoted => depth += 1,
            ')' if !quoted => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// Split at the first comma that is not nested inside parentheses.
fn split_top_level_comma(s: &str) -> (&str, &str) {
    let mut depth = 0i32;
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => return (&s[..i], &s[i + 1..]),
            _ => {}
        }
    }
    (s, "")
}

/// List `*.mte` templates in a folder, sorted by name.
pub fn list_templates(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mte")))
        .collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Field;

    fn files() -> Vec<AudioFile> {
        let mk = |artist: &str, album: &str, title: &str| {
            let mut f = AudioFile::empty(format!(r"C:\m\{title}.mp3"));
            f.set(Field::Artist, artist);
            f.set(Field::Album, album);
            f.set(Field::Title, title);
            f
        };
        vec![
            mk("A", "X", "one"),
            mk("A", "Y", "two"),
            mk("B", "Z", "three"),
        ]
    }

    #[test]
    fn csv_like_template() {
        // Same shape as the shipped csv.mte.
        let t = Template::parse(
            "$filename(csv,utf-16)Title;Artist\n$loop(%_path%)%title%;%artist%\n$loopend()end",
        )
        .unwrap();
        assert_eq!(t.default_name.as_deref(), Some("export.csv"));
        assert_eq!(t.encoding, Encoding::Utf16);
        let fs = files();
        let refs: Vec<&AudioFile> = fs.iter().collect();
        assert_eq!(
            t.render(&refs).unwrap(),
            "Title;Artist\none;A\ntwo;A\nthree;B\nend"
        );
    }

    #[test]
    fn nested_loops_group() {
        let t =
            Template::parse("$loop(%artist%)[%artist%]$loop(%album%)<%album%>$loopend()$loopend()")
                .unwrap();
        let fs = files();
        let refs: Vec<&AudioFile> = fs.iter().collect();
        assert_eq!(t.render(&refs).unwrap(), "[A]<X><Y>[B]<Z>");
    }

    #[test]
    fn unbalanced_loops_error() {
        assert!(matches!(
            Template::parse("$loop(%a%)x"),
            Err(ExportError::UnclosedLoop)
        ));
        assert!(matches!(
            Template::parse("x$loopend()"),
            Err(ExportError::UnmatchedLoopEnd)
        ));
        assert!(matches!(
            Template::parse("$loop(%a%"),
            Err(ExportError::UnclosedDirective("$loop"))
        ));
    }

    /// Every template shipped in `data/export` must parse and render.
    /// (`cargo test` runs with the package root as working directory.)
    #[test]
    fn bundled_templates_render() {
        let fs = files();
        let refs: Vec<&AudioFile> = fs.iter().collect();
        let templates = list_templates(Path::new("data/export"));
        assert!(!templates.is_empty());
        for path in templates {
            let t = Template::load(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"));
            t.render(&refs).unwrap_or_else(|e| panic!("{path:?}: {e}"));
        }
    }

    #[test]
    fn utf16_has_bom() {
        let t = Template::parse("$filename(txt,utf-16)").unwrap();
        assert_eq!(&t.encode("A")[..], &[0xFF, 0xFE, b'A', 0]);
    }
}
