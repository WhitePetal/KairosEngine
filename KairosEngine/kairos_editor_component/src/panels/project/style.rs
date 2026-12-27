//! Project panel style: the measured Unity/Tuanjie Project window appearance.
//!
//! The values are code defaults for [`ProjectStyle`], persisted per component in
//! `Preferences/Styles/ProjectStyle.ron` (dark + light). The panel loads the file
//! in `Panel::init`; editing it restyles the Project panel without a rebuild, and
//! `#[derive(StyleRow)]` puts every token in the Preferences skin editor for
//! free.
//!
//! Two halves:
//!
//! * the tree's visual tokens (row height, indent, icon size, the selection
//!   color) are also what `kairos_editor_widgets::tree::TreeStyle` consumes, so
//!   [`ProjectStyle::tree`] projects them into the widget's own type;
//! * the panel chrome (toolbar, splitter, breadcrumb, status bar) is drawn by the
//!   panel itself, so it reads these tokens directly.
//!
//! The seven tree tokens that the legacy `ProjectWindowStyle.toml` actually
//! defined are inherited 1:1 (see [`ProjectStyle::dark`]); everything the legacy
//! window had no token for (toolbar, status bar, breadcrumb, hover, separator,
//! splitter) is measured against the Console panel's palette, which is the same
//! Unity/Tuanjie skin.

use egui::Stroke;
use kairos_color::Color;
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::content_grid::ContentGridStyle;
use kairos_editor_widgets::search::SearchFieldStyle;
use kairos_editor_widgets::slider::SliderStyle;
use kairos_editor_widgets::style::Style;
use kairos_editor_widgets::tree::TreeStyle;
use serde::{Deserialize, Serialize};

use crate::style_row::StyleRow;

/// Appearance tokens for the Project panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, StyleRow)]
pub struct ProjectStyle {
    // --- tree pane ---
    /// Background of the whole panel body (both columns and the status bar).
    pub background: Color,
    /// Row names. Folders and files share one colour, as Unity 2022 draws
    /// them; the legacy `directory_header_color` pale yellow is not carried over.
    pub row_text: Color,
    /// The grey type label at the right end of a file row (legacy `file_suffix_color`).
    pub suffix_text: Color,
    /// Selected-row fill (legacy `selected_file_background_color`).
    pub selected_bg: Color,
    /// Selected-row corner radius (legacy `selected_file_background_corner_radius`).
    pub selected_radius: u8,
    /// Row under the pointer.
    pub hover_bg: Color,
    /// Expand/collapse triangle.
    pub expander: Color,
    /// The 1 px rule above a system directory (Library) and under the toolbar.
    pub separator: Color,
    pub separator_width: f32,

    pub min_tree_width: f32,
    pub min_content_width: f32,
    pub button_padding: f32,

    /// Drag drop-target wash under the row the pointer would drop onto (M3).
    ///
    /// Translucent, so the row's own hover/selection fill still reads under it;
    /// the outline is the same blue, opaque.
    pub drop_fill: Color,
    pub drop_stroke: Color,
    pub drop_stroke_width: f32,

    // --- tree geometry (Unity's Project browser measures) ---
    pub row_height: f32,
    pub indent: f32,
    pub expander_size: f32,
    /// Legacy `file_icon_size`.
    pub icon_size: f32,
    pub row_text_size: f32,
    /// Legacy `file_header_size`: the type label's size.
    pub suffix_text_size: f32,

    // --- toolbar ---
    pub toolbar_bg: Color,
    pub toolbar_text: Color,
    pub toolbar_height: f32,
    /// Size of the toolbar's hidden-files eye (Unity's toolbar icons are 16 px).
    pub hidden_icon_size: f32,
    /// Tint of the hidden-files eye while its toggle is on: the skin's
    /// full-strength ink (white on dark, dark ink on light). It keeps the eye
    /// the foreground even against the brighter active segment fill.
    pub toolbar_icon_active: Color,
    /// Hover/active fill of a toolbar button and of a hovered breadcrumb.
    pub control_hover: Color,

    // --- toolbar search field (Unity/Tuanjie's browser search bar) ---
    /// Idle fill of the search field; sits inside the toolbar band.
    pub search_bg: Color,
    /// Fill once the field owns keyboard focus.
    pub search_bg_focused: Color,
    /// 1 px outline of the idle field.
    pub search_border: Color,
    /// Outline while focused: the accent that says where typing lands.
    pub search_border_focused: Color,
    /// Query text.
    pub search_text: Color,
    /// Placeholder text shown while the query is empty.
    pub search_placeholder: Color,
    /// Magnifier and clear-button glyphs.
    pub search_icon: Color,
    /// Height of the field inside the toolbar band (leaves 3 px above and below).
    pub search_height: f32,
    /// Magnifier / clear glyph box.
    pub search_icon_size: f32,

