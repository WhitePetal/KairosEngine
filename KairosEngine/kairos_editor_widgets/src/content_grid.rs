//! The Project content pane's icon grid / list view: a virtualized, zoomable
//! grid of icon + name cells that becomes a one-per-row list at minimum zoom.
//!
//! Contract and behaviour are specified in
//! `docs/plan/project-panel/content-toolbar.md` (§2.2, §3.3). The widget is
//! pure appearance: the caller keeps the item list (one `Id` per visible item,
//! in display order), the selection/view model, the rename buffer and its
//! validation; [`ContentGrid::show`] returns a [`ContentGridOutput`] and lets
//! the panel decide precedence and turn it into its own actions.
//!
//! Decisions worth knowing:
//!
//! - **Zoom is a mode switch.** `icon_size <= 0.0` draws one item per row: an
//!   18 px icon, the label, and the right-aligned suffix (the file extension),
//!   on a 20 px row — the same tokens as the tree. A positive icon size draws a
//!   grid of icon-over-label cells, wrapping columns from
//!   [`ContentGridStyle::metrics`]. Labels are single-line and truncate with an
//!   ellipsis in both modes; the grid's label is centred under its icon.
//! - **Only the visible cells are built.** [`egui::ScrollArea::show_rows`] hands
//!   back the visible row range and the caller's item closure runs only for
//!   those rows, so a 200k-item project costs the same per frame as a 20-item
//!   folder. `scroll_to` maps the target item to a content-space rect, so it
//!   works for cells outside the current viewport without a response.
//! - **Side padding and cell gutters are part of the metrics.** Every mode's
//!   content is inset by `ContentGridStyle::grid_pad` on both sides; `metrics`
//!   takes the full available width and returns the resulting column count and
//!   pitch. In grid mode each cell's painted face is inset from its pitch by
//!   `ContentGridStyle::column_gap` horizontally and `row_gap` below, so
//!   neighbouring tiles (and their hover/selection fills) never touch.
//! - **Grid cells name themselves on hover.** In grid mode a cell shows the
//!   caller-supplied `tooltip` (the full file name including its suffix, or the
//!   folder name) after egui's usual tooltip delay. List rows do not repeat the
//!   name they already show in their label and suffix column.
//! - **The grid, not a cell, is the keyboard focus unit.** Cells sense clicks
//!   and drags but never take keyboard focus themselves; the grid claims one
//!   focusable rect under the rows, requests focus on any primary click (a cell
//!   or empty space) and reports [`ContentGridOutput::focused`] so the panel owns
//!   arrow keys, Home/End, Enter, F2, Delete and Ctrl/Cmd+A. The arrow keys are
//!   locked to the grid (like the tree) so egui's focus walk cannot steal them.
//!   The widget reports [`ContentGridOutput::columns`] so the panel can move
//!   `columns` items per row without repeating the scrollbar-width math.
//! - **Double clicks report both channels.** egui reports the second press of
//!   a double click as a click too; like [`crate::tree::TreeView`], the grid
//!   sets both [`ContentGridOutput::clicked`] and
//!   [`ContentGridOutput::double_clicked`] on that frame and leaves precedence
//!   to the caller ("double click wins" in the panel).
//! - **A cell drag is a grid-level session.** A primary drag past egui's
//!   threshold reports [`ContentGridOutput::drag_started`] on its source cell
//!   and [`ContentGridOutput::dragging`] until the button is released, which
//!   reports [`ContentGridOutput::drag_stopped`] even if the source cell has
//!   scrolled out of view. While a drag is in flight — or the panel reports one
//!   from another pane through [`ContentGrid::drag_active`] — the grid reports
//!   the cell under the pointer as [`ContentGridOutput::drop_target`] and
//!   auto-scrolls near its vertical edges. The widget holds no payload, paints
//!   no ghost and never decides whether a drop is allowed: the panel applies
//!   the move rules and calls [`ContentGrid::highlight`] on the accepted cell.
//! - **Inline rename lives in the label rect.** [`ContentGrid::editing`] paints
//!   a `TextEdit` over the cell's private label rect and reports Enter / lost
//!   focus as [`ContentGridOutput::edit_committed`], Escape as
//!   [`ContentGridOutput::edit_cancelled`]. The buffer belongs to the panel and
//!   is never reverted or validated here: a rejected commit keeps the editor
//!   open simply because the panel passes it again next frame. A grid label
//!   narrower than its buffer switches to left alignment so egui's singleline
//!   editor scrolls horizontally with the caret instead of hiding the name.
//!
//! Icons are runtime image files painted through [`crate::ui_image::paint`]; a
//! host-decoded texture thumbnail ([`ContentGridItem::thumbnail`]) is painted in
//! the icon box instead when present, with `icon` as the fallback. The widget
//! knows no project, asset or editor types.

use std::hash::{DefaultHasher, Hash, Hasher};

use egui::{
    Align2, Color32, CornerRadius, EventFilter, FocusDirection, FontId, Key, Layout, Margin,
    PointerButton, Pos2, Rect, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, TextureId, Ui,
    UiBuilder, pos2,
    text::{LayoutJob, TextFormat, TextWrapping},
    vec2,
};

use crate::ui_image;

/// Memory key (salted with the grid id) for the item whose inline editor ran
/// last frame; see [`ContentGrid::show`].
const EDITING_ITEM_MEMORY: &str = "editing-item";
/// Memory key for the editor whose commit was already reported last frame.
///
/// egui's lost-focus signal spans two frames ("the widget had focus at the start
/// of this frame *or* the previous one"), so an editor the panel keeps open
/// would otherwise commit twice for one blur.
const EDITING_COMMIT_MEMORY: &str = "editing-commit";
/// Memory key for a cell drag in flight.
///
/// The dragged cell can scroll out of the visible range while the button is
/// held (the pointer sits on an edge cell and the grid auto-scrolls): its
/// response no longer exists, so the release would never be reported. The
/// session flag keeps the drag alive until the button is released, whatever
/// happened to the cell.
const DRAG_SESSION_MEMORY: &str = "drag-session";
/// Distance from the viewport edge at which a drag starts scrolling it, in
/// points.
const AUTO_SCROLL_EDGE: f32 = 30.0;
/// Fastest auto-scroll, in points per second, reached at the edge itself.
///
/// It is deliberately slow, like the tree's: the point is to let the user stop
/// on the cell they want, not to slam the viewport to the end. The speed is
/// scaled by the square of how deep the pointer is in the edge band, so the
/// first pixels creep and only holding at the very edge moves at this rate
/// (about 4 px/frame at 60 Hz).
const AUTO_SCROLL_SPEED: f32 = 260.0;

/// Arrow keys and Escape belong to the grid while it is focused.
///
/// egui's focus system moves focus to a neighbouring focusable widget on an
/// arrow key the focused widget does not "consume"; the panel implements its own
/// selection movement with those keys (only while
/// [`ContentGridOutput::focused`]), so the grid locks the arrows to itself.
/// Escape is locked too: the panel uses the first Escape to drop a running
/// search and the next to clear the selection, so egui must not blur the grid
/// out from under that sequence. Tab keeps its default meaning: leave the grid.
const GRID_KEY_FILTER: EventFilter = EventFilter {
    tab: false,
    horizontal_arrows: true,
    vertical_arrows: true,
    escape: true,
};

/// Is an unmodified arrow key pressed this frame?
///
/// Only those keys trigger egui's directional focus walk; Shift+arrows belong
/// to the panel's range selection and never move focus.
fn arrow_key_pressed(ui: &Ui) -> bool {
    ui.input(|input| {
        !input.modifiers.any()
            && (input.key_pressed(Key::ArrowUp)
                || input.key_pressed(Key::ArrowDown)
                || input.key_pressed(Key::ArrowLeft)
                || input.key_pressed(Key::ArrowRight))
    })
}

/// Visual tokens for one content grid: cell metrics, text sizes and colours.
///
/// A component builds one from its serializable panel style and passes it to the
/// widget; the widget never reads egui's `Visuals`, so a panel skin and the grid
/// can never disagree. Plain [`egui::Color32`] and `f32` keep the widget crate
/// free of domain and colour-space types.
///
/// `icon_size <= 0.0` (or a non-finite value) selects the one-per-row list;
/// anything else is the icon grid. The defaults are the measured
/// Unity/Tuanjie Project palette: a grid cell is
/// `icon_size + cell_extra_width` wide and `icon_size + icon_label_gap +
/// grid_label_height + row_gap` tall; the one-per-row list uses the tree's
/// 20 px row, 18 px icon and 12/11 px label/suffix text. The painted grid cell
/// is a tile inside that pitch: `column_gap` narrower and `row_gap` shorter,
/// leaving an even gutter between neighbours.
#[derive(Clone, Debug, PartialEq)]
pub struct ContentGridStyle {
    // --- grid geometry ---
    /// Side padding from the content pane's edges before the first column and
    /// after the last one; also the left/right inset of a list row.
    pub grid_pad: f32,
    /// Horizontal slack added to the icon size to get a cell's column pitch
    /// (30 px at the default icon size: 15 px on each side of the icon's
    /// square). The painted cell face is `column_gap` narrower than the pitch.
    pub cell_extra_width: f32,
    /// Horizontal gutter between neighbouring grid cells. Half of it is inset
    /// on each side of a cell face, so icons and labels keep the pitch's
    /// centres while selection and hover fills become separate tiles.
    pub column_gap: f32,
    /// Gap between a grid cell's icon and its label.
    pub icon_label_gap: f32,
    /// Height reserved for a grid cell's single-line label.
    pub grid_label_height: f32,
    /// Horizontal inset of a grid label from its cell's edges; the label
    /// truncates before it touches the neighbouring cell.
    pub grid_label_pad: f32,
    /// Vertical gap below a grid row, i.e. the bottom padding of each cell.
    pub row_gap: f32,
    /// Extra height a grid cell reserves below its label for an optional
    /// [`ContentGridItem::badge`] pill. Zero (the default) keeps the original
    /// cell geometry; the Project panel raises it only while cross-library
    /// search results show Library-name badges.
    pub badge_height: f32,
    /// Fill and text of that badge pill.
    pub badge_bg: Color32,
    pub badge_text: Color32,

    // --- list geometry ---
    /// Height of one list row (the row pitch).
    pub list_row_height: f32,
    /// Square icon box in the list mode.
    pub list_icon: f32,
    /// Left/right inset of a list row's contents from the row's edges.
    pub list_pad: f32,
    /// Gap between the list icon and label, and between the label and suffix.
    pub list_gap: f32,

    // --- text ---
    /// Label text size (both modes).
    pub text_size: f32,
    /// Right-aligned suffix text size (list mode only).
    pub suffix_size: f32,
    /// Label text colour.
    pub text: Color32,
    /// Right-aligned suffix colour (file extensions).
    pub suffix: Color32,

    // --- fills ---
    /// Selected cell/row fill.
    pub selected_bg: Color32,
    /// Corner radius of the selected and hovered cell fills.
    pub selected_radius: u8,
    /// Cell/row under the pointer (when not selected).
    pub hover_bg: Color32,
    /// Fill of the cell under the pointer while a drag is in progress.
    ///
    /// The panel chooses the drop-target cell (the widget only reports where the
    /// pointer is); this is the wash that says "a drop here would be accepted".
    pub drop_fill: Color32,
    /// Outline of the drop-target cell, usually 1 px.
    ///
    /// A [`Stroke`] rather than a colour so a skin can drop the outline
    /// entirely by setting its width to zero.
    pub drop_stroke: Stroke,
    /// Background behind the whole grid. Transparent lets an outer frame show
    /// through; the widget only paints it when it has alpha.
    pub bg: Color32,
}

impl ContentGridStyle {
    /// The measured dark skin (Unity/Tuanjie 2022.3, the Project panel palette).
    ///
    /// The shared colours and list metrics reuse [`crate::tree::TreeStyle::dark`]
    /// so the tree and the content list cannot drift; the grid metrics are the
    /// contract's `cell_width = icon_size + 30`, `cell_height = icon_size + 4 +
    /// 16 + 8`.
    pub fn dark() -> Self {
        Self {
            grid_pad: 8.0,
            cell_extra_width: 30.0,
            column_gap: 8.0,
            icon_label_gap: 4.0,
            grid_label_height: 16.0,
            grid_label_pad: 4.0,
            row_gap: 8.0,
            badge_height: 0.0,
            badge_bg: Color32::from_rgb(0x3C, 0x4B, 0x64),
            badge_text: Color32::from_rgb(0xF0, 0xF0, 0xF0),
            list_row_height: 20.0,
            list_icon: 18.0,
            list_pad: 4.0,
            list_gap: 4.0,
            text_size: 12.0,
            suffix_size: 11.0,
            text: Color32::from_rgb(0xC8, 0xC8, 0xC8),
            suffix: Color32::from_rgb(0x78, 0x78, 0x78),
            selected_bg: Color32::from_rgb(0x3C, 0x4B, 0x64),
            selected_radius: 4,
            hover_bg: Color32::from_rgb(0x3A, 0x3A, 0x3A),
            drop_fill: Color32::from_rgba_unmultiplied(0x2C, 0x5D, 0x87, 0x80),
            drop_stroke: Stroke::new(1.0, Color32::from_rgb(0x5A, 0x9B, 0xE0)),
            bg: Color32::from_rgb(0x31, 0x31, 0x31),
        }
    }

    /// The light-skin counterpart of [`ContentGridStyle::dark`]: the same
    /// metrics, the Console panel's light palette (the tree's light tokens).
    pub fn light() -> Self {
        Self {
            text: Color32::from_rgb(0x1E, 0x1E, 0x1E),
            suffix: Color32::from_rgb(0x6B, 0x6B, 0x6B),
            selected_bg: Color32::from_rgb(0x3B, 0x6E, 0xA5),
            badge_bg: Color32::from_rgb(0x3B, 0x6E, 0xA5),
            badge_text: Color32::WHITE,
            hover_bg: Color32::from_rgb(0xE4, 0xE4, 0xE4),
            drop_fill: Color32::from_rgba_unmultiplied(0x2C, 0x5D, 0x87, 0x59),
            drop_stroke: Stroke::new(1.0, Color32::from_rgb(0x2C, 0x5D, 0x87)),
            bg: Color32::from_rgb(0xEC, 0xEC, 0xEC),
            ..Self::dark()
        }
    }

    /// The layout for `available_width` points of grid area and an `icon_size`
    /// zoom: one-per-row list at `icon_size <= 0.0`, otherwise the wrapping
    /// icon grid.
    ///
    /// `available_width` is the full width the grid owns (including
    /// [`Self::grid_pad`] on both sides). The returned `cell_width` is the
    /// column pitch (`icon_size + cell_extra_width` in grid mode) and
    /// `cell_height` is the row pitch. In grid mode the painted cell face is
    /// `column_gap` narrower and `row_gap` shorter than that pitch; list rows
    /// fill their pitch (the list is already a dense tree-style view).
    pub fn metrics(&self, available_width: f32, icon_size: f32) -> ContentGridMetrics {
        let pad = self.grid_pad.max(0.0);
        let usable_width = (available_width - 2.0 * pad).max(0.0);

        if !icon_size.is_finite() || icon_size <= 0.0 {
            return ContentGridMetrics {
                list: true,
                columns: 1,
                cell_width: usable_width,
                cell_height: self.list_row_height.max(0.0),
            };
        }

        let cell_width = icon_size + self.cell_extra_width;
        let columns = if cell_width > 0.0 {
            ((usable_width / cell_width).floor() as usize).max(1)
        } else {
            1
        };
        let cell_height = (icon_size
            + self.icon_label_gap
            + self.grid_label_height
            + self.badge_height.max(0.0)
            + self.row_gap)
            .max(0.0);
        ContentGridMetrics {
            list: false,
            columns,
            cell_width,
            cell_height,
        }
    }
}

