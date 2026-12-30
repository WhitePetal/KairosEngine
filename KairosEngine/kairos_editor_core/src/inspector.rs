//! Project selection bindings. Locks retain durable asset identity, never a
//! scan-local NodeId. Sessions and bindings belong to this EditorState only.
use crate::project::{NodeKind, ProjectView, RelPath, TagPath, references::AssetKey};
use crate::{
    Action, EditorState, Effect, LayoutAction, LayoutState, PanelId, PanelInstanceId,
    ProjectAction, ProjectState, reduce as dispatch,
};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Target {
    path: RelPath,
    kind: NodeKind,
    asset: Option<AssetKey>,
}

#[derive(Debug)]
struct LockedSelection {
    revision: u64,
    targets: Vec<Target>,
}

#[derive(Debug, Default)]
pub struct InspectorState {
    locks: BTreeMap<PanelInstanceId, LockedSelection>,
    lock_revision: u64,
    selection_revision: u64,
    reveal_serial: u64,
    pub reveal: Option<(u64, RelPath)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Binding {
    pub id: PanelInstanceId,
    selection: u64,
    scan: u64,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InspectorAction {
    ToggleLock(Binding),
    Locate {
        binding: Binding,
        target: AssetKey,
    },
    SetTag {
        binding: Binding,
        tag: TagPath,
        attach: bool,
    },
}

impl InspectorState {
    pub fn taggable(project: &ProjectState, path: &RelPath) -> bool {
        project.tree.get(path).is_some_and(|n| !n.is_folder())
            && !project.file_types.is_companion(path.name())
            && !project.tree.is_under_system(path)
    }

    pub fn can_lock(&self, project: &ProjectState) -> bool {
        let index = &project.references;
        index.ready()
            && !project.view.selection.is_empty()
            && project.view.selection.iter().all(|path| index.valid(path))
    }

    pub fn locked(&self, id: PanelInstanceId) -> bool {
        self.locks.contains_key(&id)
    }

    pub fn binding(&self, id: PanelInstanceId, project: &ProjectState) -> Binding {
        let lock = self.locks.get(&id);
        Binding {
            id,
            locked: lock.is_some(),
            selection: lock.map_or(self.selection_revision, |lock| lock.revision),
            scan: project.scan.generation,
        }
    }

    pub(crate) fn retain_open(&mut self, layout: &LayoutState) {
        self.locks.retain(|id, _| layout.contains(*id));
    }

    pub(crate) fn commit(&mut self, project: &mut ProjectState, next: ProjectView) {
        if project.view.selection != next.selection || project.view.anchor != next.anchor {
            self.selection_revision = self.selection_revision.wrapping_add(1);
            self.reveal = None;
        }
        project.view = next;
    }

    pub(crate) fn moved(&mut self, pairs: &[(RelPath, RelPath)]) {
        for target in self
            .locks
            .values_mut()
            .flat_map(|lock| &mut lock.targets)
            .filter(|target| target.asset.is_none())
        {
            for (from, to) in pairs {
                if let Some(suffix) = target.path.strip_prefix(from) {
                    target.path = to.join(&suffix);
                    break;
                }
            }
        }
    }

    /// Invalid locked targets stay visible as conflicts. A new file occupying
    /// the old path never acquires an existing asset's lock.
    pub fn paths<'a>(
        &'a self,
        id: PanelInstanceId,
        project: &'a ProjectState,
    ) -> Vec<Result<&'a RelPath, String>> {
        let Some(targets) = self.locks.get(&id) else {
            return project.view.selection.iter().map(Ok).collect();
        };
        targets
            .targets
            .iter()
            .map(|target| {
                let path = &target.path;
                if let Some(key) = &target.asset {
                    return project
                        .references
                        .resolve(key)
                        .map_err(|e| format!("{path} · {} · {e}", key.guid));
                }
                match project.tree.get(path) {
                    Some(node)
                        if node.kind == target.kind
                            && project
                                .references
                                .facts(path)
                                .is_some_and(|f| f.asset.is_none()) =>
                    {
                        Ok(path)
                    }
                    _ => Err(format!("{path} · missing or replaced")),
                }
            })
            .collect()
    }
}

pub(crate) fn reduce(state: &mut EditorState, action: InspectorAction) -> Vec<Effect> {
    let binding = match &action {
        InspectorAction::ToggleLock(binding)
        | InspectorAction::Locate { binding, .. }
        | InspectorAction::SetTag { binding, .. } => *binding,
    };
    let id = binding.id;
    let project = &state.project;
    if id.kind != PanelId::INSPECTOR
        || !state.layout.contains(id)
        || state.inspector.binding(id, project) != binding
    {
        return vec![];
    }
    if matches!(action, InspectorAction::ToggleLock(_)) && binding.locked {
        state.inspector.locks.remove(&id);
        return vec![];
    }
    let index = &project.references;
    if !index.ready() {
        return vec![];
    }
    match action {
        InspectorAction::ToggleLock(_) => {
            let mut targets = Vec::new();
            for path in &project.view.selection {
                let (Some(node), Some(facts)) = (project.tree.get(path), index.facts(path)) else {
                    return vec![];
                };
                if !index.valid(path) {
                    return vec![];
                }
                targets.push(Target {
                    path: path.clone(),
                    kind: node.kind,
                    asset: facts.asset.clone(),
                });
            }
            if !targets.is_empty() {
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
        InspectorAction::Locate { target, .. } => {
            let Ok(path) = index.resolve(&target).cloned() else {
                return vec![];
            };
            state.inspector.reveal_serial = state.inspector.reveal_serial.wrapping_add(1);
            let serial = state.inspector.reveal_serial;
            state.inspector.reveal = Some((serial, path.clone()));
            dispatch(state, Action::Project(ProjectAction::Locate { path }));
            dispatch(
                state,
                Action::Layout(LayoutAction::FocusPanel {
                    panel: PanelId("project"),
                }),
            )
        }
        InspectorAction::SetTag { tag, attach, .. } => {
            let mut paths = Vec::new();
            for resolved in state.inspector.paths(id, project) {
                let Ok(path) = resolved else {
                    return vec![];
                };
                if !InspectorState::taggable(project, path) {
                    continue;
                }
                if !index.valid(path) {
                    return vec![];
                }
                paths.push(path.clone());
            }
            dispatch(
                state,
                Action::Project(ProjectAction::SetTagRequested { paths, tag, attach }),
            )
        }
    }
}
