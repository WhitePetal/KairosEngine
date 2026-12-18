//! Play toolbar appearance tokens.
//!
//! The row below the menu bar is the editor's main-toolbar strip: Unity /
//! Tuanjie's Play, Pause and Step buttons in the middle zone. The values mirror
//! the Unity 2022.3 dark theme's `app_toolbar` variables, and the icons are the
//! editor's own `PlayButton` / `PauseButton` / `StepButton` textures (the
//! `On` variant paints the active state).
//!
//! Kept as pure data so Preferences can edit it (`Preferences/Styles/
//! PlayToolBar.ron`) like the shared toolbar skin. The component projects the
//! tokens onto [`kairos_editor_widgets::button::ButtonStyle`] at draw time.

use egui::{Color32, CornerRadius, Vec2};
use kairos_color::Color;
use kairos_editor_widgets::button::ButtonStyle;
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::style::Style;
use kairos_editor_widgets::text::TextStyle;
use kairos_editor_widgets::ui_image;
use serde::{Deserialize, Serialize};

use crate::shared_style::SharedStyle;
use crate::style_row::StyleRow;

/// Appearance of the Play / Pause / Next Frame row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, StyleRow)]
#[SharedStyle(PLAY_TOOLBAR = "play_toolbar", title = "Play Toolbar")]
pub struct PlayToolBarStyle {
    pub icons: PlayToolBarIconPaths,

    /// Main toolbar background (`--unity-colors-app_toolbar-background`).
    pub background_color: Color,
    /// Idle button fill (`--unity-colors-app_toolbar_button-background`).
    pub button_fill: Color,
    /// Hover fill (`...-background-hover`).
    pub button_hover: Color,
    /// Checked / pressed fill (`...-background-checked`, `...-pressed`).
    pub button_active: Color,
    /// 1 px outline around each button (`...-button-border`).
    pub button_border: Color,
    /// 1 px lighter line just inside the top edge: the raised bevel.
    pub button_highlight: Color,
    /// 1 px darker line just inside the bottom edge: the raised bevel's
    /// shadow.
    pub button_shadow: Color,
    pub icon_size: f32,
    pub height: f32,
    pub button_width: f32,
    /// Pixels between two buttons; the bar shows through the gap as Unity's
    /// 1 px button border.
    pub button_spacing: f32,
}

impl Style for PlayToolBarStyle {
    const FILE: &'static str = "PlayToolBar.ron";

    fn dark() -> Self {
        Self {
            icons: PlayToolBarIconPaths::dark(),
            background_color: Color::from_srgb8([0x19, 0x19, 0x19, 255]),
            button_fill: Color::from_srgb8([0x38, 0x38, 0x38, 255]),
            button_hover: Color::from_srgb8([0x42, 0x42, 0x42, 255]),
            button_active: Color::from_srgb8([0x6a, 0x6a, 0x6a, 255]),
            button_border: Color::from_srgb8([0x1f, 0x1f, 0x1f, 255]),
            button_highlight: Color::from_srgb8([0x4d, 0x4d, 0x4d, 255]),
            button_shadow: Color::from_srgb8([0x27, 0x27, 0x27, 255]),
            icon_size: 16.0,
            height: 30.0,
            button_width: 30.0,
            button_spacing: 1.0,
        }
    }

    fn light() -> Self {
        Self {
            icons: PlayToolBarIconPaths::light(),
            background_color: Color::from_srgb8([0x8a, 0x8a, 0x8a, 255]),
            button_fill: Color::from_srgb8([0xc8, 0xc8, 0xc8, 255]),
            button_hover: Color::from_srgb8([0xbb, 0xbb, 0xbb, 255]),
            button_active: Color::from_srgb8([0x65, 0x65, 0x65, 255]),
            button_border: Color::from_srgb8([0x6b, 0x6b, 0x6b, 255]),
            button_highlight: Color::from_srgb8([0xe2, 0xe2, 0xe2, 255]),
            button_shadow: Color::from_srgb8([0xa0, 0xa0, 0xa0, 255]),
            ..Self::dark()
        }
    }
}

