//! Row-edit lifecycle state shared by the Project panel and the embedded
//! Library Browser.
//!
//! Both browsers edit rows in place and both wait for a fresh snapshot before
//! opening the editor or revealing a renamed row. The types live here so the
//! Library Browser keeps using the Project panel's editing vocabulary rather
//! than its own parallel copies. They are transient panel state: closing the
//! tab forgets them.

use egui::Vec2;
use kairos_editor_core::project::{Node, RelPath};

/// Which of a browser's two panes an interaction belongs to: the folder tree
/// on the left or the content pane on the right.
///
/// A menu remembers the pane it was opened from so its command lands there, a
/// rename remembers where its editor is drawn, a pending create remembers where
/// the new row starts renaming, and a drag remembers which pane owns the
/// highlighted drop target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pane {
    Tree,
    Content,
}

/// The panel's half of the inline rename editor.
///
/// The widget owns the row geometry and the key handling (Enter or blur commit,
/// Escape cancel); this owns the target, the buffer and the message that keeps
/// the editor open when the name table rejects the text.
#[derive(Clone)]
pub(crate) struct RenameEdit {
    pub(crate) path: RelPath,
    pub(crate) buffer: String,
    pub(crate) error: Option<String>,
    /// Where the inline editor is drawn: the grid cell (content pane) or the
    /// tree row. A rename started in one pane must not open an editor in both.
    pub(crate) pane: Pane,
}

impl RenameEdit {
    /// The inline editor for one node.
    ///
    /// The buffer is the name the row/cell shows, not the entry's whole name: a
    /// file's extension is its type, shown in the suffix column, and must not
    /// be editable through a rename. The suffix is put back when the commit
    /// becomes an action. The tree and the content pane edit the same text now,
    /// so a file cannot be renamed one way in the grid and another way in the
    /// tree.
    pub(crate) fn for_node(node: &Node, pane: Pane) -> Self {
        let buffer = super::rows::display_name(node.name(), node.is_folder()).to_owned();
        Self {
            path: node.path.clone(),
            buffer,
            error: None,
            pane,
        }
    }
}

/// A create whose result should start renaming as soon as its row appears (T8).
///
/// The wait is bounded by the protocol, not by a clock: a create that failed
/// (folder gone, the OS refused) never produces a row, but its completion asks
/// for the same rescan a successful one does, so the walk that lands without the
/// row is what ends the wait. Nothing is counted per frame, which is what keeps
/// the gesture independent of the display's refresh rate.
#[derive(Clone)]
pub(crate) struct PendingCreate {
    pub(crate) path: RelPath,
    /// The scan request in flight when the create was asked for. Only a request
    /// made after this one can carry the created row: a walk that was already
    /// running may have read the directory before the entry existed.
    pub(crate) generation: u64,
    /// Which pane the create came from: the new row starts renaming in the same
    /// pane (grid cell or tree row).
    pub(crate) pane: Pane,
}

/// The delete confirmation dialog and where its title strip has been dragged.
///
/// The offset is the caller's (a dialog position is view state): opening the
/// dialog again starts at the screen centre rather than at the last drag.
pub(crate) struct DeleteDialog {
    pub(crate) paths: Vec<RelPath>,
    pub(crate) offset: Vec2,
}
