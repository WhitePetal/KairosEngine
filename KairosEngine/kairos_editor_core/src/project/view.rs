//! The user's intent over the tree: what is expanded, which directory is
//! active, what is selected, how rows are ordered, and how large the content
//! pane's icons are.
//!
//! This is runtime state: the panel session is **not** persisted (D13 — M4
//! persists the editor layout instead; expanded/selected/scroll detail is low
//! value per byte). It is the half of the panel's state that survives closing
//! the tab. Per-frame view state — search text, rename buffer, drag paths,
//! scroll position — belongs to the panel instance, because `PanelHost::sync`
//! drops a closed panel and everything it holds.

use std::collections::BTreeSet;

use super::RelPath;

/// The content icon size at the bottom of its slider: a one-column list.
///
/// The content pane has two presentations keyed by this one number: exactly
/// zero is the compact list (one element per row), and anything in the grid
/// range draws icon + name cells. A list is not a "tiny grid": keeping the two
/// apart by an exact value means the slider's left end snaps to a definite
/// mode (`CONTENT_ICON_LIST`) rather than to an icon size small enough to look
/// like a list by accident.
pub const CONTENT_ICON_LIST: f32 = 0.0;
/// The smallest grid icon edge. The slider's first non-zero stop lands here so
/// a grid never gets smaller than its name can stay readable beside it.
pub const CONTENT_ICON_MIN_GRID: f32 = 24.0;
/// The largest grid icon edge the slider can reach.
pub const CONTENT_ICON_MAX: f32 = 96.0;
/// The icon edge a fresh view starts with (and a double-click on the slider
/// restores).
pub const CONTENT_ICON_DEFAULT: f32 = 48.0;

/// Row ordering. v1 only sorts by name (directories first is the tree's own
/// rule, not a sort key).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    #[default]
    Name,
}

/// How a [`ProjectAction::Select`](super::ProjectAction::Select) changes the
/// selection.
///
/// The three are the desktop list conventions: a click replaces, Ctrl+click
/// toggles one entry, Shift+click extends from an anchor over the rows the user
/// can actually see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectMode {
    /// The clicked paths become the selection.
    Replace,
    /// Each path flips its own membership; the rest of the selection survives.
    Toggle,
    /// `[anchor, focus]`: every visible row between the two, inclusive.
    Range,
}

/// The user's view intent over the project tree. Runtime-only: not persisted
/// (D13; M4 persists the editor layout, and `tree_split` rides along there).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectView {
    /// Folders the user opened. Files never appear here.
    pub expanded: BTreeSet<RelPath>,
    /// The directory the breadcrumb and the right-hand pane show: the selected
    /// folder, or the parent of the selected file. `Navigate` sets it to the
    /// folder it opens; `Select` sets it to the clicked item's directory, so a
    /// single click moves the content pane (M2 acceptance fix).
    pub active: Option<RelPath>,
    /// Projected rows for rendering and gesture planning. Only the selection
    /// reducer commits editor targets. Standalone library browsers use local rows.
    pub selection: BTreeSet<RelPath>,
    /// The row a selection gesture extends from: the last row clicked or
    /// toggled, or the row a reveal selected.
    ///
    /// Shift+click and Shift+arrow select the visible span between this path and
    /// the focus, so the anchor belongs next to the selection, not to the panel:
    /// a panel that reopens (or a scan that rebuilds every row) must extend from
    /// the row the user last touched. `settle` prunes it with the selection and
    /// `rewrite_prefixes` remaps it across a rename or a move.
    pub anchor: Option<RelPath>,
    pub sort: SortKey,
    /// Draw dot files and companion sidecars (`.meta`). They are in the tree;
    /// this only decides whether they are drawn (M2/M5).
    pub show_hidden: bool,
    /// Whether the Project panel's search also includes matching entries from
    /// the bound Asset Libraries (on by default). Runtime-only view intent like
    /// [`Self::show_hidden`]: the toolbar button keeps its state when the
    /// search is cleared and when the panel is closed and reopened, while the
    /// value itself is not written to disk (D13). It only affects results while
    /// the search has an effective term.
    pub include_libraries: bool,
    /// Left column's fraction of the panel's width (D1: the splitter exists
    /// from the first day because the right pane is part of the layout). The
    /// splitter clamps it to `0.15..=0.6`; the default matches the design.
    pub tree_split: f32,
    /// The content pane's icon edge in pixels: [`CONTENT_ICON_LIST`] draws the
    /// one-column list, [`CONTENT_ICON_MIN_GRID`]`..=`[`CONTENT_ICON_MAX`] the
    /// icon + name grid, and [`CONTENT_ICON_DEFAULT`] is where a fresh view
    /// starts. Like `tree_split` this is view intent rather than panel-instance
    /// scratch — closing and reopening the tab must keep the size the user
    /// chose — but it is runtime-only and is not written to disk (D13).
    ///
    /// Written by [`ProjectAction::SetContentIconSize`](super::ProjectAction::SetContentIconSize),
    /// which owns the clamping: a stored value is always either exactly
    /// [`CONTENT_ICON_LIST`] or inside the grid range.
    pub content_icon_size: f32,
}

impl Default for ProjectView {
    fn default() -> Self {
        Self {
            expanded: BTreeSet::new(),
            active: None,
            selection: BTreeSet::new(),
            anchor: None,
            sort: SortKey::Name,
            show_hidden: false,
            include_libraries: true,
            tree_split: 0.28,
            content_icon_size: CONTENT_ICON_DEFAULT,
        }
    }
}
