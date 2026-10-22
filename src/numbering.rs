//! Auto-numbering (Tools > Auto-numbering wizard, Ctrl+K): write track
//! (and optionally disc) numbers to the selected files in File List order.
//!
//! RE notes: Mp3tag's language file has `_C_MNU_EXTRA_TRACKWIZARD`
//! "Auto-numbering wizard...\tCtrl+K" described as "Runs the automatic
//! track- and disc-numbering wizard." The options below mirror what that
//! wizard is known for: start number, leading zeros, adding the total
//! ("3/12"), restarting for every folder, and disc numbers per folder.
//!
//! This module is pure (no disk access) so the dialog can preview results.

use std::path::Path;

use serde::{Deserialize, Serialize};

/// User options, remembered between runs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NumberingOptions {
    /// First track number (usually 1).
    pub start: u32,
    /// Minimum digits; 2 turns 3 into "03".
    pub digits: usize,
    /// Append the total: "03/12".
    pub with_total: bool,
    /// Restart numbering whenever the folder changes (one folder = one disc
    /// or album). Off = number the whole selection as one sequence.
    pub per_folder: bool,
    /// Also write DISCNUMBER: 1 for the first folder, 2 for the next...
    pub set_disc: bool,
}

impl Default for NumberingOptions {
    fn default() -> Self {
        NumberingOptions {
            start: 1,
            digits: 2,
            with_total: false,
            per_folder: true,
            set_disc: false,
        }
    }
}

/// Numbers computed for one file.
#[derive(Clone, Debug, PartialEq)]
pub struct Assigned {
    pub track: String,
    /// `Some` only when `set_disc` is enabled.
    pub disc: Option<String>,
}

/// Compute numbers for files given in display order.
///
/// Folder groups are *consecutive* runs of files with the same parent folder,
/// so the result follows exactly what the user sees in the File List.
pub fn assign(paths: &[&Path], opts: &NumberingOptions) -> Vec<Assigned> {
    // Split into groups: [start index, end index) of each folder run.
    let mut groups: Vec<(usize, usize)> = Vec::new();
    for (i, p) in paths.iter().enumerate() {
        let new_group = match groups.last() {
            None => true,
            Some(_) => opts.per_folder && p.parent() != paths[i - 1].parent(),
        };
        if new_group {
            groups.push((i, i + 1));
        } else if let Some(last) = groups.last_mut() {
            last.1 = i + 1;
        }
    }

    let disc_total = groups.len();
    let mut out = Vec::with_capacity(paths.len());
    for (disc_index, (from, to)) in groups.into_iter().enumerate() {
        let count = to - from;
        let last_number = opts.start as usize + count - 1;
        for n in 0..count {
            let number = opts.start as usize + n;
            let track = if opts.with_total {
                format!(
                    "{}/{}",
                    pad(number, opts.digits),
                    pad(last_number, opts.digits)
                )
            } else {
                pad(number, opts.digits)
            };
            let disc = opts.set_disc.then(|| {
                if opts.with_total {
                    format!("{}/{}", disc_index + 1, disc_total)
                } else {
                    (disc_index + 1).to_string()
                }
            });
            out.push(Assigned { track, disc });
        }
    }
    out
}

/// Zero-pad to at least `digits` characters.
fn pad(n: usize, digits: usize) -> String {
    format!("{n:0digits$}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    fn tracks(out: &[Assigned]) -> Vec<&str> {
        out.iter().map(|a| a.track.as_str()).collect()
    }

    #[test]
    fn simple_sequence_with_padding() {
        let p = paths(&[r"C:\a\x.mp3", r"C:\a\y.mp3", r"C:\a\z.mp3"]);
        let refs: Vec<&Path> = p.iter().map(PathBuf::as_path).collect();
        let out = assign(&refs, &NumberingOptions::default());
        assert_eq!(tracks(&out), ["01", "02", "03"]);
        assert!(out.iter().all(|a| a.disc.is_none()));
    }

    #[test]
    fn restarts_per_folder_with_totals_and_discs() {
        let p = paths(&[r"C:\cd1\a.mp3", r"C:\cd1\b.mp3", r"C:\cd2\c.mp3"]);
        let refs: Vec<&Path> = p.iter().map(PathBuf::as_path).collect();
        let opts = NumberingOptions {
            with_total: true,
            set_disc: true,
            digits: 1,
            ..Default::default()
        };
        let out = assign(&refs, &opts);
        assert_eq!(tracks(&out), ["1/2", "2/2", "1/1"]);
        let discs: Vec<_> = out.iter().map(|a| a.disc.clone().unwrap()).collect();
        assert_eq!(discs, ["1/2", "1/2", "2/2"]);
    }

    #[test]
    fn one_sequence_across_folders_and_custom_start() {
        let p = paths(&[r"C:\cd1\a.mp3", r"C:\cd2\b.mp3"]);
        let refs: Vec<&Path> = p.iter().map(PathBuf::as_path).collect();
        let opts = NumberingOptions {
            start: 9,
            per_folder: false,
            ..Default::default()
        };
        assert_eq!(tracks(&assign(&refs, &opts)), ["09", "10"]);
    }

    #[test]
    fn empty_selection() {
        assert!(assign(&[], &NumberingOptions::default()).is_empty());
    }
}
