use super::super::{index_of, slot_of_id};
use super::*;
use crate::{AssetView, AssetViews, ResidencyPolicy};

struct Pixels(u8);
impl AssetView for Pixels {
    type Source = ByteAsset;
    const RESIDENCY: ResidencyPolicy = ResidencyPolicy::ReleaseWhenUnused;
}

#[test]
fn view_handles_pin_the_source_and_only_the_demanded_view() {
    let mut world = installed_world();
    world.init_asset_view::<Pixels>();
    let material = world.resource::<AssetServer>().add(ByteAsset(vec![7]));
    let id = material.id();
    world.run_schedule(Tracking);
    let upload = world.resource_scope::<AssetViews<Pixels>, _>(|world, mut pixels| {
        let sources = world.resource::<Assets<ByteAsset>>();
        let upload = pixels.get_handle(&material).unwrap();
        let request = pixels.begin(sources, id).unwrap();
        pixels.publish(sources, request, Pixels(7)).unwrap();
        upload
    });
    let inspector = world
        .resource::<AssetViews<Pixels>>()
        .get_handle(&material)
        .unwrap();
    drop(upload);
    world.run_schedule(Tracking);
    assert_eq!(
        world
            .resource::<AssetViews<Pixels>>()
            .get(&inspector)
            .unwrap()
            .0,
        7
    );
    drop(inspector);
    // Reacquire before maintenance. Type erasure must not lose demand, or turn a
    // pixel handle into a material's logical handle.
    let erased = world
        .resource::<AssetViews<Pixels>>()
        .get_handle(&material)
        .unwrap()
        .untyped();
    assert!(erased.clone().try_typed::<ByteAsset>().is_err());
    let mut dependencies = Vec::new();
    erased.visit_dependencies(&mut |dep| dependencies.push(dep));
    assert_eq!(dependencies, [id.untyped()]);
    world.run_schedule(Tracking);
    let inspector: Handle<Pixels> = erased.typed();
    assert_eq!(inspector.id(), id);
    assert!(world.resource::<AssetViews<Pixels>>().get(id).is_some());
    drop(inspector);
    world.run_schedule(Tracking);
    assert!(world.resource::<AssetViews<Pixels>>().get(id).is_none());
    assert!(world.resource::<Assets<ByteAsset>>().contains(id));

    let inspector = world
        .resource::<AssetViews<Pixels>>()
        .get_handle(&material)
        .unwrap();
    drop(material);
    world.run_schedule(Tracking);
    assert!(world.resource::<Assets<ByteAsset>>().contains(id));
    drop(inspector);
    world.run_schedule(Tracking);
    assert!(!world.resource::<Assets<ByteAsset>>().contains(id));
}

struct Uploaded(u8);
impl AssetView for Uploaded {
    type Source = ByteAsset;
}

#[test]
fn a_superseded_upload_cannot_replace_the_last_good_frame() {
    let mut sources = Assets::<ByteAsset>::default();
    let source = sources.add(ByteAsset(vec![1]));
    let id = source.id();
    let mut views = AssetViews::<Uploaded>::default();
    let first = views.begin(&sources, id).unwrap();
    views.publish(&sources, first, Uploaded(1)).unwrap();
    let old_frame = views.snapshot(id).unwrap();
    let previous = views.begin(&sources, id).unwrap();
    sources.get_mut(id).unwrap().0[0] = 2;
    assert_ne!(sources.revision(id), Some(old_frame.revision()));
    assert!(views.publish(&sources, previous, Uploaded(1)).is_err());
    let late = views.begin(&sources, id).unwrap();
    let failed = views.begin(&sources, id).unwrap();
    drop(failed);
    assert!(views.publish(&sources, late, Uploaded(2)).is_err());
    assert_eq!(views.get(id).unwrap().0, 1);

    let retry = views.begin(&sources, id).unwrap();
    views.publish(&sources, retry, Uploaded(2)).unwrap();
    assert_eq!(views.get(id).unwrap().0, 2);
    assert_eq!(old_frame.0, 1);
}

