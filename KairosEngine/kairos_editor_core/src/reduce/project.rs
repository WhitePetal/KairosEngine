//! Project slice reducer: the request/completion protocol around scanning, the
//! view intents over the tree, and the file-operation protocol.
//!
//! The reducer never walks the file system and never renames a file. It assigns
//! the next generation to a scan or the next [`FsOpId`] to a file operation, marks
//! the work requested, and returns the host work; the app answers either with
//! [`ProjectAction::Scanned`] or [`ProjectAction::FsCompleted`] and this is where
//! the answer becomes state.
//!
//! Two rules keep a slow or duplicated answer from corrupting the tree:
//!
//! * a completion is accepted only while a scan is running **and** its
//!   generation is the current one — a stale result says nothing about the tree
//!   a newer request will produce, and a duplicate delivery of the current one
//!   is not news either;
//! * nothing here is optimistic. A rename or a create does not edit the tree;
//!   it asks for host work and lets the follow-up scan answer. Editing the tree
//!   in place would race the watcher for no benefit, since a rescan is cheap.
//!
//! Every mutation request runs the same entry checks before it becomes host
//! work: the [`FileName`] rules, sibling collisions, moving a folder into its
//! own subtree, and de-duplicating a selection that names both a folder and
//! something inside it. A failed check is a visible error
//! ([`ProjectState::error`]) and **no** effect — the file system is never asked
//! to do something the editor already knows is wrong.

use std::collections::BTreeSet;

use crate::external_launchers::{
    BrowseTarget, ExternalLaunchersEffect, PendingAsk, ResolvedTarget, effective_launcher,
    key_for_path,
};
use crate::project::{
    CONTENT_ICON_MAX, CONTENT_ICON_MIN_GRID, CreateKind, FileName, FsOp, FsOpId, FsOpKind,
    FsOutcome, MovePlan, MoveRefusal, Node, OpenIntent, ProjectError, ProjectState, ProjectTree,
    ProjectView, RelPath, ScanReason, ScanState, SelectMode, plan_move,
};
use crate::{EditorState, Effect, ProjectAction, ProjectEffect};

use super::external_launchers::enqueue_pending_ask;

