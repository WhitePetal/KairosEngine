use super::*;
use crate::texture::{GpuTexture, PixelDatas, TexturePixels, install_device};
use kairos_asset::{
    AssetEvent, AssetPath, AssetViews, AssetWorldExt, Handle, ResidencyPolicy,
    io::{AssetSourceBuilder, AssetSourceId},
};
use kairos_ecs::message::Messages;
use std::time::Instant;

/// The actual project records and loader settings, isolated from file watchers.
fn floor_material(policy: Option<ResidencyPolicy>) -> (World, Handle<Material>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("res");
    for asset in [
        "materials/demo_floor.mat",
        "textures/demo_floor.png",
        "shaders/demo.wgsl",
    ] {
        for file in [asset.to_owned(), format!("{asset}.meta")] {
            std::fs::copy(
                root.join(&file),
                dir.path()
                    .join(std::path::Path::new(&file).file_name().unwrap()),
            )
            .unwrap();
        }
    }
    let mut world = World::new();
    world.register_asset_source(
        AssetSourceId::Default,
        AssetSourceBuilder::platform_default(dir.path().to_str().unwrap(), None),
    );
    install(
        &mut world,
        AssetOptions::new(Tracking, Events, Boot).with_watch_for_changes_override(false),
    );
    install_shader(&mut world);
    install_texture(&mut world);
    install_material(&mut world);

    let catalog = AssetCatalog::load(dir.path()).unwrap();
    let server = world.resource::<AssetServer>();
    server.set_project_asset_resolver(Arc::new(catalog));
    let texture = server
        .load_builder()
        .with_settings(move |s: &mut TextureSettings| s.pixel_residency = policy)
        .load::<Texture>(AssetPath::parse("demo_floor.png"));
    let material = server.load::<Material>(AssetPath::parse("demo_floor.mat"));
    let deadline = Instant::now() + Duration::from_secs(10);
    let server = server.clone();
    while !server.is_loaded_with_dependencies(&material) {
        assert!(Instant::now() < deadline, "material did not settle");
        thread::yield_now();
        world.run_schedule(Tracking);
    }
    assert_eq!(material_texture(&world, &material), &texture);
    (world, material, dir)
}

fn material_texture<'a>(world: &'a World, material: &Handle<Material>) -> &'a Handle<Texture> {
    let materials = world.resource::<Assets<Material>>();
    materials.get(material).unwrap().texture.as_ref().unwrap()
}

fn pixels(world: &World) -> &AssetViews<TexturePixels> {
    world.resource()
}

fn gpu(world: &World) -> &AssetViews<GpuTexture> {
    world.resource()
}

fn wait_for_pixels(
    world: &mut World,
    handle: &Handle<TexturePixels>,
) -> Arc<kairos_asset::AssetVersion<TexturePixels>> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        world.run_schedule(Events);
        if let Some(restored) = pixels(world).snapshot(handle) {
            return restored;
        }
        assert!(Instant::now() < deadline, "pixel recovery did not finish");
        thread::yield_now();
        world.run_schedule(Tracking);
    }
}

#[test]
fn readable_floor_keeps_pixels_without_a_consumer() {
    let (mut world, material, _dir) = floor_material(Some(ResidencyPolicy::Retain));
    let id = material_texture(&world, &material).id();
    world.run_schedule(Events);
    world.run_schedule(Tracking);
    assert!(pixels(&world).get(id).is_some());
}

#[test]
fn floor_pixels_restore_the_accepted_revision_without_modifying_the_texture() {
    let (mut world, material, dir) = floor_material(None);
    let texture = material_texture(&world, &material).clone();
    let id = texture.id();
    let inspector = pixels(&world).get_handle(&texture).unwrap();
    world.run_schedule(Events);
    let initial = pixels(&world).snapshot(&inspector).unwrap();
    let revision = initial.revision();
    assert_eq!(initial.levels().len(), 11);
    let levels: Vec<_> = initial
        .levels()
        .iter()
        .map(|level| level.as_bytes().to_vec())
        .collect();
    assert_eq!(levels[0].len(), 1024 * 1024 * 4);
    let old = Arc::downgrade(&initial);
    drop((initial, inspector, texture));
    world.run_schedule(Tracking);
    assert!(old.upgrade().is_none());
    assert!(pixels(&world).get(id).is_none());
    // A disk edit hasn't gone through reload. Recovery must use the same bytes.
    std::fs::write(dir.path().join("demo_floor.png"), b"not this revision").unwrap();
    let texture = material_texture(&world, &material);
    let reopened = pixels(&world).get_handle(texture).unwrap();
    let restored = wait_for_pixels(&mut world, &reopened);
    assert_eq!(restored.revision(), revision);
    assert_eq!(restored.levels().len(), levels.len());
    for (original, restored) in levels.iter().zip(restored.levels()) {
        assert!(original == restored.as_bytes());
    }
    assert_eq!(
        world.resource::<Assets<Texture>>().revision(id),
        Some(revision)
    );
    assert!(
        !world
            .resource_mut::<Messages<AssetEvent<Texture>>>()
            .drain()
            .any(|event| event.is_modified(id) || event.is_removed(id))
    );
}

