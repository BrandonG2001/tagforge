//! File List filter (View > Filter, F3).
//!
//! Mp3tag's real filter has its own expression language
//! (`artist HAS queen AND year GREATER 1980`). We implement a simpler,
//! search-box style syntax that covers everyday use:
//!
//! * `queen`             - any column contains "queen" (case-insensitive)
//! * `artist:queen`      - the ARTIST field contains "queen"
//! * `_extension:flac`   - any `%placeholder%` name works before the colon
//! * `-live`             - exclude files where any column contains "live"
//! * `"night at"`        - double quotes keep spaces inside one term
//!
//! All terms must match (logical AND).

use crate::model::{AudioFile, Field};

#[derive(Clone, Debug, PartialEq)]
struct Term {
    /// Placeholder name to look in, or `None` for "any column".
    field: Option<String>,
    /// Lower-cased text to search for.
    needle: String,
    /// `true` for `-term` (must NOT match).
    negate: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Filter {
    terms: Vec<Term>,
}

impl Filter {
    /// Parse the user's query. An empty query matches everything.
    pub fn parse(query: &str) -> Filter {
        Filter {
            terms: tokenize(query)
                .into_iter()
                .filter_map(|tok| {
                    let (negate, tok) = match tok.strip_prefix('-') {
                        Some(rest) if !rest.is_empty() => (true, rest.to_string()),
                        _ => (false, tok),
                    };
                    let (field, needle) = match tok.split_once(':') {
                        Some((f, v)) if !f.is_empty() => (Some(f.to_string()), v.to_string()),
                        _ => (None, tok),
                    };
                    (!needle.is_empty()).then(|| Term {
                        field,
                        needle: needle.to_lowercase(),
                        negate,
                    })
                })
                .collect(),
        }
    }

    /// Does `file` pass the filter?
    pub fn matches(&self, file: &AudioFile) -> bool {
        self.terms.iter().all(|t| {
            let hit = match &t.field {
                Some(name) => file
                    .placeholder(name)
                    .is_some_and(|v| v.to_lowercase().contains(&t.needle)),
                None => {
                    file.filename_ext().to_lowercase().contains(&t.needle)
                        || Field::ALL
                            .iter()
                            .any(|f| file.get(*f).to_lowercase().contains(&t.needle))
                }
            };
            hit != t.negate
        })
    }
}

/// Split on whitespace, keeping "double quoted" parts together.
fn tokenize(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in s.chars() {
        match c {
            '"' => quoted = !quoted,
            c if c.is_whitespace() && !quoted => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> AudioFile {
        let mut f = AudioFile::empty(r"C:\m\Live at Wembley.flac");
        f.set(Field::Artist, "Queen");
        f.set(Field::Album, "A Night at the Opera");
        f
    }

    #[test]
    fn matching() {
        let f = file();
        assert!(Filter::parse("").matches(&f));
        assert!(Filter::parse("queen").matches(&f));
        assert!(Filter::parse("artist:QUEEN").matches(&f));
        assert!(!Filter::parse("title:queen").matches(&f));
        assert!(Filter::parse("_extension:flac").matches(&f));
        assert!(Filter::parse("\"night at\"").matches(&f));
        assert!(!Filter::parse("-wembley").matches(&f));
        assert!(Filter::parse("queen -abba").matches(&f));
    }
}