impl PlayToolBarStyle {
    /// Project the toolbar tokens onto the reusable icon button widget.
    pub fn button_style(&self) -> ButtonStyle {
        ButtonStyle::new(TextStyle::sized(Color32::from_rgb(0xc4, 0xc4, 0xc4), 12.0))
            .fills(
                self.button_fill.to_egui(),
                self.button_hover.to_egui(),
                self.button_active.to_egui(),
            )
            .disabled_fill(self.button_fill.to_egui())
            .stroke(egui::Stroke::new(1.0, self.button_border.to_egui()))
            .corner_radius(CornerRadius::ZERO)
            .padding(Vec2::ZERO)
            .height(self.height)
    }
}

impl SharedStyle for PlayToolBarStyle {
    fn preload(&self, ctx: &egui::Context) {
        for path in self.icons.all() {
            ui_image::preload(ctx, path);
        }
    }
}

/// Runtime files of the six toolbar glyphs (`On` is the checked state).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, StyleRow)]
pub struct PlayToolBarIconPaths {
    pub play: String,
    pub play_on: String,
    pub pause: String,
    pub pause_on: String,
    pub step: String,
    pub step_on: String,
}

impl PlayToolBarIconPaths {
    pub fn dark() -> Self {
        let root = "Preferences/Textures/play_toolbar";
        Self {
            play: format!("{root}/play.png"),
            play_on: format!("{root}/play_on.png"),
            pause: format!("{root}/pause.png"),
            pause_on: format!("{root}/pause_on.png"),
            step: format!("{root}/step.png"),
            step_on: format!("{root}/step_on.png"),
        }
    }

    pub fn light() -> Self {
        let root = "Preferences/Textures/play_toolbar/light";
        Self {
            play: format!("{root}/play.png"),
            play_on: format!("{root}/play_on.png"),
            pause: format!("{root}/pause.png"),
            pause_on: format!("{root}/pause_on.png"),
            step: format!("{root}/step.png"),
            step_on: format!("{root}/step_on.png"),
        }
    }

    pub fn all(&self) -> [&str; 6] {
        [
            &self.play,
            &self.play_on,
            &self.pause,
            &self.pause_on,
            &self.step,
            &self.step_on,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_play_toolbar_uses_unitys_main_toolbar_metrics_and_colors() {
        let style = PlayToolBarStyle::dark();
        let button = style.button_style();

        assert_eq!(style.height, 30.0);
        assert_eq!(style.button_width, 30.0);
        assert_eq!(style.icon_size, 16.0);
        assert_eq!(
            style.background_color.to_egui(),
            Color32::from_rgb(0x19, 0x19, 0x19)
        );
        assert_eq!(button.fill, Color32::from_rgb(0x38, 0x38, 0x38));
        assert_eq!(button.hover_fill, Color32::from_rgb(0x42, 0x42, 0x42));
        assert_eq!(button.active_fill, Color32::from_rgb(0x6a, 0x6a, 0x6a));
        assert_eq!(button.corner_radius, CornerRadius::ZERO);
        assert_eq!(button.height, style.height);
    }

    #[test]
    fn the_committed_style_file_matches_the_code_defaults() {
        let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let file = kairos_editor_widgets::style::StyleFile::<PlayToolBarStyle>::load_from(
            &workspace.join("Preferences/Styles/PlayToolBar.ron"),
        )
        .expect("Preferences/Styles/PlayToolBar.ron parses");
        assert_eq!(file.dark, PlayToolBarStyle::dark());
        assert_eq!(file.light, PlayToolBarStyle::light());
    }

    #[test]
    fn the_light_skin_keeps_the_same_geometry_and_switches_the_icons() {
        let dark = PlayToolBarStyle::dark();
        let light = PlayToolBarStyle::light();

        assert_eq!(dark.height, light.height);
        assert_eq!(dark.button_width, light.button_width);
        assert_ne!(dark.icons.play, light.icons.play);
        assert_ne!(dark.background_color, light.background_color);
    }
}
