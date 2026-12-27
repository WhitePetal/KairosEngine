//! The right-hand pane: the content header (breadcrumb or search scope tabs) and
//! the content body (an icon grid / one-per-row list, or an empty state).
//!
//! Unity/Tuanjie's Project browser puts the active folder's children in this
//! pane, as icons whose size the bottom-bar slider controls. At the slider's far
//! left the grid becomes a one-per-row list. While a search is running the same
//! body shows the flat hit list and the header swaps the breadcrumb for Unity's
//! `Search: All | In Assets | In Library | Selected folder` scope tabs.
//!
//! The module is pure appearance: it owns no state and pushes no actions. The
//! panel keeps the search state, the content-item cache and the rename editor;
//! [`content`] reports what the pointer clicked as a [`ContentOutput`], and the
//! panel turns that into `ProjectAction`s. That split is the same one the tree
//! widget and the panel use.

use egui::{
    Align, Color32, CornerRadius, FontId, Layout, Pos2, Rect, RichText, Sense, Ui, UiBuilder, pos2,
    vec2,
};
use kairos_editor_asset_library::{AssetGuid, LibraryId, LibraryRevision};
use kairos_editor_core::asset_libraries::{AssetLibrariesState, ImportedAssetLocation};
use kairos_editor_core::project::search::{
    LibraryHit, LibrarySearchIndex, LibrarySearchIssue, SearchQuery, SearchScope,
};
use kairos_editor_core::project::{NodeId, ProjectState, RelPath};
use kairos_editor_widgets::button::{Button, ButtonStyle};
use kairos_editor_widgets::color::ColorExt;
use kairos_editor_widgets::content_grid::{ContentGrid, ContentGridItem, ContentGridOutput};
use kairos_editor_widgets::menu::{self, MenuStyle};
use kairos_editor_widgets::text::TextStyle;

use super::rows::{self, Icons};
use super::style::ProjectStyle;
use super::{Pane, RenameEdit, SearchSession};

/// Inset of the first crumb / first scope tab from the header's left edge.
const HEADER_LEFT_PAD: f32 = 6.0;
/// Gap between a crumb and the "/" that follows it.
const CRUMB_GAP: f32 = 2.0;
/// Extra gap between the `Search:` label and the first scope button.
const SCOPE_LABEL_GAP: f32 = 8.0;
/// Padding inside one scope tab.
const SCOPE_TAB_PAD: f32 = 10.0;

/// One option in the search header's scope row. `Selected folder` tracks
/// `ProjectView::active` (the directory of the selected file/folder, or the
/// project root when nothing is selected).
#[derive(Clone, Copy)]
pub(crate) struct SearchScopeTab {
    pub(crate) scope: SearchScope,
    pub(crate) label: &'static str,
    pub(crate) tooltip: &'static str,
}

/// The scopes the Project panel's search header offers, in Unity's order and
/// with Unity's wording.
pub(crate) const SCOPES: [SearchScopeTab; 4] = [
    SearchScopeTab {
        scope: SearchScope::All,
        label: "All",
        tooltip: "Search every directory, including Library",
    },
    SearchScopeTab {
        scope: SearchScope::Assets,
        label: "In Assets",
        tooltip: "Search project assets (everything outside Library)",
    },
    SearchScopeTab {
        scope: SearchScope::Library,
        label: "In Library",
        tooltip: "Search only Library",
    },
    SearchScopeTab {
        scope: SearchScope::SelectedFolder,
        label: "Selected folder",
        tooltip: "Search the folder of the selected item (the active folder)",
    },
];

/// The label that names the search scope row.
const SEARCH_LABEL: &str = "Search:";
/// Below this width the four segmented buttons no longer fit; the header
/// falls back to a single current-scope dropdown instead of clipping the
/// trailing scopes (`Selected folder` is the first to disappear).
const SCOPE_ROW_RIGHT_GUARD: f32 = 4.0;

