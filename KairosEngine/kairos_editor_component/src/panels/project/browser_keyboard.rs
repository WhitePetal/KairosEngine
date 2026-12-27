//! Keyboard navigation shared by ProjectPanel and Library Browser.
//!
//! The tree and content binders produce the same typed intent vocabulary for
//! both surfaces. Panels adapt the intents to their state store: ProjectPanel
//! emits `ProjectAction`s, while the Library Browser applies selection/navigation
//! to its local projected `ProjectState` and emits Library edit actions.

use egui::{Key, Ui};
use kairos_editor_core::project::{NodeId, ProjectState, RelPath, SelectMode};

use super::selection::range_paths;
use super::{Pane, SearchSession};

/// One selection gesture resolved by the keyboard binder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SelectionIntent {
    pub(crate) pane: Pane,
    pub(crate) paths: Vec<RelPath>,
    pub(crate) mode: SelectMode,
}

/// The row F2 asks the panel to rename.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RenameIntent {
    pub(crate) path: RelPath,
    pub(crate) pane: Pane,
}

/// Keyboard commands one pass produced. Adapters destructure every field so
/// adding a command cannot silently go unhandled on one surface.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct BrowserKeyOutcome {
    pub(crate) selection: Option<SelectionIntent>,
    pub(crate) toggle_folder: Option<RelPath>,
    pub(crate) navigate: Option<RelPath>,
    pub(crate) open_file: Option<RelPath>,
    pub(crate) rename: Option<RenameIntent>,
    pub(crate) delete: Option<Vec<RelPath>>,
}

/// The entry F2 renames: the selection anchor when it is still selected, else
/// the first surviving selected path.
pub(crate) fn rename_target(project: &ProjectState) -> Option<RelPath> {
    if let Some(anchor) = project.view.anchor.as_ref()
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

/// Keyboard navigation over the visible tree rows (Unity's bindings).
///
/// Arrows move the anchor through `row_ids`; Shift+Arrow selects a range from
/// the anchor; Left collapses/selects parent; Right expands/enters first child;
/// Enter navigates a folder or opens a file; F2/Delete/Ctrl+A/Escape are commands.
pub(crate) fn tree_keyboard(
    ui: &Ui,
    project: &ProjectState,
    row_ids: &[NodeId],
    search: &mut SearchSession,
) -> BrowserKeyOutcome {
    let tree = &project.tree;
    let view = &project.view;
    let visible = |path: &RelPath| {
        row_ids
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
            row_ids
                .iter()
                .position(|id| tree.node(*id).is_some_and(|node| &node.path == path))
        })
        .unwrap_or(0);
    let selected = current.as_ref().and_then(|path| tree.get(path));
    let last_index = row_ids.len().saturating_sub(1);

    let mut outcome = BrowserKeyOutcome::default();
    let mut next: Option<RelPath> = None;
    let mut extend = false;
    ui.input(|input| {
        let command = input.modifiers.command || input.modifiers.ctrl;
        if command && input.key_pressed(Key::A) {
            let paths: Vec<RelPath> = row_ids
                .iter()
                .filter_map(|id| tree.node(*id))
                .map(|node| node.path.clone())
                .collect();
            if !paths.is_empty() {
                outcome.selection = Some(SelectionIntent {
                    pane: Pane::Tree,
                    paths,
                    mode: SelectMode::Replace,
                });
            }
        } else if input.key_pressed(Key::F2) {
            if let Some(path) = rename_target(project) {
                outcome.rename = Some(RenameIntent {
                    path,
                    pane: Pane::Tree,
                });
            }
        } else if input.key_pressed(Key::Delete) {
            if !view.selection.is_empty() {
                outcome.delete = Some(view.selection.iter().cloned().collect());
            }
        } else if input.key_pressed(Key::Escape) {
            if !view.selection.is_empty() {
                outcome.selection = Some(SelectionIntent {
                    pane: Pane::Tree,
                    paths: Vec::new(),
                    mode: SelectMode::Replace,
                });
            }
        } else if input.key_pressed(Key::ArrowDown) {
            next = row_ids
                .get((index + 1).min(last_index))
                .and_then(|id| tree.node(*id))
                .map(|node| node.path.clone());
            extend = input.modifiers.shift;
        } else if input.key_pressed(Key::ArrowUp) {
            next = row_ids
                .get(index.saturating_sub(1))
                .and_then(|id| tree.node(*id))
                .map(|node| node.path.clone());
            extend = input.modifiers.shift;
        } else if input.key_pressed(Key::Home) {
            next = row_ids
                .first()
                .and_then(|id| tree.node(*id))
                .map(|node| node.path.clone());
            extend = input.modifiers.shift;
        } else if input.key_pressed(Key::End) {
            next = row_ids
                .last()
                .and_then(|id| tree.node(*id))
                .map(|node| node.path.clone());
            extend = input.modifiers.shift;
        } else if input.key_pressed(Key::ArrowLeft) {
            if let Some(node) = selected {
                if node.is_folder() && view.expanded.contains(&node.path) {
                    outcome.toggle_folder = Some(node.path.clone());
                } else if let Some(parent) = node.path.parent() {
                    outcome.selection = Some(SelectionIntent {
                        pane: Pane::Tree,
                        paths: vec![parent],
                        mode: SelectMode::Replace,
                    });
                }
            }
        } else if input.key_pressed(Key::ArrowRight) {
            if let Some(node) = selected
                && node.is_folder()
            {
                if !view.expanded.contains(&node.path) {
                    outcome.toggle_folder = Some(node.path.clone());
                } else if let Some(parent) = tree.find(&node.path) {
                    next = row_ids.iter().find_map(|id| {
                        let child = tree.node(*id)?;
                        (child.parent == Some(parent)).then(|| child.path.clone())
                    });
                }
            }
        } else if input.key_pressed(Key::Enter) {
            if let Some(node) = selected {
                if node.is_folder() {
                    search.close_for_navigation();
                    outcome.navigate = Some(node.path.clone());
                } else {
                    outcome.open_file = Some(node.path.clone());
                }
            }
        }
    });

    if let Some(path) = next {
        let (paths, mode) = if extend {
            let anchor = view.anchor.clone().unwrap_or_else(|| path.clone());
            (vec![anchor, path.clone()], SelectMode::Range)
        } else {
            (vec![path.clone()], SelectMode::Replace)
        };
        outcome.selection = Some(SelectionIntent {
            pane: Pane::Tree,
            paths,
            mode,
        });
        search.reveal_now(path);
    }
    outcome
}

