//! Asset Libraries panel appearance.
//!
//! Code defaults for [`AssetLibrariesPanelStyle`], persisted per component to
//! `Preferences/Styles/AssetLibrariesPanel.ron` (dark + light). The panel loads
//! the file in `Panel::init`, and the Preferences page edits the same tokens
//! through `#[derive(StyleRow)]`.
//!
//! Only the panel owns its frame, list and detail colours and metrics. Buttons
//! come from the shared `button` widget, value fields from the shared
//! `EditorFieldStyle`, and the creation dialog from the shared `Modal` skin;
//! they are projected at the call site instead of copied here.

use egui::{CornerRadius, Stroke, Vec2};
use kairos_color::Color;
use kairos_editor_widgets::button::ButtonStyle;
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::style::Style;
use kairos_editor_widgets::text::TextStyle;
use serde::{Deserialize, Serialize};

use crate::style_row::StyleRow;

/// Appearance tokens for the Asset Libraries manager: the body, the
/// selectable library list and the detail pane under it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, StyleRow)]
pub struct AssetLibrariesPanelStyle {
    /// Panel body behind everything.
    pub background: Color,
    /// Page heading ("Asset Libraries") and the selected library name.
    pub title_text: Color,
    /// Ordinary body text: list rows, detail values.
    pub body_text: Color,
    /// Hints, secondary metadata and the trailing source/scope labels.
    pub secondary_text: Color,
    /// Errors, stale-index warnings and global problem lines.
    pub warning: Color,
    /// Rules between the list and the detail pane, and list borders.
    pub divider: Color,
    /// Fill behind the library list.
    pub list_background: Color,
    /// 1 px outline around the list.
    pub list_border: Color,
    /// Hovered list row.
    pub row_hover: Color,
    /// Selected list row (the accent stripe is `accent`).
    pub row_selected: Color,
    /// The 2 px stripe marking the selected row and the active field outline.
    pub accent: Color,

    /// Fill of the rounded outer frame that groups the embedded Library
    /// Browser's toolbar, tree, content header/grid and status bar.
    pub browser_group_background: Color,
    /// 1 px outline around that browser group.
    pub browser_group_border: Color,
    pub browser_group_border_width: f32,
    pub browser_group_radius: u8,
    /// Inset between the group frame and the browser chrome.
    pub browser_group_padding: f32,

    /// Filled chrome button: Refresh and dialog actions. The list's add/remove
    /// pair comes from the shared List skin instead.
    pub button_fill: Color,
    pub button_hover: Color,
    pub button_active: Color,
    pub button_border: Color,
    pub button_text: Color,

    pub title_size: f32,
    pub body_size: f32,
    pub secondary_size: f32,
    /// Inner margin of the panel body.
    pub padding: f32,
    /// Space between the page heading, the list section and the detail pane.
    pub section_gap: f32,
    /// Height of one selectable library row.
    pub row_height: f32,
    /// Left/right inset of a row's text.
    pub row_inset: f32,
    /// Side of a library's icon in the list and in the detail header.
    pub icon_size: f32,
    /// Gap between that icon and the library name.
    pub icon_gap: f32,
    /// Icon used when a library does not configure one (or its file is
    /// unreadable). This is the editor-relative engine icon.
    pub default_icon: String,
    /// Width of the selected-row accent stripe.
    pub accent_width: f32,
    pub list_radius: u8,
    pub list_border_width: f32,
    /// Floor and ceiling of the list's scroll viewport. The viewport also
    /// takes at most `list_max_fraction` of the remaining body height.
    pub list_min_height: f32,
    pub list_max_height: f32,
    pub list_max_fraction: f32,
    pub button_height: f32,
    pub button_radius: u8,
    pub button_border_width: f32,
    /// Label column of the detail pane's key/value rows.
    pub detail_label_width: f32,
    /// Vertical gap between detail rows.
    pub detail_row_gap: f32,
    /// Right-hand gutter kept clear of the detail scroll bar.
    pub scrollbar_gap: f32,
}

impl Default for AssetLibrariesPanelStyle {
    fn default() -> Self {
        Self::dark()
    }
}

impl Style for AssetLibrariesPanelStyle {
    const FILE: &'static str = "AssetLibrariesPanel.ron";