/// What the content pane's pointer did this pass. The panel maps every field to
/// the same actions the tree produces, so both panes share one interaction model.
#[derive(Default)]
pub(crate) struct ContentOutput {
    pub clicked: Option<NodeId>,
    pub double_clicked: Option<NodeId>,
    pub secondary_clicked: Option<NodeId>,
    pub secondary_pos: Option<Pos2>,
    pub background_clicked: bool,
    /// Right-click on the content body's empty space (including an empty folder
    /// or a search with no hits): the panel opens the active folder's menu.
    pub background_secondary_clicked: bool,
    pub edit_committed: bool,
    pub edit_cancelled: bool,
    pub focused: bool,
    /// Column count the grid laid out this pass (for the panel's arrow keys).
    pub columns: usize,
    /// A scope tab was clicked: the panel writes the new scope into its search
    /// state (search scope is view state, not core state).
    pub scope_clicked: Option<SearchScope>,
    /// A Library result cell was clicked; the index is into the pass's
    /// `ContentLibraries::hits`.
    pub library_clicked: Option<usize>,
    /// A Library result cell was double-clicked: open its import dialog.
    pub library_double_clicked: Option<usize>,
    /// A Library result cell was right-clicked: open its context menu.
    pub library_secondary_clicked: Option<usize>,
    /// A breadcrumb segment was clicked: the panel navigates there (and clears a
    /// running search).
    pub breadcrumb_clicked: Option<RelPath>,
    /// A content cell drag started on this frame (the source item).
    pub drag_started: Option<NodeId>,
    /// A drag that started on a content cell is in flight.
    pub dragging: bool,
    /// Content item under the pointer while a project drag is in flight (this
    /// grid's own or a tree-started drag the panel reported), or on the release
    /// frame. Includes the source cell; the panel decides whether it is a valid
    /// folder target and asks the grid to highlight it.
    pub drop_target: Option<NodeId>,
    /// The button was released this frame after a drag that started on a cell.
    pub drag_stopped: bool,
}

/// Library-search data the Project panel hands the content pane for one pass.
///
/// The embedded Library Browser passes [`Default`]: it searches its own single
/// projected model and never shows cross-library results or the toggle.
#[derive(Clone, Copy, Default)]
pub(crate) struct ContentLibraries<'a> {
    pub(crate) hits: &'a [LibraryHit],
    /// Project files whose own `.meta` records a Library origin. A hit whose
    /// entry already has one of these is represented by that project item,
    /// never by a second Library row.
    pub(crate) provenance: &'a [ImportedAssetLocation],
    pub(crate) issues: &'a [LibrarySearchIssue],
    pub(crate) bound: usize,
    pub(crate) active: bool,
    pub(crate) selected: Option<usize>,
}

/// One entry in the combined Project + Library content grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ContentEntry {
    Project(NodeId),
    Library(usize),
}

/// The panel's content-item cache.
///
/// The direct children of a folder and the flat search result list share one
/// slot: only one of them is ever on screen. The key is everything the list
/// depends on — the tree revision and node count (the count catches test/embedder
/// snapshots that coincidentally reuse revision 1), hidden visibility, the active
/// folder, and (for search) the parsed query, scope and — only for
/// `SelectedFolder` — the active directory the scope resolves against.
#[derive(Default)]
pub(crate) struct ContentState {
    items: Vec<NodeId>,
    library_hits: Vec<LibraryHit>,
    library_issues: Vec<LibrarySearchIssue>,
    library_index: LibrarySearchIndex,
    library_signature: Vec<LibrarySignature>,
    library_mode: bool,
    bound_libraries: usize,
    key: Option<ContentKey>,
    /// Set when the key changed: the grid should start at the top rather than
    /// keep the previous directory's scroll offset.
    reset_scroll: bool,
}

type LibrarySignature = (LibraryId, u64, Option<LibraryRevision>);

/// What the project panel's content cache produced for this pass.
pub(crate) struct ContentUpdate<'a> {
    pub(crate) items: &'a [NodeId],
    pub(crate) library_hits: &'a [LibraryHit],
    pub(crate) library_issues: &'a [LibrarySearchIssue],
    /// Whether cross-library results are actually active for this pass
    /// (`include_libraries`, a non-empty parsed query and a project panel).
    pub(crate) library_mode: bool,
    pub(crate) bound_libraries: usize,
    pub(crate) reset_scroll: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum ContentKey {
    Directory {
        revision: u64,
        nodes: usize,
        show_hidden: bool,
        active: Option<RelPath>,
    },
    Search {
        revision: u64,
        nodes: usize,
        show_hidden: bool,
        query: SearchQuery,
        scope: SearchScope,
        /// The file Tag index's revision; a Tag change must invalidate a
        /// cached result even when the tree and query did not change.
        tags: u64,
        /// Only `SelectedFolder` resolves against the active directory; the
        /// other scopes ignore it, so their cache survives tree clicks.
        active: Option<RelPath>,
        /// Snapshot generation/revision signature when cross-library search is
        /// active; `None` keeps the pre-M2 project-only cache key.
        libraries: Option<Vec<LibrarySignature>>,
        /// Imported-entry → project-path rows; an import completion changes
        /// which Library hits are merged with project hits.
        imported: Option<Vec<(LibraryId, AssetGuid, String)>>,
    },
}

impl ContentState {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// This pass's items and whether the grid must reset its scroll offset.
    ///
    /// Rebuilt only when its key changes; the panel asks once per pass and hands
    /// the slice to both the keyboard handler and the grid.
    pub(crate) fn update(
        &mut self,
        project: &ProjectState,
        search: &SearchSession,
    ) -> (&[NodeId], bool) {
        self.rebuild(project, search, None);
        (&self.items, self.reset_scroll)
    }