/// The layout one [`ContentGrid::show`] pass uses, from
/// [`ContentGridStyle::metrics`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContentGridMetrics {
    /// `true` for the one-per-row list (`icon_size <= 0.0`).
    pub list: bool,
    /// Number of cells per row; always `1` in list mode.
    pub columns: usize,
    /// Column pitch: `icon_size + cell_extra_width` in grid mode, the usable
    /// row width in list mode.
    pub cell_width: f32,
    /// Row pitch: the cell height in grid mode, the row height in list mode.
    pub cell_height: f32,
}

/// One cell's appearance, built on demand by the caller's item closure.
///
/// Borrowed strings keep the per-frame cost to the visible cells only: nothing
/// is materialised for the other 199,980 items.
#[derive(Clone, Debug)]
pub struct ContentGridItem<'a> {
    /// Cell text (a file's stem or a folder's full name).
    pub label: &'a str,
    /// What hovering the cell shows in grid mode: the full name with the suffix
    /// for a file, or the folder name. [`None`] suppresses the tooltip; list
    /// rows ignore it because their label and suffix already show the full
    /// name. The widget only displays this caller-supplied text — it does not
    /// reconstruct the name from `label` and `suffix`.
    pub tooltip: Option<&'a str>,
    /// Extra detail appended to the grid tooltip and, by itself, shown as a
    /// tooltip in list mode. The content panel uses it for Tag paths: list
    /// rows normally show the full name inline and otherwise have no tooltip.
    pub detail: Option<String>,
    /// Right-aligned trailing text, typically a file extension (list mode only;
    /// grid mode ignores it).
    pub suffix: Option<&'a str>,
    /// Icon file path relative to the editor root, e.g.
    /// `Preferences/Textures/project/folder.png`.
    pub icon: Option<&'a str>,
    /// A host-owned texture to draw in the icon box instead of [`Self::icon`].
    ///
    /// The panel asks the host's thumbnail cache and passes the resulting
    /// texture id; `icon` stays the fallback for the frames before the decode
    /// lands. A `TextureId` and not a file path: decoding and caching belong to
    /// the host, and the widget only paints what it is handed.
    pub thumbnail: Option<TextureId>,
    /// Selected item: gets the rounded `ContentGridStyle::selected_bg` fill.
    pub selected: bool,
    /// Optional short trailing badge, e.g. the Asset Library a search result
    /// came from. Grid cells paint it below the label in the reserved
    /// `badge_height`; list rows paint it before the suffix. `None` draws
    /// nothing.
    pub badge: Option<&'a str>,
}

/// What the pointer and keyboard focus did during one [`ContentGrid::show`].
///
/// At most one item is clicked per frame. Note that egui reports the second
/// press of a double click as *both* a click and a double click; this widget
/// reports both truthfully ([`ContentGridOutput::clicked`] **and**
/// [`ContentGridOutput::double_clicked`] are `Some` on that frame) and leaves
/// precedence to the caller — the panel's rule is "double click wins", and the
/// single click written on the same frame targets the same item.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContentGridOutput<Id> {
    /// Primary click on an item: select it (the panel's content selection).
    pub clicked: Option<Id>,
    /// Double click on an item: open it (folder -> navigate, file -> open).
    pub double_clicked: Option<Id>,
    /// Item under the pointer.
    pub hovered: Option<Id>,
    /// `true` while the grid owns keyboard focus; the panel only reads arrow
    /// keys, Home/End, Enter, F2, Delete and Ctrl/Cmd+A in that state.
    pub focused: bool,
    /// Primary click on the grid's empty space (below the rows, the trailing
    /// gap after the last row, or the side padding): clear the selection.
    pub background_clicked: bool,
    /// Secondary click on the same empty space as [`Self::background_clicked`].
    ///
    /// The panel opens the current folder's context menu at [`Self::secondary_pos`].
    /// A right-click on a cell is reported through [`Self::secondary_clicked`]
    /// instead, never both.
    pub background_secondary_clicked: bool,

    /// Item right-clicked this frame (the primary click is [`Self::clicked`]).
    ///
    /// The panel owns the context menu: the widget only reports which item was
    /// right-clicked and where, and never opens or positions a popup itself.
    pub secondary_clicked: Option<Id>,
    /// Pointer position of [`Self::secondary_clicked`] or
    /// [`Self::background_secondary_clicked`], in screen points.
    ///
    /// The panel anchors its context menu here; `None` when neither channel
    /// reported a right click this frame.
    pub secondary_pos: Option<Pos2>,

    /// Cell a drag started on this frame: the drag source, and the panel's
    /// hook for capturing the drag payload.
    ///
    /// Primary button only, and only once the pointer has moved past egui's
    /// drag threshold — a click that wobbles a pixel is still a click.
    pub drag_started: Option<Id>,
    /// A cell drag is in progress: set on the start frame, cleared on the frame
    /// the button is released.
    ///
    /// The flag is a grid-level session, not one cell's response: the source
    /// cell may scroll out of the visible range while the pointer holds at an
    /// edge, and the drag must survive that. The panel uses this to show its
    /// drag ghost and to treat [`Self::drop_target`] as meaningful. Only
    /// describes a drag that started in this grid: a drag reported through
    /// [`ContentGrid::drag_active`] never sets it.
    pub dragging: bool,
    /// Cell under the pointer while [`Self::dragging`], on the release frame,
    /// or while the panel reports a drag with [`ContentGrid::drag_active`].
    ///
    /// Includes the dragged cell itself; `None` when the pointer is on empty
    /// space or outside the grid. The widget never decides whether the cell
    /// accepts the drop — the panel applies the move rules and, when it
    /// accepts, calls [`ContentGrid::highlight`] on this cell.
    pub drop_target: Option<Id>,
    /// The button was released this frame after a drag: the panel finishes or
    /// cancels the move.
    ///
    /// `true` whether or not the pointer is over a cell (the release must end
    /// a drag whose source cell has scrolled away); on that frame
    /// [`Self::dragging`] is already `false`. Only a drag that started in this
    /// grid sets it, never one reported through [`ContentGrid::drag_active`].
    pub drag_stopped: bool,

    /// The inline editor ([`ContentGrid::editing`]) committed this frame: Enter,
    /// or the editor lost keyboard focus.
    ///
    /// The panel validates the buffer and issues its rename action; the editor
    /// only closes when the panel stops passing [`ContentGrid::editing`], so a
    /// rejected name keeps the editor open.
    pub edit_committed: bool,
    /// The inline editor was cancelled this frame: Escape.
    ///
    /// The buffer is left exactly as typed — the widget never reverts it — so
    /// restoring the original name is the panel's job.
    pub edit_cancelled: bool,

    /// The column count used this pass (`1` in list mode), so the panel's
    /// arrow-key handling can move one row at a time without repeating the
    /// grid's width and scrollbar math.
    pub columns: usize,
}

impl<Id> Default for ContentGridOutput<Id> {
    fn default() -> Self {
        Self {
            clicked: None,
            double_clicked: None,
            hovered: None,
            focused: false,
            background_clicked: false,
            background_secondary_clicked: false,
            secondary_clicked: None,
            secondary_pos: None,
            drag_started: None,
            dragging: false,
            drop_target: None,
            drag_stopped: false,
            edit_committed: false,
            edit_cancelled: false,
            columns: 1,
        }
    }
}

/// An item list plus the style and callbacks needed to paint it, virtualized.
///
/// Construct one per frame; see [`ContentGrid::new`], [`ContentGrid::scroll_to`],
/// [`ContentGrid::highlight`], [`ContentGrid::drag_active`],
/// [`ContentGrid::reset_scroll`], [`ContentGrid::editing`] and
/// [`ContentGrid::show`]. The builder is cheap: one small box for the item
/// closure and a few borrows.
pub struct ContentGrid<'a, Id> {
    /// Root id folded from the caller's salt; [`ContentGrid::show`] salts the ui
    /// id with it so cell ids stay stable across frames.
    grid_salt: egui::Id,
    items: &'a [Id],
    icon_size: f32,
    style: &'a ContentGridStyle,
    item: Box<dyn Fn(Id) -> ContentGridItem<'a> + 'a>,
    scroll_to: Option<Id>,
    highlight: Option<Id>,
    drag_active: bool,
    reset_scroll: bool,
    editing: Option<(Id, &'a mut String)>,
}

impl<'a, Id: Copy + Eq + Hash> ContentGrid<'a, Id> {
    /// A grid over `items` (exactly the items to display, in display order),
    /// styled by `style` and described on demand by `item`.
    ///
    /// `item` is called **only for visible cells**, once per cell per frame; it
    /// must be cheap (derive the item from the caller's model, no I/O).
    ///
    /// `icon_size <= 0.0` selects the one-per-row list; a positive size is the
    /// square icon edge of the grid. `id_salt` identifies the grid within the
    /// frame. It only has to be stable across frames; cell ids are derived from
    /// it and from each `Id`, so the same logical grid keeps its ids when items
    /// move or scroll.
    pub fn new(
        id_salt: impl Hash,
        items: &'a [Id],
        icon_size: f32,
        style: &'a ContentGridStyle,
        item: impl Fn(Id) -> ContentGridItem<'a> + 'a,
    ) -> Self {
        Self {
            grid_salt: salt_id(id_salt),
            items,
            icon_size,
            style,
            item: Box::new(item),
            scroll_to: None,
            highlight: None,
            drag_active: false,
            reset_scroll: false,
            editing: None,
        }
    }

    /// Scroll `id` into view (centred) on this frame, if it is one of `items`.
    ///
    /// Used after keyboard selection movement and after a reveal. Works for
    /// items outside the current visible range: the item index is mapped to a
    /// content-space rect from the range the scroll area reports, so the scroll
    /// target does not require a response for an unrendered cell.
    pub fn scroll_to(mut self, id: Id) -> Self {
        self.scroll_to = Some(id);
        self
    }

    /// Paint `id` as the drop-target cell: a rounded `drop_fill` wash plus the
    /// `drop_stroke` outline.
    ///
    /// The panel decides which cell accepts the drag — the widget only reports
    /// [`ContentGridOutput::drop_target`] and holds none of the move rules — so
    /// this is how it asks for the highlight.
    pub fn highlight(mut self, id: Id) -> Self {
        self.highlight = Some(id);
        self
    }

    /// Tell the grid that a drag is in flight somewhere in the panel, including
    /// one that started in another pane (such as the Project Tree).
    ///
    /// While `active`, the grid reports the cell under the pointer as
    /// [`ContentGridOutput::drop_target`] and auto-scrolls near its vertical
    /// edges even though it has no drag session of its own:
    /// [`ContentGridOutput::drag_started`], [`ContentGridOutput::dragging`] and
    /// [`ContentGridOutput::drag_stopped`] keep describing only a drag that
    /// started in this grid. The panel passes `true` while its drag payload is
    /// live and `false` otherwise.
    pub fn drag_active(mut self, active: bool) -> Self {
        self.drag_active = active;
        self
    }

    /// Reset the scroll offset to the top for this pass.
    ///
    /// Opt-in: used when the panel switches directory or search, so the new
    /// content starts at the top instead of inheriting the previous list's
    /// offset. Normal scrolling is unaffected on frames that do not call it.
    /// If both this and [`Self::scroll_to`] are set, the explicit scroll target
    /// wins (it is applied after the reset).
    pub fn reset_scroll(mut self) -> Self {
        self.reset_scroll = true;
        self
    }

    /// Draw the inline rename editor in `id`'s label area, editing `buffer`.
    ///
    /// The panel owns the buffer, its validation and any error text; the widget
    /// only owns the cell geometry — the label rect comes from the private cell
    /// layout, which is why the panel cannot draw this editor itself — and the
    /// three endings: Enter or lost focus report
    /// [`ContentGridOutput::edit_committed`], Escape reports
    /// [`ContentGridOutput::edit_cancelled`].
    ///
    /// The editor stays open for as long as the panel passes this builder: a
    /// commit that fails validation keeps the text and re-focuses the editor on
    /// the next frame. Closing the editor (and restoring the original name after
    /// a cancel) is the panel's call, made by simply not calling this next frame.
    pub fn editing(mut self, id: Id, buffer: &'a mut String) -> Self {
        self.editing = Some((id, buffer));
        self
    }

