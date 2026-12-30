//! Pointer-selection gestures shared by the Project panel and the embedded
//! Library Browser.
//!
//! Both surfaces present the same tree + content grid with the desktop
//! conventions: a plain click replaces, Ctrl/Cmd-click toggles, Shift-click
//! extends over the visible items, and a right-click selects an unselected row
//! before opening its menu. The panels differ only in where the result goes:
//! the Project panel emits one [`ProjectAction`], while the Library Browser
//! applies the same core gesture to its local projected `ProjectState`.

use egui::Modifiers;
use kairos_editor_core::ProjectAction;
use kairos_editor_core::project::{NodeId, ProjectState, RelPath, SelectMode};

use super::row_edit::Pane;

/// A fully resolved selection gesture: which pane's rules apply, the paths and
/// the mode the core's selection implementation expects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SelectGesture {
    pane: Pane,
    paths: Vec<RelPath>,
    mode: SelectMode,
}

impl SelectGesture {
    /// Wrap an already resolved selection (e.g. a keyboard move) for the same
    /// action/local-apply adapters pointer gestures use.
    pub(crate) fn from_paths(pane: Pane, paths: Vec<RelPath>, mode: SelectMode) -> Self {
        Self { pane, paths, mode }
    }

    /// The gesture for a click on a tree row.
    pub(crate) fn tree_click(project: &ProjectState, path: &RelPath, modifiers: Modifiers) -> Self {
        let (paths, mode) = if modifiers.shift {
            let anchor = project.view.anchor.clone().unwrap_or_else(|| path.clone());
            (vec![anchor, path.clone()], SelectMode::Range)
        } else if modifiers.ctrl || modifiers.command {
            (vec![path.clone()], SelectMode::Toggle)
        } else {
            (vec![path.clone()], SelectMode::Replace)
        };
        Self {
            pane: Pane::Tree,
            paths,
            mode,
        }
    }

    /// The gesture for a click on a content-grid/list cell or a search hit.
    pub(crate) fn content_click(
        project: &ProjectState,
        items: &[NodeId],
        path: &RelPath,
        modifiers: Modifiers,
    ) -> Self {
        let (paths, mode) = if modifiers.shift {
            let anchor = project.view.anchor.clone().unwrap_or_else(|| path.clone());
            (
                range_paths(project, items, &anchor, path),
                SelectMode::Replace,
            )
        } else if modifiers.ctrl || modifiers.command {
            (vec![path.clone()], SelectMode::Toggle)
        } else {
            (vec![path.clone()], SelectMode::Replace)
        };
        Self {
            pane: Pane::Content,
            paths,
            mode,
        }
    }

    /// A right-click selects its row unless that row is already part of the
    /// current selection. Callers open the menu after applying the gesture.
    pub(crate) fn secondary_click(
        project: &ProjectState,
        pane: Pane,
        path: &RelPath,
    ) -> Option<Self> {
        if project.view.selection.contains(path) {
            return None;
        }
        Some(Self {
            pane,
            paths: vec![path.clone()],
            mode: SelectMode::Replace,
        })
    }

    /// A click on the content pane's empty space clears the selection through
    /// the content rules, leaving `active` where it is.
    pub(crate) fn clear_content() -> Self {
        Self {
            pane: Pane::Content,
            paths: Vec::new(),
            mode: SelectMode::Replace,
        }
    }

    /// Emit the gesture as the Project panel's one persisted action.
    pub(crate) fn into_action(self) -> ProjectAction {
        match self.pane {
            Pane::Tree => ProjectAction::Select {
                paths: self.paths,
                mode: self.mode,
            },
            Pane::Content => ProjectAction::SelectContent {
                paths: self.paths,
                mode: self.mode,
            },
        }
    }

    /// Apply the exact same gesture to a local projected state (the Library
    /// Browser has no project reducer/outbox for its synthetic tree).
    pub(crate) fn apply(self, project: &mut ProjectState) {
        match self.pane {
            Pane::Tree => project.select(&self.paths, self.mode),
            Pane::Content => project.select_content(&self.paths, self.mode),
        }
    }
}

