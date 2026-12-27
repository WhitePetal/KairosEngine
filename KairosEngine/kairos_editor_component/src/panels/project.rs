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

pub(crate) mod browser_shell;
pub(crate) mod content;
mod row_edit;
pub(crate) mod rows;
pub(crate) mod selection;
pub(crate) mod style;
pub(crate) mod tag_menu;
pub(crate) mod toolbar;

pub(crate) use self::row_edit::{DeleteDialog, Pane, PendingCreate, RenameEdit};

use std::path::PathBuf;

use egui::{Context, CornerRadius, Key, Pos2, Rect, Sense, Ui, Vec2, WidgetText, pos2, vec2};
use kairos_editor_core::external_launchers::ask_candidates;
use kairos_editor_core::project::search::{SearchQuery, SearchScope};
use kairos_editor_core::project::{
    CONTENT_ICON_DEFAULT, CONTENT_ICON_MAX, CONTENT_ICON_MIN_GRID, CreateKind, FileName, MovePlan,
    MoveRefusal, Node, NodeId, ProjectState, ProjectTree, ProjectView, RelPath, SelectMode,
    TagPath, accepts_drop, plan_move,
};
use kairos_editor_core::{
    Action, AskCandidate, DetectedAppKind, ExternalLaunchersState, ProjectAction, ResolvedTarget,
};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::menu::{self, MenuStyle};
use kairos_editor_widgets::modal::{Modal, ModalButton, ModalChoice, ModalRole};
use kairos_editor_widgets::search::SearchField;
use kairos_editor_widgets::slider::Slider;
use kairos_editor_widgets::style::StyleFile;
use kairos_editor_widgets::tree::{TreeOutput, TreeView};
use kairos_editor_widgets::ui_image;
use strum::IntoEnumIterator;

use self::browser_shell::BrowserLayout;
use self::content::ContentOutput;
pub(crate) use self::content::ContentState;
use self::rows::{Icons, ProjectRows};
use self::selection::{SelectGesture, active_directory, range_paths, selection_targets};
use crate::frame::{Frame, UiOut};
use crate::panel::Panel;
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

/// A project drag in flight: the entries being moved, the pointer, and the
/// directory the pointer would drop them into (validated against the tree).
///
/// It can start on a tree row or on a content cell; either way the payload, the
/// ghost and the hit testing are the panel's, because the widgets have no
/// domain types (T2). The move legality comes from the core's `plan_move`;
/// `target_pane` says which pane owns the highlighted target.
struct DragMove {
    sources: Vec<RelPath>,
    pos: Pos2,
    target: Option<RelPath>,
    target_pane: Option<Pane>,
    /// What the ghost shows: the single entry's display name, or the count.
    label: String,
}

/// The move-blocked dialog (T7): the drag ended on a directory that already has
/// an entry with one of the dragged names, so nothing moves.
struct MoveBlockedDialog {
    path: RelPath,
    target: RelPath,
    offset: Vec2,
}

/// The panel's search state (per-frame intent, D13: not persisted).
///
/// The query text, the parsed form (re-parsed only when the text changes) and
/// the scope tabs live here; the hit list itself is cached by [`ContentState`].
/// Search is a Content-pane mode: it never mutates `ProjectView`.
pub(crate) struct SearchState {
    /// The text in the toolbar field.
    pub(crate) text: String,
    /// The parsed query for [`Self::text`].
    pub(crate) query: SearchQuery,
    /// The scope tab the header shows selected.
    pub(crate) scope: SearchScope,
    /// The text `query` was parsed from, so typing does not re-parse per frame.
    parsed_for: String,
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            text: String::new(),
            query: SearchQuery::parse(""),
            scope: SearchScope::default(),
            parsed_for: String::new(),
        }
    }
}

impl SearchState {
    /// Whether the content pane currently shows search results.
    pub(crate) fn is_active(&self) -> bool {
        !self.text.trim().is_empty()
    }

    /// Re-parse the query when the text changed (the parse is cached otherwise).
    pub(crate) fn sync(&mut self) {
        if self.parsed_for != self.text {
            self.query = SearchQuery::parse(&self.text);
            self.parsed_for.clone_from(&self.text);
        }
    }

    /// Drop the search and return to the active directory's contents.
    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.query = SearchQuery::parse("");
        self.parsed_for.clear();
    }

    /// Pick another scope tab (the query text stays as typed).
    pub(crate) fn set_scope(&mut self, scope: SearchScope) {
        self.scope = scope;
    }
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
    /// Row to scroll into view on this pass: keyboard navigation moves the
    /// selection off-screen otherwise.
    scroll_to: Option<RelPath>,
    /// The tree had keyboard focus last pass. The widget reports it, because only
    /// the widget knows whether the last click landed on a row.
    tree_focused: bool,
    /// First pass of this panel instance: scroll the row core still has selected
    /// into view. Closing the tab drops the panel (and its scroll position), not
    /// the state; reopening must land where the user left off.
    reveal_selection: bool,
    /// The row context menu, while one is open.
    menu: Option<RowMenu>,
    /// The inline rename in flight, if any.
    rename: Option<RenameEdit>,
    /// A create waiting for its row, so the new entry starts with its name
    /// selected instead of a generic "New Folder".
    pending_create: Option<PendingCreate>,
    /// The delete confirmation dialog; `Some` means it is open.
    delete_confirm: Option<DeleteDialog>,
    /// The tree drag in flight, if any.
    drag: Option<DragMove>,
    /// The move-blocked dialog; `Some` means it is open.
    move_blocked: Option<MoveBlockedDialog>,
    /// Search text, parsed query and scope tab (view state, not persisted).
    search: SearchState,
    /// Transient state of the open Tag submenu (filter, expanded groups and
    /// the inline Create Tag form). It resets with the context menu.
    tag_menu: tag_menu::TagMenuState,
    /// The content pane's item list cache (directory children or search hits).
    content: ContentState,
    /// The content item to reveal on this pass (keyboard move / reopen).
    content_scroll_to: Option<RelPath>,
    /// A path to scroll to on the next pass, queued after leaving a search so
    /// both panes wait for the `Locate` action to move `active` and expand the
    /// ancestor rows before consuming the scroll targets.
    pending_reveal: Option<RelPath>,
    /// The content grid owned keyboard focus last pass.
    content_focused: bool,
    /// Column count the grid laid out last pass (arrow keys move by rows).
    content_columns: usize,
    /// The zoom slider's in-flight value (normalised 0..=1) while dragged; `None`
    /// follows `ProjectView::content_icon_size`, like the tree splitter.
    zoom_drag: Option<f32>,
}

