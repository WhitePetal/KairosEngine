//! The live project-asset catalog for a runtime host.
//!
//! [`AssetCatalog`] is the pure, rebuildable view of project records. This
//! module owns the host-side snapshot: the root it was scanned from and the
//! bridge that lets the asset server turn an [`AssetRef`] into a load path.
//! Editor and runtime use the same catalog and the same rules; the editor adds
//! UI on top, it does not own a second index.
//!
//! A refresh is a whole-snapshot replacement: [`install`] builds a new
//! [`ProjectAssets`], rebases loaded assets whose paths moved, and swaps the
//! resolver on the server. The snapshot itself is immutable, so resolvers and
//! load tasks can share it without a lock.
//!
//! That bridge is also the future cook seam: today it returns the canonical
//! asset path; a shipping host can swap in a resolver that returns a compressed
//! or baked artifact under `Library/` keyed by GUID and content fingerprint.
//! Callers and stored references stay on [`AssetRef`] and never see that path.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use kairos_asset::project::{
    AssetCatalog, AssetRef, AssetTypeId, CatalogErrors, MissingAsset, ProjectAssetResolver,
};
use kairos_asset::{AssetPath, AssetServer};
use kairos_ecs::resource::Resource;
use kairos_ecs::world::World;

/// The project asset catalog installed on a world's [`AssetServer`].
///
/// Cloning is cheap and shares the same immutable snapshot. A refresh installs
/// a new snapshot instead of mutating this one, so a load task that already
/// cloned the resolver finishes against the snapshot it started with.
#[derive(Clone, Resource)]
pub struct ProjectAssets {
    root: Arc<PathBuf>,
    catalog: Arc<AssetCatalog>,
}

impl ProjectAssets {
    /// Scans a project root into a new catalog-backed handle.
    pub fn load(root: impl Into<PathBuf>) -> Result<Self, CatalogErrors> {
        let root = root.into();
        let catalog = AssetCatalog::load(&root)?;
        Ok(Self {
            root: Arc::new(root),
            catalog: Arc::new(catalog),
        })
    }

    /// The root this catalog was scanned from.
    pub fn root(&self) -> &Path {
        self.root.as_path()
    }

    /// The current catalog snapshot.
    pub fn catalog(&self) -> &AssetCatalog {
        self.catalog.as_ref()
    }
}

fn rebase_moved_assets(previous: &AssetCatalog, next: &AssetCatalog, server: &AssetServer) {
    for asset in previous.assets() {
        let Some(current) = next.get(asset.guid) else {
            continue;
        };
        if current.path == asset.path {
            continue;
        }
        let old_path = AssetPath::from_path_buf(asset.path.clone());
        let new_path = AssetPath::from_path_buf(current.path.clone());
        if let Err(error) = server.rebase_path(&old_path, &new_path) {
            log::debug!(
                "project asset {} moved {} -> {}, but no loaded entry was rebased: {error}",
                asset.guid,
                asset.path.display(),
                current.path.display()
            );
        }
    }
}

impl ProjectAssetResolver for ProjectAssets {
    fn resolve_asset_ref(
        &self,
        reference: AssetRef,
        asset_type: &AssetTypeId,
    ) -> Result<PathBuf, MissingAsset> {
        self.catalog()
            .resolve_as(reference, asset_type)
            .map(|asset| asset.path.clone())
    }
}

/// Loads the project catalog and installs it on the asset server.
///
/// The new snapshot replaces the previous [`ProjectAssets`] resource and the
/// resolver installed on the server as a whole. Loaded assets whose GUID now
/// resolves to another path are rebased on the server: their loaded ids and
/// values survive, while path lookup and reload follow the new path. A load
/// that already cloned the old resolver may still finish against the previous
/// snapshot.
///
/// Must run after [`kairos_asset::install`], which creates the server. An
/// invalid project is an error: the caller decides whether to stop booting or
/// surface the diagnostics and continue without the catalog.
pub fn install(
    world: &mut World,
    root: impl Into<PathBuf>,
) -> Result<ProjectAssets, CatalogErrors> {
    let previous = world.get_resource::<ProjectAssets>().cloned();
    let assets = ProjectAssets::load(root)?;
    let server = world.resource::<AssetServer>().clone();
    if let Some(previous) = previous
        && previous.root() == assets.root()
    {
        rebase_moved_assets(previous.catalog(), assets.catalog(), &server);
    }
    server.set_project_asset_resolver(Arc::new(assets.clone()));
    world.insert_resource(assets.clone());
    Ok(assets)
}

#[cfg(test)]
mod test;
