//! tagforge - a Rust re-implementation of the core of Mp3tag
//! (https://www.mp3tag.de), built by studying Mp3tag 3.36.1 with
//! REA + Ghidra and its shipped data files.
//!
//! Module map (read in this order to understand the code):
//!
//! | module     | responsibility                                            |
//! |------------|-----------------------------------------------------------|
//! | `model`    | `Field` enum and the in-memory `AudioFile`                |
//! | `tag_io`   | read / write / remove tags on disk (via `lofty`)          |
//! | `cover`    | cover art: image formats, resizing, folder images         |
//! | `script`   | format-string engine: `%artist%`, `$upper()`, ...         |
//! | `convert`  | Tag->Filename, Filename->Tag, Tag->Tag                    |
//! | `actions`  | `.mta` action groups (replace, case conversion)           |
//! | `export`   | `.mte` export templates (`$loop`, `$filename`)            |
//! | `filter`   | File List filter box                                      |
//! | `numbering`| Auto-numbering wizard logic (track/disc numbers)          |
//! | `musicbrainz` | MusicBrainz / Cover Art Archive web client             |
//! | `tag_sources` | lookup dialog, background worker, applying results     |
//! | `undo`     | Undo/Redo history of file-changing operations             |
//! | `zoom`     | NEW: zoom in/out of the main window                       |
//! | `app`      | application state + logic behind each menu item           |
//! | `views`    | drawing the main window                                   |
//! | `dialogs`  | drawing pop-up windows                                    |

// Hide the console window in release builds on Windows (it's a GUI app).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod actions;
mod app;
mod convert;
mod cover;
mod dialogs;
mod export;
mod filter;
mod model;
mod musicbrainz;
mod numbering;
mod script;
mod tag_io;
mod tag_sources;
mod theme;
mod undo;
mod views;
mod zoom;

/// Window/taskbar icon, compiled into the binary. (The .exe file icon seen
/// in Explorer is embedded separately by `build.rs` from `assets/icon.ico`.)
const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

fn main() -> eframe::Result {
    let mut viewport = eframe::egui::ViewportBuilder::default()
        .with_title("tagforge")
        .with_inner_size([1200.0, 720.0])
        .with_min_inner_size([640.0, 400.0])
        // Accept files/folders dragged in from Explorer.
        .with_drag_and_drop(true);
    // A broken icon file should never stop the app from starting.
    match eframe::icon_data::from_png_bytes(ICON_PNG) {
        Ok(icon) => viewport = viewport.with_icon(std::sync::Arc::new(icon)),
        Err(e) => eprintln!("could not load window icon: {e}"),
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native(
        "tagforge",
        options,
        Box::new(|cc| Ok(Box::new(app::TagForgeApp::new(cc)))),
    )
}
