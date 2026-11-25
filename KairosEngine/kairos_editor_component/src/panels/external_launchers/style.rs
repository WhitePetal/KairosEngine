//! External Launchers panel appearance.
//!
//! Code defaults for [`ExternalLaunchersPanelStyle`], persisted per component to
//! `Preferences/Styles/ExternalLaunchersPanel.ron` (dark + light). The panel
//! loads the file in `Panel::init`; editing it restyles the panel without a
//! rebuild, and the Preferences page edits the same tokens through
//! `#[derive(StyleRow)]`.
//!
//! What is **not** here: the launcher settings. Which program opens which file
//! family is machine-level user state (`EditorState::external_launchers`), not
//! appearance; keeping it out of the skin is what lets one skin serve every
//! machine, and one settings file serve every skin.

use egui::{Color32, CornerRadius, Vec2};
use kairos_color::Color;
use kairos_editor_widgets::button::ButtonStyle;
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::style::Style;
use kairos_editor_widgets::text::TextStyle;
use serde::{Deserialize, Serialize};

use crate::style_row::StyleRow;

/// Appearance tokens for the External Launchers panel: the section/table palette,
/// the row metrics and the one button shape the panel reuses for its header
/// controls and the per-row target trigger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, StyleRow)]
pub struct ExternalLaunchersPanelStyle {
    /// Panel background behind the sections.
    pub background: Color,
    /// Background strip of a section header ("Detected applications", "Open with").
    pub section_bar: Color,
    /// Section header text.
    pub section_text: Color,
    /// Column header text ("Type", "Open with", "Source", "Status").
    pub table_header: Color,
    /// Row text: the file family and the effective target.
    pub row_text: Color,
    /// Secondary text: extensions, detected paths, the source badge, hints.
    pub secondary_text: Color,
    /// Hover fill of a button (the row target trigger, the header controls).
    pub hover: Color,
    /// Active fill for the row whose menu is open.
    pub selected: Color,
    /// Warning glyph and the missing-program message.
    pub warning: Color,
    /// Error text in the bottom status line.
    pub error: Color,
    /// Rules between the sections and under the table header.
    pub divider: Color,
    /// Background strip of the bottom status line.
    pub status_bar: Color,

    pub text_size: f32,
    pub secondary_text_size: f32,
    /// Height of one list/table row.
    pub row_height: f32,
    /// Height of a section or column header.
    pub header_height: f32,
    /// Inner margin of the panel body and the leading inset of a row's content.
    pub padding: f32,
    /// Width of the file family column (and of the detected app name column).
    pub type_width: f32,
    /// Width of the source column.
    pub source_width: f32,
    /// Width of the warning/ok status column.
    pub status_width: f32,
    /// Height of the bottom status strip.
    pub status_height: f32,
    /// Height of the argv text box under a custom program row.
    pub args_height: f32,
}

impl Default for ExternalLaunchersPanelStyle {
    fn default() -> Self {
        Self::dark()
    }
}

impl Style for ExternalLaunchersPanelStyle {
    const FILE: &'static str = "ExternalLaunchersPanel.ron";

    fn dark() -> Self {
        Self {
            background: Color::from_srgb8([0x38, 0x38, 0x38, 255]),
            section_bar: Color::from_srgb8([0x2F, 0x2F, 0x2F, 255]),
            section_text: Color::from_srgb8([0xC8, 0xC8, 0xC8, 255]),
            table_header: Color::from_srgb8([0x8C, 0x8C, 0x8C, 255]),
            row_text: Color::from_srgb8([0xC8, 0xC8, 0xC8, 255]),
            secondary_text: Color::from_srgb8([0x8C, 0x8C, 0x8C, 255]),
            hover: Color::from_srgb8([0x42, 0x42, 0x42, 255]),
            selected: Color::from_srgb8([0x3C, 0x4B, 0x64, 255]),
            warning: Color::from_srgb8([0xE0, 0xB0, 0x40, 255]),
            error: Color::from_srgb8([0xE0, 0x6A, 0x60, 255]),
            divider: Color::from_srgb8([0x2B, 0x2B, 0x2B, 255]),
            status_bar: Color::from_srgb8([0x2B, 0x2B, 0x2B, 255]),

            text_size: 12.0,
            secondary_text_size: 11.0,
            row_height: 22.0,
            header_height: 22.0,
            padding: 10.0,
            type_width: 150.0,
            source_width: 90.0,
            status_width: 28.0,
            status_height: 20.0,
            args_height: 48.0,
        }
    }

    fn light() -> Self {
        Self {
            background: Color::from_srgb8([0xC8, 0xC8, 0xC8, 255]),
            section_bar: Color::from_srgb8([0xBD, 0xBD, 0xBD, 255]),
            section_text: Color::from_srgb8([0x20, 0x20, 0x20, 255]),
            table_header: Color::from_srgb8([0x5A, 0x5A, 0x5A, 255]),
            row_text: Color::from_srgb8([0x20, 0x20, 0x20, 255]),
            secondary_text: Color::from_srgb8([0x6A, 0x6A, 0x6A, 255]),
            hover: Color::from_srgb8([0xD4, 0xD4, 0xD4, 255]),
            selected: Color::from_srgb8([0x3B, 0x6E, 0xA5, 255]),
            warning: Color::from_srgb8([0x8A, 0x6A, 0x00, 255]),
            error: Color::from_srgb8([0xA3, 0x3A, 0x2E, 255]),
            divider: Color::from_srgb8([0xA6, 0xA6, 0xA6, 255]),
            status_bar: Color::from_srgb8([0xB4, 0xB4, 0xB4, 255]),
            ..Self::dark()
        }
    }
}

impl ExternalLaunchersPanelStyle {
    /// The flat chrome button the panel reuses for its header controls and for
    /// the target trigger in each row.
    ///
    /// One shape for both roles on purpose: the panel has no accent action, and a
    /// second button look would be a token set the Preferences page has to edit
    /// for no visible gain. The row trigger differs only by its caret.
    pub fn button_style(&self) -> ButtonStyle {
        ButtonStyle::new(TextStyle::sized(self.row_text.to_egui(), self.text_size))
            .fills(
                Color32::TRANSPARENT,
                self.hover.to_egui(),
                self.selected.to_egui(),
            )
            .corner_radius(CornerRadius::same(2))
            .height(self.row_height - 4.0)
            .padding(Vec2::new(6.0, 0.0))
    }
}

#[cfg(test)]
mod tests {
    use kairos_editor_widgets::style::StyleFile;

    use super::*;

    #[test]
    fn the_row_button_projects_the_hover_and_selected_tokens() {
        let style = ExternalLaunchersPanelStyle::dark();
        let button = style.button_style();

        assert_eq!(button.fill, Color32::TRANSPARENT);
        assert_eq!(button.hover_fill, style.hover.to_egui());
        assert_eq!(button.active_fill, style.selected.to_egui());
        assert_eq!(
            button.text.font_id(&egui::Style::default()).size,
            style.text_size
        );
        assert_eq!(button.height, style.row_height - 4.0);
    }

    /// The checked-in reference skin and the code defaults are one skin.
    #[test]
    fn shipped_reference_skin_matches_the_code_defaults() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../Preferences/Styles/ExternalLaunchersPanel.ron");
        let file = StyleFile::<ExternalLaunchersPanelStyle>::load_from(&path)
            .expect("the reference skin parses");

        let defaults = StyleFile::<ExternalLaunchersPanelStyle>::defaults();
        assert_eq!(file.dark, defaults.dark, "dark skin drifted from code");
        assert_eq!(file.light, defaults.light, "light skin drifted from code");
    }
}
