//! The embedded, Project-panel-shaped browser for one Asset Library.
//!
//! It browses the **content root** (the same paths the scan/index use), not
//! the library's manifest/index/icon. The library snapshot is the data source:
//! the tree is a pure projection of `snapshot.files` + `snapshot.directories`,
//! and search runs through the Project panel's own query engine over that
//! tree. A local library is editable: file operations leave through [`UiOut`]
//! as Asset Libraries actions, and this module never touches the file system.
//! A Git library is browsed read-only from its metadata snapshot; content is
//! not fetched while browsing, so open, reveal, tag writing, create, rename,
//! delete, move and drag-out are not offered.
//!
//! The view state is deliberately local to the Asset Libraries panel, like the
//! manager's selected library: closing the tab forgets it. A successful
//! create/rename/delete is answered by a fresh `LibrarySnapshot`; the browser
//! then replaces the synthetic tree and prunes selection/active/expanded paths
//! that no longer exist.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use egui::{Color32, CornerRadius, Pos2, Stroke, StrokeKind, Ui, UiBuilder, Vec2, pos2};
use kairos_editor_asset_library::{
    LibraryId, LibraryPath, LibraryRevision, LibrarySnapshot, LibrarySource,
};
use kairos_editor_core::project::search::SearchScope;
use kairos_editor_core::project::{
    FileName, Node, NodeKind, ProjectState, ProjectTree, ProjectView, RelPath, ScanEntry, TagIndex,
};
use kairos_editor_core::{
    Action, AssetLibrariesAction, ExternalLaunchersState, LibraryBindingState,
};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::menu;
use kairos_editor_widgets::modal::{Modal, ModalButton, ModalChoice, ModalRole};
use kairos_editor_widgets::tree::{TreeOutput, TreeView};

use crate::frame::{Frame, UiOut};
use crate::panels::project::browser_drag::{self, DragAdvance, DragMove, MoveBlockedDialog};
use crate::panels::project::browser_keyboard;
use crate::panels::project::browser_menu::{
    self, BrowserMenuCapabilities, BrowserMenuCommand, BrowserMenuTargets,
};
use crate::panels::project::browser_shell::{self, BrowserLayout};
use crate::panels::project::browser_zoom::{ZoomControl, ZoomSink, zoom_slider_rect};
use crate::panels::project::content::{self, ContentOutput, SearchScopeTab};
use crate::panels::project::rows::{self, Icons, ProjectRows};
use crate::panels::project::selection::{SelectGesture, active_directory};
use crate::panels::project::style::ProjectStyle;
use crate::panels::project::tag_menu::{self, TagMenuState};
use crate::panels::project::toolbar;
use crate::panels::project::{
    ContentState, DeleteDialog, LocateSink, Pane, PendingCreate, RenameEdit, SearchSession,
};

use super::style::AssetLibrariesPanelStyle;

const DELETE_BUTTONS: [ModalButton<'static>; 2] = [
    ModalButton::new("Cancel", ModalRole::Default),
    ModalButton::new("Delete", ModalRole::Danger),
];

/// The status-bar explanation for a file action that would need downloaded
/// content in a read-only remote browser.
const REMOTE_CONTENT_NOT_CACHED: &str =
    "Remote file content is not cached; only the metadata index is available.";

/// The status-bar explanation for a write command attempted on a Git library.
const GIT_LIBRARY_READ_ONLY: &str = "This Git library is read-only.";

const SEARCH_SCOPES: [SearchScopeTab; 2] = [
    SearchScopeTab {
        scope: SearchScope::All,
        label: "Whole library",
        tooltip: "Search every directory in this library",
    },
    SearchScopeTab {
        scope: SearchScope::SelectedFolder,
        label: "Selected folder",
        tooltip: "Search the folder of the selected item (the active folder)",
    },
];

struct BrowserMenu {
    path: RelPath,
    pos: Pos2,
    open: bool,
    pane: Pane,
    background: bool,
}

/// Library Browser adapter for the shared search session: locating applies
/// `ProjectState::locate` directly to the synthetic local model.
struct ModelLocator<'a>(&'a mut ProjectState);

impl LocateSink for ModelLocator<'_> {
    fn project(&self) -> &ProjectState {
        self.0
    }

    fn locate(&mut self, path: &RelPath) {
        self.0.locate(path);
    }
}

/// Library Browser adapter for the shared zoom slider: commits land directly
/// on the synthetic local view.
struct ModelZoomSink<'a>(&'a mut ProjectState);

impl ZoomSink for ModelZoomSink<'_> {
    fn current_icon_size(&self) -> f32 {
        self.0.view.content_icon_size
    }

    fn set_icon_size(&mut self, size: f32) {
        self.0.view.content_icon_size = size;
    }
}

/// Apply one shared keyboard outcome to the Library Browser's local model and
/// edit dialogs.
fn apply_key_outcome_browser(
    model: &mut ProjectState,
    library: LibraryId,
    outcome: browser_keyboard::BrowserKeyOutcome,
    read_only: bool,
    rename: &mut Option<RenameEdit>,
    delete_confirm: &mut Option<DeleteDialog>,
    status_error: &mut Option<String>,
    out: &mut UiOut,
) {
    let browser_keyboard::BrowserKeyOutcome {
        selection,
        toggle_folder,
        navigate,
        open_file,
        rename: rename_intent,
        delete,
    } = outcome;
    if let Some(selection) = selection {
        SelectGesture::from_paths(selection.pane, selection.paths, selection.mode).apply(model);
        *status_error = None;
    }
    if let Some(path) = toggle_folder {
        model.toggle_folder(&path);
    }
    if let Some(path) = navigate {
        model.navigate(&path);
        *status_error = None;
    }
    if let Some(path) = open_file {
        *status_error = None;
        if read_only {
            *status_error = Some(String::from(REMOTE_CONTENT_NOT_CACHED));
        } else {
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::OpenRequested { library, path },
            ));
        }
    }
    if let Some(intent) = rename_intent
        && let Some(node) = model.tree.get(&intent.path)
    {
        if read_only {
            *status_error = Some(String::from(GIT_LIBRARY_READ_ONLY));
        } else {
            *rename = Some(RenameEdit::for_node(node, intent.pane));
        }
    }
    if let Some(paths) = delete {
        if read_only {
            *status_error = Some(String::from(GIT_LIBRARY_READ_ONLY));
        } else {
            *delete_confirm = Some(DeleteDialog {
                paths,
                offset: Vec2::ZERO,
            });
        }
    }
}

