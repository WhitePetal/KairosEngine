//! Project panel: the two-column asset browser (M2).
//!
//! Layout (D1, Unity/Tuanjie Project window): a full-width toolbar, then the
//! folder tree on the left and the content pane on the right, then a full-width
//! status bar. The right pane is a breadcrumb plus a placeholder in v1; the asset
//! grid fills it in M9 without changing this layout.
//!
//! The panel selects, expands, navigates and opens, and since M3 it also asks
//! for changes: the row context menu starts a create, an inline rename and the
//! delete confirmation, all of which leave through [`UiOut`] as a
//! [`ProjectAction`]. The panel never mutates state itself, and it never touches
//! the file system: the reducer validates, the app executes.
//!
//! What lives where:
//!
//! * core owns the intent that survives a panel close: expansion, the active
//!   directory, selection, sort, hidden files;
//! * this instance owns what only affects a frame: the splitter's in-flight
//!   fraction, the row cache, the row to scroll into view next pass, whether the
//!   tree had keyboard focus last pass, and the transient M3 interaction state
//!   (the row menu, the rename buffer, the delete dialog, the pending create);
//! * [`rows`] is the pure state-to-row projection, [`content`] the right pane and
//!   [`style`] the editable skin.
//!
//! Interaction is Unity's (M2 定稿 N1): the triangle expands, a single click
//! selects, a double click opens (navigate for a folder, the OS default program
//! for a file). The two hit areas are separate on purpose, so clicking a row
//! never navigates.

pub(crate) mod browser_drag;
pub(crate) mod browser_keyboard;
pub(crate) mod browser_menu;
mod browser_reveal;
pub(crate) mod browser_shell;
pub(crate) mod browser_zoom;
pub(crate) mod content;
mod row_edit;
pub(crate) mod rows;
mod search_session;
pub(crate) mod selection;
pub(crate) mod style;
use super::tag_menu::{self, project_tag_choices};
use kairos_editor_core::asset_database::AssetAction;
#[cfg(test)]
use kairos_editor_core::project::TagPath;
pub(crate) mod toolbar;

pub(crate) use self::row_edit::{DeleteDialog, Pane, PendingCreate, RenameEdit};
pub(crate) use self::search_session::{LocateSink, SearchSession};

use self::browser_drag::{DragAdvance, DragMove, MoveBlockedDialog};
use self::browser_menu::{
    BrowserMenuCapabilities, BrowserMenuCommand as MenuCommand, BrowserMenuTargets,
};
use self::browser_shell::BrowserLayout;
use self::browser_zoom::{ZoomControl, ZoomSink, zoom_slider_rect};
use self::content::ContentOutput;
pub(crate) use self::content::ContentState;
use self::rows::{Icons, ProjectRows};
use self::selection::{SelectGesture, active_directory};
use crate::frame::{Frame, UiOut};
use crate::panel::Panel;
use egui::{Context, CornerRadius, Key, Pos2, Rect, Ui, Vec2, WidgetText, pos2};
use kairos_editor_asset_library::{AssetGuid, LibraryId, LibrarySource};
use kairos_editor_core::project::search::SearchScope;
use kairos_editor_core::project::{
    FileName, Node, NodeId, ProjectState, ProjectView, RelPath, SelectMode,
};
use kairos_editor_core::{Action, AssetLibrariesAction, ExternalLaunchersState, ProjectAction};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::menu;
use kairos_editor_widgets::modal::{Modal, ModalButton, ModalChoice, ModalRole};
use kairos_editor_widgets::style::StyleFile;
use kairos_editor_widgets::tree::{TreeOutput, TreeView};
use kairos_editor_widgets::ui_image;
use style::ProjectStyle;

/// The row context menu: the row it targets, where it opened, and whether it is
/// still up.
///
/// Panel state, like everything else in this module: a menu must not survive
/// closing the tab, and reopening a tab must not pop a menu for a row nobody
/// clicked.
struct RowMenu {
    path: RelPath,
    pos: Pos2,
    open: bool,
    /// Opened from the content pane rather than the tree: rename edits in place
    /// in the grid, and a create lands in the content view (see [`Pane`]).
    pane: Pane,
    /// Opened on the content pane's blank area: `path` is the active folder
    /// itself, not a visible row. Creates still land in the content view, while
    /// Rename must use that folder's tree row because no content cell shows it.
    background: bool,
}

/// The context menu of one cross-library search hit. Library hits are not
/// project rows, so they carry their own popup state and only offer import and
/// path copy.
struct LibraryHitMenu {
    library: LibraryId,
    library_name: String,
    guid: AssetGuid,
    path: String,
    pos: Pos2,
    open: bool,
}

/// Put the whole search query in the field's selection range.
///
/// The same cursor-state edit the field editors use when a click enters them;
/// done before the text edit is drawn so Ctrl/Cmd+F + typing replaces the query.
pub(crate) fn select_all_search_text(ui: &Ui, id: egui::Id, chars: usize) {
    let mut state = egui::TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
    state
        .cursor
        .set_char_range(Some(egui::text::CCursorRange::two(
            egui::text::CCursor::default(),
            egui::text::CCursor::new(chars),
        )));
    state.store(ui.ctx(), id);
}

/// Project-panel adapter for the shared search session: locating is a
/// `ProjectAction::Locate` sent to the reducer.
struct ProjectLocator<'a> {
    project: &'a ProjectState,
    out: &'a mut UiOut,
}

impl LocateSink for ProjectLocator<'_> {
    fn project(&self) -> &ProjectState {
        self.project
    }

    fn locate(&mut self, path: &RelPath) {
        self.out.push(Action::Project(ProjectAction::Locate {
            path: path.clone(),
        }));
    }
}

/// Panel view state. Everything here is disposable: closing the tab drops it and
/// reopening rebuilds it from core's [`ProjectView`].
pub(crate) struct ProjectPanel {
    /// Loaded from `Preferences/Styles/ProjectStyle.ron` in [`Panel::init`].
    style: ProjectStyle,
    /// Visible rows, rebuilt only when the tree or the view intent changes.
    rows: ProjectRows,
    /// Left column's fraction while the splitter is dragged; `None` follows
    /// `ProjectView::tree_split`. The state is written once, when the drag ends,
    /// so a drag is not sixty actions per second (N3 of the plan's M2 定稿).
    split: Option<f32>,
    /// The tree had keyboard focus last pass. The widget reports it, because only
    /// the widget knows whether the last click landed on a row.
    tree_focused: bool,
    /// First pass of this panel instance: scroll the row core still has selected
    /// into view. Closing the tab drops the panel (and its scroll position), not
    /// the state; reopening must land where the user left off.
    reveal_selection: bool,
    last_ping: Option<(u64, f64)>,
    suspended_search: Option<SearchSession>,
    /// The row context menu, while one is open.
    menu: Option<RowMenu>,
    /// The cross-library search-hit context menu, while one is open.
    library_menu: Option<LibraryHitMenu>,
    /// The inline rename in flight, if any.
    rename: Option<RenameEdit>,
    /// A create waiting for its row, so the new entry starts with its name
    /// selected instead of a generic "New Folder".
    pending_create: Option<PendingCreate>,
    /// The delete confirmation dialog; `Some` means it is open.
    delete_confirm: Option<(u64, DeleteDialog)>,
    /// The tree drag in flight, if any.
    drag: Option<DragMove>,
    /// The move-blocked dialog; `Some` means it is open.
    move_blocked: Option<MoveBlockedDialog>,
    /// Search text, parsed query and scope tab (view state, not persisted).
    search: SearchSession,
    /// Currently highlighted cross-library search result. It lives in the
    /// panel (not the project selection) because a Library entry is not in the
    /// project tree; cleared when the snapshot/query removes it or a project
    /// result becomes selected.
    selected_library_hit: Option<(LibraryId, String)>,
    /// Transient state of the open Tag submenu (filter, expanded groups and
    /// the inline Create Tag form). It resets with the context menu.
    tag_menu: tag_menu::TagMenuState,
    /// The content pane's item list cache (directory children or search hits).
    content: ContentState,
    /// The content grid owned keyboard focus last pass.
    content_focused: bool,
    /// Column count the grid laid out last pass (arrow keys move by rows).
    content_columns: usize,
    /// Shared zoom slider gesture/preview state.
    zoom: ZoomControl,
}

impl Default for ProjectPanel {
    fn default() -> Self {
        Self {
            style: ProjectStyle::default(),
            rows: ProjectRows::default(),
            split: None,
            tree_focused: false,
            reveal_selection: true,
            last_ping: None,
            suspended_search: None,
            menu: None,
            library_menu: None,
            rename: None,
            pending_create: None,
            delete_confirm: None,
            drag: None,
            move_blocked: None,
            search: SearchSession::default(),
            selected_library_hit: None,
            tag_menu: tag_menu::TagMenuState::default(),
            content: ContentState::new(),
            content_focused: false,
            content_columns: 1,
            zoom: ZoomControl::default(),
        }
    }
}

#[crate::panel(PROJECT = "project", skin = ProjectStyle)]
impl Panel for ProjectPanel {
    fn icon(&self) -> Option<&str> {
        Some(self.style.tab_icon.as_str())
    }

    fn title(&self, _frame: &Frame) -> WidgetText {
        "Project".into()
    }

    fn init(&mut self, ctx: &Context) {
        match StyleFile::<ProjectStyle>::load_or_default() {
            Ok(file) => {
                self.style = if ctx.theme() == egui::Theme::Light {
                    file.light
                } else {
                    file.dark
                };
            }
            Err(error) => {
                kairos_log::warn!(target: "kairos_editor", "project style: {error}");
            }
        }

        ui_image::preload(ctx, &self.style.tab_icon);
        for path in self.style.icons.all() {
            ui_image::preload(ctx, path);
        }
        // Per-type row icons: the table names the files, the skin names the
        // folder (T16). Preloading is best-effort; the widget loads lazily too.
        for kind in kairos_editor_core::project::FileTypeRegistry::builtin().types() {
            if !kind.icon.is_empty() {
                ui_image::preload(ctx, &format!("{}/{}", self.style.type_icon_root, kind.icon));
            }
        }
    }

    /// Both panes scroll themselves and the status bar is pinned, so the dock
    /// must not wrap the body in a second scroll area.
    fn scroll_bars(&self) -> [bool; 2] {
        [false, false]
    }

    fn ui(&mut self, ui: &mut Ui, frame: &Frame, out: &mut UiOut) {
        let project = &frame.state.project;
        let Self {
            style,
            rows,
            split,
            tree_focused,
            reveal_selection,
            last_ping,
            suspended_search,
            menu,
            library_menu,
            rename,
            pending_create,
            delete_confirm,
            drag,
            move_blocked,
            search,
            selected_library_hit,
            tag_menu,
            content: content_cache,
            content_focused,
            content_columns,
            zoom,
        } = self;

        // The three bands are laid out from measured rects, so egui's automatic
        // spacing between them must not shift them (it would leave a 2 px gap
        // under the toolbar and inside the panel's height budget).
        ui.spacing_mut().item_spacing.y = 0.0;
        ui.painter().rect_filled(
            ui.max_rect(),
            CornerRadius::ZERO,
            style.background.to_egui(),
        );

        let search_id = ui.make_persistent_id("project-search-field");
        let modal_owner = rename.is_some()
            || delete_confirm.is_some()
            || move_blocked.is_some()
            || menu.is_some()
            || library_menu.is_some();

        let esc_pressed = ui.input(|input| input.key_pressed(Key::Escape));

        // Escape abandons a project drag in flight: forget the payload now so
        // the release cannot turn into a move. The widget sessions still end on
        // the release (or are reset the next time they draw); the panel ignores
        // their dragging / drop_target while `drag` is None, and the ghost goes
        // away immediately. Escape does not also clear the search or selection
        // in the same press — the next press does.
        let drag_cancelled = esc_pressed && drag.is_some() && !modal_owner;
        if drag_cancelled {
            *drag = None;
        }

        // Ctrl/Cmd+F focus, the field itself, Escape and the dismissal→locate
        // handoff all live in the shared SearchSession used by both browsers.
        let now = ui.input(|input| input.time);
        let mut flash = None;
        if let Some((serial, path)) = &frame.state.project.ping {
            if last_ping.is_none_or(|(shown, _)| shown != *serial) {
                if search.is_active() {
                    *suspended_search = Some(std::mem::take(search));
                }
                search.reveal_now(path.clone());
                *last_ping = Some((*serial, now + 1.6));
            }
            if last_ping.is_some_and(|(_, until)| until > now) {
                flash = project.tree.find(path);
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(100));
            }
        } else {
            *last_ping = None;
        }
        if suspended_search.is_some() {
            if search.is_active() {
                *suspended_search = None;
            } else if ui.small_button("Restore search").clicked() {
                *search = suspended_search.take().unwrap();
            }
        }
        search.begin_frame(ui, search_id, modal_owner);

        // The Create menu is drawn with the toolbar; its command is applied
        // after the bar returns so the popup closure never mutates panel state.
        let mut toolbar_command = None;
        let bar = toolbar(
            ui,
            style,
            project,
            search,
            search_id,
            &mut toolbar_command,
            out,
        );
        if let Some(command) = toolbar_command {
            apply_menu_command(
                ui,
                project,
                command,
                Pane::Content,
                false,
                search,
                rename,
                pending_create,
                delete_confirm,
                out,
            );
        }
        let search_outcome = {
            let mut locator = ProjectLocator { project, out };
            search.finish_frame(ui, &mut locator, modal_owner, drag_cancelled)
        };

        // Unity/Tuanjie's F (Frame selected): exit the filter and reveal the
        // active selection in its containing folder. The search field owns F
        // while it is editing; tree/content own their panes only when focused.
        let frame_selected = !modal_owner
            && !search_outcome.field_focused
            && ui.input(|input| {
                input.key_pressed(Key::F)
                    && !(input.modifiers.command || input.modifiers.ctrl || input.modifiers.alt)
            });
        if frame_selected && (*tree_focused || *content_focused) {
            let mut locator = ProjectLocator { project, out };
            let _ = search.frame_selection(&mut locator);
        }

        let body = Rect::from_min_max(pos2(ui.max_rect().left(), bar.bottom()), ui.max_rect().max);
        let layout = BrowserLayout::new(body, style, split.unwrap_or(project.view.tree_split));
        let status_rect = layout.status_rect;

        let tree_style = style.tree();
        // The project root is the thumbnail key's first half; a lossy conversion
        // is the same one the scanner uses for paths, so a non-UTF-8 root still
        // resolves the same file the tree shows.
        let root = project.root.to_string_lossy();
        // The host decodes and caches texture previews; the row projection only
        // receives the resulting texture ids (see `HostView::project_thumbnail`).
        let host = frame.host;
        let ctx = ui.ctx().clone();
        let thumbnails =
            move |root: &str, relative: &str| host.project_thumbnail(&ctx, root, relative);
        // Resolve the type table's icon file names against the skin's folder (T16).
        let type_icon_paths: Vec<(&'static str, String)> = project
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
            thumbnails: Some(&thumbnails),
        };
        let row_ids = rows.update(&project.tree, &project.view, &project.file_types);

        // A create asks for the new row to start in rename mode (T8); a failed
        // one never produces the row, and the pending wait is bounded.
        let had_pending_create = pending_create.is_some();
        pending_create_ready(project, pending_create, rename);
        // The new row may sort off-screen (a long folder, a low scroll offset):
        // bring its editor and row into view in both panes.
        if had_pending_create
            && pending_create.is_none()
            && let Some(edit) = rename.as_ref()
        {
            search.reveal_now(edit.path.clone());
        }

        // --- split geometry (measured before the content pane measures its grid) ---
        let total = layout.total;
        let mut left_width = layout.left_width;
        let boundary = layout.boundary;
        let tree_rect = layout.tree_rect;
        let content_pane = layout.content_pane;

        // Effective zoom: the slider's local value wins while a drag is in flight
        // so the grid reflows under the pointer before the action lands.
        let icon_size = zoom.preview_icon_size(project.view.content_icon_size);

        // The content lists this pass: the active folder's children (or project
        // search hits), plus the matching Asset Library entries when the
        // cross-library toggle is on. Rebuilt only when the key changes.
        let content_update = content_cache.update_project(
            project,
            &frame.state.assets.tags.index,
            search,
            &frame.state.asset_libraries,
        );
        let content_items = content_update.items;
        let library_hits = content_update.library_hits;
        let library_issues = content_update.library_issues;
        let library_mode = content_update.library_mode;
        let bound_libraries = content_update.bound_libraries;
        let reset_scroll = content_update.reset_scroll;

        // A Library hit is not a project selection: selecting a project result
        // (or the selection moving via the tree/keyboard) supersedes it, and a
        // refreshed snapshot that no longer contains it drops the highlight.
        if selected_library_hit.is_some() && !project.view.selection.is_empty() {
            *selected_library_hit = None;
        }
        if library_menu.as_ref().is_some_and(|library_menu| {
            !library_hits.iter().any(|hit| {
                hit.library == library_menu.library && hit.entry().guid == library_menu.guid
            })
        }) {
            *library_menu = None;
        }
        let selected_library_index = selected_library_hit.as_ref().and_then(|(library, path)| {
            library_hits
                .iter()
                .position(|hit| hit.library == *library && hit.entry().path.as_str() == path)
        });
        if selected_library_index.is_none() {
            *selected_library_hit = None;
        }
        let columns = (*content_columns).max(1);

        // A pending create asks its row to start renaming in the pane it came
        // from. If the user navigated away or started a search before the scan
        // landed, the row is not in the list on screen: drop the editor instead
        // of leaving an invisible rename that holds the keyboard shortcuts
        // hostage (`modal_owner`). The tree path keeps its old behaviour.
        let hidden_content_rename = rename.as_ref().is_some_and(|edit| {
            edit.pane == Pane::Content
                && !content_items.iter().any(|id| {
                    project
                        .tree
                        .node(*id)
                        .is_some_and(|node| node.path == edit.path)
                })
        });
        if hidden_content_rename {
            *rename = None;
        }

        // Keyboard first: the pass that moves the selection also scrolls it into
        // view. Each pane owns the arrows only while its widget reports focus.
        let keyboard_owner = rename.is_some()
            || delete_confirm.is_some()
            || move_blocked.is_some()
            || menu.is_some()
            || search_outcome.escape_handled
            || search_outcome.field_focused;
        if *tree_focused && !keyboard_owner {
            let outcome = browser_keyboard::tree_keyboard(ui, project, row_ids, search);
            apply_key_outcome_project(project, outcome, rename, delete_confirm, out);
        }
        if *content_focused && !keyboard_owner {
            let outcome =
                browser_keyboard::content_keyboard(ui, project, content_items, columns, search);
            apply_key_outcome_project(project, outcome, rename, delete_confirm, out);
        }

        // Reopening the tab rebuilds this panel but core still holds the
        // selection, so the first pass brings that row / cell back into view. A
        // keyboard move on the same pass wins, because it already set the target.
        if *reveal_selection {
            *reveal_selection = false;
            if !search.has_pending_reveal()
                && let Some(path) = project
                    .view
                    .selection
                    .iter()
                    .next()
                    .cloned()
                    .or_else(|| project.view.active.clone())
            {
                search.reveal_now(path);
            }
        }
        // One pending path resolves to both panes' scroll targets.
        let reveal = search.take_reveal(project, content_items);
        let scroll_to_id = reveal.tree;
        let content_scroll_id = reveal.content;

        // --- folder tree ---
        let project_tree = &project.tree;
        let project_view = &project.view;
        let editing_id = rename
            .as_ref()
            .filter(|edit| edit.pane == Pane::Tree)
            .and_then(|edit| project.tree.find(&edit.path));
        // The drop highlight is the panel's decision (the target is validated),
        // so the widget only paints the row it is told about. Only the pane
        // that owns the current target highlights it: a content folder that
        // also happens to be an expanded tree row must not light up both.
        let highlight_id = drag
            .as_ref()
            .filter(|state| state.target_pane == Some(Pane::Tree))
            .and_then(|state| state.target.as_ref())
            .and_then(|path| project.tree.find(path));
        // A drag started in the tree is already known to the content pane on
        // its start frame; one started in the content pane becomes visible to
        // the tree on the next pass (the panel owns the session).
        let drag_in_flight = drag.is_some();
        let mut tree_output = TreeOutput::default();
        ui.scope_builder(egui::UiBuilder::new().max_rect(tree_rect), |ui| {
            ui.shrink_clip_rect(tree_rect);
            let mut view = TreeView::new("project-tree", row_ids, &tree_style, |id| {
                let library = project_tree
                    .node(id)
                    .and_then(|node| {
                        frame
                            .state
                            .asset_libraries
                            .provenance_for_path(node.path.as_str())
                    })
                    .map(|location| location.library_name.as_str())
                    .filter(|name| !name.is_empty());
                rows::row_with_tags_and_library(
                    project_tree,
                    project_view,
                    &project.file_types,
                    &root,
                    icons,
                    id,
                    &frame.state.assets.tags.index,
                    library,
                )
                .unwrap_or_else(rows::missing_row)
            });
            view = view.drag_active(drag_in_flight);
            if let Some(id) = scroll_to_id {
                view = view.scroll_to(id);
            }
            if let Some(id) = highlight_id {
                // The row wash says what is under the pointer; the region box
                // says which folder owns that row (its whole visible subtree).
                view = view.highlight(id).highlight_region(id);
            } else if let Some(id) = flash {
                view = view.highlight(id);
            }
            if let Some(id) = editing_id
                && let Some(edit) = rename.as_mut()
            {
                view = view.editing(id, &mut edit.buffer);
            }
            let output = view.show(ui);
            *tree_focused = output.focused;
            let modifiers = ui.input(|input| input.modifiers);
            row_actions(project, &output, modifiers, menu, search, out);
            tree_output = output;
        });
        let content_drag_active = drag_in_flight || tree_output.dragging;
        let content_highlight_id = drag
            .as_ref()
            .filter(|state| state.target_pane == Some(Pane::Content))
            .and_then(|state| state.target.as_ref())
            .and_then(|path| {
                content_items.iter().copied().find(|id| {
                    project
                        .tree
                        .node(*id)
                        .is_some_and(|node| &node.path == path)
                })
            });

        // --- right pane ---
        let mut content_output = ContentOutput::default();
        let content_libraries = content::ContentLibraries {
            hits: library_hits,
            provenance: Some(&frame.state.asset_libraries.imported_assets),
            entries: content_update.entries,
            show_badges: content_update.show_badges,
            issues: library_issues,
            bound: bound_libraries,
            active: library_mode,
            selected: selected_library_index,
        };
        ui.scope_builder(egui::UiBuilder::new().max_rect(content_pane), |ui| {
            content_output = content::content(
                ui,
                style,
                project,
                &frame.state.assets.tags.index,
                search,
                content_libraries,
                &content::SCOPES,
                "project-content",
                content_items,
                &root,
                None,
                icons,
                icon_size,
                content_scroll_id,
                reset_scroll,
                rename,
                content_drag_active,
                content_highlight_id.or(flash),
                true,
            );
        });
        *content_focused = content_output.focused;
        if content_output.columns > 0 {
            *content_columns = content_output.columns;
        }

        // A scope tab is view state; a breadcrumb is navigation (and ends the
        // search: the user asked to look at that folder, not at the old hits).
        if let Some(scope) = content_output.scope_clicked {
            search.set_scope(scope);
        }
        if let Some(index) = content_output.library_clicked {
            if let Some(hit) = library_hits.get(index) {
                *selected_library_hit = Some((hit.library, hit.entry().path.as_str().to_owned()));
                if !project.view.selection.is_empty() {
                    out.push(Action::Project(ProjectAction::SelectContent {
                        paths: Vec::new(),
                        mode: SelectMode::Replace,
                    }));
                }
            }
        }
        if let Some(index) = content_output.library_double_clicked
            && let Some(hit) = library_hits.get(index)
        {
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::ImportDialogRequested {
                    library: hit.library,
                    guids: vec![hit.entry().guid],
                    destination: import_destination_for_hit(
                        project,
                        &frame.state.asset_libraries,
                        hit,
                    ),
                },
            ));
        }
        if let Some(index) = content_output.library_secondary_clicked
            && let Some(hit) = library_hits.get(index)
        {
            *selected_library_hit = Some((hit.library, hit.entry().path.as_str().to_owned()));
            if !project.view.selection.is_empty() {
                out.push(Action::Project(ProjectAction::SelectContent {
                    paths: Vec::new(),
                    mode: SelectMode::Replace,
                }));
            }
            *library_menu = Some(LibraryHitMenu {
                library: hit.library,
                library_name: hit.library_name().to_owned(),
                guid: hit.entry().guid,
                path: hit.entry().path.as_str().to_owned(),
                pos: content_output
                    .secondary_pos
                    .unwrap_or_else(|| pos2(0.0, 0.0)),
                open: true,
            });
        }
        if content_output.clicked.is_some()
            || content_output.double_clicked.is_some()
            || content_output.background_clicked
        {
            *selected_library_hit = None;
        }
        if let Some(path) = content_output.breadcrumb_clicked.clone() {
            search.close_for_navigation();
            out.push(Action::Project(ProjectAction::Navigate { path }));
        }
        let modifiers = ui.input(|input| input.modifiers);
        content_actions(
            project,
            content_items,
            &content_output,
            modifiers,
            menu,
            search,
            out,
        );
        // The drag is advanced after both panes reported: the payload is
        // captured on the start frame (whichever pane owns it), the target
        // follows the pointer across panes, and the release becomes one move
        // action or the blocked dialog (T7).
        let advance = browser_drag::advance(
            ui,
            project,
            style,
            &project.root,
            browser_drag::PaneDrag::from_tree(&tree_output),
            browser_drag::PaneDrag::from_content(&content_output),
            drag,
        );
        match advance {
            DragAdvance::None => {}
            DragAdvance::Move { paths, target } => {
                out.push(Action::Assets(AssetAction::MoveRequested { paths, target }));
            }
            DragAdvance::Blocked { path, target } => {
                *move_blocked = Some(MoveBlockedDialog {
                    path,
                    target,
                    offset: Vec2::ZERO,
                });
            }
            DragAdvance::DragOut {
                paths,
                preview_icon,
            } => {
                out.push(Action::Project(ProjectAction::DragOutRequested {
                    paths,
                    preview_icon,
                }));
            }
        }

        // One inline editor at a time, whichever pane owns it.
        let edit_committed = tree_output.edit_committed || content_output.edit_committed;
        let edit_cancelled = tree_output.edit_cancelled || content_output.edit_cancelled;
        edit_actions(project, edit_committed, edit_cancelled, rename, out);

        // The splitter overlays the boundary so it takes no room from either pane
        // and its 1 px line sits exactly where the panes were laid out.
        let default_split = ProjectView::default().tree_split;
        let outcome = layout.splitter(ui, "project-column-splitter", style, &mut left_width);
        // The panes above were laid out from this pass's starting width, so a
        // drag's result is carried to the next pass here (M2 acceptance fix:
        // without this the boundary snapped back and the splitter looked
        // undraggable even though it changed the cursor). The action still leaves
        // once, on release (M2 定稿 补齐 3), so a drag is not sixty actions.
        if total > 0.0 {
            if outcome.changed {
                *split = Some(left_width / total);
            }
            if outcome.double_clicked {
                // Double-click is a completed gesture like a drag release (M2
                // known behaviour #2): one action restores the default ratio
                // and the local override goes away again.
                out.push(Action::Project(ProjectAction::SetTreeSplit(default_split)));
                *split = None;
            } else if outcome.drag_stopped {
                if let Some(fraction) = split.take() {
                    out.push(Action::Project(ProjectAction::SetTreeSplit(fraction)));
                }
                // Follow core again once the action lands; holding the local
                // value would mask an external change to the stored split.
            }
        }

        let item_count = content_items.len();
        let library_count = if library_mode { library_hits.len() } else { 0 };
        let selected_library_label = selected_library_index.map(|index| {
            let label = format!(
                "{} / {}",
                library_hits[index].library_name(),
                library_hits[index].entry().path
            );
            label
        });
        let mut selection_detail =
            selected_library_label.unwrap_or_else(|| browser_shell::selection_label(project));
        if selected_library_index.is_none() && project.view.selection.len() == 1 {
            let path = project.view.selection.iter().next().unwrap();
            if let Some(location) = frame
                .state
                .asset_libraries
                .provenance_for_path(path.as_str())
                .filter(|location| !location.library_name.is_empty())
            {
                selection_detail.push_str(&format!(" · Library: {}", location.library_name));
            }
        }
        status_bar(
            ui,
            style,
            project,
            &frame.state.assets.tags,
            search,
            item_count,
            library_count,
            library_mode,
            &selection_detail,
            status_rect,
            boundary,
            rename.as_ref().and_then(|edit| edit.error.as_deref()),
            zoom,
            out,
        );

        // The drag ghost follows the pointer on the tooltip layer, above both
        // panes. It is drawn while the button is held, which is exactly the
        // window in which the drop target is being chosen.
        if let Some(state) = drag.as_ref() {
            browser_drag::drag_ghost(ui, frame, project, style, state);
        }

        // Overlays last: the menu and the dialog are separate layers, but this is
        // the pass that decides their state, and a menu opened by this pass's
        // right click has to be drawn now, not one frame late.
        row_context_menu(
            ui,
            project,
            &frame.state.assets.tags,
            &frame.state.external_launchers,
            &frame.state.asset_libraries,
            menu,
            tag_menu,
            search,
            rename,
            pending_create,
            delete_confirm,
            out,
        );
        library_hit_menu(ui, frame, library_menu, out);
        delete_dialog(ui, frame, delete_confirm, out);
        browser_drag::move_blocked_dialog(ui, frame, "project-move-blocked", move_blocked);
    }
}