    fn dark() -> Self {
        Self {
            background: Color::from_srgb8([0x36, 0x36, 0x36, 255]),
            title_text: Color::from_srgb8([0xEE, 0xEE, 0xEE, 255]),
            body_text: Color::from_srgb8([0xC8, 0xC8, 0xC8, 255]),
            secondary_text: Color::from_srgb8([0x8C, 0x8C, 0x8C, 255]),
            warning: Color::from_srgb8([0xE0, 0xB0, 0x40, 255]),
            divider: Color::from_srgb8([0x2A, 0x2A, 0x2A, 255]),

            list_background: Color::from_srgb8([0x2E, 0x2E, 0x2E, 255]),
            list_border: Color::from_srgb8([0x26, 0x26, 0x26, 255]),
            row_hover: Color::from_srgb8([0x3E, 0x3E, 0x3E, 255]),
            row_selected: Color::from_srgb8([0x45, 0x45, 0x45, 255]),
            accent: Color::from_srgb8([0x4A, 0x90, 0xD9, 255]),

            browser_group_background: Color::from_srgb8([0x28, 0x28, 0x28, 255]),
            browser_group_border: Color::from_srgb8([0x1E, 0x1E, 0x1E, 255]),
            browser_group_border_width: 1.0,
            browser_group_radius: 4,
            browser_group_padding: 3.0,

            button_fill: Color::from_srgb8([0x45, 0x45, 0x45, 255]),
            button_hover: Color::from_srgb8([0x56, 0x56, 0x56, 255]),
            button_active: Color::from_srgb8([0x33, 0x33, 0x33, 255]),
            button_border: Color::from_srgb8([0x6E, 0x6E, 0x6E, 255]),
            button_text: Color::from_srgb8([0xDC, 0xDC, 0xDC, 255]),

            title_size: 15.0,
            body_size: 12.0,
            secondary_size: 11.0,
            padding: 14.0,
            section_gap: 8.0,
            row_height: 24.0,
            row_inset: 8.0,
            icon_size: 16.0,
            icon_gap: 6.0,
            default_icon: "Preferences/Textures/engine_icon.png".to_owned(),
            accent_width: 2.0,
            list_radius: 2,
            list_border_width: 1.0,
            list_min_height: 128.0,
            list_max_height: 240.0,
            list_max_fraction: 0.36,
            button_height: 22.0,
            button_radius: 2,
            button_border_width: 1.0,
            detail_label_width: 84.0,
            detail_row_gap: 3.0,
            scrollbar_gap: 8.0,
        }
    }

    fn light() -> Self {
        Self {
            background: Color::from_srgb8([0xEB, 0xEB, 0xEB, 255]),
            title_text: Color::from_srgb8([0x1E, 0x1E, 0x1E, 255]),
            body_text: Color::from_srgb8([0x2A, 0x2A, 0x2A, 255]),
            secondary_text: Color::from_srgb8([0x6E, 0x6E, 0x6E, 255]),
            warning: Color::from_srgb8([0x8A, 0x6A, 0x00, 255]),
            divider: Color::from_srgb8([0xC4, 0xC4, 0xC4, 255]),

            list_background: Color::from_srgb8([0xE0, 0xE0, 0xE0, 255]),
            list_border: Color::from_srgb8([0xC4, 0xC4, 0xC4, 255]),
            row_hover: Color::from_srgb8([0xD5, 0xD5, 0xD5, 255]),
            row_selected: Color::from_srgb8([0xC8, 0xC8, 0xC8, 255]),
            accent: Color::from_srgb8([0x2C, 0x5D, 0x87, 255]),

            browser_group_background: Color::from_srgb8([0xD2, 0xD2, 0xD2, 255]),
            browser_group_border: Color::from_srgb8([0xA8, 0xA8, 0xA8, 255]),
            button_fill: Color::from_srgb8([0xF5, 0xF5, 0xF5, 255]),
            button_hover: Color::WHITE,
            button_active: Color::from_srgb8([0xDC, 0xDC, 0xDC, 255]),
            button_border: Color::from_srgb8([0xA8, 0xA8, 0xA8, 255]),
            button_text: Color::from_srgb8([0x20, 0x20, 0x20, 255]),
            ..Self::dark()
        }
    }
}

impl AssetLibrariesPanelStyle {
    /// The page heading style.
    pub fn title(&self) -> TextStyle {
        TextStyle::sized(self.title_text.to_egui(), self.title_size)
    }

    /// Ordinary body text.
    pub fn body(&self) -> TextStyle {
        TextStyle::sized(self.body_text.to_egui(), self.body_size)
    }

    /// Secondary text and hints.
    pub fn secondary(&self) -> TextStyle {
        TextStyle::sized(self.secondary_text.to_egui(), self.secondary_size)
    }

    /// The filled, outlined chrome button (same shape as Preferences' buttons).
    pub fn button_style(&self) -> ButtonStyle {
        ButtonStyle::new(self.body())
            .fills(
                self.button_fill.to_egui(),
                self.button_hover.to_egui(),
                self.button_active.to_egui(),
            )
            .stroke(Stroke::new(
                self.button_border_width,
                self.button_border.to_egui(),
            ))
            .corner_radius(CornerRadius::same(self.button_radius))
            .padding(Vec2::new(6.0, 0.0))
            .height(self.button_height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_editor_widgets::style::StyleFile;

    #[test]
    fn shipped_reference_skin_matches_the_code_defaults() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../Preferences/Styles/AssetLibrariesPanel.ron");
        let file = StyleFile::<AssetLibrariesPanelStyle>::load_from(&path)
            .expect("the reference skin parses");
        let defaults = StyleFile::<AssetLibrariesPanelStyle>::defaults();
        assert_eq!(file.dark, defaults.dark);
        assert_eq!(file.light, defaults.light);
    }
}