    /// Rebuild for the Project panel, including the cross-library half when
    /// its session toggle is on and the query has an effective term.
    pub(crate) fn update_project<'a>(
        &'a mut self,
        project: &ProjectState,
        search: &SearchSession,
        libraries: &AssetLibrariesState,
    ) -> ContentUpdate<'a> {
        self.rebuild(project, search, Some(libraries));
        ContentUpdate {
            items: &self.items,
            library_hits: &self.library_hits,
            library_issues: &self.library_issues,
            library_mode: self.library_mode,
            bound_libraries: self.bound_libraries,
            reset_scroll: self.reset_scroll,
        }
    }

    fn rebuild(
        &mut self,
        project: &ProjectState,
        search: &SearchSession,
        libraries: Option<&AssetLibrariesState>,
    ) {
        let revision = project.tree.revision();
        let nodes = project.tree.len();
        let show_hidden = project.view.show_hidden;
        let changed = if search.is_active() {
            let active = (search.scope() == SearchScope::SelectedFolder)
                .then(|| project.view.active.clone())
                .flatten();
            // With no libraries bound, "on" must not turn every ordinary project
            // search into a cross-library mode (status line and count would
            // otherwise claim `0 in libraries` for a project-only search). The
            // toggle stays visually active so binding a library later works
            // immediately.
            let library_mode = libraries.is_some_and(|state| !state.libraries.is_empty())
                && project.view.include_libraries
                && !search.query().is_empty();
            let signature = if library_mode {
                libraries.map(|state| {
                    state
                        .libraries
                        .iter()
                        .map(|row| {
                            (
                                row.binding.id,
                                row.generation,
                                row.snapshot
                                    .as_ref()
                                    .map(|snapshot| snapshot.revision.clone()),
                            )
                        })
                        .collect::<Vec<_>>()
                })
            } else {
                None
            };
            let key = ContentKey::Search {
                revision,
                nodes,
                show_hidden,
                query: search.query().clone(),
                scope: search.scope(),
                tags: project.tags.index.revision(),
                active,
                libraries: signature.clone(),
                imported: if library_mode {
                    libraries.map(|state| {
                        state
                            .imported_assets
                            .iter()
                            .map(|location| {
                                (location.library, location.entry, location.path.clone())
                            })
                            .collect()
                    })
                } else {
                    None
                },
            };
            if self.key.as_ref() != Some(&key) {
                if let (Some(state), Some(signature)) = (libraries, signature) {
                    if self.library_signature != signature {
                        self.library_index = LibrarySearchIndex::from_state(state);
                        self.library_signature = signature;
                    }
                    self.library_issues = self.library_index.issues().to_vec();
                    self.bound_libraries = self.library_index.bound_libraries();
                    self.library_mode = true;
                } else {
                    self.clear_library_results();
                }
                let results = kairos_editor_core::project::search::search_with_libraries(
                    &project.tree,
                    &project.view,
                    &project.file_types,
                    search.query(),
                    search.scope(),
                    &project.tags.index,
                    self.library_mode.then_some(&self.library_index),
                );
                let mut items = results.project;
                let mut library_hits = Vec::with_capacity(results.libraries.len());
                for hit in results.libraries {
                    let imported_id = libraries
                        .and_then(|state| state.imported_path(hit.library, hit.entry.guid))
                        .and_then(|path| RelPath::parse(path).ok())
                        .and_then(|path| project.tree.find(&path));
                    if let Some(id) = imported_id {
                        // The Library entry and this project file are one
                        // imported asset now. Keep the project item (which
                        // shows its Library origin from its own .meta) and drop
                        // the duplicate Library row. A query that matched only
                        // the Library-relative path still surfaces the item.
                        if !items.contains(&id) {
                            items.push(id);
                        }
                    } else {
                        library_hits.push(hit);
                    }
                }
                self.items = items;
                self.library_hits = library_hits;
                self.key = Some(key);
                true
            } else {
                false
            }
        } else {
            let key = ContentKey::Directory {
                revision,
                nodes,
                show_hidden,
                active: project.view.active.clone(),
            };
            if self.key.as_ref() != Some(&key) {
                let directory = project
                    .view
                    .active
                    .as_ref()
                    .and_then(|path| project.tree.find(path))
                    .unwrap_or_else(|| project.tree.root());
                self.items = project
                    .tree
                    .children(directory)
                    .iter()
                    .copied()
                    .filter(|id| {
                        project.tree.node(*id).is_some_and(|node| {
                            show_hidden || !project.file_types.is_hidden(node.name())
                        })
                    })
                    .collect();
                self.clear_library_results();
                self.key = Some(key);
                true
            } else {
                false
            }
        };
        self.reset_scroll = changed;
    }

    fn clear_library_results(&mut self) {
        self.library_hits.clear();
        self.library_issues.clear();
        self.library_mode = false;
        self.bound_libraries = 0;
    }
}