pub(super) fn reduce(state: &mut EditorState, action: ProjectAction) -> Vec<Effect> {
    match action {
        ProjectAction::PolicyLoaded { policy } => {
            state.project.policy = policy;
            Vec::new()
        }
        ProjectAction::ScanRequested { reason, focus } => {
            request_scan(&mut state.project, reason, focus)
        }
        ProjectAction::Scanned {
            generation,
            entries,
            truncated,
            elapsed_ms,
            library_nodes: _,
            errors,
        } => {
            let project = &mut state.project;
            if !project.scan.running || generation != project.scan.generation {
                // Either an older scan finishing late (it says nothing about the
                // tree the newer request will produce) or a duplicate completion
                // for a scan this reducer already answered. Both are dropped
                // whole, never merged.
                return Vec::new();
            }

            let report = project
                .tree
                .assemble(&entries, &project.policy.system_dirs, truncated);
            project.scan.running = false;
            project.scan.last_ms = elapsed_ms;
            project.scan.truncated = truncated;

            let ProjectState {
                tree, view, scan, ..
            } = project;
            settle(tree, view, scan);

            // A clean scan clears a *scan* error only. A host failure (a rename
            // the OS refused) must survive the rescan its own completion asks
            // for, or the message flashes for two frames.
            project.error = match visible_error(&errors, report.skipped) {
                Some(error) => Some(error),
                None => project.error.take().filter(|error| !error.clears_on_scan),
            };
            Vec::new()
        }
        ProjectAction::Select { paths, mode } => {
            select(&mut state.project, &paths, mode);
            Vec::new()
        }
        ProjectAction::SelectContent { paths, mode } => {
            select_content(&mut state.project, &paths, mode);
            Vec::new()
        }
        ProjectAction::ToggleFolder { path } => {
            let project = &mut state.project;
            // Only a folder has a triangle to hit; a file arriving here is stale
            // UI input, not intent, and leaves the view untouched.
            let is_folder = project.tree.get(&path).is_some_and(Node::is_folder);
            if is_folder && !project.view.expanded.remove(&path) {
                project.view.expanded.insert(path);
            }
            Vec::new()
        }
        ProjectAction::Navigate { path } => {
            let project = &mut state.project;
            if project.tree.get(&path).is_some_and(Node::is_folder) {
                // Navigating into a folder shows its contents, so the path
                // itself is expanded too; its ancestors are expanded so the row
                // is actually visible. The root is the window, not a row, and
                // never belongs in `expanded` (the same rule `settle` keeps).
                let mut cursor = Some(path.clone());
                while let Some(ancestor) = cursor {
                    if ancestor.is_root() {
                        break;
                    }
                    if project.tree.get(&ancestor).is_some_and(Node::is_folder) {
                        project.view.expanded.insert(ancestor.clone());
                    }
                    cursor = ancestor.parent();
                }
                project.view.active = Some(path.clone());
                project.view.selection.clear();
                project.view.selection.insert(path.clone());
                project.view.anchor = Some(path);
            }
            Vec::new()
        }
        ProjectAction::OpenRequested { path } => {
            // A request, not a completion: the app answers it with host work and
            // reports a failure back as `Failed`; an open of a path the tree no
            // longer has is dropped. The program comes from the external-
            // launchers slice, which is why the reducer (not the host) resolves
            // it: the same table drives the panel and the double-click.
            if state.project.tree.find(&path).is_none() {
                return Vec::new();
            }
            let key = key_for_path(&state.project.file_types, &path);
            let effective =
                effective_launcher(&state.external_launchers, &state.project.file_types, key);
            // A missing user program falls back to sniffing, but the fallback
            // is never silent: the Project status bar (the panel that was
            // double-clicked) carries the same warning the launcher row shows.
            if let Some(warning) = &effective.warning {
                state.project.error = Some(ProjectError::new(warning.clone()));
            }
            open_resolved(state, path, effective.target)
        }
        ProjectAction::OpenWithRequested { path, target } => {
            // Open With is a file-row command. The panel only shows it for a
            // single file; the check here also rejects a stale folder/path.
            if !state
                .project
                .tree
                .get(&path)
                .is_some_and(|node| !node.is_folder())
            {
                return Vec::new();
            }
            // Use the explicit one-time target as-is: no settings lookup, no
            // override, no fallback. This is what makes it "this time only".
            open_resolved(state, path, target)
        }
        ProjectAction::OpenWithBrowseRequested { path } => {
            if !state
                .project
                .tree
                .get(&path)
                .is_some_and(|node| !node.is_folder())
            {
                return Vec::new();
            }
            vec![Effect::ExternalLaunchers(ExternalLaunchersEffect::Browse {
                target: BrowseTarget::OpenWith(path),
            })]
        }
        ProjectAction::SetShowHidden(show_hidden) => {
            state.project.view.show_hidden = show_hidden;
            Vec::new()
        }
        ProjectAction::CollapseAll => {
            // Rows are what the toolbar collapses: the active directory and the
            // selection are the user's place in the project and survive.
            state.project.view.expanded.clear();
            Vec::new()
        }
        ProjectAction::SetTreeSplit(tree_split) => {
            // NaN fails every comparison, so it would slip through `clamp` and
            // poison the splitter on every frame; a degenerate drag is not
            // intent. The range is the documented one (D1).
            if !tree_split.is_nan() {
                state.project.view.tree_split = tree_split.clamp(0.15, 0.6);
            }
            Vec::new()
        }
        ProjectAction::SetContentIconSize(icon_size) => {
            // Same NaN guard as `SetTreeSplit`: NaN fails every comparison and
            // would survive `clamp`, leaving the content grid with a size that
            // can never be laid out. Everything at or below zero snaps to the
            // list value; a positive size below the grid minimum snaps up to
            // the minimum, and the top is clamped to the maximum. There is no
            // gap between the list and the grid: only exactly `<= 0.0` is the
            // list, which is what makes the slider's left end a definite mode.
            if !icon_size.is_nan() {
                state.project.view.content_icon_size = if icon_size <= 0.0 {
                    0.0
                } else {
                    icon_size.clamp(CONTENT_ICON_MIN_GRID, CONTENT_ICON_MAX)
                };
            }
            Vec::new()
        }
        ProjectAction::Failed { message } => {
            state.project.error = Some(ProjectError::new(message));
            Vec::new()
        }
        ProjectAction::CreateRequested { parent, name, kind } => {
            create_requested(&mut state.project, parent, &name, kind)
        }
        ProjectAction::RenameRequested { path, name } => {
            rename_requested(&mut state.project, path, &name)
        }
        ProjectAction::MoveRequested { paths, target } => {
            move_requested(&mut state.project, &paths, target)
        }
        ProjectAction::DeleteRequested { paths } => delete_requested(&mut state.project, &paths),
        ProjectAction::FsCompleted { op, result } => fs_completed(&mut state.project, op, result),
        ProjectAction::RevealRequested { path } => {
            let project = &state.project;
            if project.tree.find(&path).is_none() {
                return Vec::new();
            }
            vec![Effect::Project(ProjectEffect::Reveal {
                root: project.root.clone(),
                path,
            })]
        }
        ProjectAction::DragOutRequested {
            paths,
            preview_icon,
        } => {
            let project = &state.project;
            // Only entries the current tree still has can be handed to another
            // application: a panel snapshot from before a rescan must not turn
            // a vanished (or reused) path into a drag payload. The root is the
            // project's, never a path the panel supplied.
            let paths: Vec<RelPath> = paths
                .into_iter()
                .filter(|path| project.tree.get(path).is_some())
                .collect();
            if paths.is_empty() {
                return Vec::new();
            }
            vec![Effect::Project(ProjectEffect::DragOut {
                root: project.root.clone(),
                paths,
                preview_icon,
            })]
        }
    }
}