    /// Paint the grid and report this frame's interaction.
    pub fn show(self, ui: &mut Ui) -> ContentGridOutput<Id> {
        let Self {
            grid_salt,
            items,
            icon_size,
            style,
            item,
            scroll_to,
            highlight,
            drag_active,
            reset_scroll,
            mut editing,
        } = self;
        let grid_id = ui.make_persistent_id(grid_salt);
        let grid_rect = ui.available_rect_before_wrap();
        let metrics = style.metrics(grid_rect.width(), icon_size);
        let mut output = ContentGridOutput {
            columns: metrics.columns,
            ..ContentGridOutput::default()
        };
        let scroll_to_index =
            scroll_to.and_then(|target| items.iter().position(|id| *id == target));
        let editing_item_id = editing.as_ref().map(|(id, _)| *id);

        // Which item's editor ran last frame. It tells "the editor just opened"
        // (request focus and select all) apart from "the panel kept it open
        // after a rejected commit" (re-focus, keep the cursor); it is cleared as
        // soon as no editor is drawn, so a reopened editor starts fresh.
        let editing_memory_id = grid_id.with(EDITING_ITEM_MEMORY);
        let previously_editing = ui
            .memory(|memory| memory.data.get_temp::<Option<u64>>(editing_memory_id))
            .flatten();
        let mut drawn_editor = None;

        // The lost-focus signal spans two frames; remember that this editor's
        // commit was already reported so one blur is one action.
        let commit_memory_id = grid_id.with(EDITING_COMMIT_MEMORY);
        let previously_committed = ui
            .memory(|memory| memory.data.get_temp::<Option<u64>>(commit_memory_id))
            .flatten();
        let mut drawn_editor_commit = None;

        // Drag state of the whole grid, filled in as the cells are hit-tested and
        // reported after the loop: the cell under the pointer may come before or
        // after the cell being dragged.
        let mut drag_started = None;
        let mut pointer_cell = None;
        // A drag is a grid-level session, not a cell response: the source cell can
        // scroll out of the visible range while the pointer holds at an edge, and
        // the release must still end the move. See DRAG_SESSION_MEMORY.
        let drag_memory_id = grid_id.with(DRAG_SESSION_MEMORY);
        let mut drag_session = ui
            .memory(|memory| memory.data.get_temp::<bool>(drag_memory_id))
            .unwrap_or(false);

        // A context-menu press must not cost the grid its keyboard focus: egui
        // surrenders focus on any press that is not on the hovered widget, and
        // the cell sits above this grid-wide rect. Snapshot it before that runs.
        let had_keyboard_focus = ui.memory(|memory| memory.has_focus(grid_id));

        // The grid is the keyboard focus unit (the panel only reads arrow keys
        // while focused). This interactive, focusable rect under the cells keeps
        // the focus alive across egui's per-frame "the focused widget is gone"
        // cleanup and the key filter keeps egui's directional focus walk from
        // taking the arrow keys away from the panel.
        let grid_response = ui.interact(grid_rect, grid_id, Sense::click());
        ui.memory_mut(|memory| memory.set_focus_lock_filter(grid_id, GRID_KEY_FILTER));

        // The cells are virtualized: scrolling deliberately gives a screen rect
        // to a different item (and widget id). This is egui's official opt-out
        // for such a region, so the debug "Widget rect ... changed id between
        // passes" check stays quiet. The exclusion covers the partly-visible
        // rows show_rows still builds just outside the viewport.
        ui.ctx()
            .allow_widget_id_changes_in(grid_rect.expand(metrics.cell_height));

        if style.bg.a() > 0 {
            ui.painter()
                .rect_filled(grid_rect, CornerRadius::ZERO, style.bg);
        }

        let columns = metrics.columns.max(1);
        let rows = items.len().div_ceil(columns);
        let icon_size = if metrics.list { 0.0 } else { icon_size };
        let pad = style.grid_pad.max(0.0);
        let usable_width = (grid_rect.width() - 2.0 * pad).max(0.0);
        // A single column cannot be wider than the pane: a cell face is its
        // pitch minus the column gutter, but clamps to the usable width when
        // the pane is narrower than one cell.
        let column_gap = style.column_gap.max(0.0);
        let drawn_cell_width = if metrics.list {
            metrics.cell_width
        } else {
            (metrics.cell_width - column_gap)
                .min((usable_width - column_gap).max(0.0))
                .max(0.0)
        };
        // The row gutter is carved out of the bottom of each cell face, so the
        // icon and label keep their y positions from the old pitch and only the
        // empty strip below the label becomes a real gap between tiles.
        let drawn_cell_height = if metrics.list {
            metrics.cell_height
        } else {
            (metrics.cell_height - style.row_gap.max(0.0)).max(0.0)
        };

        ui.scope(|ui| {
            // show_rows measures the row pitch with the item spacing of the ui it
            // is called on. Zeroing it here (and in the content ui) makes the
            // pitch exactly metrics.cell_height, so painted rows line up with
            // the virtualized index range instead of drifting by spacing * rows.
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut scroll_area = ScrollArea::vertical()
                .id_salt(grid_id)
                .auto_shrink([false, false]);
            if reset_scroll {
                scroll_area = scroll_area.scroll_offset(vec2(0.0, 0.0));
            }
            scroll_area.show_rows(ui, metrics.cell_height, rows, |ui, range| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let width = ui.available_width();
                for row in range.clone() {
                    let (_, row_rect) = ui.allocate_space(vec2(width, metrics.cell_height));
                    let first = row * columns;
                    for col in 0..columns {
                        let index = first + col;
                        if index >= items.len() {
                            break;
                        }
                        let id = items[index];
                        // The only place the caller's item data is built: visible
                        // cells only, never for the other ~200k items.
                        let data = item(id);
                        let cell_rect = cell_rect(
                            row_rect,
                            col,
                            style,
                            &metrics,
                            drawn_cell_width,
                            drawn_cell_height,
                        );
                        let egui_item_id = item_id(grid_id, id);
                        let editing_this_item = editing_item_id == Some(id);

                        // A cell is one click target and one drag source; the
                        // editor inside it is a second response registered after
                        // the cell so a click inside the editor edits text instead
                        // of selecting.
                        //
                        // `CLICK | DRAG` rather than egui's `Sense::click_and_drag()`:
                        // that constructor also sets `FOCUSABLE`, which would make
                        // every cell a Tab stop. Cells are mouse targets only (the
                        // grid is the keyboard focus unit) — a focused cell would
                        // also turn Enter into a fake click.
                        let response =
                            ui.interact(cell_rect, egui_item_id, Sense::CLICK | Sense::DRAG);
                        // Only grid mode needs the tooltip: list rows show the
                        // name and its suffix inline. The inline editor owns
                        // the label while renaming, so it suppresses the
                        // tooltip too.
                        let tooltip = if !editing_this_item
                            && (data.detail.is_some() || (!metrics.list && data.tooltip.is_some()))
                        {
                            let name = (!metrics.list).then_some(data.tooltip).flatten();
                            let text = match (name, data.detail.as_deref()) {
                                (Some(name), Some(detail)) => format!("{name}\n\n{detail}"),
                                (Some(name), None) => name.to_owned(),
                                (None, Some(detail)) => detail.to_owned(),
                                (None, None) => String::new(),
                            };
                            Some(text)
                        } else {
                            None
                        };
                        let response = if let Some(tooltip) = tooltip {
                            response.on_hover_text(tooltip)
                        } else {
                            response
                        };
                        let hovered = response.hovered();
                        let layout = cell_layout(cell_rect, style, icon_size, metrics.list);
                        paint_cell(
                            ui,
                            cell_rect,
                            style,
                            &data,
                            &layout,
                            hovered,
                            highlight == Some(id),
                            editing_this_item,
                        );

                        if editing_this_item && let Some((_, buffer)) = editing.as_mut() {
                            let editor_id = egui_item_id.with("editor");
                            let outcome = draw_editor(
                                ui,
                                style,
                                layout.label,
                                editor_id,
                                buffer,
                                previously_editing != Some(editor_id.value()),
                                previously_committed == Some(editor_id.value()),
                                !metrics.list,
                            );
                            if outcome.committed {
                                output.edit_committed = true;
                                drawn_editor_commit = Some(editor_id.value());
                            }
                            output.edit_cancelled |= outcome.cancelled;
                            drawn_editor = Some(editor_id.value());
                        }

                        if response.secondary_clicked() {
                            output.secondary_clicked = Some(id);
                            output.secondary_pos = ui.input(|input| input.pointer.interact_pos());
                            if had_keyboard_focus {
                                ui.memory_mut(|memory| memory.request_focus(grid_id));
                            }
                        }
                        if response.clicked() {
                            output.clicked = Some(id);
                            ui.memory_mut(|memory| memory.request_focus(grid_id));
                        }
                        // A double click also reports clicked (egui semantics);
                        // both are forwarded, the caller decides precedence.
                        if response.double_clicked() {
                            output.double_clicked = Some(id);
                        }
                        if hovered {
                            output.hovered = Some(id);
                        }

                        // Primary only: a right-button press also arms egui's
                        // drag machinery, but the panel's move is a left drag.
                        if response.drag_started_by(PointerButton::Primary) {
                            drag_started = Some(id);
                            drag_session = true;
                        }
                        // contains_pointer (not hovered): during a drag nothing is
                        // "hovered", but a drop target still has to be found.
                        if response.contains_pointer() {
                            pointer_cell = Some(id);
                        }
                    }
                }

                // While a drag holds at an edge the grid scrolls itself; egui's
                // scroll area ignores the wheel during a widget drag, so the
                // grid also translates it here. `drag_active` lets an external
                // drag (from the tree) scroll this pane too — drag_scroll keeps
                // that inside the pane's own columns.
                if drag_session || drag_active {
                    drag_scroll(ui, grid_rect);
                }

                if let Some(index) = scroll_to_index {
                    // The target row's content-space rect, relative to the
                    // viewport the scroll area handed us. Works for items far
                    // outside the current viewport (no response exists for
                    // them); a partially clipped target is centred too.
                    let target_row = index / columns;
                    let target_top = ui.max_rect().top()
                        + (target_row as isize - range.start as isize) as f32 * metrics.cell_height;
                    let target_rect = Rect::from_min_size(
                        pos2(ui.max_rect().left(), target_top),
                        vec2(ui.max_rect().width(), metrics.cell_height),
                    );
                    let viewport = ui.clip_rect();
                    let fully_visible = target_rect.top() >= viewport.top()
                        && target_rect.bottom() <= viewport.bottom();
                    if !fully_visible {
                        ui.scroll_to_rect(target_rect, Some(egui::Align::Center));
                    }
                }
            });
        });

        // The session ends on the primary release, whether or not the cell that
        // started it is still drawn: that is what lets a drag finish after the
        // grid scrolled its source away.
        // Not `button_released`: a lost release event (the pointer left the
        // window) would otherwise keep the session and the panel's ghost alive
        // forever. The button state is the truth the next frame sees.
        let released = !ui.input(|input| input.pointer.primary_down());
        let dragging = drag_session && !released;
        let drag_stopped = drag_session && released;
        drag_session = dragging;
        ui.memory_mut(|memory| memory.data.insert_temp(drag_memory_id, drag_session));

        // The drop target is only meaningful while the move is in flight (or on
        // its release frame): a plain hover is not a drag, and `drag_active`
        // reports a drag that started in another pane. The release frame still
        // says where it ended (the widget reports empty space as None).
        output.drag_started = drag_started;
        output.dragging = dragging;
        output.drag_stopped = drag_stopped;
        if dragging || drag_stopped || drag_active {
            output.drop_target = pointer_cell;
        }

        ui.memory_mut(|memory| {
            memory.data.insert_temp(editing_memory_id, drawn_editor);
            memory
                .data
                .insert_temp(commit_memory_id, drawn_editor_commit);
        });

        if grid_response.clicked() {
            // Clicking the grid's empty space focuses it, like clicking a cell.
            output.background_clicked = true;
            ui.memory_mut(|memory| memory.request_focus(grid_id));
        }
        if grid_response.secondary_clicked() && output.secondary_clicked.is_none() {
            // The cell responses won the hit test above; reaching the grid's own
            // response means the pointer was on its blank area.
            output.background_secondary_clicked = true;
            output.secondary_pos = ui.input(|input| input.pointer.interact_pos());
        }
        // egui's focus-lock filter is installed one frame late, so on the very
        // first frame after the grid gained focus egui may have already acted on
        // a key itself (arrow: walk focus away; Escape: blur the grid). The panel
        // owns arrows and Escape while the grid is focused — Escape clears a
        // running search first and the selection second — so undo both here.
        let had_focus_last_frame = ui.memory(|memory| memory.had_focus_last_frame(grid_id));
        let focused_now = ui.memory(|memory| memory.has_focus(grid_id));
        if had_focus_last_frame && !focused_now && ui.input(|input| input.key_pressed(Key::Escape))
        {
            ui.memory_mut(|memory| memory.request_focus(grid_id));
        }
        output.focused = ui.memory(|memory| memory.has_focus(grid_id));
        if output.focused && arrow_key_pressed(ui) {
            ui.memory_mut(|memory| memory.move_focus(FocusDirection::None));
        }
        output
    }
}

/// Scroll the enclosing grid while a cell drag holds near the top or bottom
/// edge, and translate the wheel while a drag is in flight.
///
/// Two workarounds in one function, both because egui's `ScrollArea` only acts
/// on the wheel when `Context::dragged_id` is `None`: a grid drag would
/// otherwise freeze the viewport exactly when the user needs to reach a cell
/// outside it. The delta is handed to the parent scroll area through
/// `Ui::scroll_with_delta_animation` (positive y moves the content down, the
/// same convention as the wheel), and the wheel input is consumed so no other
/// scroll area sees it too.
///
/// Unlike the tree, a drag can be in flight in the *other* pane too
/// ([`ContentGrid::drag_active`]): both panes see the same pointer, so the grid
/// only scrolls while the pointer is horizontally inside its own `grid_rect`.
/// That keeps a drag held at the tree's edge from scrolling the content pane as
/// well.
fn drag_scroll(ui: &Ui, grid_rect: Rect) {
    let viewport = ui.clip_rect();
    let Some(pointer) = ui.input(|input| input.pointer.interact_pos()) else {
        return;
    };
    // Horizontal guard: an external drag is seen by both panes, so only the
    // pane whose columns the pointer is actually over may scroll. The grid's
    // own rect, not `ui.clip_rect()`: a vertical scroll area only clamps the
    // clip rect's y axis to the viewport and inherits x from the enclosing pane,
    // which spans both the tree and the content.
    if pointer.x < grid_rect.left() || pointer.x > grid_rect.right() {
        return;
    }

    let mut delta = ui.input(|input| input.smooth_scroll_delta.y);
    if delta != 0.0 {
        ui.input_mut(|input| input.smooth_scroll_delta = egui::Vec2::ZERO);
    }

    // Points per second, scaled by the frame time so the speed is the same at
    // 60 Hz and 144 Hz, and by the squared depth into the band so the first
    // pixels creep and the edge itself scrolls fastest.
    let seconds = ui.input(|input| input.stable_dt).min(0.05);
    if pointer.y < viewport.top() + AUTO_SCROLL_EDGE {
        let t =
            ((viewport.top() + AUTO_SCROLL_EDGE - pointer.y) / AUTO_SCROLL_EDGE).clamp(0.0, 1.0);
        delta += t * t * AUTO_SCROLL_SPEED * seconds;
        ui.ctx().request_repaint();
    } else if pointer.y > viewport.bottom() - AUTO_SCROLL_EDGE {
        let t = ((pointer.y - (viewport.bottom() - AUTO_SCROLL_EDGE)) / AUTO_SCROLL_EDGE)
            .clamp(0.0, 1.0);
        delta -= t * t * AUTO_SCROLL_SPEED * seconds;
        ui.ctx().request_repaint();
    }

    if delta != 0.0 {
        ui.scroll_with_delta_animation(vec2(0.0, delta), egui::style::ScrollAnimation::none());
    }
}

/// The rect of one cell in a row, in screen points.
fn cell_rect(
    row_rect: Rect,
    col: usize,
    style: &ContentGridStyle,
    metrics: &ContentGridMetrics,
    drawn_cell_width: f32,
    drawn_cell_height: f32,
) -> Rect {
    let inset = if metrics.list {
        0.0
    } else {
        style.column_gap.max(0.0) * 0.5
    };
    let left = row_rect.left() + style.grid_pad.max(0.0) + inset + col as f32 * metrics.cell_width;
    Rect::from_min_size(
        pos2(left, row_rect.top()),
        vec2(drawn_cell_width, drawn_cell_height),
    )
}

/// Where one cell's parts are painted, in screen points.
struct CellLayout {
    /// Whether this is a one-per-row list cell (as opposed to a grid cell).
    list: bool,
    /// Square icon box (also the thumbnail box).
    icon: Rect,
    /// Label area; the list label is left-aligned in it and clipped at its right
    /// edge, the grid label is centred in it.
    label: Rect,
    /// Right edge the list suffix is aligned against.
    suffix_right: f32,
}

/// Lay one cell out.
///
/// List: left pad, 18 px icon, gap, label, right-aligned suffix. Grid: the icon
/// centred at the top of the cell, the label centred below it.
fn cell_layout(cell: Rect, style: &ContentGridStyle, icon_size: f32, list: bool) -> CellLayout {
    if list {
        let icon = Rect::from_center_size(
            pos2(
                cell.left() + style.list_pad + style.list_icon * 0.5,
                cell.center().y,
            ),
            vec2(style.list_icon, style.list_icon),
        );
        let label_left = cell.left() + style.list_pad + style.list_icon + style.list_gap;
        let suffix_right = cell.right() - style.list_pad;
        let label = Rect::from_min_max(
            pos2(label_left, cell.top()),
            pos2(suffix_right.max(label_left), cell.bottom()),
        );
        CellLayout {
            list: true,
            icon,
            label,
            suffix_right,
        }
    } else {
        let icon = Rect::from_min_size(
            pos2(cell.center().x - icon_size * 0.5, cell.top()),
            vec2(icon_size, icon_size),
        );
        let label_left = cell.left() + style.grid_label_pad;
        let label_right = (cell.right() - style.grid_label_pad).max(label_left);
        let label_top = icon.bottom() + style.icon_label_gap;
        let label = Rect::from_min_max(
            pos2(label_left, label_top),
            pos2(label_right, label_top + style.grid_label_height),
        );
        CellLayout {
            list: false,
            icon,
            label,
            suffix_right: cell.right() - style.grid_label_pad,
        }
    }
}

