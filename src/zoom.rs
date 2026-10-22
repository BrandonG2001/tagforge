//! Zoom in / out of the main window - the feature added on top of Mp3tag.
//!
//! RE notes: Mp3tag.exe has no zoom feature. Searching its string table for
//! "zoom" only finds the Win32 import `IsZoomed` (used to check whether the
//! window is maximised), and the English language file has no zoom-related
//! menu entries. So this module is new design, not reconstruction.
//!
//! How it works: egui renders everything in "points"; `Context::set_zoom_factor`
//! scales points -> pixels for the whole UI (text, tables, panels, icons).
//! That gives crisp zooming without us having to scale fonts manually.
//!
//! Controls (all handled in [`Zoom::handle_input`]):
//! * `Ctrl` + `+` / `Ctrl` + `=`  -> zoom in
//! * `Ctrl` + `-`                 -> zoom out
//! * `Ctrl` + `0`                 -> reset to 100 %
//! * `Ctrl` + mouse wheel         -> smooth zoom
//! * View menu and the status-bar buttons call the same methods.
//!
//! The factor is persisted between runs (see `App::save` in `app.rs`).

use eframe::egui::{Context, Key, Modifiers};
use serde::{Deserialize, Serialize};

/// Smallest allowed zoom (50 %).
pub const MIN_ZOOM: f32 = 0.5;
/// Largest allowed zoom (300 %).
pub const MAX_ZOOM: f32 = 3.0;
/// Step used by keyboard shortcuts and menu items (10 %).
pub const ZOOM_STEP: f32 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Zoom {
    factor: f32,
}

impl Default for Zoom {
    fn default() -> Self {
        Zoom { factor: 1.0 }
    }
}

impl Zoom {
    /// Current zoom factor (1.0 == 100 %).
    pub fn factor(&self) -> f32 {
        self.factor
    }

    /// Current zoom as a whole percentage, for the status bar.
    pub fn percent(&self) -> u32 {
        (self.factor * 100.0).round() as u32
    }

    /// Set an exact factor. The value is clamped to [MIN_ZOOM, MAX_ZOOM] and
    /// rounded to 1 % so repeated steps don't accumulate float error
    /// (e.g. 1.1 + 0.1 - 0.1 should be exactly 1.1 again).
    pub fn set(&mut self, factor: f32) {
        let f = if factor.is_finite() { factor } else { 1.0 };
        self.factor = ((f.clamp(MIN_ZOOM, MAX_ZOOM)) * 100.0).round() / 100.0;
    }

    pub fn zoom_in(&mut self) {
        self.set(self.factor + ZOOM_STEP);
    }

    pub fn zoom_out(&mut self) {
        self.set(self.factor - ZOOM_STEP);
    }

    pub fn reset(&mut self) {
        self.set(1.0);
    }

    pub fn can_zoom_in(&self) -> bool {
        self.factor < MAX_ZOOM
    }

    pub fn can_zoom_out(&self) -> bool {
        self.factor > MIN_ZOOM
    }

    /// Read keyboard shortcuts and Ctrl+wheel for this frame.
    ///
    /// Call once per frame *before* drawing the UI. The keys are consumed so
    /// text fields won't also receive them.
    pub fn handle_input(&mut self, ctx: &Context) {
        ctx.input_mut(|i| {
            // `consume_key` ignores extra Shift, so Ctrl+Shift+= (i.e. "+"
            // on US layouts) also matches the Equals check.
            if i.consume_key(Modifiers::COMMAND, Key::Plus)
                || i.consume_key(Modifiers::COMMAND, Key::Equals)
            {
                self.zoom_in();
            }
            if i.consume_key(Modifiers::COMMAND, Key::Minus) {
                self.zoom_out();
            }
            if i.consume_key(Modifiers::COMMAND, Key::Num0) {
                self.reset();
            }

            // Ctrl + mouse wheel (or touchpad pinch) arrives as a
            // multiplicative zoom delta; 1.0 means "no zoom this frame".
            let delta = i.zoom_delta();
            if (delta - 1.0).abs() > f32::EPSILON {
                self.set(self.factor * delta);
            }
        });
    }

    /// Push the factor into egui. Cheap when unchanged.
    pub fn apply(&self, ctx: &Context) {
        if (ctx.zoom_factor() - self.factor()).abs() > f32::EPSILON {
            ctx.set_zoom_factor(self.factor());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_clamps() {
        let mut z = Zoom::default();
        z.zoom_in();
        assert_eq!(z.percent(), 110);
        z.zoom_out();
        assert_eq!(z.factor(), 1.0);
        for _ in 0..100 {
            z.zoom_in();
        }
        assert_eq!(z.factor(), MAX_ZOOM);
        assert!(!z.can_zoom_in());
        for _ in 0..100 {
            z.zoom_out();
        }
        assert_eq!(z.factor(), MIN_ZOOM);
        z.reset();
        assert_eq!(z.percent(), 100);
    }

    #[test]
    fn rejects_nonsense() {
        let mut z = Zoom::default();
        z.set(f32::NAN);
        assert_eq!(z.factor(), 1.0);
        z.set(-5.0);
        assert_eq!(z.factor(), MIN_ZOOM);
    }
}
