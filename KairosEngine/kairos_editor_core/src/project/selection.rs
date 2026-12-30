//! Selection and navigation gestures over a [`ProjectState`].
//!
//! The project reducer is the production caller. A panel that keeps a local,
//! projected [`ProjectState`] — the embedded Library Browser does — calls the
//! same methods instead of reimplementing what click, Shift-click, Ctrl-click,
//! expansion and navigation mean. This keeps one rule for the anchor, visible
//! range, `active` and the "a tree click follows the pick, a content click
//! does not" distinction.

use super::{Node, ProjectState, RelPath, SelectMode};

impl ProjectState {
    /// Apply one of the three desktop selection gestures from the tree.
    ///
    /// Every gesture leaves [`super::ProjectView::anchor`] pointing at the row
    /// it was made from: a plain click re-anchors on that row, a toggle
    /// re-anchors on the row it kept, and a range keeps the anchor it was given
    /// so a second Shift+click still extends from the same row. The single-path
    /// Replace (and a Range's focus) is also what moves the content pane's
    /// active directory — see [`Self::select_content`] for the gesture that
    /// must not.
    pub fn select(&mut self, paths: &[RelPath], mode: SelectMode) {
        self.view = self.candidate(SelectionGesture::Tree(paths, mode));
    }

    /// Apply a selection gesture from the content pane (grid/list or search
    /// results): [`Self::select`]'s rules with `active` left untouched.
    ///
    /// The content pane's order is not the tree's row order, so a Shift range
    /// is expanded by the panel over its own visible cells and arrives as a
    /// `Replace`. A `Range` that still reaches the reducer is handled as a
    /// `Replace` too instead of reaching for tree rows: the caller is the one
    /// authority on what is visible where it is drawing. Either way, clicking
    /// content never navigates — the search scope `SelectedFolder` reads
    /// `active` and must not drift when the user picks a hit.
    pub fn select_content(&mut self, paths: &[RelPath], mode: SelectMode) {
        self.view = self.candidate(SelectionGesture::Content(paths, mode));
    }

    /// Toggle a folder's expansion; a file or missing path is a no-op.
    pub fn toggle_folder(&mut self, path: &RelPath) {
        let is_folder = self.tree.get(path).is_some_and(Node::is_folder);
        if is_folder && !self.view.expanded.remove(path) {
            self.view.expanded.insert(path.clone());
        }
    }

    pub fn navigate(&mut self, path: &RelPath) {
        self.view = self.candidate(SelectionGesture::Navigate(path));
    }

    /// Compute the whole gesture without mutating the committed selection,
    /// anchor or expanded folders. The project tree remains borrowed.
    pub fn candidate(&self, gesture: SelectionGesture<'_>) -> super::ProjectView {
        let mut next = SelectionPlan {
            tree: &self.tree,
            file_types: self.file_types,
            view: self.view.clone(),
        };
        match gesture {
            SelectionGesture::Tree(paths, mode) => next.select_with(paths, mode, true),
            SelectionGesture::Content(paths, mode) => next.select_with(
                paths,
                match mode {
                    SelectMode::Range => SelectMode::Replace,
                    other => other,
                },
                false,
            ),
            SelectionGesture::Navigate(path) => next.navigate(path),
        }
        next.view
    }

    /// Bring `path` into view in both panes without changing the selection.
    ///
    /// Every ancestor folder is expanded so the tree can show the row, and the
    /// content pane shows `path`'s containing folder — the parent for both files
    /// and folders, so a selected folder stays visible as the selected cell in
    /// its containing folder instead of being opened. When `path` is selected,
    /// the anchor follows it so later range gestures continue from the revealed
    /// entry. A path not in the tree is ignored.
    pub fn locate(&mut self, path: &RelPath) {
        let Some(path) = self.tree.get(path).map(|node| node.path.clone()) else {
            return;
        };
        let Some(parent) = path.parent() else {
            return;
        };
        let mut cursor = Some(parent.clone());
        while let Some(ancestor) = cursor {
            if ancestor.is_root() {
                break;
            }
            if self.tree.get(&ancestor).is_some_and(Node::is_folder) {
                self.view.expanded.insert(ancestor.clone());
            }
            cursor = ancestor.parent();
        }
        self.view.active = Some(parent);
        if self.view.selection.contains(&path) {
            self.view.anchor = Some(path);
        }
    }

    /// The entry a "locate selection" gesture should frame: the anchor while it
    /// is still selected and present in the tree, else the first surviving
    /// selected path. Used by search dismissal and Frame Selected so both
    /// surfaces pick the same target.
    pub fn locate_target(&self) -> Option<RelPath> {
        self.view
            .anchor
            .as_ref()
            .filter(|path| self.view.selection.contains(*path) && self.tree.find(path).is_some())
            .cloned()
            .or_else(|| {
                self.view
                    .selection
                    .iter()
                    .find(|path| self.tree.find(path).is_some())
                    .cloned()
            })
    }
}

