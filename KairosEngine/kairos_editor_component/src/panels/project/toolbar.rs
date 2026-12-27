//! Toolbar chrome shared by the Project panel and the embedded Library Browser.
//!
//! Both surfaces browse a project-shaped tree, so their browser toolbars are
//! the same visual control: a flat Create trigger, a right-aligned search field
//! and the hidden-files eye, separated by chrome rules. Keeping the geometry
//! and drawing here means the Library Browser cannot drift into a smaller plus,
//! a missing caret or a differently placed field when the Project toolbar
//! changes. The callers still own what a picked command means.

use egui::{Color32, CornerRadius, Painter, Rect, Response, Sense, Stroke, Ui, pos2, vec2};
use kairos_editor_core::project::{CreateEntry, CreateKind, RelPath};
use kairos_editor_widgets::button::{Button, ButtonStyle};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::menu::{self, MenuStyle};
use kairos_editor_widgets::text::TextStyle;

use super::style::ProjectStyle;

/// The Create trigger is Unity/Tuanjie's flat toolbar menu: a bold `+` with a
/// small dropdown caret beside it, no box or outline. The trigger occupies the
/// full toolbar height (so its hover/open fill matches the Profiler segments)
/// and the glyph pair is centred inside it.
pub(crate) const CREATE_BUTTON_WIDTH: f32 = 42.0;
pub(crate) const CREATE_PLUS_SIZE: f32 = 18.0;
pub(crate) const CREATE_PLUS_STROKE: f32 = 2.5;
pub(crate) const CREATE_CARET_WIDTH: f32 = 9.0;
pub(crate) const CREATE_CARET_HEIGHT: f32 = 6.0;
/// Distance from the plus's right edge to the caret's left edge.
pub(crate) const CREATE_GLYPH_GAP: f32 = 5.0;
/// Horizontal inset of the Create control from the panel chrome.
pub(crate) const TOOLBAR_EDGE_PAD: f32 = 4.0;
/// Gap between a toolbar control and the chrome rule that closes its group.
pub(crate) const TOOLBAR_RULE_GAP: f32 = 6.0;
/// The search field starts this far to the right of the toolbar's centre and
/// fills the rest of the band up to the chrome rule before the eye. Its
/// magnifier and placeholder therefore sit slightly right of centre, and its
/// right edge reaches the toolbar's right end instead of stopping mid-band.
pub(crate) const SEARCH_CENTER_SHIFT: f32 = 16.0;
/// Below this the field's fixed paddings (icon + clear strips) leave too little
/// room for the query, so the field is hidden instead of drawn squeezed.
pub(crate) const SEARCH_FIELD_MIN_WIDTH: f32 = 96.0;

/// A Create entry picked from the toolbar or a context menu.
#[derive(Clone, Debug)]
pub(crate) struct CreateChoice {
    /// Folder the new entry belongs in.
    pub(crate) parent: RelPath,
    /// The type table's default name without its extension.
    pub(crate) name: &'static str,
    pub(crate) kind: CreateKind,
}

/// Allocate and paint the full-width toolbar band and its closing rule.
///
/// The returned rect includes the closing rule's height. Callers set their
/// vertical item spacing to zero so the body starts directly below it.
pub(crate) fn toolbar_band(ui: &mut Ui, style: &ProjectStyle) -> Rect {
    let width = ui.available_width();
    let (row, _) = ui.allocate_exact_size(
        vec2(width, style.toolbar_height + style.separator_width),
        Sense::hover(),
    );
    let painter = ui.painter();
    painter.rect_filled(
        Rect::from_min_size(row.min, vec2(width, style.toolbar_height)),
        CornerRadius::ZERO,
        style.toolbar_bg.to_egui(),
    );
    painter.rect_filled(
        Rect::from_min_size(
            pos2(row.left(), row.top() + style.toolbar_height),
            vec2(width, style.separator_width),
        ),
        CornerRadius::ZERO,
        style.separator.to_egui(),
    );
    row
}