impl Default for ProjectPanel {
    fn default() -> Self {
        Self {
            style: ProjectStyle::default(),
            rows: ProjectRows::default(),
            split: None,
            scroll_to: None,
            tree_focused: false,
            reveal_selection: true,
            menu: None,
            rename: None,
            pending_create: None,
            delete_confirm: None,
            drag: None,
            move_blocked: None,
            search: SearchState::default(),
            tag_menu: tag_menu::TagMenuState::default(),
            content: ContentState::new(),
            content_scroll_to: None,
            pending_reveal: None,
            content_focused: false,
            content_columns: 1,
            zoom_drag: None,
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
            scroll_to,
            tree_focused,
            reveal_selection,
            menu,
            rename,
            pending_create,
            delete_confirm,
            drag,
            move_blocked,
            search,
            tag_menu,
            content: content_cache,
            content_scroll_to,
            pending_reveal,
            content_focused,
            content_columns,
            zoom_drag,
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
            || menu.is_some();

        // Ctrl/Cmd+F focuses the search field (Unity's shortcut). A modal, a
        // context menu or the inline rename editor owns the keyboard and is left
        // alone; the widgets' own focus flags keep the tree/grid shortcuts off
        // while the field is focused.
        let ctrl_f = !modal_owner
            && ui.input(|input| {
                (input.modifiers.command || input.modifiers.ctrl) && input.key_pressed(Key::F)
            });
        if ctrl_f {
            ui.memory_mut(|memory| memory.request_focus(search_id));
        }

        let esc_pressed = ui.input(|input| input.key_pressed(Key::Escape));
        let search_focused_before = ui.memory(|memory| memory.has_focus(search_id));
        let search_was_active = search.is_active();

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
        search.sync();
        // The SearchField edits its text in place: Escape, the clear button and
        // typing the query empty all end the search here. Remember the
        // transition before the toolbar command below can clear the search for
        // a create/navigation of its own (which already chooses its target).
        let mut search_ended_in_field = search_was_active && !search.is_active();
        if ctrl_f {
            // Unity's find box enters with its whole query selected: typing
            // after Ctrl/Cmd+F replaces the previous query instead of appending.
            // Stored after the field drew: the TextEdit's focus-gain path would
            // otherwise overwrite the cursor we set before the pass.
            select_all_search_text(ui, search_id, search.text.chars().count());
        }
        if let Some(command) = toolbar_command {
            apply_menu_command(
                ui,
                project,
                command,
                Pane::Content,
                false,
                scroll_to,
                search,
                rename,
                pending_create,
                delete_confirm,
                out,
            );
        }

        // Esc belongs to the SearchField while it is focused: with text it
        // clears the query and keeps the caret; when empty it releases focus.
        // If a search is live while some other widget has focus (the user just
        // clicked a result), the panel drops the filter here. Either way the
        // tree/grid keyboard must not also act on the same Esc. A second Esc,
        // once the search is gone, reaches them and clears the selection.
        let search_focused_after = ui.memory(|memory| memory.has_focus(search_id));
        let field_has_focus = search_focused_before || search_focused_after;
        if esc_pressed && !modal_owner && !drag_cancelled && search_was_active && !field_has_focus {
            search.clear();
            search.sync();
            search_ended_in_field = true;
        }
        let escape_handled =
            esc_pressed && !modal_owner && (field_has_focus || search_was_active || drag_cancelled);

        // Search results are picked with SelectContent, which deliberately
        // leaves `active` alone while the filter is up. Once the search ends,
        // follow the selected result again so both panes locate it (see the
        // helper for the exact gesture).
        let locate_selection = search_ended_in_field
            .then(|| locate_selection_after_search(project, out))
            .flatten();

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
        // bring its editor into view in whichever pane will draw it.
        if had_pending_create
            && pending_create.is_none()
            && let Some(edit) = rename.as_ref()
        {
            if edit.pane == Pane::Content {
                *content_scroll_to = Some(edit.path.clone());
            } else {
                *scroll_to = Some(edit.path.clone());
            }
        }

        // --- split geometry (measured before the content pane measures its grid) ---
        let total = layout.total;
        let mut left_width = layout.left_width;
        let boundary = layout.boundary;
        let tree_rect = layout.tree_rect;
        let content_pane = layout.content_pane;

        // Effective zoom: the slider's local value wins while a drag is in flight
        // so the grid reflows under the pointer before the action lands.
        let icon_size = zoom_drag
            .map(slider_to_icon_size)
            .unwrap_or(project.view.content_icon_size);

        // The content list this pass: the active folder's children, or the flat
        // search hits. Rebuilt only when its key changes.
        let (content_items, reset_scroll) = content_cache.update(project, search);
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
            *content_scroll_to = None;
        }

        // Keyboard first: the pass that moves the selection also scrolls it into
        // view. Each pane owns the arrows only while its widget reports focus.
        let keyboard_owner = rename.is_some()
            || delete_confirm.is_some()
            || move_blocked.is_some()
            || menu.is_some()
            || escape_handled
            || search_focused_after;
        if *tree_focused && !keyboard_owner {
            keyboard(
                ui,
                project,
                row_ids,
                scroll_to,
                rename,
                delete_confirm,
                search,
                out,
            );
        }
        if *content_focused && !keyboard_owner {
            content_keyboard(
                ui,
                project,
                content_items,
                columns,
                content_scroll_to,
                rename,
                delete_confirm,
                search,
                out,
            );
        }

        // A search that just ended has queued a Locate action: wait for the
        // next pass, when the ancestor rows are expanded and `active` has moved
        // to the containing folder, before scrolling both panes to the entry.
        if let Some(path) = pending_reveal.take() {
            if scroll_to.is_none() {
                *scroll_to = Some(path.clone());
            }
            if content_scroll_to.is_none()
                && content_items
                    .iter()
                    .any(|id| project.tree.node(*id).is_some_and(|node| node.path == path))
            {
                *content_scroll_to = Some(path);
            }
        }

        // Reopening the tab rebuilds this panel but core still holds the
        // selection, so the first pass brings that row / cell back into view. A
        // keyboard move on the same pass wins, because it already set the target.
        if *reveal_selection {
            *reveal_selection = false;
            if scroll_to.is_none() {
                *scroll_to = project
                    .view
                    .selection
                    .iter()
                    .next()
                    .cloned()
                    .or_else(|| project.view.active.clone());
            }
            if content_scroll_to.is_none() {
                *content_scroll_to = project
                    .view
                    .selection
                    .iter()
                    .find(|path| {
                        content_items.iter().any(|id| {
                            project
                                .tree
                                .node(*id)
                                .is_some_and(|node| &node.path == *path)
                        })
                    })
                    .cloned();
            }
        }
        // The Locate action is applied between passes, so its reveal waits for
        // the next pass as well.
        if let Some(path) = locate_selection {
            *pending_reveal = Some(path);
        }
        let scroll_to_id = scroll_to.take().and_then(|path| project.tree.find(&path));
        let content_scroll_id = content_scroll_to
            .take()
            .and_then(|path| project.tree.find(&path));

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
                rows::row_with_tags(
                    project_tree,
                    project_view,
                    &project.file_types,
                    &root,
                    icons,
                    id,
                    &project.tags.index,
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
        ui.scope_builder(egui::UiBuilder::new().max_rect(content_pane), |ui| {
            content_output = content::content(
                ui,
                style,
                project,
                search,
                &content::SCOPES,
                "project-content",
                content_items,
                &root,
                icons,
                icon_size,
                content_scroll_id,
                reset_scroll,
                rename,
                content_drag_active,
                content_highlight_id,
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
            search.sync();
        }
        if let Some(path) = content_output.breadcrumb_clicked.clone() {
            search.clear();
            search.sync();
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
        drag_actions(
            ui,
            project,
            style,
            &tree_output,
            &content_output,
            drag,
            move_blocked,
            out,
        );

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
        status_bar(
            ui,
            style,
            project,
            search,
            item_count,
            status_rect,
            boundary,
            rename.as_ref().and_then(|edit| edit.error.as_deref()),
            zoom_drag,
            out,
        );

        // The drag ghost follows the pointer on the tooltip layer, above both
        // panes. It is drawn while the button is held, which is exactly the
        // window in which the drop target is being chosen.
        if let Some(state) = drag.as_ref() {
            drag_ghost(ui, frame, project, style, state);
        }

        // Overlays last: the menu and the dialog are separate layers, but this is
        // the pass that decides their state, and a menu opened by this pass's
        // right click has to be drawn now, not one frame late.
        row_context_menu(
            ui,
            project,
            &frame.state.external_launchers,
            &frame.state.asset_libraries,
            menu,
            tag_menu,
            search,
            rename,
            pending_create,
            delete_confirm,
            scroll_to,
            out,
        );
        delete_dialog(ui, frame, delete_confirm, out);
        move_blocked_dialog(ui, frame, move_blocked);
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
    search: &mut SearchState,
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
        let _ = SearchField::new(search_id, &mut search.text, &field_style)
            .placeholder("Search")
            .show(ui, search_rect);
    }

    row
}

/// Bring the selected item back into view after the search that found it ends.
///
/// Search results are clicked with `SelectContent`, which deliberately leaves
/// `active` alone while the filter is up. Leaving the search has to follow the
/// selection again: `Locate` expands the ancestors and shows the selected
/// entry's containing folder, keeping the selection intact. The caller queues
/// the reveal scroll targets for the next pass, after the reducer has applied
/// the action.
fn locate_selection_after_search(project: &ProjectState, out: &mut UiOut) -> Option<RelPath> {
    // The anchor is the row the user last picked; when it is gone or no longer
    // selected, the first surviving selected path is the best target.
    let target = project
        .view
        .anchor
        .as_ref()
        .filter(|path| project.view.selection.contains(*path) && project.tree.find(path).is_some())
        .cloned()
        .or_else(|| {
            project
                .view
                .selection
                .iter()
                .find(|path| project.tree.find(path).is_some())
                .cloned()
        });
    let path = target?;
    out.push(Action::Project(ProjectAction::Locate {
        path: path.clone(),
    }));
    Some(path)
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
    search: &mut SearchState,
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
                search.clear();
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
    }

    // Unity's rule: right-clicking a row selects it unless it is already part of
    // a multi-selection, and opens the menu at the pointer.
    if let Some(id) = output.secondary_clicked
        && let Some(node) = project.tree.node(id)
    {
        if let Some(gesture) = SelectGesture::secondary_click(project, Pane::Tree, &node.path) {
            out.push(Action::Project(gesture.into_action()));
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

/// What a clicked row-menu item asked the panel to do.
///
/// The menu callback runs while the popup owns the draw, so it records one
/// command instead of mutating panel state mid-popup; the panel applies it once
/// the menu has closed.
enum MenuCommand {
    /// The selection this menu should open: files, or one folder to enter.
    Open {
        targets: Vec<RelPath>,
    },
    /// One chosen application for one file, this time only.
    OpenWith {
        path: RelPath,
        target: ResolvedTarget,
    },
    /// The native picker behind Open With -> Choose program….
    OpenWithBrowse {
        path: RelPath,
    },
    Create {
        parent: RelPath,
        name: &'static str,
        kind: CreateKind,
    },
    Rename {
        path: RelPath,
    },
    CopyPath {
        path: RelPath,
    },
    Reveal {
        path: RelPath,
    },
    Delete {
        paths: Vec<RelPath>,
    },
}

/// All Tags that the Project panel's picker can offer.
///
/// The project's own index and every bound Library's snapshot are merged:
/// searching with `Asset Libraries` enabled covers them together, so a tag
/// used only by a Library is still a real, selectable existing Tag here.
/// Selecting it merely writes the same path to the project file's `.meta`; it
/// never edits the Library. The Library Browser uses its own single-library
/// index instead.
fn project_tag_choices(
    project: &ProjectState,
    libraries: &kairos_editor_core::AssetLibrariesState,
) -> Vec<TagPath> {
    let mut tags = project.tags.index.all_tags();
    for library in &libraries.libraries {
        let Some(snapshot) = library.snapshot.as_ref() else {
            continue;
        };
        for file in &snapshot.files {
            for raw in &file.tags {
                if let Ok(tag) = TagPath::parse(raw) {
                    tags.push(tag);
                }
            }
        }
    }
    tag_menu::merge_tags(tags.iter())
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
    external: &ExternalLaunchersState,
    libraries: &kairos_editor_core::AssetLibrariesState,
    menu: &mut Option<RowMenu>,
    tag_menu: &mut tag_menu::TagMenuState,
    search: &mut SearchState,
    rename: &mut Option<RenameEdit>,
    pending_create: &mut Option<PendingCreate>,
    delete_confirm: &mut Option<DeleteDialog>,
    scroll_to: &mut Option<RelPath>,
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
    let Some(node) = project.tree.get(&path) else {
        // The row vanished under the menu (a watcher rescan): drop it whole.
        *menu = None;
        tag_menu.reset();
        return;
    };
    // A create lands in the right-clicked folder, or next to a right-clicked
    // file: the two answers Unity gives for "new asset here".
    let directory = if node.is_folder() {
        path.clone()
    } else {
        path.parent().unwrap_or_default()
    };
    let is_root = path.is_root();
    // The menu's Open commands act on the selection when the clicked row is
    // already part of it (the same rule Delete follows), otherwise just the
    // clicked row. Open With is the exception: it is only offered for one file.
    let open_targets = if background {
        // The content background's menu belongs to the active folder, not a
        // selected row: there is nothing new for Open to do there.
        Vec::new()
    } else {
        selection_targets(project, &path)
    };
    let single_file = open_targets.len() == 1
        && project
            .tree
            .get(&open_targets[0])
            .is_some_and(|node| !node.is_folder());
    let single_folder = open_targets.len() == 1
        && !is_root
        && project
            .tree
            .get(&open_targets[0])
            .is_some_and(Node::is_folder);
    // A multi-selection may contain files and folders. The files open (each by
    // its own effective target); folders are not batch-navigated — only the
    // one-folder case has an unambiguous "enter it" meaning.
    let can_open = single_file
        || single_folder
        || open_targets.iter().any(|target| {
            project
                .tree
                .get(target)
                .is_some_and(|node| !node.is_folder())
        });
    // Tag is a file operation, not a folder operation. In a mixed selection it
    // applies to the regular files and leaves folders alone; the picker header
    // shows the count it will actually edit.
    let tag_targets = if background {
        Vec::new()
    } else {
        open_targets
            .iter()
            .filter(|path| project.tree.get(path).is_some_and(|node| !node.is_folder()))
            .cloned()
            .collect::<Vec<_>>()
    };

    let mut command: Option<MenuCommand> = None;
    let mut open = state.open;
    let menu_style = MenuStyle::default();
    // Whether the popup was shown this pass is egui's business; the caller only
    // reads the open flag back.
    let _ = menu::context_menu(ui, &menu_style, &path, pos, &mut open, |ui| {
        if can_open && menu::menu_item(ui, "Open").clicked() {
            command = Some(MenuCommand::Open {
                targets: open_targets.clone(),
            });
        }
        if single_file {
            let file = open_targets[0].clone();
            let mut chosen = None;
            let mut browse = false;
            let _ = menu::submenu(ui, "Open With", |ui| {
                open_with_menu(ui, external, &mut chosen, &mut browse);
            });
            if let Some(target) = chosen {
                command = Some(MenuCommand::OpenWith { path: file, target });
            } else if browse {
                command = Some(MenuCommand::OpenWithBrowse { path: file });
            }
        }
        if can_open {
            menu::menu_separator(ui);
        }
        let mut create_choice = None;
        menu::submenu(ui, "Create", |ui| {
            toolbar::create_menu(
                ui,
                project.file_types.create_entries(),
                &[],
                &directory,
                &mut create_choice,
            );
        });
        if let Some(choice) = create_choice {
            command = Some(MenuCommand::Create {
                parent: choice.parent,
                name: choice.name,
                kind: choice.kind,
            });
        }
        let mut tag_action = None;
        if !tag_targets.is_empty() {
            let choices = project_tag_choices(project, libraries);
            let counts = tag_menu::selected_counts(&project.tags.index, &tag_targets);
            menu::submenu(ui, "Tag", |ui| {
                tag_action = tag_menu::contents(
                    ui,
                    tag_menu,
                    &choices,
                    &counts,
                    tag_targets.len(),
                    project.tags.ready && !project.tags.loading,
                    project.tags.writing,
                );
            });
        }
        if let Some(tag_menu::TagMenuAction::Set { tag, attach }) = tag_action {
            out.push(Action::Project(ProjectAction::SetTagRequested {
                paths: tag_targets.clone(),
                tag,
                attach,
            }));
        }
        menu::menu_separator(ui);
        if menu::menu_item_enabled(ui, "Rename", !is_root).clicked() {
            command = Some(MenuCommand::Rename { path: path.clone() });
        }
        if menu::menu_item_enabled(ui, "Copy Path", !is_root).clicked() {
            command = Some(MenuCommand::CopyPath { path: path.clone() });
        }
        if menu::menu_item(ui, "Reveal").clicked() {
            command = Some(MenuCommand::Reveal { path: path.clone() });
        }
        menu::menu_separator(ui);
        if menu::menu_item_enabled(ui, "Delete", !is_root).clicked() {
            command = Some(MenuCommand::Delete {
                paths: selection_targets(project, &path),
            });
        }
    });

    // A picked item closes the menu; so does egui (outside click, Escape), which
    // writes false through the open flag.
    state.open = open && command.is_none();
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
            scroll_to,
            search,
            rename,
            pending_create,
            delete_confirm,
            out,
        );
    }
}

/// One file's `Open With` submenu: the same candidate set as the Ask chooser,
/// with the detected editors grouped the way External Launchers groups them.
///
/// `System default`, every detected app, every configured program not already
/// in that list, and `Choose program…`. These are the Ask chooser's candidates
/// exactly (`ask_candidates`), so the one-time menu offers no fewer choices;
/// `Ask every time` and `Follow default` are settings, not one-open choices.
fn open_with_menu(
    ui: &mut Ui,
    state: &ExternalLaunchersState,
    chosen: &mut Option<ResolvedTarget>,
    browse: &mut bool,
) {
    let candidates = ask_candidates(state);

    if let Some(system) = candidates
        .iter()
        .find(|candidate| matches!(&candidate.target, ResolvedTarget::SystemDefault))
        && menu::menu_item(ui, &system.label).clicked()
    {
        *chosen = Some(system.target.clone());
    }

    for kind in DetectedAppKind::iter() {
        let group: Vec<&AskCandidate> = candidates
            .iter()
            .filter(|candidate| candidate.kind == Some(kind))
            .collect();
        if group.is_empty() {
            continue;
        }
        let label = kind.to_string();
        let _ = menu::submenu(ui, &label, |ui| {
            for candidate in group {
                if menu::menu_item(ui, &candidate.label).clicked() {
                    *chosen = Some(candidate.target.clone());
                }
            }
        });
    }

    for candidate in candidates.iter().filter(|candidate| {
        candidate.kind.is_none() && !matches!(&candidate.target, ResolvedTarget::SystemDefault)
    }) {
        if menu::menu_item(ui, &candidate.label).clicked() {
            *chosen = Some(candidate.target.clone());
        }
    }

    menu::menu_separator(ui);
    if menu::menu_item(ui, "Choose program…").clicked() {
        *browse = true;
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
    scroll_to: &mut Option<RelPath>,
    search: &mut SearchState,
    rename: &mut Option<RenameEdit>,
    pending_create: &mut Option<PendingCreate>,
    delete_confirm: &mut Option<DeleteDialog>,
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
                search.clear();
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
            out.push(Action::Project(ProjectAction::CreateRequested {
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
                    *scroll_to = Some(path.clone());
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
            *delete_confirm = Some(DeleteDialog {
                paths,
                offset: Vec2::ZERO,
            });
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
        out.push(Action::Project(ProjectAction::RenameRequested {
            path,
            name: name.to_string(),
        }));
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
    delete_confirm: &mut Option<DeleteDialog>,
    out: &mut UiOut,
) {
    let Some(dialog) = delete_confirm.as_mut() else {
        return;
    };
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
            out.push(Action::Project(ProjectAction::DeleteRequested { paths }));
        }
        Some(_) => *delete_confirm = None,
        None => {}
    }
}

/// Keyboard navigation over the visible rows, Unity's bindings.
///
/// Handled only while the tree has focus, which the widget reports, so the
/// search box (M6) can own the same keys. The arrow keys keep the cursor on a
/// visible row; Shift+arrow extends the selection from core's anchor. The
/// command keys are the panel's own (F2 rename, Delete trash, Ctrl+A select all,
/// Escape clear).
#[allow(clippy::too_many_arguments)]
fn keyboard(
    ui: &Ui,
    project: &ProjectState,
    row_ids: &[NodeId],
    scroll_to: &mut Option<RelPath>,
    rename: &mut Option<RenameEdit>,
    delete_confirm: &mut Option<DeleteDialog>,
    search: &mut SearchState,
    out: &mut UiOut,
) {
    let tree = &project.tree;
    let view = &project.view;
    // The keyboard starts from the anchor (the row the last click, toggle or
    // arrow picked), falling back to the first selected row when the anchor is
    // scrolled or collapsed out of view.
    let visible = |path: &RelPath| {
        row_ids
            .iter()
            .any(|id| tree.node(*id).is_some_and(|node| &node.path == path))
    };
    let current = view
        .anchor
        .clone()
        .filter(|path| visible(path))
        .or_else(|| view.selection.iter().next().cloned());
    let index = current
        .as_ref()
        .and_then(|path| {
            row_ids
                .iter()
                .position(|id| tree.node(*id).is_some_and(|node| &node.path == path))
        })
        .unwrap_or(0);
    let selected = current.as_ref().and_then(|path| tree.get(path));
    let last_index = row_ids.len().saturating_sub(1);

    let mut next: Option<NodeId> = None;
    let mut extend = false;
    ui.input(|input| {
        // Ctrl on Windows/Linux, Command on macOS; a synthetic RawInput may set
        // only ctrl, so accept either spelling of "the command modifier".
        if (input.modifiers.command || input.modifiers.ctrl) && input.key_pressed(Key::A) {
            let paths: Vec<RelPath> = row_ids
                .iter()
                .filter_map(|id| tree.node(*id))
                .map(|node| node.path.clone())
                .collect();
            if !paths.is_empty() {
                out.push(Action::Project(ProjectAction::Select {
                    paths,
                    mode: SelectMode::Replace,
                }));
            }
        } else if input.key_pressed(Key::F2) {
            if let Some(path) = rename_target(project, view.anchor.as_ref())
                && let Some(node) = tree.get(&path)
            {
                *rename = Some(RenameEdit::for_node(node, Pane::Tree));
            }
        } else if input.key_pressed(Key::Delete) {
            let paths: Vec<RelPath> = view.selection.iter().cloned().collect();
            if !paths.is_empty() {
                *delete_confirm = Some(DeleteDialog {
                    paths,
                    offset: Vec2::ZERO,
                });
            }
        } else if input.key_pressed(Key::Escape) {
            if !view.selection.is_empty() {
                out.push(Action::Project(ProjectAction::Select {
                    paths: Vec::new(),
                    mode: SelectMode::Replace,
                }));
            }
        } else if input.key_pressed(Key::ArrowDown) {
            next = row_ids.get((index + 1).min(last_index)).copied();
            extend = input.modifiers.shift;
        } else if input.key_pressed(Key::ArrowUp) {
            next = row_ids.get(index.saturating_sub(1)).copied();
            extend = input.modifiers.shift;
        } else if input.key_pressed(Key::Home) {
            next = row_ids.first().copied();
            extend = input.modifiers.shift;
        } else if input.key_pressed(Key::End) {
            next = row_ids.last().copied();
            extend = input.modifiers.shift;
        } else if input.key_pressed(Key::ArrowLeft) {
            if let Some(node) = selected {
                if node.is_folder() && view.expanded.contains(&node.path) {
                    out.push(Action::Project(ProjectAction::ToggleFolder {
                        path: node.path.clone(),
                    }));
                } else if let Some(parent) = node.path.parent() {
                    out.push(Action::Project(ProjectAction::Select {
                        paths: vec![parent],
                        mode: SelectMode::Replace,
                    }));
                }
            }
        } else if input.key_pressed(Key::ArrowRight) {
            if let Some(node) = selected
                && node.is_folder()
            {
                if !view.expanded.contains(&node.path) {
                    out.push(Action::Project(ProjectAction::ToggleFolder {
                        path: node.path.clone(),
                    }));
                } else if let Some(parent) = tree.find(&node.path) {
                    next = row_ids.iter().copied().find(|id| {
                        tree.node(*id)
                            .is_some_and(|child| child.parent == Some(parent))
                    });
                }
            }
        } else if input.key_pressed(Key::Enter) {
            if let Some(node) = selected {
                if node.is_folder() {
                    search.clear();
                    out.push(Action::Project(ProjectAction::Navigate {
                        path: node.path.clone(),
                    }));
                } else {
                    out.push(Action::Project(ProjectAction::OpenRequested {
                        path: node.path.clone(),
                    }));
                }
            }
        }
    });

    if let Some(node) = next.and_then(|id| tree.node(id)) {
        // Shift+arrow extends from the anchor (core keeps it put); a plain arrow
        // replaces the selection and re-anchors on the row it moved to.
        let (paths, mode) = if extend {
            let anchor = view.anchor.clone().unwrap_or_else(|| node.path.clone());
            (vec![anchor, node.path.clone()], SelectMode::Range)
        } else {
            (vec![node.path.clone()], SelectMode::Replace)
        };
        out.push(Action::Project(ProjectAction::Select { paths, mode }));
        *scroll_to = Some(node.path.clone());
    }
}

/// The entry F2 renames: the selection anchor when it is still selected, else
/// the first selected path. A multi-selection renames one entry at a time.
fn rename_target(project: &ProjectState, anchor: Option<&RelPath>) -> Option<RelPath> {
    if let Some(anchor) = anchor
        && project.view.selection.contains(anchor)
        && project.tree.find(anchor).is_some()
    {
        return Some(anchor.clone());
    }
    project
        .view
        .selection
        .iter()
        .find(|path| project.tree.find(path).is_some())
        .cloned()
}

/// The content pane's pointer results: selection (which never moves `active`),
/// open, context menu and background click.
fn content_actions(
    project: &ProjectState,
    items: &[NodeId],
    output: &ContentOutput,
    modifiers: egui::Modifiers,
    menu: &mut Option<RowMenu>,
    search: &mut SearchState,
    out: &mut UiOut,
) {
    if let Some(id) = output.double_clicked {
        if let Some(node) = project.tree.node(id) {
            if node.is_folder() {
                search.clear();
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

/// Keyboard navigation over the content grid / search results (Unity's binder).
///
/// Runs only while the grid reports focus, so the tree, the search field and
/// open dialogs keep their own keys. Arrows move by `columns` in grid mode; Shift
/// extends over the pane's own visible order; Enter opens, F2 renames, Delete
/// trashes, Ctrl/Cmd+A selects all, Esc clears the selection.
#[allow(clippy::too_many_arguments)]
fn content_keyboard(
    ui: &Ui,
    project: &ProjectState,
    items: &[NodeId],
    columns: usize,
    scroll_to: &mut Option<RelPath>,
    rename: &mut Option<RenameEdit>,
    delete_confirm: &mut Option<DeleteDialog>,
    search: &mut SearchState,
    out: &mut UiOut,
) {
    if items.is_empty() {
        // An empty folder / empty search still owns focus through its empty-state
        // surface: Escape is the one key that has something to do (clear the
        // selection left over from the previous view).
        if ui.input(|input| input.key_pressed(Key::Escape)) && !project.view.selection.is_empty() {
            out.push(Action::Project(ProjectAction::SelectContent {
                paths: Vec::new(),
                mode: SelectMode::Replace,
            }));
        }
        return;
    }
    let tree = &project.tree;
    let view = &project.view;
    let visible = |path: &RelPath| {
        items
            .iter()
            .any(|id| tree.node(*id).is_some_and(|node| &node.path == path))
    };
    let current = view
        .anchor
        .clone()
        .filter(|path| visible(path))
        .or_else(|| view.selection.iter().find(|path| visible(path)).cloned());
    let index = current
        .as_ref()
        .and_then(|path| {
            items
                .iter()
                .position(|id| tree.node(*id).is_some_and(|node| &node.path == path))
        })
        .unwrap_or(0);
    let has_current = current.is_some();
    let selected = current.as_ref().and_then(|path| tree.get(path));
    let columns = columns.max(1);
    let last = items.len() - 1;

    let mut next: Option<RelPath> = None;
    let mut extend = false;
    ui.input(|input| {
        let command = input.modifiers.command || input.modifiers.ctrl;
        if command && input.key_pressed(Key::A) {
            let paths: Vec<RelPath> = items
                .iter()
                .filter_map(|id| tree.node(*id).map(|node| node.path.clone()))
                .collect();
            out.push(Action::Project(ProjectAction::SelectContent {
                paths,
                mode: SelectMode::Replace,
            }));
        } else if input.key_pressed(Key::F2) {
            if let Some(path) = rename_target(project, view.anchor.as_ref())
                && let Some(node) = tree.get(&path)
            {
                *rename = Some(RenameEdit::for_node(node, Pane::Content));
            }
        } else if input.key_pressed(Key::Delete) {
            let paths: Vec<RelPath> = view.selection.iter().cloned().collect();
            if !paths.is_empty() {
                *delete_confirm = Some(DeleteDialog {
                    paths,
                    offset: Vec2::ZERO,
                });
            }
        } else if input.key_pressed(Key::Escape) {
            if !view.selection.is_empty() {
                out.push(Action::Project(ProjectAction::SelectContent {
                    paths: Vec::new(),
                    mode: SelectMode::Replace,
                }));
            }
        } else {
            // With nothing selected every arrow lands on the first cell instead
            // of stepping one row/column past it from a phantom index 0.
            let target = |moving: usize| if has_current { moving } else { 0 };
            let (movement, shift) = if input.key_pressed(Key::ArrowDown) {
                (
                    Some(target((index + columns).min(last))),
                    input.modifiers.shift,
                )
            } else if input.key_pressed(Key::ArrowUp) {
                (
                    Some(target(index.saturating_sub(columns))),
                    input.modifiers.shift,
                )
            } else if input.key_pressed(Key::ArrowRight) {
                (Some(target((index + 1).min(last))), input.modifiers.shift)
            } else if input.key_pressed(Key::ArrowLeft) {
                (Some(target(index.saturating_sub(1))), input.modifiers.shift)
            } else if input.key_pressed(Key::Home) {
                (Some(0), input.modifiers.shift)
            } else if input.key_pressed(Key::End) {
                (Some(last), input.modifiers.shift)
            } else if input.key_pressed(Key::Enter) {
                if let Some(node) = selected {
                    if node.is_folder() {
                        search.clear();
                        out.push(Action::Project(ProjectAction::Navigate {
                            path: node.path.clone(),
                        }));
                    } else {
                        out.push(Action::Project(ProjectAction::OpenRequested {
                            path: node.path.clone(),
                        }));
                    }
                }
                (None, false)
            } else {
                (None, false)
            };
            if let Some(target) = movement {
                next = items
                    .get(target)
                    .and_then(|id| tree.node(*id))
                    .map(|node| node.path.clone());
                extend = shift;
            }
        }
    });

    if let Some(path) = next {
        let (paths, mode) = if extend {
            let anchor = view.anchor.clone().unwrap_or_else(|| path.clone());
            (
                range_paths(project, items, &anchor, &path),
                SelectMode::Replace,
            )
        } else {
            (vec![path.clone()], SelectMode::Replace)
        };
        out.push(Action::Project(ProjectAction::SelectContent {
            paths,
            mode,
        }));
        *scroll_to = Some(path);
    }
}

/// Advance a project drag, whichever pane it started in: capture the payload
/// on the start frame, follow the pointer across both panes, and turn the
/// release into one move action or the blocked dialog.
///
/// The widgets report drag_started / dragging / drop_target / drag_stopped; the
/// payload and the ghost are the panel's (T2/T7). Whether a target accepts the
/// move comes from the core's [`plan_move`] — the same answer the reducer gets
/// for its own snapshot. A tree row resolves to the nearest folder owning it
/// ([`drop_directory`]); a content item is a target only when it is itself a
/// folder ([`content_drop_directory`]). Either pane can be the source or the
/// target, so a content item can be dropped on a tree folder and a tree row on
/// a content folder.
fn drag_actions(
    ui: &Ui,
    project: &ProjectState,
    style: &ProjectStyle,
    tree_output: &TreeOutput<NodeId>,
    content_output: &ContentOutput,
    drag: &mut Option<DragMove>,
    move_blocked: &mut Option<MoveBlockedDialog>,
    out: &mut UiOut,
) {
    // The widget that owns the drag may not be drawn this pass (the content
    // list went empty under the gesture) or the release may have landed outside
    // every widget. If the button is up and neither pane reported a drag end,
    // abandon the payload: a stale ghost must not revive and turn the next
    // release into a move.
    if !ui.input(|input| input.pointer.primary_down())
        && drag.is_some()
        && !tree_output.drag_stopped
        && !content_output.drag_stopped
    {
        *drag = None;
    }

    if let Some(id) = tree_output.drag_started.or(content_output.drag_started) {
        *drag = begin_drag(ui, project, id);
    }

    // The pointer left the editor window while the drag was in flight: egui's
    // `hover_pos` goes away with the CursorLeft event, while `interact_pos`
    // still carries the last inside position for that frame. A CursorMoved can
    // trail the CursorLeft and carry an outside position instead (winit sends
    // both while a button is held), so a hover position outside the window's
    // content rect counts as left too. This is no longer a move within the
    // project — hand the entries to the OS so another application (Blender,
    // Finder, ...) can take the drop. The panel's drag ends with that hand-off
    // so the widget's leftover session cannot later turn an unrelated release
    // into a move.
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
            // resolved as well: otherwise the move would use the target the pointer
            // was over one frame earlier. Both widgets report drop_target only while
            // a drag is in flight (their own, or one the panel told them is active),
            // so the pointer's pane is the one that supplies a target. A content
            // cell is a target only if it is a folder; a tree row resolves to its
            // nearest folder.
            let content_target = content_output
                .drop_target
                .and_then(|id| content_drop_directory(&project.tree, &state.sources, id))
                .map(|path| (path, Pane::Content));
            let tree_target = tree_output
                .drop_target
                .and_then(|id| drop_directory(&project.tree, &state.sources, id))
                .map(|path| (path, Pane::Tree));
            let target = content_target.or(tree_target);
            state.target = target.as_ref().map(|(path, _)| path.clone());
            state.target_pane = target.map(|(_, pane)| pane);
        }
    }

    if let Some(paths) = drag_out {
        let preview_icon = drag_out_preview_icon(project, style, &paths);
        out.push(Action::Project(ProjectAction::DragOutRequested {
            paths,
            preview_icon,
        }));
        *drag = None;
    }

    if (tree_output.drag_stopped || content_output.drag_stopped)
        && let Some(state) = drag.take()
        && let Some(target) = state.target
    {
        match plan_move(&project.tree, &state.sources, &target) {
            MovePlan::Ready(plan) => {
                let (paths, target) = plan.into_parts();
                out.push(Action::Project(ProjectAction::MoveRequested {
                    paths,
                    target,
                }));
            }
            // T7: a name that already exists in the target is a blocking dialog,
            // not a half-done move. A stale snapshot only makes this check
            // stricter; the reducer plans again before it asks the host.
            MovePlan::Refused(MoveRefusal::NameTaken(path)) => {
                *move_blocked = Some(MoveBlockedDialog {
                    path,
                    target,
                    offset: Vec2::ZERO,
                });
            }
            MovePlan::NoChange | MovePlan::Refused(MoveRefusal::IntoItself(_)) => {}
        }
    }
}

/// The icon file a native drag of `sources` follows the cursor with: the icon
/// the tree row / content cell draws for the payload.
///
/// One entry uses its own icon — the folder icon, the family's type icon, or
/// the generic file icon when the family has no artwork. Several entries use
/// the generic file icon, like the ghost's `N items` row. Thumbnails are the
/// one thing a row can show that this does not: a thumbnail is a decoded GPU
/// texture, not a file the OS drag session can load.
fn drag_out_preview_icon(
    project: &ProjectState,
    style: &ProjectStyle,
    sources: &[RelPath],
) -> Option<PathBuf> {
    let [only] = sources else {
        return Some(project.root.join(&style.icons.file));
    };
    let node = project.tree.get(only)?;
    if node.is_folder() {
        return Some(project.root.join(&style.icons.folder));
    }
    let icon = match project.file_types.icon(node.name()) {
        Some(icon) => format!("{}/{}", style.type_icon_root, icon),
        None => style.icons.file.clone(),
    };
    Some(project.root.join(icon))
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
/// Unity/Tuanjie behave the same way, and it is the only way to reach a folder
/// whose children fill the viewport. Rejected here, before anything is
/// highlighted: no folder above the row (impossible for a row), the dragged
/// entry itself or a descendant of one (that would destroy it), and the
/// directory every entry already lives in (a no-op).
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
fn drop_into_folder(tree: &ProjectTree, sources: &[RelPath], folder: &Node) -> Option<RelPath> {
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

/// Draw the drag ghost: one row-like line with the entry's icon and its name, or
/// the number of entries.
///
/// It is deliberately the shape of a tree row (icon + label, one line) instead
/// of a bare text label: a long name used to wrap and made the ghost look like a
/// second tree row had detached. The label is truncated, never wrapped.
///
/// It lives on the tooltip layer at the pointer. The plan mentions a
/// TSTransform-followed sublayer; that exists for multi-viewport layers, and the
/// editor has one viewport, so an Area at the pointer is the same thing without
/// a transform to maintain.
fn drag_ghost(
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
    egui::Area::new(egui::Id::unique("project-drag-ghost"))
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
                                    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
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
///
/// A single entry shows its own icon — the texture's preview when the host has
/// it, otherwise the family icon or the folder icon. A multi-entry drag shows the
/// generic file icon, because there is no one row to imitate.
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

/// The move-blocked dialog (T7): inform, do not move, leave the tree alone.
fn move_blocked_dialog(ui: &mut Ui, frame: &Frame, move_blocked: &mut Option<MoveBlockedDialog>) {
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
    let choice = Modal::new("project-move-blocked", "Cannot Move", &body)
        .buttons(&BUTTONS)
        .show_draggable(ui, &style, &mut dialog.offset);
    if choice.is_some() {
        *move_blocked = None;
    }
}

/// Gap between the zoom slider and the status bar's right edge.
const ZOOM_SLIDER_PAD: f32 = 6.0;

/// The rect of the zoom slider inside the content half of the status bar.
///
/// Shared by the draw code and the panel tests so a click lands on the track
/// without duplicating the arithmetic.
fn zoom_slider_rect(rect: Rect, boundary: f32, style: &ProjectStyle) -> Rect {
    let content = Rect::from_min_max(pos2(boundary.max(rect.left()), rect.top()), rect.max);
    let width = style
        .zoom_slider_width
        .min((content.width() - 2.0 * ZOOM_SLIDER_PAD).max(0.0));
    Rect::from_min_max(
        pos2(content.right() - ZOOM_SLIDER_PAD - width, rect.top() + 2.0),
        pos2(content.right() - ZOOM_SLIDER_PAD, rect.bottom() - 2.0),
    )
}

/// Slider position (`0..=1`) for a stored content icon size. `0` is the list
/// view; `24..=96` are grid icon sizes.
fn zoom_to_slider(icon_size: f32) -> f32 {
    if icon_size <= 0.0 {
        0.0
    } else {
        ((icon_size - CONTENT_ICON_MIN_GRID) / (CONTENT_ICON_MAX - CONTENT_ICON_MIN_GRID))
            .clamp(0.0, 1.0)
    }
}

/// Icon size for a slider position. The far left is the one-per-row list; any
/// position right of it is a grid of at least `CONTENT_ICON_MIN_GRID`.
fn slider_to_icon_size(value: f32) -> f32 {
    let value = value.clamp(0.0, 1.0);
    if value <= 0.0 {
        0.0
    } else {
        CONTENT_ICON_MIN_GRID + value * (CONTENT_ICON_MAX - CONTENT_ICON_MIN_GRID)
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
    search: &SearchState,
    item_count: usize,
    rect: Rect,
    boundary: f32,
    local_error: Option<&str>,
    zoom: &mut Option<f32>,
    out: &mut UiOut,
) {
    browser_shell::status_chrome(ui, style, rect, boundary);

    let mut left = browser_shell::count_label(search.is_active(), item_count);
    if search.is_active() && project.tags.loading {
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
        &browser_shell::selection_label(project),
        error,
        slider_rect.left() - 8.0,
    );

    if slider_rect.width() >= 24.0 && slider_rect.height() > 4.0 {
        let released = ui.input(|input| input.pointer.any_released());
        let had_local = zoom.is_some();
        let mut value = zoom.unwrap_or_else(|| zoom_to_slider(project.view.content_icon_size));
        let slider_style = style.zoom_slider();
        let slider = Slider::new(
            ui.make_persistent_id("project-zoom-slider"),
            &mut value,
            &slider_style,
        )
        .show(ui, slider_rect);
        let mut finalize: Option<f32> = None;
        if slider.double_clicked {
            // Double-click is a completed gesture: restore the default size in
            // one action, and drop the local override.
            finalize = Some(CONTENT_ICON_DEFAULT);
            *zoom = None;
        } else if slider.drag_stopped || (released && had_local) {
            // One action per completed gesture, like the column splitter: a drag
            // and a plain click both end on release, carrying the final value.
            let value_now = if slider.changed {
                value
            } else {
                zoom.unwrap_or(value)
            };
            finalize = Some(slider_to_icon_size(value_now));
            *zoom = None;
        } else if slider.changed {
            if slider.response.is_pointer_button_down_on() {
                // A press/drag reflows the grid immediately from the local value;
                // the action leaves once, when the pointer comes up.
                *zoom = Some(value);
            } else {
                // Keyboard movement is a completed gesture in itself.
                finalize = Some(slider_to_icon_size(value));
                *zoom = None;
            }
        }
        if let Some(size) = finalize {
            out.push(Action::Project(ProjectAction::SetContentIconSize(size)));
        }
        let _ = slider
            .response
            .on_hover_text("Icon size (drag to the far left for a list)");
    }
}

#[cfg(test)]
mod tests {
    use super::toolbar::{
        CREATE_CARET_HEIGHT, CREATE_CARET_WIDTH, CREATE_GLYPH_GAP, CREATE_PLUS_SIZE,
        SEARCH_CENTER_SHIFT, SEARCH_FIELD_MIN_WIDTH, TOOLBAR_RULE_GAP, toolbar_create_rect,
        toolbar_eye_rect, toolbar_search_rect,
    };
    use super::*;
    use crate::frame::HostView;
    use crate::shared_style::SharedStyles;
    use egui::{Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput};
    use kairos_editor_core::EditorState;
    use kairos_editor_core::project::{NodeKind, ScanEntry, TagIndex};
    use kairos_editor_core::{DetectedApp, LauncherKey, LauncherProgram, LauncherTarget};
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
        harness.state.project.tags.index = TagIndex::from_records(records, 1);
        harness.state.project.tags.ready = true;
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

    /// The chevron hit box of the first row: left pad 4 plus the 13 px box.
    fn chevron(index: usize) -> Pos2 {
        pos2(10.0, row_center(index).y)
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

    /// Unity/Tuanjie's Project toolbar has Create + Search + the visibility eye;
    /// Collapse all / Refresh / Sync Sources / Export Changes belong to the main
    /// `Assets` menu now, not this bar.
    #[test]
    fn the_project_toolbar_is_unitys_create_search_and_eye_only() {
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
        assert!(has(
            &actions,
            &ProjectAction::CreateRequested {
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
        let right_edge = eye.left() - TOOLBAR_RULE_GAP - style.separator_width;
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
            (field.rect.right() - right_edge).abs() < 0.6 && field.rect.right() > CANVAS.x - 40.0,
            "the field's right edge reaches the rule at the toolbar's right end: {:?}",
            field.rect
        );
        assert!(
            field.rect.right() <= eye.left(),
            "the field stops before the eye segment: {:?} vs {eye:?}",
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
        // keeping the same left inset and ending on the eye's rule.
        for width in [1000.0, 1600.0] {
            let row = Rect::from_min_size(Pos2::ZERO, vec2(width, style.toolbar_height));
            let field = toolbar_search_rect(row, &style).expect("a wide row has room");
            let eye = toolbar_eye_rect(row, &style);
            assert!((field.left() - (width * 0.5 + SEARCH_CENTER_SHIFT)).abs() < 0.6);
            assert!(
                (field.right() - (eye.left() - TOOLBAR_RULE_GAP - style.separator_width)).abs()
                    < 0.6
            );
            assert!(field.width() > 400.0, "width {width}: {:?}", field);
        }

        // On a 400 px panel it still starts right of centre and reaches the
        // right-hand rule; it only disappears when no 96 px query strip fits.
        let narrow = Rect::from_min_size(Pos2::ZERO, vec2(400.0, style.toolbar_height));
        let field = toolbar_search_rect(narrow, &style).expect("400 px still has room");
        let create = toolbar_create_rect(narrow, &style);
        let eye = toolbar_eye_rect(narrow, &style);
        assert!(field.left() >= create.right());
        assert!(field.right() <= eye.left());
        assert!(field.width() >= 100.0);
        assert!(
            field.left() > 200.0 && field.right() > 350.0,
            "the narrow field still starts right of centre and runs to the right: {field:?}"
        );
        let compact = Rect::from_min_size(Pos2::ZERO, vec2(300.0, style.toolbar_height));
        let field = toolbar_search_rect(compact, &style).expect("300 px fits a 99 px field");
        assert!(field.width() >= SEARCH_FIELD_MIN_WIDTH - 0.1);
        for width in [280.0, 200.0, 120.0] {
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
            harness.panel.search.scope = tab.scope;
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
        assert_eq!(harness.panel.search.scope, SearchScope::SelectedFolder);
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
            has(
                &actions,
                &ProjectAction::CreateRequested {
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
            has(
                &actions,
                &ProjectAction::RenameRequested {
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
            has(
                &actions,
                &ProjectAction::RenameRequested {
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
                .map(|dialog| dialog.paths.clone()),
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
            has(
                &actions,
                &ProjectAction::DeleteRequested {
                    paths: vec![rel("Library")],
                }
            ),
            "confirming must ask the reducer to trash the row: {actions:?}"
        );
        assert!(harness.panel.delete_confirm.is_none());
    }

    /// Enter is the safe default in the dialog: it cancels, it never deletes.
    #[test]
    fn enter_cancels_the_delete_dialog() {
        let mut harness = ProjectHarness::new(&[]);
        harness.panel.delete_confirm = Some(DeleteDialog {
            paths: vec![rel("res")],
            offset: egui::Vec2::ZERO,
        });
        harness.time += 2.0;
        let actions = harness.actions(key(egui::Key::Enter));

        assert!(!has(
            &actions,
            &ProjectAction::DeleteRequested {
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
        let mut search = SearchState::default();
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
                    &mut None,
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
        let mut search = SearchState::default();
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
                &mut None,
                &mut search,
                &mut rename,
                &mut pending,
                &mut confirm,
                &mut out,
            );
        });

        assert!(has(
            out.as_slice(),
            &ProjectAction::CreateRequested {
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
        let mut search = SearchState::default();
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
                &mut None,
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
            has(
                out.as_slice(),
                &ProjectAction::CreateRequested {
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
        harness.state.project.view.selection.insert(rel("res"));
        harness.state.project.view.selection.insert(rel("Library"));
        let _ = harness.click(row_center(0));
        let actions = harness.key_with(egui::Key::Delete, Modifiers::NONE);

        assert!(
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::DeleteRequested { .. })
            )),
            "Delete asks first: {actions:?}"
        );
        let dialog = harness
            .panel
            .delete_confirm
            .as_ref()
            .expect("the confirmation is open");
        assert_eq!(dialog.paths.len(), 2);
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
            has(
                &actions,
                &ProjectAction::MoveRequested {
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
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::MoveRequested { .. })
            )),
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
            has(
                &actions,
                &ProjectAction::MoveRequested {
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
                Action::Project(ProjectAction::DeleteRequested { .. })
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
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::MoveRequested { .. })
            )),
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
            has(
                &actions,
                &ProjectAction::MoveRequested {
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
            has(
                &actions,
                &ProjectAction::MoveRequested {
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
            has(
                &actions,
                &ProjectAction::MoveRequested {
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
            has(
                &actions,
                &ProjectAction::MoveRequested {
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
                Action::Project(ProjectAction::MoveRequested { paths, target }) => {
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
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::MoveRequested { .. })
            )),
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
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::MoveRequested { .. })
            )),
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
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::MoveRequested { .. })
            )),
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
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::MoveRequested { .. })
            )),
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
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::MoveRequested { .. })
            )),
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
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::MoveRequested { .. })
            )),
            "a pointer outside the window has no move target: {actions:?}"
        );
        assert!(harness.panel.drag.is_none());

        // The release never comes back to this window. If it does (the drop
        // target is a window of ours), the drag is already over and cannot move.
        let actions = harness.actions(release(row_center(1)));
        assert!(
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::MoveRequested { .. })
            )),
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
        harness.panel.search.clear();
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
            !actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::MoveRequested { .. })
            )),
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
            has(
                &actions,
                &ProjectAction::MoveRequested {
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

        let actions = harness.click_text("Cooldown");
        assert!(
            actions.iter().any(|action| matches!(
                action,
                Action::Project(ProjectAction::SetTagRequested {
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
    fn project_tag_choices_merge_the_project_and_all_bound_library_snapshots() {
        use kairos_editor_asset_library::{
            BindingScope, FileDigest, IndexState, LibraryBinding, LibraryFile, LibraryId,
            LibraryManifest, LibraryPath, LibraryRevision, LibrarySnapshot,
        };
        use kairos_editor_core::asset_libraries::{AssetLibrariesState, LibraryBindingState};

        let mut project = ProjectState::at("D:/project");
        project.tags.index =
            TagIndex::from_records([(rel("res/a.rs"), vec![String::from("Project/Buffer")])], 1);
        let id = LibraryId::new();
        let snapshot = LibrarySnapshot {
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
        };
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
        let choices = project_tag_choices(&project, &libraries);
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
                Action::Project(ProjectAction::SetTagRequested {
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
        harness.state.project.tags.loading = true;
        let _ = harness.type_search("docs");
        let texts = harness.texts();
        assert!(
            texts.iter().any(|text| text.contains("tags loading…")),
            "a tag search must not silently look like 'no more matches' while loading: {texts:?}"
        );

        harness.state.project.tags.loading = false;
        harness.state.project.tags.ready = true;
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
                Action::Project(ProjectAction::CreateRequested { parent, .. })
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
                Action::Project(ProjectAction::CreateRequested { parent, name, .. })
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
            has(
                out.as_slice(),
                &ProjectAction::RenameRequested {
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
            has(
                out.as_slice(),
                &ProjectAction::RenameRequested {
                    path: rel("res/notes.xyz"),
                    name: String::from("notes2.xyz"),
                }
            ),
            "an unregistered file keeps its extension on rename too: {out:?}"
        );
    }
}
