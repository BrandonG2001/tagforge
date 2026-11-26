//! Action groups (`*.mta` files) - batch operations such as "replace X with Y
//! in every field" or "convert to Mixed Case".
//!
//! RE notes - the on-disk format was reconstructed from the three sample
//! files shipped in `data\actions\` (Standard.mta, CD-R.mta,
//! Case conversion.mta). It is an INI-like file with one section per action:
//!
//! ```text
//! [#0]          <- action index (executed in ascending order)
//! T=2           <- action type
//! F=_ALL        <- target field: a field name, `_ALL` or `_FILENAME`
//! 1=Feat        <- type specific parameters 1..n
//! 2=feat
//! 3=0
//! ```
//!
//! Observed types:
//! * `T=1` Case conversion. `1=` mode, `2=` extra word-separator characters.
//!   The sample uses `1=1` together with separators `(-_`, which only makes
//!   sense for "Mixed Case". We therefore *infer* the mode numbering
//!   0=lower, 1=Mixed Case, 2=UPPER, 3=Sentence case. This is an assumption.
//! * `T=2` Replace. `1=` search, `2=` replacement, `3=` flags. All samples
//!   use `3=0`; we *assume* bit 0 means "case sensitive".
//!
//! Values may contain `\xHH` escapes for Latin-1 characters (CD-R.mta uses
//! `\xe4` for "ä", etc.), which we decode on load.
//!
//! Unknown action types are kept (so the UI can show them) but skipped when
//! running.

use std::path::Path;

use regex::RegexBuilder;

use crate::model::{AudioFile, Field};
use crate::script::{mixed_case, sentence_case};

/// Which field(s) an action touches.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// Every tag field (`_ALL`). Note: Mp3tag does *not* include the
    /// filename here; `_FILENAME` must be targeted explicitly.
    AllFields,
    /// The file name without extension (`_FILENAME`).
    Filename,
    /// A single tag field.
    Field(Field),
}

/// Case conversion modes (see module docs for the inferred numbering).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CaseMode {
    Lower,
    Mixed,
    Upper,
    Sentence,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ActionKind {
    CaseConversion {
        mode: CaseMode,
        separators: String,
    },
    Replace {
        from: String,
        to: String,
        case_sensitive: bool,
    },
    /// An action type we don't implement; `t` is the raw `T=` value.
    Unsupported {
        t: u32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Action {
    pub kind: ActionKind,
    pub target: Target,
}

impl Action {
    /// Short description for the UI, e.g. `Replace "Feat" -> "feat" in all fields`.
    pub fn describe(&self) -> String {
        let target = match &self.target {
            Target::AllFields => "all fields".to_string(),
            Target::Filename => "filename".to_string(),
            Target::Field(f) => f.label().to_string(),
        };
        match &self.kind {
            ActionKind::CaseConversion { mode, .. } => {
                format!("Case conversion ({mode:?}) in {target}")
            }
            ActionKind::Replace { from, to, .. } => {
                format!("Replace \"{from}\" -> \"{to}\" in {target}")
            }
            ActionKind::Unsupported { t } => format!("Unsupported action type {t} (skipped)"),
        }
    }

    /// Transform a single string according to this action.
    fn apply_to_str(&self, s: &str) -> String {
        match &self.kind {
            ActionKind::CaseConversion { mode, separators } => match mode {
                CaseMode::Lower => s.to_lowercase(),
                CaseMode::Upper => s.to_uppercase(),
                CaseMode::Mixed => mixed_case(s, separators),
                CaseMode::Sentence => sentence_case(s),
            },
            ActionKind::Replace {
                from,
                to,
                case_sensitive,
            } => {
                if from.is_empty() {
                    return s.to_string();
                }
                if *case_sensitive {
                    s.replace(from.as_str(), to)
                } else {
                    // Case-insensitive literal replace via an escaped regex.
                    let re = RegexBuilder::new(&regex::escape(from))
                        .case_insensitive(true)
                        .build()
                        .expect("escaped literal is always a valid regex");
                    re.replace_all(s, regex::NoExpand(to)).into_owned()
                }
            }
            ActionKind::Unsupported { .. } => s.to_string(),
        }
    }
}

/// A named list of actions loaded from one `.mta` file.
#[derive(Clone, Debug)]
pub struct ActionGroup {
    pub name: String,
    pub actions: Vec<Action>,
}

/// Result of running an action group on one file.
#[derive(Debug, Default, PartialEq)]
pub struct ActionOutcome {
    /// New file stem if a `_FILENAME` action changed it (caller renames).
    pub new_stem: Option<String>,
}

impl ActionGroup {
    /// Load an action group from disk. The group name is the file stem.
    ///
    /// # Errors
    ///
    /// Returns the OS error if the file cannot be read. Parsing itself never
    /// fails: unknown lines are skipped, as Mp3tag does.
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let bytes = std::fs::read(path)?;
        // Files may be UTF-8 or legacy ANSI; lossy decoding is good enough
        // because non-ASCII characters are normally written as \xHH escapes.
        let text = String::from_utf8_lossy(&bytes);
        Ok(ActionGroup {
            name: crate::model::stem_of(path),
            actions: parse_mta(&text),
        })
    }

    /// Run every action, in order, on `file`'s working copy.
    /// Tag changes are applied to `file` directly (marking it dirty); a
    /// filename change is returned so the caller can rename on disk.
    pub fn apply(&self, file: &mut AudioFile) -> ActionOutcome {
        let mut stem = file.filename();
        let original_stem = stem.clone();
        for action in &self.actions {
            match &action.target {
                Target::AllFields => {
                    for field in Field::ALL {
                        let new = action.apply_to_str(file.get(field));
                        file.set(field, new);
                    }
                }
                Target::Field(field) => {
                    let new = action.apply_to_str(file.get(*field));
                    file.set(*field, new);
                }
                Target::Filename => stem = action.apply_to_str(&stem),
            }
        }
        ActionOutcome {
            new_stem: (stem != original_stem).then_some(stem),
        }
    }
}

/// Parse the INI-like `.mta` text into actions sorted by their `[#n]` index.
pub fn parse_mta(text: &str) -> Vec<Action> {
    // Collect raw sections as (index, key/value pairs).
    let mut sections: Vec<(u32, Vec<(String, String)>)> = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(idx) = line.strip_prefix("[#").and_then(|l| l.strip_suffix(']')) {
            sections.push((idx.trim().parse().unwrap_or(u32::MAX), Vec::new()));
        } else if let Some((k, v)) = line.split_once('=')
            && let Some((_, kv)) = sections.last_mut()
        {
            // NB: values are *not* trimmed - a replacement of " " is meaningful.
            kv.push((k.trim().to_string(), decode_escapes(v)));
        }
    }
    sections.sort_by_key(|(i, _)| *i);

    sections
        .into_iter()
        .map(|(_, kv)| {
            let get = |key: &str| -> String {
                kv.iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone())
                    .unwrap_or_default()
            };
            let target = match get("F").to_ascii_uppercase().as_str() {
                "_ALL" | "" => Target::AllFields,
                "_FILENAME" => Target::Filename,
                other => match Field::from_key(other) {
                    Some(f) => Target::Field(f),
                    None => Target::AllFields,
                },
            };
            let t: u32 = get("T").trim().parse().unwrap_or(0);
            let kind = match t {
                1 => ActionKind::CaseConversion {
                    mode: match get("1").trim() {
                        "0" => CaseMode::Lower,
                        "2" => CaseMode::Upper,
                        "3" => CaseMode::Sentence,
                        _ => CaseMode::Mixed,
                    },
                    separators: get("2"),
                },
                2 => ActionKind::Replace {
                    from: get("1"),
                    to: get("2"),
                    case_sensitive: get("3").trim().parse::<u32>().unwrap_or(0) & 1 == 1,
                },
                other => ActionKind::Unsupported { t: other },
            };
            Action { kind, target }
        })
        .collect()
}