/// A renamed row to reveal once the replacement path appears in a fresh
/// snapshot.
///
/// The Library Browser has no core-side path rewrite for its embedded tree, so
/// after the host answers `AssetLibrariesAction::RenameEntryRequested` it
/// remembers the new path and scan generation locally. The Project panel's
/// equivalent lives in core's `ScanState::focus_after_scan`, so this type has
/// no shared counterpart to move into.
#[derive(Clone)]
struct PendingReveal {
    path: RelPath,
    /// The generation assigned to the scan the rename asked for.
    generation: u64,
}

/// Destinations of a move waiting for the replacement snapshot. Mirrors the
/// Project panel's core-side selection rewrite and focus reveal: the moved
/// entries stay selected and the destination folder becomes active.
#[derive(Clone)]
struct PendingMove {
    paths: Vec<RelPath>,
    target: RelPath,
    generation: u64,
}

enum BrowserCommand {
    Create(toolbar::CreateChoice),
}

/// One embedded library browser, kept alive with the Asset Libraries panel.
pub(crate) struct LibraryBrowser {
    active: Option<LibraryId>,
    /// True for a Git binding: the snapshot is browsable, but its file contents
    /// are not local, so every mutating or content-opening command is omitted.
    read_only: bool,
    /// A synthetic ProjectState so the Project panel's pure tree/search/row
    /// projections can be reused without exposing any project action or tree.
    model: ProjectState,
    revision: Option<LibraryRevision>,
    directories: Vec<LibraryPath>,
    rows: ProjectRows,
    content: ContentState,
    search: SearchSession,
    tag_menu: TagMenuState,
    menu: Option<BrowserMenu>,
    rename: Option<RenameEdit>,
    pending_create: Option<PendingCreate>,
    pending_reveal: Option<PendingReveal>,
    pending_move: Option<PendingMove>,
    delete_confirm: Option<DeleteDialog>,
    drag: Option<DragMove>,
    move_blocked: Option<MoveBlockedDialog>,
    tree_focused: bool,
    content_focused: bool,
    content_columns: usize,
    zoom: ZoomControl,
    split_drag: Option<f32>,
    status_error: Option<String>,
}

impl Default for LibraryBrowser {
    fn default() -> Self {
        Self {
            active: None,
            read_only: false,
            model: ProjectState::default(),
            revision: None,
            directories: Vec::new(),
            rows: ProjectRows::default(),
            content: ContentState::default(),
            search: SearchSession::new(SearchScope::All),
            tag_menu: TagMenuState::default(),
            menu: None,
            rename: None,
            pending_create: None,
            pending_reveal: None,
            pending_move: None,
            delete_confirm: None,
            drag: None,
            move_blocked: None,
            tree_focused: false,
            content_focused: false,
            content_columns: 1,
            zoom: ZoomControl::default(),
            split_drag: None,
            status_error: None,
        }
    }
}

impl LibraryBrowser {
    fn reset(
        &mut self,
        library: LibraryId,
        snapshot: &LibrarySnapshot,
        root: PathBuf,
        read_only: bool,
    ) {
        let mut model = ProjectState::at(root);
        model.name = snapshot.manifest.name.clone();
        self.active = Some(library);
        self.read_only = read_only;
        self.model = model;
        self.revision = None;
        self.directories.clear();
        self.rows = ProjectRows::default();
        self.content = ContentState::default();
        self.search.reset(SearchScope::All);
        self.tag_menu.reset();
        self.menu = None;
        self.rename = None;
        self.pending_create = None;
        self.pending_reveal = None;
        self.pending_move = None;
        self.delete_confirm = None;
        self.drag = None;
        self.move_blocked = None;
        self.tree_focused = false;
        self.content_focused = false;
        self.content_columns = 1;
        self.zoom.reset();
        self.split_drag = None;
        self.status_error = None;
    }

    /// Make the browser's synthetic ProjectState match this library binding.
    ///
    /// Returns `false` when the selected binding has no snapshot: the caller
    /// then keeps showing the manager's own detail area.
    fn prepare(
        &mut self,
        row: &LibraryBindingState,
        file_types: kairos_editor_core::project::FileTypeRegistry,
        project_root: &Path,
    ) -> bool {
        let Some(snapshot) = row.snapshot.as_ref() else {
            return false;
        };
        let (content_root, read_only) = match &row.binding.source {
            LibrarySource::Local { path } => {
                let library_root = if path.is_absolute() {
                    path.clone()
                } else {
                    project_root.join(path)
                };
                (
                    library_root.join(snapshot.manifest.content_root.as_path()),
                    false,
                )
            }
            // A Git library has no local content root while browsing. The
            // synthetic model only projects the metadata snapshot; every path
            // that would read this root is disabled by `read_only`.
            LibrarySource::Git { .. } => (PathBuf::new(), true),
        };

        if self.active != Some(row.binding.id) || self.read_only != read_only {
            self.reset(row.binding.id, snapshot, content_root.clone(), read_only);
        } else {
            self.model.root = content_root;
            self.model.name.clone_from(&snapshot.manifest.name);
        }
        self.model.file_types = file_types;

        let changed = self.revision.as_ref() != Some(&snapshot.revision)
            || self.directories != snapshot.directories;
        if changed {
            let entries = snapshot_entries(snapshot);
            // Keep the same ProjectTree object: assemble bumps its revision,
            // which invalidates the row/content caches even when a new
            // snapshot has the same number of nodes.
            self.model.tree.assemble(&entries, &[], false);
            self.model.tags.index = snapshot_tag_index(snapshot);
            self.model.tags.ready = true;
            self.prune_view();
            self.revision = Some(snapshot.revision.clone());
            self.directories.clone_from(&snapshot.directories);
        }

        self.advance_pending(row);
        true
    }

    fn prune_view(&mut self) {
        let tree = &self.model.tree;
        let view = &mut self.model.view;
        view.expanded
            .retain(|path| tree.get(path).is_some_and(Node::is_folder));
        view.selection.retain(|path| tree.get(path).is_some());
        if view
            .anchor
            .as_ref()
            .is_some_and(|anchor| !view.selection.contains(anchor))
        {
            view.anchor = view.selection.iter().next().cloned();
        }
        if let Some(mut candidate) = view.active.clone() {
            loop {
                if tree.get(&candidate).is_some_and(Node::is_folder) {
                    view.active = if candidate.is_root() {
                        None
                    } else {
                        Some(candidate)
                    };
                    break;
                }
                match candidate.parent() {
                    Some(parent) => candidate = parent,
                    None => {
                        view.active = None;
                        break;
                    }
                }
            }
        }
        // A row can vanish under an inline editor (for example, an external
        // change followed by Refresh). The widget stops drawing an editor for a
        // path it can no longer find, so keeping this `Some` would leave the
        // browser permanently in its modal-owner state (Ctrl+F and Escape
        // blocked) with no editor on screen. Close the orphaned edit with the
        // row.
        if self
            .rename
            .as_ref()
            .is_some_and(|edit| self.model.tree.find(&edit.path).is_none())
        {
            self.rename = None;
        }
    }

