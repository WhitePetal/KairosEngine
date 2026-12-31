//! Tests for the `Material` asset loader.

use std::{path::PathBuf, sync::Arc, thread, time::Duration};

use kairos_asset::import::AssetGuid;
use kairos_asset::meta::{AssetAction, AssetMeta, AssetMetaDyn};
use kairos_asset::project::{
    AssetCatalog, AssetRef, AssetTypeId, MissingAsset, ProjectAssetResolver, ProjectRecord,
    project_record_path,
};
use kairos_asset::{AssetLoader, AssetOptions, AssetServer, Assets, install};
use kairos_ecs::schedule::ScheduleLabel;
use kairos_ecs::world::World;

use super::{Material, MaterialLoader, SerializedMaterial, install as install_material};
use crate::texture::{Texture, TextureAssetLoader, TextureSettings, install as install_texture};
use crate::{
    render_state::RenderState,
    shader::{ShaderAsset, ShaderLoader, install as install_shader},
};

struct TempProjectResolver {
    catalog: AssetCatalog,
    prefix: PathBuf,
}

impl ProjectAssetResolver for TempProjectResolver {
    fn resolve_asset_ref(
        &self,
        reference: AssetRef,
        asset_type: &AssetTypeId,
    ) -> Result<PathBuf, MissingAsset> {
        self.catalog
            .resolve_as(reference, asset_type)
            .map(|asset| self.prefix.join(&asset.path))
    }
}

fn write_loader_meta<L: AssetLoader>(
    path: &std::path::Path,
    guid: AssetGuid,
    asset_type: &str,
    settings: L::Settings,
) {
    let meta = AssetMeta::<L, ()>::new(AssetAction::Load {
        loader: L::loader_name().to_owned(),
        settings,
    })
    .with_project_record(ProjectRecord::for_asset(guid, AssetTypeId::new(asset_type)));
    std::fs::write(project_record_path(path), AssetMetaDyn::serialize(&meta)).unwrap();
}

/// The three ad-hoc stages the asset drivers are installed into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Tracking;