/// The toolbar: Create menu, search field and the hidden-files eye.
///
/// Unity/Tuanjie's Project toolbar has no Collapse all / Refresh / Sync Sources /
/// Export Changes buttons; those commands live in the main `Assets` menu now
/// (`content-toolbar.md` §1.1). What remains is the browser's own chrome: the
/// flat `+ ▾` Create menu trigger on the left, a right-reaching search field
/// whose left edge sits just right of the band's centre, and the eye toggle
/// pinned right. Segments are hand-laid-out on the measured toolbar band and
/// closed by 1 px chrome rules.
fn toolbar(
    ui: &mut Ui,
    style: &ProjectStyle,
    project: &ProjectState,
    search: &mut SearchSession,
    search_id: egui::Id,
    command: &mut Option<MenuCommand>,
    out: &mut UiOut,
) -> Rect {
    let row = toolbar::toolbar_band(ui, style);
    let painter = ui.painter().clone();

    // Create: Unity/Tuanjie's flat "+ ▾" toolbar menu. It targets the active
    // directory (the folder the content pane is showing), or the project root
    // when no folder is active.
    let directory = project
        .view
        .active
        .clone()
        .filter(|path| project.tree.get(path).is_some_and(Node::is_folder))
        .unwrap_or_default();
    let create_rect = toolbar::toolbar_create_rect(row, style);
    if let Some(choice) = toolbar::create_button(
        ui,
        style,
        "project-create",
        create_rect,
        project.file_types.create_entries(),
        &directory,
    ) {
        *command = Some(MenuCommand::Create {
            parent: choice.parent,
            name: choice.name,
            kind: choice.kind,
        });
    }
    let _ = toolbar::toolbar_separator(
        &painter,
        row,
        style,
        create_rect.right() + toolbar::TOOLBAR_RULE_GAP,
    );

    // Asset Libraries is a permanent toolbar toggle like the hidden-files eye,
    // not a search-scope segment: it stays visible with or without a search,
    // and its state lives in ProjectView so clearing the search or reopening
    // the panel does not reset it.
    if toolbar::libraries_toggle(
        ui,
        style,
        row,
        "project-toolbar-asset-libraries",
        project.view.include_libraries,
    ) {
        out.push(Action::Project(ProjectAction::SetIncludeLibraries(
            !project.view.include_libraries,
        )));
    }

    // Hidden files is Unity's eye toggle (the Project browser's own visibility
    // affordance): icon-only and square, two states. A label would read as a
    // text segment, and the open / crossed-out eye already answers the only
    // question a count could ("are hidden entries shown?").
    if toolbar::hidden_files_toggle(
        ui,
        style,
        row,
        "project-toolbar-hidden",
        project.view.show_hidden,
    ) {
        out.push(Action::Project(ProjectAction::SetShowHidden(
            !project.view.show_hidden,
        )));
    }

    // Search: starts just right of the band's centre and runs to the chrome
    // rule before the eye, so the glass and placeholder sit slightly right of
    // centre and the field's right edge reaches the toolbar's right end. On a
    // narrow panel it collapses instead of overlapping the eye.
    if let Some(search_rect) = toolbar::toolbar_search_rect(row, style) {
        let field_style = style.search_field();
        search.show_field(ui, search_id, &field_style, search_rect);
    }

    row
}

/// Row interactions: the triangle toggles, a click selects, a double click opens.
///
/// Order matters: egui reports `clicked` and `double_clicked` on the second press
/// of a double click, so the double click is handled first and the single click
/// only when it is not one.
fn row_actions(
    project: &ProjectState,
    output: &TreeOutput<NodeId>,
    modifiers: egui::Modifiers,
    menu: &mut Option<RowMenu>,
    search: &mut SearchSession,
    out: &mut UiOut,
) {
    if let Some(id) = output.expander_toggled
        && let Some(node) = project.tree.node(id)
    {
        out.push(Action::Project(ProjectAction::ToggleFolder {
            path: node.path.clone(),
        }));
    }
    if let Some(id) = output.double_clicked {
        if let Some(node) = project.tree.node(id) {
            if node.is_folder() {
                // Navigating in the tree asks for that folder's contents, not
                // the search hits that were on screen.
                search.close_for_navigation();
                out.push(Action::Project(ProjectAction::Navigate {
                    path: node.path.clone(),
                }));
            } else {
                out.push(Action::Project(ProjectAction::OpenRequested {
                    path: node.path.clone(),
                }));
            }
        }
    } else if let Some(id) = output.clicked
        && let Some(node) = project.tree.node(id)
    {
        // The desktop selection gestures: Shift extends from core's anchor (the
        // row the last click or keyboard move picked; it lives with the
        // selection so it survives a rescan and a closed/reopened panel), Ctrl
        // toggles one row, a plain click replaces and re-anchors.
        let gesture = SelectGesture::tree_click(project, &node.path, modifiers);
        out.push(Action::Project(gesture.into_action()));
        // Unity clears an All / In Assets / In Packages search when a tree row
        // is picked and lets it keep filtering only in Selected folder scope.
        if search.is_active() && search.scope() != SearchScope::SelectedFolder {
            search.close_for_navigation();
        }
    }

    // Unity's rule: right-clicking a row selects it unless it is already part of
    // a multi-selection, and opens the menu at the pointer.
    if let Some(id) = output.secondary_clicked
        && let Some(node) = project.tree.node(id)
    {
        if let Some(gesture) = SelectGesture::secondary_click(project, Pane::Tree, &node.path) {
            out.push(Action::Project(gesture.into_action()));
            if search.is_active() && search.scope() != SearchScope::SelectedFolder {
                search.close_for_navigation();
            }
        }
        *menu = Some(RowMenu {
            path: node.path.clone(),
            pos: output.secondary_pos.unwrap_or_else(|| pos2(0.0, 0.0)),
            open: true,
            pane: Pane::Tree,
            background: false,
        });
    }
}

/// The row context menu, drawn where the right click landed.
///
/// The widget reports secondary_clicked and the pointer position; the menu
/// itself is the panel's, because a menu is actions and the widget has no
/// concept of an action.
#[allow(clippy::too_many_arguments)]
fn row_context_menu(
    ui: &mut Ui,
    project: &ProjectState,
    tags: &kairos_editor_core::project::TagState,
    external: &ExternalLaunchersState,
    libraries: &kairos_editor_core::AssetLibrariesState,
    menu: &mut Option<RowMenu>,
    tag_menu: &mut tag_menu::TagMenuState,
    search: &mut SearchSession,
    rename: &mut Option<RenameEdit>,
    pending_create: &mut Option<PendingCreate>,
    delete_confirm: &mut Option<(u64, DeleteDialog)>,
    out: &mut UiOut,
) {
    let Some(state) = menu.as_mut() else {
        tag_menu.reset();
        return;
    };
    let path = state.path.clone();
    let pos = state.pos;
    let pane = state.pane;
    let background = state.background;
    let Some(targets) = BrowserMenuTargets::resolve(project, path.clone(), background) else {
        // The row vanished under the menu (a watcher rescan): drop it whole.
        *menu = None;
        tag_menu.reset();
        return;
    };
    let mut check = None;
    let mut command: Option<MenuCommand> = None;
    let mut open = state.open;
    let menu_style = browser_menu::menu_style();
    let tag_targets = targets.tag_targets.clone();
    // Whether the popup was shown this pass is egui's business; the caller only
    // reads the open flag back.
    let _ = menu::context_menu(ui, &menu_style, &path, pos, &mut open, |ui| {
        if let Some(origin) = targets
            .single_file
            .as_ref()
            .and_then(|path| libraries.provenance_for_path(path.as_str()))
            && let Some(row) = libraries.library(origin.library)
            && row.snapshot.is_some()
            && !row.scanning
            && menu::menu_item(ui, "Check for Updates…").clicked()
        {
            check = Some(AssetLibrariesAction::CheckAssetUpdatesRequested {
                library: origin.library,
                entry: origin.entry,
            });
        }
        let tag_ui = |ui: &mut Ui| {
            if tag_targets.is_empty() {
                return;
            }
            let choices = project_tag_choices(&tags.index, libraries);
            let counts = tag_menu::selected_counts(&tags.index, &tag_targets);
            let mut tag_action = None;
            menu::submenu(ui, "Tag", |ui| {
                tag_action = tag_menu::contents(
                    ui,
                    tag_menu,
                    &choices,
                    &counts,
                    tag_targets.len(),
                    tags.ready && !tags.loading,
                    tags.writing(),
                );
            });
            if let Some(tag_menu::TagMenuAction::Set { tag, attach }) = tag_action {
                out.push(Action::Assets(AssetAction::SetTagRequested {
                    paths: tag_targets.clone(),
                    tag,
                    attach,
                }));
            }
        };
        if let Some(picked) = browser_menu::items(
            ui,
            project,
            external,
            &targets,
            BrowserMenuCapabilities::EDITABLE,
            tag_ui,
        ) {
            command = Some(picked);
        }
    });

    // A picked item closes the menu; so does egui (outside click, Escape), which
    // writes false through the open flag.
    state.open = open && command.is_none() && check.is_none();
    if let Some(action) = check {
        out.push(Action::AssetLibraries(action));
    }
    if !state.open {
        *menu = None;
        tag_menu.reset();
    }
    if let Some(command) = command {
        apply_menu_command(
            ui,
            project,
            command,
            pane,
            background,
            search,
            rename,
            pending_create,
            delete_confirm,
            out,
        );
    }
}

/// Apply one picked menu item.
#[allow(clippy::too_many_arguments)]
fn apply_menu_command(
    ui: &mut Ui,
    project: &ProjectState,
    command: MenuCommand,
    pane: Pane,
    background: bool,
    search: &mut SearchSession,
    rename: &mut Option<RenameEdit>,
    pending_create: &mut Option<PendingCreate>,
    delete_confirm: &mut Option<(u64, DeleteDialog)>,
    out: &mut UiOut,
) {
    match command {
        MenuCommand::Open { targets } => {
            if let [only] = targets.as_slice()
                && project.tree.get(only).is_some_and(Node::is_folder)
            {
                // A single folder's Open is Enter: the same Navigate as a
                // double-click. Batch navigation would have no unambiguous
                // current folder, so only selected files are opened in a
                // multi-selection (the menu only offers it for one folder).
                out.push(Action::Project(ProjectAction::Navigate {
                    path: only.clone(),
                }));
            } else {
                for path in targets {
                    if project
                        .tree
                        .get(&path)
                        .is_some_and(|node| !node.is_folder())
                    {
                        out.push(Action::Project(ProjectAction::OpenRequested { path }));
                    }
                }
            }
        }
        MenuCommand::Import { .. } => {
            // The Project panel's own rows are not library entries; only the
            // Library Browser offers Import to Project… through this menu.
        }
        MenuCommand::Publish { paths } => {
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::PublishDialogRequested { paths },
            ));
        }
        MenuCommand::OpenWith { path, target } => {
            out.push(Action::Project(ProjectAction::OpenWithRequested {
                path,
                target,
            }));
        }
        MenuCommand::OpenWithBrowse { path } => {
            out.push(Action::Project(ProjectAction::OpenWithBrowseRequested {
                path,
            }));
        }
        MenuCommand::Create { parent, name, kind } => {
            if pane == Pane::Content {
                // Creating from the content pane leaves the search so the new
                // row is visible to start its inline rename; a folder from a
                // search result is opened first so the row lands on screen.
                search.close_for_navigation();
                if project.view.active.as_ref() != Some(&parent) {
                    out.push(Action::Project(ProjectAction::Navigate {
                        path: parent.clone(),
                    }));
                }
            }
            // Arm the auto-rename only for a create that can produce a row. A
            // refused one (the parent is gone, a sister owns the name) never
            // produces a row and asks for no rescan, so the wait would never
            // end — and the path it watches is the very sister that made the
            // name unavailable.
            if let Ok(file_name) = FileName::for_create(name, kind)
                && create_can_produce_row(project, &parent, &file_name)
            {
                *pending_create = Some(PendingCreate {
                    path: parent.child_name(&file_name),
                    generation: project.scan.generation,
                    pane,
                });
            }
            // The request goes out either way: a refused name is the reducer's
            // message to show in the status bar.
            out.push(Action::Assets(AssetAction::CreateRequested {
                parent,
                name: name.to_owned(),
                kind,
            }));
        }
        MenuCommand::Rename { path } => {
            if let Some(node) = project.tree.get(&path) {
                // The folder shown in the content pane has no cell of its own,
                // so its folder-level menu edits the matching tree row just as
                // right-clicking that row in the tree would.
                let target_pane = if background { Pane::Tree } else { pane };
                if background {
                    // The active folder's row may be scrolled out of view; bring
                    // it back so its editor actually gets drawn and focused.
                    search.reveal_now(path.clone());
                }
                *rename = Some(RenameEdit::for_node(node, target_pane));
            }
        }
        // The panel does not own the OS clipboard: it asks egui to put a string
        // there, the same call a text field's Ctrl+C makes.
        MenuCommand::CopyPath { path } => ui.ctx().copy_text(path.to_string()),
        MenuCommand::Reveal { path } => {
            out.push(Action::Project(ProjectAction::RevealRequested { path }));
        }
        MenuCommand::Delete { paths } => {
            *delete_confirm = Some((
                project.scan.generation,
                DeleteDialog {
                    paths,
                    offset: Vec2::ZERO,
                },
            ));
        }
    }
}

/// Whether a create of this validated name under `parent` can produce a row.
///
/// The caller has already turned the input into a [`FileName`], so only the
/// tree can still refuse the create: the parent is gone or a sister uses the
/// name. A refused create asks for no host work — no row and no rescan — and
/// arming the pending wait for one would leave it watching a row that cannot
/// appear. The sister that owns the name is exactly the row the rename must not
/// steal. The reducer repeats these checks — this one is what keeps the wait
/// honest (the split T7 uses for a move).
fn create_can_produce_row(project: &ProjectState, parent: &RelPath, name: &FileName) -> bool {
    let Some(parent_id) = project.tree.find(parent) else {
        return false;
    };
    if !project.tree.node(parent_id).is_some_and(Node::is_folder) {
        return false;
    }
    let sisters = project
        .tree
        .children(parent_id)
        .iter()
        .filter_map(|id| project.tree.node(*id))
        .map(Node::name);
    !name.collides_with(sisters, None)
}

/// Start the inline rename of a freshly created row once it exists.
///
/// The reducer's completion rescans; this waits for that walk to put the row in
/// the tree and then hands the name to the row editor. A failed create never
/// produces the row, but its completion asks for the same rescan (`fs_completed`
/// does it on both outcomes), so the walk that lands instead of the row is the
/// end of the wait.
///
/// The wait is expressed in scan requests rather than in passes, which is what
/// makes it independent of the display's refresh rate and of how long a walk
/// takes on this project; a walk that was already in flight when the create was
/// asked for cannot end it, because it may have read the directory before the
/// entry existed.
fn pending_create_ready(
    project: &ProjectState,
    pending: &mut Option<PendingCreate>,
    rename: &mut Option<RenameEdit>,
) {
    let Some(create) = pending.as_mut() else {
        return;
    };
    if rename.is_some() {
        // The user is renaming something else; do not steal the editor.
        return;
    }
    if let Some(node) = project.tree.get(&create.path) {
        *rename = Some(RenameEdit::for_node(node, create.pane));
        *pending = None;
        return;
    }
    // No row yet. `running` is cleared only by an accepted completion, so a
    // newer request whose walk has landed means the rescan this create asked
    // for is in the tree — and the row is not: the create failed.
    if project.scan.generation > create.generation && !project.scan.running {
        *pending = None;
    }
}

/// The inline editor's three endings, applied to the panel's rename state.
///
/// Commit and cancel come from the widget (Enter or blur, Escape); the panel
/// validates and decides whether the editor closes. A rejected name keeps it
/// open with the message in the status bar, so the user can fix the text instead
/// of retyping the whole gesture.
fn edit_actions(
    project: &ProjectState,
    committed: bool,
    cancelled: bool,
    rename: &mut Option<RenameEdit>,
    out: &mut UiOut,
) {
    let Some(edit) = rename.as_ref() else {
        return;
    };
    let Some(node) = project.tree.get(&edit.path) else {
        // The row vanished under the editor (a watcher rescan): close it.
        *rename = None;
        return;
    };
    if cancelled {
        *rename = None;
        return;
    }
    if !committed {
        return;
    }
    let path = edit.path.clone();
    let buffer = edit.buffer.clone();
    // The buffer is the name without its extension, so it is validated as a name
    // on its own: an empty buffer would otherwise build ".png", which is a valid
    // hidden file name rather than the error the user made.
    if let Err(error) = FileName::parse(&buffer) {
        if let Some(edit) = rename.as_mut() {
            edit.error = Some(error.message());
        }
        return;
    }
    // Put the original extension back: the editor only held the stem, so a
    // rename cannot drop or change a file's type. Both panes follow this rule.
    let name = match (node.is_folder(), rows::suffix(node.name())) {
        (false, Some(extension)) => format!("{buffer}.{extension}"),
        _ => buffer,
    };
    let name = match FileName::parse(&name) {
        Ok(name) => name,
        Err(error) => {
            if let Some(edit) = rename.as_mut() {
                edit.error = Some(error.message());
            }
            return;
        }
    };
    let unchanged = node.name() == name.as_str();
    *rename = None;
    if !unchanged {
        out.push(Action::Assets(AssetAction::RenameRequested {
            path,
            name: name.to_string(),
        }));
    }
}

fn import_destination_for_hit(
    project: &ProjectState,
    libraries: &kairos_editor_core::AssetLibrariesState,
    hit: &kairos_editor_core::project::LibraryHit,
) -> String {
    let fallback = project
        .view
        .active
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    let Some(snapshot) = libraries
        .library(hit.library)
        .and_then(|row| row.snapshot.as_ref())
    else {
        return fallback;
    };
    kairos_editor_core::asset_libraries::default_import_destination(
        &project.tree,
        snapshot,
        &[hit.entry().guid],
        &fallback,
    )
}

/// The context menu for one cross-library search hit: import or copy its
/// library-relative path. A hit is not a project row, so it never gets the
/// standard Project context menu.
fn library_hit_menu(
    ui: &mut Ui,
    frame: &Frame,
    state: &mut Option<LibraryHitMenu>,
    out: &mut UiOut,
) {
    let Some(open_state) = state.as_mut() else {
        return;
    };
    let mut open = open_state.open;
    let pos = open_state.pos;
    let can_reveal = frame
        .state
        .asset_libraries
        .library(open_state.library)
        .is_some_and(|row| matches!(row.binding.source, LibrarySource::Local { .. }));
    let menu_style = browser_menu::menu_style();
    let mut command: Option<usize> = None;
    let _ = menu::context_menu(
        ui,
        &menu_style,
        "project-library-hit-context",
        pos,
        &mut open,
        |ui| {
            if menu::menu_item(ui, "Import to Project…").clicked() {
                command = Some(0);
            }
            if menu::menu_item(ui, "Copy Path").clicked() {
                command = Some(1);
            }
            if can_reveal && menu::menu_item_enabled(ui, "Reveal in Library", can_reveal).clicked()
            {
                command = Some(2);
            }
        },
    );
    open_state.open = open && command.is_none();
    let Some(command) = command else {
        if !open_state.open {
            *state = None;
        }
        return;
    };
    let Some(menu_state) = state.take() else {
        return;
    };
    match command {
        0 => {
            let fallback = frame
                .state
                .project
                .view
                .active
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default();
            let destination = frame
                .state
                .asset_libraries
                .library(menu_state.library)
                .and_then(|row| row.snapshot.as_ref())
                .map(|snapshot| {
                    kairos_editor_core::asset_libraries::default_import_destination(
                        &frame.state.project.tree,
                        snapshot,
                        &[menu_state.guid],
                        &fallback,
                    )
                })
                .unwrap_or(fallback);
            out.push(Action::AssetLibraries(
                AssetLibrariesAction::ImportDialogRequested {
                    library: menu_state.library,
                    guids: vec![menu_state.guid],
                    destination,
                },
            ));
        }
        1 => ui
            .ctx()
            .copy_text(format!("{} / {}", menu_state.library_name, menu_state.path)),
        2 => {
            if let Ok(path) = RelPath::parse(&menu_state.path) {
                out.push(Action::AssetLibraries(
                    AssetLibrariesAction::RevealRequested {
                        library: menu_state.library,
                        path,
                    },
                ));
            }
        }
        _ => {}
    }
}

/// The delete confirmation dialog (D5: files and folders both ask first).
///
/// It is a panel-local dialog, not core state: a half-open confirmation must not
/// survive closing the tab. Enter presses Cancel, because the danger button is
/// never the default.
fn delete_dialog(
    ui: &mut Ui,
    frame: &Frame,
    delete_confirm: &mut Option<(u64, DeleteDialog)>,
    out: &mut UiOut,
) {
    let Some((generation, dialog)) = delete_confirm.as_mut() else {
        return;
    };
    // The modal can outlive a watcher rescan. Never apply a decision
    // about an older tree to a new occupant at the same path.
    let scan = &frame.state.project.scan;
    if scan.running || *generation != scan.generation || !frame.state.assets.records.ready() {
        *delete_confirm = None;
        out.push(Action::Project(ProjectAction::Failed {
            message: "Project changed. Review the selection before deleting.".into(),
        }));
        return;
    }
    let paths = dialog.paths.clone();
    let body = if paths.len() == 1 {
        format!(
            "Delete \"{}\"?\n\nIt will be moved to the recycle bin.",
            paths[0].name()
        )
    } else {
        format!(
            "Delete {} items?\n\nThey will be moved to the recycle bin.",
            paths.len()
        )
    };
    let style = frame.modal_style();
    // The dialog is a window: its title strip drags it, and the panel owns the
    // remembered offset so reopening it starts centred again.
    let choice = Modal::new("project-delete", "Delete", &body)
        .buttons(&[
            ModalButton::new("Cancel", ModalRole::Default),
            ModalButton::new("Delete", ModalRole::Danger),
        ])
        .show_draggable(ui, &style, &mut dialog.offset);
    match choice {
        Some(ModalChoice::Button(1)) => {
            *delete_confirm = None;
            out.push(Action::Assets(AssetAction::DeleteRequested { paths }));
        }
        Some(_) => *delete_confirm = None,
        None => {}
    }
}

/// Apply one shared keyboard outcome to the ProjectPanel's action outbox and
/// local edit dialogs.
fn apply_key_outcome_project(
    project: &ProjectState,
    outcome: browser_keyboard::BrowserKeyOutcome,
    rename: &mut Option<RenameEdit>,
    delete_confirm: &mut Option<(u64, DeleteDialog)>,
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
        let gesture = SelectGesture::from_paths(selection.pane, selection.paths, selection.mode);
        out.push(Action::Project(gesture.into_action()));
    }
    if let Some(path) = toggle_folder {
        out.push(Action::Project(ProjectAction::ToggleFolder { path }));
    }
    if let Some(path) = navigate {
        out.push(Action::Project(ProjectAction::Navigate { path }));
    }
    if let Some(path) = open_file {
        out.push(Action::Project(ProjectAction::OpenRequested { path }));
    }
    if let Some(intent) = rename_intent
        && let Some(node) = project.tree.get(&intent.path)
    {
        *rename = Some(RenameEdit::for_node(node, intent.pane));
    }
    if let Some(paths) = delete {
        *delete_confirm = Some((
            project.scan.generation,
            DeleteDialog {
                paths,
                offset: Vec2::ZERO,
            },
        ));
    }
}

/// The content pane's pointer results: selection (which never moves `active`),
/// open, context menu and background click.
fn content_actions(
    project: &ProjectState,
    items: &[NodeId],
    output: &ContentOutput,
    modifiers: egui::Modifiers,
    menu: &mut Option<RowMenu>,
    search: &mut SearchSession,
    out: &mut UiOut,
) {
    if let Some(id) = output.double_clicked {
        if let Some(node) = project.tree.node(id) {
            if node.is_folder() {
                search.close_for_navigation();
                out.push(Action::Project(ProjectAction::Navigate {
                    path: node.path.clone(),
                }));
            } else {
                out.push(Action::Project(ProjectAction::OpenRequested {
                    path: node.path.clone(),
                }));
            }
        }
    } else if let Some(id) = output.clicked
        && let Some(node) = project.tree.node(id)
    {
        let gesture = SelectGesture::content_click(project, items, &node.path, modifiers);
        out.push(Action::Project(gesture.into_action()));
    }

    if output.background_clicked && !project.view.selection.is_empty() {
        out.push(Action::Project(
            SelectGesture::clear_content().into_action(),
        ));
    }

    if let Some(id) = output.secondary_clicked
        && let Some(node) = project.tree.node(id)
    {
        if let Some(gesture) = SelectGesture::secondary_click(project, Pane::Content, &node.path) {
            out.push(Action::Project(gesture.into_action()));
        }
        *menu = Some(RowMenu {
            path: node.path.clone(),
            pos: output.secondary_pos.unwrap_or_else(|| pos2(0.0, 0.0)),
            open: true,
            pane: Pane::Content,
            background: false,
        });
    }

    if output.background_secondary_clicked
        && output.secondary_clicked.is_none()
        && let Some(pos) = output.secondary_pos
    {
        *menu = Some(RowMenu {
            path: active_directory(project),
            pos,
            open: true,
            pane: Pane::Content,
            background: true,
        });
    }
}

/// The OS drag image for a project payload: the entry's own icon, or the
/// generic file icon for a multi-selection. Kept as the ProjectPanel-facing
/// name for the shared drag module so tests can pin the payload policy.
#[cfg(test)]
fn drag_out_preview_icon(
    project: &ProjectState,
    style: &ProjectStyle,
    sources: &[RelPath],
) -> Option<std::path::PathBuf> {
    browser_drag::preview_icon(project, style, &project.root, sources)
}

struct ProjectZoomSink<'a> {
    project: &'a ProjectState,
    out: &'a mut UiOut,
}

impl ZoomSink for ProjectZoomSink<'_> {
    fn current_icon_size(&self) -> f32 {
        self.project.view.content_icon_size
    }

    fn set_icon_size(&mut self, size: f32) {
        self.out
            .push(Action::Project(ProjectAction::SetContentIconSize(size)));
    }
}

/// The row under the two panes, split where they meet.
///
/// The left half belongs to the hierarchy: it counts the active directory's
/// directly visible items (or the search hits) and appends a truncation warning.
/// The right half belongs to the content pane: the selected item's path sits at
/// its left, the icon-size zoom slider at its right, and a failure (inline rename
/// rejection first, then the last host error) replaces the path when there is
/// one — a failure is the one thing that must not be silent.
#[allow(clippy::too_many_arguments)]
fn status_bar(
    ui: &mut Ui,
    style: &ProjectStyle,
    project: &ProjectState,
    tags: &kairos_editor_core::project::TagState,
    search: &SearchSession,
    item_count: usize,
    library_count: usize,
    library_mode: bool,
    selection_detail: &str,
    rect: Rect,
    boundary: f32,
    local_error: Option<&str>,
    zoom: &mut ZoomControl,
    out: &mut UiOut,
) {
    browser_shell::status_chrome(ui, style, rect, boundary);

    let mut left = if search.is_active() && library_mode {
        let total = item_count + library_count;
        format!("{total} results · {library_count} in libraries")
    } else {
        browser_shell::count_label(search.is_active(), item_count)
    };
    if search.is_active() && tags.loading {
        left.push_str(" · tags loading…");
    }
    if project.scan.truncated || project.tree.truncated() {
        left.push_str(" · truncated");
    }

    // Content half: [selected path / error] ............ [zoom slider].
    let slider_rect = zoom_slider_rect(rect, boundary, style);
    let error = local_error.or(project.error.as_ref().map(|error| error.message.as_str()));
    browser_shell::status_text(
        ui,
        style,
        rect,
        boundary,
        &left,
        selection_detail,
        error,
        slider_rect.left() - 8.0,
    );

    let mut sink = ProjectZoomSink { project, out };
    zoom.show(ui, style, slider_rect, "project-zoom-slider", &mut sink);
}

#[cfg(test)]
mod tests {
    use super::toolbar::{
        CREATE_CARET_HEIGHT, CREATE_CARET_WIDTH, CREATE_GLYPH_GAP, CREATE_PLUS_SIZE,
        SEARCH_CENTER_SHIFT, SEARCH_FIELD_MIN_WIDTH, toolbar_create_rect, toolbar_eye_rect,
        toolbar_libraries_rect, toolbar_search_rect,
    };
    use super::*;
    use crate::frame::HostView;
    use crate::shared_style::SharedStyles;
    use egui::{Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, vec2};
    use kairos_editor_core::EditorState;
    use kairos_editor_core::project::{
        CONTENT_ICON_DEFAULT, CreateKind, NodeKind, ScanEntry, SelectMode, TagIndex,
    };
    use kairos_editor_core::{
        DetectedApp, DetectedAppKind, LauncherKey, LauncherProgram, LauncherTarget, ResolvedTarget,
    };
    use kairos_editor_widgets::modal::ModalStyle;
    use kairos_editor_widgets::style::Style;

    /// A canonical test path; `parse` is the only public constructor.
    fn rel(path: impl AsRef<str>) -> RelPath {
        RelPath::parse(path.as_ref()).expect("test path is canonical")
    }

    fn install_tags(harness: &mut ProjectHarness, records: &[(&str, &[&str])]) {
        let records = records.iter().map(|(path, tags)| {
            (
                rel(*path),
                tags.iter().map(|tag| tag.to_string()).collect::<Vec<_>>(),
            )
        });
        harness.state.assets.tags.index = TagIndex::from_records(records, 1);
        harness.state.assets.tags.ready = true;
    }

