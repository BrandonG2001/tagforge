//! Undo / Redo for operations that change files (Edit > Undo, Ctrl+Z /
//! Edit > Redo, Ctrl+Y).
//!
//! RE notes: Mp3tag keeps an undo history whose entries are named after the
//! operation (`_M_UNDO_TAGSAVE` "Save tag", `_M_UNDO_TTF` "Tag - Filename",
//! `_M_UNDO_FTT` "Filename - Tag", `_M_UNDO_TAGREMOVE` "Remove tag",
//! `_M_UNDO_RENAME` "Rename", ...) with messages `_M_UNDO_CANNOTUNDO`
//! "Cannot undo {1}". We do the same.
//!
//! How it works:
//! 1. Before an operation, [`History::begin`] copies each target file's tag
//!    values, path and - for operations that touch artwork - cover bytes.
//! 2. Afterwards, [`History::commit`] keeps only the files that really
//!    changed and pushes one [`UndoEntry`] onto the undo stack.
//! 3. [`apply`] writes a stored state back to disk. While doing so it
//!    captures the *current* state, which becomes the Redo entry (and vice
//!    versa), so undo and redo use the same code.
//!
//! Limitation: we restore the fields this app edits (see `model::Field`),
//! the filename and the front cover. After "Remove tag", extra tag formats
//! (e.g. a removed ID3v1 copy) and fields this app doesn't know about are
//! not recreated.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, anyhow};

use crate::convert;
use crate::cover::CoverEdit;
use crate::model::{AudioFile, Field};
use crate::tag_io;

/// How many operations can be undone.
const MAX_HISTORY: usize = 30;

/// The state of one file that can be written back.
#[derive(Clone, Debug)]
struct FileState {
    /// Where the file should end up (undoes renames).
    path: PathBuf,
    tags: BTreeMap<Field, String>,
    /// `None` = cover not recorded (operation didn't touch it);
    /// `Some(None)` = file had no cover; `Some(Some(bytes))` = its cover.
    cover: Option<Option<Arc<Vec<u8>>>>,
}

/// One file inside an undo entry.
#[derive(Clone, Debug)]
struct Item {
    /// Where the file is *now* (before undoing).
    current: PathBuf,
    /// The state to restore.
    restore: FileState,
}

/// One undoable operation.
#[derive(Clone, Debug)]
pub struct UndoEntry {
    pub label: String,
    items: Vec<Item>,
}

/// Snapshot taken by [`History::begin`], finished by [`History::commit`].
pub struct Pending {
    label: String,
    /// (index into the file list, state before, cover hash before)
    before: Vec<(usize, FileState, Option<u64>)>,
}

/// Undo and redo stacks.
#[derive(Default)]
pub struct History {
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
}

impl History {
    /// Record the state of `indices` before an operation named `label`.
    /// Set `with_covers` for operations that may change artwork (reading
    /// cover bytes costs disk I/O, so tag-only operations skip it).
    pub fn begin(
        files: &[AudioFile],
        indices: &[usize],
        label: &str,
        with_covers: bool,
    ) -> Pending {
        let before = indices
            .iter()
            .map(|&i| {
                let f = &files[i];
                let cover =
                    with_covers.then(|| tag_io::read_cover(&f.path).ok().flatten().map(Arc::new));
                let state = FileState {
                    path: f.path.clone(),
                    tags: f.tags.clone(),
                    cover,
                };
                (i, state, f.cover.as_ref().map(|c| c.hash))
            })
            .collect();
        Pending {
            label: label.to_string(),
            before,
        }
    }

    /// Finish an operation: store an entry for the files that changed.
    /// Starting a new operation makes the redo stack meaningless, so it is
    /// cleared (standard editor behaviour).
    pub fn commit(&mut self, files: &[AudioFile], pending: Pending) {
        let items: Vec<Item> = pending
            .before
            .into_iter()
            .filter_map(|(i, state, cover_hash)| {
                let now = files.get(i)?;
                let cover_changed =
                    state.cover.is_some() && now.cover.as_ref().map(|c| c.hash) != cover_hash;
                let changed = now.path != state.path || now.tags != state.tags || cover_changed;
                changed.then(|| Item {
                    current: now.path.clone(),
                    restore: state,
                })
            })
            .collect();
        if items.is_empty() {
            return;
        }
        self.undo.push(UndoEntry {
            label: pending.label,
            items,
        });
        if self.undo.len() > MAX_HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|e| e.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|e| e.label.as_str())
    }

    pub fn pop_undo(&mut self) -> Option<UndoEntry> {
        self.undo.pop()
    }

    pub fn pop_redo(&mut self) -> Option<UndoEntry> {
        self.redo.pop()
    }

    /// Store the inverse produced by undoing, so it can be redone.
    pub fn push_redo(&mut self, entry: UndoEntry) {
        if !entry.items.is_empty() {
            self.redo.push(entry);
        }
    }

    /// Store the inverse produced by redoing, so it can be undone again.
    pub fn push_undo(&mut self, entry: UndoEntry) {
        if !entry.items.is_empty() {
            self.undo.push(entry);
        }
    }
}