/// Carry out an already-decided open target, without resolving settings.
///
/// Both the normal Open path (after [`effective_launcher`]) and Open With
/// (after the user picked one candidate) end here. Callers have checked that
/// `path` is in the tree. Ask joins the chooser queue; Internal has no view yet.
fn open_resolved(state: &mut EditorState, path: RelPath, target: ResolvedTarget) -> Vec<Effect> {
    match target {
        ResolvedTarget::Ask => {
            let key = key_for_path(&state.project.file_types, &path);
            enqueue_pending_ask(state, PendingAsk { key, path });
            Vec::new()
        }
        ResolvedTarget::Internal(_) => {
            state.project.error =
                Some(ProjectError::new("this file type has no internal view yet"));
            Vec::new()
        }
        target => vec![open_effect(state, path, target)],
    }
}

/// Build the host work for an open that has already chosen its target.
///
/// The file family is the only place that decides whether the target receives
/// the file as a document or imports it (a source family is importer input).
/// Centralising the effect here keeps every entry path — Open, Open With and
/// the chooser — on that same decision.
pub(super) fn open_effect(state: &EditorState, path: RelPath, target: ResolvedTarget) -> Effect {
    let intent = state
        .project
        .file_types
        .lookup(path.name())
        .map_or(OpenIntent::Open, |family| family.open_intent);
    Effect::Project(ProjectEffect::Open {
        root: state.project.root.clone(),
        path,
        target,
        intent,
    })
}

// ---------------------------------------------------------------------------
// scan protocol
// ---------------------------------------------------------------------------

/// Ask for a walk: assign the generation, mark it running, remember what to
/// reveal, and return the host work.
///
/// The reason is not part of the effect (the walk is identical); it exists so
/// the app's action log says *why* a scan happened, and so a future lazy scan
/// can branch on it.
fn request_scan(
    project: &mut ProjectState,
    _reason: ScanReason,
    focus: Option<RelPath>,
) -> Vec<Effect> {
    project.scan.generation = project.scan.generation.wrapping_add(1);
    project.scan.running = true;
    // `None` keeps a reveal that is still pending: a watcher rescan must not
    // cancel the path a rename just asked to show. The completion that lands on
    // it reveals the path and clears it.
    if focus.is_some() {
        project.scan.focus_after_scan = focus;
    }
    vec![Effect::Project(ProjectEffect::Scan {
        root: project.root.clone(),
        policy: project.policy.clone(),
        generation: project.scan.generation,
    })]
}