pub enum SelectionGesture<'a> {
    Tree(&'a [RelPath], SelectMode),
    Content(&'a [RelPath], SelectMode),
    Navigate(&'a RelPath),
}

struct SelectionPlan<'a> {
    tree: &'a super::ProjectTree,
    file_types: super::FileTypeRegistry,
    view: super::ProjectView,
}
impl SelectionPlan<'_> {
    /// Make `path` the active directory, select it, and expand it and its
    /// ancestors. A file, or a path that is not in the tree, is ignored.
    pub fn navigate(&mut self, path: &RelPath) {
        if self.tree.get(path).is_some_and(Node::is_folder) {
            // Navigating into a folder shows its contents, so the path itself
            // is expanded too; its ancestors are expanded so the row is
            // actually visible. The root is the window, not a row, and never
            // belongs in `expanded` (the same rule `settle` keeps).
            let mut cursor = Some(path.clone());
            while let Some(ancestor) = cursor {
                if ancestor.is_root() {
                    break;
                }
                if self.tree.get(&ancestor).is_some_and(Node::is_folder) {
                    self.view.expanded.insert(ancestor.clone());
                }
                cursor = ancestor.parent();
            }
            self.view.active = Some(path.clone());
            self.view.selection.clear();
            self.view.selection.insert(path.clone());
            self.view.anchor = Some(path.clone());
        }
    }

    /// The shared selection rules; `move_active` is what separates a tree
    /// click (which makes the content pane follow the pick) from a content-pane
    /// click (which leaves it where it is).
    fn select_with(&mut self, paths: &[RelPath], mode: SelectMode, move_active: bool) {
        match mode {
            SelectMode::Replace => {
                // A multi-path Replace (Ctrl+A) is a selection gesture, not a
                // click: it keeps the anchor it already has while that row is
                // still part of the new selection, so Shift+click still
                // extends from where the user last clicked.
                let previous_anchor = self.view.anchor.clone();
                self.view.selection.clear();
                let mut last = None;
                for path in paths {
                    if self.tree.find(path).is_some() {
                        self.view.selection.insert(path.clone());
                        last = Some(path.clone());
                    }
                }
                let selection_len = self.view.selection.len();
                let first_selected = self.view.selection.iter().next().cloned();
                self.view.anchor = match (selection_len, last.clone()) {
                    (1, Some(only)) => Some(only),
                    _ => previous_anchor
                        .filter(|anchor| self.view.selection.contains(anchor))
                        .or(first_selected),
                };
                // Unity's browsing rule: the content pane follows what was
                // picked last (a folder shows itself, a file shows its
                // parent). A multi-path Replace (Ctrl+A) is a selection
                // gesture, not a navigation: it leaves the content pane where
                // it was. Content-pane gestures never navigate at all
                // (`move_active == false`).
                if move_active
                    && self.view.selection.len() == 1
                    && let Some(directory) =
                        last.as_ref().and_then(|path| self.tree.content_dir(path))
                {
                    self.view.active = Some(directory);
                }
            }
            SelectMode::Toggle => {
                // Extending a selection must not move the content pane: the
                // user is building a set, not navigating.
                let mut last = None;
                for path in paths {
                    if self.tree.find(path).is_none() {
                        continue;
                    }
                    if !self.view.selection.remove(path) {
                        self.view.selection.insert(path.clone());
                    }
                    last = Some(path.clone());
                }
                // Anchoring on a row the toggle just removed would leave the
                // next Shift+click anchored nowhere: fall back to the
                // surviving anchor, then to the first selected row.
                self.view.anchor = last
                    .filter(|path| self.view.selection.contains(path))
                    .or_else(|| {
                        self.view
                            .anchor
                            .clone()
                            .filter(|path| self.view.selection.contains(path))
                    })
                    .or_else(|| self.view.selection.iter().next().cloned());
            }
            SelectMode::Range => {
                // `paths` is exactly [anchor, focus]. The interval is over the
                // rows the user can see, which is why the row order lives in
                // core.
                let Some(anchor) = paths.first() else {
                    return;
                };
                let focus = paths.get(1).unwrap_or(anchor);
                let rows = self.tree.visible_rows(&self.view, &self.file_types);
                let mut from = None;
                let mut to = None;
                for (index, id) in rows.iter().enumerate() {
                    let Some(node) = self.tree.node(*id) else {
                        continue;
                    };
                    if &node.path == anchor {
                        from = Some(index);
                    }
                    if &node.path == focus {
                        to = Some(index);
                    }
                }
                // A focus that is not on screen is stale UI input (its row
                // changed between the click and the action): leave the
                // selection alone.
                let Some(to) = to else {
                    return;
                };
                // The anchor can be hidden without being gone: the user
                // collapsed the folder it lived in. The gesture is still a
                // selection, so it selects the clicked row and re-anchors
                // there instead of doing nothing at all.
                let Some(from) = from else {
                    self.select_with(
                        std::slice::from_ref(focus),
                        SelectMode::Replace,
                        move_active,
                    );
                    return;
                };
                let (low, high) = if from <= to { (from, to) } else { (to, from) };
                self.view.selection.clear();
                for id in &rows[low..=high] {
                    if let Some(node) = self.tree.node(*id) {
                        self.view.selection.insert(node.path.clone());
                    }
                }
                // A range extends from its anchor and does not move it:
                // repeated Shift+clicks keep growing from the same row.
                self.view.anchor = Some(anchor.clone());
                if move_active && let Some(directory) = self.tree.content_dir(focus) {
                    self.view.active = Some(directory);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{NodeKind, ScanEntry};

    fn rel(path: &str) -> RelPath {
        RelPath::parse(path).unwrap()
    }

    fn project() -> ProjectState {
        let mut project = ProjectState::at("D:/project");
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
    fn locate_target_prefers_the_live_anchor_then_the_first_surviving_selection() {
        let mut project = project();
        let a = rel("res/a.png");
        let b = rel("res/b.png");
        project.view.selection.insert(a.clone());
        project.view.selection.insert(b.clone());
        project.view.anchor = Some(a.clone());
        assert_eq!(project.locate_target(), Some(a.clone()));

        project.view.selection.remove(&a);
        assert_eq!(project.locate_target(), Some(b));

        project.view.selection.clear();
        project.view.anchor = Some(rel("res/gone.png"));
        assert_eq!(project.locate_target(), None);
    }
}