/// Result of [`apply`].
pub struct Applied {
    /// The opposite entry (undo -> redo, redo -> undo).
    pub inverse: UndoEntry,
    /// (path before, path after) for every file that was restored, so the
    /// File List can refresh those rows.
    pub moved: Vec<(PathBuf, PathBuf)>,
    /// Files that could not be restored, each with its path as context.
    pub errors: Vec<anyhow::Error>,
}

/// Write an entry's stored states back to disk.
pub fn apply(entry: UndoEntry) -> Applied {
    let mut inverse_items = Vec::new();
    let mut moved = Vec::new();
    let mut errors = Vec::new();

    for item in entry.items {
        let mut file = tag_io::read_file(&item.current);
        if let Some(e) = &file.error {
            errors.push(anyhow!("Cannot undo {}: {e}", item.current.display()));
            continue;
        }

        // Capture the current state first: it is what Redo will restore.
        let inverse_state = FileState {
            path: item.current.clone(),
            tags: file.tags.clone(),
            cover: item.restore.cover.as_ref().map(|_| {
                tag_io::read_cover(&item.current)
                    .ok()
                    .flatten()
                    .map(Arc::new)
            }),
        };

        file.tags = item.restore.tags.clone();
        file.dirty = true;
        if let Some(cover) = &item.restore.cover {
            file.cover_edit = Some(match cover {
                Some(bytes) => CoverEdit::Set(bytes.clone()),
                None => CoverEdit::Remove,
            });
        }
        if let Err(e) = tag_io::write_file(&file)
            .with_context(|| format!("Cannot undo {}", item.current.display()))
        {
            errors.push(e);
            continue;
        }
        if file.path != item.restore.path
            && let Err(e) = convert::rename_file(&mut file, &item.restore.path)
                .with_context(|| format!("Cannot undo rename of {}", item.current.display()))
        {
            errors.push(e);
        }

        moved.push((item.current.clone(), file.path.clone()));
        inverse_items.push(Item {
            current: file.path.clone(),
            restore: inverse_state,
        });
    }

    Applied {
        inverse: UndoEntry {
            label: entry.label,
            items: inverse_items,
        },
        moved,
        errors,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Field;

    /// Full cycle on real files: tag + rename + cover, undo, redo.
    #[test]
    fn undo_and_redo_on_disk() {
        let dir = std::env::temp_dir().join(format!("tagforge_undo_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let original = dir.join("a.wav");
        tag_io::tests::write_test_wav(&original);
        let mut files = vec![tag_io::read_file(&original)];
        let mut history = History::default();

        // The "operation": set a title, add a cover, rename the file.
        let pending = History::begin(&files, &[0], "Test op", true);
        files[0].set(Field::Title, "New title");
        files[0].set_cover(CoverEdit::Set(Arc::new(crate::cover::tests::png(4, 4))));
        tag_io::write_file(&files[0]).unwrap();
        let renamed = dir.join("b.wav");
        convert::rename_file(&mut files[0], &renamed).unwrap();
        files[0] = tag_io::read_file(&renamed);
        history.commit(&files, pending);
        assert_eq!(history.undo_label(), Some("Test op"));

        // Undo: old name, no title, no cover.
        let applied = apply(history.pop_undo().unwrap());
        assert!(applied.errors.is_empty(), "{:?}", applied.errors);
        assert_eq!(applied.moved, vec![(renamed.clone(), original.clone())]);
        let back = tag_io::read_file(&original);
        assert!(!renamed.exists());
        assert_eq!(back.get(Field::Title), "");
        assert!(back.cover.is_none());
        history.push_redo(applied.inverse);

        // Redo: new name, title and cover again.
        let applied = apply(history.pop_redo().unwrap());
        assert!(applied.errors.is_empty(), "{:?}", applied.errors);
        let again = tag_io::read_file(&renamed);
        assert_eq!(again.get(Field::Title), "New title");
        assert!(again.cover.is_some());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Operations that change nothing don't create undo entries.
    #[test]
    fn no_entry_without_changes() {
        let files = vec![AudioFile::empty("C:/x.mp3")];
        let mut history = History::default();
        let pending = History::begin(&files, &[0], "Nothing", false);
        history.commit(&files, pending);
        assert_eq!(history.undo_label(), None);
    }
}