    fn advance_pending(&mut self, row: &LibraryBindingState) {
        if self.rename.is_none()
            && let Some(pending) = self.pending_create.clone()
        {
            if let Some(node) = self.model.tree.get(&pending.path) {
                let name = node.name().to_owned();
                let is_folder = node.is_folder();
                let parent = pending.path.parent().unwrap_or_default();
                self.model.view.selection.clear();
                self.model.view.selection.insert(pending.path.clone());
                self.model.view.anchor = Some(pending.path.clone());
                self.model.view.active = if parent.is_root() {
                    None
                } else {
                    Some(parent.clone())
                };
                let mut ancestor = Some(parent);
                while let Some(path) = ancestor {
                    if !path.is_root() {
                        self.model.view.expanded.insert(path.clone());
                    }
                    ancestor = path.parent();
                }
                self.rename = Some(RenameEdit {
                    path: pending.path.clone(),
                    buffer: rows::display_name(&name, is_folder).to_owned(),
                    error: None,
                    pane: pending.pane,
                });
                self.search.reveal_now(pending.path.clone());
                self.pending_create = None;
            } else if !row.scanning && row.generation > pending.generation {
                self.pending_create = None;
            }
        }

        if let Some(pending) = self.pending_reveal.clone() {
            if self.model.tree.get(&pending.path).is_some() {
                let parent = pending.path.parent().unwrap_or_default();
                self.model.view.selection.clear();
                self.model.view.selection.insert(pending.path.clone());
                self.model.view.anchor = Some(pending.path.clone());
                self.model.view.active = if parent.is_root() { None } else { Some(parent) };
                let mut ancestor = Some(pending.path.parent().unwrap_or_default());
                while let Some(path) = ancestor {
                    if !path.is_root() {
                        self.model.view.expanded.insert(path.clone());
                    }
                    ancestor = path.parent();
                }
                self.search.reveal_now(pending.path.clone());
                self.pending_reveal = None;
            } else if !row.scanning && row.generation > pending.generation {
                self.pending_reveal = None;
            }
        }

        if let Some(pending) = self.pending_move.clone() {
            if !pending.paths.is_empty()
                && pending
                    .paths
                    .iter()
                    .all(|path| self.model.tree.get(path).is_some())
            {
                self.model.view.selection = pending.paths.iter().cloned().collect();
                self.model.view.anchor = pending.paths.last().cloned();
                self.model.view.active = if pending.target.is_root() {
                    None
                } else {
                    Some(pending.target.clone())
                };
                let mut ancestor = Some(pending.target.clone());
                while let Some(path) = ancestor {
                    if !path.is_root() {
                        self.model.view.expanded.insert(path.clone());
                    }
                    ancestor = path.parent();
                }
                if let Some(last) = pending.paths.last() {
                    self.search.reveal_now(last.clone());
                }
                self.pending_move = None;
            } else if !row.scanning && row.generation > pending.generation {
                self.pending_move = None;
            }
        }
    }