    // --- content grid / list ---
    /// Side padding of the grid's cells from the content pane's edges.
    pub content_grid_pad: f32,
    /// Breathing room between the content header's closing rule and the first
    /// row of cells. Without it the icons touch the header and read as a
    /// continuation of the chrome rather than as content.
    pub content_grid_top_pad: f32,
    /// Vertical gap between one grid row and the next.
    pub content_grid_row_gap: f32,
    /// Horizontal gap between neighbouring grid cells. Keeps tile fills and
    /// labels from touching across a row, so the grid reads as separate items.
    pub content_grid_column_gap: f32,
    /// Horizontal slack added to the icon size to get a cell's width.
    pub content_cell_extra_width: f32,
    /// Icon box in the one-per-row list mode (the tree row's icon size).
    pub content_list_icon_size: f32,

    // --- zoom slider (status bar, right side of the content pane) ---
    /// Width of the slider's hit area in the status bar.
    pub zoom_slider_width: f32,
    pub zoom_track: Color,
    /// Track segment left of the handle.
    pub zoom_track_active: Color,
    pub zoom_handle: Color,
    pub zoom_handle_hover: Color,
    pub zoom_track_height: f32,
    pub zoom_handle_radius: f32,

    // --- splitter ---
    pub splitter_idle: Color,
    pub splitter_hover: Color,
    pub splitter_active: Color,
    pub splitter_width: f32,
    /// Half-width of the draggable band around the splitter line.
    pub splitter_grab: f32,

    // --- content header (the breadcrumb bar over the right pane) ---
    /// Header background: a shade darker than the body so the bar reads as
    /// chrome, like Unity/Tuanjie's Project browser header.
    pub header_bg: Color,
    /// Header height; the breadcrumb lives inside it and a 1 px rule closes it.
    pub header_height: f32,
    pub breadcrumb_text: Color,
    pub breadcrumb_separator: Color,
    /// The dark vertical rule between search scope segments. Its own token
    /// instead of `separator`/`breadcrumb_separator` because the header band
    /// (`header_bg`) is lighter than the toolbar, and a scope rule needs the
    /// same dark contrast as the Profiler toolbar's segment rules.
    pub scope_divider: Color,

    /// Empty-state and hint text (the right pane until the grid lands).
    pub hint_text: Color,

    // --- status bar ---
    pub status_bg: Color,
    pub status_text: Color,
    pub status_height: f32,
    pub status_text_size: f32,

    /// Row icon files (runtime assets under `Preferences/Textures/project`).
    pub icons: ProjectIcons,

    /// Folder holding the per-type row icons; the type table supplies only the
    /// file name (`FileType::icon`). M3/T16 puts the dark set in
    /// `.../project/types` and the light set in `.../project/types/light`.
    pub type_icon_root: String,

    /// Tab-header artwork. `serde(default)` keeps style files written before the
    /// icon existed loadable.
    #[serde(default = "default_tab_icon")]
    pub tab_icon: String,
}

/// Icon files of the Project panel, relative to the editor's working directory
/// (see `kairos_editor_widgets::ui_image`).
///
/// `folder` / `folder_open` / `file` are the tree's row icons; `eye_open` /
/// `eye_crossed` are the toolbar's hidden-files toggle, Unity's scene-visibility
/// eye (open = dot files and `.meta` sidecars are shown, crossed = filtered).
/// `asset_libraries_on` / `asset_libraries_off` are the toolbar's project-original
/// Asset Libraries toggle: three books on a shelf, and the same icon with a
/// diagonal slash when Library search inclusion is off.
///
/// The artwork is extracted from the local Unity/Tuanjie editor resources by
/// `scripts/extract_tuanjie_icons.py` (row icons 64x64, toolbar eye 32x32); the
/// reason is in `Preferences/Textures/project/README.md`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, StyleRow)]
pub struct ProjectIcons {
    pub folder: String,
    pub folder_open: String,
    /// Generic document icon. M2 draws it for every file; the per-type icons
    /// arrive with the `FileTypeRegistry` in M5.
    pub file: String,
    pub eye_open: String,
    pub eye_crossed: String,
    pub asset_libraries_on: String,
    pub asset_libraries_off: String,
}