/// Where the Create trigger sits on a toolbar row.
pub(crate) fn toolbar_create_rect(row: Rect, style: &ProjectStyle) -> Rect {
    Rect::from_min_size(
        pos2(row.left() + TOOLBAR_EDGE_PAD, row.top()),
        vec2(CREATE_BUTTON_WIDTH, style.toolbar_height),
    )
}

/// The hidden-files eye's square, flush with the toolbar's right edge.
pub(crate) fn toolbar_eye_rect(row: Rect, style: &ProjectStyle) -> Rect {
    let side = style.toolbar_height.max(style.hidden_icon_size + 2.0);
    Rect::from_min_size(
        pos2(row.right() - side, row.top()),
        vec2(side, style.toolbar_height),
    )
}

/// Where the permanent Asset Libraries toggle sits: an icon-only square
/// immediately left of the hidden-files eye, with its own rule closing the
/// search field before it. Like the eye, it is drawn at every panel width.
pub(crate) fn toolbar_libraries_rect(row: Rect, style: &ProjectStyle) -> Rect {
    let eye = toolbar_eye_rect(row, style);
    let side = eye.width();
    // Buttons sit directly against their 1 px rules (no floating gap): the
    // shared eye rule closes the toggle's right edge, and the toggle's leading
    // rule closes its left edge.
    let right = eye.left() - style.separator_width;
    Rect::from_min_size(
        pos2(right - side, row.top()),
        vec2(side, style.toolbar_height),
    )
}

/// The search field's rect inside a toolbar row: its left edge starts just
/// right of the row's centre and its right edge meets the chrome rule before
/// the Asset Libraries toggle, so the field fills the right half of the band up
/// to the toggle group. `None` when less than [`SEARCH_FIELD_MIN_WIDTH`] is
/// left for the query.
pub(crate) fn toolbar_search_rect(row: Rect, style: &ProjectStyle) -> Option<Rect> {
    let libraries = toolbar_libraries_rect(row, style);
    let right = libraries.left() - style.separator_width;
    toolbar_search_rect_ending_at(row, style, right)
}

/// The embedded Library Browser's search field: that toolbar has the hidden
/// eye but no Asset Libraries toggle, so the field runs to the eye's rule.
pub(crate) fn toolbar_search_rect_without_libraries(
    row: Rect,
    style: &ProjectStyle,
) -> Option<Rect> {
    let eye = toolbar_eye_rect(row, style);
    let right = eye.left() - style.separator_width;
    toolbar_search_rect_ending_at(row, style, right)
}

fn toolbar_search_rect_ending_at(row: Rect, style: &ProjectStyle, right: f32) -> Option<Rect> {
    let left = row.center().x + SEARCH_CENTER_SHIFT;
    if right - left < SEARCH_FIELD_MIN_WIDTH {
        return None;
    }
    let top = row.top() + (style.toolbar_height - style.search_height) * 0.5;
    Some(Rect::from_min_size(
        pos2(left, top),
        vec2(right - left, style.search_height),
    ))
}

/// The style of a toolbar button: transparent until hovered, exact bar height.
fn toolbar_button_style(style: &ProjectStyle) -> ButtonStyle {
    ButtonStyle::new(TextStyle::sized(
        style.toolbar_text.to_egui(),
        style.row_text_size,
    ))
    .fills(
        Color32::TRANSPARENT,
        style.control_hover.to_egui(),
        style.control_hover.to_egui(),
    )
    .corner_radius(CornerRadius::ZERO)
    .height(style.toolbar_height)
    .padding(vec2(style.button_padding.max(0.0), 0.0))
}

