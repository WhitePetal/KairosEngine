//! The live project-asset catalog for a runtime host.
//!
//! [`AssetCatalog`] is the pure, rebuildable view of project records. This
//! module owns the host-side instance: the root it was scanned from, the shared
//! lock a host can refresh, and the bridge that lets the asset server turn an
//! [`AssetRef`] into a load path. Editor and runtime use the same catalog and
//! the same rules; the editor adds UI on top, it does not own a second index.
//!
//! That bridge is also the future cook seam: today it returns the canonical
//! asset path; a shipping host can swap in a resolver that returns a compressed
//! or baked artifact under `Library/` keyed by GUID and content fingerprint.
//! Callers and stored references stay on [`AssetRef`] and never see that path.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, RwLockReadGuard};

use kairos_asset::project::{
    AssetCatalog, AssetRef, AssetTypeId, CatalogErrors, MissingAsset, ProjectAssetResolver,
};
use kairos_asset::{AssetPath, AssetServer};
use kairos_ecs::resource::Resource;
use kairos_ecs::world::World;

/// The project asset catalog installed on a world's [`AssetServer`].
///
/// Cloning is cheap and shares the same catalog, so a refresh made by the
/// editor is immediately visible to runtime reference resolution.
#[derive(Clone, Resource)]
pub struct ProjectAssets {
    root: Arc<PathBuf>,
    catalog: Arc<RwLock<AssetCatalog>>,
}

impl ProjectAssets {
    /// Scans a project root into a new catalog-backed handle.
    pub fn load(root: impl Into<PathBuf>) -> Result<Self, CatalogErrors> {
        let root = root.into();
        let catalog = AssetCatalog::load(&root)?;
        Ok(Self {
            root: Arc::new(root),
            catalog: Arc::new(RwLock::new(catalog)),
        })
    }

    /// The root this catalog was scanned from.
    pub fn root(&self) -> &Path {
        self.root.as_path()
    }

    /// The current catalog snapshot.
    pub fn catalog(&self) -> RwLockReadGuard<'_, AssetCatalog> {
        self.catalog
            .read()
            .expect("project asset catalog lock poisoned")
    }

    /// Rebuilds the catalog from disk and swaps it in only if the whole scan is
    /// valid. A broken project leaves the last valid catalog in place.
    ///
    /// Assets whose GUID now resolves to another path are rebased on `server`:
    /// their loaded ids and values survive, and path lookup/reload follows the
    /// new path. Pass the server the catalog is installed on.
    pub fn refresh(&self, server: &AssetServer) -> Result<(), CatalogErrors> {
        let next = AssetCatalog::load(self.root.as_path())?;
        {
            let previous = self.catalog();
            rebase_moved_assets(&previous, &next, server);
        }
        *self
            .catalog
            .write()
            .expect("project asset catalog lock poisoned") = next;
        Ok(())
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
        let old_catalog = previous.catalog();
        let new_catalog = assets.catalog();
        rebase_moved_assets(&old_catalog, &new_catalog, &server);
    }
    server.set_project_asset_resolver(Arc::new(assets.clone()));
    world.insert_resource(assets.clone());
    Ok(assets)
}