#[test]
fn recycling_a_source_drops_retained_views_and_rejects_late_work() {
    let mut world = installed_world();
    world.init_asset_view::<Uploaded>();
    let source = world
        .resource_mut::<Assets<ByteAsset>>()
        .add(ByteAsset(vec![1]));
    let id = source.id();
    let late = world.resource_scope::<AssetViews<Uploaded>, _>(|world, mut views| {
        let sources = world.resource::<Assets<ByteAsset>>();
        let request = views.begin(sources, id).unwrap();
        views.publish(sources, request, Uploaded(1)).unwrap();
        views.begin(sources, id).unwrap()
    });
    world.run_schedule(Tracking);
    assert_eq!(
        world.resource::<AssetViews<Uploaded>>().get(id).unwrap().0,
        1
    );
    drop(source);
    world.run_schedule(Tracking);
    let replacement = world
        .resource_mut::<Assets<ByteAsset>>()
        .add(ByteAsset(vec![2]));
    assert_eq!(slot_of_id(id).index(), index_of(&replacement).index());
    assert_ne!(id, replacement.id());
    world.resource_scope::<AssetViews<Uploaded>, _>(|world, mut views| {
        assert!(
            views
                .publish(world.resource::<Assets<ByteAsset>>(), late, Uploaded(1))
                .is_err()
        );
        assert!(views.get(id).is_none());
        assert!(views.get(&replacement).is_none());
    });
}

#[test]
fn dropping_a_view_before_the_initial_load_is_inserted_recycles_the_slot() {
    let mut world = installed_world();
    world.init_asset_view::<Pixels>();
    let server = world.resource::<AssetServer>().clone();
    let source = server.add(ByteAsset(vec![1]));
    let pending = world
        .resource::<AssetViews<Pixels>>()
        .get_handle(&source)
        .unwrap();
    let slot = index_of(&source);
    drop((source, pending));
    world.run_schedule(Tracking);
    let next = server.add(ByteAsset(vec![2]));
    let reused = index_of(&next);
    assert_eq!(slot.index(), reused.index());
    assert_ne!(slot.generation(), reused.generation());
}

#[test]
fn erasing_a_default_view_keeps_its_logical_source() {
    let erased = crate::UntypedHandle::default_for_type::<Pixels>();
    assert_eq!(erased.id(), Handle::<ByteAsset>::default().id().untyped());
    assert!(erased.clone().try_typed::<ByteAsset>().is_err());
    let view = erased.try_typed::<Pixels>().unwrap();
    assert!(view.is_uuid());
    assert_eq!(view.untyped(), Handle::<Pixels>::default().untyped());
}

#[test]
fn explicit_removal_retires_the_view_before_replacement_and_keeps_snapshots() {
    let mut world = installed_world();
    world.init_asset_view::<Uploaded>();
    let source = world
        .resource_mut::<Assets<ByteAsset>>()
        .add(ByteAsset(vec![1]));
    let id = source.id();
    let (snapshot, late) = world.resource_scope::<AssetViews<Uploaded>, _>(|world, mut views| {
        let sources = world.resource::<Assets<ByteAsset>>();
        let request = views.begin(sources, id).unwrap();
        views.publish(sources, request, Uploaded(1)).unwrap();
        (
            views.snapshot(id).unwrap(),
            views.begin(sources, id).unwrap(),
        )
    });
    let mut sources = world.resource_mut::<Assets<ByteAsset>>();
    sources.remove(id).unwrap();
    sources.insert(id, ByteAsset(vec![2])).unwrap();
    let replacement = world.resource_scope::<AssetViews<Uploaded>, _>(|world, mut views| {
        views
            .begin(world.resource::<Assets<ByteAsset>>(), id)
            .unwrap()
    });
    world.run_schedule(Events);
    world.resource_scope::<AssetViews<Uploaded>, _>(|world, mut views| {
        assert!(views.get(id).is_none());
        let sources = world.resource::<Assets<ByteAsset>>();
        assert!(views.publish(sources, late, Uploaded(1)).is_err());
        views.publish(sources, replacement, Uploaded(2)).unwrap();
        assert_eq!(views.get(id).unwrap().0, 2);
    });
    assert_eq!(snapshot.0, 1);
}