/// Unity/Tuanjie's Create trigger: a flat full-height menu button with a bold
/// plus and a smaller downward caret beside it. No border or rounded box: at
/// rest it is just the glyph pair on the toolbar band, and hover / open paint
/// the same segment fills as the Profiler toolbar.
fn create_trigger(
    ui: &mut Ui,
    style: &ProjectStyle,
    id: egui::Id,
    rect: Rect,
    open: bool,
) -> Response {
    let response = ui.interact(rect, id, Sense::click());
    let fill = if open || response.is_pointer_button_down_on() {
        style.selected_bg.to_egui()
    } else if response.hovered() {
        style.control_hover.to_egui()
    } else {
        Color32::TRANSPARENT
    };
    if fill.a() > 0 {
        ui.painter().rect_filled(rect, CornerRadius::ZERO, fill);
    }

    let color = style.row_text.to_egui();
    let group_width = CREATE_PLUS_SIZE + CREATE_GLYPH_GAP + CREATE_CARET_WIDTH;
    let left = rect.center().x - group_width * 0.5;
    let center_y = rect.center().y;

    // A plus built from two square-ended bars, not a font glyph: the text `+`
    // was thin and small next to the caret, and its optical size depended on
    // the font. `CREATE_PLUS_SIZE` is the glyph's full ink box.
    let plus_center = pos2(left + CREATE_PLUS_SIZE * 0.5, center_y);
    ui.painter().rect_filled(
        Rect::from_center_size(plus_center, vec2(CREATE_PLUS_SIZE, CREATE_PLUS_STROKE)),
        CornerRadius::same(1),
        color,
    );
    ui.painter().rect_filled(
        Rect::from_center_size(plus_center, vec2(CREATE_PLUS_STROKE, CREATE_PLUS_SIZE)),
        CornerRadius::same(1),
        color,
    );

    // The caret uses its own, slightly larger box than the shared 7×4 menu
    // caret so it stays legible beside the 18 px plus; the pair is centred as
    // one group and shares a horizontal centre line.
    let caret_center = pos2(
        left + CREATE_PLUS_SIZE + CREATE_GLYPH_GAP + CREATE_CARET_WIDTH * 0.5,
        center_y,
    );
    ui.painter().add(egui::Shape::convex_polygon(
        vec![
            pos2(
                caret_center.x - CREATE_CARET_WIDTH * 0.5,
                caret_center.y - CREATE_CARET_HEIGHT * 0.5,
            ),
            pos2(
                caret_center.x + CREATE_CARET_WIDTH * 0.5,
                caret_center.y - CREATE_CARET_HEIGHT * 0.5,
            ),
            pos2(caret_center.x, caret_center.y + CREATE_CARET_HEIGHT * 0.5),
        ],
        color,
        Stroke::NONE,
    ));

    kairos_editor_widgets::paint::labelled_widget_info(
        &response,
        egui::Role::Button,
        "Create",
        Some(open),
    );
    response.on_hover_text("Create")
}

/// Paint a toolbar rule at `x` and return where the next segment starts.
pub(crate) fn toolbar_separator(painter: &Painter, row: Rect, style: &ProjectStyle, x: f32) -> f32 {
    painter.rect_filled(
        Rect::from_min_size(
            pos2(x, row.top()),
            vec2(style.separator_width, style.toolbar_height),
        ),
        CornerRadius::ZERO,
        style.separator.to_egui(),
    );
    x + style.separator_width
}

/// The shared Create trigger and its type-table menu.
///
/// Returns the picked entry and leaves applying it (and any pending-rename
/// bookkeeping) to the caller. The menu's labels, order and submenu tree come
/// straight from `entries`.
pub(crate) fn create_button(
    ui: &mut Ui,
    style: &ProjectStyle,
    id_salt: &str,
    rect: Rect,
    entries: &'static [CreateEntry],
    directory: &RelPath,
) -> Option<CreateChoice> {
    let mut choice = None;
    let _ = menu::menu_button_at_with(
        ui,
        &MenuStyle::default(),
        id_salt,
        rect,
        |ui, id, rect, open| create_trigger(ui, style, id, rect, open),
        |ui| create_menu(ui, entries, &[], directory, &mut choice),
    );
    choice
}

