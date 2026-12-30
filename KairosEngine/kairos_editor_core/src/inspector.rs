//! Each Inspector follows global selection or keeps its own snapshot.
use crate::asset_database::AssetAction;
use crate::asset_database::AssetIdentity;
use crate::project::{RelPath, TagPath};
use crate::selection::Target;
use crate::{
    Action, EditorState, Effect, LayoutState, PanelId, PanelInstanceId, ProjectAction,
    reduce as dispatch,
};
use std::collections::BTreeMap;

#[derive(Debug)]
struct LockedSelection {
    revision: u64,
    targets: Vec<Target>,
}

#[derive(Debug, Default)]
pub struct InspectorState {
    locks: BTreeMap<PanelInstanceId, LockedSelection>,
    lock_revision: u64,
    epochs: BTreeMap<PanelInstanceId, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Binding {
    pub id: PanelInstanceId,
    selection: u64,
    epoch: u64,
    scan: u64,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InspectorAction {
    ToggleLock(Binding),
    CheckForUpdates(Binding),
    Locate {
        binding: Binding,
        target: AssetIdentity,
    },
    SetTag {
        binding: Binding,
        tag: TagPath,
        attach: bool,
    },
}

impl InspectorState {
    pub fn locked(&self, id: PanelInstanceId) -> bool {
        self.locks.contains_key(&id)
    }

    pub fn binding(&self, id: PanelInstanceId, state: &EditorState) -> Binding {
        let lock = self.locks.get(&id);
        Binding {
            id,
            locked: lock.is_some(),
            selection: lock.map_or(state.selection.revision(), |lock| lock.revision),
            epoch: self.epochs.get(&id).copied().unwrap_or_default(),
            scan: state.project.scan.generation,
        }
    }

    pub(crate) fn retain_open(&mut self, layout: &LayoutState) {
        self.epochs.retain(|id, _| layout.contains(*id));
        self.locks.retain(|id, _| layout.contains(*id));
    }

    pub(crate) fn moved(&mut self, pairs: &[(RelPath, RelPath)]) {
        for t in self.locks.values_mut().flat_map(|lock| &mut lock.targets) {
            t.moved(pairs);
        }
    }

    pub fn paths<'a>(
        &'a self,
        id: PanelInstanceId,
        state: &'a EditorState,
    ) -> Vec<Result<&'a RelPath, String>> {
        let records = &state.assets.records;
        if let Some(lock) = self.locks.get(&id) {
            return lock
                .targets
                .iter()
                .map(|t| t.resolve(&state.project.tree, records))
                .collect();
        }
        state
            .selection
            .targets()
            .iter()
            .map(|t| {
                if records.ready() && records.incomplete_scan {
                    t.resolve(&state.project.tree, records)
                } else {
                    Ok(&t.path)
                }
            })
            .collect()
    }
}

pub(crate) fn reduce(state: &mut EditorState, action: InspectorAction) -> Vec<Effect> {
    let binding = match &action {
        InspectorAction::CheckForUpdates(binding)
        | InspectorAction::ToggleLock(binding)
        | InspectorAction::Locate { binding, .. }
        | InspectorAction::SetTag { binding, .. } => *binding,
    };
    let id = binding.id;
    if id.kind != PanelId::INSPECTOR
        || !state.layout.contains(id)
        || state.inspector.binding(id, state) != binding
    {
        return vec![];
    }
    if matches!(action, InspectorAction::ToggleLock(_)) && binding.locked {
        state.inspector.locks.remove(&id);
        state
            .inspector
            .epochs
            .insert(id, state.inspector.lock_revision);
        return vec![];
    }
    let index = &state.assets.records;
    if !index.ready() {
        return vec![];
    }
    match action {
        InspectorAction::ToggleLock(_) => {
            if state.selection.all_resolved(&state.project.tree, index) {
                let targets = state.selection.targets().to_vec();
                state.inspector.lock_revision = state.inspector.lock_revision.wrapping_add(1);
                state.inspector.locks.insert(
                    id,
                    LockedSelection {
                        revision: state.inspector.lock_revision,
                        targets,
                    },
                );
            }
            vec![]
        }
        InspectorAction::CheckForUpdates(_) => {
            let targets = state.inspector.paths(id, state);
            let [Ok(path)] = targets.as_slice() else {
                return vec![];
            };
            if !index.valid(path) {
                return vec![];
            }
            let Some(origin) = state.asset_libraries.provenance_for_path(path.as_str()) else {
                return vec![];
            };
            dispatch(
                state,
                Action::AssetLibraries(crate::AssetLibrariesAction::CheckAssetUpdatesRequested {
                    library: origin.library,
                    entry: origin.entry,
                }),
            )
        }
        InspectorAction::Locate { target, .. } => {
            let Ok(path) = index.resolve(&target).cloned() else {
                return vec![];
            };
            dispatch(state, Action::Project(ProjectAction::Ping { path }))
        }
        InspectorAction::SetTag { tag, attach, .. } => {
            let Ok(paths) = state
                .inspector
                .paths(id, state)
                .into_iter()
                .map(|path| path.cloned())
                .collect::<Result<Vec<_>, _>>()
            else {
                return vec![];
            };
            dispatch(
                state,
                Action::Assets(AssetAction::SetTagRequested { paths, tag, attach }),
            )
        }
    }
}