    /// Build a minimal local-Library snapshot with real entries for the
    /// cross-library search tests. Each tuple is `(path, asset_type, tags)`.
    fn library_snapshot(
        id: kairos_editor_asset_library::LibraryId,
        name: &str,
        entries: &[(&str, &str, &[&str])],
    ) -> kairos_editor_asset_library::LibrarySnapshot {
        use kairos_editor_asset_library::{
            FileDigest, IndexState, LibraryEntry, LibraryFile, LibraryManifest, LibraryPath,
            LibraryRevision, LibrarySnapshot,
        };
        let rows = entries;
        let entries = rows
            .iter()
            .map(|(path, asset_type, _)| LibraryEntry {
                guid: kairos_asset::import::AssetGuid::new(),
                asset_type: kairos_asset::project::AssetTypeId::new(*asset_type),
                path: LibraryPath::parse(path).unwrap(),
                digest: None,
                dependencies: Vec::new(),
                source_family: None,
                importable: true,
            })
            .collect::<Vec<_>>();
        let files = rows
            .iter()
            .zip(&entries)
            .map(|((_, _, tags), entry)| LibraryFile {
                path: entry.path.clone(),
                digest: FileDigest::from_digest([1; 32]),
                tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
            })
            .collect::<Vec<_>>();
        LibrarySnapshot::new(kairos_editor_asset_library::SnapshotData {
            resolved_icon: None,
            manifest: LibraryManifest {
                format_version: 1,
                id,
                name: name.to_owned(),
                icon: None,
                description: None,
                content_root: LibraryPath::parse("res").unwrap(),
                authors: Vec::new(),
                license: None,
            },
            revision: LibraryRevision::new(format!("rev-{name}")),
            entries,
            source_families: Vec::new(),
            files,
            directories: Vec::new(),
            diagnostics: Vec::new(),
            index_state: IndexState::NotPresent,
        })
    }

    fn install_library(
        harness: &mut ProjectHarness,
        name: &str,
        entries: &[(&str, &str, &[&str])],
    ) -> kairos_editor_asset_library::LibraryId {
        use kairos_editor_asset_library::{BindingScope, LibraryBinding, LibraryId};
        use kairos_editor_core::asset_libraries::LibraryBindingState;
        let id = LibraryId::new();
        let snapshot = library_snapshot(id, name, entries);
        harness
            .state
            .asset_libraries
            .libraries
            .push(LibraryBindingState {
                binding: LibraryBinding::local(id, "D:/libraries/test"),
                scope: BindingScope::Local,
                snapshot: Some(snapshot),
                scanning: false,
                error: None,
                generation: 1,
            });
        id
    }

    /// The panel never reads the host in M2; an empty host keeps the harness
    /// honest about it.
    struct EmptyHost;

    impl HostView for EmptyHost {}

    const CANVAS: egui::Vec2 = egui::vec2(800.0, 600.0);

    /// One filled rect a frame painted, for geometry assertions.
    #[derive(Clone, Copy, Debug)]
    struct PaintedRect {
        rect: Rect,
        fill: egui::Color32,
        stroke: egui::Stroke,
    }