#[test]
#[ignore = "requires a wgpu adapter, no window or surface"]
fn headless_floor_upload_survives_pixel_eviction_and_recovery() {
    let (mut world, material, _dir) = floor_material(None);
    let device = attach_device(&mut world);
    let texture = material_texture(&world, &material).clone();
    let id = texture.id();
    world.run_schedule(Events);
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let frame = gpu(&world).snapshot(id).unwrap();
    assert_eq!(
        Some(frame.revision()),
        world.resource::<Assets<Texture>>().revision(id)
    );
    assert!(pixels(&world).get(id).is_some());
    world.run_schedule(Tracking);
    assert!(pixels(&world).get(id).is_none());
    let inspector = pixels(&world).get_handle(&texture).unwrap();
    wait_for_pixels(&mut world, &inspector);
    assert!(Arc::ptr_eq(&frame, &gpu(&world).snapshot(id).unwrap()));
    // An invalid candidate leaves a usable frame. A following valid
    // replacement publishes a new binding under the same logical id.
    let settings = TextureSettings {
        width: 1,
        height: 1,
        ..Default::default()
    };
    // A well-formed mip chain can still exceed this device's capabilities.
    let width = device.limits().max_texture_dimension_2d + 1;
    let oversized = Texture::from_pixels(
        TextureSettings {
            width,
            ..settings.clone()
        },
        vec![PixelDatas::U8(vec![0; 4 * width as usize])],
    )
    .unwrap();
    world
        .resource_mut::<Assets<Texture>>()
        .insert(id, oversized)
        .unwrap();
    world.run_schedule(Events);
    assert!(Arc::ptr_eq(&frame, &gpu(&world).snapshot(id).unwrap()));
    let replacement = Texture::from_pixels(settings, vec![PixelDatas::U8(vec![255; 4])]).unwrap();
    world
        .resource_mut::<Assets<Texture>>()
        .insert(id, replacement)
        .unwrap();
    world.run_schedule(Events);
    let current = gpu(&world).snapshot(id).unwrap();
    assert_ne!(frame.revision(), current.revision());
    assert_eq!(
        Some(current.revision()),
        world.resource::<Assets<Texture>>().revision(id)
    );
    assert_ne!(frame.bind_group(), current.bind_group());
    drop((inspector, material, texture));
    world.run_schedule(Tracking);
    world.run_schedule(Tracking);
    assert!(gpu(&world).get(id).is_none());
    // The old frame still owns an actual GPU binding after logical retirement.
    let _binding = frame.bind_group().clone();
}

fn attach_device(world: &mut World) -> wgpu::Device {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    eprintln!("Headless texture upload on {:?}", adapter.get_info());
    install_device(world, &device, &queue);
    device
}

#[test]
#[ignore = "requires a wgpu adapter, no window or surface"]
fn headless_cloned_png_upload_needs_no_server_or_inspector_handle() {
    let (mut world, material, _dir) = floor_material(None);
    attach_device(&mut world);
    let texture = material_texture(&world, &material).clone();
    world.run_schedule(Events);
    assert!(gpu(&world).get(&texture).is_some());
    world.run_schedule(Tracking);
    assert!(pixels(&world).get(&texture).is_none());
    let copy = world
        .resource::<Assets<Texture>>()
        .get(&texture)
        .unwrap()
        .clone();
    let fork = world.resource_mut::<Assets<Texture>>().add(copy);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        world.run_schedule(Events);
        if let Some(binding) = gpu(&world).snapshot(&fork) {
            assert_eq!(
                Some(binding.revision()),
                world.resource::<Assets<Texture>>().revision(&fork)
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the local PNG copy was never uploaded"
        );
        thread::yield_now();
        world.run_schedule(Tracking);
    }
    world.run_schedule(Tracking);
    assert!(pixels(&world).get(&fork).is_none());
    assert!(gpu(&world).get(&fork).is_some());
}

#[test]
#[ignore = "requires a wgpu adapter, no window or surface"]
fn headless_explicit_removal_retires_the_binding_before_drawing() {
    let (mut world, material, _dir) = floor_material(None);
    attach_device(&mut world);
    let texture = material_texture(&world, &material).clone();
    world.run_schedule(Events);
    let frame = gpu(&world).snapshot(&texture).unwrap();
    world.run_schedule(Tracking);
    world
        .resource_mut::<Assets<Texture>>()
        .remove(&texture)
        .unwrap();
    world.run_schedule(Events);
    assert!(world.resource::<Assets<Texture>>().get(&texture).is_none());
    assert!(
        gpu(&world).get(&texture).is_none(),
        "old binding available after explicit removal, frame={:?}",
        frame.revision()
    );
}
