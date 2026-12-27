//! Shared drag/move session for the Project panel and the Library Browser.
//!
//! Both surfaces use the same tree and content widgets, so the payload rules,
//! cross-pane drop resolution, move planning, blocked-name dialog and OS
//! drag-out preview are one implementation here. Panels only map the returned
//! [`DragAdvance`] to their own action outbox or local state.

use std::path::{Path, PathBuf};

use egui::{CornerRadius, Pos2, Rect, Sense, Ui, Vec2, vec2};
use kairos_editor_core::project::{
    MovePlan, MoveRefusal, NodeId, ProjectState, ProjectTree, RelPath, accepts_drop, plan_move,
};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::modal::{Modal, ModalButton, ModalRole};
use kairos_editor_widgets::tree::TreeOutput;
use kairos_editor_widgets::ui_image;

use crate::frame::Frame;

use super::content::ContentOutput;
use super::row_edit::Pane;
use super::rows;
use super::style::ProjectStyle;

/// A drag in flight: the entries being moved, the pointer and the directory
/// the pointer would drop them into (validated against the tree).
pub(crate) struct DragMove {
    pub(crate) sources: Vec<RelPath>,
    pub(crate) pos: Pos2,
    pub(crate) target: Option<RelPath>,
    pub(crate) target_pane: Option<Pane>,
    /// What the ghost shows: the single entry's display name, or the count.
    pub(crate) label: String,
}

/// The move-blocked dialog: the drag ended on a directory that already has an
/// entry with one of the dragged names, so nothing moves.
pub(crate) struct MoveBlockedDialog {
    pub(crate) path: RelPath,
    pub(crate) target: RelPath,
    pub(crate) offset: Vec2,
}

/// The drag fields of one pane's widget output, without the widget's concrete
/// output type.
#[derive(Clone, Copy, Default)]
pub(crate) struct PaneDrag {
    pub(crate) drag_started: Option<NodeId>,
    pub(crate) drop_target: Option<NodeId>,
    pub(crate) drag_stopped: bool,
}

impl PaneDrag {
    pub(crate) fn from_tree(output: &TreeOutput<NodeId>) -> Self {
        Self {
            drag_started: output.drag_started,
            drop_target: output.drop_target,
            drag_stopped: output.drag_stopped,
        }
    }

    pub(crate) fn from_content(output: &ContentOutput) -> Self {
        Self {
            drag_started: output.drag_started,
            drop_target: output.drop_target,
            drag_stopped: output.drag_stopped,
        }
    }
}

/// What one drag pass completed: one gesture can produce at most one of these.
pub(crate) enum DragAdvance {
    None,
    /// A validated move (normalized sources and destination).
    Move {
        paths: Vec<RelPath>,
        target: RelPath,
    },
    /// A name collision in the target: show the blocking dialog, move nothing.
    Blocked {
        path: RelPath,
        target: RelPath,
    },
    /// The pointer left the window: hand the paths to the OS.
    DragOut {
        paths: Vec<RelPath>,
        preview_icon: Option<PathBuf>,
    },
}