/// Draw the content header and body and report what the pointer did.
///
/// `items` is the list [`ContentState::update`] produced for this pass;
/// `scroll_to` is the node a keyboard move wants revealed; `rename` is the shared
/// inline editor (only drawn here when it was started from the content pane).
/// `project_library` is the owning Library's display name when the synthetic
/// project is a Library Browser's snapshot view, so file tooltips can name it.
/// With `opaque_surfaces` false the caller's own frame is the background: the
/// header and grid leave their `ProjectStyle` fills transparent.
#[allow(clippy::too_many_arguments)]
pub(crate) fn content(
    ui: &mut Ui,
    style: &ProjectStyle,
    project: &ProjectState,
    search: &SearchSession,
    libraries: ContentLibraries<'_>,
    scopes: &[SearchScopeTab],
    id_salt: &str,
    items: &[NodeId],
    root: &str,
    project_library: Option<&str>,
    icons: Icons<'_>,
    icon_size: f32,
    scroll_to: Option<NodeId>,
    reset_scroll: bool,
    rename: &mut Option<RenameEdit>,
    drag_active: bool,
    highlight: Option<NodeId>,
    opaque_surfaces: bool,
) -> ContentOutput {
    let pane = ui.max_rect();
    // `max_rect` is a layout hint, not a clip: an embedded browser sits inside
    // a page that can be shorter than a ScrollArea's own minimum. Clip all
    // chrome and body paint to the pane so a short panel cannot leak rows over
    // its status bar or out of the browser group.
    ui.shrink_clip_rect(pane);
    let header = Rect::from_min_size(pane.min, vec2(pane.width(), style.header_height));
    if opaque_surfaces {
        ui.painter()
            .rect_filled(header, CornerRadius::ZERO, style.header_bg.to_egui());
    }
    // Unity closes the header with a 1 px rule, the same chrome line the toolbar
    // and the status bar use, so the three bars read as one frame.
    ui.painter().rect_filled(
        Rect::from_min_size(
            pos2(header.left(), header.bottom()),
            vec2(header.width(), style.separator_width),
        ),
        CornerRadius::ZERO,
        style.separator.to_egui(),
    );

    let mut output = ContentOutput::default();
    if search.is_active() {
        output.scope_clicked = scope_tabs(ui, style, search, header, scopes, id_salt);
    } else {
        output.breadcrumb_clicked = breadcrumb(ui, project, style, header);
    }

    // The cells start a little below the header's closing rule: icons touching
    // the chrome read as part of the header rather than as content. The gap is
    // outside the scroll area, so it stays put while the list scrolls.
    let mut body_top =
        (header.bottom() + style.separator_width + style.content_grid_top_pad).min(pane.max.y);
    let library_hits: &[LibraryHit] = if libraries.active {
        libraries.hits
    } else {
        &[]
    };
    let library_status = if libraries.active {
        if libraries.bound == 0 {
            Some(String::from("No Asset Libraries bound."))
        } else if !libraries.issues.is_empty() {
            Some(
                libraries
                    .issues
                    .iter()
                    .map(|issue| issue.message.as_str())
                    .collect::<Vec<_>>()
                    .join(" · "),
            )
        } else {
            None
        }
    } else {
        None
    };
    if let Some(status) = library_status.as_deref() {
        let line = Rect::from_min_size(
            pos2(header.left() + HEADER_LEFT_PAD, body_top),
            vec2(
                (header.width() - HEADER_LEFT_PAD).max(0.0),
                style.row_height,
            ),
        );
        ui.scope_builder(UiBuilder::new().max_rect(line), |ui| {
            ui.shrink_clip_rect(line);
            ui.allocate_ui_with_layout(
                vec2(ui.available_width(), style.row_height),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(status)
                                .size((style.row_text_size - 1.0).max(9.0))
                                .color(style.hint_text.to_egui()),
                        )
                        .truncate(),
                    );
                },
            );
        });
        body_top = (line.bottom() + 2.0).min(pane.max.y);
    }
    let body = Rect::from_min_max(pos2(header.left(), body_top), pane.max);
    if items.is_empty() && library_hits.is_empty() {
        let empty_id = ui.make_persistent_id(format!("{id_salt}-empty"));
        ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
            // An empty pane is still a content surface: clicking its blank area
            // clears the selection and focuses it, so Esc can clear the
            // selection Navigate left on an empty folder. (The grid is not
            // drawn when there are no cells.)
            let empty = ui.interact(body, empty_id, Sense::click());
            if empty.clicked() {
                output.background_clicked = true;
                ui.memory_mut(|memory| memory.request_focus(empty_id));
            }
            if empty.secondary_clicked() {
                output.background_secondary_clicked = true;
                output.secondary_pos = ui.input(|input| input.pointer.interact_pos());
            }
            output.focused = ui.memory(|memory| memory.has_focus(empty_id));
            if search.is_active() {
                if libraries.active && libraries.bound == 0 {
                    empty_state(
                        ui,
                        style,
                        "No results",
                        Some("No Asset Libraries are bound to this project."),
                    );
                } else if libraries.active && !libraries.issues.is_empty() {
                    empty_state(
                        ui,
                        style,
                        "Asset Libraries unavailable",
                        Some(
                            "Wait for them to finish loading, or fix the error in Asset Libraries.",
                        ),
                    );
                } else {
                    empty_state(
                        ui,
                        style,
                        "No results",
                        Some("Try a different search, or widen the scope."),
                    );
                }
            } else {
                empty_state(ui, style, "This folder is empty", None);
            }
        });
        return output;
    }

    let tree = &project.tree;
    let view = &project.view;
    let types = &project.file_types;
    let mut entries = Vec::with_capacity(items.len() + library_hits.len());
    entries.extend(items.iter().copied().map(ContentEntry::Project));
    entries.extend((0..library_hits.len()).map(ContentEntry::Library));
    let mut grid_style = style.content_grid();
    if !opaque_surfaces {
        // The embedded Library Browser owns its surface through its group
        // frame. Letting the Project panel's body background show through as a
        // second rectangle produces visible seams around the header and grid.
        grid_style.bg = Color32::TRANSPARENT;
    }
    let has_imported_items = items.iter().any(|id| {
        tree.node(*id).is_some_and(|node| {
            libraries
                .provenance
                .iter()
                .any(|location| location.path == node.path.as_str())
        })
    });
    if !library_hits.is_empty() || has_imported_items {
        grid_style.badge_height = 15.0;
    }

    ui.scope_builder(UiBuilder::new().max_rect(body), |ui| {
        let mut grid = ContentGrid::new(
            format!("{id_salt}-grid"),
            &entries,
            icon_size,
            &grid_style,
            |entry| match entry {
                ContentEntry::Project(id) => {
                    let library = tree
                        .node(id)
                        .and_then(|node| {
                            libraries
                                .provenance
                                .iter()
                                .find(|location| location.path == node.path.as_str())
                        })
                        .map(|location| location.library_name.as_str())
                        .filter(|name| !name.is_empty())
                        .or(project_library);
                    let mut item = rows::content_item_with_tags_and_library(
                        tree,
                        view,
                        types,
                        root,
                        icons,
                        id,
                        &project.tags.index,
                        library,
                    )
                    .unwrap_or(ContentGridItem {
                        label: "",
                        tooltip: None,
                        detail: None,
                        suffix: None,
                        icon: None,
                        thumbnail: None,
                        selected: false,
                        badge: None,
                    });
                    if let Some(origin) = libraries
                        .provenance
                        .iter()
                        .find(|location| {
                            tree.node(id)
                                .is_some_and(|node| location.path == node.path.as_str())
                        })
                        .map(|location| location.library_name.as_str())
                        .filter(|name| !name.is_empty())
                    {
                        item.badge = Some(origin);
                    }
                    item
                }
                ContentEntry::Library(index) => rows::library_content_item(
                    &library_hits[index],
                    types,
                    icons,
                    libraries.selected == Some(index),
                ),
            },
        );
        if let Some(id) = scroll_to {
            grid = grid.scroll_to(ContentEntry::Project(id));
        }
        if reset_scroll {
            grid = grid.reset_scroll();
        }
        if let Some(edit) = rename.as_mut().filter(|edit| edit.pane == Pane::Content)
            && let Some(id) = tree.find(&edit.path)
        {
            grid = grid.editing(ContentEntry::Project(id), &mut edit.buffer);
        }
        if let Some(id) = highlight {
            grid = grid.highlight(ContentEntry::Project(id));
        }
        grid = grid.drag_active(drag_active);
        let grid: ContentGridOutput<ContentEntry> = grid.show(ui);
        output.clicked = match grid.clicked {
            Some(ContentEntry::Project(id)) => Some(id),
            _ => None,
        };
        output.library_clicked = match grid.clicked {
            Some(ContentEntry::Library(index)) => Some(index),
            _ => None,
        };
        output.library_double_clicked = match grid.double_clicked {
            Some(ContentEntry::Library(index)) => Some(index),
            _ => None,
        };
        output.double_clicked = match grid.double_clicked {
            Some(ContentEntry::Project(id)) => Some(id),
            _ => None,
        };
        output.secondary_clicked = match grid.secondary_clicked {
            Some(ContentEntry::Project(id)) => Some(id),
            _ => None,
        };
        output.library_secondary_clicked = match grid.secondary_clicked {
            Some(ContentEntry::Library(index)) => Some(index),
            _ => None,
        };
        output.secondary_pos = grid.secondary_pos;
        output.background_clicked = grid.background_clicked;
        output.background_secondary_clicked = grid.background_secondary_clicked;
        output.edit_committed = grid.edit_committed;
        output.edit_cancelled = grid.edit_cancelled;
        output.focused = grid.focused;
        output.columns = grid.columns;
        output.drag_started = match grid.drag_started {
            Some(ContentEntry::Project(id)) => Some(id),
            _ => None,
        };
        output.dragging = grid.dragging && output.drag_started.is_some();
        output.drop_target = match grid.drop_target {
            Some(ContentEntry::Project(id)) => Some(id),
            _ => None,
        };
        output.drag_stopped = grid.drag_stopped;
    });
    output
}

