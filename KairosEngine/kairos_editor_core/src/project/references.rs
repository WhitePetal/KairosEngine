//! The last committed project scan's saved, direct asset references.
//! Both directions change together. Unresolved edges stay keyed by GUID so
//! restoring or moving their target does not require reparsing the source.
use super::{ProjectTree, RelPath};
use kairos_editor_asset_library::AssetGuid;
use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetKey {
    pub guid: AssetGuid,
    pub kind: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FileFacts {
    pub bytes: Option<u64>,
    pub modified: Option<SystemTime>,
    pub asset: Option<AssetKey>,
    pub origin: Option<Box<crate::ImportedAssetLocation>>,
    pub dependencies: BTreeSet<AssetKey>,
    pub error: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReferenceIndex {
    files: BTreeMap<RelPath, FileFacts>,
    identities: BTreeMap<AssetGuid, BTreeSet<RelPath>>,
    incoming: BTreeMap<AssetGuid, BTreeSet<RelPath>>,
    dirty: BTreeSet<RelPath>,
    origins: BTreeSet<RelPath>,
    removed_origins: BTreeSet<RelPath>,
    pub revision: u64,
    pub loading: bool,
    pub error: Option<String>,
    pub diagnostics: usize,
    pub incomplete_scan: bool,
    full: bool,
}

impl ReferenceIndex {
    pub fn facts(&self, path: &RelPath) -> Option<&FileFacts> {
        self.files.get(path)
    }
    pub fn valid(&self, path: &RelPath) -> bool {
        self.ready()
            && self.facts(path).is_some_and(|facts| {
                facts.error.is_none()
                    && facts
                        .asset
                        .as_ref()
                        .is_none_or(|key| self.resolve(key).is_ok_and(|current| current == path))
            })
    }
    pub fn ready(&self) -> bool {
        self.revision != 0 && !self.loading && self.error.is_none()
    }
    pub fn resolve(&self, key: &AssetKey) -> Result<&RelPath, String> {
        if !self.ready() {
            return Err("Index unavailable".into());
        }
        let Some(paths) = self.identities.get(&key.guid) else {
            return Err("Missing asset".into());
        };
        if paths.len() != 1 {
            return Err(format!("Duplicate GUID ({} files)", paths.len()));
        }
        let path = paths.first().unwrap();
        let facts = &self.files[path];
        let asset = facts
            .asset
            .as_ref()
            .expect("identity indexed together with file");
        if asset.kind != key.kind {
            return Err(format!(
                "Expected {}, found {} at {path}",
                key.kind, asset.kind
            ));
        }
        Ok(path)
    }
    pub fn referenced_by(&self, guid: AssetGuid) -> impl Iterator<Item = &RelPath> {
        self.incoming.get(&guid).into_iter().flatten()
    }

    pub(crate) fn invalidate(&mut self, changed: Vec<RelPath>) {
        self.full |= changed.is_empty();
        for path in changed {
            if let Some(base) = path
                .as_str()
                .strip_suffix(".meta")
                .and_then(|base| RelPath::parse(base).ok())
            {
                self.dirty.insert(base);
            }
            self.dirty.insert(path);
        }
    }

    pub(crate) fn begin_scan(&mut self, full: bool) {
        self.loading = true;
        self.full |= full || self.revision == 0 || self.error.is_some() || self.dirty.is_empty();
        self.error = None;
    }

    /// Keep pending paths until publication. A superseding scan must read
    /// these too, even when the second event mentions a different file.
    pub(crate) fn plan(&mut self, tree: &ProjectTree, partial: bool) -> Vec<(RelPath, bool)> {
        self.incomplete_scan = partial;
        let removed: Vec<_> = self
            .files
            .keys()
            .filter(|p| tree.find(p).is_none())
            .cloned()
            .collect();
        for path in removed {
            if self.origins.contains(&path) {
                self.removed_origins.insert(path.clone());
            }
            self.remove(&path);
        }
        self.dirty.retain(|p| tree.find(p).is_some());
        for path in tree.paths().filter(|path| !path.is_root()) {
            if self.full || !self.files.contains_key(path) {
                self.dirty.insert(path.clone());
            }
        }
        self.full = false;
        self.dirty
            .iter()
            .map(|path| {
                let inspect = !tree.is_under_system(path)
                    && !path.name().ends_with(".meta")
                    && tree.get(path).is_some_and(|n| !n.is_folder());
                (path.clone(), inspect)
            })
            .collect()
    }

    /// Update only scanned paths. Library imports outside the Project view
    /// still belong to the library service. Avoid bumping the origin revision
    /// when the source mapping is identical.
    pub(crate) fn sync_origins(&mut self, libraries: &mut crate::AssetLibrariesState) {
        if !self.ready() {
            return;
        }
        let mut rows = libraries.imported_assets.to_vec();
        rows.retain(|row| {
            RelPath::parse(&row.path).is_ok_and(|p| {
                !self.files.contains_key(&p)
                    && (self.incomplete_scan || !self.removed_origins.contains(&p))
            })
        });
        rows.extend(
            self.origins
                .iter()
                .filter_map(|p| self.files[p].origin.as_deref().cloned()),
        );
        rows.sort_by_key(|row| (row.library, row.entry));
        rows.dedup_by_key(|row| (row.library, row.entry));
        self.removed_origins.clear();
        if rows.as_slice() != &*libraries.imported_assets {
            libraries.imported_assets.replace(rows);
        }
    }

    pub(crate) fn publish(
        &mut self,
        generation: u64,
        result: Result<Vec<(RelPath, FileFacts)>, String>,
    ) {
        if !self.loading {
            return;
        }
        self.loading = false;
        let updates = match result {
            Err(error) => {
                self.error = Some(error);
                return;
            }
            Ok(updates) => updates,
        };
        if updates.len() != self.dirty.len()
            || !updates.iter().map(|(p, _)| p).eq(self.dirty.iter())
        {
            self.error = Some("Incomplete project index response".into());
            return;
        }
        for (path, facts) in updates {
            self.remove(&path);
            if let Some(asset) = &facts.asset {
                self.identities
                    .entry(asset.guid)
                    .or_default()
                    .insert(path.clone());
            }
            for target in &facts.dependencies {
                self.incoming
                    .entry(target.guid)
                    .or_default()
                    .insert(path.clone());
            }
            if facts.origin.is_some() {
                self.origins.insert(path.clone());
            }
            self.diagnostics += usize::from(facts.error.is_some());
            self.files.insert(path, facts);
        }
        self.dirty.clear();
        self.revision = generation;
    }

    fn remove(&mut self, path: &RelPath) {
        let Some(old) = self.files.remove(path) else {
            return;
        };
        self.origins.remove(path);
        self.diagnostics -= usize::from(old.error.is_some());
        let unlink = |map: &mut BTreeMap<AssetGuid, BTreeSet<RelPath>>, guid| {
            if let Some(paths) = map.get_mut(&guid) {
                paths.remove(path);
                if paths.is_empty() {
                    map.remove(&guid);
                }
            }
        };
        if let Some(asset) = old.asset {
            unlink(&mut self.identities, asset.guid);
        }
        for target in old.dependencies {
            unlink(&mut self.incoming, target.guid);
        }
    }
}