/// The visible interval from anchor to focus, inclusive. The last path
/// carries the primary selection even for a backward gesture. Falls back to just `focus` when the
/// anchor is not on screen (the tree selected another folder's item).
pub(crate) fn range_paths(
    project: &ProjectState,
    items: &[NodeId],
    anchor: &RelPath,
    focus: &RelPath,
) -> Vec<RelPath> {
    let position = |path: &RelPath| {
        items.iter().position(|id| {
            project
                .tree
                .node(*id)
                .is_some_and(|node| &node.path == path)
        })
    };
    match (position(anchor), position(focus)) {
        (Some(from), Some(to)) => {
            let (low, high) = if from <= to { (from, to) } else { (to, from) };
            let mut paths: Vec<_> = items[low..=high]
                .iter()
                .filter_map(|id| project.tree.node(*id).map(|node| node.path.clone()))
                .collect();
            if from > to {
                paths.reverse();
            }
            paths
        }
        _ => vec![focus.clone()],
    }
}

/// The paths a selection-scoped menu command targets: the whole selection
/// when the clicked row is part of it, otherwise only the clicked row.
pub(crate) fn selection_targets(project: &ProjectState, path: &RelPath) -> Vec<RelPath> {
    if project.view.selection.contains(path) {
        project.view.selection.iter().cloned().collect()
    } else {
        vec![path.clone()]
    }
}

/// The folder the content pane is currently showing: its active directory, or
/// the root when there is none (the same fallback the content cache uses).
pub(crate) fn active_directory(project: &ProjectState) -> RelPath {
    let directory = project
        .view
        .active
        .as_ref()
        .and_then(|path| project.tree.find(path))
        .unwrap_or_else(|| project.tree.root());
    project
        .tree
        .node(directory)
        .map(|node| node.path.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kairos_editor_core::project::{NodeKind, ScanEntry};

    fn rel(path: &str) -> RelPath {
        RelPath::parse(path).unwrap()
    }

    fn project() -> ProjectState {
        let mut project = ProjectState::at("/project");
        project.tree.assemble(
            &[
                ScanEntry {
                    path: rel("res"),
                    kind: NodeKind::Folder,
                },
                ScanEntry {
                    path: rel("res/a.png"),
                    kind: NodeKind::File,
                },
                ScanEntry {
                    path: rel("res/b.png"),
                    kind: NodeKind::File,
                },
            ],
            &[],
            false,
        );
        project
    }

    #[test]
    fn tree_clicks_map_to_replace_toggle_and_range() {
        let project = project();
        let path = rel("res");
        let plain = SelectGesture::tree_click(&project, &path, Modifiers::NONE);
        assert_eq!(plain.pane, Pane::Tree);
        assert_eq!(plain.mode, SelectMode::Replace);
        assert_eq!(plain.paths, vec![path.clone()]);

        let toggled = SelectGesture::tree_click(&project, &path, Modifiers::CTRL);
        assert_eq!(toggled.mode, SelectMode::Toggle);

        let ranged = SelectGesture::tree_click(&project, &path, Modifiers::SHIFT);
        assert_eq!(ranged.mode, SelectMode::Range);
        assert_eq!(ranged.paths, vec![path.clone(), path]);
    }

    #[test]
    fn a_content_shift_click_expands_over_the_visible_cells() {
        let mut project = project();
        let second_items = project
            .tree
            .children(project.tree.find(&rel("res")).unwrap());
        let a = rel("res/a.png");
        let b = rel("res/b.png");
        project.view.anchor = Some(a.clone());
        let gesture = SelectGesture::content_click(&project, second_items, &b, Modifiers::SHIFT);
        assert_eq!(gesture.mode, SelectMode::Replace);
        assert_eq!(gesture.paths, vec![a, b]);
    }

    #[test]
    fn a_right_click_leaves_an_existing_selection_alone() {
        let mut project = project();
        let path = rel("res");
        project.select(std::slice::from_ref(&path), SelectMode::Replace);
        assert!(SelectGesture::secondary_click(&project, Pane::Tree, &path).is_none());
        let other = rel("res/a.png");
        let gesture = SelectGesture::secondary_click(&project, Pane::Content, &other)
            .expect("an unselected row is selected before its menu opens");
        assert_eq!(gesture.mode, SelectMode::Replace);
        assert_eq!(gesture.paths, vec![other]);
    }
}