/// A breadcrumb segment: transparent until hovered, then the panel's control fill.
fn crumb_style(style: &ProjectStyle) -> ButtonStyle {
    ButtonStyle::new(TextStyle::sized(
        style.breadcrumb_text.to_egui(),
        style.row_text_size,
    ))
    .fills(
        egui::Color32::TRANSPARENT,
        style.control_hover.to_egui(),
        style.control_hover.to_egui(),
    )
    .corner_radius(CornerRadius::same(3))
    .height(style.row_height)
    .padding(vec2(4.0, 0.0))
}

/// The project root followed by every segment of the active directory; each
/// segment navigates to its own path (the root navigates to the project root).
fn breadcrumb(
    ui: &mut Ui,
    project: &ProjectState,
    style: &ProjectStyle,
    header: Rect,
) -> Option<RelPath> {
    let segments = breadcrumb_segments(&project.name, project.view.active.as_ref());

    let bar = Rect::from_min_size(
        pos2(header.left() + HEADER_LEFT_PAD, header.top()),
        vec2((header.width() - HEADER_LEFT_PAD).max(0.0), header.height()),
    );
    let mut clicked = None;
    ui.scope_builder(UiBuilder::new().max_rect(bar), |ui| {
        ui.shrink_clip_rect(bar);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), style.header_height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = CRUMB_GAP;
                let button_style = crumb_style(style);
                for (index, (label, target)) in segments.iter().enumerate() {
                    if index > 0 {
                        ui.label(
                            RichText::new("/")
                                .size(style.row_text_size)
                                .color(style.breadcrumb_separator.to_egui()),
                        );
                    }
                    if ui.add(Button::new(label, &button_style)).clicked() {
                        clicked = Some(target.clone());
                    }
                }
            },
        );
    });
    clicked
}