impl ScheduleLabel for Tracking {
    fn dyn_clone(&self) -> Box<dyn ScheduleLabel> {
        Box::new(*self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Events;

impl ScheduleLabel for Events {
    fn dyn_clone(&self) -> Box<dyn ScheduleLabel> {
        Box::new(*self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Boot;

impl ScheduleLabel for Boot {
    fn dyn_clone(&self) -> Box<dyn ScheduleLabel> {
        Box::new(*self)
    }
}

/// Builds a world with the core plus the shader and material stores.
fn installed_world() -> World {
    let mut world = World::new();
    install(&mut world, AssetOptions::new(Tracking, Events, Boot));
    install_shader(&mut world);
    install_texture(&mut world);
    install_material(&mut world);
    world
}

/// A `.mat` load through the new core resolves its shader dependency handle.
#[test]
fn material_declares_and_resolves_its_shader_dependency() {
    let dir = tempfile::Builder::new()
        .tempdir_in(".")
        .expect("a temp dir in the cwd");
    let cwd = std::env::current_dir().expect("the cwd");

    let shader_full_path = dir.path().join("Probe.wgsl");
    std::fs::write(&shader_full_path, b"@vertex fn vs_main() {}").expect("write the shader");

    let mat_full_path = dir.path().join("Probe.mat");
    let shader_guid = AssetGuid::new();
    write_loader_meta::<ShaderLoader>(&shader_full_path, shader_guid, "shader", ());
    let material_guid = AssetGuid::new();
    write_loader_meta::<MaterialLoader>(&mat_full_path, material_guid, "material", ());
    let serialized = SerializedMaterial {
        shader: AssetRef::new(shader_guid),
        render_state: RenderState::default(),
        texture: None,
    };
    std::fs::write(&mat_full_path, toml::to_string(&serialized).unwrap())
        .expect("write the material");

    let mut world = installed_world();
    let catalog = AssetCatalog::load(dir.path()).expect("the temp catalog parses");
    let prefix = dir
        .path()
        .strip_prefix(&cwd)
        .expect("the temp dir is under the cwd")
        .to_path_buf();
    world
        .resource::<AssetServer>()
        .set_project_asset_resolver(Arc::new(TempProjectResolver { catalog, prefix }));
    let material_handle = world
        .resource::<AssetServer>()
        .try_load_ref::<Material>(AssetRef::new(material_guid))
        .expect("the material reference resolves");

    let mut resolved = false;
    for _ in 0..200 {
        world.run_schedule(Tracking);
        if let Some(material) = world
            .resource::<Assets<Material>>()
            .get(material_handle.id())
            && let Some(shader_handle) = &material.shader
            && world
                .resource::<Assets<ShaderAsset>>()
                .get(shader_handle.id())
                .is_some()
        {
            resolved = true;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    assert!(
        resolved,
        "the material and its shader dependency must both reach their stores"
    );
}

/// A material loads its texture through the durable reference all the way to
/// the runtime texture store, without a `Library/` product path.
#[test]
fn material_resolves_and_loads_its_texture_reference() {
    let dir = tempfile::Builder::new()
        .tempdir_in(".")
        .expect("a temp dir in the cwd");
    let cwd = std::env::current_dir().expect("the cwd");

    let shader_full_path = dir.path().join("Probe.wgsl");
    std::fs::write(&shader_full_path, b"@vertex fn vs_main() {}").expect("write the shader");
    let shader_guid = AssetGuid::new();
    write_loader_meta::<ShaderLoader>(&shader_full_path, shader_guid, "shader", ());

    let texture_full_path = dir.path().join("Probe.png");
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("res/textures/white.png"),
        &texture_full_path,
    )
    .expect("copy the texture source");
    let texture_guid = AssetGuid::new();
    write_loader_meta::<TextureAssetLoader>(
        &texture_full_path,
        texture_guid,
        "texture",
        TextureSettings::default(),
    );

    let mat_full_path = dir.path().join("Probe.mat");
    let material_guid = AssetGuid::new();
    write_loader_meta::<MaterialLoader>(&mat_full_path, material_guid, "material", ());
    let serialized_material = SerializedMaterial {
        shader: AssetRef::new(shader_guid),
        texture: Some(AssetRef::new(texture_guid)),
        render_state: RenderState::default(),
    };
    std::fs::write(
        &mat_full_path,
        toml::to_string(&serialized_material).unwrap(),
    )
    .unwrap();

    let mut world = installed_world();
    let catalog = AssetCatalog::load(dir.path()).unwrap();
    let prefix = dir.path().strip_prefix(&cwd).unwrap().to_path_buf();
    world
        .resource::<AssetServer>()
        .set_project_asset_resolver(Arc::new(TempProjectResolver { catalog, prefix }));
    let handle = world
        .resource::<AssetServer>()
        .try_load_ref::<Material>(AssetRef::new(material_guid))
        .unwrap();

    let mut resolved = false;
    for _ in 0..200 {
        world.run_schedule(Tracking);
        if let Some(material) = world.resource::<Assets<Material>>().get(handle.id())
            && let Some(texture) = &material.texture
            && world
                .resource::<Assets<Texture>>()
                .get(texture.id())
                .is_some()
        {
            resolved = true;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(
        resolved,
        "the material's texture reference must load as a Texture"
    );
}

#[test]
fn checked_in_materials_only_reference_typed_project_assets() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("the workspace is the project root");
    let catalog = AssetCatalog::load(root).unwrap();
    let mut count = 0;
    for asset in catalog
        .assets()
        .filter(|asset| asset.asset_type.as_str() == "material")
    {
        let text = std::fs::read_to_string(root.join(&asset.path)).unwrap();
        let serialized_material: SerializedMaterial = toml::from_str(&text).unwrap();
        catalog
            .resolve_as(serialized_material.shader, &AssetTypeId::new("shader"))
            .expect("every material shader reference resolves to a shader");
        if let Some(texture) = serialized_material.texture {
            catalog
                .resolve_as(texture, &AssetTypeId::new("texture"))
                .expect("every material texture reference resolves to a texture");
        }
        count += 1;
    }
    assert!(count > 0, "the checked-in materials must be covered");
}

/// The old path-only `.mat` shape is not a second input form: a material's
/// shader and texture are durable references.
#[test]
fn a_path_only_material_file_is_rejected() {
    let legacy = r#"
source_path = "Probe.mat"
shader_path = "res/shaders/shader.wgsl"
texture_path = "res/textures/white.texture"

[render_state]
depth_test = "LessEqual"
depth_write = true
cull_mod = "Back"
topology = "TriangleList"
"#;
    assert!(toml::from_str::<SerializedMaterial>(legacy).is_err());
}

/// The serialized document is the Inspector's editable form: it round-trips
/// through its `.mat` file without a separate serialized loader.
#[test]
fn serialized_material_saves_and_loads() {
    let dir = tempfile::Builder::new()
        .tempdir_in(".")
        .expect("a temp dir in the cwd");
    let path = dir.path().join("Probe.mat");
    let serialized = SerializedMaterial {
        shader: AssetRef::new(AssetGuid::new()),
        texture: Some(AssetRef::new(AssetGuid::new())),
        render_state: RenderState::default(),
    };

    serialized.save_to_file(&path).unwrap();
    let loaded = SerializedMaterial::load_from_file(&path).unwrap();

    assert_eq!(loaded.shader, serialized.shader);
    assert_eq!(loaded.texture, serialized.texture);
    assert_eq!(loaded.render_state, serialized.render_state);
}

mod texture_views;