/// Bring the view intent back in line with the new tree.
///
/// A path that vanished (renamed outside the editor, deleted by another tool)
/// cannot stay expanded or selected; the active directory falls back to its
/// nearest surviving ancestor rather than resetting to the root, so a renamed
/// directory does not throw the breadcrumb back to the project.
fn settle(tree: &ProjectTree, view: &mut ProjectView, scan: &mut ScanState) {
    // The root is always shown: its children are the first rows, so it never
    // belongs in `expanded` (a persisted view may still carry it).
    view.expanded
        .retain(|path| !path.is_root() && tree.get(path).is_some_and(Node::is_folder));
    view.selection.retain(|path| tree.find(path).is_some());
    // The anchor is a row of the selection, so it follows the same pruning. A
    // deleted or externally renamed anchor falls back to what is still selected:
    // the next Shift+click has to extend from a row that exists.
    if view
        .anchor
        .as_ref()
        .is_some_and(|anchor| !view.selection.contains(anchor))
    {
        view.anchor = view.selection.iter().next().cloned();
    }

    if let Some(active) = view.active.clone()
        && tree.find(&active).is_none()
    {
        view.active = nearest_folder(tree, &active);
    }

    // A rename/create asked for its result to be revealed. The path can be gone
    // again (a failed operation, a watcher race): revealing nothing is correct,
    // and the pending request is cleared either way so it cannot fire later
    // against an unrelated tree.
    if let Some(focus) = scan.focus_after_scan.take()
        && tree.find(&focus).is_some()
    {
        let mut cursor = focus.parent();
        while let Some(path) = cursor {
            if path.is_root() {
                break;
            }
            if tree.get(&path).is_some_and(Node::is_folder) {
                view.expanded.insert(path.clone());
            }
            cursor = path.parent();
        }
        // The reveal must not eat a selection the gesture already rewrote. A
        // rename/move remaps the selection before the scan lands, so the focused
        // path is part of it and a multi-entry move stays multi-selected; only a
        // create (whose row cannot have been selected yet) replaces the selection.
        if !view.selection.contains(&focus) {
            view.selection.clear();
            view.selection.insert(focus.clone());
        }
        view.anchor = Some(focus.clone());
        view.active = focus.parent();
    }
}

/// The nearest directory at or above `path` that still exists. The root always
/// does, so this never returns `None`.
fn nearest_folder(tree: &ProjectTree, path: &RelPath) -> Option<RelPath> {
    let mut cursor = Some(path.clone());
    while let Some(path) = cursor {
        if tree.get(&path).is_some_and(Node::is_folder) {
            return Some(path);
        }
        cursor = path.parent();
    }
    Some(RelPath::default())
}