/// Keyboard navigation over the content grid/list and search results.
///
/// Arrows move by `columns`; Shift extends over visible content order; Home/End
/// jump; Enter opens; F2/Delete/Ctrl+A/Escape are commands.
pub(crate) fn content_keyboard(
    ui: &Ui,
    project: &ProjectState,
    items: &[NodeId],
    columns: usize,
    search: &mut SearchSession,
) -> BrowserKeyOutcome {
    let mut outcome = BrowserKeyOutcome::default();
    if items.is_empty() {
        if ui.input(|input| input.key_pressed(Key::Escape)) && !project.view.selection.is_empty() {
            outcome.selection = Some(SelectionIntent {
                pane: Pane::Content,
                paths: Vec::new(),
                mode: SelectMode::Replace,
            });
        }
        return outcome;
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
            outcome.selection = Some(SelectionIntent {
                pane: Pane::Content,
                paths,
                mode: SelectMode::Replace,
            });
        } else if input.key_pressed(Key::F2) {
            if let Some(path) = rename_target(project) {
                outcome.rename = Some(RenameIntent {
                    path,
                    pane: Pane::Content,
                });
            }
        } else if input.key_pressed(Key::Delete) {
            if !view.selection.is_empty() {
                outcome.delete = Some(view.selection.iter().cloned().collect());
            }
        } else if input.key_pressed(Key::Escape) {
            if !view.selection.is_empty() {
                outcome.selection = Some(SelectionIntent {
                    pane: Pane::Content,
                    paths: Vec::new(),
                    mode: SelectMode::Replace,
                });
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
                        search.close_for_navigation();
                        outcome.navigate = Some(node.path.clone());
                    } else {
                        outcome.open_file = Some(node.path.clone());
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
        outcome.selection = Some(SelectionIntent {
            pane: Pane::Content,
            paths,
            mode,
        });
        search.reveal_now(path);
    }
    outcome
}
