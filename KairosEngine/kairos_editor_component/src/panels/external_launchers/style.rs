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

use egui::{CornerRadius, Vec2};
use kairos_color::Color;
use kairos_editor_widgets::button::ButtonStyle;
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::style::Style;
use kairos_editor_widgets::text::TextStyle;
use serde::{Deserialize, Serialize};

use crate::style_row::StyleRow;

/// Appearance tokens for the External Launchers panel: the page/section palette,
/// the table metrics, the filled chrome buttons and the icon roots. The
/// per-row dropdown controls and their menus deliberately project
/// `EditorFieldStyle` instead — a dropdown looks the same in every panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, StyleRow)]
pub struct ExternalLaunchersPanelStyle {
    /// Panel background behind the sections.
    pub background: Color,
    /// Background strip of a section header ("Detected Script Editor", "Open with").
    pub section_bar: Color,
    /// Section header text.
    pub section_text: Color,
    /// Column header text ("Type", "Open with", "Source", "Status").
    pub table_header: Color,
    /// Row text: the file family and the effective target.
    pub row_text: Color,
    /// Secondary text: extensions, detected paths, the source badge, hints.
    pub secondary_text: Color,
    /// Fill under the pointer in the `Open with` table.
    pub hover: Color,
    /// Fill of the `Open with` row whose target menu is open.
    pub selected: Color,
    /// Warning glyph and the missing-program message.
    pub warning: Color,
    /// Error text in the bottom problem line.
    pub error: Color,
    /// Rules between the sections and under the table header.
    pub divider: Color,
    /// Background strip of the bottom problem line (only drawn when there is
    /// a problem to report).
    pub status_bar: Color,
    /// Page title ("External Launchers").
    pub title_text: Color,
    /// The accent that marks the default editor and an active field outline.
    pub accent: Color,
    /// Filled chrome button (Detect, Reset all) — the same contrast as the
    /// Preferences panel's buttons, not a bare text label.
    pub button_fill: Color,
    pub button_hover: Color,
    pub button_active: Color,
    pub button_border: Color,
    pub button_text: Color,

    pub text_size: f32,
    pub title_size: f32,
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
    /// Edge of the application and file-family icons.
    pub icon_size: f32,
    /// Gap between an icon and the text it introduces.
    pub icon_gap: f32,
    /// Width of the "Default for Sniffed" dropdown.
    pub field_width: f32,
    /// Space between two sections (after the preceding block).
    pub section_gap: f32,
    pub button_border_width: f32,
    pub button_corner_radius: u8,
    /// Folder holding the per-family row icons (FileType::icon file names).
    pub type_icon_root: String,
    /// The generic file icon, for "Other files" (the unknown-type row).
    pub file_icon: String,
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
            section_bar: Color::from_srgb8([0x3C, 0x3C, 0x3C, 255]),
            section_text: Color::from_srgb8([0xDC, 0xDC, 0xDC, 255]),
            table_header: Color::from_srgb8([0x8C, 0x8C, 0x8C, 255]),
            row_text: Color::from_srgb8([0xC8, 0xC8, 0xC8, 255]),
            secondary_text: Color::from_srgb8([0x8C, 0x8C, 0x8C, 255]),
            hover: Color::from_srgb8([0x42, 0x42, 0x42, 255]),
            selected: Color::from_srgb8([0x3C, 0x4B, 0x64, 255]),
            warning: Color::from_srgb8([0xE0, 0xB0, 0x40, 255]),
            error: Color::from_srgb8([0xE0, 0x6A, 0x60, 255]),
            divider: Color::from_srgb8([0x2B, 0x2B, 0x2B, 255]),
            status_bar: Color::from_srgb8([0x2B, 0x2B, 0x2B, 255]),
            title_text: Color::from_srgb8([0xEE, 0xEE, 0xEE, 255]),
            accent: Color::from_srgb8([0x4A, 0x90, 0xD9, 255]),
            button_fill: Color::from_srgb8([0x45, 0x45, 0x45, 255]),
            button_hover: Color::from_srgb8([0x56, 0x56, 0x56, 255]),
            button_active: Color::from_srgb8([0x33, 0x33, 0x33, 255]),
            button_border: Color::from_srgb8([0x6E, 0x6E, 0x6E, 255]),
            button_text: Color::from_srgb8([0xDC, 0xDC, 0xDC, 255]),

            text_size: 12.0,
            title_size: 15.0,
            secondary_text_size: 11.0,
            row_height: 24.0,
            header_height: 24.0,
            padding: 12.0,
            type_width: 170.0,
            source_width: 84.0,
            status_width: 24.0,
            status_height: 20.0,
            args_height: 48.0,
            icon_size: 18.0,
            icon_gap: 6.0,
            field_width: 160.0,
            section_gap: 10.0,
            button_border_width: 1.0,
            button_corner_radius: 2,
            type_icon_root: String::from("Preferences/Textures/project/types"),
            file_icon: String::from("Preferences/Textures/project/file.png"),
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
            title_text: Color::from_srgb8([0x1E, 0x1E, 0x1E, 255]),
            accent: Color::from_srgb8([0x2C, 0x5D, 0x87, 255]),
            button_fill: Color::from_srgb8([0xE0, 0xE0, 0xE0, 255]),
            button_hover: Color::from_srgb8([0xF0, 0xF0, 0xF0, 255]),
            button_active: Color::from_srgb8([0xD5, 0xD5, 0xD5, 255]),
            button_border: Color::from_srgb8([0xA8, 0xA8, 0xA8, 255]),
            button_text: Color::from_srgb8([0x1E, 0x1E, 0x1E, 255]),
            type_icon_root: String::from("Preferences/Textures/project/types/light"),
            file_icon: String::from("Preferences/Textures/project/light/file.png"),
            ..Self::dark()
        }
    }
}

impl ExternalLaunchersPanelStyle {
    /// The filled chrome button the panel uses for its header controls
    /// (`Detect`, `Reset all`). The Preferences panel's `Reset` is the same
    /// shape: a shaded box with a 1 px outline, not a bare label that appears
    /// only on hover.
    pub fn button_style(&self) -> ButtonStyle {
        ButtonStyle::new(TextStyle::sized(self.button_text.to_egui(), self.text_size))
            .fills(
                self.button_fill.to_egui(),
                self.button_hover.to_egui(),
                self.button_active.to_egui(),
            )
            .stroke(egui::Stroke::new(
                self.button_border_width,
                self.button_border.to_egui(),
            ))
            .corner_radius(CornerRadius::same(self.button_corner_radius))
            .padding(Vec2::new(10.0, 0.0))
            .height(self.header_height - 4.0)
    }
}

#[cfg(test)]
mod tests {
    use kairos_editor_widgets::style::StyleFile;

    use super::*;

    #[test]
    fn the_chrome_button_uses_the_filled_state_tokens() {
        let style = ExternalLaunchersPanelStyle::dark();
        let button = style.button_style();

        assert_eq!(button.fill, style.button_fill.to_egui());
        assert_eq!(button.hover_fill, style.button_hover.to_egui());
        assert_eq!(button.active_fill, style.button_active.to_egui());
        assert_eq!(
            button.text.font_id(&egui::Style::default()).size,
            style.text_size
        );
        assert_eq!(button.height, style.header_height - 4.0);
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