/// Decode `\xHH` escapes (Latin-1 code points) used inside `.mta` values.
/// Any other backslash is kept literally.
pub fn decode_escapes(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find("\\x") {
        out.push_str(&rest[..pos]);
        let hex = rest.get(pos + 2..pos + 4);
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
            Some(byte) => {
                // Latin-1 bytes map 1:1 onto the first 256 Unicode code points.
                out.push(byte as char);
                rest = &rest[pos + 4..];
            }
            None => {
                out.push_str("\\x");
                rest = &rest[pos + 2..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// List `*.mta` files in a folder, sorted by name.
pub fn list_groups(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut v: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("mta")))
        .collect();
    v.sort();
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    // Same structure as the shipped "CD-R.mta" / "Standard.mta" samples.
    const SAMPLE: &str = "[#1]\nT=2\nF=_ALL\n1=Feat\n2=feat\n3=0\n\n\
                          [#0]\nT=2\nF=_ALL\n1=_\n2= \n3=0\n\n\
                          [#2]\nT=2\nF=_FILENAME\n1=\\xe4\n2=ae\n3=0\n";

    #[test]
    fn parses_and_orders_sections() {
        let acts = parse_mta(SAMPLE);
        assert_eq!(acts.len(), 3);
        assert_eq!(
            acts[0].kind,
            ActionKind::Replace {
                from: "_".into(),
                to: " ".into(),
                case_sensitive: false
            }
        );
        assert_eq!(acts[2].target, Target::Filename);
        assert_eq!(
            acts[2].kind,
            ActionKind::Replace {
                from: "ä".into(),
                to: "ae".into(),
                case_sensitive: false
            }
        );
    }

    #[test]
    fn applies_to_fields_and_filename() {
        let group = ActionGroup {
            name: "t".into(),
            actions: parse_mta(SAMPLE),
        };
        let mut f = AudioFile::empty(r"C:\m\Bär.mp3");
        f.set(Field::Artist, "A_FEAT_B");
        let out = group.apply(&mut f);
        assert_eq!(f.get(Field::Artist), "A feat B");
        assert_eq!(out.new_stem.as_deref(), Some("Baer"));
    }

    /// Every action group shipped in `data/actions` must load with only
    /// supported action types.
    #[test]
    fn bundled_groups_load() {
        let groups = list_groups(Path::new("data/actions"));
        assert!(!groups.is_empty());
        for path in groups {
            let g = ActionGroup::load(&path).unwrap();
            assert!(!g.actions.is_empty(), "{path:?}");
            assert!(
                g.actions
                    .iter()
                    .all(|a| !matches!(a.kind, ActionKind::Unsupported { .. })),
                "{path:?}"
            );
        }
    }

    #[test]
    fn mixed_case_action() {
        let acts = parse_mta("[#0]\nT=1\nF=_ALL\n1=1\n2=(-_\n");
        let group = ActionGroup {
            name: "c".into(),
            actions: acts,
        };
        let mut f = AudioFile::empty("x.mp3");
        f.set(Field::Title, "hello (live)-version");
        group.apply(&mut f);
        assert_eq!(f.get(Field::Title), "Hello (Live)-Version");
    }
}
