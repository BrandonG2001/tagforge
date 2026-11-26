//! NEW (not in Mp3tag): colour themes, chosen under View > Theme.
//!
//! Four themes are offered: Dark (the default), Light, Dark blue and Gray.
//! Dark and Light are egui's built-in looks. Dark blue and Gray start from
//! egui's dark look and replace its background, widget and selection colours.
//!
//! egui keeps one style for "dark mode" and one for "light mode" and normally
//! follows the operating system's setting. [`ColorTheme::apply`] pins egui to
//! one of the two and installs this theme's colours into it, so the choice
//! saved in the settings wins over the system setting.

use eframe::egui::{self, Color32, Visuals};
use serde::{Deserialize, Serialize};

/// The colour theme of the whole window. Saved with the other settings.
///
/// `#[derive(Default)]` plus `#[default]` on a variant makes
/// `ColorTheme::default()` return that variant (Python: a default argument).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorTheme {
    /// egui's dark look.
    #[default]
    Dark,
    /// egui's light look.
    Light,
    /// Dark, with navy backgrounds and blue highlights.
    DarkBlue,
    /// Medium-gray backgrounds, softer than Dark.
    Gray,
}

/// The colours that make one dark variant differ from egui's dark look.
/// Bundled in a struct so [`dark_variant`] takes one argument, not nine.
struct Palette {
    panel: Color32,
    window: Color32,
    extreme: Color32,
    faint: Color32,
    widget: Color32,
    hovered: Color32,
    active: Color32,
    selection: Color32,
    text: Color32,
}

/// Navy backgrounds with blue widgets and selection.
const DARK_BLUE: Palette = Palette {
    panel: Color32::from_rgb(27, 36, 51),
    window: Color32::from_rgb(31, 42, 60),
    extreme: Color32::from_rgb(18, 26, 38),
    faint: Color32::from_rgb(34, 46, 66),
    widget: Color32::from_rgb(43, 58, 82),
    hovered: Color32::from_rgb(54, 73, 106),
    active: Color32::from_rgb(65, 88, 127),
    selection: Color32::from_rgb(47, 95, 168),
    text: Color32::from_rgb(200, 208, 220),
};

/// Medium grays: lighter than Dark, with brighter text to keep contrast.
const GRAY: Palette = Palette {
    panel: Color32::from_gray(58),
    window: Color32::from_gray(64),
    extreme: Color32::from_gray(44),
    faint: Color32::from_gray(66),
    widget: Color32::from_gray(80),
    hovered: Color32::from_gray(96),
    active: Color32::from_gray(112),
    selection: Color32::from_rgb(90, 110, 140),
    text: Color32::from_gray(215),
};

impl ColorTheme {
    /// Every theme, in menu order.
    pub const ALL: [ColorTheme; 4] = [
        ColorTheme::Dark,
        ColorTheme::Light,
        ColorTheme::DarkBlue,
        ColorTheme::Gray,
    ];

    /// Name shown in the View > Theme menu.
    pub fn label(self) -> &'static str {
        match self {
            ColorTheme::Dark => "Dark",
            ColorTheme::Light => "Light",
            ColorTheme::DarkBlue => "Dark blue",
            ColorTheme::Gray => "Gray",
        }
    }

    /// Which of egui's two style slots (dark or light) this theme fills.
    fn base(self) -> egui::Theme {
        match self {
            ColorTheme::Light => egui::Theme::Light,
            ColorTheme::Dark | ColorTheme::DarkBlue | ColorTheme::Gray => egui::Theme::Dark,
        }
    }

    /// The egui colours for this theme.
    pub fn visuals(self) -> Visuals {
        match self {
            ColorTheme::Dark => Visuals::dark(),
            ColorTheme::Light => Visuals::light(),
            ColorTheme::DarkBlue => dark_variant(&DARK_BLUE),
            ColorTheme::Gray => dark_variant(&GRAY),
        }
    }

    /// Make this theme the active look of `ctx`, regardless of the
    /// operating system's dark/light setting. Call it at start-up and
    /// whenever the user picks another theme (not every frame).
    ///
    /// # Arguments
    ///
    /// * `ctx` - the egui context of the main window
    pub fn apply(self, ctx: &egui::Context) {
        let base = self.base();
        ctx.set_theme(base);
        ctx.set_visuals_of(base, self.visuals());
    }
}

/// egui's dark look with the colours of `palette` swapped in.
fn dark_variant(palette: &Palette) -> Visuals {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = palette.panel;
    visuals.window_fill = palette.window;
    visuals.extreme_bg_color = palette.extreme;
    visuals.faint_bg_color = palette.faint;
    visuals.code_bg_color = palette.faint;
    visuals.selection.bg_fill = palette.selection;

    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = palette.window;
    widgets.noninteractive.weak_bg_fill = palette.window;
    widgets.noninteractive.fg_stroke.color = palette.text;
    // `[&mut a, &mut b]` lets one loop update several struct fields in place.
    for (state, fill) in [
        (&mut widgets.inactive, palette.widget),
        (&mut widgets.hovered, palette.hovered),
        (&mut widgets.active, palette.active),
        (&mut widgets.open, palette.hovered),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
    }
    visuals
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_dark() {
        assert_eq!(ColorTheme::default(), ColorTheme::Dark);
    }

    #[test]
    fn only_light_uses_light_mode() {
        for theme in ColorTheme::ALL {
            assert_eq!(
                theme.visuals().dark_mode,
                theme != ColorTheme::Light,
                "{theme:?}"
            );
        }
    }

    #[test]
    fn every_theme_has_its_own_panel_colour() {
        let fills: Vec<Color32> = ColorTheme::ALL
            .iter()
            .map(|t| t.visuals().panel_fill)
            .collect();
        for (i, a) in fills.iter().enumerate() {
            for b in &fills[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn apply_overrides_the_system_theme() {
        // Arrange
        let ctx = egui::Context::default();
        // Act
        ColorTheme::DarkBlue.apply(&ctx);
        // Assert
        assert_eq!(ctx.theme(), egui::Theme::Dark);
        assert_eq!(ctx.global_style().visuals.panel_fill, DARK_BLUE.panel);

        ColorTheme::Light.apply(&ctx);
        assert_eq!(ctx.theme(), egui::Theme::Light);
        assert_eq!(ctx.global_style().visuals, Visuals::light());
    }

    #[test]
    fn serde_round_trip() {
        for theme in ColorTheme::ALL {
            let json = serde_json::to_string(&theme).expect("serialise");
            let back: ColorTheme = serde_json::from_str(&json).expect("deserialise");
            assert_eq!(back, theme);
        }
    }
}