/// Paint the background, icon/thumbnail and text of one cell.
///
/// `hovered` is the cell's own response: hovering any part of the cell
/// highlights the whole cell. `highlighted` is the drop target the panel
/// accepted: a `drop_fill` wash and `drop_stroke` outline go over the selection
/// fill and under the icon and text, like the tree's `paint_row`. `editing`
/// means the inline editor owns the label, so the text is left to it.
fn paint_cell(
    ui: &Ui,
    cell: Rect,
    style: &ContentGridStyle,
    data: &ContentGridItem<'_>,
    layout: &CellLayout,
    hovered: bool,
    highlighted: bool,
    editing: bool,
) {
    let radius = CornerRadius::same(style.selected_radius);
    if data.selected {
        ui.painter().rect_filled(cell, radius, style.selected_bg);
    } else if hovered && style.hover_bg.a() > 0 {
        ui.painter().rect_filled(cell, radius, style.hover_bg);
    }

    if highlighted {
        // The panel chose this cell as the drop target (the widget only reports
        // where the pointer is); the wash goes over the selection so it wins.
        if style.drop_fill.a() > 0 {
            ui.painter().rect_filled(cell, radius, style.drop_fill);
        }
        ui.painter()
            .rect_stroke(cell, radius, style.drop_stroke, StrokeKind::Inside);
    }

    if let Some(texture) = data.thumbnail {
        // The asset's own preview (the host decoded and downscaled it): a
        // texture cell shows the texture, not a family glyph.
        ui.painter().image(
            texture,
            layout.icon,
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
            Color32::WHITE,
        );
    } else if let Some(icon) = data.icon {
        // Missing or still-loading icon files paint nothing (see ui_image); this
        // is a runtime asset path, so an absent file must never panic.
        ui_image::paint(ui, layout.icon, icon, Color32::WHITE);
    }

    if editing {
        // The inline editor paints the name itself; drawing the label (or the
        // suffix) would double-paint it.
        return;
    }

    paint_cell_text(ui, cell, style, data, layout);
}

/// Paint one cell's label (and, in list mode, its right-aligned suffix).
fn paint_cell_text(
    ui: &Ui,
    cell: Rect,
    style: &ContentGridStyle,
    data: &ContentGridItem<'_>,
    layout: &CellLayout,
) {
    let mut label_width = layout.label.width();
    let mut trailing_right = layout.suffix_right;
    if layout.list
        && let Some(suffix) = data.suffix
    {
        // Keep at least a sliver of the row for the label: a custom file type
        // with a very long label, or a very narrow pane, must not let the suffix
        // run over the icon or out of the cell.
        let max_suffix = (layout.label.width() - 24.0).max(0.0);
        let galley = truncated_galley(ui, suffix, style.suffix_size, style.suffix, max_suffix);
        if galley.size().x > 0.0 {
            let pos = pos2(
                layout.suffix_right - galley.size().x,
                cell.center().y - galley.size().y * 0.5,
            );
            ui.painter().galley(pos, galley, style.suffix);
            trailing_right = pos.x - style.list_gap;
            label_width = (trailing_right - layout.label.left()).max(0.0);
        }
    }
    if layout.list
        && let Some(badge) = data.badge
    {
        let max_badge_width = (label_width * 0.55).min(110.0).max(0.0);
        if max_badge_width >= 12.0 {
            let badge_size = (style.suffix_size - 1.0).max(8.0);
            let galley = truncated_galley(
                ui,
                badge,
                badge_size,
                style.badge_text,
                max_badge_width - 8.0,
            );
            let badge_width = (galley.size().x + 8.0).min(max_badge_width);
            let badge_height = (style.suffix_size + 5.0).min(layout.label.height().max(12.0));
            let badge_rect = Rect::from_min_size(
                pos2(
                    trailing_right - badge_width,
                    cell.center().y - badge_height * 0.5,
                ),
                vec2(badge_width, badge_height),
            );
            ui.painter()
                .rect_filled(badge_rect, CornerRadius::same(3), style.badge_bg);
            ui.painter().galley(
                pos2(
                    badge_rect.center().x - galley.size().x * 0.5,
                    badge_rect.center().y - galley.size().y * 0.5,
                ),
                galley,
                style.badge_text,
            );
            label_width = (badge_rect.left() - style.list_gap - layout.label.left()).max(0.0);
        }
    }

    if data.label.is_empty() || label_width <= 0.0 {
        if !layout.list {
            paint_grid_badge(ui, cell, style, data, layout);
        }
        return;
    }
    let galley = truncated_galley(ui, data.label, style.text_size, style.text, label_width);
    let pos = if layout.list {
        pos2(layout.label.left(), cell.center().y - galley.size().y * 0.5)
    } else {
        // The galley is at most `label_width` wide (truncated with an ellipsis),
        // so centring it in the label rect centres the visible text — including
        // a truncated label, which fills the whole label rect.
        pos2(
            layout.label.center().x - galley.size().x * 0.5,
            layout.label.center().y - galley.size().y * 0.5,
        )
    };
    ui.painter().galley(pos, galley, style.text);
    if !layout.list {
        paint_grid_badge(ui, cell, style, data, layout);
    }
}

/// Paint the optional library-name badge below a grid cell's label.
fn paint_grid_badge(
    ui: &Ui,
    cell: Rect,
    style: &ContentGridStyle,
    data: &ContentGridItem<'_>,
    layout: &CellLayout,
) {
    let Some(badge) = data.badge else {
        return;
    };
    let height = style.badge_height.max(0.0);
    if height <= 0.0 {
        return;
    }
    let area = Rect::from_min_max(
        pos2(layout.label.left(), layout.label.bottom() + 1.0),
        pos2(
            layout.label.right(),
            (layout.label.bottom() + height).min(cell.bottom()),
        ),
    );
    if area.width() < 12.0 || area.height() < 6.0 {
        return;
    }
    let badge_size = (style.suffix_size - 1.0).max(8.0);
    let galley = truncated_galley(
        ui,
        badge,
        badge_size,
        style.badge_text,
        (area.width() - 8.0).max(0.0),
    );
    let badge_width = (galley.size().x + 8.0).min(area.width());
    let badge_height = (galley.size().y + 3.0).min(area.height()).max(0.0);
    let badge_rect = Rect::from_center_size(area.center(), vec2(badge_width, badge_height));
    ui.painter()
        .rect_filled(badge_rect, CornerRadius::same(3), style.badge_bg);
    ui.painter().galley(
        pos2(
            badge_rect.center().x - galley.size().x * 0.5,
            badge_rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        style.badge_text,
    );
}

/// Lay out a single line of text, truncating with `…` at `max_width`.
///
/// `Galley::text()` still reports the full input string; the visible glyph run
/// is elided (`Galley::elided`) and its width is at most `max_width`.
fn truncated_galley(
    ui: &Ui,
    text: &str,
    size: f32,
    color: Color32,
    max_width: f32,
) -> std::sync::Arc<egui::Galley> {
    let mut job = LayoutJob::default();
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: FontId::proportional(size),
            color,
            ..Default::default()
        },
    );
    job.wrap = TextWrapping {
        max_width: max_width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

/// Outcome of the inline editor during one frame.
#[derive(Clone, Copy, Debug, Default)]
struct EditorOutcome {
    committed: bool,
    cancelled: bool,
}

/// Draw the inline rename editor over a cell's label rect and report its ending.
///
/// The panel owns the buffer and its validation; this only owns the cell
/// geometry (which is private to this module) and the endings. The buffer is
/// never reverted here: on Escape it is left exactly as typed so the panel can
/// restore the original name. `commit_already_reported` suppresses the second
/// frame of egui's two-frame lost-focus signal, so one blur is one commit.
#[allow(clippy::too_many_arguments)]
fn draw_editor(
    ui: &mut Ui,
    style: &ContentGridStyle,
    label: Rect,
    editor_id: egui::Id,
    buffer: &mut String,
    first_frame: bool,
    commit_already_reported: bool,
    centered: bool,
) -> EditorOutcome {
    // A child ui placed over the label rect: unlike `Ui::scope_builder` this does
    // not advance the parent's layout cursor, so the virtualized row pitch stays
    // exactly `cell_height`.
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(label)
            .layout(Layout::left_to_right(egui::Align::Center)),
    );
    child.spacing_mut().item_spacing = vec2(0.0, 0.0);
    // Selected glyphs are painted with the selection stroke colour, so a NONE
    // stroke would make the just-selected name disappear (the tree's inline
    // editor sets the same).
    child.visuals_mut().selection.stroke = Stroke::new(1.0, style.text);

    // egui's singleline horizontal scrolling only runs when the text is
    // left-aligned (`align_offset.x == 0`). Centering a text that is wider than
    // the cell therefore clips the name and moving the caret cannot reveal the
    // hidden end. Keep short grid names centered, but switch to the normal
    // left-aligned editable field once the buffer outgrows the label rect.
    let mut measure = LayoutJob::simple_singleline(
        buffer.clone(),
        FontId::proportional(style.text_size),
        style.text,
    );
    measure.keep_trailing_whitespace = true;
    let text_width = ui.painter().layout_job(measure).size().x;
    let align = if centered && text_width <= label.width() {
        Align2::CENTER_CENTER
    } else {
        Align2::LEFT_CENTER
    };
    let response = TextEdit::singleline(buffer)
        .id(editor_id)
        .font(FontId::proportional(style.text_size))
        .text_color(style.text)
        .frame(egui::Frame::NONE)
        .margin(Margin::ZERO)
        .align(align)
        .desired_width(label.width())
        .show(&mut child)
        .response;

    let escape = ui.input(|input| input.key_pressed(Key::Escape));
    let enter = ui.input(|input| input.key_pressed(Key::Enter));
    let mut outcome = EditorOutcome::default();

    if first_frame {
        // A fresh editor opens with the whole name selected, like the tree's
        // inline editor.
        response.request_focus();
        select_all(ui.ctx(), editor_id, buffer.chars().count());
    }

    if escape {
        // egui's focus layer consumes Escape before the TextEdit sees it, so the
        // editor merely loses focus; report the cancel and hand the restore of
        // the original name to the panel.
        response.surrender_focus();
        outcome.cancelled = true;
    } else if (enter || response.lost_focus()) && !commit_already_reported {
        outcome.committed = true;
    } else if !first_frame
        && !response.has_focus()
        && !ui.input(|input| input.pointer.any_pressed())
    {
        // The panel kept the editor open after a rejected commit: keep it
        // focused instead of dropping the user out of it. A press elsewhere is
        // not turned into a focus steal, so a blur-commit does not fight the
        // cell the user just clicked.
        response.request_focus();
    }

    outcome
}

/// Select the whole inline editor buffer, the state a fresh editor starts in.
fn select_all(ctx: &egui::Context, editor_id: egui::Id, chars: usize) {
    let mut state = TextEdit::load_state(ctx, editor_id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::default(),
            egui::text::CCursor::new(chars),
        )));
    state.store(ctx, editor_id);
}

/// Fold the caller's salt into a root id usable across frames.
///
/// `ContentGrid::new` runs before there is a [`Ui`] to salt against, so the salt
/// is hashed once here; `ContentGrid::show` then derives the frame-stable grid
/// id from the caller ui's id and this value.
fn salt_id(id_salt: impl Hash) -> egui::Id {
    let mut hasher = DefaultHasher::new();
    id_salt.hash(&mut hasher);
    egui::Id::unique(("kairos_editor_widgets.content_grid", hasher.finish()))
}