/// One level of the Create submenu, driven by the type table's entries.
///
/// The table owns the labels and the tree of submenus: an entry with an empty
/// menu path is an item of this level, an entry with a longer path is one level
/// under its next segment. Adding a creatable type stays a data change.
pub(crate) fn create_menu(
    ui: &mut Ui,
    entries: &'static [CreateEntry],
    path: &[&'static str],
    directory: &RelPath,
    command: &mut Option<CreateChoice>,
) {
    for entry in entries.iter().filter(|entry| entry.menu == path) {
        if menu::menu_item(ui, entry.label).clicked() {
            *command = Some(CreateChoice {
                parent: directory.clone(),
                name: entry.default_stem,
                kind: entry.target,
            });
        }
    }

    let mut groups: Vec<&'static str> = Vec::new();
    for entry in entries {
        if entry.menu.len() <= path.len() || !entry.menu.starts_with(path) {
            continue;
        }
        let label = entry.menu[path.len()];
        if groups.contains(&label) {
            continue;
        }
        groups.push(label);
        let mut child = path.to_vec();
        child.push(label);
        menu::submenu(ui, label, |ui| {
            create_menu(ui, entries, &child, directory, command);
        });
    }
}

/// The hidden-files eye: its leading chrome rule and square toolbar toggle.
///
/// The eye is the same affordance in both browser surfaces, including the
/// active-state treatment: the open state both raises the segment fill and
/// switches the icon to the brighter active tint. Returns `true` when clicked;
/// the caller owns the state and emits its own action.
pub(crate) fn hidden_files_toggle(
    ui: &mut Ui,
    style: &ProjectStyle,
    row: Rect,
    id_salt: &str,
    show_hidden: bool,
) -> bool {
    let eye_rect = toolbar_eye_rect(row, style);
    toolbar_separator(
        ui.painter(),
        row,
        style,
        eye_rect.left() - style.separator_width,
    );
    let icon = if show_hidden {
        &style.icons.eye_open
    } else {
        &style.icons.eye_crossed
    };
    let tooltip = if show_hidden {
        "Hide hidden files"
    } else {
        "Show hidden files"
    };
    let tint = if show_hidden {
        style.toolbar_icon_active.to_egui()
    } else {
        Color32::WHITE
    };
    let button_style = toolbar_button_style(style);
    ui.put(
        eye_rect,
        Button::icon_only(icon, style.hidden_icon_size, &button_style)
            .width(eye_rect.width())
            .height(style.toolbar_height)
            .icon_tint(tint)
            .selected(show_hidden)
            .tooltip(tooltip)
            .id(ui.scope_id().with(id_salt)),
    )
    .clicked()
}

/// The permanent Asset Libraries toggle: an icon-only, full-height toolbar
/// button matching the hidden-files eye, with its own leading chrome rule.
///
/// It is drawn whether or not a search is running; the caller owns the state
/// (`ProjectView::include_libraries`) and emits its own action. The hidden eye
/// still draws the rule between this toggle and itself. Returns `true` when
/// clicked.
pub(crate) fn libraries_toggle(
    ui: &mut Ui,
    style: &ProjectStyle,
    row: Rect,
    id_salt: &str,
    include_libraries: bool,
) -> bool {
    let rect = toolbar_libraries_rect(row, style);
    toolbar_separator(
        ui.painter(),
        row,
        style,
        rect.left() - style.separator_width,
    );
    let icon = if include_libraries {
        &style.icons.asset_libraries_on
    } else {
        &style.icons.asset_libraries_off
    };
    let tint = if include_libraries {
        style.toolbar_icon_active.to_egui()
    } else {
        Color32::WHITE
    };
    let tooltip = if include_libraries {
        "Search project assets only"
    } else {
        "Include Asset Libraries in search results"
    };
    let button_style = toolbar_button_style(style);
    ui.put(
        rect,
        Button::icon_only(icon, style.hidden_icon_size, &button_style)
            .width(rect.width())
            .height(style.toolbar_height)
            .icon_tint(tint)
            .selected(include_libraries)
            .tooltip(tooltip)
            .id(ui.scope_id().with(id_salt)),
    )
    .clicked()
}