/// Unity's search header: `Search:` followed by the scope buttons.
///
/// The scopes are a flat segmented control, the same shape as the Profiler
/// toolbar's segments: the four buttons sit edge to edge at the full height of
/// the header, only the selected/hovered one paints a fill (no boxes or
/// outlines), and a dark 1 px vertical rule separates neighbours. That makes
/// the row read as four clickable choices without boxing them in. When the
/// content pane is too narrow for all four (down to the 160 px minimum), the
/// row becomes one current-scope dropdown menu instead of clipping
/// `Selected folder` off the right edge.
fn scope_tabs(
    ui: &mut Ui,
    style: &ProjectStyle,
    search: &SearchSession,
    header: Rect,
    tabs: &[SearchScopeTab],
    id_salt: &str,
) -> Option<SearchScope> {
    let bar = Rect::from_min_size(
        pos2(header.left() + HEADER_LEFT_PAD, header.top()),
        vec2((header.width() - HEADER_LEFT_PAD).max(0.0), header.height()),
    );
    let tab_height = style.header_height;
    let divider_width = style.separator_width.max(1.0);

    // Measure first: the full segmented row needs room for the label, every
    // button's own text + padding, and one divider between neighbours. If it
    // does not fit, a single dropdown replaces it rather than clipping the
    // last scope(s) off.
    let full_width = scope_text_width(ui, style, SEARCH_LABEL)
        + SCOPE_LABEL_GAP
        + tabs
            .iter()
            .map(|tab| scope_text_width(ui, style, tab.label) + 2.0 * SCOPE_TAB_PAD)
            .sum::<f32>()
        + (tabs.len().saturating_sub(1)) as f32 * divider_width;
    if full_width + SCOPE_ROW_RIGHT_GUARD > bar.width() {
        return compact_scope_menu(ui, style, search, bar, tabs, id_salt);
    }

    let button_style = scope_button_style(style);

    let mut clicked = None;
    ui.scope_builder(UiBuilder::new().max_rect(bar), |ui| {
        ui.shrink_clip_rect(bar);
        ui.allocate_ui_with_layout(
            vec2(ui.available_width(), style.header_height),
            Layout::left_to_right(Align::Center),
            |ui| {
                // Profiler-style segments touch their rules: no gaps, no
                // rounded boxes. The label leads the row, then the buttons run
                // edge to edge with full-height 1 px dark dividers.
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.label(
                    RichText::new(SEARCH_LABEL)
                        .size(style.row_text_size)
                        .color(style.hint_text.to_egui()),
                );
                ui.add_space(SCOPE_LABEL_GAP);
                for (index, tab) in tabs.iter().enumerate() {
                    if index > 0 {
                        let (divider, _) =
                            ui.allocate_exact_size(vec2(divider_width, tab_height), Sense::hover());
                        ui.painter().rect_filled(
                            divider,
                            CornerRadius::ZERO,
                            style.scope_divider.to_egui(),
                        );
                    }
                    let selected = search.scope() == tab.scope;
                    let response = ui.add(
                        Button::new(tab.label, &button_style)
                            .selected(selected)
                            .id(ui.scope_id().with(id_salt).with(tab.label)),
                    );
                    let response = response.on_hover_text(tab.tooltip);
                    if response.clicked() {
                        clicked = Some(tab.scope);
                    }
                }
            },
        );
    });
    clicked
}