/// The egui id of one cell: stable for a given grid and item id across frames.
fn item_id(grid_id: egui::Id, item: impl Hash) -> egui::Id {
    let mut hasher = DefaultHasher::new();
    item.hash(&mut hasher);
    grid_id.with(hasher.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use egui::{Context, Event, FullOutput, Modifiers, PointerButton, RawInput, Shape, Vec2};

    /// The test viewport: 320 x 200 points, like the tree tests.
    const VIEW: Vec2 = Vec2::new(320.0, 200.0);

    fn style() -> ContentGridStyle {
        ContentGridStyle::dark()
    }

    /// Items are plain integers, both as ids and as their item specification.
    fn ids(count: usize) -> Vec<usize> {
        (0..count).collect()
    }

    /// What one test item should look like; the item closure turns it into a
    /// [`ContentGridItem`]. A plain data struct keeps the helper's closure
    /// created inside the frame, which a moved closure could not be.
    #[derive(Clone, Copy)]
    struct ItemSpec {
        label: &'static str,
        tooltip: Option<&'static str>,
        suffix: Option<&'static str>,
        icon: Option<&'static str>,
        thumbnail: Option<TextureId>,
        selected: bool,
    }

    impl Default for ItemSpec {
        fn default() -> Self {
            Self {
                label: "item",
                tooltip: None,
                suffix: None,
                icon: None,
                thumbnail: None,
                selected: false,
            }
        }
    }

    fn input(time: f64, events: Vec<Event>) -> RawInput {
        RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, VIEW)),
            time: Some(time),
            events,
            ..Default::default()
        }
    }

    fn hover(pos: Pos2) -> Vec<Event> {
        vec![Event::PointerMoved(pos)]
    }

    fn click(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    fn right_click(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    /// Press the primary button and keep it down: a drag needs later frames.
    fn press(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    /// Move to `pos` and release the primary button in the same frame.
    fn release(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    /// Press the secondary button and keep it down: a right-button drag needs
    /// later frames.
    fn secondary_press(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    /// Move to `pos` and release the secondary button in the same frame.
    fn secondary_release(pos: Pos2) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Secondary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    fn key(key: Key) -> Vec<Event> {
        vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    }

    fn typed(text: &str) -> Vec<Event> {
        vec![Event::Text(text.to_owned())]
    }

    /// Extra builder state one frame may hand the grid: the scroll controls, the
    /// drop highlight, an external-drag flag, a narrower viewport and the inline
    /// editor, which are not part of the plain item list.
    #[derive(Default)]
    struct Extras<'a> {
        scroll_to: Option<usize>,
        reset_scroll: bool,
        highlight: Option<usize>,
        drag_active: bool,
        /// Narrow the root ui to this width, for the horizontal auto-scroll
        /// guard (a grid narrower than the test viewport).
        max_width: Option<f32>,
        editing: Option<(usize, &'a mut String)>,
    }

    /// Run one headless frame of the content grid under test.
    #[allow(clippy::too_many_arguments)]
    fn draw<'a>(
        ctx: &Context,
        items: &'a [usize],
        icon_size: f32,
        style: &'a ContentGridStyle,
        describe: &(dyn Fn(usize) -> ItemSpec + 'a),
        time: f64,
        extras: Extras<'a>,
        events: Vec<Event>,
    ) -> (FullOutput, ContentGridOutput<usize>) {
        let Extras {
            scroll_to,
            reset_scroll,
            highlight,
            drag_active,
            max_width,
            editing,
        } = extras;
        let mut editing = editing;
        let mut output: Option<ContentGridOutput<usize>> = None;
        let full = crate::test_util::run_ui(ctx, input(time, events), |ui| {
            if let Some(width) = max_width {
                ui.set_width(width);
            }
            let mut grid = ContentGrid::new("content-grid-tests", items, icon_size, style, |id| {
                let spec = describe(id);
                ContentGridItem {
                    label: spec.label,
                    tooltip: spec.tooltip,
                    detail: None,
                    suffix: spec.suffix,
                    icon: spec.icon,
                    thumbnail: spec.thumbnail,
                    selected: spec.selected,
                    badge: None,
                }
            });
            if let Some(id) = scroll_to {
                grid = grid.scroll_to(id);
            }
            if let Some(id) = highlight {
                grid = grid.highlight(id);
            }
            if drag_active {
                grid = grid.drag_active(true);
            }
            if reset_scroll {
                grid = grid.reset_scroll();
            }
            if let Some((id, buffer)) = editing.take() {
                grid = grid.editing(id, buffer);
            }
            output = Some(grid.show(ui));
        });
        (
            full,
            output.expect("run_ui runs the content grid callback once"),
        )
    }

    /// Run one headless frame with the inline editor open on `edit_item`; the
    /// buffer is the panel's, so it lives in the test across frames.
    #[allow(clippy::too_many_arguments)]
    fn draw_editing<'a>(
        ctx: &Context,
        items: &'a [usize],
        icon_size: f32,
        style: &'a ContentGridStyle,
        describe: &(dyn Fn(usize) -> ItemSpec + 'a),
        edit_item: usize,
        buffer: &'a mut String,
        time: f64,
        events: Vec<Event>,
    ) -> (FullOutput, ContentGridOutput<usize>) {
        draw(
            ctx,
            items,
            icon_size,
            style,
            describe,
            time,
            Extras {
                editing: Some((edit_item, buffer)),
                ..Extras::default()
            },
            events,
        )
    }

    /// Every rect the frame painted, with its fill.
    fn filled_rects(output: &FullOutput) -> Vec<(Rect, Color32)> {
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Rect(shape) => Some((shape.rect, shape.fill)),
                _ => None,
            })
            .collect()
    }

    /// Every rect a frame outlined with the drop stroke.
    fn outlined_rects(output: &FullOutput, style: &ContentGridStyle) -> Vec<Rect> {
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                Shape::Rect(shape) if shape.stroke == style.drop_stroke => Some(shape.rect),
                _ => None,
            })
            .collect()
    }

    /// Every textured mesh the frame painted, with its texture and bounds.
    fn meshes(output: &FullOutput) -> Vec<(TextureId, Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(TextureId, Rect)>) {
            match shape {
                egui::Shape::Mesh(mesh) => out.push((mesh.texture_id, mesh.calc_bounds())),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// Every text shape the frame painted: its full input string, its painted
    /// rect, and whether the galley was elided.
    fn text_rects(output: &FullOutput) -> Vec<(String, Rect, bool)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, Rect, bool)>) {
            match shape {
                egui::Shape::Text(text) => out.push((
                    text.galley.text().to_owned(),
                    // `pos` is the galley origin: the top-left for our
                    // left-aligned labels, but the horizontal centre for a
                    // centre-aligned TextEdit. `Galley::rect` carries that
                    // alignment offset.
                    text.galley.rect.translate(text.pos.to_vec2()),
                    text.galley.elided,
                )),
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in &output.shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    /// Find the single painted text shape with this exact full string.
    fn text_rect(output: &FullOutput, wanted: &str) -> (String, Rect, bool) {
        let texts = text_rects(output);
        let mut hits = texts.iter().filter(|(text, ..)| text == wanted);
        let hit = hits
            .next()
            .unwrap_or_else(|| panic!("missing {wanted:?} text shape, got {texts:?}"))
            .clone();
        assert!(
            hits.next().is_none(),
            "expected exactly one {wanted:?} text shape, got {texts:?}"
        );
        hit
    }

    /// The rect of grid cell `index` when the grid is scrolled to the top.
    fn grid_cell(index: usize, style: &ContentGridStyle, icon_size: f32) -> Rect {
        let metrics = style.metrics(VIEW.x, icon_size);
        let col = index % metrics.columns;
        let row = index / metrics.columns;
        Rect::from_min_size(
            pos2(
                style.grid_pad + style.column_gap * 0.5 + col as f32 * metrics.cell_width,
                row as f32 * metrics.cell_height,
            ),
            vec2(
                metrics.cell_width - style.column_gap,
                metrics.cell_height - style.row_gap,
            ),
        )
    }

    /// The rect of list row `index` when the list is scrolled to the top.
    fn list_row(index: usize, style: &ContentGridStyle) -> Rect {
        Rect::from_min_size(
            pos2(style.grid_pad, index as f32 * style.list_row_height),
            vec2(VIEW.x - 2.0 * style.grid_pad, style.list_row_height),
        )
    }

    // ------------------------------------------------------------------
    // Metrics
    // ------------------------------------------------------------------

    /// `icon_size <= 0.0` selects the list: one column, 20 px rows, the remaining
    /// width after the side padding.
    #[test]
    fn list_metrics_are_one_column_of_twenty_point_rows() {
        let style = style();
        for icon_size in [0.0, -0.5, -48.0] {
            for width in [0.0, 40.0, 160.0, 320.0, 800.0] {
                let metrics = style.metrics(width, icon_size);
                assert!(metrics.list, "icon_size {icon_size} is list mode");
                assert_eq!(metrics.columns, 1, "width {width}");
                assert_eq!(metrics.cell_height, style.list_row_height);
                assert_eq!(metrics.cell_height, 20.0);
                assert_eq!(
                    metrics.cell_width,
                    (width - 2.0 * style.grid_pad).max(0.0),
                    "width {width}"
                );
            }
        }
        assert_eq!(
            ContentGridStyle::light().metrics(320.0, 0.0),
            style.metrics(320.0, 0.0)
        );
    }

    /// The grid wraps into `floor(usable_width / (icon_size + 30))` columns and
    /// its row pitch is `icon_size + 4 + 16 + 8`, across widths and icon sizes.
    #[test]
    fn grid_metrics_wrap_columns_and_scale_with_the_icon_size() {
        let style = style();
        for icon in [24.0_f32, 48.0, 96.0] {
            let expected_width = icon + 30.0;
            let expected_height = icon + 4.0 + 16.0 + 8.0;
            for width in [0.0_f32, 16.0, 100.0, 172.0, 250.0, 320.0, 800.0] {
                let metrics = style.metrics(width, icon);
                assert!(!metrics.list);
                assert_eq!(metrics.cell_width, expected_width);
                assert_eq!(metrics.cell_height, expected_height);
                let usable = (width - 2.0 * style.grid_pad).max(0.0);
                let expected_columns = ((usable / expected_width).floor() as usize).max(1);
                assert_eq!(
                    metrics.columns, expected_columns,
                    "width {width}, icon {icon}"
                );
            }
        }

        // At the default 48 px icon a 320 px pane fits three 78 px columns...
        let m = style.metrics(320.0, 48.0);
        assert_eq!((m.columns, m.cell_width, m.cell_height), (3, 78.0, 76.0));
        // ...172 px is exactly two columns once the 8 px side pads are removed...
        assert_eq!(style.metrics(172.0, 48.0).columns, 2);
        assert_eq!(style.metrics(171.0, 48.0).columns, 1);
        // ...and with no padding the contract's plain formula applies.
        let mut flush = style.clone();
        flush.grid_pad = 0.0;
        assert_eq!(flush.metrics(320.0, 48.0).columns, 4);
        assert_eq!(flush.metrics(320.0, 48.0).cell_width, 78.0);
        assert_eq!(flush.metrics(320.0, 48.0).cell_height, 76.0);

        assert_eq!(ContentGridStyle::light().metrics(320.0, 48.0), m);
    }

    // ------------------------------------------------------------------
    // Virtualization
    // ------------------------------------------------------------------

    /// The virtualization contract for the list: 200k rows only describe the
    /// rows the scroll area reports as visible.
    #[test]
    fn only_visible_items_are_materialized_in_a_large_list() {
        let ctx = Context::default();
        let style = style();
        let items = ids(200_000);
        let calls = AtomicUsize::new(0);
        let describe = |_id: usize| {
            calls.fetch_add(1, Ordering::Relaxed);
            ItemSpec::default()
        };

        let (_, out) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );

        let visible = (VIEW.y / style.list_row_height).ceil() as usize;
        let calls = calls.load(Ordering::Relaxed);
        assert!(
            calls >= visible,
            "the visible rows must be described: {calls} calls for {visible} visible rows"
        );
        assert!(
            calls <= visible + 2,
            "200k list rows must not be materialized: {calls} item callback calls for {visible} visible rows"
        );
        assert_eq!(out.clicked, None);
        assert_eq!(out.columns, 1);
    }

    /// The same contract for the grid: only the visible rows' cells are built,
    /// however many columns they contain.
    #[test]
    fn only_visible_rows_are_materialized_in_a_large_grid() {
        let ctx = Context::default();
        let style = style();
        let items = ids(200_000);
        let calls = AtomicUsize::new(0);
        let describe = |_id: usize| {
            calls.fetch_add(1, Ordering::Relaxed);
            ItemSpec::default()
        };

        let (_, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );

        let metrics = style.metrics(VIEW.x, 48.0);
        let visible_rows = (VIEW.y / metrics.cell_height).ceil() as usize;
        let calls = calls.load(Ordering::Relaxed);
        assert!(
            calls >= metrics.columns,
            "the visible cells must be described: {calls} calls for {} columns",
            metrics.columns
        );
        assert!(
            calls <= metrics.columns * (visible_rows + 2),
            "200k grid items must not be materialized: {calls} item callback calls for {visible_rows} visible rows x {} columns",
            metrics.columns
        );
        assert!(calls < 1_000, "only the visible cells are built: {calls}");
        assert_eq!(out.columns, metrics.columns);
    }

    #[test]
    fn an_empty_grid_reports_nothing() {
        let ctx = Context::default();
        let style = style();
        let items: Vec<usize> = Vec::new();
        let describe = |_id: usize| ItemSpec::default();

        let (_, out) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );

        assert_eq!(out, ContentGridOutput::<usize>::default());
        assert_eq!(out.columns, 1);
    }

    // ------------------------------------------------------------------
    // Pointer interaction
    // ------------------------------------------------------------------

    /// A click on a grid cell reports that cell and gives the grid keyboard
    /// focus; row-major cell geometry follows the metrics.
    #[test]
    fn clicking_a_grid_cell_reports_it_and_focuses_the_grid() {
        let ctx = Context::default();
        let style = style();
        let items = ids(8);
        let describe = |_id: usize| ItemSpec::default();

        let (_, idle) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        assert!(!idle.focused);

        // Row 0: cells 0..3; row 1: cells 3..6; row 2: cells 6, 7.
        let cases = [
            (0usize, pos2(47.0, 38.0)),
            (1, pos2(125.0, 38.0)),
            (2, pos2(203.0, 38.0)),
            (3, pos2(47.0, 114.0)),
            (7, pos2(125.0, 190.0)),
        ];
        for (index, at) in cases {
            let (_, out) = draw(
                &ctx,
                &items,
                48.0,
                &style,
                &describe,
                0.1 + index as f64 * 0.1,
                Extras::default(),
                click(at),
            );
            assert_eq!(out.clicked, Some(index), "click at {at:?}");
            assert_eq!(out.double_clicked, None, "click at {at:?}");
            assert!(!out.background_clicked, "click at {at:?}");
            assert_eq!(out.hovered, Some(index), "click at {at:?}");
            assert!(out.focused, "a cell click focuses the grid");
            assert_eq!(out.columns, 3);
        }
    }

    /// egui reports the second press of a double click as a click too; the grid
    /// forwards both and the caller decides which one wins.
    #[test]
    fn clicking_a_cell_twice_reports_a_double_click_alongside_the_click() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let at = pos2(125.0, 38.0); // item 1

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let (_, first) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            click(at),
        );
        assert_eq!(first.clicked, Some(1));
        assert_eq!(first.double_clicked, None);

        let (_, second) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            click(at),
        );
        assert_eq!(second.double_clicked, Some(1));
        assert_eq!(
            second.clicked,
            Some(1),
            "a double click also reports a click (documented in ContentGridOutput)"
        );
    }

    /// A right click reports the cell and pointer position for the panel's
    /// context menu; it is not a selection and does not move keyboard focus.
    #[test]
    fn a_right_click_reports_the_item_its_position_and_no_selection() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let at = pos2(125.0, 38.0); // item 1

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let (_, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            right_click(at),
        );
        assert_eq!(out.secondary_clicked, Some(1));
        assert_eq!(out.secondary_pos, Some(at));
        assert_eq!(out.clicked, None, "a right click must not select the cell");
        assert_eq!(out.double_clicked, None);
        assert!(!out.background_clicked);
        assert!(!out.background_secondary_clicked);
        assert!(!out.focused, "a right click must not move keyboard focus");

        // Once the grid owns keyboard focus, a context-menu press keeps it: the
        // panel's arrow keys must survive right-clicking a cell.
        let (_, focused) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            click(at),
        );
        assert!(focused.focused);
        let (_, after) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.3,
            Extras::default(),
            right_click(at),
        );
        assert!(after.focused, "a right click keeps the focus the grid had");
        assert_eq!(after.secondary_clicked, Some(1));
        assert_eq!(after.secondary_pos, Some(at));
    }

    /// A primary click on empty space — below the rows, or the empty slot after
    /// the last item in a row — is a background click, not an item click, and
    /// focuses the grid.
    #[test]
    fn clicking_empty_space_reports_a_background_click_and_focuses_the_grid() {
        let ctx = Context::default();
        let style = style();
        let items = ids(7); // rows 0 and 1 are full; row 2 has only item 6.
        let describe = |_id: usize| ItemSpec::default();

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );

        // Below the rows (row 2 ends at y = 228; the viewport ends at 200; the
        // right side past the third column is empty too).
        let (_, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            click(pos2(300.0, 180.0)),
        );
        assert!(out.background_clicked);
        assert_eq!(out.clicked, None);
        assert_eq!(out.hovered, None);
        assert!(out.focused, "clicking empty space focuses the grid");

        // The empty cell slot after the last item in the last row.
        let (_, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            click(pos2(125.0, 190.0)),
        );
        assert!(out.background_clicked);
        assert_eq!(out.clicked, None);
        assert!(out.focused, "focus survives frames without input");

        // The side padding is background space too.
        let (_, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.3,
            Extras::default(),
            click(pos2(3.0, 30.0)),
        );
        assert!(out.background_clicked);
        assert_eq!(out.clicked, None);

        // Clicking a cell is not a background click.
        let (_, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.4,
            Extras::default(),
            click(pos2(47.0, 38.0)),
        );
        assert_eq!(out.clicked, Some(0));
        assert!(!out.background_clicked);
        assert!(out.focused);
    }

    /// A secondary click on empty grid space is the panel's hook for the
    /// current folder's context menu. It is one channel or the other — never
    /// both the cell and the background.
    #[test]
    fn right_clicking_empty_grid_space_reports_the_background_and_pointer() {
        let ctx = Context::default();
        let style = style();
        let items = ids(4);
        let describe = |_id: usize| ItemSpec::default();
        let at = pos2(300.0, 180.0);

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let (_, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            right_click(at),
        );
        assert!(out.background_secondary_clicked);
        assert_eq!(out.secondary_clicked, None);
        assert_eq!(out.secondary_pos, Some(at));
        assert_eq!(out.clicked, None);
        assert!(!out.background_clicked);

        // List mode has the same blank surface below its rows.
        let ctx = Context::default();
        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let (_, out) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            right_click(pos2(100.0, 100.0)),
        );
        assert!(out.background_secondary_clicked);
        assert_eq!(out.secondary_clicked, None);
    }

    /// Hovering a cell highlights it and reports the hovered id.
    #[test]
    fn hovering_a_grid_cell_paints_the_hover_fill() {
        let ctx = Context::default();
        let style = style();
        let items = ids(4);
        let describe = |_id: usize| ItemSpec::default();

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let (output, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            hover(pos2(125.0, 38.0)),
        );

        assert_eq!(out.hovered, Some(1));
        assert_eq!(out.clicked, None);
        let hovered: Vec<Rect> = filled_rects(&output)
            .into_iter()
            .filter(|(_, fill)| *fill == style.hover_bg)
            .map(|(rect, _)| rect)
            .collect();
        assert_eq!(hovered, vec![grid_cell(1, &style, 48.0)]);
    }

    /// Grid cells name the hovered element in full; list rows already show the
    /// name and suffix inline, so they do not add a tooltip.
    #[test]
    fn grid_cells_show_a_full_name_tooltip_and_list_rows_do_not() {
        let style = style();
        let items = ids(2);
        let describe = |id: usize| ItemSpec {
            label: if id == 0 { "hero" } else { "files" },
            tooltip: Some(if id == 0 { "hero.png" } else { "files" }),
            suffix: (id == 0).then_some("png"),
            ..ItemSpec::default()
        };
        let short_delay = |ctx: &Context| {
            ctx.all_styles_mut(|style| {
                style.interaction.tooltip_delay = 0.0;
                style.interaction.show_tooltips_only_when_still = false;
            });
        };

        let ctx = Context::default();
        short_delay(&ctx);
        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let mut time = 0.1;
        let mut output = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            time,
            Extras::default(),
            hover(grid_cell(0, &style, 48.0).center()),
        )
        .0;
        for _ in 0..10 {
            if text_rects(&output)
                .iter()
                .any(|(text, ..)| text == "hero.png")
            {
                break;
            }
            time += 0.016;
            output = draw(
                &ctx,
                &items,
                48.0,
                &style,
                &describe,
                time,
                Extras::default(),
                Vec::new(),
            )
            .0;
        }
        assert!(
            text_rects(&output)
                .iter()
                .any(|(text, ..)| text == "hero.png"),
            "hovering the grid cell shows its full file name: {:?}",
            text_rects(&output)
        );

        let ctx = Context::default();
        short_delay(&ctx);
        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let mut output = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            hover(list_row(0, &style).center()),
        )
        .0;
        for step in 0..4 {
            output = draw(
                &ctx,
                &items,
                0.0,
                &style,
                &describe,
                0.116 + 0.016 * step as f64,
                Extras::default(),
                Vec::new(),
            )
            .0;
        }
        assert!(
            !text_rects(&output)
                .iter()
                .any(|(text, ..)| text == "hero.png"),
            "list rows do not show the grid tooltip: {:?}",
            text_rects(&output)
        );
    }

    /// The selected cells paint the rounded selection fill over exactly their
    /// own cell rects, and only those cells get it.
    #[test]
    fn the_selected_cells_paint_the_selection_fill() {
        let ctx = Context::default();
        let style = style();
        let items = ids(5);
        let describe = |id: usize| ItemSpec {
            selected: id == 1 || id == 4,
            ..ItemSpec::default()
        };

        let (output, _) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );

        let selected: Vec<Rect> = filled_rects(&output)
            .into_iter()
            .filter(|(_, fill)| *fill == style.selected_bg)
            .map(|(rect, _)| rect)
            .collect();
        assert_eq!(
            selected,
            vec![grid_cell(1, &style, 48.0), grid_cell(4, &style, 48.0)],
            "only the selected cells are filled with selected_bg"
        );
    }

    /// Grid tiles are separated by real gutters: selection fills of
    /// neighbours do not touch, and the gutter is background space rather
    /// than part of either cell's hit area.
    #[test]
    fn grid_cells_leave_a_gutter_between_neighbouring_tiles() {
        let ctx = Context::default();
        let style = style();
        let items = ids(4);
        let describe = |_id: usize| ItemSpec {
            selected: true,
            ..ItemSpec::default()
        };

        let (output, _) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let selected: Vec<Rect> = filled_rects(&output)
            .into_iter()
            .filter(|(_, fill)| *fill == style.selected_bg)
            .map(|(rect, _)| rect)
            .collect();
        assert_eq!(selected.len(), 4, "all four cells are selected");
        assert!(
            (selected[1].left() - selected[0].right() - style.column_gap).abs() < 0.01,
            "neighbouring columns keep a {} px gutter: {:?}",
            style.column_gap,
            selected
        );
        assert!(
            (selected[3].top() - selected[0].bottom() - style.row_gap).abs() < 0.01,
            "neighbouring rows keep a {} px gutter: {:?}",
            style.row_gap,
            selected
        );
        assert!(
            style.column_gap >= 6.0 && style.row_gap >= 6.0,
            "the gutters must read as spacing, not a hairline"
        );

        // The gutter between cells 0 and 1 is background: neither cell owns it.
        let gutter_x = (selected[0].right() + selected[1].left()) * 0.5;
        let (_, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            click(pos2(gutter_x, 30.0)),
        );
        assert!(
            out.background_clicked,
            "a click in the gutter clears the selection instead of selecting a neighbour"
        );
        assert_eq!(out.clicked, None);
        assert_eq!(out.hovered, None);
    }

    /// The grid keeps the focus it gained on a click across later frames, and
    /// clicking empty space focuses it the same way.
    #[test]
    fn the_grid_keeps_keyboard_focus_across_frames() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();

        let (_, idle) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        assert!(!idle.focused);

        let (_, clicked) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            click(pos2(47.0, 38.0)),
        );
        assert!(clicked.focused);

        let (_, later) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            Vec::new(),
        );
        assert!(later.focused, "focus must survive frames without input");

        let (_, empty) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.3,
            Extras::default(),
            click(pos2(300.0, 180.0)),
        );
        assert!(empty.focused, "clicking empty space focuses the grid");
        assert!(empty.background_clicked);

        let (_, after) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.4,
            Extras::default(),
            Vec::new(),
        );
        assert!(after.focused, "focus gained on empty space also survives");
    }

    // ------------------------------------------------------------------
    // Drag and drop
    // ------------------------------------------------------------------

    /// The drag lifecycle, frame by frame: pressing arms the drag, moving past
    /// egui's threshold starts it, and releasing still reports the cell under the
    /// pointer so the panel can finish the move.
    #[test]
    fn a_cell_drag_reports_start_progress_and_drop_target() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let from = pos2(47.0, 38.0); // cell 0
        let to = pos2(125.0, 110.0); // cell 4

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );

        // Frame 1: press on cell 0. A press alone is not a drag yet.
        let (_, pressed) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            press(from),
        );
        assert_eq!(pressed.drag_started, None);
        assert!(!pressed.dragging);
        assert!(!pressed.drag_stopped);
        assert_eq!(pressed.drop_target, None);
        assert_eq!(pressed.clicked, None);

        // Frame 2: still held, pointer moved over cell 4. This is the start frame.
        let (_, started) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            hover(to),
        );
        assert_eq!(started.drag_started, Some(0));
        assert!(started.dragging);
        assert!(!started.drag_stopped);
        assert_eq!(started.drop_target, Some(4));
        assert_eq!(started.clicked, None, "a drag is not a click");

        // Frame 3: release over cell 4. The drag is over, but the drop is still
        // reported so the panel can finish the move.
        let (_, released) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.3,
            Extras::default(),
            release(to),
        );
        assert_eq!(released.drag_started, None);
        assert!(!released.dragging);
        assert!(released.drag_stopped);
        assert_eq!(released.drop_target, Some(4));
        assert_eq!(released.clicked, None, "a drag is not a click");
        assert_eq!(released.double_clicked, None);
        assert!(!released.background_clicked);

        // Frame 4: the session is over; a plain hover is not a drop target.
        let (_, after) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.4,
            Extras::default(),
            Vec::new(),
        );
        assert_eq!(after.drag_started, None);
        assert!(!after.dragging);
        assert!(!after.drag_stopped);
        assert_eq!(after.drop_target, None);
        assert_eq!(after.clicked, None);
    }

    /// The dragged cell itself is a drop target: the panel's move rules decide
    /// whether dropping onto the source means anything, not the widget.
    #[test]
    fn the_dragged_cell_is_also_a_drop_target() {
        let ctx = Context::default();
        let style = style();
        let items = ids(3);
        let describe = |_id: usize| ItemSpec::default();

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            press(pos2(47.0, 38.0)),
        );
        // 23 px sideways, still inside cell 0: past the 6 px drag threshold,
        // still the dragged cell under the pointer.
        let (_, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            hover(pos2(70.0, 38.0)),
        );
        assert_eq!(out.drag_started, Some(0));
        assert!(out.dragging);
        assert_eq!(out.drop_target, Some(0));
    }

    /// A pointer wobble below egui's drag threshold stays a click: none of the
    /// drag channels fire.
    #[test]
    fn a_sub_threshold_move_still_uses_the_click_channel() {
        let ctx = Context::default();
        let style = style();
        let items = ids(3);
        let describe = |_id: usize| ItemSpec::default();

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let (_, pressed) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            press(pos2(47.0, 38.0)),
        );
        assert_eq!(pressed.drag_started, None);

        let (_, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            release(pos2(49.0, 38.0)),
        );

        assert_eq!(out.drag_started, None, "a 2 px move is not a drag");
        assert!(!out.dragging);
        assert!(!out.drag_stopped);
        assert_eq!(out.drop_target, None);
        assert_eq!(
            out.clicked,
            Some(0),
            "a sub-threshold move is still a click"
        );
    }

    /// Only the primary button drags a cell: a right-button press and move is
    /// not a move, even though it arms egui's drag machinery.
    #[test]
    fn a_secondary_button_drag_does_not_start_a_cell_drag() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let from = pos2(47.0, 38.0);
        let to = pos2(125.0, 110.0);

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            secondary_press(from),
        );
        let (_, moved) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            hover(to),
        );
        assert_eq!(
            moved.drag_started, None,
            "a right-button drag is not a cell drag"
        );
        assert!(!moved.dragging);
        assert!(!moved.drag_stopped);
        assert_eq!(moved.drop_target, None);

        let (_, released) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.3,
            Extras::default(),
            secondary_release(to),
        );
        assert_eq!(released.drag_started, None);
        assert!(!released.dragging);
        assert!(!released.drag_stopped);
        assert_eq!(released.drop_target, None);
        assert_eq!(released.clicked, None);
    }

    /// Releasing over empty space still stops the drag, but there is no drop
    /// target.
    #[test]
    fn a_drag_over_empty_space_has_no_drop_target() {
        let ctx = Context::default();
        let style = style();
        let items = ids(3);
        let describe = |_id: usize| ItemSpec::default();
        let below_rows = pos2(120.0, 190.0);

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            press(pos2(47.0, 38.0)),
        );
        let (_, moved) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            hover(below_rows),
        );
        assert!(moved.dragging);
        assert_eq!(moved.drop_target, None);

        let (_, released) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.3,
            Extras::default(),
            release(below_rows),
        );
        assert!(released.drag_stopped);
        assert!(!released.dragging);
        assert_eq!(released.drop_target, None);
        assert_eq!(released.clicked, None);
        assert!(!released.background_clicked);
    }

    /// The drop-target highlight is a rounded fill plus an outline over exactly
    /// the highlighted cell, painted over the selection fill and under the
    /// label, and never over a neighbour.
    #[test]
    fn a_highlighted_cell_paints_the_drop_target_fill_and_outline() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |id: usize| ItemSpec {
            selected: id == 1,
            ..ItemSpec::default()
        };

        let (output, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras {
                highlight: Some(1),
                ..Extras::default()
            },
            Vec::new(),
        );

        assert_eq!(out.clicked, None);
        assert_eq!(out.drop_target, None, "a highlight alone is not a drag");

        let cell = grid_cell(1, &style, 48.0);
        let washed: Vec<Rect> = filled_rects(&output)
            .into_iter()
            .filter(|(_, fill)| *fill == style.drop_fill)
            .map(|(rect, _)| rect)
            .collect();
        assert_eq!(
            washed,
            vec![cell],
            "only the highlighted cell gets the drop fill"
        );
        assert_eq!(
            outlined_rects(&output, &style),
            vec![cell],
            "the outline sits on the same cell as the fill"
        );

        // Paint order: the wash goes over the selected fill, and the label is
        // still painted after the drop highlight.
        let selected_at = output
            .shapes
            .iter()
            .position(|clipped| {
                matches!(&clipped.shape, Shape::Rect(shape) if shape.fill == style.selected_bg)
            })
            .expect("the selected cell is filled");
        let wash_at = output
            .shapes
            .iter()
            .position(|clipped| {
                matches!(&clipped.shape, Shape::Rect(shape) if shape.fill == style.drop_fill)
            })
            .expect("the highlighted cell is washed");
        // The first label globally belongs to cell 0, so look for the label
        // painted after the wash: that is the highlighted cell's own label.
        let text_at = output
            .shapes
            .iter()
            .enumerate()
            .skip(wash_at + 1)
            .find(|(_, clipped)| matches!(&clipped.shape, Shape::Text(_)))
            .map(|(index, _)| index)
            .expect("the highlighted cell paints its label after the drop wash");
        assert!(
            selected_at < wash_at && wash_at < text_at,
            "selected fill {selected_at}, drop wash {wash_at}, label {text_at}"
        );

        // The drop tokens are the tree's, so grid and tree highlights agree.
        assert_eq!(style.drop_fill, crate::tree::TreeStyle::dark().drop_fill);
        assert_eq!(
            style.drop_stroke,
            crate::tree::TreeStyle::dark().drop_stroke
        );
        let light = ContentGridStyle::light();
        let tree_light = crate::tree::TreeStyle::light();
        assert_eq!(light.drop_fill, tree_light.drop_fill);
        assert_eq!(light.drop_stroke, tree_light.drop_stroke);
    }

    /// A drag in another pane (the panel passes `drag_active`) is reported as a
    /// drop target only: it never sets this grid's own drag channels, and the
    /// release of a drag this grid did not start is not its `drag_stopped`.
    #[test]
    fn an_external_drag_reports_a_drop_target_without_owning_the_session() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let active = || Extras {
            drag_active: true,
            ..Extras::default()
        };

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );

        // While the panel says a drag is in flight, the cell under the pointer
        // is reported even though this grid has no session of its own.
        let (_, over_cell) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            active(),
            hover(pos2(125.0, 38.0)),
        );
        assert_eq!(over_cell.drop_target, Some(1));
        assert_eq!(over_cell.drag_started, None);
        assert!(!over_cell.dragging);
        assert!(!over_cell.drag_stopped);
        assert_eq!(over_cell.clicked, None);
        assert!(!over_cell.background_clicked);

        // Empty space has no drop target, even during an external drag.
        let (_, empty) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            active(),
            hover(pos2(300.0, 180.0)),
        );
        assert_eq!(empty.drop_target, None);
        assert_eq!(empty.drag_started, None);
        assert!(!empty.dragging);
        assert!(!empty.drag_stopped);

        // Without `drag_active`, a plain hover is not a drop target: the drop
        // channel only exists while a drag is in flight.
        let (_, idle) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.3,
            Extras::default(),
            hover(pos2(125.0, 38.0)),
        );
        assert_eq!(idle.drop_target, None);

        // An external drag ending never reports `drag_stopped` from this grid.
        let (_, ended) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.4,
            Extras::default(),
            release(pos2(125.0, 38.0)),
        );
        assert_eq!(ended.drop_target, None);
        assert_eq!(ended.drag_started, None);
        assert!(!ended.dragging);
        assert!(!ended.drag_stopped);
    }

    /// The one-per-row list is a drag surface too: rows report the same
    /// lifecycle as grid cells.
    #[test]
    fn list_rows_drag_with_the_same_lifecycle() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let from = pos2(100.0, 30.0); // list row 1
        let to = pos2(100.0, 90.0); // list row 4

        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let (_, pressed) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            press(from),
        );
        assert_eq!(pressed.drag_started, None);

        let (_, started) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            hover(to),
        );
        assert_eq!(started.drag_started, Some(1));
        assert!(started.dragging);
        assert_eq!(started.drop_target, Some(4));

        let (_, released) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.3,
            Extras::default(),
            release(to),
        );
        assert_eq!(released.drag_started, None);
        assert!(!released.dragging);
        assert!(released.drag_stopped);
        assert_eq!(released.drop_target, Some(4));
        assert_eq!(released.clicked, None);
    }

    /// A cell drag that has auto-scrolled its own source cell away still ends on
    /// the release: the drag is a grid session, not the source cell's response.
    #[test]
    fn a_drag_finishes_after_auto_scrolling_hides_its_source_cell() {
        const LABELS: [&str; 20] = [
            "g0", "g1", "g2", "g3", "g4", "g5", "g6", "g7", "g8", "g9", "g10", "g11", "g12", "g13",
            "g14", "g15", "g16", "g17", "g18", "g19",
        ];
        let ctx = Context::default();
        let style = style();
        let items = ids(20);
        let describe = |id: usize| ItemSpec {
            label: LABELS[id],
            ..ItemSpec::default()
        };
        let edge = pos2(100.0, VIEW.y - 5.0);

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            press(pos2(47.0, 38.0)),
        );
        // Move to the bottom edge: the drag starts and the grid auto-scrolls.
        let (_, started) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            hover(edge),
        );
        assert_eq!(started.drag_started, Some(0));
        assert!(started.dragging);
        assert_eq!(started.drop_target, Some(7));

        // Hold still: dragging at the edge scrolls the grid by itself until the
        // source cell is outside the visible range.
        let mut last = None;
        for frame in 0..40 {
            let (output, out) = draw(
                &ctx,
                &items,
                48.0,
                &style,
                &describe,
                0.3 + f64::from(frame) * 0.016,
                Extras::default(),
                Vec::new(),
            );
            assert!(out.dragging, "the drag must stay in flight while held");
            last = Some((output, out));
        }
        let (output, _) = last.expect("frames ran");
        let painted: Vec<String> = text_rects(&output)
            .into_iter()
            .map(|(text, ..)| text)
            .collect();
        assert!(
            !painted.iter().any(|text| text == "g0"),
            "the source cell scrolled away: {painted:?}"
        );

        let (_, released) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1.0,
            Extras::default(),
            release(edge),
        );
        assert!(
            released.drag_stopped,
            "the release still ends a drag whose source cell is gone"
        );
        assert!(!released.dragging);
        assert_eq!(released.drag_started, None);
        assert_eq!(released.clicked, None);
        assert!(
            released.drop_target.is_some(),
            "the pointer is still over a visible cell after the scroll"
        );
    }

    /// An external drag (`drag_active`) auto-scrolls the grid only while the
    /// pointer is horizontally inside the grid's own columns: a drag held over
    /// the tree must not scroll the content pane as well.
    #[test]
    fn an_external_drag_auto_scrolls_only_inside_the_grids_columns() {
        let ctx = Context::default();
        let style = style();
        let items = ids(40);
        let first = AtomicUsize::new(usize::MAX);
        let describe = |id: usize| {
            first.fetch_min(id, Ordering::Relaxed);
            ItemSpec::default()
        };
        let view = || Extras {
            max_width: Some(180.0),
            ..Extras::default()
        };
        let active = || Extras {
            drag_active: true,
            max_width: Some(180.0),
            ..Extras::default()
        };

        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            view(),
            Vec::new(),
        );
        assert_eq!(first.load(Ordering::Relaxed), 0);

        // The pointer sits inside the grid's bottom edge band: an external drag
        // scrolls the list without owning a session in it.
        let inside_edge = pos2(90.0, VIEW.y - 5.0);
        let (_, started) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.1,
            active(),
            hover(inside_edge),
        );
        assert_eq!(started.drop_target, Some(9));
        assert_eq!(started.drag_started, None);
        assert!(!started.dragging);
        assert!(!started.drag_stopped);

        let mut inside_first = 0;
        for frame in 0..30 {
            first.store(usize::MAX, Ordering::Relaxed);
            let (_, out) = draw(
                &ctx,
                &items,
                0.0,
                &style,
                &describe,
                0.2 + f64::from(frame) * 0.016,
                active(),
                Vec::new(),
            );
            assert_eq!(out.drag_started, None);
            assert!(!out.dragging, "an external drag never sets `dragging`");
            assert!(!out.drag_stopped);
            inside_first = first.load(Ordering::Relaxed);
        }
        assert!(
            inside_first >= 2,
            "an external drag inside the grid's columns auto-scrolls: first visible row {inside_first}"
        );

        // Move the pointer outside the grid's columns, as if over the tree. The
        // same drag must stop scrolling the content pane. egui's scroll area
        // consumes a delta queued by the last inside frame a pass or two later,
        // so let the visible range settle before asserting that it holds.
        first.store(usize::MAX, Ordering::Relaxed);
        let (_, moved_out) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.8,
            active(),
            hover(pos2(220.0, VIEW.y - 5.0)),
        );
        assert_eq!(moved_out.drop_target, None);
        assert!(!moved_out.dragging);

        let mut outside_frames = Vec::new();
        for frame in 0..20 {
            first.store(usize::MAX, Ordering::Relaxed);
            let (_, out) = draw(
                &ctx,
                &items,
                0.0,
                &style,
                &describe,
                0.816 + f64::from(frame) * 0.016,
                active(),
                Vec::new(),
            );
            assert_eq!(out.drop_target, None);
            outside_frames.push(first.load(Ordering::Relaxed));
        }
        let last_change = outside_frames
            .windows(2)
            .rposition(|pair| pair[0] != pair[1]);
        let stable_from = last_change.map_or(0, |index| index + 1);
        assert!(
            outside_frames.len() - stable_from >= 10,
            "the pane must stop scrolling once the pointer is outside its columns: {outside_frames:?}"
        );
        let outside_first = *outside_frames.last().expect("frames ran");

        // Back inside the columns, the same external drag scrolls it again.
        let mut resumed_first = outside_first;
        for frame in 0..20 {
            first.store(usize::MAX, Ordering::Relaxed);
            let _ = draw(
                &ctx,
                &items,
                0.0,
                &style,
                &describe,
                1.2 + f64::from(frame) * 0.016,
                active(),
                if frame == 0 {
                    hover(inside_edge)
                } else {
                    Vec::new()
                },
            );
            resumed_first = first.load(Ordering::Relaxed);
        }
        assert!(
            resumed_first > outside_first,
            "moving back inside the columns resumes auto-scroll: {outside_first} -> {resumed_first}"
        );
    }

    /// The wheel scrolls the grid while a cell drag is held: egui's scroll area
    /// ignores the wheel during a widget drag, so the grid translates it itself.
    #[test]
    fn the_wheel_scrolls_the_grid_while_a_cell_drag_is_held() {
        const LABELS: [&str; 15] = [
            "w0", "w1", "w2", "w3", "w4", "w5", "w6", "w7", "w8", "w9", "w10", "w11", "w12", "w13",
            "w14",
        ];
        let ctx = Context::default();
        let style = style();
        let items = ids(15);
        let describe = |id: usize| ItemSpec {
            label: LABELS[id],
            ..ItemSpec::default()
        };

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            press(pos2(47.0, 38.0)),
        );
        let (_, started) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            hover(pos2(125.0, 38.0)),
        );
        assert!(started.dragging);

        // Wheel down while the button is still held.
        let (_, wheel) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.3,
            Extras::default(),
            vec![Event::MouseWheel {
                source: egui::MouseWheelSource::Wheel,
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -240.0),
                phase: egui::TouchPhase::Move,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(wheel.dragging, "the drag survives the wheel");

        // The scroll is applied at the end of the wheel frame; the following
        // frames paint cells that were below the viewport before.
        let mut painted = Vec::new();
        for frame in 0..3 {
            let (output, out) = draw(
                &ctx,
                &items,
                48.0,
                &style,
                &describe,
                0.4 + f64::from(frame) * 0.016,
                Extras::default(),
                Vec::new(),
            );
            assert!(out.dragging);
            painted = text_rects(&output)
                .into_iter()
                .map(|(text, ..)| text)
                .collect();
        }
        assert!(
            !painted.iter().any(|text| text == "w0"),
            "the wheel must scroll the dragged grid: {painted:?}"
        );
        assert!(
            painted.iter().any(|text| text == "w14"),
            "the viewport reached the cells that were off screen: {painted:?}"
        );
    }

    // ------------------------------------------------------------------
    // Painting / layout
    // ------------------------------------------------------------------

    /// List mode: 18 px icon, left-aligned label, right-aligned suffix, a 20 px
    /// row, and a selection fill spanning the padded row.
    #[test]
    fn the_list_lays_out_the_icon_label_and_right_aligned_suffix() {
        let ctx = Context::default();
        let style = style();
        let items = ids(3);
        let labels = ["alpha", "beta", "gamma"];
        let suffixes = [Some("png"), None, Some("md")];
        let describe = |id: usize| ItemSpec {
            label: labels[id],
            suffix: suffixes[id],
            thumbnail: (id == 0).then_some(TextureId::User(9)),
            selected: id == 1,
            ..ItemSpec::default()
        };

        let (output, _) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );

        // The label starts after the row pad, 18 px icon and 4 px gap.
        let left = style.grid_pad + style.list_pad + style.list_icon + style.list_gap;
        assert_eq!(left, 34.0);
        for (id, label) in labels.iter().enumerate() {
            let (_, rect, elided) = text_rect(&output, label);
            assert!(!elided);
            assert_eq!(rect.left(), left, "label {label} starts after the icon");
            let row_center = id as f32 * style.list_row_height + style.list_row_height * 0.5;
            assert!(
                (rect.center().y - row_center).abs() <= 1.0,
                "label {label} is vertically centred in row {id}: {:?}",
                rect
            );
        }

        // Suffixes are right-aligned against the padded row edge.
        let right = VIEW.x - style.grid_pad - style.list_pad;
        assert_eq!(right, 308.0);
        for (suffix, row) in [("png", 0.0_f32), ("md", 2.0)] {
            let (_, rect, _) = text_rect(&output, suffix);
            assert!(
                (rect.right() - right).abs() <= 1.0,
                "suffix {suffix} is right-aligned: {:?}",
                rect
            );
            let row_center = row * style.list_row_height + style.list_row_height * 0.5;
            assert!((rect.center().y - row_center).abs() <= 1.0, "{:?}", rect);
        }

        // Only the selected row gets the selection fill, spanning the padded row.
        let selected: Vec<Rect> = filled_rects(&output)
            .into_iter()
            .filter(|(_, fill)| *fill == style.selected_bg)
            .map(|(rect, _)| rect)
            .collect();
        assert_eq!(selected, vec![list_row(1, &style)]);

        // The list icon is an 18 px square; a thumbnail paints there.
        let icon = Rect::from_min_size(pos2(12.0, 1.0), vec2(18.0, 18.0));
        assert_eq!(
            meshes(&output),
            vec![(TextureId::User(9), icon)],
            "the thumbnail paints in the 18 px list icon box"
        );
    }

    /// List rows are click and hover targets too: the hit area is the padded
    /// row, and the padding itself is background space.
    #[test]
    fn clicking_a_list_row_reports_it_and_hovering_paints_the_row() {
        let ctx = Context::default();
        let style = style();
        let items = ids(4);
        let describe = |_id: usize| ItemSpec::default();

        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );

        // Row 1 spans y 20..40 and x 8..312.
        let (output, out) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            hover(pos2(100.0, 30.0)),
        );
        assert_eq!(out.hovered, Some(1));
        let hovered: Vec<Rect> = filled_rects(&output)
            .into_iter()
            .filter(|(_, fill)| *fill == style.hover_bg)
            .map(|(rect, _)| rect)
            .collect();
        assert_eq!(hovered, vec![list_row(1, &style)]);

        let (_, out) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            click(pos2(100.0, 30.0)),
        );
        assert_eq!(out.clicked, Some(1));
        assert!(!out.background_clicked);
        assert!(out.focused);
        assert_eq!(out.columns, 1);

        // The 8 px side padding is background, not row.
        let (_, out) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.3,
            Extras::default(),
            click(pos2(3.0, 30.0)),
        );
        assert!(out.background_clicked);
        assert_eq!(out.clicked, None);
        assert_eq!(out.hovered, None);
    }

    /// Grid labels are single-line, centred under the icon, truncated with an
    /// ellipsis inside the cell's padded label rect.
    #[test]
    fn grid_labels_are_centred_under_their_icons_and_truncate_with_an_ellipsis() {
        let ctx = Context::default();
        let style = style();
        let items = ids(2);
        let long = "a very long label that will not fit in a cell";
        let describe = |id: usize| ItemSpec {
            label: if id == 0 { long } else { "ok" },
            ..ItemSpec::default()
        };

        let (output, _) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );

        let (_, long_rect, elided) = text_rect(&output, long);
        assert!(elided, "the long label is truncated with an ellipsis");
        let cell = grid_cell(0, &style, 48.0);
        let label_left = cell.left() + style.grid_label_pad;
        let label_right = cell.right() - style.grid_label_pad;
        assert!(
            long_rect.left() >= label_left - 0.5 && long_rect.right() <= label_right + 0.5,
            "the truncated label stays inside its label rect: {long_rect:?} vs {label_left}..{label_right}"
        );
        assert!(
            (long_rect.center().x - cell.center().x).abs() <= 1.0,
            "the truncated label is centred in its cell: {long_rect:?}"
        );
        let icon_bottom = cell.top() + 48.0;
        let label_top = icon_bottom + style.icon_label_gap;
        let label_bottom = label_top + style.grid_label_height;
        assert!(
            long_rect.center().y > label_top && long_rect.center().y < label_bottom,
            "the label sits below the icon: {long_rect:?} in {label_top}..{label_bottom}"
        );

        // A short label is centred in its own cell (cell 1's face spans
        // 90..160 inside the 86..164 column pitch).
        let (_, short_rect, short_elided) = text_rect(&output, "ok");
        assert!(!short_elided);
        assert!(
            (short_rect.center().x - 125.0).abs() <= 1.0,
            "a short grid label is centred in cell 1: {short_rect:?}"
        );
        assert!(short_rect.width() < 70.0);
    }

    /// A thumbnail paints in the grid's icon box; a missing icon path is a
    /// runtime asset and must neither panic nor paint a texture.
    #[test]
    fn a_thumbnail_paints_in_the_grid_icon_box_and_a_missing_icon_paints_nothing() {
        let ctx = Context::default();
        let style = style();
        let items = ids(3);
        let describe = |id: usize| ItemSpec {
            thumbnail: (id == 0).then_some(TextureId::User(7)),
            icon: (id == 1).then_some("Preferences/Textures/project/does_not_exist.png"),
            ..ItemSpec::default()
        };

        let (output, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );

        assert_eq!(out.clicked, None);
        let painted = meshes(&output);
        assert_eq!(
            painted.len(),
            1,
            "only the thumbnail paints an image mesh; the missing icon paints nothing"
        );
        let expected = Rect::from_min_size(pos2(23.0, 0.0), vec2(48.0, 48.0));
        assert_eq!(painted[0].0, TextureId::User(7));
        assert_eq!(painted[0].1, expected);
    }

    // ------------------------------------------------------------------
    // Scrolling
    // ------------------------------------------------------------------

    /// `scroll_to` reaches a list row far outside the viewport: the target is a
    /// content-space rect, not a response of an unrendered row.
    #[test]
    fn scroll_to_reaches_rows_outside_the_viewport_in_list_mode() {
        let ctx = Context::default();
        let style = style();
        let items = ids(1_000);
        let first = AtomicUsize::new(usize::MAX);
        let describe = |id: usize| {
            first.fetch_min(id, Ordering::Relaxed);
            ItemSpec::default()
        };

        // Frame 1: still at the top; the scroll target is queued for next frame.
        let (_, _) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            Extras {
                scroll_to: Some(500),
                ..Extras::default()
            },
            Vec::new(),
        );
        assert_eq!(
            first.load(Ordering::Relaxed),
            0,
            "the first frame is at the top"
        );

        // Frame 2: the explicit time jump completes egui's scroll animation.
        first.store(usize::MAX, Ordering::Relaxed);
        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            1.0,
            Extras {
                scroll_to: Some(500),
                ..Extras::default()
            },
            Vec::new(),
        );

        // Frame 3: the scroll area now paints around row 500.
        first.store(usize::MAX, Ordering::Relaxed);
        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            1.1,
            Extras::default(),
            Vec::new(),
        );
        let first_visible = first.load(Ordering::Relaxed);
        assert!(
            (490..=500).contains(&first_visible),
            "row 500 should be centred in view, first visible row was {first_visible}"
        );
    }

    /// `scroll_to` maps an item index to its row and reaches a grid cell far
    /// outside the viewport.
    #[test]
    fn scroll_to_reaches_items_outside_the_viewport_in_grid_mode() {
        let ctx = Context::default();
        let style = style();
        let items = ids(1_000);
        let first = AtomicUsize::new(usize::MAX);
        let describe = |id: usize| {
            first.fetch_min(id, Ordering::Relaxed);
            ItemSpec::default()
        };
        let scroll = || Extras {
            scroll_to: Some(500),
            ..Extras::default()
        };

        let (_, _) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            scroll(),
            Vec::new(),
        );
        assert_eq!(
            first.load(Ordering::Relaxed),
            0,
            "the first frame is at the top"
        );

        first.store(usize::MAX, Ordering::Relaxed);
        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1.0,
            scroll(),
            Vec::new(),
        );

        first.store(usize::MAX, Ordering::Relaxed);
        let (_, out) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1.1,
            Extras::default(),
            Vec::new(),
        );
        let first_visible = first.load(Ordering::Relaxed);
        assert_eq!(out.columns, 3);
        assert!(
            (486..=504).contains(&first_visible),
            "item 500 should be centred in view, first visible item was {first_visible}"
        );
        let visible = (VIEW.y / style.metrics(VIEW.x, 48.0).cell_height).ceil() as usize + 2;
        assert!(
            first_visible <= 500 && 500 < first_visible + visible * out.columns,
            "item 500 is among the visible items starting at {first_visible}"
        );
    }

    /// `reset_scroll` is opt-in: it forces the offset to the top on its pass and
    /// a later frame without it keeps that offset.
    #[test]
    fn reset_scroll_returns_to_the_top() {
        let ctx = Context::default();
        let style = style();
        let items = ids(1_000);
        let first = AtomicUsize::new(usize::MAX);
        let describe = |id: usize| {
            first.fetch_min(id, Ordering::Relaxed);
            ItemSpec::default()
        };
        let to_500 = || Extras {
            scroll_to: Some(500),
            ..Extras::default()
        };

        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            to_500(),
            Vec::new(),
        );
        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            1.0,
            to_500(),
            Vec::new(),
        );
        first.store(usize::MAX, Ordering::Relaxed);
        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            1.1,
            Extras::default(),
            Vec::new(),
        );
        assert!(
            first.load(Ordering::Relaxed) > 490,
            "the list first scrolled to row 500"
        );

        first.store(usize::MAX, Ordering::Relaxed);
        let (_, out) = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            1.2,
            Extras {
                reset_scroll: true,
                ..Extras::default()
            },
            Vec::new(),
        );
        assert_eq!(
            first.load(Ordering::Relaxed),
            0,
            "reset_scroll returns to the top"
        );
        assert_eq!(out.columns, 1);

        first.store(usize::MAX, Ordering::Relaxed);
        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            1.3,
            Extras::default(),
            Vec::new(),
        );
        assert_eq!(
            first.load(Ordering::Relaxed),
            0,
            "reset_scroll is opt-in, not sticky"
        );
    }

    // ------------------------------------------------------------------
    // Inline rename
    // ------------------------------------------------------------------

    /// Typing goes straight into the panel's buffer: the widget draws the editor
    /// in the cell's label rect and owns no text of its own.
    #[test]
    fn typing_reaches_the_inline_editor_buffer() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let mut buffer = String::from("item");

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        // Frame 1: the fresh editor takes focus and selects the whole name.
        let (_, opened) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.1,
            Vec::new(),
        );
        assert!(!opened.edit_committed);
        assert!(!opened.edit_cancelled);

        // Frame 2: one typed character replaces the selected name.
        let (_, out) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.2,
            typed("x"),
        );
        assert_eq!(buffer, "x");
        assert!(!out.edit_committed);
    }

    /// Clicking inside the editor edits text there: the cell is registered below
    /// the editor, so the click must not select the cell or clear the selection.
    #[test]
    fn clicking_the_inline_editor_does_not_click_the_cell() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let mut buffer = String::from("item");

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.1,
            Vec::new(),
        );
        // The middle of cell 1's label rect, which the editor covers.
        let (_, out) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.2,
            click(pos2(125.0, 60.0)),
        );

        assert_eq!(out.clicked, None, "the editor sits above the cell response");
        assert!(!out.background_clicked);
        assert!(!out.edit_committed);
    }

    /// Enter commits the edit without the widget touching the buffer.
    #[test]
    fn enter_commits_the_inline_edit() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let mut buffer = String::from("item");

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.1,
            Vec::new(),
        );
        let (_, out) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.2,
            key(Key::Enter),
        );

        assert!(out.edit_committed);
        assert!(!out.edit_cancelled);
        assert_eq!(buffer, "item", "Enter does not change the buffer");
        assert_eq!(out.clicked, None);
    }

    /// Escape cancels the edit and leaves the buffer to the panel: the widget
    /// neither reverts nor clears it.
    #[test]
    fn escape_cancels_the_inline_edit_without_touching_the_buffer() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let mut buffer = String::from("item");

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.1,
            Vec::new(),
        );
        let (_, typed_out) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.2,
            typed("x"),
        );
        assert!(!typed_out.edit_cancelled);
        assert_eq!(buffer, "x");

        let (_, out) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.3,
            key(Key::Escape),
        );

        assert!(out.edit_cancelled);
        assert!(!out.edit_committed);
        assert_eq!(
            buffer, "x",
            "the widget must not restore the original name; the panel does"
        );
    }

    /// Losing focus to another cell commits the edit, like Enter.
    #[test]
    fn clicking_another_cell_commits_the_inline_edit() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let mut buffer = String::from("item");

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.1,
            Vec::new(),
        );
        // Cell 0 is drawn before the edited cell 1, so the focus move and the
        // editor's lost-focus check happen in the same frame.
        let (_, out) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.2,
            click(pos2(47.0, 38.0)),
        );

        assert!(out.edit_committed, "a lost focus commits like Enter");
        assert!(!out.edit_cancelled);
        assert_eq!(out.clicked, Some(0), "the click still selects its cell");
        assert_eq!(buffer, "item");
    }

    /// A commit the panel rejects keeps the editor open: the panel simply passes
    /// the editing state again and the widget re-focuses the box, so the user can
    /// fix the name; the single blur is not reported as a second commit.
    #[test]
    fn a_rejected_commit_keeps_the_editor_focused() {
        let ctx = Context::default();
        let style = style();
        let items = ids(6);
        let describe = |_id: usize| ItemSpec::default();
        let mut buffer = String::from("item");

        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.1,
            Vec::new(),
        );
        let _ = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.2,
            typed("x"),
        );
        let (_, committed) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.3,
            key(Key::Enter),
        );
        assert!(committed.edit_committed);
        assert_eq!(buffer, "x");

        // The panel validated `x` (say it is a reserved name) and keeps the
        // editor open by passing the same id and buffer again.
        let (_, kept) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.4,
            Vec::new(),
        );
        assert!(!kept.edit_committed);
        assert!(!kept.edit_cancelled);

        let (_, typed_out) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.5,
            typed("y"),
        );
        assert_eq!(
            buffer, "xy",
            "the editor must still be focused after the rejected commit"
        );
        assert!(!typed_out.edit_committed);
        assert!(!typed_out.edit_cancelled);
    }

    /// The inline editor is painted in the cell's label rect: centred under the
    /// icon in grid mode, left-aligned after the icon in list mode.
    #[test]
    fn the_inline_editor_sits_in_the_cell_label_rect() {
        let style = style();
        let items = ids(6);
        let labels = ["aa", "bb", "cc", "dd", "ee", "ff"];
        let describe = |id: usize| ItemSpec {
            label: labels[id],
            ..ItemSpec::default()
        };

        // Grid: the editor occupies the 16 px label band under the icon and is
        // centred in cell 1 (column pitch x 86..164, face 90..160, y 0..68;
        // label band y 52..68).
        let ctx = Context::default();
        let mut buffer = String::from("bb");
        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let (output, _) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.1,
            Vec::new(),
        );
        let (_, rect, _) = text_rect(&output, "bb");
        let cell = grid_cell(1, &style, 48.0);
        assert!(
            (rect.center().x - cell.center().x).abs() <= 1.0,
            "the grid editor is centred in the cell: {rect:?}"
        );
        let band_center = cell.top() + 48.0 + 4.0 + 8.0;
        assert!(
            rect.top() >= cell.top() + 48.0 + 4.0 && (rect.center().y - band_center).abs() <= 3.0,
            "the grid editor sits in the label band below the icon: {rect:?}"
        );

        // List: the editor starts after the 18 px icon and sits in row 1.
        let ctx = Context::default();
        let mut buffer = String::from("bb");
        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let (output, _) = draw_editing(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.1,
            Vec::new(),
        );
        let (_, rect, _) = text_rect(&output, "bb");
        assert!(
            (rect.left() - 34.0).abs() <= 2.0,
            "the list editor starts after the icon: {rect:?}"
        );
        assert!(
            rect.top() >= 20.0 && rect.bottom() <= 40.0,
            "the list editor sits in row 1: {rect:?}"
        );
    }

    /// The list mode uses the same editor contract in its own label rect: a
    /// typed character replaces the selected name and Enter commits it.
    #[test]
    fn list_mode_editing_commits_in_the_label_rect() {
        let ctx = Context::default();
        let style = style();
        let items = ids(3);
        let labels = ["alpha", "beta", "gamma"];
        let describe = |id: usize| ItemSpec {
            label: labels[id],
            suffix: Some("png"),
            ..ItemSpec::default()
        };
        let mut buffer = String::from("beta");

        let _ = draw(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw_editing(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.1,
            Vec::new(),
        );
        let (_, typed_out) = draw_editing(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.2,
            typed("x"),
        );
        assert_eq!(buffer, "x");
        assert!(!typed_out.edit_committed);

        let (_, out) = draw_editing(
            &ctx,
            &items,
            0.0,
            &style,
            &describe,
            1,
            &mut buffer,
            0.3,
            key(Key::Enter),
        );
        assert!(out.edit_committed);
        assert!(!out.edit_cancelled);
        assert_eq!(buffer, "x");
        assert_eq!(out.clicked, None);
    }

    /// The viewport of one painted text run: its painted galley rect and the
    /// clip rect that decides which part of it is actually visible.
    fn painted_text_rect_and_clip(output: &FullOutput, wanted: &str) -> Option<(Rect, Rect)> {
        output.shapes.iter().find_map(|clipped| {
            if let Shape::Text(text) = &clipped.shape
                && text.galley.text() == wanted
            {
                Some((
                    text.galley.rect.translate(text.pos.to_vec2()),
                    clipped.clip_rect,
                ))
            } else {
                None
            }
        })
    }

    #[test]
    fn grid_rename_scrolls_a_long_name_to_follow_the_caret() {
        let ctx = Context::default();
        let style = style();
        let items = ids(2);
        let long = "a very long label that will not fit in a cell";
        let describe = |id: usize| ItemSpec {
            label: if id == 0 { long } else { "ok" },
            ..ItemSpec::default()
        };
        let mut buffer = long.to_owned();
        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let _ = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0,
            &mut buffer,
            0.1,
            Vec::new(),
        );
        let (at_end, _) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0,
            &mut buffer,
            0.2,
            Vec::new(),
        );
        let (text_rect, clip) =
            painted_text_rect_and_clip(&at_end, long).expect("the editor's long text is painted");
        assert!(
            text_rect.width() > clip.width(),
            "precondition: the name is wider than the editor viewport: {text_rect:?} vs {clip:?}"
        );
        assert!(
            text_rect.right() <= clip.right() + 1.0 && text_rect.right() >= clip.right() - 1.5,
            "with the caret at the end, horizontal scrolling reveals the name's tail: {text_rect:?} vs {clip:?}"
        );
        assert!(
            text_rect.left() < clip.left(),
            "the text was scrolled: {text_rect:?} vs {clip:?}"
        );

        let _ = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0,
            &mut buffer,
            0.3,
            key(Key::Home),
        );
        let (at_home, _) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0,
            &mut buffer,
            0.4,
            Vec::new(),
        );
        let (text_rect, clip) = painted_text_rect_and_clip(&at_home, long)
            .expect("the editor's long text is still painted");
        assert!(
            text_rect.left() <= clip.left() + 1.5 && text_rect.left() >= clip.left() - 1.5,
            "with the caret back at the start, the name's beginning is in view: {text_rect:?} vs {clip:?}"
        );

        let _ = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0,
            &mut buffer,
            0.5,
            key(Key::End),
        );
        let (at_end, _) = draw_editing(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0,
            &mut buffer,
            0.6,
            Vec::new(),
        );
        let (text_rect, clip) = painted_text_rect_and_clip(&at_end, long)
            .expect("the editor's long text is still painted");
        assert!(
            text_rect.right() <= clip.right() + 1.0 && text_rect.right() >= clip.right() - 1.5,
            "moving the caret back to the end scrolls the name's tail into view: {text_rect:?} vs {clip:?}"
        );
    }

    /// Cells are mouse targets, not Tab stops: Tab leaves the grid (so the
    /// panel's shortcut guard releases) and Enter cannot accidentally activate a
    /// cell that focus parked on.
    #[test]
    fn tab_leaves_the_grid_instead_of_focusing_a_cell() {
        let ctx = Context::default();
        let style = style();
        let items = ids(4);
        let describe = |_id: usize| ItemSpec::default();
        let _ = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.0,
            Extras::default(),
            Vec::new(),
        );
        let (_, clicked) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.1,
            Extras::default(),
            click(pos2(47.0, 38.0)),
        );
        assert!(clicked.focused, "the click focuses the grid");

        let (_, after_tab) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.2,
            Extras::default(),
            key(Key::Tab),
        );
        assert!(!after_tab.focused, "Tab leaves the grid");
        let (_, after_enter) = draw(
            &ctx,
            &items,
            48.0,
            &style,
            &describe,
            0.3,
            Extras::default(),
            key(Key::Enter),
        );
        assert_eq!(
            after_enter.clicked, None,
            "no cell took focus, so Enter has nothing to activate"
        );
    }
}