    /// Draw the browser in the rectangle left over below the manager's detail
    /// header. It consumes all remaining height: the tree and content grid
    /// scroll themselves, so the panel-level scroll stays disabled.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        frame: &Frame,
        row: &LibraryBindingState,
        style: &ProjectStyle,
        group_style: &AssetLibrariesPanelStyle,
        out: &mut UiOut,
    ) {
        let file_types = frame.state.project.file_types;
        if !self.prepare(row, file_types, &frame.state.project.root) {
            return;
        }
        let area = ui.available_rect_before_wrap();
        if area.width() <= 0.0 || area.height() <= 0.0 {
            return;
        }
        let inset = group_style.browser_group_padding.max(0.0)
            + group_style.browser_group_border_width.max(0.0);
        let inner = area.shrink(inset);
        if inner.width() <= 0.0 || inner.height() <= 0.0 {
            return;
        }
        let corner_radius = CornerRadius::same(group_style.browser_group_radius);
        ui.painter().rect_filled(
            area,
            corner_radius,
            group_style.browser_group_background.to_egui(),
        );
        if group_style.browser_group_border_width > 0.0 {
            ui.painter().rect_stroke(
                area,
                corner_radius,
                Stroke::new(
                    group_style.browser_group_border_width,
                    group_style.browser_group_border.to_egui(),
                ),
                StrokeKind::Inside,
            );
        }
        ui.scope_builder(UiBuilder::new().max_rect(inner), |ui| {
            // The group is the browser's outer boundary: a short docked panel
            // must not let the toolbar/status chrome paint over its border or
            // into the page below it.
            ui.shrink_clip_rect(inner);
            self.draw(ui, frame, row, style, out);
        });
        ui.advance_cursor_after_rect(area);
    }

    fn draw(
        &mut self,
        ui: &mut Ui,
        frame: &Frame,
        row: &LibraryBindingState,
        style: &ProjectStyle,
        out: &mut UiOut,
    ) {
        // The toolbar and body are measured from exact rects. egui's default
        // vertical item spacing would leave a strip of page background between
        // them and break the browser group into separate pieces.
        ui.spacing_mut().item_spacing.y = 0.0;
        let read_only = self.read_only;
        let search_id = ui.make_persistent_id("asset-libraries-browser-search");
        let modal_owner = self.menu.is_some()
            || self.rename.is_some()
            || self.delete_confirm.is_some()
            || self.move_blocked.is_some();
        let esc_pressed = ui.input(|input| input.key_pressed(egui::Key::Escape));
        let drag_cancelled = esc_pressed && self.drag.is_some() && !modal_owner;
        if drag_cancelled {
            self.drag = None;
        }
        self.search.begin_frame(ui, search_id, modal_owner);

        // Toolbar.
        let mut command = None;
        self.toolbar(ui, style, &mut command, read_only);
        if let Some(command) = command {
            self.apply_command(command, row, out);
        }
        let search_outcome = {
            let mut locator = ModelLocator(&mut self.model);
            self.search
                .finish_frame(ui, &mut locator, modal_owner, drag_cancelled)
        };
        let frame_selected = !modal_owner
            && !search_outcome.field_focused
            && ui.input(|input| {
                input.key_pressed(egui::Key::F)
                    && !(input.modifiers.command || input.modifiers.ctrl || input.modifiers.alt)
            });
        if frame_selected && (self.tree_focused || self.content_focused) {
            let mut locator = ModelLocator(&mut self.model);
            let _ = self.search.frame_selection(&mut locator);
        }

        let body = ui.available_rect_before_wrap();
        let layout = BrowserLayout::new(
            body,
            style,
            self.split_drag.unwrap_or(self.model.view.tree_split),
        );
        let status_rect = layout.status_rect;
        let boundary = layout.boundary;
        let tree_rect = layout.tree_rect;
        let content_pane = layout.content_pane;

        // The content cache is rebuilt only when its ProjectPanel key changes.
        // Search dismissal/locate has already updated the local model above, so
        // the target's containing folder and both reveal targets are current.
        let (content_items, reset_scroll) = self.content.update(&self.model, &self.search);
        let content_len = content_items.len();
        let row_ids = self
            .rows
            .update(&self.model.tree, &self.model.view, &self.model.file_types);

        let keyboard_owner =
            modal_owner || search_outcome.escape_handled || search_outcome.field_focused;
        if self.tree_focused && !keyboard_owner {
            let outcome =
                browser_keyboard::tree_keyboard(ui, &self.model, row_ids, &mut self.search);
            apply_key_outcome_browser(
                &mut self.model,
                row.binding.id,
                outcome,
                read_only,
                &mut self.rename,
                &mut self.delete_confirm,
                &mut self.status_error,
                out,
            );
        }
        if self.content_focused && !keyboard_owner {
            let outcome = browser_keyboard::content_keyboard(
                ui,
                &self.model,
                content_items,
                self.content_columns.max(1),
                &mut self.search,
            );
            apply_key_outcome_browser(
                &mut self.model,
                row.binding.id,
                outcome,
                read_only,
                &mut self.rename,
                &mut self.delete_confirm,
                &mut self.status_error,
                out,
            );
        }

        let reveal = self.search.take_reveal(&self.model, content_items);
        let scroll_id = reveal.tree;
        let reveal_scroll = reveal.content;
        let library_name = self.model.name.clone();
        let icon_size = self
            .zoom
            .preview_icon_size(self.model.view.content_icon_size);

        // Build the thumbnail resolver and the type icon table once per pass.
        let root_string = self.model.root.to_string_lossy().into_owned();
        let host = frame.host;
        let ctx = ui.ctx().clone();
        let thumbnails =
            move |root: &str, relative: &str| host.project_thumbnail(&ctx, root, relative);
        let thumbnail_sink: Option<&dyn Fn(&str, &str) -> Option<egui::TextureId>> =
            if read_only { None } else { Some(&thumbnails) };
        let type_icon_paths: Vec<(&'static str, String)> = self
            .model
            .file_types
            .types()
            .filter(|kind| !kind.icon.is_empty())
            .map(|kind| (kind.id, format!("{}/{}", style.type_icon_root, kind.icon)))
            .collect();
        let type_icons: Vec<(&'static str, &str)> = type_icon_paths
            .iter()
            .map(|(id, path)| (*id, path.as_str()))
            .collect();
        let icons = Icons {
            folder: &style.icons.folder,
            folder_open: &style.icons.folder_open,
            file: &style.icons.file,
            types: &type_icons,
            thumbnails: thumbnail_sink,
        };
        let tree_editing = self
            .rename
            .as_ref()
            .filter(|edit| edit.pane == Pane::Tree)
            .and_then(|edit| self.model.tree.find(&edit.path));
        let drag_in_flight = self.drag.is_some();
        let tree_highlight = self
            .drag
            .as_ref()
            .filter(|state| state.target_pane == Some(Pane::Tree))
            .and_then(|state| state.target.as_ref())
            .and_then(|path| self.model.tree.find(path));
        let mut tree_output = TreeOutput::default();
        ui.scope_builder(UiBuilder::new().max_rect(tree_rect), |ui| {
            ui.shrink_clip_rect(tree_rect);
            let mut tree_style = style.tree();
            tree_style.bg = Color32::TRANSPARENT;
            let mut view =
                TreeView::new("asset-libraries-browser-tree", row_ids, &tree_style, |id| {
                    rows::row_with_tags_and_library(
                        &self.model.tree,
                        &self.model.view,
                        &self.model.file_types,
                        &root_string,
                        icons,
                        id,
                        &self.model.tags.index,
                        Some(library_name.as_str()),
                    )
                    .unwrap_or_else(rows::missing_row)
                });
            view = view.drag_active(drag_in_flight);
            if let Some(id) = tree_highlight {
                view = view.highlight(id).highlight_region(id);
            }
            if let Some(id) = scroll_id {
                view = view.scroll_to(id);
            }
            if let Some(id) = tree_editing
                && let Some(edit) = self.rename.as_mut()
            {
                view = view.editing(id, &mut edit.buffer);
            }
            tree_output = view.show(ui);
        });
        self.tree_focused = tree_output.focused;

        // Apply tree pointer actions through the same gestures the Project
        // panel uses: a click selects (Shift extends, Ctrl/Cmd toggles), a
        // chevron toggles expansion, and a double-click on a folder navigates.
        // A local file opens; a remote file only explains that its bytes are
        // not cached.
        if let Some(id) = tree_output.expander_toggled
            && let Some(node) = self.model.tree.node(id)
            && node.is_folder()
        {
            let path = node.path.clone();
            self.model.toggle_folder(&path);
        }
        if let Some(id) = tree_output.double_clicked {
            if let Some(node) = self.model.tree.node(id) {
                let path = node.path.clone();
                if node.is_folder() {
                    self.search.close_for_navigation();
                    self.model.navigate(&path);
                    self.status_error = None;
                } else {
                    self.status_error = None;
                    if read_only {
                        self.status_error = Some(String::from(REMOTE_CONTENT_NOT_CACHED));
                    } else {
                        out.push(Action::AssetLibraries(
                            AssetLibrariesAction::OpenRequested {
                                library: row.binding.id,
                                path,
                            },
                        ));
                    }
                }
            }
        } else if let Some(id) = tree_output.clicked
            && let Some(node) = self.model.tree.node(id)
        {
            let modifiers = ui.input(|input| input.modifiers);
            let gesture = SelectGesture::tree_click(&self.model, &node.path, modifiers);
            gesture.apply(&mut self.model);
            if self.search.is_active() && self.search.scope() != SearchScope::SelectedFolder {
                self.search.close_for_navigation();
            }
            self.status_error = None;
        }
        if let Some(id) = tree_output.secondary_clicked
            && let Some(node) = self.model.tree.node(id)
        {
            let target = node.path.clone();
            if let Some(gesture) = SelectGesture::secondary_click(&self.model, Pane::Tree, &target)
            {
                gesture.apply(&mut self.model);
                if self.search.is_active() && self.search.scope() != SearchScope::SelectedFolder {
                    self.search.close_for_navigation();
                }
            }
            self.menu = Some(BrowserMenu {
                path: target,
                pos: tree_output.secondary_pos.unwrap_or(area_center(ui)),
                open: true,
                pane: Pane::Tree,
                background: false,
            });
        }

        // Content pane: the shared header (breadcrumb normally, the library's
        // two search scopes while searching), content body and grid.
        let content_drag_active = !read_only && (drag_in_flight || tree_output.dragging);
        let content_highlight = self
            .drag
            .as_ref()
            .filter(|state| state.target_pane == Some(Pane::Content))
            .and_then(|state| state.target.as_ref())
            .and_then(|path| {
                content_items.iter().copied().find(|id| {
                    self.model
                        .tree
                        .node(*id)
                        .is_some_and(|node| &node.path == path)
                })
            });
        let mut content_output = ContentOutput::default();
        ui.scope_builder(UiBuilder::new().max_rect(content_pane), |ui| {
            content_output = content::content(
                ui,
                style,
                &self.model,
                &self.search,
                content::ContentLibraries::default(),
                &SEARCH_SCOPES,
                "asset-libraries-browser-content",
                content_items,
                &root_string,
                Some(library_name.as_str()),
                icons,
                icon_size,
                reveal_scroll,
                reset_scroll,
                &mut self.rename,
                content_drag_active,
                content_highlight,
                false,
            );
        });
        self.content_focused = content_output.focused;
        if content_output.columns > 0 {
            self.content_columns = content_output.columns;
        }

        // A scope tab is view state; a breadcrumb is navigation and ends the
        // search, which leaves the next pass showing that folder's contents.
        if let Some(scope) = content_output.scope_clicked {
            self.search.set_scope(scope);
        }
        if let Some(path) = content_output.breadcrumb_clicked.clone() {
            self.search.close_for_navigation();
            self.model.navigate(&path);
            self.status_error = None;
        }

        if let Some(id) = content_output.double_clicked {
            if let Some(node) = self.model.tree.node(id) {
                let path = node.path.clone();
                if node.is_folder() {
                    self.search.close_for_navigation();
                    self.model.navigate(&path);
                    self.status_error = None;
                } else {
                    self.status_error = None;
                    if read_only {
                        self.status_error = Some(String::from(REMOTE_CONTENT_NOT_CACHED));
                    } else {
                        out.push(Action::AssetLibraries(
                            AssetLibrariesAction::OpenRequested {
                                library: row.binding.id,
                                path,
                            },
                        ));
                    }
                }
            }
        } else if let Some(id) = content_output.clicked
            && let Some(node) = self.model.tree.node(id)
        {
            let modifiers = ui.input(|input| input.modifiers);
            let gesture =
                SelectGesture::content_click(&self.model, content_items, &node.path, modifiers);
            gesture.apply(&mut self.model);
            self.status_error = None;
        }
        if content_output.background_clicked {
            SelectGesture::clear_content().apply(&mut self.model);
        }
        if let Some(id) = content_output.secondary_clicked
            && let Some(node) = self.model.tree.node(id)
        {
            let target = node.path.clone();
            if let Some(gesture) =
                SelectGesture::secondary_click(&self.model, Pane::Content, &target)
            {
                gesture.apply(&mut self.model);
            }
            self.menu = Some(BrowserMenu {
                path: target,
                pos: content_output.secondary_pos.unwrap_or(area_center(ui)),
                open: true,
                pane: Pane::Content,
                background: false,
            });
        }
        if content_output.background_secondary_clicked {
            let directory = active_directory(&self.model);
            // At the read-only library's root there is no path to copy and no
            // command to run, so do not open an empty popup.
            if !read_only || !directory.is_root() {
                self.menu = Some(BrowserMenu {
                    path: directory,
                    pos: content_output.secondary_pos.unwrap_or(area_center(ui)),
                    open: true,
                    pane: Pane::Content,
                    background: true,
                });
            }
        }

        // A read-only remote browser consumes no drag: neither a move inside
        // the library nor a native drag-out of content that is not local.
        if !read_only {
            let advance = browser_drag::advance(
                ui,
                &self.model,
                style,
                &frame.state.project.root,
                browser_drag::PaneDrag::from_tree(&tree_output),
                browser_drag::PaneDrag::from_content(&content_output),
                &mut self.drag,
            );
            match advance {
                DragAdvance::None => {}
                DragAdvance::Move { paths, target } => {
                    if row.scanning {
                        self.status_error =
                            Some(String::from("wait for the current library scan to finish"));
                    } else {
                        let moved: Vec<RelPath> = paths
                            .iter()
                            .filter_map(|path| target.child(path.name()).ok())
                            .collect();
                        if !moved.is_empty() {
                            self.pending_move = Some(PendingMove {
                                paths: moved,
                                target: target.clone(),
                                generation: row.generation,
                            });
                        }
                        self.status_error = None;
                        out.push(Action::AssetLibraries(
                            AssetLibrariesAction::MoveEntriesRequested {
                                library: row.binding.id,
                                paths,
                                target,
                            },
                        ));
                    }
                }
                DragAdvance::Blocked { path, target } => {
                    self.move_blocked = Some(MoveBlockedDialog {
                        path,
                        target,
                        offset: Vec2::ZERO,
                    });
                }
                DragAdvance::DragOut {
                    paths,
                    preview_icon,
                } => {
                    out.push(Action::AssetLibraries(
                        AssetLibrariesAction::DragOutRequested {
                            library: row.binding.id,
                            paths,
                            preview_icon,
                        },
                    ));
                }
            }
        }

        // Inline naming in either pane: Enter/blur commits, Escape cancels.
        let edit_cancelled = tree_output.edit_cancelled || content_output.edit_cancelled;
        let edit_committed = tree_output.edit_committed || content_output.edit_committed;
        if edit_cancelled {
            self.rename = None;
        } else if edit_committed {
            self.commit_rename(row, out);
        }

        // Splitter and status bar: both are drawn by the Project panel's shared
        // browser chrome, so the two Browsers use one geometry and status row.
        let mut left_width = layout.left_width;
        let outcome = layout.splitter(
            ui,
            "asset-libraries-browser-splitter",
            style,
            &mut left_width,
        );
        if layout.total > 0.0 {
            if outcome.changed {
                self.split_drag = Some(left_width / layout.total);
            }
            if outcome.double_clicked {
                self.model.view.tree_split = ProjectView::default().tree_split;
                self.split_drag = None;
            } else if outcome.drag_stopped {
                // A cramped pane can host a drag without any width to move
                // into. Only a gesture that actually changed the boundary owns
                // a fraction; otherwise releasing would silently turn the
                // layout's scaled minimum into a user-chosen split.
                if let Some(fraction) = self.split_drag.take() {
                    self.model.view.tree_split = fraction;
                }
            }
        }

        browser_shell::status_chrome(ui, style, status_rect, boundary);
        let mut left = browser_shell::count_label(self.search.is_active(), content_len);
        if self.model.tree.truncated() {
            left.push_str(" · truncated");
        }
        if read_only {
            left.push_str(" · read-only");
        }
        let error = self
            .status_error
            .as_deref()
            .or_else(|| self.rename.as_ref().and_then(|edit| edit.error.as_deref()));
        let slider_rect = zoom_slider_rect(status_rect, boundary, style);
        browser_shell::status_text(
            ui,
            style,
            status_rect,
            boundary,
            &left,
            &browser_shell::selection_label(&self.model),
            error,
            slider_rect.left() - 8.0,
        );
        {
            let mut sink = ModelZoomSink(&mut self.model);
            self.zoom.show(
                ui,
                style,
                slider_rect,
                "asset-libraries-browser-zoom-slider",
                &mut sink,
            );
        }

        if let Some(state) = self.drag.as_ref() {
            browser_drag::drag_ghost(ui, frame, &self.model, style, state);
        }

        self.menu(
            ui,
            row,
            &frame.state.external_launchers,
            &frame.state.project,
            out,
        );
        if !read_only {
            self.delete_dialog(ui, frame, out);
            browser_drag::move_blocked_dialog(
                ui,
                frame,
                "asset-libraries-browser-move-blocked",
                &mut self.move_blocked,
            );
        }
    }

    fn toolbar(
        &mut self,
        ui: &mut Ui,
        style: &ProjectStyle,
        command: &mut Option<BrowserCommand>,
        read_only: bool,
    ) {
        let row = toolbar::toolbar_band(ui, style);
        let painter = ui.painter().clone();
        let directory = active_directory(&self.model);
        let create_rect = toolbar::toolbar_create_rect(row, style);
        if read_only {
            ui.painter().text(
                pos2(
                    create_rect.left() + toolbar::TOOLBAR_EDGE_PAD,
                    create_rect.center().y,
                ),
                egui::Align2::LEFT_CENTER,
                "Read-only",
                egui::FontId::proportional(style.row_text_size),
                style.toolbar_text.to_egui(),
            );
        } else {
            if let Some(choice) = toolbar::create_button(
                ui,
                style,
                "asset-libraries-browser-create",
                create_rect,
                self.model.file_types.create_entries(),
                &directory,
            ) {
                *command = Some(BrowserCommand::Create(choice));
            }
            let _ = toolbar::toolbar_separator(
                &painter,
                row,
                style,
                create_rect.right() + toolbar::TOOLBAR_RULE_GAP,
            );
        }

        if toolbar::hidden_files_toggle(
            ui,
            style,
            row,
            "asset-libraries-browser-hidden",
            self.model.view.show_hidden,
        ) {
            self.model.view.show_hidden = !self.model.view.show_hidden;
        }

        if let Some(search_rect) = toolbar::toolbar_search_rect_without_libraries(row, style) {
            let search_id = ui.make_persistent_id("asset-libraries-browser-search");
            self.search
                .show_field(ui, search_id, &style.search_field(), search_rect);
        }
    }

    fn apply_command(
        &mut self,
        command: BrowserCommand,
        row: &LibraryBindingState,
        out: &mut UiOut,
    ) {
        match command {
            BrowserCommand::Create(choice) => {
                if self.read_only {
                    self.status_error = Some(String::from(GIT_LIBRARY_READ_ONLY));
                    return;
                }
                if row.scanning {
                    self.status_error =
                        Some(String::from("wait for the current library scan to finish"));
                    return;
                }
                self.start_create(choice, row, Pane::Content, out);
            }
        }
    }

    fn start_create(
        &mut self,
        choice: toolbar::CreateChoice,
        row: &LibraryBindingState,
        pane: Pane,
        out: &mut UiOut,
    ) {
        if self.read_only {
            self.status_error = Some(String::from(GIT_LIBRARY_READ_ONLY));
            return;
        }
        let toolbar::CreateChoice {
            parent,
            name: default_stem,
            kind,
        } = choice;
        let Some(snapshot) = row.snapshot.as_ref() else {
            return;
        };
        let Some(parent_node) = self.model.tree.get(&parent) else {
            self.status_error = Some(String::from("that folder no longer exists"));
            return;
        };
        if !parent_node.is_folder() {
            self.status_error = Some(String::from("that path is not a folder"));
            return;
        }
        let name = match FileName::for_create(default_stem, kind) {
            Ok(name) => name,
            Err(error) => {
                self.status_error = Some(error.message());
                return;
            }
        };
        if has_sister(&self.model.tree, &parent, &name, None) {
            self.status_error = Some(format!("\"{name}\" already exists in this folder"));
            return;
        }
        let path = parent.child_name(&name);
        self.pending_create = Some(PendingCreate {
            path: path.clone(),
            generation: row.generation,
            pane,
        });
        if pane == Pane::Content {
            // Creating from the content pane leaves the search so the new row
            // is visible to start its inline rename; a folder from a search
            // result is opened first so the row lands on screen. A tree-row
            // menu keeps the current view and search, like ProjectPanel.
            self.search.close_for_navigation();
            self.search.set_scope(SearchScope::All);
            if self.model.view.active.as_ref() != Some(&parent) {
                self.model.navigate(&parent);
            }
        }
        self.status_error = None;
        out.push(Action::AssetLibraries(
            AssetLibrariesAction::CreateEntryRequested {
                library: snapshot.manifest.id,
                parent,
                name,
                kind,
            },
        ));
    }

    fn apply_menu_command(
        &mut self,
        ui: &mut Ui,
        command: BrowserMenuCommand,
        row: &LibraryBindingState,
        pane: Pane,
        background: bool,
        project: &ProjectState,
        out: &mut UiOut,
    ) {
        if self.read_only
            && !matches!(
                &command,
                BrowserMenuCommand::Open { .. }
                    | BrowserMenuCommand::Import { .. }
                    | BrowserMenuCommand::CopyPath { .. }
            )
        {
            self.status_error = Some(String::from(GIT_LIBRARY_READ_ONLY));
            return;
        }
        if row.scanning
            && matches!(
                &command,
                BrowserMenuCommand::Create { .. }
                    | BrowserMenuCommand::Rename { .. }
                    | BrowserMenuCommand::Delete { .. }
            )
        {
            self.status_error = Some(String::from("wait for the current library scan to finish"));
            return;
        }
        match command {
            BrowserMenuCommand::Open { targets } => {
                if let [only] = targets.as_slice()
                    && self.model.tree.get(only).is_some_and(Node::is_folder)
                {
                    self.search.close_for_navigation();
                    let path = only.clone();
                    self.model.navigate(&path);
                    self.status_error = None;
                } else if self.read_only {
                    self.status_error = Some(String::from(REMOTE_CONTENT_NOT_CACHED));
                } else {
                    for path in targets {
                        if self
                            .model
                            .tree
                            .get(&path)
                            .is_some_and(|node| !node.is_folder())
                        {
                            out.push(Action::AssetLibraries(
                                AssetLibrariesAction::OpenRequested {
                                    library: row.binding.id,
                                    path,
                                },
                            ));
                        }
                    }
                }
            }
            BrowserMenuCommand::Import { paths } => {
                let Some(snapshot) = row.snapshot.as_ref() else {
                    return;
                };
                let mut guids = Vec::new();
                for path in paths {
                    let Some(entry) = snapshot
                        .entries
                        .iter()
                        .find(|entry| entry.path.as_str() == path.as_str())
                    else {
                        self.status_error = Some(String::from(
                            "only project assets listed in the library snapshot can be imported",
                        ));
                        return;
                    };
                    guids.push(entry.guid);
                }
                if guids.is_empty() {
                    return;
                }
                let fallback = project
                    .view
                    .active
                    .as_ref()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let destination = kairos_editor_core::asset_libraries::default_import_destination(
                    &project.tree,
                    snapshot,
                    &guids,
                    &fallback,
                );
                self.status_error = None;
                out.push(Action::AssetLibraries(
                    AssetLibrariesAction::ImportDialogRequested {
                        library: row.binding.id,
                        guids,
                        destination,
                    },
                ));
            }
            BrowserMenuCommand::Publish { .. } => {
                // The Library Browser publishes nothing back into a library;
                // only the Project panel offers Publish to Asset Library….
            }
            BrowserMenuCommand::OpenWith { path, target } => {
                out.push(Action::AssetLibraries(
                    AssetLibrariesAction::OpenWithRequested {
                        library: row.binding.id,
                        path,
                        target,
                    },
                ));
            }
            BrowserMenuCommand::OpenWithBrowse { path } => {
                out.push(Action::AssetLibraries(
                    AssetLibrariesAction::OpenWithBrowseRequested {
                        library: row.binding.id,
                        path,
                    },
                ));
            }
            BrowserMenuCommand::Create { parent, name, kind } => {
                self.start_create(toolbar::CreateChoice { parent, name, kind }, row, pane, out)
            }
            BrowserMenuCommand::Rename { path } => {
                let node = self.model.tree.get(&path).cloned();
                if let Some(node) = node {
                    let target_pane = if background { Pane::Tree } else { pane };
                    if background {
                        self.search.reveal_now(path);
                    }
                    self.rename = Some(RenameEdit::for_node(&node, target_pane));
                }
            }
            BrowserMenuCommand::CopyPath { path } => ui.ctx().copy_text(path.to_string()),
            BrowserMenuCommand::Reveal { path } => {
                out.push(Action::AssetLibraries(
                    AssetLibrariesAction::RevealRequested {
                        library: row.binding.id,
                        path,
                    },
                ));
            }
            BrowserMenuCommand::Delete { paths } => {
                if !paths.is_empty() {
                    self.delete_confirm = Some(DeleteDialog {
                        paths,
                        offset: Vec2::ZERO,
                    });
                }
            }
        }
    }

    fn commit_rename(&mut self, row: &LibraryBindingState, out: &mut UiOut) {
        if self.read_only {
            self.rename = None;
            self.status_error = Some(String::from(GIT_LIBRARY_READ_ONLY));
            return;
        }
        if row.scanning {
            self.status_error = Some(String::from("wait for the current library scan to finish"));
            return;
        }
        let Some(edit) = self.rename.take() else {
            return;
        };
        let Some(node) = self.model.tree.get(&edit.path) else {
            return;
        };
        if let Err(error) = FileName::parse(&edit.buffer) {
            self.rename = Some(RenameEdit {
                error: Some(error.message()),
                ..edit
            });
            return;
        }
        let full_name = if node.is_folder() {
            edit.buffer.clone()
        } else if let Some(extension) = rows::suffix(node.name()) {
            format!("{}.{extension}", edit.buffer)
        } else {
            edit.buffer.clone()
        };
        let name = match FileName::parse(&full_name) {
            Ok(name) => name,
            Err(error) => {
                self.rename = Some(RenameEdit {
                    error: Some(error.message()),
                    ..edit
                });
                return;
            }
        };
        if node.name() == name.as_str() {
            return;
        }
        let Some(parent) = edit.path.parent() else {
            return;
        };
        if has_sister(&self.model.tree, &parent, &name, Some(node.name())) {
            self.rename = Some(RenameEdit {
                error: Some(format!("\"{name}\" already exists in this folder")),
                ..edit
            });
            return;
        }
        let new_path = parent.child_name(&name);
        self.pending_reveal = Some(PendingReveal {
            path: new_path,
            generation: row.generation,
        });
        self.status_error = None;
        out.push(Action::AssetLibraries(
            AssetLibrariesAction::RenameEntryRequested {
                library: row.binding.id,
                path: edit.path,
                name,
            },
        ));
    }

    fn menu(
        &mut self,
        ui: &mut Ui,
        row: &LibraryBindingState,
        external: &ExternalLaunchersState,
        project: &ProjectState,
        out: &mut UiOut,
    ) {
        let Some(menu_state) = self.menu.as_mut() else {
            self.tag_menu.reset();
            return;
        };
        let path = menu_state.path.clone();
        let pos = menu_state.pos;
        let pane = menu_state.pane;
        let background = menu_state.background;
        let Some(targets) = BrowserMenuTargets::resolve(&self.model, path.clone(), background)
        else {
            self.menu = None;
            self.tag_menu.reset();
            return;
        };
        let mut command: Option<BrowserMenuCommand> = None;
        let mut open = menu_state.open;
        let menu_style = browser_menu::menu_style();
        let tag_targets = targets.tag_targets.clone();
        let read_only = self.read_only;
        let capabilities = if read_only {
            BrowserMenuCapabilities::REMOTE_READ_ONLY
        } else {
            BrowserMenuCapabilities::LIBRARY_EDITABLE
        };
        let _ = menu::context_menu(
            ui,
            &menu_style,
            "asset-libraries-browser-context",
            pos,
            &mut open,
            |ui| {
                let tag_ui = |ui: &mut Ui| {
                    if read_only || tag_targets.is_empty() {
                        return;
                    }
                    let all_tags = self.model.tags.index.all_tags();
                    let counts = tag_menu::selected_counts(&self.model.tags.index, &tag_targets);
                    let mut tag_action = None;
                    menu::submenu(ui, "Tag", |ui| {
                        tag_action = tag_menu::contents(
                            ui,
                            &mut self.tag_menu,
                            &all_tags,
                            &counts,
                            tag_targets.len(),
                            true,
                            row.scanning,
                        );
                    });
                    if let Some(tag_menu::TagMenuAction::Set { tag, attach }) = tag_action {
                        out.push(Action::AssetLibraries(
                            AssetLibrariesAction::SetTagRequested {
                                library: row.binding.id,
                                paths: tag_targets.clone(),
                                tag,
                                attach,
                            },
                        ));
                    }
                };
                if let Some(picked) =
                    browser_menu::items(ui, &self.model, external, &targets, capabilities, tag_ui)
                {
                    command = Some(picked);
                }
            },
        );
        menu_state.open = open && command.is_none();
        if !menu_state.open {
            self.menu = None;
            self.tag_menu.reset();
        }
        if let Some(command) = command {
            self.menu = None;
            self.tag_menu.reset();
            self.apply_menu_command(ui, command, row, pane, background, project, out);
        }
    }

    fn delete_dialog(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        if self.read_only {
            self.delete_confirm = None;
            return;
        }
        let Some(dialog) = self.delete_confirm.as_mut() else {
            return;
        };
        let count = dialog.paths.len();
        let title = if count == 1 {
            "Delete Asset Library Entry"
        } else {
            "Delete Asset Library Entries"
        };
        let names = dialog
            .paths
            .iter()
            .map(|path| format!("• {path}"))
            .collect::<Vec<_>>()
            .join("\n");
        let body = format!(
            "Move {} to the recycle bin?\n\n{}\n\nThis edits the Asset Library source and affects every project bound to it.",
            if count == 1 {
                "this entry"
            } else {
                "these entries"
            },
            names
        );
        let choice = Modal::new("asset-libraries-browser-delete", title, &body)
            .buttons(&DELETE_BUTTONS)
            .show_draggable(ui, &frame.modal_style(), &mut dialog.offset);
        match choice {
            Some(ModalChoice::Button(1)) => {
                let paths = dialog.paths.clone();
                let library = self.active.expect("a browser has a library");
                self.delete_confirm = None;
                out.push(Action::AssetLibraries(
                    AssetLibrariesAction::DeleteEntriesRequested { library, paths },
                ));
            }
            Some(_) => self.delete_confirm = None,
            None => {}
        }
    }
}

#[cfg(test)]
impl LibraryBrowser {
    pub(crate) fn test_view(&self) -> &kairos_editor_core::project::ProjectView {
        &self.model.view
    }

    pub(crate) fn test_tree_split_fraction(&self) -> f32 {
        self.split_drag.unwrap_or(self.model.view.tree_split)
    }

    pub(crate) fn test_set_active(&mut self, path: &str) {
        self.model.view.active = if path.is_empty() {
            None
        } else {
            Some(RelPath::parse(path).expect("test path"))
        };
    }

    pub(crate) fn test_set_search(&mut self, text: &str) {
        self.search.set_text(text);
    }

    pub(crate) fn test_search_active(&self) -> bool {
        self.search.is_active()
    }

    pub(crate) fn test_tree_focused(&self) -> bool {
        self.tree_focused
    }

    pub(crate) fn test_content_focused(&self) -> bool {
        self.content_focused
    }

    pub(crate) fn test_drag_in_flight(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn test_is_read_only(&self) -> bool {
        self.read_only
    }

    pub(crate) fn test_status_error(&self) -> Option<&str> {
        self.status_error.as_deref()
    }

    pub(crate) fn test_rename_buffer(&self) -> Option<&str> {
        self.rename.as_ref().map(|edit| edit.buffer.as_str())
    }

    pub(crate) fn test_rename_pane(&self) -> Option<Pane> {
        self.rename.as_ref().map(|edit| edit.pane)
    }

    pub(crate) fn test_set_rename_buffer(&mut self, buffer: &str) {
        if let Some(edit) = self.rename.as_mut() {
            edit.buffer = buffer.to_owned();
        }
    }
}

fn area_center(ui: &Ui) -> Pos2 {
    ui.available_rect_before_wrap().center()
}

fn has_sister(tree: &ProjectTree, parent: &RelPath, name: &FileName, except: Option<&str>) -> bool {
    let Some(parent_id) = tree.find(parent) else {
        return false;
    };
    let sisters = tree
        .children(parent_id)
        .iter()
        .filter_map(|id| tree.node(*id))
        .map(Node::name)
        .filter(|sister| except != Some(*sister));
    name.collides_with(sisters, None)
}

fn snapshot_entries(snapshot: &LibrarySnapshot) -> Vec<ScanEntry> {
    let mut directories = BTreeSet::new();
    let mut files = Vec::new();
    for path in &snapshot.directories {
        if let Ok(path) = RelPath::parse(path.as_str()) {
            add_ancestors(&mut directories, &path);
        }
    }
    for file in &snapshot.files {
        if let Ok(path) = RelPath::parse(file.path.as_str()) {
            if let Some(parent) = path.parent() {
                add_ancestors(&mut directories, &parent);
            }
            files.push(ScanEntry {
                path,
                kind: NodeKind::File,
            });
        }
    }
    let mut entries = Vec::with_capacity(directories.len() + files.len());
    entries.extend(directories.into_iter().map(|path| ScanEntry {
        path,
        kind: NodeKind::Folder,
    }));
    entries.extend(files);
    entries
}

/// Build the browser-local Tag index from the same snapshot as its file tree.
/// Only this selected Library participates: Tags in the project or in sibling
/// Libraries never appear in this picker's "existing Tag" list.
fn snapshot_tag_index(snapshot: &LibrarySnapshot) -> TagIndex {
    let records = snapshot
        .files
        .iter()
        .filter(|file| !file.tags.is_empty())
        .filter_map(|file| {
            let path = RelPath::parse(file.path.as_str()).ok()?;
            Some((path, file.tags.clone()))
        })
        .collect::<Vec<_>>();
    TagIndex::from_records(records, 1)
}

fn add_ancestors(set: &mut BTreeSet<RelPath>, path: &RelPath) {
    let mut current = Some(path.clone());
    while let Some(path) = current {
        if path.is_root() {
            break;
        }
        set.insert(path.clone());
        current = path.parent();
    }
}