/// The shared face of a scope button / the compact current-scope dropdown:
/// flat like the Profiler toolbar's segments, with no outline or corner radius.
/// A button is transparent at rest, lifts to `control_hover` under the pointer
/// and uses `selected_bg` for the active scope.
fn scope_button_style(style: &ProjectStyle) -> ButtonStyle {
    ButtonStyle::new(TextStyle::sized(
        style.breadcrumb_text.to_egui(),
        style.row_text_size,
    ))
    .fills(
        egui::Color32::TRANSPARENT,
        style.control_hover.to_egui(),
        style.selected_bg.to_egui(),
    )
    .corner_radius(CornerRadius::ZERO)
    .height(style.header_height)
    .padding(vec2(SCOPE_TAB_PAD, 0.0))
}

/// Width of one scope-row text run in the panel's row font. Measured from the
/// same painter/font the labels use, so a style change cannot make the fit
/// decision lie about the row it is about to draw.
fn scope_text_width(ui: &Ui, style: &ProjectStyle, text: &str) -> f32 {
    ui.painter()
        .layout_no_wrap(
            text.to_owned(),
            FontId::proportional(style.row_text_size),
            style.breadcrumb_text.to_egui(),
        )
        .size()
        .x
}

/// Narrow-pane search header: one full-width dropdown reading
/// `Search: <current scope>` with the dropdown caret. Clicking it lists all
/// the scopes in `tabs`, so every range stays reachable even at the 160 px
/// content minimum where the segmented row would clip.
fn compact_scope_menu(
    ui: &mut Ui,
    style: &ProjectStyle,
    search: &SearchSession,
    bar: Rect,
    tabs: &[SearchScopeTab],
    id_salt: &str,
) -> Option<SearchScope> {
    let current = tabs
        .iter()
        .find(|tab| tab.scope == search.scope())
        .map_or_else(|| tabs.first().map_or("", |tab| tab.label), |tab| tab.label);
    let label = format!("{SEARCH_LABEL} {current}");
    let button_style = scope_button_style(style);
    let rect = Rect::from_min_size(bar.min, vec2(bar.width(), style.header_height));
    let mut clicked = None;
    let compact_id = format!("{id_salt}-scope-compact");
    let _ = menu::menu_button_at(
        ui,
        &MenuStyle::default(),
        Button::new(&label, &button_style)
            .caret()
            .tooltip("Search scope"),
        &compact_id,
        rect,
        |ui| {
            for tab in tabs {
                if menu::menu_item(ui, tab.label).clicked() {
                    clicked = Some(tab.scope);
                }
            }
        },
    );
    clicked
}

/// A centred empty-state message in the content body.
fn empty_state(ui: &mut Ui, style: &ProjectStyle, message: &str, hint: Option<&str>) {
    let hint_color = style.hint_text.to_egui();
    ui.allocate_ui_with_layout(ui.available_size(), Layout::top_down(Align::Center), |ui| {
        ui.add_space(ui.available_height() * 0.30);
        ui.label(
            RichText::new(message)
                .size(style.row_text_size + 1.0)
                .color(hint_color),
        );
        if let Some(hint) = hint {
            ui.add_space(2.0);
            ui.label(
                RichText::new(hint)
                    .size(style.row_text_size)
                    .color(hint_color),
            );
        }
    });
}