    fn flatten(shape: &egui::Shape, out: &mut Vec<PaintedRect>) {
        match shape {
            egui::Shape::Rect(rect) => out.push(PaintedRect {
                rect: rect.rect,
                fill: rect.fill,
                stroke: rect.stroke,
            }),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| flatten(shape, out)),
            _ => {}
        }
    }

    /// Every filled polygon a frame painted, with its bounding rect. Used by
    /// chrome tests to prove a vector glyph (the Create caret) was drawn inside
    /// its control instead of relying on a text glyph.
    fn painted_polygons(output: &FullOutput) -> Vec<(Rect, egui::Color32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(Rect, egui::Color32)>) {
            match shape {
                egui::Shape::Path(path) if path.points.len() >= 3 => {
                    out.push((Rect::from_points(&path.points), path.fill));
                }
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

    /// Every text run a frame painted.
    fn painted_texts(output: &FullOutput) -> Vec<String> {
        fn walk(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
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

    fn entry(path: &str, kind: NodeKind) -> ScanEntry {
        ScanEntry {
            path: rel(path),
            kind,
        }
    }

    /// A panel wired to a fixed snapshot:
    ///
    /// `res` (folder) > `res/models` (folder) + `res/readme.md`, then `Library`
    /// (the system directory, which sorts last). Sorted root rows are
    /// `[res, Library]`; expanding `res` appends `models` and `readme.md`.
    struct ProjectHarness {
        ctx: egui::Context,
        state: EditorState,
        panel: ProjectPanel,
        shared_styles: SharedStyles,
        out: UiOut,
        time: f64,
    }

    impl ProjectHarness {
        fn new(expanded: &[&str]) -> Self {
            let mut state = EditorState::default();
            state.project = ProjectState::at("D:/project");
            state.project.tree.assemble(
                &[
                    entry("res", NodeKind::Folder),
                    entry("res/models", NodeKind::Folder),
                    entry("res/models/Suzanne.png", NodeKind::File),
                    entry("res/readme.md", NodeKind::File),
                    entry("Library", NodeKind::Folder),
                    entry("Library/Logs", NodeKind::Folder),
                ],
                &[String::from("Library")],
                false,
            );
            for path in expanded {
                state.project.view.expanded.insert(rel(*path));
            }
            Self::from_state(state)
        }

        /// A richer snapshot for the content-grid and search tests: two
        /// materials plus a texture under `res/materials`, a dot file, and a
        /// texture inside `Library/Logs` so every scope has something to find.
        fn content_fixture() -> Self {
            let mut state = EditorState::default();
            state.project = ProjectState::at("D:/project");
            state.project.tree.assemble(
                &[
                    entry("res", NodeKind::Folder),
                    entry("res/models", NodeKind::Folder),
                    entry("res/models/Suzanne.png", NodeKind::File),
                    entry("res/readme.md", NodeKind::File),
                    entry("res/materials", NodeKind::Folder),
                    entry("res/materials/red.mat", NodeKind::File),
                    entry("res/materials/blue.mat", NodeKind::File),
                    entry("res/materials/blue.png", NodeKind::File),
                    entry("res/.secret.txt", NodeKind::File),
                    entry("res/empty", NodeKind::Folder),
                    entry("Library", NodeKind::Folder),
                    entry("Library/Logs", NodeKind::Folder),
                    entry("Library/Logs/intro.png", NodeKind::File),
                ],
                &[String::from("Library")],
                false,
            );
            Self::from_state(state)
        }

        fn from_state(state: EditorState) -> Self {
            let mut harness = Self {
                ctx: egui::Context::default(),
                state,
                panel: ProjectPanel::default(),
                shared_styles: SharedStyles::default(),
                out: UiOut::new(),
                time: 0.0,
            };
            // egui hit-tests against the previous pass's widget rects, so the
            // first pointer event needs a frame of layout behind it.
            let _ = harness.frame_output(Vec::new());
            harness
        }

        fn frame_output(&mut self, events: Vec<Event>) -> FullOutput {
            self.frame_output_with_modifiers(events, Modifiers::NONE)
        }

        fn frame_output_with_modifiers(
            &mut self,
            events: Vec<Event>,
            modifiers: Modifiers,
        ) -> FullOutput {
            self.time += 0.016;
            let mut input = RawInput::default();
            input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, CANVAS));
            input.time = Some(self.time);
            // egui 0.36+ takes the modifier state from the event stream instead of
            // RawInput: a Ctrl+click has to set both the event and the pointer events.
            let mut events = events;
            events.insert(0, Event::ModifiersChanged(modifiers));
            input.events = events;
            let Self {
                ctx,
                state,
                panel,
                shared_styles,
                out,
                ..
            } = self;
            let frame = Frame::new(state, &EmptyHost, &shared_styles);
            kairos_editor_widgets::test_util::run_ui(&ctx, input, |ui| {
                panel.ui(ui, &frame, &mut *out)
            })
        }

        /// One frame's actions.
        fn actions(&mut self, events: Vec<Event>) -> Vec<Action> {
            let _ = self.frame_output(events);
            self.out.take()
        }

        /// One frame's actions, with keyboard modifiers held down.
        fn actions_with_modifiers(
            &mut self,
            events: Vec<Event>,
            modifiers: Modifiers,
        ) -> Vec<Action> {
            let _ = self.frame_output_with_modifiers(events, modifiers);
            self.out.take()
        }

        /// One frame's painted rects.
        fn painted(&mut self, events: Vec<Event>) -> Vec<PaintedRect> {
            let output = self.frame_output(events);
            let mut painted = Vec::new();
            for clipped in &output.shapes {
                flatten(&clipped.shape, &mut painted);
            }
            painted
        }

        fn painted_text(&mut self, events: Vec<Event>) -> Vec<String> {
            painted_texts(&self.frame_output(events))
        }

        /// A primary click spread over the press frame and the release frame,
        /// like a real pointer.
        fn click(&mut self, at: Pos2) -> Vec<Action> {
            let mut actions = self.actions(press(at));
            actions.extend(self.actions(release(at)));
            actions
        }

        /// Two clicks in quick succession: a double click on the second release.
        fn double_click(&mut self, at: Pos2) -> Vec<Action> {
            let mut actions = self.click(at);
            actions.extend(self.click(at));
            actions
        }

        /// A primary click carrying keyboard modifiers (Ctrl/Shift selection).
        fn click_with(&mut self, at: Pos2, modifiers: Modifiers) -> Vec<Action> {
            let mut actions = self.actions_with_modifiers(press_with(at, modifiers), modifiers);
            actions.extend(self.actions_with_modifiers(release_with(at, modifiers), modifiers));
            actions
        }

        /// One key press carrying modifiers.
        fn key_with(&mut self, key: egui::Key, modifiers: Modifiers) -> Vec<Action> {
            self.actions_with_modifiers(
                vec![Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                modifiers,
            )
        }

        /// A primary drag: press on `from`, move onto `to`, release there.
        fn drag(&mut self, from: Pos2, to: Pos2) -> Vec<Action> {
            let mut actions = self.actions(press(from));
            actions.extend(self.actions(vec![Event::PointerMoved(to)]));
            actions.extend(self.actions(release(to)));
            actions
        }

        /// A secondary (right) click spread over the press and release frames.
        fn right_click(&mut self, at: Pos2) -> Vec<Action> {
            let mut actions = self.actions(secondary_press(at));
            actions.extend(self.actions(secondary_release(at)));
            actions
        }

        /// Apply actions through the real reducer, as the app does between
        /// frames, then return what the panel drew next.
        fn apply(&mut self, actions: &[Action]) {
            for action in actions {
                let _ = kairos_editor_core::reduce(&mut self.state, action.clone());
            }
        }

        /// The rect of the frame's first text run equal to `label`.
        fn text_rect(&mut self, events: Vec<Event>, label: &str) -> Option<Rect> {
            let output = self.frame_output(events);
            text_rects(&output)
                .into_iter()
                .find(|(text, _)| text == label)
                .map(|(_, rect)| rect)
        }

        /// Click the centre of the centred toolbar search field.
        fn focus_search(&mut self) -> Vec<Action> {
            self.click(toolbar_search_center())
        }

        /// Focus the search field and type `text` into its (empty) query.
        fn type_search(&mut self, text: &str) -> Vec<Action> {
            let _ = self.focus_search();
            self.actions(vec![Event::Text(text.to_owned())])
        }

        /// Type into the search field without assuming focus (for Ctrl+F tests).
        fn type_text(&mut self, text: &str) -> Vec<Action> {
            self.actions(vec![Event::Text(text.to_owned())])
        }

        /// A click on the first painted text run equal to `label`, returning its
        /// actions and rect. Panics with the painted text list when it is absent.
        fn click_text(&mut self, label: &str) -> Vec<Action> {
            let rect = self
                .text_rect(Vec::new(), label)
                .unwrap_or_else(|| panic!("{label:?} is not painted"));
            self.click(rect.center())
        }

        fn texts(&mut self) -> Vec<String> {
            self.painted_text(Vec::new())
        }
    }

    fn press_with(pos: Pos2, modifiers: Modifiers) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers,
            },
        ]
    }

    fn release_with(pos: Pos2, modifiers: Modifiers) -> Vec<Event> {
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers,
        }]
    }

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

    fn secondary_release(pos: Pos2) -> Vec<Event> {
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Secondary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]
    }

    /// Every text run a frame painted, with the rect it occupies.
    fn text_rects(output: &FullOutput) -> Vec<(String, Rect)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
            match shape {
                egui::Shape::Text(text) => {
                    out.push((
                        text.galley.text().to_owned(),
                        Rect::from_min_size(text.pos, text.galley.size()),
                    ));
                }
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

    fn release(pos: Pos2) -> Vec<Event> {
        vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]
    }

    fn key(key: egui::Key) -> Vec<Event> {
        vec![Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }]
    }

    /// Vertical centre of row `index`: the toolbar band, its closing rule, then
    /// the tree's row pitch.
    fn row_center(index: usize) -> Pos2 {
        let style = ProjectStyle::dark();
        let toolbar = style.toolbar_height + style.separator_width;
        pos2(
            100.0,
            toolbar + style.row_height * index as f32 + style.row_height * 0.5,
        )
    }

    /// The toolbar search field's centre on the 800 px harness canvas. Derived
    /// from the same layout helper the toolbar uses, so moving or resizing the
    /// field cannot silently strand the tests on the old coordinates.
    fn toolbar_search_center() -> Pos2 {
        let style = ProjectStyle::dark();
        let row = Rect::from_min_size(Pos2::ZERO, vec2(CANVAS.x, style.toolbar_height));
        toolbar_search_rect(row, &style)
            .expect("the harness canvas leaves room for the search field")
            .center()
    }

    /// The centre of the search field's trailing clear strip.
    fn toolbar_search_clear_center() -> Pos2 {
        let style = ProjectStyle::dark();
        let row = Rect::from_min_size(Pos2::ZERO, vec2(CANVAS.x, style.toolbar_height));
        let rect = toolbar_search_rect(row, &style)
            .expect("the harness canvas leaves room for the search field");
        let field = style.search_field();
        pos2(
            rect.right() - field.padding_right.max(0.0) * 0.5,
            rect.center().y,
        )
    }

    /// The centre of the Asset Libraries icon toggle on the 800 px harness
    /// canvas, derived from the toolbar geometry.
    fn toolbar_libraries_center() -> Pos2 {
        let style = ProjectStyle::dark();
        let row = Rect::from_min_size(Pos2::ZERO, vec2(CANVAS.x, style.toolbar_height));
        toolbar_libraries_rect(row, &style).center()
    }

    /// The chevron hit box of the first row: left pad 4 plus the 13 px box.
    fn chevron(index: usize) -> Pos2 {
        pos2(10.0, row_center(index).y)
    }

    fn has_asset(actions: &[Action], wanted: &AssetAction) -> bool {
        actions.contains(&Action::Assets(wanted.clone()))
    }
    fn has(actions: &[Action], wanted: &ProjectAction) -> bool {
        actions
            .iter()
            .any(|action| action == &Action::Project(wanted.clone()))
    }

    fn detected_app(
        id: &'static str,
        label: &'static str,
        kind: DetectedAppKind,
        path: &'static str,
    ) -> DetectedApp {
        DetectedApp {
            id,
            label,
            kind,
            program: LauncherProgram::new(label, path),
        }
    }

    #[test]
    fn a_click_selects_the_row() {
        let mut harness = ProjectHarness::new(&[]);
        let actions = harness.click(row_center(0));
        assert!(has(
            &actions,
            &ProjectAction::Select {
                paths: vec![rel("res")],
                mode: SelectMode::Replace,
            }
        ));
        assert!(
            !has(&actions, &ProjectAction::Navigate { path: rel("res") }),
            "a single click must not navigate"
        );
    }

    #[test]
    fn a_double_click_opens_a_folder_and_a_file_differs() {
        let mut harness = ProjectHarness::new(&[]);
        let actions = harness.double_click(row_center(0));
        assert!(has(&actions, &ProjectAction::Navigate { path: rel("res") }));

        // With res expanded, row 2 is the file res/readme.md.
        let mut harness = ProjectHarness::new(&["res"]);
        let actions = harness.double_click(row_center(2));
        assert!(has(
            &actions,
            &ProjectAction::OpenRequested {
                path: rel("res/readme.md")
            }
        ));
        assert!(
            !has(
                &actions,
                &ProjectAction::Navigate {
                    path: rel("res/readme.md")
                }
            ),
            "a file opens, it does not navigate"
        );
    }

    #[test]
    fn the_chevron_toggles_without_selecting() {
        let mut harness = ProjectHarness::new(&[]);
        let actions = harness.click(chevron(0));
        assert!(has(
            &actions,
            &ProjectAction::ToggleFolder { path: rel("res") }
        ));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Project(ProjectAction::Select { .. }))),
            "clicking the chevron must not select the row"
        );
    }

    #[test]
    fn the_toolbar_toggles_hidden_files() {
        let mut harness = ProjectHarness::new(&[]);
        let actions = harness.click(pos2(CANVAS.x - 4.0, 10.0));
        assert!(has(&actions, &ProjectAction::SetShowHidden(true)));
    }

    /// The hidden-files toggle is Unity's eye icon, not a text segment: the bar
    /// paints no label for it, the on state fills the square, and clicking it
    /// while on asks for the files to be filtered again.
    #[test]
    fn the_hidden_files_toggle_is_an_eye_icon() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::new(&[]);
        let texts = harness.painted_text(Vec::new());
        assert!(
            !texts.iter().any(|text| text == "Hidden files"),
            "the eye replaces the text button: {texts:?}"
        );

        harness.state.project.view.show_hidden = true;
        let painted = harness.painted(Vec::new());
        assert!(
            painted
                .iter()
                .any(|painted| painted.fill == style.control_hover.to_egui()
                    && painted.rect.right() >= CANVAS.x - 1.0
                    && painted.rect.top() < 1.0
                    && painted.rect.height() >= style.toolbar_height - 0.5),
            "the open eye must sit on the toggle's active fill: {painted:?}"
        );

        let actions = harness.click(pos2(CANVAS.x - 10.0, 10.0));
        assert!(has(&actions, &ProjectAction::SetShowHidden(false)));
    }

    /// The Asset Libraries switch is a permanent icon-only toolbar toggle like
    /// the hidden eye: no text, default on, active fill, with a rule before it
    /// and the hidden eye's rule between them. Its state lives in ProjectView.
    #[test]
    fn the_asset_libraries_toggle_is_a_permanent_icon_and_defaults_on() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::content_fixture();
        let texts = harness.texts();
        assert!(
            !texts.iter().any(|text| text == "Asset Libraries"),
            "the toolbar toggle is icon-only, not a text segment: {texts:?}"
        );
        assert!(
            harness.state.project.view.include_libraries,
            "Asset Libraries search inclusion defaults to on"
        );

        let row = Rect::from_min_size(Pos2::ZERO, vec2(CANVAS.x, style.toolbar_height));
        let libraries = toolbar_libraries_rect(row, &style);
        let eye = toolbar_eye_rect(row, &style);
        let search = toolbar_search_rect(row, &style).expect("the 800 px bar has a search field");
        assert_eq!(libraries.width(), eye.width(), "same square as the eye");
        assert!(
            search.right() <= libraries.left() && libraries.right() < eye.left(),
            "order is search | Asset Libraries icon | hidden eye: {search:?} {libraries:?} {eye:?}"
        );

        let painted = harness.painted(Vec::new());
        assert!(
            painted
                .iter()
                .any(|painted| painted.fill == style.control_hover.to_egui()
                    && (painted.rect.center() - libraries.center()).length() < 1.0
                    && (painted.rect.width() - libraries.width()).abs() < 1.0),
            "the default on state paints the toggle's active fill: {painted:?}"
        );
        let output = harness.frame_output(Vec::new());
        let mut rects = Vec::new();
        for clipped in &output.shapes {
            flatten(&clipped.shape, &mut rects);
        }
        for x in [
            libraries.left() - style.separator_width,
            eye.left() - style.separator_width,
        ] {
            assert!(
                rects
                    .iter()
                    .any(|painted| painted.fill == style.separator.to_egui()
                        && painted.rect.width() <= style.separator_width + 0.5
                        && (painted.rect.center().x - x).abs() < 0.6
                        && (painted.rect.top() - row.top()).abs() < 0.6),
                "a toolbar rule separates the groups at x={x}: {rects:?}"
            );
        }
        assert!(
            (libraries.right() - (eye.left() - style.separator_width)).abs() < 0.01
                && (search.right() - (libraries.left() - style.separator_width)).abs() < 0.01,
            "the active toggle background sits flush between its two rules: {search:?} {libraries:?} {eye:?}"
        );

        let _ = harness.type_search("Suzanne");
        let _ = harness.key_with(egui::Key::Escape, Modifiers::NONE);
        assert!(
            harness.state.project.view.include_libraries,
            "clearing the search must not reset the toggle"
        );

        harness.panel = ProjectPanel::default();
        let _ = harness.frame_output(Vec::new());
        assert!(harness.state.project.view.include_libraries);
        let actions = harness.click(toolbar_libraries_center());
        assert!(has(&actions, &ProjectAction::SetIncludeLibraries(false)));
        harness.apply(&actions);
        assert!(
            !harness.state.project.view.include_libraries,
            "a reopened panel drives the persistent view state, not a private copy"
        );
        let actions = harness.click(toolbar_libraries_center());
        assert!(has(&actions, &ProjectAction::SetIncludeLibraries(true)));
        harness.apply(&actions);
        assert!(harness.state.project.view.include_libraries);
    }

    /// Unity/Tuanjie's Project toolbar has Create + Search + the two toggles;
    /// Collapse all / Refresh / Sync Sources / Export Changes belong to the main
    /// `Assets` menu now, not this bar.
    #[test]
    fn the_project_toolbar_keeps_create_search_and_the_toggles_only() {
        let mut harness = ProjectHarness::new(&[]);
        let texts = harness.painted_text(Vec::new());
        for gone in ["Collapse all", "Refresh", "Sync Sources", "Export Changes"] {
            assert!(
                !texts.iter().any(|text| text == gone),
                "the Project toolbar must not paint {gone:?}: {texts:?}"
            );
        }
        assert!(
            !texts.iter().any(|text| text == "+"),
            "the Create trigger is a painted glyph pair, not a text run: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Search"),
            "the search placeholder is painted: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "Asset Libraries"),
            "the Asset Libraries toggle is icon-only toolbar chrome: {texts:?}"
        );
    }

    /// The toolbar's `+` menu reuses the type table's Create entries and lands
    /// the new row in the active directory, ready for its inline rename.
    #[test]
    fn the_toolbar_create_menu_creates_in_the_active_directory() {
        let mut harness = ProjectHarness::new(&["res"]);
        harness.state.project.view.active = Some(rel("res"));
        let style = ProjectStyle::dark();
        let row = Rect::from_min_size(Pos2::ZERO, vec2(CANVAS.x, style.toolbar_height));
        let _ = harness.click(toolbar_create_rect(row, &style).center());
        harness.time += 2.0;
        let folder = harness
            .text_rect(Vec::new(), "Folder")
            .expect("Create > Folder is painted");
        let actions = harness.click(folder.center());
        assert!(has_asset(
            &actions,
            &AssetAction::CreateRequested {
                parent: rel("res"),
                name: String::from("New Folder"),
                kind: CreateKind::Folder,
            }
        ));
        assert!(
            harness
                .panel
                .pending_create
                .as_ref()
                .is_some_and(|create| create.pane == Pane::Content),
            "a toolbar create starts its inline rename in the content grid"
        );
    }

    #[test]
    fn the_library_row_gets_a_separator_above_it() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::new(&[]);
        let painted = harness.painted(Vec::new());
        let separator = style.separator.to_egui();
        let top = row_center(1).y - ProjectStyle::dark().row_height * 0.5;
        assert!(
            painted.iter().any(|painted| painted.fill == separator
                && (painted.rect.top() - top).abs() < 0.5
                && painted.rect.left() < 1.0
                && painted.rect.width() > 10.0),
            "the system directory needs a 1 px rule above it"
        );
    }

    #[test]
    fn the_selected_row_is_filled_with_the_selection_colour() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.view.selection.insert(rel("res"));
        let painted = harness.painted(Vec::new());
        assert!(
            painted
                .iter()
                .any(|painted| painted.fill == style.selected_bg.to_egui()
                    && (painted.rect.top() - row_center(0).y
                        + ProjectStyle::dark().row_height * 0.5)
                        .abs()
                        < 0.5),
            "the selected row must be filled"
        );
    }

    #[test]
    fn the_status_bar_counts_the_active_directory() {
        let mut harness = ProjectHarness::new(&[]);
        let texts = harness.painted_text(Vec::new());
        assert!(
            texts.iter().any(|text| text == "2 items"),
            "the root has res and Library: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "no selection"),
            "the selected path left the status bar on purpose: {texts:?}"
        );

        // res/models holds one file, so the count follows the active directory
        // rather than the root's two children.
        harness.state.project.view.active = Some(rel("res/models"));
        let texts = harness.painted_text(Vec::new());
        assert!(
            texts.iter().any(|text| text == "1 items"),
            "the count must follow the active directory: {texts:?}"
        );
    }

    #[test]
    fn the_breadcrumb_root_navigates() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.view.active = Some(rel("res"));
        // The right pane starts at the split fraction; its first crumb is the
        // project root, so clicking just inside the pane navigates to the root.
        let boundary = harness.state.project.view.tree_split * CANVAS.x;
        let style = ProjectStyle::dark();
        let actions = harness.click(pos2(
            boundary + 8.0,
            style.toolbar_height + style.separator_width + style.header_height * 0.5,
        ));
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::Navigate { path }) if path.is_root()
            )),
            "clicking the root crumb must navigate to the project root: {actions:?}"
        );
    }

    #[test]
    fn arrow_keys_move_the_selection_while_the_tree_has_focus() {
        let mut harness = ProjectHarness::new(&[]);
        // A click focuses the tree: the widget reports it on the same pass and
        // the panel remembers it for the next one.
        let _ = harness.click(row_center(0));
        let actions = harness.actions(key(egui::Key::ArrowDown));
        assert!(
            has(
                &actions,
                &ProjectAction::Select {
                    paths: vec![rel("Library")],
                    mode: SelectMode::Replace,
                }
            ),
            "ArrowDown moves the selection to the next visible row: {actions:?}"
        );
    }

    #[test]
    fn enter_opens_the_selected_file() {
        let mut harness = ProjectHarness::new(&["res"]);
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/readme.md"));
        // Focus the tree first.
        let _ = harness.click(row_center(0));
        let actions = harness.actions(key(egui::Key::Enter));
        assert!(has(
            &actions,
            &ProjectAction::OpenRequested {
                path: rel("res/readme.md")
            }
        ));
    }

    /// The content pane's header is its own chrome: a darker bar with a 1 px rule
    /// under it, so the breadcrumb reads as a header and not as body text.
    #[test]
    fn the_content_header_paints_its_own_bar_and_rule() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::new(&[]);
        let painted = harness.painted(Vec::new());
        let boundary = (harness.state.project.view.tree_split * CANVAS.x).round();
        let top = style.toolbar_height + style.separator_width;
        assert!(
            painted
                .iter()
                .any(|painted| painted.fill == style.header_bg.to_egui()
                    && painted.rect.left() >= boundary - 0.5
                    && (painted.rect.top() - top).abs() < 0.5
                    && painted.rect.height() >= style.header_height - 0.5),
            "the right pane's header must paint its own bar: {painted:?}"
        );
        assert!(
            painted
                .iter()
                .any(|painted| painted.fill == style.separator.to_egui()
                    && painted.rect.left() >= boundary - 0.5
                    && (painted.rect.top() - (top + style.header_height)).abs() < 0.5),
            "a 1 px rule closes the header"
        );
    }

    /// The project's toolbars close each segment with a 1 px rule (Console,
    /// Profiler); without them the labels read as plain text.
    #[test]
    fn the_toolbar_buttons_are_closed_by_chrome_rules() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::new(&[]);
        let painted = harness.painted(Vec::new());
        let rules: Vec<_> = painted
            .iter()
            .filter(|painted| {
                painted.fill == style.separator.to_egui()
                    && painted.rect.width() <= style.separator_width + 0.5
                    && painted.rect.top() < 1.0
                    && painted.rect.bottom() <= style.toolbar_height + 0.5
            })
            .collect();
        assert!(
            rules.len() >= 2,
            "the Create and right-aligned eye groups each need a rule: {rules:?}"
        );
    }

    /// Feedback round 3: Unity/Tuanjie's Create trigger is a flat, full-height
    /// toolbar segment rather than a small font `+` in a bordered face. It
    /// paints a bold 18 px plus and a smaller 9 × 6 caret as one centred pair;
    /// no outline or box is drawn, and hover uses the segment fill.
    #[test]
    fn the_create_button_is_unitys_flat_plus_and_caret_trigger() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::new(&[]);
        let output = harness.frame_output(Vec::new());
        let texts = painted_texts(&output);
        assert!(
            !texts.iter().any(|text| text == "+"),
            "the plus is a vector glyph, not a thin font run: {texts:?}"
        );

        let create = toolbar_create_rect(
            Rect::from_min_size(Pos2::ZERO, vec2(CANVAS.x, style.toolbar_height)),
            &style,
        );
        assert!(
            (create.height() - style.toolbar_height).abs() < 0.6,
            "the trigger is a full-height toolbar segment: {create:?}"
        );

        let painted = harness.painted(Vec::new());
        assert!(
            !painted.iter().any(|painted| {
                painted.rect == create
                    && (painted.stroke.width > 0.0
                        || painted.fill == style.background.to_egui()
                        || painted.fill == style.search_border.to_egui())
            }),
            "idle Create has no outer border or boxed face: {painted:?}"
        );

        // Two bars make the plus; their union is its full 18 × 18 ink box.
        let plus_bars: Vec<Rect> = painted
            .iter()
            .filter(|painted| {
                painted.fill == style.row_text.to_egui()
                    && create.contains(painted.rect.center())
                    && (painted.rect.width() >= CREATE_PLUS_SIZE - 0.6
                        || painted.rect.height() >= CREATE_PLUS_SIZE - 0.6)
            })
            .map(|painted| painted.rect)
            .collect();
        assert_eq!(
            plus_bars.len(),
            2,
            "the plus is painted from two bars: {plus_bars:?}"
        );
        let plus = Rect::from_points(
            &plus_bars
                .iter()
                .flat_map(|rect| [rect.min, rect.max])
                .collect::<Vec<_>>(),
        );
        assert!(
            (plus.width() - CREATE_PLUS_SIZE).abs() < 0.6
                && (plus.height() - CREATE_PLUS_SIZE).abs() < 0.6,
            "the plus ink box is {CREATE_PLUS_SIZE} px square: {plus:?}"
        );
        assert!(
            plus.height() >= style.toolbar_height * 0.6,
            "the plus dominates the toolbar band rather than reading as a small glyph: {plus:?}"
        );

        let caret = painted_polygons(&output)
            .into_iter()
            .find(|(rect, fill)| {
                *fill == style.row_text.to_egui()
                    && create.contains(rect.min)
                    && create.contains(rect.max)
                    && rect.width() >= 7.0
            })
            .expect("the Create trigger paints a filled dropdown caret");
        assert!(
            (caret.0.width() - CREATE_CARET_WIDTH).abs() < 0.6
                && (caret.0.height() - CREATE_CARET_HEIGHT).abs() < 0.6,
            "the caret is a legible {CREATE_CARET_WIDTH} × {CREATE_CARET_HEIGHT} triangle: {:?}",
            caret.0
        );
        assert!(
            caret.0.width() < plus.width() * 0.6 && caret.0.height() < plus.height() * 0.5,
            "the plus stays the primary glyph and the arrow smaller: plus {plus:?}, caret {:?}",
            caret.0
        );
        assert!(
            (caret.0.left() - plus.right() - CREATE_GLYPH_GAP).abs() < 0.6,
            "the caret sits snugly beside the plus: plus {plus:?}, caret {:?}",
            caret.0
        );
        assert!(
            (caret.0.center().y - plus.center().y).abs() < 0.6,
            "the plus and caret share a centre line: plus {plus:?}, caret {:?}",
            caret.0
        );
        let group_center = Rect::from_points(&[plus.min, plus.max, caret.0.min, caret.0.max])
            .center()
            .x;
        assert!(
            (group_center - create.center().x).abs() < 0.6,
            "the glyph pair is centred in its clickable segment: {group_center} vs {:?}",
            create.center()
        );

        // Hover paints the full-height segment fill, like a Profiler segment.
        let hovered = harness.painted(vec![Event::PointerMoved(create.center())]);
        assert!(
            hovered.iter().any(|painted| {
                painted.rect == create && painted.fill == style.control_hover.to_egui()
            }),
            "hovering the trigger fills its whole toolbar segment: {hovered:?}"
        );
    }

    /// Feedback round 3: the search field no longer stops at the middle of the
    /// band. It starts just right of centre (so the magnifier and placeholder
    /// read as slightly right of centre) and runs all the way to the chrome
    /// rule before the eye, so its right edge reaches the toolbar's right end.
    #[test]
    fn the_toolbar_search_field_starts_just_right_of_centre_and_reaches_the_eye_rule() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::new(&[]);
        let output = harness.frame_output(Vec::new());
        let painted = harness.painted(Vec::new());
        let field = painted
            .iter()
            .find(|painted| {
                painted.fill == style.search_bg.to_egui()
                    && painted.rect.width() > 100.0
                    && painted.rect.height() >= style.search_height - 0.5
                    && painted.rect.top() >= 0.0
                    && painted.rect.bottom() <= style.toolbar_height + 0.5
            })
            .expect("the toolbar paints the search field's fill");
        let row = Rect::from_min_size(Pos2::ZERO, vec2(CANVAS.x, style.toolbar_height));
        let eye = toolbar_eye_rect(row, &style);
        let libraries = toolbar_libraries_rect(row, &style);
        let right_edge = libraries.left() - style.separator_width;
        assert!(
            (field.rect.left() - (CANVAS.x * 0.5 + SEARCH_CENTER_SHIFT)).abs() < 0.6,
            "the field's left edge begins {SEARCH_CENTER_SHIFT} px right of centre: {:?}",
            field.rect
        );
        assert!(
            field.rect.left() > CANVAS.x * 0.5,
            "the magnifier strip starts to the right of the toolbar's centre: {:?}",
            field.rect
        );
        assert!(
            (field.rect.right() - right_edge).abs() < 0.6,
            "the field's right edge reaches the rule before the Asset Libraries toggle: {:?}",
            field.rect
        );
        assert!(
            field.rect.right() <= libraries.left() && libraries.right() < eye.left(),
            "the field stops before the Asset Libraries toggle, which sits left of the eye: {:?} vs {libraries:?} vs {eye:?}",
            field.rect
        );
        assert!(
            field.rect.width() > 300.0,
            "the field fills the right half of the 800 px bar: {:?}",
            field.rect
        );

        let placeholder = text_rects(&output)
            .into_iter()
            .find(|(text, _)| text == "Search")
            .expect("the field paints its placeholder")
            .1;
        assert!(
            placeholder.left() > CANVAS.x * 0.5,
            "the placeholder sits to the right of centre: {placeholder:?}"
        );
        assert!(
            placeholder.center().x < CANVAS.x * 0.5 + 80.0,
            "it is only slightly right of centre, not pushed to the far end: {placeholder:?}"
        );

        // No fixed 380 px cap any more: the field grows with the row, always
        // keeping the same left inset and ending on the toggle group's rule.
        for width in [1000.0, 1600.0] {
            let row = Rect::from_min_size(Pos2::ZERO, vec2(width, style.toolbar_height));
            let field = toolbar_search_rect(row, &style).expect("a wide row has room");
            let libraries = toolbar_libraries_rect(row, &style);
            assert!((field.left() - (width * 0.5 + SEARCH_CENTER_SHIFT)).abs() < 0.6);
            assert!((field.right() - (libraries.left() - style.separator_width)).abs() < 0.6);
            assert!(field.width() > 400.0, "width {width}: {:?}", field);
        }

        // On a 400 px panel it still starts right of centre and reaches the
        // right-hand rule; it only disappears when no 96 px query strip fits.
        let narrow = Rect::from_min_size(Pos2::ZERO, vec2(400.0, style.toolbar_height));
        let field = toolbar_search_rect(narrow, &style).expect("400 px still has room");
        let create = toolbar_create_rect(narrow, &style);
        let eye = toolbar_eye_rect(narrow, &style);
        let libraries = toolbar_libraries_rect(narrow, &style);
        assert!(field.left() >= create.right());
        assert!(field.right() <= libraries.left());
        assert!(
            libraries.right() < eye.left(),
            "the permanent Asset Libraries button sits between the field and the eye: {libraries:?} vs {eye:?}"
        );
        assert!(field.width() >= 100.0);
        assert!(
            field.left() > 200.0 && field.right() > 300.0,
            "the narrow field still starts right of centre and runs to the right: {field:?}"
        );
        let compact = Rect::from_min_size(Pos2::ZERO, vec2(380.0, style.toolbar_height));
        let field = toolbar_search_rect(compact, &style).expect("380 px fits a 99 px field");
        assert!(field.width() >= SEARCH_FIELD_MIN_WIDTH - 0.1);
        assert!(
            field.right() < toolbar_libraries_rect(compact, &style).left(),
            "the toggle must not overlap the search field at 380 px"
        );
        for width in [280.0, 200.0] {
            let tight = Rect::from_min_size(Pos2::ZERO, vec2(width, style.toolbar_height));
            let libraries = toolbar_libraries_rect(tight, &style);
            let eye = toolbar_eye_rect(tight, &style);
            assert!(
                libraries.right() <= eye.left(),
                "width {width}: the toggle stays clear of the eye"
            );
        }
        for width in [300.0, 280.0, 200.0, 120.0] {
            let tight = Rect::from_min_size(Pos2::ZERO, vec2(width, style.toolbar_height));
            assert!(
                toolbar_search_rect(tight, &style).is_none(),
                "width {width} leaves less than {SEARCH_FIELD_MIN_WIDTH} px"
            );
        }
    }

    /// Feedback round 3: the scopes follow the Profiler toolbar's segments.
    /// They are flat (no border, no rounded box), fill the header's full
    /// height, and are separated by dark full-height 1 px rules. Only the
    /// active segment paints a fill at rest; hover paints the same segment.
    #[test]
    fn the_search_scopes_are_flat_segments_with_dark_dividers() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::content_fixture();
        let _ = harness.type_search("Suzanne");
        let header_top = style.toolbar_height + style.separator_width;
        let header_bottom = header_top + style.header_height;

        let mut faces: Vec<(Rect, String)> = Vec::new();
        for tab in content::SCOPES {
            harness.panel.search.set_scope(tab.scope);
            let label = tab.label;
            let output = harness.frame_output(Vec::new());
            let mut painted = Vec::new();
            for clipped in &output.shapes {
                flatten(&clipped.shape, &mut painted);
            }
            let selected: Vec<Rect> = painted
                .iter()
                .filter(|painted| {
                    painted.fill == style.selected_bg.to_egui()
                        && painted.rect.top() >= header_top - 0.5
                        && painted.rect.bottom() <= header_bottom + 0.5
                        && (painted.rect.height() - style.header_height).abs() < 0.6
                })
                .map(|painted| painted.rect)
                .collect();
            assert_eq!(
                selected.len(),
                1,
                "only the active scope {label:?} paints selected_bg: {selected:?}"
            );
            let face = selected[0];
            assert!(
                (face.top() - header_top).abs() < 0.6
                    && (face.bottom() - header_bottom).abs() < 0.6,
                "the active scope fills the header's whole height, edge to edge: {face:?}"
            );
            assert!(
                !painted.iter().any(|painted| {
                    painted.stroke.width > 0.0
                        && painted.rect.top() >= header_top - 0.5
                        && painted.rect.bottom() <= header_bottom + 0.5
                        && painted.rect.height() > 1.0
                }),
                "scope buttons are borderless; no outline may be painted in the header"
            );
            assert!(
                !painted.iter().any(|painted| {
                    painted.fill == style.background.to_egui()
                        && painted.rect.top() >= header_top - 0.5
                        && painted.rect.bottom() <= header_bottom + 0.5
                        && painted.rect.height() > 20.0
                }),
                "resting scope buttons are transparent, not boxed faces"
            );
            let label_rect = text_rects(&output)
                .into_iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("scope label {label:?} is painted"))
                .1;
            assert!(
                (label_rect.center().x - face.center().x).abs() <= 1.5
                    && (label_rect.center().y - face.center().y).abs() <= 1.5,
                "the label is centred in its flat segment: {label_rect:?} vs {face:?}"
            );
            faces.push((face, label.to_owned()));
        }
        faces.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
        assert_eq!(
            faces
                .iter()
                .map(|(_, label)| label.as_str())
                .collect::<Vec<_>>(),
            vec!["All", "In Assets", "In Library", "Selected folder"],
            "the four segments keep Unity's order"
        );

        // Run one more frame for the divider pass (Selected folder selected).
        let output = harness.frame_output(Vec::new());
        let mut painted = Vec::new();
        for clipped in &output.shapes {
            flatten(&clipped.shape, &mut painted);
        }
        assert!(
            style.scope_divider.to_egui().r() < style.header_bg.to_egui().r(),
            "the scope rule must be a dark line against the header, like the Profiler's"
        );
        assert_ne!(
            style.scope_divider, style.breadcrumb_separator,
            "the old light breadcrumb slash colour is not the scope divider"
        );
        let mut dividers: Vec<Rect> = painted
            .iter()
            .filter(|painted| {
                painted.fill == style.scope_divider.to_egui()
                    && painted.rect.width() <= style.separator_width.max(1.0) + 0.5
                    && painted.rect.height() >= style.header_height - 0.5
                    && painted.rect.top() >= header_top - 0.5
                    && painted.rect.bottom() <= header_bottom + 0.5
            })
            .map(|painted| painted.rect)
            .collect();
        dividers.sort_by(|a, b| a.left().total_cmp(&b.left()));
        assert_eq!(
            dividers.len(),
            3,
            "the four scope segments are separated by three dark rules: {dividers:?}"
        );
        for (index, divider) in dividers.iter().enumerate() {
            assert!(
                (divider.top() - header_top).abs() < 0.6
                    && (divider.bottom() - header_bottom).abs() < 0.6,
                "divider {index} spans the full header height like the Profiler's rules: {divider:?}"
            );
            assert!(
                (divider.left() - faces[index].0.right()).abs() < 0.6
                    && (divider.right() - faces[index + 1].0.left()).abs() < 0.6,
                "divider {index} sits flush between its two segments: {divider:?}, {faces:?}"
            );
        }

        // Hovering a resting segment gives it the same full-height fill the
        // active one has, while the border stays absent.
        let hovered = harness.frame_output(vec![Event::PointerMoved(faces[0].0.center())]);
        let mut painted = Vec::new();
        for clipped in &hovered.shapes {
            flatten(&clipped.shape, &mut painted);
        }
        assert!(
            painted.iter().any(|painted| {
                painted.rect == faces[0].0 && painted.fill == style.control_hover.to_egui()
            }),
            "hovering All paints its flat segment: {painted:?}"
        );
    }

    /// The segmented scope row needs ~350 px. At the 160 px content minimum the
    /// old layout clipped `Selected folder` off the right edge; the header now
    /// collapses to one current-scope dropdown so every scope stays reachable.
    #[test]
    fn a_narrow_content_pane_uses_a_current_scope_dropdown_instead_of_clipping_tabs() {
        let mut harness = ProjectHarness::content_fixture();
        // The splitter clamps to min_content_width (160 px) at this split.
        harness.state.project.view.tree_split = 0.95;
        let _ = harness.type_search("Suzanne");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Search: In Assets"),
            "the compact trigger names the current scope: {texts:?}"
        );
        for label in ["All", "In Library", "Selected folder"] {
            assert!(
                !texts.iter().any(|text| text == label),
                "the full segmented row must not be clipped into view: {texts:?}"
            );
        }

        let trigger = harness
            .text_rect(Vec::new(), "Search: In Assets")
            .expect("the compact scope trigger is painted");
        let _ = harness.click(trigger.center());
        let texts = harness.texts();
        for label in ["All", "In Assets", "In Library", "Selected folder"] {
            assert!(
                texts.iter().any(|text| text == label),
                "the compact dropdown lists {label:?}: {texts:?}"
            );
        }

        // egui's click streak counts quick clicks at different positions as a
        // triple click; give the popup item its own time window.
        harness.time += 1.0;
        let actions = harness.click_text("Selected folder");
        assert!(
            actions.is_empty(),
            "changing scope is view state: {actions:?}"
        );
        assert_eq!(harness.panel.search.scope(), SearchScope::SelectedFolder);
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Search: Selected folder"),
            "the trigger follows the choice: {texts:?}"
        );
    }

    /// The status row is split where the panes meet: the count belongs to the
    /// hierarchy half, the content half is reserved for the icon-size slider.
    #[test]
    fn the_status_bar_is_split_under_the_two_panes() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::new(&[]);
        let painted = harness.painted(Vec::new());
        let boundary = (harness.state.project.view.tree_split * CANVAS.x).round();
        let top = CANVAS.y - style.status_height;
        assert!(
            painted
                .iter()
                .any(|painted| painted.fill == style.splitter_idle.to_egui()
                    && (painted.rect.left() - boundary).abs() < 0.5
                    && (painted.rect.top() - top).abs() < 0.5
                    && painted.rect.height() >= style.status_height - 0.5),
            "the status row must be split at the column boundary"
        );
    }

    /// Press the column splitter, drag right, release: the boundary must follow
    /// the pointer and the drag must write exactly one split action carrying the
    /// dragged fraction. Before the acceptance fix the mutated size was thrown
    /// away, so the action carried the old fraction and the boundary snapped
    /// back.
    #[test]
    fn dragging_the_column_splitter_moves_it_and_emits_one_action() {
        let mut harness = ProjectHarness::new(&[]);
        let boundary = 0.28 * CANVAS.x;
        let dragged = boundary + 60.0;
        let y = 200.0;

        let _ = harness.actions(press(pos2(boundary, y)));
        let _ = harness.actions(vec![Event::PointerMoved(pos2(dragged, y))]);

        // The next pass lays both panes out at the dragged width: the content
        // header starts where the splitter now is.
        let style = ProjectStyle::dark();
        let painted = harness.painted(Vec::new());
        assert!(
            painted
                .iter()
                .any(|painted| painted.fill == style.header_bg.to_egui()
                    && (painted.rect.left() - dragged).abs() < 1.0),
            "the panes must follow the drag, not snap back: {painted:?}"
        );

        let actions = harness.actions(release(pos2(dragged, y)));
        let splits: Vec<f32> = actions
            .iter()
            .filter_map(|action| match action {
                Action::Project(ProjectAction::SetTreeSplit(fraction)) => Some(*fraction),
                _ => None,
            })
            .collect();
        assert_eq!(splits.len(), 1, "one action on release: {actions:?}");
        assert!(
            (splits[0] - dragged / CANVAS.x).abs() < 0.01,
            "the action must carry the dragged fraction, got {splits:?}"
        );
    }

    /// Double-clicking the column splitter restores the default ratio (M2 known
    /// behaviour #2): it is one completed gesture, so one SetTreeSplit action,
    /// and the panes follow it on the next pass.
    #[test]
    fn double_clicking_the_column_splitter_restores_the_default_split() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.view.tree_split = 0.5;

        let actions = harness.double_click(pos2(0.5 * CANVAS.x, 200.0));
        for action in &actions {
            let _ = kairos_editor_core::reduce(&mut harness.state, action.clone());
        }
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SetTreeSplit(fraction))
                    if (*fraction - 0.28).abs() < 0.001
            )),
            "the reset must ask core for the default ratio: {actions:?}"
        );
        assert!(
            (harness.state.project.view.tree_split - 0.28).abs() < 0.001,
            "core lands on the default ratio"
        );

        let style = ProjectStyle::dark();
        let painted = harness.painted(Vec::new());
        assert!(
            painted
                .iter()
                .any(|painted| painted.fill == style.header_bg.to_egui()
                    && (painted.rect.left() - 0.28 * CANVAS.x).abs() < 1.0),
            "the next pass lays the panes out at the default boundary: {painted:?}"
        );
    }

    /// A state with more rows than the canvas can show, so scrolling matters.
    fn tall_state(rows: usize) -> EditorState {
        let mut state = EditorState::default();
        state.project = ProjectState::at("D:/project");
        let mut entries = vec![entry("res", NodeKind::Folder)];
        for index in 0..rows {
            entries.push(entry(&format!("res/item_{index:02}.png"), NodeKind::File));
        }
        state.project.tree.assemble(&entries, &[], false);
        state.project.view.expanded.insert(rel("res"));
        state
    }

    /// Closing and reopening the tab rebuilds the panel but core keeps the
    /// selection; the fresh instance must scroll that row back into view.
    #[test]
    fn reopening_the_panel_reveals_the_selection() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state = tall_state(80);
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/item_75.png"));
        // A reopened tab is a fresh panel instance with no scroll position.
        harness.panel = ProjectPanel::default();

        // The first pass queues the reveal; egui animates the scroll, so let the
        // clock jump and drain the animation before painting the next frame.
        let _ = harness.frame_output(Vec::new());
        harness.time += 5.0;
        let _ = harness.frame_output(Vec::new());
        let texts = harness.painted_text(Vec::new());
        assert!(
            texts.iter().any(|text| text == "item_75"),
            "reopening must scroll the selected row into view: {texts:?}"
        );
    }

    #[test]
    fn the_panel_owns_its_scroll_areas() {
        assert_eq!(ProjectPanel::default().scroll_bars(), [false, false]);
    }

    /// egui's debug check paints a red rect for a screen rect claimed by a
    /// different widget id two passes in a row. A virtualized list does that on
    /// purpose when its window moves: the tree must not trip the check.
    #[cfg(debug_assertions)]
    fn id_change_warning_rects(output: &FullOutput) -> Vec<Rect> {
        output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape)
                    if shape.stroke == egui::Stroke::new(2.0, egui::Color32::RED) =>
                {
                    Some(shape.rect)
                }
                _ => None,
            })
            .collect()
    }

    /// Scrolling a folder tree: the warning the widget-level regression test
    /// covers, driven through the panel the user actually scrolls.
    #[test]
    #[cfg(debug_assertions)]
    fn scrolling_the_tree_does_not_trip_the_id_change_warning() {
        let mut harness = ProjectHarness::new(&[]);
        harness
            .ctx
            .global_style_mut(|style| style.debug.warn_if_rect_changes_id = true);
        harness.state = tall_state(80);
        let _ = harness.frame_output(Vec::new());
        let mut warned = Vec::new();
        for step in 0..20 {
            let output = harness.frame_output(vec![
                Event::PointerMoved(row_center(3)),
                Event::MouseWheel {
                    source: egui::MouseWheelSource::Wheel,
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -40.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: Modifiers::NONE,
                },
            ]);
            let rects = id_change_warning_rects(&output);
            if !rects.is_empty() {
                warned.push((step, rects));
            }
        }
        assert!(
            warned.is_empty(),
            "scrolling warned about changed ids: {warned:?}"
        );
    }

    /// A right click selects the row it landed on (unless it is already part of
    /// the selection) and opens the row menu at the pointer.
    #[test]
    fn a_right_click_selects_the_row_and_opens_the_menu() {
        let mut harness = ProjectHarness::new(&[]);
        let actions = harness.right_click(row_center(1));

        assert!(has(
            &actions,
            &ProjectAction::Select {
                paths: vec![rel("Library")],
                mode: SelectMode::Replace,
            }
        ));

        // The menu is its own layer; jump past egui's fade-in before asserting
        // its items are painted.
        harness.time += 2.0;
        let texts = harness.painted_text(Vec::new());
        for label in ["Create", "Rename", "Copy Path", "Reveal", "Delete"] {
            assert!(
                texts.iter().any(|text| text == label),
                "the row menu is missing {label}: {texts:?}"
            );
        }
    }

    #[test]
    fn imported_asset_library_file_menu_checks_only_its_origin() {
        let mut harness = ProjectHarness::new(&["res"]);
        let library = install_library(&mut harness, "Kit", &[("readme.md", "text", &[])]);
        let entry = harness
            .state
            .asset_libraries
            .library(library)
            .unwrap()
            .snapshot
            .as_ref()
            .unwrap()
            .entries[0]
            .guid;
        harness.state.asset_libraries.imported_assets.push(
            kairos_editor_core::ImportedAssetLocation {
                library,
                library_name: "Kit".into(),
                entry,
                path: "res/readme.md".into(),
            },
        );
        let actions = harness.right_click(row_center(2));
        harness.apply(&actions);
        harness.time += 2.0;
        assert!(harness.texts().iter().any(|s| s == "Check for Updates…"));
        let actions = harness.click_text("Check for Updates…");
        assert!(
            actions.contains(&Action::AssetLibraries(
                AssetLibrariesAction::CheckAssetUpdatesRequested { library, entry }
            )),
            "{actions:?}"
        );
    }

    #[test]
    fn a_file_context_menu_offers_open_and_open_with_before_create() {
        let mut harness = ProjectHarness::new(&["res"]);
        let actions = harness.right_click(row_center(2));
        harness.apply(&actions);
        harness.time += 2.0;

        let texts = harness.texts();
        for label in ["Open", "Open With", "Create"] {
            assert!(
                texts.iter().any(|text| text == label),
                "the file menu is missing {label}: {texts:?}"
            );
        }
        let open = harness
            .text_rect(Vec::new(), "Open")
            .expect("the file menu paints Open");
        let create = harness
            .text_rect(Vec::new(), "Create")
            .expect("the file menu paints Create");
        assert!(
            open.top() < create.top(),
            "Open and Open With lead the menu: open={open:?}, create={create:?}"
        );

        let actions = harness.click_text("Open");
        assert!(
            has(
                &actions,
                &ProjectAction::OpenRequested {
                    path: rel("res/readme.md"),
                }
            ),
            "Open is the same request as double-click: {actions:?}"
        );
    }

    #[test]
    fn a_folder_gets_open_but_not_open_with_and_background_gets_neither() {
        let mut harness = ProjectHarness::new(&[]);
        let actions = harness.right_click(row_center(0));
        harness.apply(&actions);
        harness.time += 2.0;
        let texts = harness.texts();
        assert!(texts.iter().any(|text| text == "Open"));
        assert!(
            !texts.iter().any(|text| text == "Open With"),
            "Open With is the file-only command: {texts:?}"
        );
        let actions = harness.click_text("Open");
        assert!(
            has(&actions, &ProjectAction::Navigate { path: rel("res") }),
            "a folder's Open is the double-click's Enter: {actions:?}"
        );

        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.frame_output(Vec::new());
        let _ = harness.right_click(pos2(600.0, 400.0));
        harness.time += 2.0;
        let texts = harness.texts();
        for label in ["Open", "Open With"] {
            assert!(
                !texts.iter().any(|text| text == label),
                "the active-folder background has no item to open for {label}: {texts:?}"
            );
        }
    }

    #[test]
    fn open_with_lists_every_ask_candidate_in_its_editor_group() {
        let mut harness = ProjectHarness::new(&["res"]);
        let cursor = detected_app(
            "cursor",
            "Cursor",
            DetectedAppKind::ScriptEditor,
            "/Applications/Cursor.app",
        );
        let blender = detected_app(
            "blender",
            "Blender",
            DetectedAppKind::ArtEditor,
            "/Applications/Blender.app",
        );
        let custom = LauncherProgram::new("My Editor", "/opt/my-editor");
        harness.state.external_launchers.detected = vec![cursor.clone(), blender.clone()];
        harness.state.external_launchers.settings.overrides.insert(
            LauncherKey::Type("script"),
            LauncherTarget::Program(custom.clone()),
        );
        let settings_before = harness.state.external_launchers.settings.clone();

        let actions = harness.right_click(row_center(2));
        harness.apply(&actions);
        harness.time += 2.0;
        let _ = harness.click_text("Open With");
        harness.time += 2.0;

        let texts = harness.texts();
        for label in [
            "System default",
            "Script Editor",
            "3D Editor",
            "My Editor",
            "Choose program…",
        ] {
            assert!(
                texts.iter().any(|text| text == label),
                "Open With is missing the Ask candidate {label}: {texts:?}"
            );
        }
        for label in ["Ask every time", "Follow default"] {
            assert!(
                !texts.iter().any(|text| text == label),
                "Open With must not offer a settings change: {texts:?}"
            );
        }

        let _ = harness.click_text("Script Editor");
        harness.time += 2.0;
        assert!(harness.texts().iter().any(|text| text == "Cursor"));
        let actions = harness.click_text("Cursor");
        assert!(
            has(
                &actions,
                &ProjectAction::OpenWithRequested {
                    path: rel("res/readme.md"),
                    target: ResolvedTarget::Program(cursor.program.clone()),
                }
            ),
            "picking a detected app opens the file once with it: {actions:?}"
        );
        assert_eq!(
            harness.state.external_launchers.settings, settings_before,
            "a one-time Open With must not rewrite the launcher default"
        );
    }

    #[test]
    fn open_with_system_default_and_choose_program_are_one_time_project_actions() {
        let mut harness = ProjectHarness::new(&["res"]);
        let actions = harness.right_click(row_center(2));
        harness.apply(&actions);
        harness.time += 2.0;
        let _ = harness.click_text("Open With");
        harness.time += 2.0;
        let actions = harness.click_text("System default");
        assert!(
            has(
                &actions,
                &ProjectAction::OpenWithRequested {
                    path: rel("res/readme.md"),
                    target: ResolvedTarget::SystemDefault,
                }
            ),
            "System default in Open With is still a one-time target: {actions:?}"
        );

        let mut harness = ProjectHarness::new(&["res"]);
        let actions = harness.right_click(row_center(2));
        harness.apply(&actions);
        harness.time += 2.0;
        let _ = harness.click_text("Open With");
        harness.time += 2.0;
        let actions = harness.click_text("Choose program…");
        assert!(
            has(
                &actions,
                &ProjectAction::OpenWithBrowseRequested {
                    path: rel("res/readme.md"),
                }
            ),
            "Choose program… requests the one-time picker for this file: {actions:?}"
        );
    }

    #[test]
    fn a_multi_selection_opens_each_selected_file_and_has_no_open_with() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        harness.state.project.view.selection = [
            rel("res/models"),
            rel("res/readme.md"),
            rel("res/models/Suzanne.png"),
        ]
        .into_iter()
        .collect();
        let readme = harness
            .content_text_rect("readme")
            .expect("the readme cell is painted");
        let _ = harness.right_click(readme.center());
        harness.time += 2.0;
        let texts = harness.texts();
        assert!(texts.iter().any(|text| text == "Open"));
        assert!(
            !texts.iter().any(|text| text == "Open With"),
            "a multi-selection has no single-file Open With: {texts:?}"
        );

        let actions = harness.click_text("Open");
        assert!(has(
            &actions,
            &ProjectAction::OpenRequested {
                path: rel("res/readme.md"),
            }
        ));
        assert!(has(
            &actions,
            &ProjectAction::OpenRequested {
                path: rel("res/models/Suzanne.png"),
            }
        ));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Project(ProjectAction::Navigate { .. }))),
            "a mixed selection only opens its files; folders are not batch-navigated: {actions:?}"
        );
    }

    /// The Create submenu is the type table's data, not a hardcoded list: the
    /// built-in table offers Folder and Document > Markdown, and picking the
    /// latter asks for a Markdown document in the right-clicked folder.
    #[test]
    fn the_create_submenu_asks_for_the_table_template() {
        let mut harness = ProjectHarness::new(&[]);
        harness.right_click(row_center(0));
        harness.time += 2.0;

        let create = harness
            .text_rect(Vec::new(), "Create")
            .expect("the Create submenu trigger is painted");
        harness.time += 2.0;
        let _ = harness.click(create.center());
        harness.time += 2.0;
        let document = harness
            .text_rect(Vec::new(), "Document")
            .expect("Document is one level under Create");
        harness.time += 2.0;
        let _ = harness.click(document.center());
        harness.time += 2.0;
        let markdown = harness
            .text_rect(Vec::new(), "Markdown")
            .expect("Markdown is the one Document entry");
        let actions = harness.click(markdown.center());

        assert!(
            has_asset(
                &actions,
                &AssetAction::CreateRequested {
                    parent: rel("res"),
                    name: String::from("New Document"),
                    kind: CreateKind::File {
                        extension: "md",
                        contents: "# ",
                    },
                }
            ),
            "picking Create > Document > Markdown must ask the reducer: {actions:?}"
        );
    }

    /// Rename opens the inline editor on the row and Enter commits the buffer as
    /// a RenameRequested action, which is the panel's whole rename contract.
    #[test]
    fn the_rename_item_edits_and_commits_the_row_name() {
        let mut harness = ProjectHarness::new(&[]);
        harness.right_click(row_center(0));
        harness.time += 2.0;
        let rename = harness
            .text_rect(Vec::new(), "Rename")
            .expect("the Rename item is painted");
        harness.time += 2.0;
        let _ = harness.click(rename.center());

        let edit = harness.panel.rename.as_ref().expect("the editor is open");
        assert_eq!(edit.path, rel("res"));
        assert_eq!(edit.buffer, "res");

        // The first editor frame requests focus and selects the name; the next
        // types over it, then Enter commits.
        let _ = harness.actions(Vec::new());
        let _ = harness.actions(vec![Event::Text(String::from("x"))]);
        let actions = harness.actions(key(egui::Key::Enter));

        assert!(
            has_asset(
                &actions,
                &AssetAction::RenameRequested {
                    path: rel("res"),
                    name: String::from("x"),
                }
            ),
            "Enter must commit the edited name: {actions:?}"
        );
        assert!(
            harness.panel.rename.is_none(),
            "the editor closes on commit"
        );
    }

    /// The tree shows a file's stem: the extension is the right-aligned suffix
    /// column, not part of the name.
    #[test]
    fn a_file_row_shows_its_stem_and_the_suffix_separately() {
        let mut harness = ProjectHarness::new(&["res"]);
        let texts = harness.painted_text(Vec::new());

        assert!(
            texts.iter().any(|text| text == "readme"),
            "the row label must be the stem: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "md"),
            "the suffix column carries the extension: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "readme.md"),
            "the extension must not be part of the row name: {texts:?}"
        );
    }

    /// Renaming a file edits the stem only; the extension is put back when the
    /// commit becomes an action, so a rename cannot change a file's type.
    #[test]
    fn renaming_a_file_keeps_its_extension() {
        let mut harness = ProjectHarness::new(&["res"]);
        harness.right_click(row_center(2));
        harness.time += 2.0;
        let rename = harness
            .text_rect(Vec::new(), "Rename")
            .expect("the Rename item is painted");
        harness.time += 2.0;
        let _ = harness.click(rename.center());

        let edit = harness.panel.rename.as_ref().expect("the editor is open");
        assert_eq!(edit.path, rel("res/readme.md"));
        assert_eq!(
            edit.buffer, "readme",
            "the editor must not include the extension"
        );

        let _ = harness.actions(Vec::new());
        let _ = harness.actions(vec![Event::Text(String::from("notes"))]);
        let actions = harness.actions(key(egui::Key::Enter));

        assert!(
            has_asset(
                &actions,
                &AssetAction::RenameRequested {
                    path: rel("res/readme.md"),
                    name: String::from("notes.md"),
                }
            ),
            "the extension must survive the rename: {actions:?}"
        );
    }

    /// A rejected name keeps the editor open and puts the reason on the status
    /// bar: the user fixes the text instead of retyping the gesture.
    #[test]
    fn an_invalid_rename_stays_open_with_its_message() {
        let harness = ProjectHarness::new(&[]);
        let mut rename = Some(RenameEdit {
            path: rel("res"),
            buffer: String::from("bad/name"),
            error: None,
            pane: Pane::Tree,
        });
        let mut out = UiOut::new();

        edit_actions(&harness.state.project, true, false, &mut rename, &mut out);

        assert!(out.is_empty(), "a rejected name never reaches the reducer");
        let edit = rename.as_ref().expect("the editor stays open");
        assert!(
            edit.error.is_some(),
            "the reason is kept for the status bar"
        );
    }

    /// Escape closes the editor and changes nothing.
    #[test]
    fn escape_cancels_the_inline_rename() {
        let harness = ProjectHarness::new(&[]);
        let mut rename = Some(RenameEdit {
            path: rel("res"),
            buffer: String::from("typed"),
            error: None,
            pane: Pane::Tree,
        });
        let mut out = UiOut::new();

        edit_actions(&harness.state.project, false, true, &mut rename, &mut out);

        assert!(rename.is_none());
        assert!(out.is_empty());
    }

    /// A create starts its inline rename only once the scan puts its row in the
    /// tree.
    #[test]
    fn a_pending_create_starts_renaming_when_its_row_appears() {
        let mut harness = ProjectHarness::new(&[]);
        let mut pending = Some(PendingCreate {
            path: rel("res/New Folder"),
            generation: 7,
            pane: Pane::Tree,
        });
        let mut rename = None;

        pending_create_ready(&harness.state.project, &mut pending, &mut rename);
        assert!(pending.is_some(), "the row is not there yet");
        assert!(rename.is_none());

        harness.state.project.tree.assemble(
            &[
                entry("res", NodeKind::Folder),
                entry("res/New Folder", NodeKind::Folder),
                entry("res/readme.md", NodeKind::File),
                entry("Library", NodeKind::Folder),
            ],
            &[String::from("Library")],
            false,
        );
        pending_create_ready(&harness.state.project, &mut pending, &mut rename);

        assert!(pending.is_none());
        let edit = rename
            .as_ref()
            .expect("the created row starts in rename mode");
        assert_eq!(edit.path, rel("res/New Folder"));
        assert_eq!(edit.buffer, "New Folder");
    }

    /// The wait ends at the walk the create's completion asked for, and only at
    /// that one: a scan that was already running when the user clicked may have
    /// read the directory before the entry existed, so it cannot end the wait.
    #[test]
    fn a_pending_create_ends_at_the_scan_its_completion_asked_for() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.scan.generation = 7;
        harness.state.project.scan.running = true;
        let mut pending = Some(PendingCreate {
            path: rel("res/New Folder"),
            generation: 7,
            pane: Pane::Tree,
        });
        let mut rename = None;

        // The walk that was already in flight lands. It knows nothing about the
        // create, and no newer request exists yet.
        harness.state.project.scan.running = false;
        pending_create_ready(&harness.state.project, &mut pending, &mut rename);
        assert!(
            pending.is_some(),
            "a scan requested before the create cannot end its wait"
        );

        // The rescan the create's completion asked for is in flight; the row may
        // still arrive with it.
        harness.state.project.scan.generation = 8;
        harness.state.project.scan.running = true;
        pending_create_ready(&harness.state.project, &mut pending, &mut rename);
        assert!(pending.is_some(), "the row can still arrive");

        // It landed without the row: a failed create produces no row, and this
        // is the event that proves it.
        harness.state.project.scan.running = false;
        pending_create_ready(&harness.state.project, &mut pending, &mut rename);

        assert!(pending.is_none());
        assert!(rename.is_none());
    }

    /// Delete asks first (D5): the menu opens the dialog, and only its danger
    /// button emits the trash request.
    #[test]
    fn the_delete_menu_item_confirms_before_trashing() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.assets.records.revision = 1;
        harness.right_click(row_center(1));
        harness.time += 2.0;
        let delete = harness
            .text_rect(Vec::new(), "Delete")
            .expect("the Delete item is painted");
        harness.time += 2.0;
        let _ = harness.click(delete.center());

        // The dialog is up; it must not have trashed anything yet.
        assert_eq!(
            harness
                .panel
                .delete_confirm
                .as_ref()
                .map(|(_, dialog)| dialog.paths.clone()),
            Some(vec![rel("Library")])
        );
        harness.time += 2.0;
        let _ = harness.actions(Vec::new());

        let danger_fill = ModalStyle::dark().danger_fill;
        let button = harness
            .painted(Vec::new())
            .into_iter()
            .find(|painted| painted.fill == danger_fill)
            .map(|painted| painted.rect)
            .expect("the danger button is painted");
        let actions = harness.click(button.center());

        assert!(
            has_asset(
                &actions,
                &AssetAction::DeleteRequested {
                    paths: vec![rel("Library")],
                }
            ),
            "confirming must ask the reducer to trash the row: {actions:?}"
        );
        assert!(harness.panel.delete_confirm.is_none());
    }

    #[test]
    fn a_delete_confirmation_waits_for_an_indexed_tree() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.assets.records.loading = true;
        harness.state.project.view.selection.insert(rel("res"));
        let _ = harness.click(row_center(0));
        let actions = harness.key_with(egui::Key::Delete, Modifiers::NONE);
        assert!(harness.panel.delete_confirm.is_none());
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::Project(ProjectAction::Failed { .. })))
        );
    }

    #[test]
    fn a_rescan_cancels_a_delete_confirmation_for_the_previous_tree() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.assets.records.revision = 1;
        harness.panel.delete_confirm = Some((
            harness.state.project.scan.generation,
            DeleteDialog {
                paths: vec![rel("res")],
                offset: egui::Vec2::ZERO,
            },
        ));
        harness.state.project.scan.generation += 1;
        let actions = harness.actions(vec![]);
        assert!(harness.panel.delete_confirm.is_none());
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::Project(ProjectAction::Failed { .. })))
        );
        assert!(
            !actions
                .iter()
                .any(|a| matches!(a, Action::Assets(AssetAction::DeleteRequested { .. })))
        );
    }

    /// Enter is the safe default in the dialog: it cancels, it never deletes.
    #[test]
    fn enter_cancels_the_delete_dialog() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.assets.records.revision = 1;
        harness.panel.delete_confirm = Some((
            harness.state.project.scan.generation,
            DeleteDialog {
                paths: vec![rel("res")],
                offset: egui::Vec2::ZERO,
            },
        ));
        harness.time += 2.0;
        let actions = harness.actions(key(egui::Key::Enter));

        assert!(!has_asset(
            &actions,
            &AssetAction::DeleteRequested {
                paths: vec![rel("res")],
            }
        ));
        assert!(harness.panel.delete_confirm.is_none());
    }

    /// Copy Path is a panel action: it puts the project-relative path on the
    /// clipboard and asks the reducer for nothing.
    #[test]
    fn copy_path_puts_the_relative_path_on_the_clipboard() {
        let harness = ProjectHarness::new(&[]);
        let mut out = UiOut::new();
        let mut rename = None;
        let mut pending = None;
        let mut confirm = None;
        let mut search = SearchSession::default();
        let project = &harness.state.project;
        let output =
            kairos_editor_widgets::test_util::run_ui(&harness.ctx, RawInput::default(), |ui| {
                apply_menu_command(
                    ui,
                    project,
                    MenuCommand::CopyPath {
                        path: rel("res/readme.md"),
                    },
                    Pane::Tree,
                    false,
                    &mut search,
                    &mut rename,
                    &mut pending,
                    &mut confirm,
                    &mut out,
                );
            });

        assert!(
            output
                .platform_output
                .commands
                .iter()
                .any(|command| matches!(
                    command,
                    egui::OutputCommand::CopyText(text) if text == "res/readme.md"
                )),
            "the path must reach the clipboard"
        );
        assert!(out.is_empty());
    }

    /// A menu command carries its data: Create asks the reducer with the
    /// table's default stem and kind, and records the row to start renaming
    /// along with the scan request it must not end on.
    #[test]
    fn a_create_command_carries_the_table_defaults() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.scan.generation = 3;
        let mut out = UiOut::new();
        let mut rename = None;
        let mut pending = None;
        let mut confirm = None;
        let mut search = SearchSession::default();
        let project = &harness.state.project;
        let _ = kairos_editor_widgets::test_util::run_ui(&harness.ctx, RawInput::default(), |ui| {
            apply_menu_command(
                ui,
                project,
                MenuCommand::Create {
                    parent: rel("res"),
                    name: "New Folder",
                    kind: CreateKind::Folder,
                },
                Pane::Tree,
                false,
                &mut search,
                &mut rename,
                &mut pending,
                &mut confirm,
                &mut out,
            );
        });

        assert!(has_asset(
            out.as_slice(),
            &AssetAction::CreateRequested {
                parent: rel("res"),
                name: String::from("New Folder"),
                kind: CreateKind::Folder,
            }
        ));
        assert_eq!(
            pending
                .as_ref()
                .map(|create| (create.path.clone(), create.generation)),
            Some((rel("res/New Folder"), 3))
        );
    }

    /// A create the reducer refuses produces neither a row nor a rescan, so the
    /// panel must not arm the wait for it — the path it would watch belongs to
    /// the sister that made the name unavailable, and a rename opened there
    /// would edit an entry the user did not create. The request still goes out:
    /// the refusal is the reducer's message for the status bar.
    #[test]
    fn a_create_that_cannot_produce_a_row_does_not_arm_the_wait() {
        let harness = ProjectHarness::new(&[]);
        let mut out = UiOut::new();
        let mut rename = None;
        let mut pending = None;
        let mut confirm = None;
        let mut search = SearchSession::default();
        let project = &harness.state.project;
        let _ = kairos_editor_widgets::test_util::run_ui(&harness.ctx, RawInput::default(), |ui| {
            apply_menu_command(
                ui,
                project,
                MenuCommand::Create {
                    parent: rel("res"),
                    name: "models",
                    kind: CreateKind::Folder,
                },
                Pane::Tree,
                false,
                &mut search,
                &mut rename,
                &mut pending,
                &mut confirm,
                &mut out,
            );
        });

        assert!(
            pending.is_none(),
            "res/models already exists; the create cannot produce a row"
        );
        assert!(
            has_asset(
                out.as_slice(),
                &AssetAction::CreateRequested {
                    parent: rel("res"),
                    name: String::from("models"),
                    kind: CreateKind::Folder,
                }
            ),
            "the reducer still owns the \"already exists\" message"
        );
    }

    /// Ctrl+click toggles one row into the set without moving the content pane.
    #[test]
    fn ctrl_click_toggles_the_selection() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.view.selection.insert(rel("res"));
        let actions = harness.click_with(row_center(1), Modifiers::CTRL);

        assert!(
            has(
                &actions,
                &ProjectAction::Select {
                    paths: vec![rel("Library")],
                    mode: SelectMode::Toggle,
                }
            ),
            "ctrl+click must toggle: {actions:?}"
        );
    }

    /// Shift+click selects the visible interval from the anchor to the row.
    #[test]
    fn shift_click_selects_the_visible_range() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.view.selection.insert(rel("res"));
        harness.state.project.view.anchor = Some(rel("res"));
        let actions = harness.click_with(row_center(1), Modifiers::SHIFT);

        assert!(
            has(
                &actions,
                &ProjectAction::Select {
                    paths: vec![rel("res"), rel("Library")],
                    mode: SelectMode::Range,
                }
            ),
            "shift+click must select the range: {actions:?}"
        );
    }

    /// F2 starts the inline rename on the selected entry.
    #[test]
    fn f2_renames_the_selected_entry() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.view.selection.insert(rel("res"));
        let _ = harness.click(row_center(0));
        let actions = harness.key_with(egui::Key::F2, Modifiers::NONE);

        assert!(actions.is_empty(), "F2 only opens the editor: {actions:?}");
        let edit = harness.panel.rename.as_ref().expect("the editor is open");
        assert_eq!(edit.path, rel("res"));
        assert_eq!(edit.buffer, "res");
    }

    /// Delete opens the confirmation dialog for the whole selection; the trash
    /// request only leaves after the dialog says yes.
    #[test]
    fn delete_opens_the_confirmation_for_the_selection() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.assets.records.revision = 1;
        harness.state.project.view.selection.insert(rel("res"));
        harness.state.project.view.selection.insert(rel("Library"));
        let _ = harness.click(row_center(0));
        let actions = harness.key_with(egui::Key::Delete, Modifiers::NONE);

        assert!(
            !actions.iter().any(|action| matches!(
                action,
                Action::Assets(AssetAction::DeleteRequested { .. })
            )),
            "Delete asks first: {actions:?}"
        );
        let dialog = harness
            .panel
            .delete_confirm
            .as_ref()
            .expect("the confirmation is open");
        assert_eq!(dialog.1.paths.len(), 2);
    }

    /// Ctrl+A puts every visible row into the selection.
    #[test]
    fn ctrl_a_selects_every_visible_row() {
        let mut harness = ProjectHarness::new(&["res"]);
        let _ = harness.click(row_center(0));
        let actions = harness.key_with(egui::Key::A, Modifiers::CTRL);

        assert!(
            has(
                &actions,
                &ProjectAction::Select {
                    paths: vec![
                        rel("res"),
                        rel("res/models"),
                        rel("res/readme.md"),
                        rel("Library"),
                    ],
                    mode: SelectMode::Replace,
                }
            ),
            "ctrl+a must select every visible row: {actions:?}"
        );
    }

    /// Escape clears the selection once no other owner (editor, dialog, menu)
    /// has the keys.
    #[test]
    fn escape_clears_the_selection() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.view.selection.insert(rel("res"));
        let _ = harness.click(row_center(0));
        let actions = harness.key_with(egui::Key::Escape, Modifiers::NONE);

        assert!(has(
            &actions,
            &ProjectAction::Select {
                paths: Vec::new(),
                mode: SelectMode::Replace,
            }
        ));
    }

    /// Dropping a row on a folder emits exactly one move action, with the
    /// selection as the payload and the folder as the target.
    #[test]
    fn dragging_a_row_onto_a_folder_asks_to_move_it() {
        let mut harness = ProjectHarness::new(&[]);
        let actions = harness.drag(row_center(0), row_center(1));

        assert!(
            has_asset(
                &actions,
                &AssetAction::MoveRequested {
                    paths: vec![rel("res")],
                    target: rel("Library"),
                }
            ),
            "the drop must become one move action: {actions:?}"
        );
        assert!(harness.panel.move_blocked.is_none());
    }

    /// While the button is held the ghost shows the dragged name, and the row
    /// under the pointer is highlighted once the panel accepted it.
    #[test]
    fn the_drag_paints_its_ghost_and_drop_highlight() {
        let mut harness = ProjectHarness::new(&["res"]);
        let style = ProjectStyle::dark();
        let tree = style.tree();
        // A two-entry selection drags as one payload: press on one selected row,
        // then move onto the Library row (still held).
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/models"));
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/readme.md"));
        let _ = harness.actions(press(row_center(1)));
        let _ = harness.actions(vec![Event::PointerMoved(row_center(3))]);

        let output = harness.frame_output(Vec::new());
        let texts = painted_texts(&output);
        assert!(
            texts.iter().any(|text| text == "2 items"),
            "the ghost shows how many entries are moving: {texts:?}"
        );
        let mut painted = Vec::new();
        for clipped in &output.shapes {
            flatten(&clipped.shape, &mut painted);
        }
        assert!(
            painted.iter().any(|painted| painted.fill == tree.drop_fill),
            "the accepted target row is highlighted"
        );

        // Finish the gesture so the next test starts clean.
        let _ = harness.actions(release(row_center(3)));
    }

    /// T7: a target that already holds one of the names blocks the move with a
    /// dialog, and nothing is asked of the reducer.
    #[test]
    fn a_move_onto_a_taken_name_is_blocked_with_a_dialog() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.tree.assemble(
            &[
                entry("res", NodeKind::Folder),
                entry("res/models", NodeKind::Folder),
                entry("res/models/Suzanne.png", NodeKind::File),
                entry("res/readme.md", NodeKind::File),
                entry("Library", NodeKind::Folder),
                entry("Library/Logs", NodeKind::Folder),
                entry("Library/readme.md", NodeKind::File),
            ],
            &[String::from("Library")],
            false,
        );
        harness.state.project.view.expanded.insert(rel("res"));
        // The rebuilt tree changes the row ids, and egui hit-tests against the
        // previous pass's rects: one layout frame before the first pointer event.
        let _ = harness.frame_output(Vec::new());

        // Rows: res, models, readme.md, Library; drag the file onto Library.
        let actions = harness.drag(row_center(2), row_center(3));

        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Assets(AssetAction::MoveRequested { .. }))),
            "a blocked move must not reach the reducer: {actions:?}"
        );
        let dialog = harness
            .panel
            .move_blocked
            .as_ref()
            .unwrap_or_else(|| panic!("the blocking dialog is open; actions {actions:?}"));
        assert_eq!(dialog.path, rel("res/readme.md"));
        assert_eq!(dialog.target, rel("Library"));

        // Escape dismisses it; the tree is untouched.
        let _ = harness.key_with(egui::Key::Escape, Modifiers::NONE);
        assert!(harness.panel.move_blocked.is_none());
    }

    /// Shift+arrow extends the selection from the anchor instead of moving a
    /// single-row cursor.
    #[test]
    fn shift_arrow_extends_the_selection_from_the_anchor() {
        let mut harness = ProjectHarness::new(&["res"]);
        // Rows: res, models, readme.md, Library. The click's action is applied
        // by the app before the next panel pass; the harness applies it here.
        let _ = harness.click(row_center(0));
        harness.state.project.view.selection.insert(rel("res"));
        harness.state.project.view.anchor = Some(rel("res"));
        let actions = harness.key_with(egui::Key::ArrowDown, Modifiers::SHIFT);

        assert!(
            has(
                &actions,
                &ProjectAction::Select {
                    paths: vec![rel("res"), rel("res/models")],
                    mode: SelectMode::Range,
                }
            ),
            "shift+down extends from the clicked row: {actions:?}"
        );
    }

    /// Pointing at a row inside an expanded folder drops into that folder: the
    /// target is the folder owning the row, not the row itself. Without this a
    /// folder whose children fill the viewport cannot be reached by a drag.
    #[test]
    fn dragging_onto_a_child_row_targets_its_folder() {
        let mut harness = ProjectHarness::new(&["res"]);
        // Rows: res, models, readme.md, Library. Drag Library onto the file
        // row: the nearest folder is res, so the move goes into res.
        let actions = harness.drag(row_center(3), row_center(2));

        assert!(
            has_asset(
                &actions,
                &AssetAction::MoveRequested {
                    paths: vec![rel("Library")],
                    target: rel("res"),
                }
            ),
            "the folder owning the hovered row is the drop target: {actions:?}"
        );
    }

    /// The accepted drop region is outlined around the whole folder subtree, not
    /// only its row, so the user sees the area a release would move into.
    #[test]
    fn the_drop_region_outlines_the_folder_subtree() {
        let mut harness = ProjectHarness::new(&["res"]);
        let style = ProjectStyle::dark();
        let tree = style.tree();
        // Start on Library (row 3) and hold over the file row (row 2): the
        // nearest folder is res, whose subtree is rows 0..=2.
        let _ = harness.actions(press(row_center(3)));
        let _ = harness.actions(vec![Event::PointerMoved(row_center(2))]);
        let painted = harness.painted(Vec::new());

        let region = painted
            .iter()
            .find(|painted| {
                painted.stroke == tree.drop_stroke
                    && (painted.rect.height() - 3.0 * tree.row_height).abs() < 1.0
            })
            .unwrap_or_else(|| {
                panic!(
                    "the region box must span the folder's three visible rows; painted {painted:?}"
                )
            });
        assert_eq!(region.fill, egui::Color32::TRANSPARENT);

        // Finish the gesture so it does not leak into the next test.
        let _ = harness.actions(release(row_center(1)));
    }

    /// A click on the dim area around a confirmation is not an answer: the
    /// dialog stays up and nothing is deleted.
    #[test]
    fn clicking_outside_the_delete_dialog_does_not_dismiss_it() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.assets.records.revision = 1;
        harness.state.project.view.selection.insert(rel("res"));
        let _ = harness.click(row_center(0));
        let _ = harness.key_with(egui::Key::Delete, Modifiers::NONE);
        assert!(harness.panel.delete_confirm.is_some());

        // A click far from the centred dialog lands on the modal backdrop.
        let actions = harness.click(pos2(760.0, 560.0));
        assert!(
            harness.panel.delete_confirm.is_some(),
            "a backdrop click must not answer the confirmation"
        );
        assert!(
            !actions.iter().any(|action| matches!(
                action,
                Action::Assets(AssetAction::DeleteRequested { .. })
            )),
            "nothing may be deleted: {actions:?}"
        );
    }

    /// The ghost is one row-like line: the dragged entry's display name (without
    /// the extension) next to its icon. It must not add a second line.
    #[test]
    fn the_single_drag_ghost_uses_the_row_display_name() {
        let mut harness = ProjectHarness::new(&["res"]);
        // Rows: res, models, readme.md, Library. Drag the file row to Library.
        let _ = harness.actions(press(row_center(2)));
        let _ = harness.actions(vec![Event::PointerMoved(row_center(3))]);
        let texts = harness.painted_text(Vec::new());
        assert!(
            texts.iter().any(|text| text == "readme"),
            "the ghost shows the stem, like the row does: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "readme.md"),
            "the ghost must not reflow the full name: {texts:?}"
        );
        let _ = harness.actions(release(row_center(3)));
    }
    /// A drag that would drop a folder into its own subtree is not a move: no
    /// highlight, no action, no dialog.
    #[test]
    fn dragging_a_folder_into_its_own_subtree_does_nothing() {
        let mut harness = ProjectHarness::new(&["res"]);
        // Rows: res, models, readme.md, Library. Drag res onto models.
        let actions = harness.drag(row_center(0), row_center(1));

        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Assets(AssetAction::MoveRequested { .. }))),
            "self-nesting is not a move: {actions:?}"
        );
        assert!(harness.panel.move_blocked.is_none());
    }
    // ------------------------------------------------------------------
    // Content pane, search, zoom (content-toolbar.md)
    // ------------------------------------------------------------------

    /// A painted text run inside the content body (below the header, right of
    /// the tree). The search field and tree can paint the same string, so panel
    /// tests that click a content cell must use this view.
    impl ProjectHarness {
        fn content_text_rect(&mut self, label: &str) -> Option<Rect> {
            let output = self.frame_output(Vec::new());
            let boundary = 0.28 * CANVAS.x;
            let style = ProjectStyle::dark();
            let content_top = style.toolbar_height
                + style.separator_width
                + style.header_height
                + style.separator_width;
            text_rects(&output)
                .into_iter()
                .find(|(text, rect)| {
                    text == label && rect.top() >= content_top && rect.left() >= boundary - 1.0
                })
                .map(|(_, rect)| rect)
        }

        fn click_content_text(&mut self, label: &str) -> Vec<Action> {
            let rect = self
                .content_text_rect(label)
                .unwrap_or_else(|| panic!("{label:?} is not painted in the content pane"));
            self.click(rect.center())
        }

        /// Drag the content cell whose label is `from_label` onto the cell whose
        /// label is `to_label` (both in the content pane).
        fn content_drag_labels(&mut self, from_label: &str, to_label: &str) -> Vec<Action> {
            let from = self
                .content_text_rect(from_label)
                .unwrap_or_else(|| panic!("{from_label:?} is not painted in the content pane"))
                .center();
            let to = self
                .content_text_rect(to_label)
                .unwrap_or_else(|| panic!("{to_label:?} is not painted in the content pane"))
                .center();
            self.drag(from, to)
        }
    }

    /// Content items drag like tree rows: holding a cell and releasing it on a
    /// folder tile is one `MoveRequested`, and the payload is the cell's path.
    #[test]
    fn dragging_a_content_cell_onto_a_folder_cell_asks_to_move_it() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));

        let actions = harness.content_drag_labels("readme", "models");

        assert!(
            has_asset(
                &actions,
                &AssetAction::MoveRequested {
                    paths: vec![rel("res/readme.md")],
                    target: rel("res/models"),
                }
            ),
            "the content drop must become one move action: {actions:?}"
        );
        assert!(harness.panel.move_blocked.is_none());
    }

    /// The same gesture in the one-per-row list mode: the row is a drag source
    /// and a folder row is a drop target, like the tree's rows.
    #[test]
    fn dragging_a_content_list_row_onto_a_folder_row_asks_to_move_it() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        harness.state.project.view.content_icon_size = 0.0;

        let actions = harness.content_drag_labels("readme", "models");

        assert!(
            has_asset(
                &actions,
                &AssetAction::MoveRequested {
                    paths: vec![rel("res/readme.md")],
                    target: rel("res/models"),
                }
            ),
            "a list row drags the same as a grid tile: {actions:?}"
        );
    }

    /// A drag crosses the pane boundary: a content item can be dropped on a
    /// visible folder row in the tree, where the target is the nearest folder
    /// owning the row (the tree's usual drop rule).
    #[test]
    fn dragging_a_content_item_onto_a_tree_folder_asks_to_move_it() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let from = harness
            .content_text_rect("readme")
            .expect("readme is painted in the content pane")
            .center();

        // Root rows with nothing expanded: res (0), Library (1).
        let actions = harness.drag(from, row_center(1));

        assert!(
            has_asset(
                &actions,
                &AssetAction::MoveRequested {
                    paths: vec![rel("res/readme.md")],
                    target: rel("Library"),
                }
            ),
            "dropping a content item on a tree folder is a move: {actions:?}"
        );
    }

    /// The reverse direction works too: a tree row dragged onto a content
    /// folder tile targets that folder. Both panes feed the same drag session.
    #[test]
    fn dragging_a_tree_row_onto_a_content_folder_asks_to_move_it() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let to = harness
            .content_text_rect("empty")
            .expect("empty is painted in the content pane")
            .center();

        // Root rows: res (0), Library (1). Drag Library onto res/empty.
        let actions = harness.drag(row_center(1), to);

        assert!(
            has_asset(
                &actions,
                &AssetAction::MoveRequested {
                    paths: vec![rel("Library")],
                    target: rel("res/empty"),
                }
            ),
            "dropping a tree row on a content folder is a move: {actions:?}"
        );
    }

    /// While a content drag is held, the ghost names the multi-selection and
    /// the accepted folder tile is the only thing that gets the drop wash and
    /// outline; the release then moves the whole top-level selection.
    #[test]
    fn the_content_drag_paints_its_ghost_and_tile_highlight() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/materials"));
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/readme.md"));
        let from = harness
            .content_text_rect("readme")
            .expect("readme is painted")
            .center();
        let to = harness
            .content_text_rect("empty")
            .expect("empty is painted")
            .center();

        let _ = harness.actions(press(from));
        let _ = harness.actions(vec![Event::PointerMoved(to)]);
        let output = harness.frame_output(Vec::new());
        let texts = painted_texts(&output);
        assert!(
            texts.iter().any(|text| text == "2 items"),
            "the ghost shows how many entries are moving: {texts:?}"
        );
        let style = ProjectStyle::dark();
        let drop_stroke = egui::Stroke::new(style.drop_stroke_width, style.drop_stroke.to_egui());
        let mut painted = Vec::new();
        for clipped in &output.shapes {
            flatten(&clipped.shape, &mut painted);
        }
        let wash = painted
            .iter()
            .find(|painted| painted.fill == style.drop_fill.to_egui())
            .unwrap_or_else(|| panic!("the accepted content tile is washed: {painted:?}"));
        assert!(
            wash.rect.contains(to),
            "the drop wash is the folder tile the pointer is on: {:?} vs {to:?}",
            wash.rect
        );
        let outline = painted
            .iter()
            .find(|painted| painted.stroke == drop_stroke)
            .unwrap_or_else(|| panic!("the accepted content tile is outlined: {painted:?}"));
        assert_eq!(
            outline.rect, wash.rect,
            "the outline and the wash cover the same tile"
        );

        let actions = harness.actions(release(to));
        let moved = actions
            .iter()
            .find_map(|action| match action {
                Action::Assets(AssetAction::MoveRequested { paths, target }) => {
                    Some((paths.clone(), target.clone()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("the release is one move action: {actions:?}"));
        assert_eq!(moved.1, rel("res/empty"));
        assert_eq!(moved.0.len(), 2, "both selected entries move: {moved:?}");
        assert!(moved.0.contains(&rel("res/materials")));
        assert!(moved.0.contains(&rel("res/readme.md")));
    }

    /// A content drop on a target that already has one of the names is blocked
    /// with the same dialog as a tree move; nothing is sent to the reducer.
    #[test]
    fn a_content_move_onto_a_taken_name_is_blocked_with_a_dialog() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.tree.assemble(
            &[
                entry("res", NodeKind::Folder),
                entry("res/a", NodeKind::Folder),
                entry("res/b", NodeKind::Folder),
                entry("res/b/a", NodeKind::Folder),
            ],
            &[],
            false,
        );
        harness.state.project.view.active = Some(rel("res"));

        let actions = harness.content_drag_labels("a", "b");

        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Assets(AssetAction::MoveRequested { .. }))),
            "a blocked content move must not reach the reducer: {actions:?}"
        );
        let dialog = harness
            .panel
            .move_blocked
            .as_ref()
            .unwrap_or_else(|| panic!("the blocking dialog is open; actions {actions:?}"));
        assert_eq!(dialog.path, rel("res/a"));
        assert_eq!(dialog.target, rel("res/b"));
    }

    /// Searching flattens the tree into the content pane, so both a folder and
    /// its descendant can be on screen. Dropping the folder onto its own
    /// descendant is not a move and must not highlight or emit anything.
    #[test]
    fn a_search_result_drag_rejects_a_folder_into_its_own_subtree() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.tree.assemble(
            &[
                entry("drag", NodeKind::Folder),
                entry("drag/drag_inner", NodeKind::Folder),
                entry("drag/drag_inner/drag_deep", NodeKind::Folder),
                entry("drag/drag_note.md", NodeKind::File),
            ],
            &[],
            false,
        );
        let _ = harness.type_search("drag");
        let from = harness
            .content_text_rect("drag")
            .expect("the root drag folder is a result")
            .center();
        let to = harness
            .content_text_rect("drag_inner")
            .expect("its child folder is a result")
            .center();

        let _ = harness.actions(press(from));
        let _ = harness.actions(vec![Event::PointerMoved(to)]);
        assert!(
            harness
                .panel
                .drag
                .as_ref()
                .is_some_and(|drag| drag.target.is_none() && drag.target_pane.is_none()),
            "a folder cannot be dropped inside itself: {:?}",
            harness.panel.drag.as_ref().map(|drag| &drag.target)
        );
        let actions = harness.actions(release(to));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Assets(AssetAction::MoveRequested { .. }))),
            "self-nesting is not a move: {actions:?}"
        );
        assert!(harness.panel.move_blocked.is_none());
    }

    /// In the content pane only a folder accepts a drop; pointing a file drag
    /// at another file is not a move, and no tile is highlighted.
    #[test]
    fn a_content_file_is_not_a_drop_target() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.tree.assemble(
            &[
                entry("res", NodeKind::Folder),
                entry("res/one.md", NodeKind::File),
                entry("res/two.md", NodeKind::File),
            ],
            &[],
            false,
        );
        harness.state.project.view.active = Some(rel("res"));
        let from = harness
            .content_text_rect("one")
            .expect("one is painted")
            .center();
        let to = harness
            .content_text_rect("two")
            .expect("two is painted")
            .center();

        let _ = harness.actions(press(from));
        let _ = harness.actions(vec![Event::PointerMoved(to)]);
        let style = ProjectStyle::dark();
        let output = harness.frame_output(Vec::new());
        let mut painted = Vec::new();
        for clipped in &output.shapes {
            flatten(&clipped.shape, &mut painted);
        }
        assert!(
            !painted
                .iter()
                .any(|painted| painted.fill == style.drop_fill.to_egui()),
            "a file is not a folder drop target, so nothing is washed: {painted:?}"
        );
        let actions = harness.actions(release(to));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Assets(AssetAction::MoveRequested { .. }))),
            "releasing on a file does nothing: {actions:?}"
        );
    }

    /// Escape abandons a content drag in flight: the ghost and target go away,
    /// the selection is left alone, and the release cannot become a move.
    #[test]
    fn escape_cancels_a_content_drag_without_moving() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/materials"));
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/readme.md"));
        let from = harness
            .content_text_rect("readme")
            .expect("readme is painted")
            .center();
        let to = harness
            .content_text_rect("models")
            .expect("models is painted")
            .center();

        let _ = harness.actions(press(from));
        let _ = harness.actions(vec![Event::PointerMoved(to)]);
        assert!(harness.panel.drag.is_some(), "the drag is in flight");

        let _ = harness.actions(key(egui::Key::Escape));
        assert!(
            harness.panel.drag.is_none(),
            "Escape abandons the drag payload"
        );
        assert!(
            harness
                .state
                .project
                .view
                .selection
                .contains(&rel("res/readme.md")),
            "Escape cancels the drag, not the selection"
        );
        assert!(
            !harness.texts().iter().any(|text| text == "2 items"),
            "the drag ghost is gone after Escape"
        );

        let actions = harness.actions(release(to));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Assets(AssetAction::MoveRequested { .. }))),
            "releasing after Escape must not move anything: {actions:?}"
        );
        assert!(harness.panel.move_blocked.is_none());
        assert!(
            harness.panel.drag.is_none(),
            "the finished widget session cannot revive the drag"
        );
    }

    /// The tree drag gets the same Escape cancellation (it previously kept the
    /// payload and moved on release too).
    #[test]
    fn escape_cancels_a_tree_drag_without_moving() {
        let mut harness = ProjectHarness::new(&[]);
        let _ = harness.actions(press(row_center(0)));
        let _ = harness.actions(vec![Event::PointerMoved(row_center(1))]);
        assert!(harness.panel.drag.is_some());

        let _ = harness.actions(key(egui::Key::Escape));
        assert!(harness.panel.drag.is_none());
        let actions = harness.actions(release(row_center(1)));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Assets(AssetAction::MoveRequested { .. }))),
            "releasing after Escape must not move the tree row: {actions:?}"
        );
    }

    /// Leaving the editor window mid-drag is not a move within the project: the
    /// panel hands the entries to the OS (the host starts a native drag session)
    /// and ends its own drag, so a release that lands back on the window cannot
    /// turn into a move.
    #[test]
    fn dragging_a_tree_row_out_of_the_window_asks_for_an_os_drag() {
        let mut harness = ProjectHarness::new(&["res"]);
        let _ = harness.actions(press(row_center(1)));
        let _ = harness.actions(vec![Event::PointerMoved(row_center(3))]);
        assert!(
            harness.panel.drag.is_some(),
            "the in-window drag is in flight before the pointer leaves"
        );

        let actions = harness.actions(vec![Event::PointerGone]);

        assert!(
            has(
                &actions,
                &ProjectAction::DragOutRequested {
                    paths: vec![rel("res/models")],
                    preview_icon: Some(
                        harness
                            .state
                            .project
                            .root
                            .join("Preferences/Textures/project/folder.png")
                    ),
                }
            ),
            "leaving the window must hand the dragged entries to the OS: {actions:?}"
        );
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Assets(AssetAction::MoveRequested { .. }))),
            "a pointer outside the window has no move target: {actions:?}"
        );
        assert!(harness.panel.drag.is_none());

        // The release never comes back to this window. If it does (the drop
        // target is a window of ours), the drag is already over and cannot move.
        let actions = harness.actions(release(row_center(1)));
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Assets(AssetAction::MoveRequested { .. }))),
            "the ended drag cannot revive on a later release: {actions:?}"
        );
    }

    /// winit can report a CursorMoved with a position outside the window right
    /// after the CursorLeft event (the pointer is held, so motion keeps
    /// coming). That is also a pointer that left: it must hand off instead of
    /// leaving the drag stuck on a target-less ghost.
    #[test]
    fn a_pointer_move_outside_the_window_also_asks_for_an_os_drag() {
        let mut harness = ProjectHarness::new(&["res"]);
        let _ = harness.actions(press(row_center(1)));
        let _ = harness.actions(vec![Event::PointerMoved(row_center(3))]);
        assert!(harness.panel.drag.is_some());

        let outside = pos2(CANVAS.x + 40.0, 300.0);
        let actions = harness.actions(vec![Event::PointerMoved(outside)]);

        assert!(
            has(
                &actions,
                &ProjectAction::DragOutRequested {
                    paths: vec![rel("res/models")],
                    preview_icon: Some(
                        harness
                            .state
                            .project
                            .root
                            .join("Preferences/Textures/project/folder.png")
                    ),
                }
            ),
            "a position outside the window is a pointer that left: {actions:?}"
        );
        assert!(harness.panel.drag.is_none());
    }

    /// The OS drag image is the icon the panel itself draws for the entry: the
    /// folder icon, the family's type icon, or the generic file icon for
    /// several entries. A path that is not in the tree has no preview.
    #[test]
    fn a_drag_preview_uses_the_dragged_entrys_own_icon() {
        let harness = ProjectHarness::new(&["res"]);
        let state = &harness.state.project;
        let style = &harness.panel.style;
        let icon = |relative: &str| state.root.join(relative);

        assert_eq!(
            drag_out_preview_icon(state, style, &[rel("res/models")]),
            Some(icon("Preferences/Textures/project/folder.png"))
        );
        assert_eq!(
            drag_out_preview_icon(state, style, &[rel("res/models/Suzanne.png")]),
            Some(icon("Preferences/Textures/project/types/texture.png"))
        );
        assert_eq!(
            drag_out_preview_icon(state, style, &[rel("res/readme.md")]),
            Some(icon("Preferences/Textures/project/types/document.png"))
        );
        assert_eq!(
            drag_out_preview_icon(state, style, &[rel("res/models"), rel("res/readme.md")]),
            Some(icon("Preferences/Textures/project/file.png"))
        );
        assert_eq!(
            drag_out_preview_icon(state, style, &[rel("res/gone.png")]),
            None
        );
    }

    /// A drag whose content list disappears mid-gesture (here: the search was
    /// cleared while the active folder is empty) has no widget left to report
    /// the release. The panel must drop the payload from the pointer state
    /// instead of keeping a ghost that revives when a list appears again.
    #[test]
    fn a_drag_whose_content_list_disappears_does_not_move_on_release() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res/empty"));
        let _ = harness.type_search("readme");
        let from = harness
            .content_text_rect("readme")
            .expect("the search result is painted")
            .center();
        let moved = from + vec2(20.0, 0.0);

        let _ = harness.actions(press(from));
        let _ = harness.actions(vec![Event::PointerMoved(moved)]);
        assert!(
            harness.panel.drag.is_some(),
            "the search-result drag is in flight"
        );

        // The query goes away without Escape (e.g. a host/rescan change): the
        // active folder is empty, so the grid is not drawn this pass.
        harness.panel.search.close_for_navigation();
        let _ = harness.frame_output(Vec::new());
        assert!(
            harness.panel.drag.is_some(),
            "no drawn widget reported the release yet"
        );

        let actions = harness.actions(release(moved));
        assert!(
            harness.panel.drag.is_none(),
            "a release with no owning widget drops the stale payload"
        );
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Assets(AssetAction::MoveRequested { .. }))),
            "a vanished list must not turn the release into a move: {actions:?}"
        );
        assert!(harness.panel.move_blocked.is_none());
    }

    /// Search results can put a direct child of the target and an entry from
    /// outside it into one selection. The child is already in place; it must be
    /// a no-op rather than a self-collision that blocks the real move.
    #[test]
    fn a_mixed_content_selection_skips_entries_already_in_the_target() {
        let mut state = EditorState::default();
        state.project = ProjectState::at("D:/project");
        state.project.tree.assemble(
            &[
                entry("res", NodeKind::Folder),
                entry("res/move-dest", NodeKind::Folder),
                entry("res/move-dest/move-a.md", NodeKind::File),
                entry("res/move-b.md", NodeKind::File),
            ],
            &[],
            false,
        );
        let mut harness = ProjectHarness::from_state(state);
        let _ = harness.type_search("move");
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/move-b.md"));
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/move-dest/move-a.md"));

        let actions = harness.content_drag_labels("move-b", "move-dest");

        assert!(
            has_asset(
                &actions,
                &AssetAction::MoveRequested {
                    paths: vec![rel("res/move-b.md")],
                    target: rel("res/move-dest"),
                }
            ),
            "the target's own child is skipped; the other entry moves: {actions:?}"
        );
        assert!(
            harness.panel.move_blocked.is_none(),
            "the target child must not block the move as a self-collision"
        );
    }

    fn search_texts(query: &str) -> Vec<String> {
        let mut harness = ProjectHarness::content_fixture();
        let _ = harness.type_search(query);
        harness.texts()
    }

    /// Feedback round 2: the first content row used to start on the header's
    /// closing rule, so the icons touched the chrome. The grid now starts
    /// `content_grid_top_pad` below the rule, and that gap stays fixed while the
    /// list scrolls.
    #[test]
    fn content_cells_start_below_the_header_with_breathing_room() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.selection.insert(rel("res"));
        let painted = harness.painted(Vec::new());
        let boundary = 0.28 * CANVAS.x;
        let header_bottom = style.toolbar_height
            + style.separator_width
            + style.header_height
            + style.separator_width;
        let selected = painted
            .iter()
            .find(|painted| {
                painted.fill == style.selected_bg.to_egui()
                    && painted.rect.left() >= boundary - 0.5
                    && painted.rect.width() >= 40.0
            })
            .expect("the selected content cell paints its fill");
        assert!(
            (selected.rect.top() - (header_bottom + style.content_grid_top_pad)).abs() < 0.5,
            "the first cell row starts below the header by the top-pad token, not on the rule: {:?}",
            selected.rect
        );
        assert!(
            selected.rect.top() - header_bottom >= 7.5,
            "the icon must not touch the header: {selected:?}"
        );

        // The same inset applies at minimum zoom, where the selected row's
        // full-width fill starts exactly at the body top instead of a grid cell.
        harness.state.project.view.content_icon_size = 0.0;
        let painted = harness.painted(Vec::new());
        let selected_row = painted
            .iter()
            .find(|painted| {
                painted.fill == style.selected_bg.to_egui()
                    && painted.rect.left() >= boundary - 0.5
                    && painted.rect.width() >= 100.0
            })
            .expect("the selected list row paints its fill");
        assert!(
            (selected_row.rect.top() - (header_bottom + style.content_grid_top_pad)).abs() < 0.5,
            "the list's first row also starts below the top pad: {:?}",
            selected_row.rect
        );
    }

    #[test]
    fn the_content_pane_lists_the_active_directory_in_grid_and_list_modes() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "models"),
            "the content pane shows the active folder's children: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "readme"));
        assert!(
            !texts.iter().any(|text| text == "md"),
            "grid mode shows icon + name, not the list's suffix column: {texts:?}"
        );

        // The slider's far left is the one-per-row list, with the suffix column
        // that the tree rows also carry.
        harness.state.project.view.content_icon_size = 0.0;
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "md"),
            "list mode shows the suffix: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "models"));
    }

    #[test]
    fn content_grid_hover_shows_the_full_file_or_folder_name_but_list_mode_does_not() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        harness.ctx.all_styles_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        let _ = harness.frame_output(Vec::new());

        let readme = harness
            .content_text_rect("readme")
            .expect("the readme grid cell is painted");
        let mut texts = harness.painted_text(vec![Event::PointerMoved(readme.center())]);
        for _ in 0..10 {
            if texts.iter().any(|text| text == "readme.md") {
                break;
            }
            texts = harness.painted_text(Vec::new());
        }
        assert!(
            texts.iter().any(|text| text == "readme.md"),
            "hovering a grid file cell shows its full name with the suffix: {texts:?}"
        );

        let materials = harness
            .content_text_rect("materials")
            .expect("the materials folder cell is painted");
        let _ = harness.painted_text(vec![Event::PointerMoved(materials.center())]);
        let mut texts = Vec::new();
        for _ in 0..10 {
            texts = harness.painted_text(Vec::new());
            if texts.iter().filter(|text| *text == "materials").count() > 1 {
                break;
            }
        }
        assert!(
            texts.iter().filter(|text| *text == "materials").count() > 1,
            "hovering a grid folder cell adds its folder-name tooltip: {texts:?}"
        );

        // Moving away hides the tooltip before the list-mode check.
        let _ = harness.painted_text(vec![Event::PointerMoved(Pos2::ZERO)]);
        harness.state.project.view.content_icon_size = 0.0;
        let _ = harness.frame_output(Vec::new());
        let readme = harness
            .content_text_rect("readme")
            .expect("the readme list row is painted");
        let _ = harness.painted_text(vec![Event::PointerMoved(readme.center())]);
        for _ in 0..4 {
            let _ = harness.frame_output(Vec::new());
        }
        let texts = harness.painted_text(Vec::new());
        assert!(
            !texts.iter().any(|text| text == "readme.md"),
            "list mode already shows name and suffix inline, so it adds no tooltip: {texts:?}"
        );
    }

    #[test]
    fn an_empty_folder_says_this_folder_is_empty() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res/empty"));
        harness.state.project.view.selection.clear();
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "This folder is empty"),
            "Tuanjie's wording for an empty content pane: {texts:?}"
        );
    }

    #[test]
    fn clicking_a_content_item_selects_it_without_moving_active() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let actions = harness.click_content_text("models");
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, mode: SelectMode::Replace })
                    if paths == &vec![rel("res/models")]
            )),
            "a grid click is a content selection: {actions:?}"
        );
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Project(ProjectAction::Select { .. }))),
            "the tree's Select action moves active; the grid must not use it"
        );

        harness.apply(&actions);
        assert!(
            harness
                .state
                .project
                .view
                .selection
                .contains(&rel("res/models")),
            "the clicked folder is selected"
        );
        assert_eq!(
            harness.state.project.view.active,
            Some(rel("res")),
            "selecting a grid folder must not enter it"
        );
    }

    #[test]
    fn shift_clicking_in_the_content_grid_selects_the_visible_range() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let first = harness.click_content_text("materials");
        harness.apply(&first);

        let last = harness
            .content_text_rect("readme")
            .expect("the readme cell is painted");
        let actions = harness.click_with(last.center(), Modifiers::SHIFT);
        let range = actions
            .iter()
            .find_map(|action| match action {
                Action::Project(ProjectAction::SelectContent { paths, mode }) => {
                    Some((paths.clone(), *mode))
                }
                _ => None,
            })
            .expect("a SelectContent action");
        assert_eq!(
            range.0,
            vec![
                rel("res/materials"),
                rel("res/models"),
                rel("res/readme.md")
            ],
            "the range follows the content pane's own visible order"
        );
        assert_eq!(range.1, SelectMode::Replace);
    }

    #[test]
    fn double_clicking_a_content_folder_navigates_and_a_file_opens() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let materials = harness
            .content_text_rect("materials")
            .expect("materials cell");
        let actions = harness.double_click(materials.center());
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::Navigate { path }) if path == &rel("res/materials")
            )),
            "double-clicking a content folder navigates: {actions:?}"
        );
        harness.apply(&actions);
        assert_eq!(
            harness.state.project.view.active,
            Some(rel("res/materials"))
        );

        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let readme = harness.content_text_rect("readme").expect("readme cell");
        let actions = harness.double_click(readme.center());
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::OpenRequested { path })
                    if path == &rel("res/readme.md")
            )),
            "double-clicking a content file opens it: {actions:?}"
        );
    }

    #[test]
    fn right_clicking_a_content_item_selects_it_and_opens_the_context_menu() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let rect = harness
            .content_text_rect("models")
            .expect("the models cell is painted");
        let actions = harness.right_click(rect.center());
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, .. })
                    if paths == &vec![rel("res/models")]
            )),
            "right-clicking an unselected item selects it first: {actions:?}"
        );
        assert!(
            harness
                .panel
                .menu
                .as_ref()
                .is_some_and(|menu| menu.pane == Pane::Content),
            "the menu remembers it was opened from the content pane"
        );
        let texts = harness.texts();
        for label in ["Create", "Rename", "Copy Path", "Reveal", "Delete"] {
            assert!(
                texts.iter().any(|text| text == label),
                "the content context menu paints {label:?}: {texts:?}"
            );
        }
    }

    #[test]
    fn the_tag_submenu_lists_every_tag_and_sends_one_attach_action() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        install_tags(
            &mut harness,
            &[
                ("res/readme.md", &["CombatSystem/Buffer"]),
                ("res/materials/blue.png", &["CombatSystem/Cooldown"]),
            ],
        );
        let readme = harness
            .content_text_rect("readme")
            .expect("the readme cell is painted");
        let actions = harness.right_click(readme.center());
        harness.apply(&actions);
        harness.time += 2.0;
        let _ = harness.click_text("Tag");
        harness.time += 2.0;

        let texts = harness.texts();
        for label in [
            "Create Tag…",
            "Filter tags…",
            "CombatSystem",
            "Buffer",
            "Cooldown",
        ] {
            assert!(
                texts.iter().any(|text| text == label),
                "the Tag submenu should show {label:?}: {texts:?}"
            );
        }
        let output = harness.frame_output(Vec::new());
        let painted = text_rects(&output);
        assert!(
            !painted
                .iter()
                .any(|(text, _)| text == "1 file" || text == "1 files" || text.ends_with(" files")),
            "the Tag submenu no longer shows a file-count line: {:?}",
            painted.iter().map(|(text, _)| text).collect::<Vec<_>>()
        );
        let create_top = painted
            .iter()
            .find(|(text, _)| text == "Create Tag…")
            .map(|(_, rect)| rect.top())
            .expect("Create Tag… is painted");
        let filter_top = painted
            .iter()
            .find(|(text, _)| text == "Filter tags…")
            .map(|(_, rect)| rect.top())
            .expect("Filter tags… is painted");
        assert!(
            create_top < filter_top,
            "Create Tag… sits above Filter tags…: create {create_top}, filter {filter_top}"
        );
        assert!(
            !painted.iter().any(|(text, _)| text == "▾" || text == "▸"),
            "the disclosure arrows must not come from font glyphs"
        );
        let arrows: Vec<_> = painted_polygons(&output)
            .into_iter()
            .filter(|(rect, _)| {
                (rect.width() - 8.0).abs() < 0.5 && (rect.height() - 4.0).abs() < 0.5
            })
            .collect();
        assert!(
            !arrows.is_empty(),
            "the expanded CombatSystem group paints the shared 8×4 vector chevron"
        );

        let actions = harness.click_text("Cooldown");
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Assets(AssetAction::SetTagRequested {
                    paths,
                    tag,
                    attach: true,
                }) if paths == &vec![rel("res/readme.md")]
                    && tag.as_str() == "CombatSystem/Cooldown"
            )),
            "clicking a tag asks the reducer to attach it: {actions:?}"
        );
        assert!(
            harness.panel.menu.is_some(),
            "a Tag toggle leaves the picker open for a second tag"
        );
    }

    #[test]
    fn the_tag_group_vector_chevron_collapses_and_expands_its_children() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        install_tags(
            &mut harness,
            &[(
                "res/readme.md",
                &["CombatSystem/Buffer", "CombatSystem/Cooldown"],
            )],
        );
        let readme = harness
            .content_text_rect("readme")
            .expect("the readme cell is painted");
        let actions = harness.right_click(readme.center());
        harness.apply(&actions);
        harness.time += 2.0;
        let _ = harness.click_text("Tag");
        harness.time += 2.0;

        let output = harness.frame_output(Vec::new());
        let group = text_rects(&output)
            .into_iter()
            .find(|(text, _)| text == "CombatSystem")
            .map(|(_, rect)| rect)
            .expect("the group row is painted");
        let expanded = painted_polygons(&output)
            .into_iter()
            .map(|(rect, _)| rect)
            .find(|rect| {
                (rect.center().y - group.center().y).abs() < 6.0
                    && rect.right() <= group.left()
                    && (rect.width() - 8.0).abs() < 0.5
                    && (rect.height() - 4.0).abs() < 0.5
            })
            .expect("the expanded group paints a downward vector chevron");
        let _ = harness.click(expanded.center());
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "CombatSystem"),
            "the group row stays visible: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text == "Buffer" || text == "Cooldown"),
            "clicking the vector chevron collapses the group: {texts:?}"
        );

        let output = harness.frame_output(Vec::new());
        let group = text_rects(&output)
            .into_iter()
            .find(|(text, _)| text == "CombatSystem")
            .map(|(_, rect)| rect)
            .expect("the group row stays painted");
        let collapsed = painted_polygons(&output)
            .into_iter()
            .map(|(rect, _)| rect)
            .find(|rect| {
                (rect.center().y - group.center().y).abs() < 6.0
                    && rect.right() <= group.left()
                    && (rect.width() - 4.0).abs() < 0.5
                    && (rect.height() - 8.0).abs() < 0.5
            })
            .expect("the collapsed group paints a rightward vector chevron");
        let _ = harness.click(collapsed.center());
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Buffer")
                && texts.iter().any(|text| text == "Cooldown"),
            "clicking the vector chevron again expands the group: {texts:?}"
        );
    }

    #[test]
    fn project_tag_choices_merge_the_project_and_all_bound_library_snapshots() {
        use kairos_editor_asset_library::{
            BindingScope, FileDigest, IndexState, LibraryBinding, LibraryFile, LibraryId,
            LibraryManifest, LibraryPath, LibraryRevision, LibrarySnapshot,
        };
        use kairos_editor_core::asset_libraries::{AssetLibrariesState, LibraryBindingState};

        let index =
            TagIndex::from_records([(rel("res/a.rs"), vec![String::from("Project/Buffer")])], 1);
        let id = LibraryId::new();
        let snapshot = LibrarySnapshot::new(kairos_editor_asset_library::SnapshotData {
            resolved_icon: None,
            manifest: LibraryManifest {
                format_version: 1,
                id,
                name: String::from("Test Library"),
                icon: None,
                description: None,
                content_root: LibraryPath::parse("assets").unwrap(),
                authors: Vec::new(),
                license: None,
            },
            revision: LibraryRevision::new("rev"),
            entries: Vec::new(),
            source_families: Vec::new(),
            files: vec![LibraryFile {
                path: LibraryPath::parse("notes/readme.txt").unwrap(),
                digest: FileDigest::from_digest([1; 32]),
                tags: vec![String::from("LibraryOnly/Tag")],
            }],
            directories: Vec::new(),
            diagnostics: Vec::new(),
            index_state: IndexState::NotPresent,
        });
        let libraries = AssetLibrariesState {
            libraries: vec![LibraryBindingState {
                binding: LibraryBinding::local(id, "D:/library"),
                scope: BindingScope::Local,
                snapshot: Some(snapshot),
                scanning: false,
                error: None,
                generation: 0,
            }],
            ..Default::default()
        };
        let choices = project_tag_choices(&index, &libraries);
        assert!(choices.contains(&TagPath::parse("Project/Buffer").unwrap()));
        assert!(choices.contains(&TagPath::parse("LibraryOnly/Tag").unwrap()));
    }

    #[test]
    fn create_tag_validates_the_path_then_asks_to_attach_it() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        install_tags(&mut harness, &[]);
        let readme = harness
            .content_text_rect("readme")
            .expect("the readme cell is painted");
        let actions = harness.right_click(readme.center());
        harness.apply(&actions);
        harness.time += 2.0;
        let _ = harness.click_text("Tag");
        harness.time += 2.0;
        assert!(harness.texts().iter().any(|text| text == "No tags yet"));
        let _ = harness.click_text("Create Tag…");
        harness.time += 2.0;
        let _ = harness.frame_output(Vec::new());

        let _ = harness.actions(vec![Event::Text(String::from("CombatSystem/Buffer"))]);
        let actions = harness.key_with(egui::Key::Enter, Modifiers::NONE);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Assets(AssetAction::SetTagRequested {
                    paths,
                    tag,
                    attach: true,
                }) if paths == &vec![rel("res/readme.md")]
                    && tag.as_str() == "CombatSystem/Buffer"
            )),
            "Create Tag should create and attach in one action: {actions:?}"
        );
    }

    #[test]
    fn tagged_files_show_their_tags_in_grid_list_and_tree_tooltips() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        harness.state.project.view.expanded.insert(rel("res"));
        install_tags(
            &mut harness,
            &[(
                "res/readme.md",
                &["CombatSystem/Buffer", "CombatSystem/Cooldown"],
            )],
        );
        harness.ctx.all_styles_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        let _ = harness.frame_output(Vec::new());
        let readme = harness
            .content_text_rect("readme")
            .expect("the readme grid cell is painted");
        let mut texts = harness.painted_text(vec![Event::PointerMoved(readme.center())]);
        for _ in 0..10 {
            if texts.iter().any(|text| text.contains("Tags\n")) {
                break;
            }
            texts = harness.painted_text(Vec::new());
        }
        assert!(
            texts.iter().any(|text| {
                text.contains("readme.md") && text.contains("Tags\nCombatSystem / Buffer")
            }),
            "the grid tooltip lists the hierarchical path: {texts:?}"
        );

        let _ = harness.painted_text(vec![Event::PointerMoved(Pos2::ZERO)]);
        harness.state.project.view.content_icon_size = 0.0;
        let _ = harness.frame_output(Vec::new());
        let row = harness
            .content_text_rect("readme")
            .expect("the readme list row is painted");
        let mut texts = harness.painted_text(vec![Event::PointerMoved(row.center())]);
        for _ in 0..10 {
            if texts.iter().any(|text| text.contains("Tags\n")) {
                break;
            }
            texts = harness.painted_text(Vec::new());
        }
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Tags\nCombatSystem / Buffer")),
            "tagged list rows need a Tag tooltip: {texts:?}"
        );

        let _ = harness.painted_text(vec![Event::PointerMoved(Pos2::ZERO)]);
        harness.state.project.view.content_icon_size = 64.0;
        let output = harness.frame_output(Vec::new());
        let boundary = 0.28 * CANVAS.x;
        let tree_row = text_rects(&output)
            .into_iter()
            .find(|(text, rect)| text == "readme" && rect.left() < boundary)
            .expect("the expanded tree shows the readme row")
            .1;
        let mut texts = harness.painted_text(vec![Event::PointerMoved(tree_row.center())]);
        for _ in 0..10 {
            if texts.iter().any(|text| text.contains("Tags\n")) {
                break;
            }
            texts = harness.painted_text(Vec::new());
        }
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Tags\nCombatSystem / Buffer")),
            "a tagged tree row also shows its Tags: {texts:?}"
        );
    }

    #[test]
    fn search_matches_tag_paths_with_and_without_the_tag_prefix() {
        for query in ["Docs", "tag:design/docs"] {
            let mut harness = ProjectHarness::content_fixture();
            harness.state.project.view.active = Some(rel("res"));
            install_tags(&mut harness, &[("res/readme.md", &["Design/Docs"])]);
            let _ = harness.type_search(query);

            assert!(
                harness.content_text_rect("readme").is_some(),
                "{query:?} must match readme.md through its Tag"
            );
        }
    }

    #[test]
    fn search_reports_that_the_tag_index_is_still_loading() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.assets.tags.loading = true;
        let _ = harness.type_search("docs");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text.contains("tags loading…")),
            "a tag search must not silently look like 'no more matches' while loading: {texts:?}"
        );

        harness.state.assets.tags.loading = false;
        harness.state.assets.tags.ready = true;
        let texts = harness.texts();
        assert!(
            !texts.iter().any(|text| text.contains("tags loading…")),
            "{texts:?}"
        );
    }

    #[test]
    fn right_clicking_content_blank_space_opens_the_active_folders_context_menu() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.right_click(pos2(600.0, 400.0));
        let menu = harness
            .panel
            .menu
            .as_ref()
            .expect("right-clicking the content background opens its folder menu");
        assert_eq!(
            menu.path,
            rel("res"),
            "the menu targets the active folder the content pane is showing"
        );
        assert!(menu.background);
        assert_eq!(menu.pane, Pane::Content);
        assert_eq!(menu.pos, pos2(600.0, 400.0));
        let texts = harness.texts();
        for label in ["Create", "Rename", "Copy Path", "Reveal", "Delete"] {
            assert!(
                texts.iter().any(|text| text == label),
                "the background context menu paints {label:?}: {texts:?}"
            );
        }

        // The active folder is not a cell in its own content view, so Rename
        // opens the matching tree row editor, exactly like that row's menu.
        let _ = harness.click_text("Rename");
        let edit = harness
            .panel
            .rename
            .as_ref()
            .expect("Rename opens the active folder's editor");
        assert_eq!(edit.path, rel("res"));
        assert_eq!(edit.pane, Pane::Tree);
    }

    #[test]
    fn content_blank_context_menu_create_targets_the_active_folder_in_content() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.right_click(pos2(600.0, 400.0));
        let create = harness
            .text_rect(Vec::new(), "Create")
            .expect("the background menu paints Create");
        let _ = harness.click(create.center());
        harness.time += 2.0;
        let folder = harness
            .text_rect(Vec::new(), "Folder")
            .expect("the Create submenu paints Folder");
        let actions = harness.click(folder.center());
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Assets(AssetAction::CreateRequested { parent, .. })
                    if parent == &rel("res")
            )),
            "Create from the content background stays in the active folder: {actions:?}"
        );
        assert_eq!(
            harness
                .panel
                .pending_create
                .as_ref()
                .map(|create| create.pane),
            Some(Pane::Content),
            "the created row should start its rename in the content grid"
        );
    }

    #[test]
    fn right_clicking_an_empty_content_folder_opens_its_folder_menu() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res/empty"));
        // Hit-testing reads the previous pass's widget rects: let the empty
        // surface be laid out before the right click.
        let _ = harness.frame_output(Vec::new());
        let _ = harness.right_click(pos2(600.0, 400.0));
        let menu = harness
            .panel
            .menu
            .as_ref()
            .expect("an empty folder's blank surface opens its context menu");
        assert_eq!(menu.path, rel("res/empty"));
        assert!(menu.background);
        assert!(harness.panel.menu.as_ref().is_some_and(|menu| menu.open));
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Create"),
            "the empty-state context menu is the folder menu: {texts:?}"
        );
    }

    #[test]
    fn content_arrow_keys_move_the_selection_and_enter_opens() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let first = harness.click_content_text("materials");
        harness.apply(&first);

        let actions = harness.key_with(egui::Key::ArrowRight, Modifiers::NONE);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, mode: SelectMode::Replace })
                    if paths == &vec![rel("res/models")]
            )),
            "ArrowRight moves to the next content cell: {actions:?}"
        );
        harness.apply(&actions);

        let actions = harness.key_with(egui::Key::Enter, Modifiers::NONE);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::Navigate { path }) if path == &rel("res/models")
            )),
            "Enter on a selected content folder navigates: {actions:?}"
        );
    }

    #[test]
    fn f2_starts_the_inline_rename_in_the_content_grid() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let first = harness.click_content_text("models");
        harness.apply(&first);

        let actions = harness.key_with(egui::Key::F2, Modifiers::NONE);
        assert!(actions.is_empty(), "F2 only opens the editor: {actions:?}");
        let edit = harness
            .panel
            .rename
            .as_ref()
            .expect("F2 opens the rename editor");
        assert_eq!(edit.path, rel("res/models"));
        assert_eq!(edit.buffer, "models");
        assert!(
            edit.pane == Pane::Content,
            "the editor must be drawn in the grid cell, not the tree row"
        );
    }

    #[test]
    fn typing_in_the_search_field_filters_the_content_and_shows_scope_tabs() {
        let mut harness = ProjectHarness::content_fixture();
        let _ = harness.type_search("Suzanne");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Suzanne"),
            "the matching asset is in the result list: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text == "materials" || text == "models"),
            "non-matching content is hidden: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "1 results"),
            "the status bar counts the hits: {texts:?}"
        );
        for label in [
            "Search:",
            "All",
            "In Assets",
            "In Library",
            "Selected folder",
        ] {
            assert!(
                texts.iter().any(|text| text == label),
                "the search header paints {label:?}: {texts:?}"
            );
        }
        assert!(
            texts.iter().any(|text| text == "res"),
            "the tree is not filtered by a search: {texts:?}"
        );
    }

    #[test]
    fn asset_libraries_toggle_appends_library_hits_badges_and_counts() {
        let mut harness = ProjectHarness::content_fixture();
        install_library(
            &mut harness,
            "Harbor Kit",
            &[
                ("materials/brick.mat", "material", &["CombatSystem/Buffer"]),
                ("textures/brick.png", "texture", &[]),
                ("models/lantern.mesh", "mesh", &[]),
            ],
        );
        let _ = harness.type_search("brick");
        let texts = harness.texts();
        assert!(
            harness.state.project.view.include_libraries,
            "Asset Libraries search inclusion starts on"
        );
        assert!(
            texts.iter().any(|text| text == "Harbor Kit"),
            "the default-on search appends Library hits with their badge: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "brick"), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|text| text == "2 results · 2 in libraries"),
            "the status bar splits the total and Library count: {texts:?}"
        );

        let _ = harness.click_text("Selected folder");
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text == "2 results · 2 in libraries"),
            "project scopes do not filter the Library results: {texts:?}"
        );

        let actions = harness.click(toolbar_libraries_center());
        assert!(has(&actions, &ProjectAction::SetIncludeLibraries(false)));
        harness.apply(&actions);
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "No results"),
            "turning the toggle off restores the project-only result: {texts:?}"
        );
        assert!(!texts.iter().any(|text| text == "Harbor Kit"));

        let actions = harness.click(toolbar_libraries_center());
        assert!(has(&actions, &ProjectAction::SetIncludeLibraries(true)));
        harness.apply(&actions);
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Harbor Kit"),
            "turning it back on restores the Library hits: {texts:?}"
        );
    }

    #[test]
    fn library_search_hit_tooltips_name_their_library() {
        let mut harness = ProjectHarness::content_fixture();
        install_library(
            &mut harness,
            "Harbor Kit",
            &[("materials/brick.mat", "material", &["CombatSystem/Buffer"])],
        );
        harness.ctx.all_styles_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        let _ = harness.type_search("brick");
        let _ = harness.frame_output(Vec::new());
        let cell = harness
            .content_text_rect("brick")
            .expect("the Library hit cell is painted");
        let mut texts = harness.painted_text(vec![Event::PointerMoved(cell.center())]);
        for _ in 0..10 {
            if texts
                .iter()
                .any(|text| text.contains("Library: Harbor Kit"))
            {
                break;
            }
            texts = harness.painted_text(Vec::new());
        }
        assert!(
            texts.iter().any(|text| {
                text.contains("Library: Harbor Kit") && text.contains("Tags\nCombatSystem / Buffer")
            }),
            "a cross-library search hit names its Library ahead of its Tags: {texts:?}"
        );
    }

    #[test]
    fn cross_library_search_keeps_project_results_and_counts_both_sections() {
        let mut harness = ProjectHarness::content_fixture();
        install_library(
            &mut harness,
            "Harbor Kit",
            &[("textures/blue_extra.png", "texture", &[])],
        );
        let _ = harness.type_search("blue");
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text == "3 results · 1 in libraries"),
            "2 project hits plus 1 Library hit: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "blue_extra")
                && texts.iter().any(|text| text == "Harbor Kit"),
            "both sections paint their hits: {texts:?}"
        );
    }

    #[test]
    fn refreshing_a_library_snapshot_invalidates_cross_library_hits_immediately() {
        let mut harness = ProjectHarness::content_fixture();
        let id = install_library(
            &mut harness,
            "Harbor Kit",
            &[
                ("materials/brick.mat", "material", &[]),
                ("textures/brick.png", "texture", &[]),
            ],
        );
        let _ = harness.type_search("brick");
        assert!(
            harness
                .texts()
                .iter()
                .any(|text| text == "2 results · 2 in libraries")
        );

        let row = &mut harness.state.asset_libraries.libraries[0];
        row.snapshot = Some(library_snapshot(
            id,
            "Harbor Kit",
            &[("materials/brick.mat", "material", &[])],
        ));
        row.generation += 1;
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text == "1 results · 1 in libraries"),
            "a new snapshot generation replaces the cached hits at once: {texts:?}"
        );
        assert!(
            !texts
                .iter()
                .any(|text| text == "2 results · 2 in libraries")
        );
    }

    /// Run this test alone with KAIROS_LIBRARY_BENCH_SIZE=10000 or 100000.
    /// Half the hits also exist in the project, under their own project paths.
    #[test]
    fn cross_library_search_scale_and_imported_hit_deduplication() {
        use kairos_editor_core::ImportedAssetLocation;
        use std::time::Instant;
        let count: usize = std::env::var("KAIROS_LIBRARY_BENCH_SIZE")
            .ok()
            .and_then(|n| n.parse().ok())
            .unwrap_or(500);
        let mut harness = ProjectHarness::content_fixture();
        let paths: Vec<_> = (0..count)
            .map(|i| format!("textures/brick_{i:06}.png"))
            .collect();
        let entries: Vec<_> = paths
            .iter()
            .map(|path| (path.as_str(), "texture", &["Set/Stone"][..]))
            .collect();
        let id = install_library(&mut harness, "Quarry", &entries);
        let libraries = &mut harness.state.asset_libraries;
        let snapshot = libraries.libraries[0].snapshot.as_ref().unwrap();
        let mut files = vec![entry("res", NodeKind::Folder)];
        let mut imports = Vec::new();
        for (i, item) in snapshot.entries.iter().take(count / 2).enumerate() {
            let path = format!("res/brick_{i:06}.png");
            files.push(entry(&path, NodeKind::File));
            imports.push(ImportedAssetLocation {
                library: id,
                library_name: "Quarry".into(),
                entry: item.guid,
                path,
            });
        }
        libraries.imported_assets.replace(imports);
        let project = &mut harness.state.project;
        project.tree.assemble(&files, &[], false);
        let mut search = SearchSession::default();
        search.set_text("brick");
        let mut content = ContentState::new();
        let start = Instant::now();
        let first = content.update_project(project, &TagIndex::default(), &search, libraries);
        let wide = start.elapsed();
        assert_eq!(first.library_hits.len(), count - count / 2);
        assert_eq!(first.items.len(), count / 2);
        let start = Instant::now();
        for _ in 0..100 {
            let same = content.update_project(project, &TagIndex::default(), &search, libraries);
            assert!(!same.reset_scroll);
            std::hint::black_box(same);
        }
        let idle = start.elapsed() / 100;
        let start = Instant::now();
        let copy = std::hint::black_box(snapshot.clone());
        let clone_time = start.elapsed();
        assert_eq!(copy.entries.len(), count);
        eprintln!("entries={count} wide={wide:?} idle={idle:?} clone={clone_time:?}");
        libraries.libraries[0].scanning = true;
        let refreshing = content.update_project(project, &TagIndex::default(), &search, libraries);
        assert!(!refreshing.reset_scroll);
        assert_eq!(refreshing.library_hits.len(), count - count / 2);
        assert!(refreshing.library_issues[0].using_cached_snapshot);
        libraries.libraries[0].scanning = false;
        libraries.libraries[0].error = Some("offline".into());
        let offline = content.update_project(project, &TagIndex::default(), &search, libraries);
        assert!(!offline.reset_scroll);
        assert!(offline.library_issues[0].message.contains("offline"));
        libraries.libraries[0].error = None;
        if std::env::var_os("KAIROS_LIBRARY_BENCH_PAINT").is_some() {
            harness.panel.search = search;
            harness.panel.content = content;
            let _ = harness.frame_output(Vec::new());
            let start = Instant::now();
            for _ in 0..100 {
                let _ = std::hint::black_box(harness.frame_output(Vec::new()));
            }
            eprintln!("headless_project_frame={:?}", start.elapsed() / 100);
            let totals = format!("{count} results · {} in libraries", count - count / 2);
            assert!(harness.texts().contains(&totals));
        } else {
            libraries.imported_assets.replace(Vec::new());
            let detached =
                content.update_project(project, &TagIndex::default(), &search, libraries);
            assert!(detached.reset_scroll);
            assert_eq!(detached.library_hits.len(), count);
        }
    }

    #[test]
    fn cross_library_search_updates_status_without_changing_the_query_or_revision() {
        let mut harness = ProjectHarness::content_fixture();
        install_library(
            &mut harness,
            "Harbor Kit",
            &[("materials/brick.mat", "material", &[])],
        );
        let row = &mut harness.state.asset_libraries.libraries[0];
        let snapshot = row.snapshot.take();
        row.scanning = true;
        let _ = harness.type_search("brick");
        assert!(harness.texts().iter().any(|text| text.contains("scanning")));
        let row = &mut harness.state.asset_libraries.libraries[0];
        row.scanning = false;
        row.error = Some("unreachable".into());
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text.contains("unreachable")),
            "{texts:?}"
        );
        assert!(!texts.iter().any(|text| text.contains("scanning")));
        let row = &mut harness.state.asset_libraries.libraries[0];
        row.snapshot = snapshot;
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text == "1 results · 1 in libraries"),
            "{texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text.contains("unreachable") && text.contains("cached")),
            "{texts:?}"
        );
        let row = &mut harness.state.asset_libraries.libraries[0];
        row.error = None;
        row.scanning = true;
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text.contains("refreshing")),
            "{texts:?}"
        );
        assert!(texts.iter().any(|text| text == "brick"));
        harness.state.asset_libraries.libraries[0].scanning = false;
        let texts = harness.texts();
        assert!(texts.iter().any(|text| text == "brick"));
        assert!(
            !texts
                .iter()
                .any(|text| text.contains("refreshing") || text.contains("unreachable"))
        );
    }

    #[test]
    fn cross_library_search_shows_unavailable_libraries_instead_of_no_hits() {
        let mut harness = ProjectHarness::content_fixture();
        install_library(
            &mut harness,
            "Harbor Kit",
            &[("materials/brick.mat", "material", &[])],
        );
        let row = &mut harness.state.asset_libraries.libraries[0];
        row.snapshot = None;
        row.scanning = true;
        row.generation += 1;
        let _ = harness.type_search("brick");
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text == "Asset Libraries unavailable"),
            "an unfinished scan is visible, not an empty result: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("scanning")),
            "the status line names the unavailable Library: {texts:?}"
        );
        assert!(!texts.iter().any(|text| text == "No results"));
    }

    #[test]
    fn clicking_a_library_hit_selects_it_without_touching_the_project_tree() {
        let mut harness = ProjectHarness::content_fixture();
        let id = install_library(
            &mut harness,
            "Harbor Kit",
            &[("textures/brick_tile.png", "texture", &[])],
        );
        let _ = harness.type_search("brick_tile");
        let rect = harness
            .content_text_rect("brick_tile")
            .expect("the Library hit is painted in the content grid");
        let actions = harness.click(rect.center());
        assert!(
            actions.is_empty(),
            "a Library result is not a project action: {actions:?}"
        );
        assert_eq!(
            harness.panel.selected_library_hit,
            Some((id, String::from("textures/brick_tile.png")))
        );
        assert!(harness.state.project.view.selection.is_empty());
    }

    #[test]
    fn double_clicking_a_library_hit_requests_import_in_the_active_folder() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let id = install_library(
            &mut harness,
            "Harbor Kit",
            &[("materials/brick.mat", "material", &[])],
        );
        let guid = harness
            .state
            .asset_libraries
            .library(id)
            .unwrap()
            .snapshot
            .as_ref()
            .unwrap()
            .entries[0]
            .guid;
        let _ = harness.type_search("brick");
        // Let the click into the search field age out of egui's double-click
        // window so the two clicks on the hit form a double click.
        harness.time += 1.0;
        let rect = harness
            .content_text_rect("brick")
            .expect("the Library hit is painted");
        let actions = harness.double_click(rect.center());
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::AssetLibraries(AssetLibrariesAction::ImportDialogRequested {
                    library,
                    guids,
                    destination,
                }) if *library == id && guids == &vec![guid] && destination == "res"
            )),
            "double-click opens the import dialog with the active content folder: {actions:?}"
        );
        assert!(
            actions.iter().all(|action| !matches!(
                action,
                Action::Project(ProjectAction::OpenRequested { .. })
            )),
            "the library entry is imported, never opened as a project file: {actions:?}"
        );
    }

    fn imported_project_fixture() -> ProjectHarness {
        let mut state = EditorState::default();
        state.project = ProjectState::at("D:/project");
        state.project.tree.assemble(
            &[
                entry("res", NodeKind::Folder),
                entry("res/env", NodeKind::Folder),
                entry("res/env/materials", NodeKind::Folder),
                entry("res/env/materials/brick.mat", NodeKind::File),
                entry("Library", NodeKind::Folder),
            ],
            &[String::from("Library")],
            false,
        );
        ProjectHarness::from_state(state)
    }

    #[test]
    fn an_imported_library_entry_is_the_project_item_and_shows_its_library_origin() {
        let mut harness = imported_project_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let id = install_library(
            &mut harness,
            "Harbor Kit",
            &[("materials/brick.mat", "material", &[])],
        );
        let guid = harness
            .state
            .asset_libraries
            .library(id)
            .unwrap()
            .snapshot
            .as_ref()
            .unwrap()
            .entries[0]
            .guid;
        harness.state.project.tree.assemble(
            &[
                entry("res", NodeKind::Folder),
                entry("res/env", NodeKind::Folder),
                entry("res/env/materials", NodeKind::Folder),
                entry("res/env/materials/brick.mat", NodeKind::File),
                entry("Library", NodeKind::Folder),
            ],
            &[String::from("Library")],
            false,
        );
        harness.state.asset_libraries.imported_assets.push(
            kairos_editor_core::ImportedAssetLocation {
                library: id,
                library_name: String::from("Harbor Kit"),
                entry: guid,
                path: String::from("res/env/materials/brick.mat"),
            },
        );
        let _ = harness.type_search("brick");
        harness.time += 1.0;
        let output = harness.frame_output(Vec::new());
        let brick_cells = text_rects(&output)
            .into_iter()
            .filter(|(text, rect)| text == "brick" && rect.center().y > 100.0)
            .count();
        assert_eq!(
            brick_cells, 1,
            "the imported asset is one project item, with no duplicate Library row"
        );
        assert!(
            harness.texts().iter().any(|text| text == "Harbor Kit"),
            "the project item keeps showing its Library source badge"
        );
        let rect = harness
            .content_text_rect("brick")
            .expect("the project item is painted");
        let actions = harness.click(rect.center());
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, .. })
                    if paths == &vec![rel("res/env/materials/brick.mat")]
            )),
            "clicking selects the imported project file: {actions:?}"
        );
        assert!(harness.panel.selected_library_hit.is_none());
        harness.time += 1.0;
        let actions = harness.double_click(rect.center());
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::OpenRequested { path })
                    if path == &rel("res/env/materials/brick.mat")
            )),
            "double-click opens the project file itself: {actions:?}"
        );
        assert!(
            actions.iter().all(|action| !matches!(
                action,
                Action::AssetLibraries(AssetLibrariesAction::ImportDialogRequested { .. })
                    | Action::Project(ProjectAction::Locate { .. })
            )),
            "the imported item is neither re-imported nor treated as a separate Library hit: {actions:?}"
        );
    }

    #[test]
    fn imported_project_files_show_their_library_in_badges_tooltips_and_status() {
        let mut harness = imported_project_fixture();
        harness.state.project.view.active = Some(rel("res/env/materials"));
        let id = install_library(
            &mut harness,
            "Harbor Kit",
            &[("materials/brick.mat", "material", &[])],
        );
        let guid = harness
            .state
            .asset_libraries
            .library(id)
            .unwrap()
            .snapshot
            .as_ref()
            .unwrap()
            .entries[0]
            .guid;
        harness.state.asset_libraries.imported_assets.push(
            kairos_editor_core::ImportedAssetLocation {
                library: id,
                library_name: String::from("Harbor Kit"),
                entry: guid,
                path: String::from("res/env/materials/brick.mat"),
            },
        );
        harness.ctx.all_styles_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "Harbor Kit"),
            "the directory listing carries the Library badge: {texts:?}"
        );
        let cell = harness
            .content_text_rect("brick")
            .expect("the imported project file cell is painted");
        let mut texts = harness.painted_text(vec![Event::PointerMoved(cell.center())]);
        for _ in 0..10 {
            if texts
                .iter()
                .any(|text| text.contains("Library: Harbor Kit"))
            {
                break;
            }
            texts = harness.painted_text(Vec::new());
        }
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Library: Harbor Kit")),
            "the project file's tooltip names its Library: {texts:?}"
        );
    }

    #[test]
    fn right_clicking_a_library_hit_offers_import_and_copy_path() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let id = install_library(
            &mut harness,
            "Harbor Kit",
            &[("materials/brick.mat", "material", &[])],
        );
        let guid = harness
            .state
            .asset_libraries
            .library(id)
            .unwrap()
            .snapshot
            .as_ref()
            .unwrap()
            .entries[0]
            .guid;
        let _ = harness.type_search("brick");
        let rect = harness
            .content_text_rect("brick")
            .expect("the Library hit is painted");
        let _ = harness.right_click(rect.center());
        harness.time += 2.0;
        let texts = harness.texts();
        for label in ["Import to Project…", "Copy Path"] {
            assert!(
                texts.iter().any(|text| text == label),
                "the library hit menu offers {label:?}: {texts:?}"
            );
        }
        let actions = harness.click_text("Import to Project…");
        assert_eq!(
            actions,
            vec![Action::AssetLibraries(
                AssetLibrariesAction::ImportDialogRequested {
                    library: id,
                    guids: vec![guid],
                    destination: String::from("res"),
                }
            )]
        );
    }

    #[test]
    fn search_understands_unitys_type_filters() {
        let texts = search_texts("t: Material");
        assert!(texts.iter().any(|text| text == "red"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "blue"), "{texts:?}");
        assert!(!texts.iter().any(|text| text == "Suzanne"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "2 results"), "{texts:?}");

        for query in ["t:material", "t:mat"] {
            let texts = search_texts(query);
            assert!(
                texts.iter().any(|text| text == "2 results"),
                "{query}: {texts:?}"
            );
        }

        let texts = search_texts("t:mat,png");
        assert!(
            texts.iter().any(|text| text == "4 results"),
            "materials OR textures: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "Suzanne"));
        assert!(!texts.iter().any(|text| text == "readme"));

        let texts = search_texts("t:folder");
        assert!(
            texts.iter().any(|text| text == "4 results"),
            "folders in Assets: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "materials"));
        assert!(!texts.iter().any(|text| text == "readme"));
    }

    #[test]
    fn search_understands_path_filters_and_exclusions() {
        for query in ["p:res/models", "res/mod"] {
            let texts = search_texts(query);
            assert!(
                texts.iter().any(|text| text == "2 results"),
                "{query} matches the models folder and Suzanne.png: {texts:?}"
            );
            assert!(texts.iter().any(|text| text == "models"));
            assert!(texts.iter().any(|text| text == "Suzanne"));
            assert!(!texts.iter().any(|text| text == "readme"));
        }

        // `p:` only looks at the directory path, not the file name.
        let texts = search_texts("p:readme");
        assert!(
            texts.iter().any(|text| text == "No results"),
            "the file name is not part of the p: path: {texts:?}"
        );

        let texts = search_texts("blue -t:mat");
        assert!(
            texts.iter().any(|text| text == "1 results"),
            "the exclusion removes blue.mat, leaving blue.png: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "blue"));
    }

    #[test]
    fn search_scopes_filter_to_assets_library_or_everything() {
        let mut harness = ProjectHarness::content_fixture();
        let _ = harness.type_search("intro");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "No results"),
            "default scope In Assets excludes Library: {texts:?}"
        );

        let _ = harness.click_text("In Library");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "1 results"),
            "In Library finds the Library asset: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "intro"));

        let _ = harness.click_text("All");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "1 results"),
            "All searches Library too: {texts:?}"
        );

        let _ = harness.click_text("In Assets");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "No results"),
            "In Assets excludes Library again: {texts:?}"
        );
    }

    #[test]
    fn selected_folder_scope_searches_the_active_directory_only() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res/models"));
        let _ = harness.type_search("blue");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "2 results"),
            "In Assets finds blue.mat and blue.png: {texts:?}"
        );

        let _ = harness.click_text("Selected folder");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "No results"),
            "res/models holds no blue asset: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "0 results"));

        let _ = harness.click_text("In Assets");
        let texts = harness.texts();
        assert!(texts.iter().any(|text| text == "2 results"), "{texts:?}");
    }

    #[test]
    fn selecting_a_search_result_does_not_move_the_active_directory() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.type_search("red");
        let _ = harness.click_text("Selected folder");

        let rect = harness
            .content_text_rect("red")
            .expect("the red material is in the results");
        let actions = harness.click(rect.center());
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, mode: SelectMode::Replace })
                    if paths == &vec![rel("res/materials/red.mat")]
            )),
            "a result click is a content selection: {actions:?}"
        );
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Project(ProjectAction::Select { .. }))),
            "no Select action may move the Selected folder scope: {actions:?}"
        );
        harness.apply(&actions);
        assert_eq!(
            harness.state.project.view.active,
            Some(rel("res")),
            "the Selected folder scope must not drift to the hit's folder"
        );
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "1 results"),
            "the search is still live after selecting a hit: {texts:?}"
        );
    }

    #[test]
    fn escape_clears_the_search_and_restores_the_folder_view() {
        let mut harness = ProjectHarness::content_fixture();
        let _ = harness.type_search("Suzanne");
        assert!(harness.texts().iter().any(|text| text == "1 results"));

        let _ = harness.key_with(egui::Key::Escape, Modifiers::NONE);
        let texts = harness.texts();
        assert!(
            !texts.iter().any(|text| text == "Search:"),
            "the scope tabs disappear with the search: {texts:?}"
        );
        assert!(
            !texts.iter().any(|text| text == "1 results"),
            "the status bar returns to the item count: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "2 items"),
            "the root's children are counted again: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "Search"),
            "the empty field shows its placeholder again: {texts:?}"
        );
    }

    #[test]
    fn ctrl_f_focuses_the_search_field() {
        let mut harness = ProjectHarness::content_fixture();
        let modifiers = Modifiers::CTRL;
        let _ = harness.actions_with_modifiers(
            vec![Event::Key {
                key: egui::Key::F,
                physical_key: Some(egui::Key::F),
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
        );
        let actions = harness.type_text("Suzanne");
        assert!(actions.is_empty(), "typing only filters: {actions:?}");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "1 results"),
            "Ctrl+F puts focus in the search field: {texts:?}"
        );
    }

    #[test]
    fn ctrl_f_selects_the_existing_query_so_typing_replaces_it() {
        let mut harness = ProjectHarness::content_fixture();
        let _ = harness.type_search("Suzanne");
        assert!(harness.texts().iter().any(|text| text == "1 results"));
        let modifiers = Modifiers::CTRL;
        let _ = harness.actions_with_modifiers(
            vec![Event::Key {
                key: egui::Key::F,
                physical_key: Some(egui::Key::F),
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
        );
        let _ = harness.type_text("red");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "1 results"),
            "typing after Ctrl+F replaces the old query: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "red"), "{texts:?}");
        assert!(!texts.iter().any(|text| text == "Suzanne"), "{texts:?}");
    }

    #[test]
    fn hidden_entries_join_search_only_with_the_eye_on() {
        let mut harness = ProjectHarness::content_fixture();
        let _ = harness.type_search("secret");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "No results"),
            "a dot file is hidden from search while the eye is off: {texts:?}"
        );

        harness.state.project.view.show_hidden = true;
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "1 results"),
            "showing hidden files lets the dot file match: {texts:?}"
        );
    }

    #[test]
    fn the_status_bar_shows_the_selected_items_path() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res/materials"));
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/materials/red.mat"));
        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text == "project/res/materials/red.mat"),
            "the selected item's full path sits left of the zoom slider: {texts:?}"
        );
        assert!(texts.iter().any(|text| text == "3 items"));

        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/materials/blue.mat"));
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "2 selected"),
            "a multi-selection is summarized: {texts:?}"
        );

        harness.state.project.view.selection.clear();
        harness.state.project.view.active = Some(rel("res/models"));
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "project/res/models"),
            "with nothing selected the active directory's path is shown: {texts:?}"
        );
    }

    #[test]
    fn the_zoom_slider_sits_in_the_content_status_bar() {
        let style = ProjectStyle::dark();
        let mut harness = ProjectHarness::content_fixture();
        let painted = harness.painted(Vec::new());
        let status = Rect::from_min_size(
            pos2(0.0, CANVAS.y - style.status_height),
            vec2(CANVAS.x, style.status_height),
        );
        let slider = zoom_slider_rect(status, 0.28 * CANVAS.x, &style);
        assert!(
            painted.iter().any(|painted| {
                painted.fill == style.zoom_track.to_egui() && slider.contains(painted.rect.center())
            }),
            "the zoom track sits in the content half of the status bar: {painted:?}"
        );
        assert!(
            painted.iter().any(|painted| {
                painted.fill == style.zoom_track_active.to_egui()
                    && slider.contains(painted.rect.center())
            }),
            "the filled part of the zoom track sits beside the handle: {painted:?}"
        );
    }

    fn zoom_slider_rect_for_test() -> Rect {
        let style = ProjectStyle::dark();
        let status = Rect::from_min_size(
            pos2(0.0, CANVAS.y - style.status_height),
            vec2(CANVAS.x, style.status_height),
        );
        zoom_slider_rect(status, 0.28 * CANVAS.x, &style)
    }

    #[test]
    fn clicking_the_zoom_slider_leaves_list_mode_and_a_right_click_zooms_in() {
        let slider = zoom_slider_rect_for_test();
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));

        // Far left of the track: the one-per-row list.
        let actions = harness.click(pos2(slider.left() + 1.0, slider.center().y));
        let size = actions
            .iter()
            .find_map(|action| match action {
                Action::Project(ProjectAction::SetContentIconSize(size)) => Some(*size),
                _ => None,
            })
            .expect("a click on the track commits one icon-size action");
        assert_eq!(size, 0.0, "the far left is the list view");
        assert_eq!(
            actions
                .iter()
                .filter(|action| matches!(
                    action,
                    Action::Project(ProjectAction::SetContentIconSize(_))
                ))
                .count(),
            1,
            "one completed click is one action: {actions:?}"
        );
        harness.apply(&actions);
        assert!(
            harness.texts().iter().any(|text| text == "md"),
            "the list view shows the suffix column"
        );

        // Near the right edge: a large grid icon.
        let actions = harness.click(pos2(slider.right() - 1.0, slider.center().y));
        let size = actions
            .iter()
            .find_map(|action| match action {
                Action::Project(ProjectAction::SetContentIconSize(size)) => Some(*size),
                _ => None,
            })
            .expect("the click commits the new size");
        assert!(
            size > 90.0,
            "the right edge is the largest grid, got {size}"
        );
        harness.apply(&actions);
        assert_eq!(harness.state.project.view.content_icon_size, size);
        assert!(
            !harness.texts().iter().any(|text| text == "md"),
            "returning to the grid hides the suffix column"
        );
    }

    #[test]
    fn dragging_the_zoom_slider_emits_one_action_on_release() {
        let slider = zoom_slider_rect_for_test();
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.content_icon_size = 0.0;
        let from = pos2(slider.left() + 1.0, slider.center().y);
        let to = pos2(slider.center().x, slider.center().y);
        let press_actions = harness.actions(press(from));
        let move_actions = harness.actions(vec![Event::PointerMoved(to)]);
        let emitted = |actions: &[Action]| {
            actions.iter().any(|action| {
                matches!(
                    action,
                    Action::Project(ProjectAction::SetContentIconSize(_))
                )
            })
        };
        assert!(
            !emitted(&press_actions),
            "a press starts the local drag without committing: {press_actions:?}"
        );
        assert!(
            !emitted(&move_actions),
            "moves stay local until the gesture ends: {move_actions:?}"
        );
        // The grid reflows from the local drag value before the action lands.
        assert!(
            !harness.texts().iter().any(|text| text == "md"),
            "the grid follows the drag value immediately"
        );
        let actions = harness.actions(release(to));
        let sizes: Vec<f32> = actions
            .iter()
            .filter_map(|action| match action {
                Action::Project(ProjectAction::SetContentIconSize(size)) => Some(*size),
                _ => None,
            })
            .collect();
        assert_eq!(
            sizes.len(),
            1,
            "the drag commits exactly once on release: {actions:?}"
        );
        assert!(
            (24.0..=96.0).contains(&sizes[0]),
            "the committed size is a grid size: {sizes:?}"
        );
    }

    #[test]
    fn double_clicking_the_zoom_slider_restores_the_default_size() {
        let slider = zoom_slider_rect_for_test();
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.content_icon_size = 0.0;
        let _ = harness.frame_output(Vec::new());
        let at = pos2(slider.center().x, slider.center().y);

        // A real double click: press/release twice on the same point.
        let actions = harness.double_click(at);
        let sizes: Vec<f32> = actions
            .iter()
            .filter_map(|action| match action {
                Action::Project(ProjectAction::SetContentIconSize(size)) => Some(*size),
                _ => None,
            })
            .collect();
        assert_eq!(
            sizes.last().copied(),
            Some(CONTENT_ICON_DEFAULT),
            "the second click restores the default 48 px grid: {actions:?}"
        );
        harness.apply(&actions);
        assert!(
            (harness.state.project.view.content_icon_size - CONTENT_ICON_DEFAULT).abs() < 0.001,
            "the default size lands in the view"
        );
    }

    #[test]
    fn ctrl_clicking_a_content_item_toggles_it_without_moving_active() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let first = harness.click_content_text("materials");
        harness.apply(&first);

        let models = harness
            .content_text_rect("models")
            .expect("the models cell is painted");
        let second = harness.click_with(models.center(), Modifiers::CTRL);
        harness.apply(&second);
        let tail = harness
            .content_text_rect("readme")
            .expect("the readme cell is painted");
        let actions = harness.click_with(tail.center(), Modifiers::CTRL);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, mode: SelectMode::Toggle })
                    if paths == &vec![rel("res/readme.md")]
            )),
            "Ctrl+click is a content toggle: {actions:?}"
        );
        harness.apply(&actions);
        assert!(
            harness
                .state
                .project
                .view
                .selection
                .contains(&rel("res/materials"))
                && harness
                    .state
                    .project
                    .view
                    .selection
                    .contains(&rel("res/models"))
                && harness
                    .state
                    .project
                    .view
                    .selection
                    .contains(&rel("res/readme.md")),
            "the earlier selections survive"
        );
        assert_eq!(harness.state.project.view.active, Some(rel("res")));
    }

    #[test]
    fn clicking_empty_content_clears_the_selection() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        harness
            .state
            .project
            .view
            .selection
            .insert(rel("res/models"));
        let actions = harness.click(pos2(600.0, 400.0));
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, mode: SelectMode::Replace })
                    if paths.is_empty()
            )),
            "a click on the empty grid clears the selection: {actions:?}"
        );
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Project(ProjectAction::Select { .. })))
        );
    }

    #[test]
    fn ctrl_a_in_the_content_grid_selects_every_visible_cell() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.click_content_text("materials");
        let actions = harness.key_with(egui::Key::A, Modifiers::CTRL);
        let paths = actions
            .iter()
            .find_map(|action| match action {
                Action::Project(ProjectAction::SelectContent {
                    paths,
                    mode: SelectMode::Replace,
                }) => Some(paths.clone()),
                _ => None,
            })
            .expect("Ctrl+A selects all content cells");
        assert_eq!(
            paths,
            vec![
                rel("res/empty"),
                rel("res/materials"),
                rel("res/models"),
                rel("res/readme.md")
            ],
            "every visible content cell, hidden files excluded"
        );
    }

    #[test]
    fn shift_arrow_extends_the_content_selection_from_the_anchor() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let first = harness.click_content_text("materials");
        harness.apply(&first);
        let actions = harness.key_with(egui::Key::ArrowRight, Modifiers::SHIFT);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, mode: SelectMode::Replace })
                    if paths == &vec![rel("res/materials"), rel("res/models")]
            )),
            "Shift+ArrowRight extends from the anchor over the grid's order: {actions:?}"
        );
    }

    #[test]
    fn backward_content_ranges_keep_the_clicked_or_keyboard_focus_primary() {
        for keyboard in [false, true] {
            let mut harness = ProjectHarness::content_fixture();
            harness.state.project.view.active = Some(rel("res"));
            let first = harness.click_content_text("models");
            harness.apply(&first);
            let actions = if keyboard {
                harness.key_with(egui::Key::ArrowLeft, Modifiers::SHIFT)
            } else {
                let dest = harness.content_text_rect("materials").unwrap();
                harness.click_with(dest.center(), Modifiers::SHIFT)
            };
            harness.apply(&actions);
            assert_eq!(
                harness.state.selection.primary().unwrap().path,
                rel("res/materials")
            );
            assert_eq!(harness.state.project.view.anchor, Some(rel("res/models")));
        }
    }

    #[test]
    fn escape_clears_the_content_selection() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let first = harness.click_content_text("materials");
        harness.apply(&first);
        let actions = harness.key_with(egui::Key::Escape, Modifiers::NONE);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, .. }) if paths.is_empty()
            )),
            "Esc with no search clears the grid selection: {actions:?}"
        );
    }

    #[test]
    fn content_context_menu_create_ends_the_search_and_arms_the_grid_rename() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.type_search("Suzanne");
        let rect = harness
            .content_text_rect("Suzanne")
            .expect("the Suzanne hit is painted");
        let _ = harness.right_click(rect.center());
        let create = harness
            .text_rect(Vec::new(), "Create")
            .expect("the Create submenu is painted");
        let _ = harness.click(create.center());
        harness.time += 2.0;
        let folder = harness
            .text_rect(Vec::new(), "Folder")
            .expect("Create > Folder is painted");
        let actions = harness.click(folder.center());
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Assets(AssetAction::CreateRequested { parent, name, .. })
                    if parent == &rel("res/models") && name == "New Folder"
            )),
            "Create targets the hit's directory: {actions:?}"
        );
        assert!(
            !harness.panel.search.is_active(),
            "leaving search shows the new row in its folder"
        );
        assert_eq!(
            harness.state.project.view.active,
            Some(rel("res")),
            "the folder is opened on the next action pass, not before"
        );
        assert!(actions.iter().any(|action| matches!(
            action,
            Action::Project(ProjectAction::Navigate { path }) if path == &rel("res/models")
        )));
    }
    #[test]
    fn double_clicking_a_search_result_folder_leaves_the_search_and_opens_it() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.type_search("models");
        // The click into the search field is still inside egui's double-click
        // window; let it age out so the two clicks on the hit count as a double
        // click (egui counts a third nearby click, even at another position, as
        // a triple click).
        harness.time += 1.0;
        let rect = harness
            .content_text_rect("models")
            .expect("the models folder is a search hit");
        let actions = harness.double_click(rect.center());
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::Navigate { path }) if path == &rel("res/models")
            )),
            "double-clicking a hit folder navigates to it: {actions:?}"
        );
        harness.apply(&actions);
        assert_eq!(harness.state.project.view.active, Some(rel("res/models")));
        assert!(
            !harness.panel.search.is_active(),
            "navigating to the hit ends the search"
        );
        let texts = harness.texts();
        assert!(!texts.iter().any(|text| text == "Search:"));
        assert!(
            texts.iter().any(|text| text == "Suzanne"),
            "the folder's own content is shown: {texts:?}"
        );
    }

    #[test]
    fn escape_clears_a_search_even_when_the_field_lost_focus_to_a_result() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.type_search("red");
        let rect = harness
            .content_text_rect("red")
            .expect("the red material hit is painted");
        let actions = harness.click(rect.center());
        harness.apply(&actions);
        assert!(
            harness
                .state
                .project
                .view
                .selection
                .contains(&rel("res/materials/red.mat")),
            "the hit is selected"
        );

        let _ = harness.key_with(egui::Key::Escape, Modifiers::NONE);
        assert!(
            !harness.panel.search.is_active(),
            "Esc with the search live but unfocused still drops the filter"
        );
        let texts = harness.texts();
        assert!(!texts.iter().any(|text| text == "Search:"));
        assert!(
            harness
                .state
                .project
                .view
                .selection
                .contains(&rel("res/materials/red.mat")),
            "the selection survives the first Esc"
        );

        // The first Esc cleared the search without blurring the grid, so the
        // second one is still the grid's: it clears the selection.
        let actions = harness.key_with(egui::Key::Escape, Modifiers::NONE);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, .. }) if paths.is_empty()
            )),
            "the second Esc reaches the grid and clears the selection: {actions:?}"
        );
        harness.apply(&actions);
        assert!(
            harness.state.project.view.selection.is_empty(),
            "the selection is cleared after the second Esc"
        );
    }

    #[test]
    fn reference_reveal_suspends_the_filter_and_can_restore_it() {
        let mut harness = ProjectHarness::content_fixture();
        harness.type_search("red");
        let actions = harness.click_content_text("red");
        harness.apply(&actions);
        let before = harness.state.project.view.selection.clone();
        let path = rel("res/models/Suzanne.png");
        harness.state.project.locate(&path);
        harness.state.project.ping = Some((1, path));
        let texts = harness.texts();
        assert!(texts.iter().any(|s| s.contains("Suzanne")), "{texts:?}");
        assert!(!harness.panel.search.is_active());
        harness.click_text("Restore search");
        assert!(harness.panel.search.is_active());
        assert_eq!(harness.state.project.view.selection, before);
    }

    #[test]
    fn leaving_search_locates_the_selected_file_in_tree_and_content() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.type_search("red");
        let actions = harness.click_content_text("red");
        harness.apply(&actions);
        assert_eq!(
            harness.state.project.view.active,
            Some(rel("res")),
            "the search still owns the content pane while it is active"
        );

        let actions = harness.key_with(egui::Key::Escape, Modifiers::NONE);
        assert!(
            !harness.panel.search.is_active(),
            "Esc while the grid has focus clears the search"
        );
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::Locate { path })
                    if path == &rel("res/materials/red.mat")
            )),
            "the selected hit is located in its containing folder: {actions:?}"
        );
        harness.apply(&actions);

        let view = &harness.state.project.view;
        assert_eq!(
            view.active,
            Some(rel("res/materials")),
            "the content pane follows the selected file's folder"
        );
        assert!(view.expanded.contains(&rel("res")));
        assert!(view.expanded.contains(&rel("res/materials")));
        assert_eq!(view.anchor, Some(rel("res/materials/red.mat")));
        assert_eq!(
            view.selection.iter().cloned().collect::<Vec<_>>(),
            vec![rel("res/materials/red.mat")],
            "the first Esc drops the search without dropping the selection"
        );

        let texts = harness.texts();
        assert!(
            texts
                .iter()
                .any(|text| text == "project/res/materials/red.mat"),
            "the status bar keeps showing the selected file: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "blue"),
            "the content pane shows the selected file's folder: {texts:?}"
        );
    }

    #[test]
    fn the_clear_button_locates_the_selected_folder_in_tree_and_content() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res/empty"));
        let _ = harness.type_search("materials");
        let actions = harness.click_content_text("materials");
        harness.apply(&actions);
        assert_eq!(
            harness.state.project.view.active,
            Some(rel("res/empty")),
            "selecting the folder hit does not move active while searching"
        );

        let actions = harness.click(toolbar_search_clear_center());
        assert!(
            !harness.panel.search.is_active(),
            "the clear button empties the search field"
        );
        harness.apply(&actions);

        let view = &harness.state.project.view;
        assert_eq!(
            view.active,
            Some(rel("res")),
            "a selected folder result shows its containing folder"
        );
        assert!(
            view.expanded.contains(&rel("res")),
            "the tree expands to reveal the selected folder"
        );
        assert!(
            !view.expanded.contains(&rel("res/materials")),
            "the selected folder itself is not expanded just to show it"
        );
        assert!(view.selection.contains(&rel("res/materials")));
        assert!(
            harness.content_text_rect("materials").is_some(),
            "the selected folder stays the visible selected tile in its containing folder"
        );

        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text == "materials"),
            "the tree row is visible: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text == "project/res/materials"),
            "the status bar shows the selected folder: {texts:?}"
        );
    }

    #[test]
    fn leaving_search_scrolls_both_panes_to_the_selected_result() {
        let mut state = EditorState::default();
        state.project = ProjectState::at("D:/project");
        let mut entries = vec![
            entry("res", NodeKind::Folder),
            entry("res/deep", NodeKind::Folder),
            entry("res/deep/targetdir", NodeKind::Folder),
            entry("res/deep/targetdir/zzz_target.png", NodeKind::File),
        ];
        for index in 0..90 {
            entries.push(entry(
                &format!("res/deep/targetdir/item_{index:02}.png"),
                NodeKind::File,
            ));
        }
        state.project.tree.assemble(&entries, &[], false);
        let mut harness = ProjectHarness::from_state(state);
        harness.state.project.view.active = Some(rel("res"));

        let _ = harness.type_search("zzz_target");
        let actions = harness.click_content_text("zzz_target");
        harness.apply(&actions);
        let actions = harness.key_with(egui::Key::Escape, Modifiers::NONE);
        harness.apply(&actions);
        assert_eq!(
            harness.state.project.view.active,
            Some(rel("res/deep/targetdir"))
        );

        // The reveal is queued for the pass after the actions land; let egui's
        // smooth scroll animation finish before checking what is on screen.
        let _ = harness.frame_output(Vec::new());
        harness.time += 5.0;
        let _ = harness.frame_output(Vec::new());
        let output = harness.frame_output(Vec::new());
        let boundary = 0.28 * CANVAS.x;
        let painted: Vec<Rect> = text_rects(&output)
            .into_iter()
            .filter(|(text, _)| text == "zzz_target")
            .map(|(_, rect)| rect)
            .collect();
        assert!(
            painted
                .iter()
                .any(|rect| rect.center().x < boundary && rect.bottom() < CANVAS.y),
            "the tree scrolled the selected row into view: {painted:?}"
        );
        assert!(
            painted
                .iter()
                .any(|rect| rect.center().x > boundary && rect.bottom() < CANVAS.y),
            "the content grid scrolled the selected cell into view: {painted:?}"
        );
    }

    #[test]
    fn keyboard_navigation_scrolls_both_panes_to_the_selected_item() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state = tall_state(80);
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.frame_output(Vec::new());
        let first = harness.click_content_text("item_00");
        harness.apply(&first);
        assert!(harness.panel.content_focused);

        let actions = harness.key_with(egui::Key::End, Modifiers::NONE);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, mode: SelectMode::Replace })
                    if paths == &vec![rel("res/item_79.png")]
            )),
            "End selects the last visible item: {actions:?}"
        );
        harness.apply(&actions);

        let _ = harness.frame_output(Vec::new());
        harness.time += 5.0;
        let _ = harness.frame_output(Vec::new());
        let output = harness.frame_output(Vec::new());
        let boundary = 0.28 * CANVAS.x;
        let painted: Vec<Rect> = text_rects(&output)
            .into_iter()
            .filter(|(text, _)| text == "item_79")
            .map(|(_, rect)| rect)
            .collect();
        assert!(
            painted
                .iter()
                .any(|rect| rect.center().x < boundary && rect.bottom() < CANVAS.y),
            "keyboard navigation scrolled the tree row into view: {painted:?}"
        );
        assert!(
            painted
                .iter()
                .any(|rect| rect.center().x > boundary && rect.bottom() < CANVAS.y),
            "keyboard navigation scrolled the content cell into view: {painted:?}"
        );
    }

    #[test]
    fn f_frames_the_selected_result_and_exits_search() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.type_search("red");
        let actions = harness.click_content_text("red");
        harness.apply(&actions);
        assert!(
            harness.panel.search.is_active(),
            "the search stays active while a result is selected"
        );

        let actions = harness.key_with(egui::Key::F, Modifiers::NONE);
        assert!(
            !harness.panel.search.is_active(),
            "F exits the search filter"
        );
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::Locate { path })
                    if path == &rel("res/materials/red.mat")
            )),
            "F frames the selected asset in its containing folder: {actions:?}"
        );
        harness.apply(&actions);
        assert_eq!(
            harness.state.project.view.active,
            Some(rel("res/materials"))
        );
        assert!(
            harness
                .state
                .project
                .view
                .selection
                .contains(&rel("res/materials/red.mat"))
        );
    }

    #[test]
    fn tree_click_closes_search_except_in_selected_folder_scope() {
        let mut harness = ProjectHarness::content_fixture();
        let _ = harness.type_search("blue");
        let actions = harness.click_text("res");
        assert!(
            !harness.panel.search.is_active(),
            "All / In Assets / In Packages close the search on a tree pick"
        );
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::Select { paths, mode: SelectMode::Replace })
                    if paths == &vec![rel("res")]
            )),
            "the tree click still selects and navigates: {actions:?}"
        );
        harness.apply(&actions);

        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.type_search("blue");
        let _ = harness.click_text("Selected folder");
        let actions = harness.click_text("Library");
        assert!(
            harness.panel.search.is_active(),
            "Selected folder keeps the filter active and follows the tree pick"
        );
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::Select { paths, .. })
                    if paths == &vec![rel("Library")]
            )),
            "{actions:?}"
        );
    }

    /// Regression for the egui focus-lock timing bug: the first arrow after a
    /// cell click must stay in the grid (moving the selection by a row), not
    /// walk focus to the toolbar or the status-bar zoom slider.
    #[test]
    fn content_arrow_keys_keep_keyboard_focus_after_a_cell_click() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state = tall_state(20);
        harness.state.project.view.active = Some(rel("res"));
        let _ = harness.frame_output(Vec::new());

        let first = harness.click_content_text("item_00");
        harness.apply(&first);
        assert!(harness.panel.content_focused, "the click focuses the grid");

        for expected in ["res/item_07.png", "res/item_14.png", "res/item_19.png"] {
            let actions = harness.key_with(egui::Key::ArrowDown, Modifiers::NONE);
            assert!(
                !actions.iter().any(|action| matches!(
                    action,
                    Action::Project(ProjectAction::SetContentIconSize(_))
                )),
                "the arrow must not reach the zoom slider: {actions:?}"
            );
            harness.apply(&actions);
            assert!(
                harness.panel.content_focused,
                "the grid keeps keyboard focus after ArrowDown"
            );
            assert_eq!(
                harness
                    .state
                    .project
                    .view
                    .selection
                    .iter()
                    .map(|path| path.as_str())
                    .collect::<Vec<_>>(),
                vec![expected],
                "ArrowDown moves exactly one grid row"
            );
        }

        let actions = harness.key_with(egui::Key::ArrowRight, Modifiers::NONE);
        assert!(
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SetContentIconSize(_))
            )),
            "a further arrow still stays in the grid: {actions:?}"
        );
    }

    /// With nothing selected, the first arrow lands on the first cell rather
    /// than stepping one row/column past a phantom index 0.
    #[test]
    fn arrows_without_a_selection_start_at_the_first_content_cell() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        let first = harness.click_content_text("materials");
        harness.apply(&first);

        let cleared = harness.click(pos2(600.0, 400.0));
        harness.apply(&cleared);
        assert!(harness.state.project.view.selection.is_empty());

        let actions = harness.key_with(egui::Key::ArrowDown, Modifiers::NONE);
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SelectContent { paths, mode: SelectMode::Replace })
                    if paths == &vec![rel("res/empty")]
            )),
            "the first arrow selects the first cell: {actions:?}"
        );
    }

    /// A pending content create whose row is not in the visible list when the
    /// scan lands (the user navigated away or started a search) must not leave
    /// an invisible rename holding all keyboard shortcuts hostage.
    #[test]
    fn a_content_rename_whose_row_left_the_list_is_dropped() {
        let mut harness = ProjectHarness::content_fixture();
        harness.state.project.view.active = Some(rel("res"));
        harness.panel.pending_create = Some(PendingCreate {
            path: rel("res/models/Suzanne.png"),
            generation: 0,
            pane: Pane::Content,
        });

        let _ = harness.frame_output(Vec::new());
        assert!(
            harness.panel.pending_create.is_none(),
            "the row exists in the tree, so the pending wait ends"
        );
        assert!(
            harness.panel.rename.is_none(),
            "a content rename outside the visible list is dropped, not left invisible"
        );

        // The keyboard is not stuck behind the dropped editor.
        let modifiers = Modifiers::CTRL;
        let _ = harness.actions_with_modifiers(
            vec![Event::Key {
                key: egui::Key::F,
                physical_key: Some(egui::Key::F),
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
        );
        let _ = harness.type_text("red");
        assert!(
            harness.texts().iter().any(|text| text == "1 results"),
            "Ctrl+F still works after the invisible rename was dropped"
        );
    }

    /// Both empty surfaces (an empty folder and a search with no hits) accept a
    /// background click that clears the selection left over from the old view.
    #[test]
    fn clicking_an_empty_content_surface_clears_the_selection() {
        for search in [false, true] {
            let mut harness = ProjectHarness::content_fixture();
            harness.state.project.view.active = Some(rel("res/empty"));
            if search {
                let _ = harness.type_search("nothing-matches-this");
            }
            // Hit-testing reads the previous pass's widget rects: let the empty
            // surface be laid out before the click.
            let _ = harness.frame_output(Vec::new());
            harness
                .state
                .project
                .view
                .selection
                .insert(rel("res/empty"));
            let actions = harness.click(pos2(600.0, 500.0));
            assert!(
                actions.iter().any(|action| matches!(
                    action,
                    Action::Project(ProjectAction::SelectContent { paths, mode: SelectMode::Replace })
                        if paths.is_empty()
                )),
                "search={search}: a background click clears the selection: {actions:?}"
            );
        }
    }

    /// The content grid edits what it shows, with the tree's rule: a file's
    /// cell shows the stem, so the editor starts from the stem and puts the
    /// original extension back on commit. A TOML file is not special any more.
    #[test]
    fn content_grid_renames_files_by_their_stem_and_keeps_the_extension() {
        let mut harness = ProjectHarness::new(&[]);
        harness.state.project.tree.assemble(
            &[
                entry("res", NodeKind::Folder),
                entry("res/Cargo.toml", NodeKind::File),
                entry("res/notes.xyz", NodeKind::File),
            ],
            &[],
            false,
        );
        let project = &harness.state.project;
        let node = project
            .tree
            .get(&rel("res/Cargo.toml"))
            .expect("Cargo.toml");

        let content_edit = RenameEdit::for_node(node, Pane::Content);
        assert_eq!(
            content_edit.buffer, "Cargo",
            "the editor starts from the stem the cell showed"
        );
        let tree_edit = RenameEdit::for_node(node, Pane::Tree);
        assert_eq!(
            tree_edit.buffer, "Cargo",
            "the tree and the content grid edit the same stem"
        );

        let mut rename = Some(RenameEdit {
            buffer: String::from("Cargo2"),
            ..content_edit
        });
        let mut out = UiOut::new();
        edit_actions(project, true, false, &mut rename, &mut out);
        assert!(
            has_asset(
                out.as_slice(),
                &AssetAction::RenameRequested {
                    path: rel("res/Cargo.toml"),
                    name: String::from("Cargo2.toml"),
                }
            ),
            "the original extension is put back on commit: {out:?}"
        );

        // The same rule applies to a file no family claims: its cell shows the
        // stem, the editor edits that stem, and the bare extension is restored.
        // (`Cargo.toml` above is a registered family; this one is not.)
        let notes = project.tree.get(&rel("res/notes.xyz")).expect("notes.xyz");
        let notes_edit = RenameEdit::for_node(notes, Pane::Content);
        assert_eq!(notes_edit.buffer, "notes");
        let mut rename = Some(RenameEdit {
            buffer: String::from("notes2"),
            ..notes_edit
        });
        let mut out = UiOut::new();
        edit_actions(project, true, false, &mut rename, &mut out);
        assert!(
            has_asset(
                out.as_slice(),
                &AssetAction::RenameRequested {
                    path: rel("res/notes.xyz"),
                    name: String::from("notes2.xyz"),
                }
            ),
            "an unregistered file keeps its extension on rename too: {out:?}"
        );
    }
}