/// Advance the drag session for one pass over both panes.
///
/// `icon_root` is the directory the skin icon paths are resolved against (the
/// editor project root for both panels, never the Library content root).
pub(crate) fn advance(
    ui: &Ui,
    project: &ProjectState,
    style: &ProjectStyle,
    icon_root: &Path,
    tree: PaneDrag,
    content: PaneDrag,
    drag: &mut Option<DragMove>,
) -> DragAdvance {
    // The widget that owns the drag may not be drawn this pass (the content
    // list went empty under the gesture) or the release may have landed outside
    // every widget. If the button is up and neither pane reported a drag end,
    // abandon the payload: a stale ghost must not revive and turn the next
    // release into a move.
    if !ui.input(|input| input.pointer.primary_down())
        && drag.is_some()
        && !tree.drag_stopped
        && !content.drag_stopped
    {
        *drag = None;
    }

    if let Some(id) = tree.drag_started.or(content.drag_started) {
        *drag = begin_drag(ui, project, id);
    }

    // The pointer left the editor window while the drag was in flight: egui's
    // `hover_pos` goes away with the CursorLeft event, while `interact_pos`
    // still carries the last inside position for that frame. A CursorMoved can
    // trail the CursorLeft and carry an outside position instead (winit sends
    // both while a button is held), so a hover position outside the window's
    // content rect counts as left too. This is no longer a move within the
    // browser — hand the entries to the OS so another application can take the
    // drop. The panel's drag ends with that hand-off so the widget's leftover
    // session cannot later turn an unrelated release into a move.
    let window_rect = ui.ctx().content_rect();
    let pointer_left = ui.input(|input| match input.pointer.hover_pos() {
        None => true,
        Some(pos) => !window_rect.contains(pos),
    });
    let mut drag_out = None;

    if let Some(state) = drag.as_mut() {
        if pointer_left {
            drag_out = Some(state.sources.clone());
        } else {
            if let Some(pos) = pointer_position(ui) {
                state.pos = pos;
            }
            // The release frame reports where the drag ended, so it has to be
            // resolved as well: otherwise the move would use the target the
            // pointer was over one frame earlier. Both widgets report
            // drop_target only while a drag is in flight (their own, or one the
            // panel told them is active), so the pointer's pane is the one that
            // supplies a target. A content cell is a target only if it is a
            // folder; a tree row resolves to its nearest folder.
            let content_target = content
                .drop_target
                .and_then(|id| content_drop_directory(&project.tree, &state.sources, id))
                .map(|path| (path, Pane::Content));
            let tree_target = tree
                .drop_target
                .and_then(|id| drop_directory(&project.tree, &state.sources, id))
                .map(|path| (path, Pane::Tree));
            let target = content_target.or(tree_target);
            state.target = target.as_ref().map(|(path, _)| path.clone());
            state.target_pane = target.map(|(_, pane)| pane);
        }
    }

    if let Some(paths) = drag_out {
        let preview_icon = preview_icon(project, style, icon_root, &paths);
        *drag = None;
        return DragAdvance::DragOut {
            paths,
            preview_icon,
        };
    }

    if (tree.drag_stopped || content.drag_stopped)
        && let Some(state) = drag.take()
        && let Some(target) = state.target
    {
        match plan_move(&project.tree, &state.sources, &target) {
            MovePlan::Ready(plan) => {
                let (paths, target) = plan.into_parts();
                return DragAdvance::Move { paths, target };
            }
            // A name that already exists in the target is a blocking dialog,
            // not a half-done move. A stale snapshot only makes this check
            // stricter; the reducer plans again before it asks the host.
            MovePlan::Refused(MoveRefusal::NameTaken(path)) => {
                return DragAdvance::Blocked { path, target };
            }
            MovePlan::NoChange | MovePlan::Refused(MoveRefusal::IntoItself(_)) => {}
        }
    }
    DragAdvance::None
}

/// The icon file a native drag of `sources` follows the cursor with: the icon
/// the tree row / content cell draws for the payload.
///
/// One entry uses its own icon — the folder icon, the family's type icon, or
/// the generic file icon when the family has no artwork. Several entries use
/// the generic file icon. Thumbnails are not used: a native drag preview needs
/// a file the OS drag session can load, not a decoded GPU texture.
pub(crate) fn preview_icon(
    project: &ProjectState,
    style: &ProjectStyle,
    icon_root: &Path,
    sources: &[RelPath],
) -> Option<PathBuf> {
    let [only] = sources else {
        return Some(icon_root.join(&style.icons.file));
    };
    let node = project.tree.get(only)?;
    if node.is_folder() {
        return Some(icon_root.join(&style.icons.folder));
    }
    let icon = match project.file_types.icon(node.name()) {
        Some(icon) => format!("{}/{}", style.type_icon_root, icon),
        None => style.icons.file.clone(),
    };
    Some(icon_root.join(icon))
}

/// Capture the payload of a drag that just started on `id`, from either pane.
///
/// A selected source drags the whole selection (top-level entries only); an
/// unselected source drags just itself. The label is the one entry's display
/// name — the same stem the row/cell shows — or `N items` for a multi-selection.
fn begin_drag(ui: &Ui, project: &ProjectState, id: NodeId) -> Option<DragMove> {
    let node = project.tree.node(id)?;
    let sources = if project.view.selection.contains(&node.path) {
        let selected: Vec<RelPath> = project.view.selection.iter().cloned().collect();
        project.tree.top_level_paths(&selected)
    } else {
        vec![node.path.clone()]
    };
    let label = match sources.as_slice() {
        [only] => project
            .tree
            .get(only)
            .map(|node| rows::display_name(node.name(), node.is_folder()).to_owned())
            .unwrap_or_else(|| only.name().to_owned()),
        sources => format!("{} items", sources.len()),
    };
    Some(DragMove {
        sources,
        pos: pointer_position(ui).unwrap_or_else(|| ui.max_rect().center()),
        target: None,
        target_pane: None,
        label,
    })
}

/// The pointer position in screen points while a drag is in flight.
fn pointer_position(ui: &Ui) -> Option<Pos2> {
    ui.input(|input| input.pointer.interact_pos())
}

/// The directory a drag would drop into, when the drop is a real move.
///
/// The target is the **nearest folder owning the hovered row**, not the row
/// itself: pointing at a child of an expanded folder drops into that folder.
/// Rejected here, before anything is highlighted: no folder above the row, the
/// dragged entry itself or a descendant of one, and the directory every entry
/// already lives in.
fn drop_directory(tree: &ProjectTree, sources: &[RelPath], hovered: NodeId) -> Option<RelPath> {
    let mut cursor = Some(hovered);
    while let Some(id) = cursor {
        let node = tree.node(id)?;
        if node.is_folder() {
            return drop_into_folder(tree, sources, node);
        }
        cursor = node.parent;
    }
    None
}

