use std::path::{Path, PathBuf};
use std::sync::Arc;

use kairos_ecs::schedule::ScheduleLabel;
use kairos_ecs::world::World;
use kairos_engine::asset::import::AssetGuid;
use kairos_engine::asset::meta::{AssetAction, AssetMeta, AssetMetaDyn};
use kairos_engine::asset::project::{AssetRef, AssetTypeId, ProjectRecord, project_record_path};
use kairos_engine::asset::{AssetLoader, AssetOptions, AssetServer, install};
use kairos_engine::graphics::compare_function::CompareFunction;
use kairos_engine::graphics::material::{Material, SerializedMaterial};
use kairos_engine::graphics::render_state::{CullMode, PrimitiveTopology, RenderState};
use kairos_engine::graphics::shader::ShaderLoader;
use parking_lot::Mutex;
use tempfile::TempDir;

use crate::ui::inspector::material::MaterialInspector;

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

/// A world with the core plus the material stores registered.
fn asset_world() -> World {
    let mut world = World::new();
    install(&mut world, AssetOptions::new(Tracking, Events, Boot));
    kairos_engine::graphics::material::install(&mut world);
    world
}

type SharedSerializedMaterial = Arc<Mutex<Option<SerializedMaterial>>>;

/// 用户编辑后的目标状态。
fn edited_material(shader: AssetRef) -> SerializedMaterial {
    SerializedMaterial {
        shader,
        render_state: RenderState {
            depth_test: Some(CompareFunction::Less),
            depth_write: false,
            cull_mod: CullMode::Front,
            blend_mod: None,
            topology: PrimitiveTopology::TriangleStrip,
        },
        texture: Some(AssetRef::new(AssetGuid::new())),
    }
}

fn shared_state(material: SerializedMaterial) -> SharedSerializedMaterial {
    Arc::new(Mutex::new(Some(material)))
}

/// The old project tree still hands us paths; edits move between those paths
/// and durable references through the project catalog.
#[test]
fn material_paths_round_trip_through_the_project_catalog() {
    let tmp = TempDir::new().unwrap();
    let shader_path = tmp.path().join("Probe.wgsl");
    std::fs::write(&shader_path, "@vertex fn vs_main() {}").unwrap();
    let guid = AssetGuid::new();
    let meta = AssetMeta::<ShaderLoader, ()>::new(AssetAction::Load {
        loader: ShaderLoader::loader_name().to_owned(),
        settings: (),
    })
    .with_project_record(ProjectRecord::for_asset(guid, AssetTypeId::new("shader")));
    std::fs::write(
        project_record_path(&shader_path),
        AssetMetaDyn::serialize(&meta),
    )
    .unwrap();

    let mut world = asset_world();
    kairos_engine::project_assets::install(&mut world, tmp.path()).unwrap();

    let reference = super::asset_ref_for_path(&world, &shader_path).unwrap();
    assert_eq!(reference.guid(), guid);
    assert_eq!(
        super::asset_path_for_ref(&world, reference),
        Some(PathBuf::from("Probe.wgsl"))
    );
}

// ============================================================
// MaterialInspector::save_material (issue #36 — Apply 持久化)
// ============================================================

/// 清除纹理（texture = None）后 Apply，磁盘文件不应再有 texture 字段。
#[test]
fn save_material_writes_empty_texture_slot() {
    let tmp = TempDir::new().unwrap();
    let mat_path = tmp.path().join("material.mat");
    let shader = AssetRef::new(AssetGuid::new());

    let mut edited = edited_material(shader);
    edited.texture = None;
    let shared = shared_state(edited);
    assert!(MaterialInspector::save_material(&mat_path, &shared));

    let content = std::fs::read_to_string(&mat_path).unwrap();
    let value: toml::Value = toml::from_str(&content).unwrap();
    assert!(
        value.get("texture").is_none(),
        "cleared texture should not be written, got: {content}"
    );
    let parsed: SerializedMaterial = toml::from_str(&content).unwrap();
    assert_eq!(parsed.shader, shader);
    assert_eq!(parsed.texture, None);
}

/// 保存失败（目标目录不存在）时不崩溃、不创建文件，调用方据此保留 dirty。
#[test]
fn save_material_does_not_create_file_on_write_failure() {
    let tmp = TempDir::new().unwrap();
    let bad_path = tmp.path().join("missing_dir").join("material.mat");

    let shared = shared_state(edited_material(AssetRef::new(AssetGuid::new())));
    assert!(!MaterialInspector::save_material(&bad_path, &shared));

    assert!(!bad_path.exists(), "no file should be created on failure");
}

// ============================================================
// MaterialInspector::discard_changes（Discard 还原 bugfix）
// ============================================================

/// 持久化状态未读取（.mat 缺失）时 Discard 不崩溃、不改动任何状态。
#[test]
fn discard_changes_no_crash_when_material_file_is_missing() {
    let tmp = TempDir::new().unwrap();
    let mat_path = tmp.path().join("missing.mat");

    let mut world = asset_world();
    let material_handle = world
        .resource::<AssetServer>()
        .load::<Material>(mat_path.clone());

    // No frame is pumped: the material stays unloaded, and Discard must be a no-op.
    MaterialInspector::discard_changes(&mut world, &mat_path, &material_handle);
}

// ============================================================
// 3D 预览 Style TOML 配置（issue #37）
// ============================================================

fn workspace_root() -> &'static Path {
    // CARGO_MANIFEST_DIR = kairos_editor/，Preferences/ 在工作区根（上一级）
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
}

fn material_style_toml() -> toml::Value {
    let path = workspace_root().join("Preferences/Styles/Inspectors/Material.toml");
    let content = std::fs::read_to_string(&path).expect("read Material.toml style");
    toml::from_str(&content).expect("parse Material.toml style")
}

/// 验收条件：预览网格下拉栏中的每个配置路径都必须真实存在，
/// 否则下拉栏会给用户一个永远加载不出来的选项。
#[test]
fn material_inspector_preview_meshes_exist_on_disk() {
    let root = workspace_root();
    let value = material_style_toml();
    let meshes = value["preview_meshes"]
        .as_array()
        .expect("preview_meshes must be a list");
    for mesh in meshes {
        let mesh = mesh
            .as_str()
            .expect("preview_meshes entries must be strings");
        assert!(root.join(mesh).exists(), "preview mesh not found: {mesh}");
    }
}
