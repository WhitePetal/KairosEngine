//! The editor's committed selection. A Project row is a projection of a target,
//! never a durable identifier. The range anchor belongs to the browser.
use crate::asset_database::{AssetIdentity, Records};
use crate::project::{NodeKind, ProjectState, ProjectTree, ProjectView, RelPath};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identity {
    Asset(AssetIdentity),
    File,
    Folder,
    /// The tree has arrived but the record worker has not answered yet.
    PendingFile,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub path: RelPath,
    pub identity: Identity,
}

impl Target {
    fn at(path: &RelPath, tree: &ProjectTree, records: &Records) -> Option<Self> {
        let identity = match tree.get(path)?.kind {
            NodeKind::Folder => Identity::Folder,
            NodeKind::File if records.identity_pending(path) => Identity::PendingFile,
            NodeKind::File => records
                .facts(path)?
                .asset
                .clone()
                .map_or(Identity::File, Identity::Asset),
        };
        Some(Self {
            path: path.clone(),
            identity,
        })
    }

    fn refreshed(&self, tree: &ProjectTree, records: &Records) -> Option<Self> {
        if self.identity == Identity::PendingFile {
            return Self::at(&self.path, tree, records);
        }
        match self.resolve(tree, records) {
            Ok(path) => Some(Self {
                path: path.clone(),
                identity: self.identity.clone(),
            }),
            Err(_)
                if records.incomplete_scan
                    || records.identity_pending(&self.path)
                    || self.matches_row(tree, records) =>
            {
                Some(self.clone())
            }
            Err(_) => None,
        }
    }

    pub(crate) fn resolve<'a>(
        &'a self,
        tree: &ProjectTree,
        records: &'a Records,
    ) -> Result<&'a RelPath, String> {
        let path = &self.path;
        if let Identity::Asset(key) = &self.identity {
            return records
                .resolve(key)
                .map_err(|e| format!("{path} · {} · {e}", key.guid));
        }
        if self.matches_row(tree, records) {
            Ok(path)
        } else {
            Err(format!("{path} · missing or replaced"))
        }
    }

    fn matches_row(&self, tree: &ProjectTree, records: &Records) -> bool {
        let Some(node) = tree.get(&self.path) else {
            return false;
        };
        let asset = records
            .facts(&self.path)
            .and_then(|facts| facts.asset.as_ref());
        match &self.identity {
            Identity::Asset(key) => asset == Some(key),
            Identity::File => !node.is_folder() && asset.is_none(),
            Identity::Folder => node.is_folder(),
            Identity::PendingFile => !node.is_folder(),
        }
    }

    pub(crate) fn moved(&mut self, pairs: &[(RelPath, RelPath)]) -> bool {
        for (from, to) in pairs {
            if let Some(path) = self.path.remapped(from, to) {
                self.path = path;
                return true;
            }
        }
        false
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    #[default]
    Project,
    Command,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionAction {
    Clear,
    SelectAsset(AssetIdentity),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SelectionState {
    targets: Vec<Target>,
    primary: Option<usize>,
    revision: u64,
    source: Source,
}
impl SelectionState {
    pub fn all_resolved(&self, tree: &ProjectTree, records: &Records) -> bool {
        !self.targets.is_empty()
            && self
                .targets
                .iter()
                .all(|target| target.matches_row(tree, records) && records.valid(&target.path))
    }

    pub fn targets(&self) -> &[Target] {
        &self.targets
    }
    pub fn primary(&self) -> Option<&Target> {
        self.primary.map(|i| &self.targets[i])
    }
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn source(&self) -> Source {
        self.source
    }

    fn replace(&mut self, targets: Vec<Target>, focus: Option<&RelPath>, source: Source) {
        let primary = focus
            .and_then(|f| targets.iter().position(|t| &t.path == f))
            .or_else(|| (!targets.is_empty()).then_some(0));
        if self.targets != targets || self.primary != primary {
            self.revision = self.revision.wrapping_add(1);
            self.targets = targets;
            self.primary = primary;
        }
        self.source = source;
    }

    pub(crate) fn commit(
        &mut self,
        project: &mut ProjectState,
        records: &Records,
        next: ProjectView,
        focus: Option<&RelPath>,
    ) {
        // Keep identities for surviving rows while a new scan is pending.
        let retained: std::collections::BTreeMap<_, _> =
            self.targets.iter().map(|t| (&t.path, t)).collect();
        let targets = next
            .selection
            .iter()
            .filter_map(|path| {
                if records.identity_pending(path)
                    && let Some(old) = retained.get(path)
                {
                    return Some((*old).clone());
                }
                Target::at(path, &project.tree, records)
            })
            .collect();
        let focus = focus
            .filter(|p| next.selection.contains(*p))
            .or(next.anchor.as_ref());
        self.replace(targets, focus, Source::Project);
        project.view = next;
        project.pending_anchor = None;
        project.ping = None;
    }

    pub(crate) fn command(
        &mut self,
        action: SelectionAction,
        project: &mut ProjectState,
        records: &Records,
    ) {
        let targets = match action {
            SelectionAction::Clear => vec![],
            SelectionAction::SelectAsset(key) => {
                let Ok(path) = records.resolve(&key) else {
                    return;
                };
                vec![Target {
                    path: path.clone(),
                    identity: Identity::Asset(key),
                }]
            }
        };
        self.replace(targets, None, Source::Command);
        project.view.selection = self.targets.iter().map(|t| t.path.clone()).collect();
        project.view.anchor = self.primary().map(|t| t.path.clone());
        project.pending_anchor = None;
        project.ping = None;
    }

    pub(crate) fn moved(&mut self, pairs: &[(RelPath, RelPath)]) {
        let mut moved = false;
        for t in &mut self.targets {
            moved |= t.moved(pairs);
        }
        if moved {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Resolve against the committed record generation, never the intermediate
    /// tree. An asset replacement at the old path cannot inherit selection.
    pub(crate) fn reconcile(&mut self, project: &mut ProjectState, records: &Records) {
        if !records.ready() {
            return;
        }
        let mut primary = None;
        let mut anchor = None;
        let previous_anchor = project
            .pending_anchor
            .take()
            .or_else(|| project.view.anchor.clone());
        let mut resolved = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for (i, old) in self.targets.iter().enumerate() {
            let target = old.refreshed(&project.tree, records);
            if let Some(t) = target {
                if Some(i) == self.primary {
                    primary = Some(t.path.clone());
                }
                if previous_anchor.as_ref() == Some(&old.path) {
                    anchor = Some(t.path.clone());
                }
                // Two previously ambiguous rows may converge on one restored identity.
                if seen.insert(t.path.clone()) {
                    resolved.push(t);
                }
            }
        }
        self.replace(resolved, primary.as_ref(), self.source);
        project.view.selection = self
            .targets
            .iter()
            .filter(|t| t.matches_row(&project.tree, records) || records.identity_pending(&t.path))
            .map(|t| t.path.clone())
            .collect();
        if records.incomplete_scan {
            project.pending_anchor = previous_anchor;
        }
        project.view.anchor = anchor
            .filter(|p| project.view.selection.contains(p))
            .or_else(|| project.view.selection.first().cloned());
    }
}
