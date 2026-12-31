//! The loader decodes once. Transfer that mip chain when the source is accepted,
//! and only decode again when a consumer reopens a nonresident revision.

use std::{collections::HashMap, sync::Arc};

use futures_lite::future::{block_on, poll_once};
use kairos_asset::{
    AssetEvent, AssetEventSystems, AssetId, AssetStages, AssetView, AssetViews, AssetWorldExt,
    Assets, ResidencyPolicy, ViewRequest,
};
use kairos_ecs::{
    message::MessageReader,
    schedule::{Category, IntoScheduleConfigs, Schedules},
    system::{Local, ResMut},
    world::World,
};
use kairos_tasks::{AsyncComputeTaskPool, Task, TaskPool};

use super::{PixelDatas, PixelSource, Texture, TextureSettings};

/// Immutable encoded mip levels. Level zero is the largest image.
#[derive(Debug, Clone)]
pub struct TexturePixels(Arc<[PixelDatas]>);

impl TexturePixels {
    pub(super) fn new(levels: Vec<PixelDatas>) -> Self {
        Self(levels.into())
    }

    pub fn levels(&self) -> &[PixelDatas] {
        &self.0
    }
}

impl AssetView for TexturePixels {
    type Source = Texture;
    const RESIDENCY: ResidencyPolicy = ResidencyPolicy::ReleaseWhenUnused;

    fn residency(source: &Texture) -> ResidencyPolicy {
        match &source.source {
            PixelSource::Png { .. } => source.pixel_residency.unwrap_or(Self::RESIDENCY),
            PixelSource::Resident(_) => ResidencyPolicy::Retain,
        }
    }
}

pub(super) fn install(world: &mut World) {
    world
        .init_asset_view::<TexturePixels>()
        .init_asset_view::<super::GpuTexture>();
    let stage = world.resource::<AssetStages>().event;
    world.resource_mut::<Schedules>().entry(stage).add_systems(
        (
            prepare_pixels.category(Category::IO),
            super::gpu::prepare_gpu.category(Category::Rendering),
        )
            .chain()
            .after(AssetEventSystems),
    );
}

type Recovery = Task<(ViewRequest<TexturePixels>, anyhow::Result<TexturePixels>)>;

fn prepare_pixels(
    mut events: MessageReader<AssetEvent<Texture>>,
    mut textures: ResMut<Assets<Texture>>,
    mut pixels: ResMut<AssetViews<TexturePixels>>,
    mut recovery: Local<HashMap<AssetId<Texture>, Recovery>>,
) {
    for event in events.read() {
        match *event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                // This is a move out of the loader's staging area. It changes
                // neither logical content nor the revision of the texture.
                let Some(source) = textures.get_mut_untracked(id) else {
                    continue;
                };
                let initial = match &mut source.source {
                    PixelSource::Png { initial, .. } => initial.take(),
                    PixelSource::Resident(levels) => Some(levels.clone()),
                };
                if let Some(initial) = initial {
                    recovery.remove(&id);
                    if let Some(request) = pixels.begin(&textures, id) {
                        let _ = pixels.publish(&textures, request, initial);
                    }
                }
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                recovery.remove(&id);
            }
            AssetEvent::LoadedWithDependencies { .. } => {}
        }
    }

    recovery.retain(|id, task| {
        let Some((request, result)) = block_on(poll_once(task)) else {
            return true;
        };
        match result {
            Ok(restored) => {
                let _ = pixels.publish(&textures, request, restored);
            }
            Err(error) => log::error!("Cannot recover pixels for {id:?}: {error}"),
        }
        false
    });

    for id in pixels.demanded_ids() {
        if recovery.contains_key(&id) || pixels.revision(id) == textures.revision(id) {
            continue;
        }
        let Some(texture) = textures.get(id) else {
            continue;
        };
        let Some(request) = pixels.begin(&textures, id) else {
            continue;
        };
        match &texture.source {
            PixelSource::Resident(levels) => {
                let _ = pixels.publish(&textures, request, levels.clone());
            }
            PixelSource::Png { bytes, .. } => {
                let bytes = bytes.clone();
                let settings = texture.settings.clone();
                let pool = AsyncComputeTaskPool::get_or_init(TaskPool::new);
                recovery.insert(
                    id,
                    pool.spawn(async move {
                        let restored = TextureSettings::convert_source(&bytes, &settings)
                            .map(|(_, levels)| TexturePixels::new(levels));
                        (request, restored)
                    }),
                );
            }
        }
    }
}
