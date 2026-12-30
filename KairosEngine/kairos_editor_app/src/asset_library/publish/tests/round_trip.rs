//! Two projects share only the library. The final consumer has neither the
//! library nor an editor cache and loads the changed material via AssetRef.
use super::*;
use crate::asset_library::update;
use kairos_ecs::world::World;
use kairos_editor_asset_library::{UpdateScope, UpdateVerdict};
use kairos_engine::{
    asset::{
        self, AssetServer, Assets,
        io::{AssetSourceBuilder, AssetSourceBuilders, AssetSourceId},
    },
    graphics::{self, material::Material, shader::ShaderAsset, texture::Texture},
    project_assets,
    schedule::{self, PostUpdate, PreUpdate, Startup},
};

#[test]
fn local_library_round_trip_loads_updated_material_offline() {
    round_trip(None);
}

#[test]
fn git_library_round_trip_loads_updated_material_offline() {
    let Ok(git) = GitCli::discover() else { return };
    round_trip(Some(&git));
}

fn round_trip(git: Option<&GitCli>) {
    let f = Fixture::new();
    let contracts = builtin_contracts();
    // The planner fixture uses placeholder PNG bytes. Exercise the real
    // texture decoder with a valid image and a freshly scanned file table.
    image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]))
        .save(f.library.join("content/textures/brick.png"))
        .unwrap();
    let initial = scan::scan_local_library(
        &f.project,
        &f.library,
        Some(f.snapshot.manifest.id),
        &contracts,
    )
    .unwrap();
    fs::write(
        f.library.join(LIBRARY_INDEX_FILE),
        initial.to_index().serialize(),
    )
    .unwrap();
    let remote = git.map(|cli| git_library(&f, &contracts, cli));
    let binding = remote
        .as_ref()
        .map(|r| r.binding.clone())
        .unwrap_or_else(|| f.binding());
    let consumer = tempfile::tempdir().unwrap();
    let author = f.project.as_path();
    let reader = consumer.path();
    fs::create_dir(reader.join("res")).unwrap();
    let selection = [f.material_guid];
    let snapshot = |root: &Path| access::snapshot(root, &binding, &contracts, git).unwrap();
    for (root, folder) in [(author, "res/env"), (reader, "res/level")] {
        let source = snapshot(root);
        let plan = imports::plan_import_for_project(
            root,
            &source,
            &selection,
            &ImportDestination::parse(folder).unwrap(),
            true,
            &contracts,
        )
        .unwrap();
        assert!(!plan.is_blocked(), "{:?}", plan.blockers);
        let imported =
            imports::execute_import(root, &binding, &source, &plan, &contracts, git).unwrap();
        assert_eq!(imported.copied_entries, 3);
    }

    let path = author.join("res/env/materials/brick.mat");
    let original = fs::read_to_string(&path).unwrap();
    let changed = original.replace("depth_write = true", "depth_write = false");
    assert_ne!(changed, original);
    fs::write(&path, &changed).unwrap();
    let before = snapshot(author);
    let publish = plan_publish_for_guids(
        author,
        &before,
        &selection,
        &ImportDestination::parse("").unwrap(),
        &contracts,
    )
    .unwrap();
    assert!(publish.blockers.is_empty(), "{:?}", publish.blockers);
    let published = execute_publish(
        author,
        &binding,
        &before,
        &publish,
        &contracts,
        "Disable depth writes",
        git,
    )
    .unwrap();
    assert_eq!(published.updated, 1);
    let path = reader.join("res/level/materials/brick.mat");
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    let fresh = snapshot(reader);
    assert_ne!(before.revision, fresh.revision);
    assert_eq!(published.revision, fresh.revision.as_str());
    let check = |root: &Path| {
        update::plan_for_scope(
            root,
            &binding,
            &fresh,
            UpdateScope::Library,
            &contracts,
            git,
        )
        .unwrap()
    };
    let plan = check(reader);
    let row = plan
        .entries
        .iter()
        .find(|row| row.guid == f.material_guid)
        .unwrap();
    assert_eq!(row.verdict, UpdateVerdict::FastForward);
    let applied = update::execute_update(
        reader,
        &binding,
        &fresh,
        &plan,
        &BTreeMap::new(),
        &contracts,
        git,
    )
    .unwrap();
    assert_eq!(applied.taken, 1);
    assert_eq!(fs::read_to_string(path).unwrap(), changed);
    for root in [author, reader] {
        let plan = check(root);
        assert_eq!(plan.entries.len(), 3);
        assert!(
            plan.entries
                .iter()
                .all(|row| row.verdict == UpdateVerdict::UpToDate),
            "{plan:?}"
        );
        let catalog = AssetCatalog::load(root).unwrap();
        let origin = catalog
            .get(f.material_guid)
            .unwrap()
            .library
            .as_ref()
            .unwrap();
        assert_eq!(origin.base, row.current.unwrap().to_string());
        assert_eq!(origin.revision, published.revision);
    }
    // Drop the temp dirs holding the publisher, local source and bare Git
    // remote. Move only res into an empty project, leaving all caches behind.
    let guid = f.material_guid;
    drop(remote);
    drop(f);
    let offline = tempfile::tempdir().unwrap();
    fs::rename(reader.join("res"), offline.path().join("res")).unwrap();
    drop(consumer);
    load_offline(offline.path(), guid);
}

fn load_offline(root: &Path, guid: AssetGuid) {
    let mut sources = AssetSourceBuilders::default();
    sources.insert(
        AssetSourceId::Default,
        AssetSourceBuilder::platform_default(root.to_str().unwrap(), None),
    );
    let mut world = World::new();
    world.insert_resource(sources);
    schedule::install(&mut world);
    asset::install(
        &mut world,
        asset::AssetOptions::new(PreUpdate, PostUpdate, Startup)
            .with_watch_for_changes_override(false),
    );
    project_assets::install(&mut world, root).unwrap();
    graphics::install_assets(&mut world, schedule::Extract);
    let server = world.resource::<AssetServer>().clone();
    let handle = server.try_load_ref::<Material>(guid.into()).unwrap();
    for _ in 0..500 {
        world.run_schedule(PreUpdate);
        if let Some(material) = world.resource::<Assets<Material>>().get(handle.id()) {
            assert!(!material.render_state.depth_write);
            let shader = material.shader.as_ref().unwrap();
            let texture = material.texture.as_ref().unwrap();
            if world
                .resource::<Assets<ShaderAsset>>()
                .get(shader.id())
                .is_some()
                && world
                    .resource::<Assets<Texture>>()
                    .get(texture.id())
                    .is_some()
            {
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!(
        "material or its dependencies failed to load offline: {:?}",
        server.get_load_state(handle.id())
    );
}
