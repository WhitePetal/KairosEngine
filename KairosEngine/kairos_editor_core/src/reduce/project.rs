//! Project navigation and directory scan coordination. Changes to disk are
//! visible only after a matching scan. The host reports filesystem outcomes
//! through the asset reducer, which remaps the browser before requesting it.
use super::assets::publish;
use crate::asset_database::AssetDatabase;
use std::collections::BTreeSet;

use crate::asset_libraries::{local_content_root, snapshot_has_file};
use crate::external_launchers::{
    BrowseTarget, ExternalLaunchersEffect, OpenFileRef, PendingAsk, ResolvedTarget,
    effective_launcher, key_for_path,
};
use crate::project::{
    CONTENT_ICON_MAX, CONTENT_ICON_MIN_GRID, FsOpId, FsOutcome, Node, OpenIntent, ProjectError,
    ProjectState, ProjectTree, ProjectView, RelPath, ScanReason, ScanState,
};
use crate::{AssetLibrariesEffect, EditorState, Effect, ProjectAction, ProjectEffect};

use super::external_launchers::enqueue_pending_ask;

pub(super) fn reduce(state: &mut EditorState, action: ProjectAction) -> Vec<Effect> {
    match action {
        ProjectAction::PolicyLoaded { policy } => {
            state.project.policy = policy;
            Vec::new()
        }
        ProjectAction::ScanRequested { reason, focus } => request_scan(
            &mut state.assets,
            &mut state.project,
            reason != ScanReason::ExternalChange,
            focus,
        ),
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
            {
                let tree = &project.tree;
                state
                    .assets
                    .tags
                    .index
                    .retain_files(|path| tree.find(path).is_some());
            }
            project.scan.running = false;
            project.scan.last_ms = elapsed_ms;
            project.scan.truncated = truncated;

            if project.pending_anchor.is_none() {
                project.pending_anchor = project
                    .view
                    .anchor
                    .clone()
                    .filter(|path| project.tree.find(path).is_none());
            }
            let ProjectState {
                tree, view, scan, ..
            } = project;
            let focus = scan
                .focus_after_scan
                .clone()
                .filter(|p| tree.find(p).is_some() && !view.selection.contains(p));
            settle(tree, view, scan);
            if let Some(focus) = focus {
                state.selection.commit(
                    project,
                    &state.assets.records,
                    project.view.clone(),
                    Some(&focus),
                );
            }

            // A clean scan clears a *scan* error only. A host failure (a rename
            // the OS refused) must survive the rescan its own completion asks
            // for, or the message flashes for two frames.
            project.error = match visible_error(&errors, report.skipped) {
                Some(error) => Some(error),
                None => project.error.take().filter(|error| !error.clears_on_scan),
            };
            let mut effects = Vec::new();
            let paths = state.assets.refresh.plan(
                &mut state.assets.records,
                &project.tree,
                truncated || !errors.is_empty() || report.skipped != 0,
            );
            if paths.is_empty() {
                publish(state, generation, Ok(vec![]));
            } else {
                effects.push(Effect::Project(ProjectEffect::LoadRecords {
                    root: project.root.clone(),
                    generation,
                    paths,
                }));
            }
            effects
        }
        ProjectAction::Select { paths, mode } => {
            let next = state
                .project
                .candidate(crate::project::SelectionGesture::Tree(&paths, mode));
            state.selection.commit(
                &mut state.project,
                &state.assets.records,
                next,
                paths.last(),
            );
            Vec::new()
        }
        ProjectAction::SelectContent { paths, mode } => {
            let next = state
                .project
                .candidate(crate::project::SelectionGesture::Content(&paths, mode));
            state.selection.commit(
                &mut state.project,
                &state.assets.records,
                next,
                paths.last(),
            );
            Vec::new()
        }
        ProjectAction::Ping { path } => {
            let project = &mut state.project;
            if path.is_root() || project.tree.find(&path).is_none() {
                return vec![];
            }
            let anchor = project.view.anchor.clone();
            project.locate(&path);
            project.view.anchor = anchor;
            project.ping_serial = project.ping_serial.wrapping_add(1);
            project.ping = Some((project.ping_serial, path));
            crate::reduce(
                state,
                crate::Action::Layout(crate::LayoutAction::FocusPanel {
                    panel: crate::PanelId("project"),
                }),
            )
        }
        ProjectAction::Locate { path } => {
            state.project.locate(&path);
            Vec::new()
        }
        ProjectAction::ToggleFolder { path } => {
            state.project.toggle_folder(&path);
            Vec::new()
        }
        ProjectAction::Navigate { path } => {
            let next = state
                .project
                .candidate(crate::project::SelectionGesture::Navigate(&path));
            state
                .selection
                .commit(&mut state.project, &state.assets.records, next, Some(&path));
            Vec::new()
        }
        ProjectAction::OpenRequested { path } => {
            // A request, not a completion: the app answers it with host work and
            // reports a failure back as `Failed`; an open of a path the tree no
            // longer has is dropped. The program comes from the external-
            // launchers slice, which is why the reducer (not the host) resolves
            // it: the same table drives the panel and the double-click.
            open_file_request(state, OpenFileRef::Project { path }, None)
        }
        ProjectAction::OpenWithRequested { path, target } => {
            // Open With is a file-row command. The panel only shows it for a
            // single file; the check here also rejects a stale folder/path.
            // Use the explicit one-time target as-is: no settings lookup, no
            // override, no fallback. This is what makes it "this time only".
            open_file_request(state, OpenFileRef::Project { path }, Some(target))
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
                target: BrowseTarget::OpenWith(OpenFileRef::Project { path }),
            })]
        }
        ProjectAction::SetShowHidden(show_hidden) => {
            state.project.view.show_hidden = show_hidden;
            Vec::new()
        }
        ProjectAction::SetIncludeLibraries(include_libraries) => {
            state.project.view.include_libraries = include_libraries;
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

/// Open one project or Asset Library file through the shared launcher policy.
///
/// `explicit` is the user's one-time target (Open With / picker completion);
/// `None` resolves the effective launcher for the file's family. A missing
/// path is dropped, a resolved `Ask` enters the chooser queue, and a chosen
/// host target becomes one effect. This is the single place both slices use,
/// so a library file and a project file cannot drift on launcher policy.
pub(crate) fn open_file_request(
    state: &mut EditorState,
    file: OpenFileRef,
    explicit: Option<ResolvedTarget>,
) -> Vec<Effect> {
    if !open_file_exists(state, &file) {
        return Vec::new();
    }
    let target = match explicit {
        Some(target) => target,
        None => {
            let key = key_for_path(&state.project.file_types, file.path());
            let effective =
                effective_launcher(&state.external_launchers, &state.project.file_types, key);
            // A missing user program falls back to sniffing, but the fallback
            // is never silent: the owning panel's status/notice carries the
            // same warning the launcher row shows.
            if let Some(warning) = &effective.warning {
                set_open_notice(state, &file, warning.clone());
            }
            effective.target
        }
    };
    open_ref_resolved(state, file, target)
}

/// Carry out an already-decided target for one file.
pub(crate) fn open_ref_resolved(
    state: &mut EditorState,
    file: OpenFileRef,
    target: ResolvedTarget,
) -> Vec<Effect> {
    match target {
        ResolvedTarget::Ask => {
            let key = key_for_path(&state.project.file_types, file.path());
            enqueue_pending_ask(state, PendingAsk { key, file });
            Vec::new()
        }
        ResolvedTarget::Internal(_) => {
            set_open_notice(
                state,
                &file,
                String::from("this file type has no internal view yet"),
            );
            Vec::new()
        }
        target => open_ref_effect(state, &file, target).into_iter().collect(),
    }
}

fn open_file_exists(state: &EditorState, file: &OpenFileRef) -> bool {
    match file {
        OpenFileRef::Project { path } => state
            .project
            .tree
            .get(path)
            .is_some_and(|node| !node.is_folder()),
        OpenFileRef::Library { library, path } => snapshot_has_file(state, *library, path),
    }
}

fn open_ref_effect(
    state: &EditorState,
    file: &OpenFileRef,
    target: ResolvedTarget,
) -> Option<Effect> {
    match file {
        OpenFileRef::Project { path } => Some(open_effect(state, path.clone(), target)),
        OpenFileRef::Library { library, path } => {
            if !snapshot_has_file(state, *library, path) {
                return None;
            }
            let content_root = local_content_root(state, *library)?;
            let intent = state
                .project
                .file_types
                .lookup(path.name())
                .map_or(OpenIntent::Open, |family| family.open_intent);
            Some(Effect::AssetLibraries(AssetLibrariesEffect::Open {
                content_root,
                path: path.clone(),
                target,
                intent,
            }))
        }
    }
}

fn set_open_notice(state: &mut EditorState, file: &OpenFileRef, message: String) {
    match file {
        OpenFileRef::Project { .. } => {
            state.project.error = Some(ProjectError::new(message));
        }
        OpenFileRef::Library { .. } => {
            state.asset_libraries.notice = Some(message);
        }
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
fn request_scan(
    db: &mut AssetDatabase,
    project: &mut ProjectState,
    full: bool,
    focus: Option<RelPath>,
) -> Vec<Effect> {
    project.scan.generation = project.scan.generation.wrapping_add(1);
    project.scan.running = true;
    db.tags.loading = true;
    db.refresh.begin_scan(&mut db.records, full);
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

// ---------------------------------------------------------------------------
// browser reconciliation
// ---------------------------------------------------------------------------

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
// file operations
// ---------------------------------------------------------------------------

/// Apply the result of one host operation.
pub(super) fn fs_completed(
    db: &mut AssetDatabase,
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
            // The next tree supplies new descendants and removes vanished ones.
            // Only affected paths need their surviving sidecars read again.
            db.refresh.invalidate(match &outcome {
                FsOutcome::Created(path) => vec![path.clone()],
                FsOutcome::Moved(pairs) => pairs
                    .iter()
                    .flat_map(|(old, new)| [old.clone(), new.clone()])
                    .collect(),
                FsOutcome::Trashed(paths) => paths.clone(),
            });
            request_scan(db, project, false, outcome.focus())
        }
        Err(message) => {
            project.error = Some(ProjectError::operation(message));
            // Rescan even on failure: a move of several entries can fail
            // halfway, and the tree must show what is actually on disk.
            request_scan(db, project, true, None)
        }
    }
}

fn rewrite_prefixes(view: &mut ProjectView, from: &RelPath, to: &RelPath) {
    fn remap_set(set: &mut BTreeSet<RelPath>, from: &RelPath, to: &RelPath) {
        if !set.iter().any(|path| path == from || path.is_under(from)) {
            return;
        }
        *set = set
            .iter()
            .map(|path| path.remapped(from, to).unwrap_or_else(|| path.clone()))
            .collect();
    }

    remap_set(&mut view.expanded, from, to);
    remap_set(&mut view.selection, from, to);
    if let Some(anchor) = &view.anchor
        && let Some(rewritten) = anchor.remapped(from, to)
    {
        view.anchor = Some(rewritten);
    }
    if let Some(active) = &view.active
        && let Some(rewritten) = active.remapped(from, to)
    {
        view.active = Some(rewritten);
    }
}