impl ProjectIcons {
    pub fn dark() -> Self {
        Self {
            folder: String::from("Preferences/Textures/project/folder.png"),
            folder_open: String::from("Preferences/Textures/project/folder_open.png"),
            file: String::from("Preferences/Textures/project/file.png"),
            eye_open: String::from("Preferences/Textures/project/eye_open.png"),
            eye_crossed: String::from("Preferences/Textures/project/eye_crossed.png"),
            asset_libraries_on: String::from("Preferences/Textures/project/asset_libraries_on.png"),
            asset_libraries_off: String::from(
                "Preferences/Textures/project/asset_libraries_off.png",
            ),
        }
    }

    pub fn light() -> Self {
        Self {
            folder: String::from("Preferences/Textures/project/light/folder.png"),
            folder_open: String::from("Preferences/Textures/project/light/folder_open.png"),
            file: String::from("Preferences/Textures/project/light/file.png"),
            eye_open: String::from("Preferences/Textures/project/light/eye_open.png"),
            eye_crossed: String::from("Preferences/Textures/project/light/eye_crossed.png"),
            asset_libraries_on: String::from(
                "Preferences/Textures/project/light/asset_libraries_on.png",
            ),
            asset_libraries_off: String::from(
                "Preferences/Textures/project/light/asset_libraries_off.png",
            ),
        }
    }

    /// Every path, in deterministic order, for preloading in `Panel::init`.
    pub fn all(&self) -> [&str; 7] {
        [
            &self.folder,
            &self.folder_open,
            &self.file,
            &self.eye_open,
            &self.eye_crossed,
            &self.asset_libraries_on,
            &self.asset_libraries_off,
        ]
    }
}

fn default_tab_icon() -> String {
    String::from("Preferences/Textures/tab_icons/project.png")
}

impl Default for ProjectStyle {
    fn default() -> Self {
        Self::dark()
    }
}

impl ProjectStyle {
    /// The widget-side projection of the tree tokens.
    ///
    /// The widget deliberately does not know the panel's style type (the widgets
    /// crate cannot see domain components), so the panel hands it this narrow
    /// value every pass.
    pub fn tree(&self) -> TreeStyle {
        TreeStyle {
            row_height: self.row_height,
            indent: self.indent,
            expander: self.expander_size,
            icon: self.icon_size,
            text_size: self.row_text_size,
            suffix_size: self.suffix_text_size,
            text: self.row_text.to_egui(),
            suffix: self.suffix_text.to_egui(),
            selected_bg: self.selected_bg.to_egui(),
            selected_radius: self.selected_radius,
            hover_bg: self.hover_bg.to_egui(),
            expander_color: self.expander.to_egui(),
            separator: self.separator.to_egui(),
            separator_width: self.separator_width,
            drop_fill: self.drop_fill.to_egui(),
            drop_stroke: Stroke::new(self.drop_stroke_width, self.drop_stroke.to_egui()),
            bg: self.background.to_egui(),
        }
    }

    /// The search field's widget tokens.
    ///
    /// The field's glyphs and text sit inside a recessed well; `padding_left`
    /// reserves the magnifier and its label gap, `padding_right` the clear
    /// button's hit box.
    pub fn search_field(&self) -> SearchFieldStyle {
        SearchFieldStyle {
            background: self.search_bg.to_egui(),
            focused_background: self.search_bg_focused.to_egui(),
            border: self.search_border.to_egui(),
            focused_border: self.search_border_focused.to_egui(),
            border_width: 1.0,
            corner_radius: 3,
            text: self.search_text.to_egui(),
            placeholder: self.search_placeholder.to_egui(),
            icon: self.search_icon.to_egui(),
            text_size: self.row_text_size,
            icon_size: self.search_icon_size,
            padding_left: self.search_icon_size + 8.0,
            padding_right: self.search_icon_size + 8.0,
        }
    }

