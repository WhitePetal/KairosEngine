//! Snapshot lifecycle of the host-side project catalog.

use std::fs;
use std::path::Path;

use kairos_asset::AssetServer;
use kairos_asset::import::AssetGuid;
use kairos_asset::meta::{AssetAction, AssetMeta, AssetMetaDyn};
use kairos_asset::project::{AssetRef, AssetTypeId, ProjectRecord, project_record_path};
use kairos_ecs::world::World;

use super::{ProjectAssets, install};
use crate::schedule::{PostUpdate, PreUpdate, Startup};

fn write_asset_record(root: &Path, path: &str, guid: AssetGuid, asset_type: &str) {
    let asset_path = root.join(path);
    fs::create_dir_all(asset_path.parent().unwrap()).unwrap();
    fs::write(&asset_path, b"value").unwrap();

    let meta = AssetMeta::<(), ()>::new(AssetAction::Ignore)
        .with_project_record(ProjectRecord::for_asset(guid, AssetTypeId::new(asset_type)));
    fs::write(
        project_record_path(&asset_path),
        AssetMetaDyn::serialize(&meta),
    )
    .unwrap();
}

fn world_with_asset_server() -> World {
    let mut world = World::new();
    crate::schedule::install(&mut world);
    crate::asset::install(
        &mut world,
        crate::asset::AssetOptions::new(PreUpdate, PostUpdate, Startup)
            .with_watch_for_changes_override(false),
    );
    world
}

/// Reinstalling swaps the world resource and the server's resolver as a whole.
/// A clone taken before the swap keeps resolving against the old snapshot.
#[test]
fn reinstalling_swaps_the_snapshot_without_mutating_existing_clones() {
    let project = tempfile::tempdir().unwrap();
    let guid = AssetGuid::new();
    let asset_type = AssetTypeId::new("texture");
    write_asset_record(project.path(), "res/textures/a.png", guid, "texture");

    let mut world = world_with_asset_server();
    let first = install(&mut world, project.path()).unwrap();
    let server = world.resource::<AssetServer>().clone();
    assert_eq!(
        server
            .resolve_asset_ref(AssetRef::new(guid), &asset_type)
            .unwrap()
            .path(),
        Path::new("res/textures/a.png")
    );

    // Move the record (same GUID), then reinstall the catalog.
    let old_asset = project.path().join("res/textures/a.png");
    fs::remove_file(&old_asset).unwrap();
    fs::remove_file(project_record_path(&old_asset)).unwrap();
    write_asset_record(project.path(), "res/textures/b.png", guid, "texture");
    let second = install(&mut world, project.path()).unwrap();

    assert_eq!(
        server
            .resolve_asset_ref(AssetRef::new(guid), &asset_type)
            .unwrap()
            .path(),
        Path::new("res/textures/b.png")
    );
    assert_eq!(
        world
            .resource::<ProjectAssets>()
            .catalog()
            .get(guid)
            .unwrap()
            .path,
        Path::new("res/textures/b.png")
    );

    // The snapshot a load task cloned before the replacement does not change.
    assert_eq!(
        first.catalog().get(guid).unwrap().path,
        Path::new("res/textures/a.png")
    );
    assert_eq!(
        second.catalog().get(guid).unwrap().path,
        Path::new("res/textures/b.png")
    );
}