/// The folder a content cell accepts a drop into, or `None`.
///
/// Unlike a tree row, a content cell is its own folder or nothing: pointing at
/// a file does not mean "its parent directory" here, because in the normal
/// directory view that parent is the folder every dragged entry already lives
/// in. In search results the same rule keeps a file from becoming a surprise
/// drop target for its parent folder.
fn content_drop_directory(
    tree: &ProjectTree,
    sources: &[RelPath],
    hovered: NodeId,
) -> Option<RelPath> {
    let node = tree.node(hovered)?;
    if node.is_folder() {
        drop_into_folder(tree, sources, node)
    } else {
        None
    }
}

/// Whether the hovered folder should be highlighted for this drag.
///
/// A name collision still highlights: the blocking dialog belongs to the
/// release, not to the hover. Self-nesting and an all-in-place selection are
/// not move gestures at all, so they do not highlight and never open a dialog.
fn drop_into_folder(
    tree: &ProjectTree,
    sources: &[RelPath],
    folder: &kairos_editor_core::project::Node,
) -> Option<RelPath> {
    if accepts_drop(tree, sources, &folder.path) {
        Some(folder.path.clone())
    } else {
        None
    }
}

/// What the drag ghost draws in its icon slot.
enum GhostIcon {
    /// The asset's own preview (a texture row, when the host decoded it).
    Texture(egui::TextureId),
    /// A skin icon file (a type icon, the folder, or the generic file icon).
    File(String),
}

/// Draw the drag ghost: one row-like line with the entry's icon and its name,
/// or the number of entries.
pub(crate) fn drag_ghost(
    ui: &Ui,
    frame: &Frame,
    project: &ProjectState,
    style: &ProjectStyle,
    drag: &DragMove,
) {
    let icon = ghost_icon(ui.ctx(), frame, project, style, drag);
    let label = egui::RichText::new(drag.label.clone())
        .size(style.row_text_size)
        .color(style.toolbar_text.to_egui());
    egui::Area::new(egui::Id::unique("browser-drag-ghost"))
        .order(egui::Order::Tooltip)
        .fixed_pos(drag.pos + vec2(12.0, 8.0))
        .interactable(false)
        .show(ui.ctx(), |ui| {
            // A cap, so a long name truncates instead of stretching the ghost
            // across the panel.
            ui.set_max_width(240.0);
            egui::Frame::NONE
                .fill(style.header_bg.to_egui())
                .stroke(egui::Stroke::new(
                    style.separator_width,
                    style.separator.to_egui(),
                ))
                .corner_radius(CornerRadius::same(3))
                .inner_margin(egui::Margin::symmetric(6, 2))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                        match &icon {
                            GhostIcon::Texture(texture) => {
                                ui.painter().image(
                                    *texture,
                                    rect,
                                    Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0)),
                                    egui::Color32::WHITE,
                                );
                            }
                            GhostIcon::File(path) => {
                                ui_image::paint(ui, rect, path, egui::Color32::WHITE);
                            }
                        }
                        ui.add(egui::Label::new(label).truncate());
                    });
                });
        });
}

/// The icon the ghost shows for the dragged payload.
fn ghost_icon(
    ctx: &egui::Context,
    frame: &Frame,
    project: &ProjectState,
    style: &ProjectStyle,
    drag: &DragMove,
) -> GhostIcon {
    let generic = || GhostIcon::File(style.icons.file.clone());
    let [only] = drag.sources.as_slice() else {
        return generic();
    };
    let Some(node) = project.tree.get(only) else {
        return generic();
    };
    if node.is_folder() {
        return GhostIcon::File(style.icons.folder.clone());
    }
    let Some(kind) = project.file_types.lookup(node.name()) else {
        return generic();
    };
    if kind.thumbnail {
        let root = project.root.to_string_lossy();
        if let Some(texture) = frame.host.project_thumbnail(ctx, &root, only.as_str()) {
            return GhostIcon::Texture(texture);
        }
    }
    if !kind.icon.is_empty() {
        return GhostIcon::File(format!("{}/{}", style.type_icon_root, kind.icon));
    }
    generic()
}

/// The move-blocked dialog: inform, do not move, leave the tree alone.
pub(crate) fn move_blocked_dialog(
    ui: &mut Ui,
    frame: &Frame,
    salt: &str,
    move_blocked: &mut Option<MoveBlockedDialog>,
) {
    const BUTTONS: [ModalButton<'static>; 1] = [ModalButton::new("OK", ModalRole::Default)];
    let Some(dialog) = move_blocked.as_mut() else {
        return;
    };
    let body = format!(
        "\"{}\" already exists in \"{}\". Nothing was moved.",
        dialog.path.name(),
        dialog.target.name()
    );
    let style = frame.modal_style();
    let choice = Modal::new(salt, "Cannot Move", &body)
        .buttons(&BUTTONS)
        .show_draggable(ui, &style, &mut dialog.offset);
    if choice.is_some() {
        *move_blocked = None;
    }
}