    /// The content pane's grid / list tokens.
    pub fn content_grid(&self) -> ContentGridStyle {
        ContentGridStyle {
            grid_pad: self.content_grid_pad,
            cell_extra_width: self.content_cell_extra_width,
            column_gap: self.content_grid_column_gap,
            row_gap: self.content_grid_row_gap,
            list_row_height: self.row_height,
            list_icon: self.content_list_icon_size,
            text_size: self.row_text_size,
            suffix_size: self.suffix_text_size,
            text: self.row_text.to_egui(),
            suffix: self.suffix_text.to_egui(),
            selected_bg: self.selected_bg.to_egui(),
            selected_radius: self.selected_radius,
            hover_bg: self.hover_bg.to_egui(),
            drop_fill: self.drop_fill.to_egui(),
            drop_stroke: Stroke::new(self.drop_stroke_width, self.drop_stroke.to_egui()),
            bg: self.background.to_egui(),
            ..ContentGridStyle::dark()
        }
    }

    /// The zoom slider's widget tokens.
    pub fn zoom_slider(&self) -> SliderStyle {
        SliderStyle {
            track: self.zoom_track.to_egui(),
            track_active: self.zoom_track_active.to_egui(),
            handle: self.zoom_handle.to_egui(),
            handle_hover: self.zoom_handle_hover.to_egui(),
            track_height: self.zoom_track_height,
            handle_radius: self.zoom_handle_radius,
            hit_height: self.status_height,
        }
    }
}

impl Style for ProjectStyle {
    const FILE: &'static str = "ProjectStyle.ron";

    /// The dark skin. The tree tokens marked "legacy" are the ones
    /// `ProjectWindowStyle.toml` defined; the rest is measured against the
    /// Console panel (same Unity/Tuanjie 2022.3 skin).
    fn dark() -> Self {
        Self {
            // Legacy [hierachy] tokens.
            row_text: Color::from_srgb8([0xC8, 0xC8, 0xC8, 255]),
            suffix_text: Color::from_srgb8([0x78, 0x78, 0x78, 255]),
            selected_bg: Color::from_srgb8([0x3C, 0x4B, 0x64, 255]),
            selected_radius: 4,
            icon_size: 18.0,
            suffix_text_size: 11.0,

            // Measured against the Console skin.
            background: Color::from_srgb8([0x38, 0x38, 0x38, 255]),
            hover_bg: Color::from_srgb8([0x42, 0x42, 0x42, 255]),
            expander: Color::from_srgb8([0xA8, 0xA8, 0xA8, 255]),
            separator: Color::from_srgb8([0x2B, 0x2B, 0x2B, 255]),
            separator_width: 1.0,

            min_tree_width: 120.0,
            min_content_width: 160.0,
            button_padding: 6.0,

            // The menu highlight blue, washed over the row; the widget's own
            // default is the same pair (M3 drag).
            drop_fill: Color::from_srgb8([0x2C, 0x5D, 0x87, 0x80]),
            drop_stroke: Color::from_srgb8([0x5A, 0x9B, 0xE0, 255]),
            drop_stroke_width: 1.0,
            row_height: 20.0,
            indent: 14.0,
            expander_size: 13.0,
            row_text_size: 12.0,

            toolbar_bg: Color::from_srgb8([0x35, 0x35, 0x35, 255]),
            toolbar_text: Color::from_srgb8([0xB1, 0xB1, 0xB1, 255]),
            toolbar_height: 28.0,
            hidden_icon_size: 16.0,
            toolbar_icon_active: Color::from_srgb8([0xFF, 0xFF, 0xFF, 255]),
            control_hover: Color::from_srgb8([0x46, 0x46, 0x46, 255]),

            // The browser search bar is a recessed well in the toolbar: darker
            // than the band, a 1 px dark edge, and the accent outline once it
            // owns typing.
            search_bg: Color::from_srgb8([0x2B, 0x2B, 0x2B, 255]),
            search_bg_focused: Color::from_srgb8([0x30, 0x30, 0x30, 255]),
            search_border: Color::from_srgb8([0x1F, 0x1F, 0x1F, 255]),
            search_border_focused: Color::from_srgb8([0x5A, 0x9B, 0xE0, 255]),
            search_text: Color::from_srgb8([0xD8, 0xD8, 0xD8, 255]),
            search_placeholder: Color::from_srgb8([0x7E, 0x7E, 0x7E, 255]),
            search_icon: Color::from_srgb8([0x9A, 0x9A, 0x9A, 255]),
            search_height: 22.0,
            search_icon_size: 14.0,

            content_grid_pad: 8.0,
            content_grid_top_pad: 8.0,
            content_grid_row_gap: 8.0,
            content_grid_column_gap: 8.0,
            content_cell_extra_width: 30.0,
            content_list_icon_size: 18.0,

            zoom_slider_width: 96.0,
            zoom_track: Color::from_srgb8([0x48, 0x48, 0x48, 255]),
            zoom_track_active: Color::from_srgb8([0x7A, 0x7A, 0x7A, 255]),
            zoom_handle: Color::from_srgb8([0xB1, 0xB1, 0xB1, 255]),
            zoom_handle_hover: Color::from_srgb8([0xE0, 0xE0, 0xE0, 255]),
            zoom_track_height: 3.0,
            zoom_handle_radius: 5.0,

            splitter_idle: Color::from_srgb8([0x20, 0x20, 0x20, 255]),
            splitter_hover: Color::from_srgb8([0x46, 0x46, 0x46, 255]),
            splitter_active: Color::from_srgb8([0xB1, 0xB1, 0xB1, 255]),
            splitter_width: 1.0,
            splitter_grab: 3.0,

            header_bg: Color::from_srgb8([0x2F, 0x2F, 0x2F, 255]),
            header_height: 26.0,
            breadcrumb_text: Color::from_srgb8([0xC8, 0xC8, 0xC8, 255]),
            breadcrumb_separator: Color::from_srgb8([0x78, 0x78, 0x78, 255]),
            scope_divider: Color::from_srgb8([0x1F, 0x1F, 0x1F, 255]),
            hint_text: Color::from_srgb8([0x78, 0x78, 0x78, 255]),

            status_bg: Color::from_srgb8([0x2B, 0x2B, 0x2B, 255]),
            status_text: Color::from_srgb8([0xA0, 0xA0, 0xA0, 255]),
            status_height: 18.0,
            status_text_size: 11.0,

            icons: ProjectIcons::dark(),
            type_icon_root: String::from("Preferences/Textures/project/types"),
            tab_icon: default_tab_icon(),
        }
    }