/// The scan's visible failure, if it had one.
///
/// Both halves matter: a directory the walk could not read, and entries that
/// were dropped (a lossy-name collision, a parent that is not in the snapshot).
/// The message is one line because the status bar has one line.
fn visible_error(errors: &[String], skipped: usize) -> Option<ProjectError> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(first) = errors.first() {
        if errors.len() == 1 {
            parts.push(format!("unreadable directory: {first}"));
        } else {
            parts.push(format!(
                "{} unreadable directories (first: {first})",
                errors.len()
            ));
        }
    }
    if skipped > 0 {
        parts.push(format!("{skipped} scan entries skipped"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(ProjectError::from_scan(parts.join("; ")))
    }
}

// ---------------------------------------------------------------------------
// selection
// ---------------------------------------------------------------------------

/// Apply one of the three desktop selection gestures from the tree.
///
/// Every gesture leaves [`ProjectView::anchor`] pointing at the row it was made
/// from: a plain click re-anchors on that row, a toggle re-anchors on the row it
/// kept, and a range keeps the anchor it was given so a second Shift+click still
/// extends from the same row. The single-path Replace (and a Range's focus) is
/// also what moves the content pane's active directory — see
/// [`select_content`] for the gesture that must not.
fn select(project: &mut ProjectState, paths: &[RelPath], mode: SelectMode) {
    select_with(project, paths, mode, true);
}

/// Apply a selection gesture from the content pane (grid/list or search
/// results): [`select`]'s rules with `active` left untouched.
///
/// The content pane's order is not the tree's row order, so a Shift range is
/// expanded by the panel over its own visible cells and arrives as a `Replace`.
/// A `Range` that still names the reducer is handled as a `Replace` too instead
/// of reaching for tree rows: the caller is the one authority on what is
/// visible where it is drawing. Either way, clicking content never navigates —
/// the search scope `SelectedFolder` reads `active` and must not drift when the
/// user picks a hit.
fn select_content(project: &mut ProjectState, paths: &[RelPath], mode: SelectMode) {
    let mode = match mode {
        SelectMode::Range => SelectMode::Replace,
        mode => mode,
    };
    select_with(project, paths, mode, false);
}

/// The shared selection rules; `move_active` is what separates a tree click
/// (which makes the content pane follow the pick) from a content-pane click
/// (which leaves it where it is).
fn select_with(project: &mut ProjectState, paths: &[RelPath], mode: SelectMode, move_active: bool) {
    match mode {
        SelectMode::Replace => {
            // A multi-path Replace (Ctrl+A) is a selection gesture, not a click:
            // it keeps the anchor it already has while that row is still part of
            // the new selection, so Shift+click still extends from where the
            // user last clicked.
            let previous_anchor = project.view.anchor.clone();
            project.view.selection.clear();
            let mut last = None;
            for path in paths {
                if project.tree.find(path).is_some() {
                    project.view.selection.insert(path.clone());
                    last = Some(path.clone());
                }
            }
            let selection_len = project.view.selection.len();
            let first_selected = project.view.selection.iter().next().cloned();
            project.view.anchor = match (selection_len, last.clone()) {
                (1, Some(only)) => Some(only),
                _ => previous_anchor
                    .filter(|anchor| project.view.selection.contains(anchor))
                    .or(first_selected),
            };
            // Unity's browsing rule: the content pane follows what was picked
            // last (a folder shows itself, a file shows its parent). A
            // multi-path Replace (Ctrl+A) is a selection gesture, not a
            // navigation: it leaves the content pane where it was. Content-pane
            // gestures never navigate at all (`move_active == false`).
            if move_active
                && project.view.selection.len() == 1
                && let Some(directory) = last
                    .as_ref()
                    .and_then(|path| project.tree.content_dir(path))
            {
                project.view.active = Some(directory);
            }
        }
        SelectMode::Toggle => {
            // Extending a selection must not move the content pane: the user is
            // building a set, not navigating.
            let mut last = None;
            for path in paths {
                if project.tree.find(path).is_none() {
                    continue;
                }
                if !project.view.selection.remove(path) {
                    project.view.selection.insert(path.clone());
                }
                last = Some(path.clone());
            }
            // Anchoring on a row the toggle just removed would leave the next
            // Shift+click anchored nowhere: fall back to the surviving anchor,
            // then to the first selected row.
            project.view.anchor = last
                .filter(|path| project.view.selection.contains(path))
                .or_else(|| {
                    project
                        .view
                        .anchor
                        .clone()
                        .filter(|path| project.view.selection.contains(path))
                })
                .or_else(|| project.view.selection.iter().next().cloned());
        }
        SelectMode::Range => {
            // `paths` is exactly [anchor, focus]. The interval is over the rows
            // the user can see, which is why the row order lives in core.
            let Some(anchor) = paths.first() else {
                return;
            };
            let focus = paths.get(1).unwrap_or(anchor);
            let rows = project
                .tree
                .visible_rows(&project.view, &project.file_types);
            let mut from = None;
            let mut to = None;
            for (index, id) in rows.iter().enumerate() {
                let Some(node) = project.tree.node(*id) else {
                    continue;
                };
                if &node.path == anchor {
                    from = Some(index);
                }
                if &node.path == focus {
                    to = Some(index);
                }
            }
            // A focus that is not on screen is stale UI input (its row changed
            // between the click and the action): leave the selection alone.
            let Some(to) = to else {
                return;
            };
            // The anchor can be hidden without being gone: the user collapsed
            // the folder it lived in. The gesture is still a selection, so it
            // selects the clicked row and re-anchors there instead of doing
            // nothing at all.
            let Some(from) = from else {
                select_with(
                    project,
                    std::slice::from_ref(focus),
                    SelectMode::Replace,
                    move_active,
                );
                return;
            };
            let (low, high) = if from <= to { (from, to) } else { (to, from) };
            project.view.selection.clear();
            for id in &rows[low..=high] {
                if let Some(node) = project.tree.node(*id) {
                    project.view.selection.insert(node.path.clone());
                }
            }
            // A range extends from its anchor and does not move it: repeated
            // Shift+clicks keep growing from the same row.
            project.view.anchor = Some(anchor.clone());
            if move_active && let Some(directory) = project.tree.content_dir(focus) {
                project.view.active = Some(directory);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// file operations
// ---------------------------------------------------------------------------

/// Remember one host failure and change nothing else.
fn fail(project: &mut ProjectState, message: impl Into<String>) -> Vec<Effect> {
    project.error = Some(ProjectError::new(message));
    Vec::new()
}

/// Turn a validated operation into host work.
fn push_fs(project: &mut ProjectState, kind: FsOpKind) -> Vec<Effect> {
    let id = project.next_fs_op;
    project.next_fs_op = id.next();
    vec![Effect::Project(ProjectEffect::Fs(FsOp {
        id,
        root: project.root.clone(),
        companions: project.file_types.companion_extensions().collect(),
        kind,
    }))]
}

/// The label the error messages use for a directory: the project name for the
/// root, the relative path otherwise.
fn directory_label(project: &ProjectState, directory: &RelPath) -> String {
    if directory.is_root() {
        project.name.clone()
    } else {
        directory.to_string()
    }
}

fn create_requested(
    project: &mut ProjectState,
    parent: RelPath,
    name: &str,
    kind: CreateKind,
) -> Vec<Effect> {
    // Stale UI input (the panel's active directory vanished) is dropped, not
    // reported: it is not intent the user can act on.
    if !project.tree.get(&parent).is_some_and(Node::is_folder) {
        return Vec::new();
    }
    let name = match FileName::for_create(name, kind) {
        Ok(name) => name,
        Err(error) => return fail(project, error.message()),
    };
    if project.tree.has_sister(&parent, name.as_str(), None) {
        return fail(
            project,
            format!(
                "\"{name}\" already exists in {}",
                directory_label(project, &parent)
            ),
        );
    }
    push_fs(project, FsOpKind::Create { parent, name, kind })
}

fn rename_requested(project: &mut ProjectState, path: RelPath, name: &str) -> Vec<Effect> {
    let Some(node) = project.tree.get(&path) else {
        return Vec::new();
    };
    // The root is the window, not a row: it has no sister set and no row to
    // edit, so a rename of it is stale input rather than intent.
    if path.is_root() {
        return Vec::new();
    }
    let name = match FileName::parse(name) {
        Ok(name) => name,
        Err(error) => return fail(project, error.message()),
    };
    if name.as_str() == node.name() {
        // Renaming to the name it already has is a no-op, not an error: the
        // inline editor is pre-filled, so Enter on an untouched name lands here.
        return Vec::new();
    }
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    // Case-only renames are allowed: `Node::name` is excluded from the sister
    // set, so `READ.png` -> `read.png` is not a collision with itself.
    if project
        .tree
        .has_sister(&parent, name.as_str(), Some(node.name()))
    {
        return fail(
            project,
            format!(
                "\"{name}\" already exists in {}",
                directory_label(project, &parent)
            ),
        );
    }
    push_fs(project, FsOpKind::Rename { from: path, name })
}

fn move_requested(project: &mut ProjectState, paths: &[RelPath], target: RelPath) -> Vec<Effect> {
    match plan_move(&project.tree, paths, &target) {
        MovePlan::Ready(plan) => push_fs(project, FsOpKind::Move(plan)),
        MovePlan::NoChange => Vec::new(),
        MovePlan::Refused(MoveRefusal::IntoItself(path)) => fail(
            project,
            format!("\"{}\" cannot be moved into itself", path.name()),
        ),
        MovePlan::Refused(MoveRefusal::NameTaken(path)) => fail(
            project,
            format!(
                "\"{}\" already exists in {}",
                path.name(),
                directory_label(project, &target)
            ),
        ),
    }
}

/// Ask the host to move the selection to the recycle bin.
///
/// By the time this runs the panel has already asked the user (D5's
/// confirmation), so there is nothing left to validate beyond what the tree can
/// answer: which of the named paths are still there, and which of them are
/// already inside another one. The file system — not this function — is the
/// only thing that knows whether the platform's trash works, so its failure
/// comes back through [`ProjectAction::FsCompleted`] as a visible error.
fn delete_requested(project: &mut ProjectState, paths: &[RelPath]) -> Vec<Effect> {
    // The root is the project itself: deleting it would leave the panel with no
    // project to show. It is not a row, so this is stale input rather than
    // intent, and is dropped like a path the tree no longer has.
    let paths: Vec<RelPath> = paths
        .iter()
        .filter(|path| !path.is_root())
        .cloned()
        .collect();
    let selected = project.tree.top_level_paths(&paths);
    if selected.is_empty() {
        return Vec::new();
    }
    push_fs(project, FsOpKind::Trash { paths: selected })
}

/// Apply the result of one host operation.
fn fs_completed(
    project: &mut ProjectState,
    op: FsOpId,
    result: Result<FsOutcome, String>,
) -> Vec<Effect> {
    let _ = op;
    match result {
        Ok(outcome) => {
            // A successful host operation is the only thing that clears a host
            // error; a clean scan must not (its completion always follows).
            project.error = None;
            for (from, to) in outcome.moved_pairs() {
                rewrite_prefixes(&mut project.view, from, to);
            }
            request_scan(project, ScanReason::Manual, outcome.focus())
        }
        Err(message) => {
            project.error = Some(ProjectError::operation(message));
            // Rescan even on failure: a move of several entries can fail
            // halfway, and the tree must show what is actually on disk.
            request_scan(project, ScanReason::Manual, None)
        }
    }
}

/// Rewrite the view's prefixes after a rename so a renamed folder stays
/// expanded and its selection survives.
///
/// Without this the follow-up scan prunes the old paths and the folder the user
/// just renamed collapses — the "renaming a directory should not throw away
/// where you were" half of the M3 acceptance.
fn rewrite_prefixes(view: &mut ProjectView, from: &RelPath, to: &RelPath) {
    fn remap(path: &RelPath, from: &RelPath, to: &RelPath) -> Option<RelPath> {
        if path == from {
            return Some(to.clone());
        }
        if path.is_under(from) {
            let suffix = path
                .strip_prefix(from)
                .expect("a path under `from` has a suffix");
            return Some(to.join(&suffix));
        }
        None
    }

    fn remap_set(set: &mut BTreeSet<RelPath>, from: &RelPath, to: &RelPath) {
        if !set.iter().any(|path| path == from || path.is_under(from)) {
            return;
        }
        *set = set
            .iter()
            .map(|path| remap(path, from, to).unwrap_or_else(|| path.clone()))
            .collect();
    }

    remap_set(&mut view.expanded, from, to);
    remap_set(&mut view.selection, from, to);
    if let Some(anchor) = &view.anchor
        && let Some(rewritten) = remap(anchor, from, to)
    {
        view.anchor = Some(rewritten);
    }
    if let Some(active) = &view.active
        && let Some(rewritten) = remap(active, from, to)
    {
        view.active = Some(rewritten);
    }
}
