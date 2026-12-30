//! The last committed project scan's saved, direct asset references.
//! Both directions change together. Unresolved edges stay keyed by GUID so
//! restoring or moving their target does not require reparsing the source.
use crate::project::RelPath;
use kairos_asset::import::AssetGuid;
use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

pub use kairos_asset::project::AssetIdentity;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FileFacts {
    pub bytes: Option<u64>,
    pub modified: Option<SystemTime>,
    pub asset: Option<AssetIdentity>,
    pub origin: Option<Box<crate::ImportedAssetLocation>>,
    pub dependencies: Vec<AssetIdentity>,
    pub error: Option<String>,
}

impl FileFacts {
    /// An unreadable sidecar cannot prove the previous identity or tags
    /// disappeared. A value-document diagnostic still has a known identity.
    pub(crate) fn metadata_unavailable(&self) -> bool {
        self.asset.is_none() && self.error.is_some()
    }
}

#[derive(Debug, Default)]
pub struct Records {
    pub(super) files: BTreeMap<RelPath, FileFacts>,
    identities: PathsByGuid,
    /// Retain a previous candidate while its sidecar cannot be verified.
    /// A readable copy elsewhere must not become unique by accident.
    unverified: BTreeMap<RelPath, AssetGuid>,
    incoming: PathsByGuid,
    pub(super) origins: super::origins::Origins,
    pub revision: u64,
    pub loading: bool,
    pub error: Option<String>,
    pub diagnostics: usize,
    pub incomplete_scan: bool,
}

impl Records {
    pub fn facts(&self, path: &RelPath) -> Option<&FileFacts> {
        self.files.get(path)
    }
    pub(crate) fn identity_pending(&self, path: &RelPath) -> bool {
        !self.ready()
            || self
                .facts(path)
                .is_some_and(FileFacts::metadata_unavailable)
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
    pub fn resolve(&self, key: &AssetIdentity) -> Result<&RelPath, String> {
        if !self.ready() {
            return Err("Index unavailable".into());
        }
        if self.incomplete_scan {
            return Err("Incomplete scan: GUID uniqueness is unknown".into());
        }
        let Some(paths) = self.identities.get(key.guid) else {
            return Err("Missing asset".into());
        };
        if paths.len() != 1 {
            return Err(format!("Duplicate GUID ({} files)", paths.len()));
        }
        let Some(path) = paths.first() else {
            return Err("Missing asset".into());
        };
        let Some(asset) = self.facts(path).and_then(|facts| facts.asset.as_ref()) else {
            return Err("Asset identity unavailable".into());
        };
        if asset.asset_type != key.asset_type {
            return Err(format!(
                "Expected {}, found {} at {path}",
                key.asset_type, asset.asset_type
            ));
        }
        Ok(path)
    }
    pub fn referenced_by(&self, guid: AssetGuid) -> impl Iterator<Item = &RelPath> {
        self.incoming.get(guid).into_iter().flatten()
    }

    fn reserve_identity(&mut self, path: &RelPath, guid: AssetGuid) {
        self.identities.insert(guid, path);
        self.unverified.insert(path.clone(), guid);
    }

    /// Only a complete tree can confirm that a missing candidate is gone.
    pub(super) fn omit(&mut self, path: &RelPath) {
        if let Some(guid) = self.remove(path)
            && self.incomplete_scan
        {
            self.reserve_identity(path, guid);
        }
    }

    pub(super) fn confirm_absences(&mut self, tree: &crate::project::ProjectTree) {
        self.unverified.retain(|path, guid| {
            if tree.find(path).is_some() {
                return true;
            }
            self.identities.remove(*guid, path);
            false
        });
    }

    pub(super) fn replace(&mut self, path: RelPath, facts: FileFacts) {
        let previous = self.remove(&path);
        if facts.metadata_unavailable()
            && let Some(guid) = previous
        {
            self.reserve_identity(&path, guid);
        }
        if let Some(asset) = &facts.asset {
            self.identities.insert(asset.guid, &path);
        }
        for target in &facts.dependencies {
            self.incoming.insert(target.guid, &path);
        }
        if facts.origin.is_some() {
            self.origins.paths.insert(path.clone());
        }
        self.diagnostics += usize::from(facts.error.is_some());
        self.files.insert(path, facts);
    }
    fn remove(&mut self, path: &RelPath) -> Option<AssetGuid> {
        let previous = if let Some(old) = self.files.remove(path) {
            self.origins.paths.remove(path);
            self.diagnostics -= usize::from(old.error.is_some());
            for target in old.dependencies {
                self.incoming.remove(target.guid, path);
            }
            old.asset.map(|asset| asset.guid)
        } else {
            None
        }
        .or_else(|| self.unverified.remove(path));
        if let Some(guid) = previous {
            self.identities.remove(guid, path);
        }
        previous
    }
}

/// Identity and reverse-reference indices share the same multi-map. Keep
/// every path for diagnostics, including collisions and unresolved edges.
#[derive(Debug, Default)]
struct PathsByGuid(BTreeMap<AssetGuid, BTreeSet<RelPath>>);

impl PathsByGuid {
    fn get(&self, guid: AssetGuid) -> Option<&BTreeSet<RelPath>> {
        self.0.get(&guid)
    }
    fn insert(&mut self, guid: AssetGuid, path: &RelPath) {
        self.0.entry(guid).or_default().insert(path.clone());
    }
    fn remove(&mut self, guid: AssetGuid, path: &RelPath) {
        if let Some(paths) = self.0.get_mut(&guid) {
            paths.remove(path);
            if paths.is_empty() {
                self.0.remove(&guid);
            }
        }
    }
}