/// Split a path into its breadcrumb segments, root first: `(label, path)`.
///
/// Kept here (and tested) so the panel and tests agree on what a breadcrumb shows.
fn breadcrumb_segments(project_name: &str, active: Option<&RelPath>) -> Vec<(String, RelPath)> {
    let mut segments = vec![(project_name.to_owned(), RelPath::default())];
    if let Some(active) = active {
        let mut prefix = RelPath::default();
        for segment in active.as_str().split('/').filter(|part| !part.is_empty()) {
            prefix = prefix
                .child(segment)
                .expect("a segment of a canonical path is a name");
            segments.push((segment.to_owned(), prefix.clone()));
        }
    }
    segments
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panels::project::SearchSession;
    use kairos_editor_core::project::{NodeKind, ScanEntry};

    fn rel(path: &str) -> RelPath {
        RelPath::parse(path).expect("canonical test path")
    }

    fn entry(path: &str, kind: NodeKind) -> ScanEntry {
        ScanEntry {
            path: rel(path),
            kind,
        }
    }

    fn project() -> ProjectState {
        let mut project = ProjectState::at("D:/project");
        project.tree.assemble(
            &[
                entry("res", NodeKind::Folder),
                entry("res/models", NodeKind::Folder),
                entry("res/models/a.png", NodeKind::File),
                entry("res/b.md", NodeKind::File),
                entry("res/.hidden.png", NodeKind::File),
                entry("Library", NodeKind::Folder),
                entry("Library/Logs", NodeKind::Folder),
            ],
            &[String::from("Library")],
            false,
        );
        project
    }

    fn names(project: &ProjectState, ids: &[NodeId]) -> Vec<String> {
        ids.iter()
            .filter_map(|id| project.tree.node(*id))
            .map(|node| node.path.as_str().to_owned())
            .collect()
    }

    /// The scope tabs are Unity's wording in Unity's order; the labels are the
    /// contract the panel tests click by text.
    #[test]
    fn the_scope_tabs_are_unitys_four_in_order() {
        let labels: Vec<&str> = SCOPES.iter().map(|tab| tab.label).collect();
        assert_eq!(
            labels,
            vec!["All", "In Assets", "In Library", "Selected folder"]
        );
        let scopes: Vec<SearchScope> = SCOPES.iter().map(|tab| tab.scope).collect();
        assert_eq!(
            scopes,
            vec![
                SearchScope::All,
                SearchScope::Assets,
                SearchScope::Library,
                SearchScope::SelectedFolder
            ]
        );
    }

    #[test]
    fn breadcrumb_segments_start_at_the_project_and_follow_the_active_path() {
        assert_eq!(
            breadcrumb_segments("Kairos", None),
            vec![(String::from("Kairos"), RelPath::default())]
        );
        assert_eq!(
            breadcrumb_segments("Kairos", Some(&rel("res/models"))),
            vec![
                (String::from("Kairos"), RelPath::default()),
                (String::from("res"), rel("res")),
                (String::from("models"), rel("res/models")),
            ]
        );
    }

    /// The content list is cached: a repeated pass reuses it, while hidden
    /// visibility, the active directory and a changed search all invalidate it.
    /// `update` reports the reset so the grid scrolls back to the top.
    #[test]
    fn the_content_cache_invalidates_and_reports_the_scroll_reset() {
        let mut project = project();
        let mut search = SearchSession::default();
        let mut content = ContentState::new();

        let (items, reset) = content.update(&project, &search);
        assert!(reset, "the first pass builds the list");
        assert_eq!(names(&project, items), vec!["res", "Library"]);
        let (_, reset) = content.update(&project, &search);
        assert!(!reset, "an unchanged key reuses the cached list");

        project.view.active = Some(rel("res"));
        let (items, reset) = content.update(&project, &search);
        assert!(reset, "moving the active directory rebuilds");
        assert_eq!(
            names(&project, items),
            vec!["res/models", "res/b.md"],
            "the dot file stays hidden"
        );

        project.view.show_hidden = true;
        let (items, reset) = content.update(&project, &search);
        assert!(reset);
        assert_eq!(
            names(&project, items),
            vec!["res/models", "res/.hidden.png", "res/b.md"]
        );

        search.set_text("hidden");
        let (items, reset) = content.update(&project, &search);
        assert!(reset, "a query change switches to the search list");
        assert_eq!(names(&project, items), vec!["res/.hidden.png"]);

        search.set_text("logs");
        let (items, reset) = content.update(&project, &search);
        assert!(reset);
        assert!(
            names(&project, items).is_empty(),
            "In Assets excludes Library"
        );

        search.set_scope(SearchScope::Library);
        let (items, _) = content.update(&project, &search);
        assert_eq!(names(&project, items), vec!["Library/Logs"]);
    }
}
