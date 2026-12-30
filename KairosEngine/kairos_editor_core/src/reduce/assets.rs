//! Coordinate publication and host completions with their editor consumers.
use crate::asset_database::AssetAction;
use crate::asset_database::{self, Workspace, operations::*, tags::*};
use crate::project::{FsOutcome, ProjectError, RelPath};
use crate::{AssetLibrariesState, EditorState, Effect, ProjectState};
fn workspace(project: &mut ProjectState) -> Workspace<'_> {
    Workspace {
        root: &project.root,
        name: &project.name,
        tree: &project.tree,
        file_types: project.file_types,
        error: &mut project.error,
    }
}
pub(super) fn publish(
    state: &mut EditorState,
    generation: u64,
    result: Result<asset_database::Updates, String>,
) {
    let db = &mut state.assets;
    if !db.records.loading {
        return;
    }
    db.refresh
        .publish(&mut db.records, &mut db.tags, generation, result);
    db.tags.loading = false;
    db.tags.ready = db.records.ready();
    if let Some(error) = &db.records.error {
        state.project.error = Some(ProjectError::from_scan(error.clone()));
    }
    if let Some(rows) = db
        .records
        .merge_origins(&state.asset_libraries.imported_assets, |id| {
            state
                .asset_libraries
                .library(id)
                .and_then(|row| row.snapshot.as_ref())
                .filter(|snapshot| snapshot.manifest.id == id)
                .map(|snapshot| snapshot.manifest.name.as_str())
        })
    {
        state.asset_libraries.imported_assets.replace(rows);
    }
    state.selection.reconcile(&mut state.project, &db.records);
}

pub(super) fn reduce(state: &mut EditorState, action: AssetAction) -> Vec<Effect> {
    match action {
        AssetAction::RecordsChanged(paths) => {
            state.assets.refresh.invalidate(paths);
            vec![]
        }
        AssetAction::RecordsLoaded { generation, result } => {
            let project = &mut state.project;
            if generation == project.scan.generation && !project.scan.running {
                publish(state, generation, result);
            }
            vec![]
        }
        AssetAction::SetTagRequested { paths, tag, attach } => set_tag_requested(
            &mut workspace(&mut state.project),
            &mut state.assets,
            paths,
            tag,
            attach,
        ),
        AssetAction::TagWriteCompleted {
            generation,
            updates,
            error,
        } => tag_write_completed(
            &mut workspace(&mut state.project),
            &mut state.assets,
            generation,
            updates,
            error,
        ),
        AssetAction::CreateRequested { parent, name, kind } => create_requested(
            &mut workspace(&mut state.project),
            &mut state.assets.operations,
            parent,
            &name,
            kind,
        ),
        AssetAction::RenameRequested { path, name } => rename_requested(
            &mut workspace(&mut state.project),
            &mut state.assets.operations,
            path,
            &name,
        ),
        AssetAction::MoveRequested { paths, target } => move_requested(
            &mut workspace(&mut state.project),
            &mut state.assets.operations,
            &paths,
            target,
        ),
        AssetAction::DeleteRequested { paths } => delete_requested(
            &state.assets.records,
            &mut workspace(&mut state.project),
            &mut state.assets.operations,
            &paths,
        ),
        AssetAction::FsCompleted { op, result } => {
            if let Ok(outcome) = &result {
                state.selection.moved(outcome.moved_pairs());
                state.inspector.moved(outcome.moved_pairs());
                rewrite_imported_locations(&mut state.asset_libraries, outcome);
            }
            super::project::fs_completed(&mut state.assets, &mut state.project, op, result)
        }
    }
}
/// Keep the Project panel's imported-asset rows aligned with a successful
/// rename/move/delete. The Library origin itself lives in the asset's `.meta`;
/// this only updates the in-memory path cache used to replace the duplicate
/// Library hit and draw its badge.
fn rewrite_imported_locations(libraries: &mut AssetLibrariesState, outcome: &FsOutcome) {
    match outcome {
        FsOutcome::Moved(pairs) => {
            libraries.imported_assets.edit(|rows| {
                for location in rows {
                    let Ok(path) = RelPath::parse(&location.path) else {
                        continue;
                    };
                    for (from, to) in pairs {
                        if let Some(remapped) = path.remapped(from, to) {
                            location.path = remapped.as_str().to_owned();
                            break;
                        }
                    }
                }
            });
        }
        FsOutcome::Trashed(paths) => {
            libraries.imported_assets.edit(|rows| {
                rows.retain(|location| {
                    let Ok(path) = RelPath::parse(&location.path) else {
                        return true;
                    };
                    !paths
                        .iter()
                        .any(|trashed| &path == trashed || path.is_under(trashed))
                })
            });
        }
        FsOutcome::Created(_) => {}
    }
}