    /// Light-skin starting point. The legacy window only had a dark skin, so
    /// these are the Console light skin's conventions applied to the same tokens
    /// and should be reviewed against a light-skin capture before being called
    /// final.
    fn light() -> Self {
        Self {
            row_text: Color::from_srgb8([0x20, 0x20, 0x20, 255]),
            suffix_text: Color::from_srgb8([0x6A, 0x6A, 0x6A, 255]),
            selected_bg: Color::from_srgb8([0x3B, 0x6E, 0xA5, 255]),
            background: Color::from_srgb8([0xC8, 0xC8, 0xC8, 255]),
            hover_bg: Color::from_srgb8([0xD4, 0xD4, 0xD4, 255]),
            expander: Color::from_srgb8([0x50, 0x50, 0x50, 255]),
            separator: Color::from_srgb8([0xA6, 0xA6, 0xA6, 255]),
            // Light keeps the same blue: it is the only semantic colour the
            // tree has, so it must not change family with the theme.
            drop_fill: Color::from_srgb8([0x2C, 0x5D, 0x87, 0x59]),
            drop_stroke: Color::from_srgb8([0x2C, 0x5D, 0x87, 255]),
            toolbar_bg: Color::from_srgb8([0xC8, 0xC8, 0xC8, 255]),
            toolbar_text: Color::from_srgb8([0x20, 0x20, 0x20, 255]),
            toolbar_icon_active: Color::from_srgb8([0x20, 0x20, 0x20, 255]),
            control_hover: Color::from_srgb8([0xB4, 0xB4, 0xB4, 255]),
            search_bg: Color::from_srgb8([0xE2, 0xE2, 0xE2, 255]),
            search_bg_focused: Color::from_srgb8([0xF2, 0xF2, 0xF2, 255]),
            search_border: Color::from_srgb8([0xA0, 0xA0, 0xA0, 255]),
            search_border_focused: Color::from_srgb8([0x3B, 0x6E, 0xA5, 255]),
            search_text: Color::from_srgb8([0x20, 0x20, 0x20, 255]),
            search_placeholder: Color::from_srgb8([0x70, 0x70, 0x70, 255]),
            search_icon: Color::from_srgb8([0x60, 0x60, 0x60, 255]),
            zoom_track: Color::from_srgb8([0x9A, 0x9A, 0x9A, 255]),
            zoom_track_active: Color::from_srgb8([0x6A, 0x6A, 0x6A, 255]),
            zoom_handle: Color::from_srgb8([0x60, 0x60, 0x60, 255]),
            zoom_handle_hover: Color::from_srgb8([0x30, 0x30, 0x30, 255]),
            splitter_idle: Color::from_srgb8([0xA6, 0xA6, 0xA6, 255]),
            splitter_hover: Color::from_srgb8([0x8A, 0x8A, 0x8A, 255]),
            splitter_active: Color::from_srgb8([0x5A, 0x5A, 0x5A, 255]),
            header_bg: Color::from_srgb8([0xBD, 0xBD, 0xBD, 255]),
            breadcrumb_text: Color::from_srgb8([0x20, 0x20, 0x20, 255]),
            breadcrumb_separator: Color::from_srgb8([0x6A, 0x6A, 0x6A, 255]),
            scope_divider: Color::from_srgb8([0x6A, 0x6A, 0x6A, 255]),
            hint_text: Color::from_srgb8([0x6A, 0x6A, 0x6A, 255]),
            status_bg: Color::from_srgb8([0xB4, 0xB4, 0xB4, 255]),
            status_text: Color::from_srgb8([0x60, 0x60, 0x60, 255]),
            icons: ProjectIcons::light(),
            type_icon_root: String::from("Preferences/Textures/project/types/light"),
            tab_icon: String::from("Preferences/Textures/tab_icons/light/project.png"),
            ..Self::dark()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_editor_widgets::style::StyleFile;

    fn workspace() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    #[test]
    fn icon_files_exist_for_both_skins() {
        for style in [ProjectStyle::dark(), ProjectStyle::light()] {
            for path in style.icons.all() {
                assert!(
                    workspace().join(path).is_file(),
                    "missing project row icon {path}"
                );
            }
            // Every family with artwork must resolve for this skin: the table
            // names the file, the skin the folder (T16).
            for kind in kairos_editor_core::project::FileTypeRegistry::builtin()
                .types()
                .filter(|kind| !kind.icon.is_empty())
            {
                let path = format!("{}/{}", style.type_icon_root, kind.icon);
                assert!(
                    workspace().join(&path).is_file(),
                    "missing {} icon {path}",
                    kind.id
                );
            }
        }
    }

    #[test]
    fn tab_icon_files_exist_for_both_skins() {
        for style in [ProjectStyle::dark(), ProjectStyle::light()] {
            assert!(
                workspace().join(&style.tab_icon).is_file(),
                "missing tab icon {}",
                style.tab_icon
            );
        }
    }

    /// The committed skin is the documented starting point, so it must carry
    /// every token: adding one means updating `Preferences/Styles/ProjectStyle.ron`
    /// as well (a missing field fails to parse; it does not fall back silently).
    #[test]
    fn the_committed_style_file_parses() {
        let workspace = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let file = StyleFile::<ProjectStyle>::load_from(
            &workspace.join(StyleFile::<ProjectStyle>::path()),
        )
        .expect("Preferences/Styles/ProjectStyle.ron parses");

        assert!(file.dark.header_height > 0.0);
        assert!(file.light.header_height > 0.0);
        assert_ne!(
            file.dark.header_bg, file.dark.background,
            "the content header must read as chrome, not as body"
        );
    }

    #[test]
    fn defaults_round_trip_through_ron_as_hex_colors() {
        let dir = std::env::temp_dir().join(format!(
            "kairos-project-style-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let path = dir.join("ProjectStyle.ron");
        let _ = std::fs::remove_dir_all(&dir);

        StyleFile::<ProjectStyle>::defaults()
            .save_to(&path)
            .expect("save style");
        let text = std::fs::read_to_string(&path).expect("read style");
        assert!(text.contains("\"#383838\""), "{text}");
        assert!(!text.contains("Color"), "{text}");

        let loaded = StyleFile::<ProjectStyle>::load_from(&path).expect("load style");
        assert_eq!(loaded.dark, ProjectStyle::dark());
        assert_eq!(loaded.light, ProjectStyle::light());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_tree_projection_carries_the_tree_tokens() {
        let style = ProjectStyle::dark();
        let tree = style.tree();
        assert_eq!(tree.row_height, style.row_height);
        assert_eq!(tree.indent, style.indent);
        assert_eq!(tree.icon, style.icon_size);
        assert_eq!(tree.selected_bg, style.selected_bg.to_egui());
        assert_eq!(tree.selected_radius, style.selected_radius);
        assert_eq!(tree.drop_fill, style.drop_fill.to_egui());
        assert_eq!(
            tree.drop_stroke,
            Stroke::new(style.drop_stroke_width, style.drop_stroke.to_egui())
        );
        assert_eq!(tree.bg, style.background.to_egui());
    }
}
