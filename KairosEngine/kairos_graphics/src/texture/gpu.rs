//! Upload and validation are device responsibilities. A failed candidate
//! never displaces a binding still usable by the renderer.

use std::collections::HashSet;

use kairos_asset::{AssetEvent, AssetId, AssetView, AssetViews, Assets};
use kairos_ecs::{
    change_detection::DetectChanges,
    message::MessageReader,
    resource::Resource,
    system::{Res, ResMut},
    world::World,
};
use wgpu::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, BindingType, Device, Extent3d, Origin3d, Queue,
    ShaderStages, TexelCopyBufferLayout, TexelCopyTextureInfo, TextureDescriptor, TextureUsages,
    TextureViewDescriptor, TextureViewDimension,
};

use super::{Texture, TexturePixels};

/// A ready binding owns its texture view and sampler through wgpu. Cloning a
/// binding into a prepared draw keeps that frame's resources alive.
pub struct GpuTexture {
    bind_group: BindGroup,
    layout: BindGroupLayout,
    binding: TextureBinding,
}

/// The exact layout inputs also identify compatible render pipelines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct TextureBinding {
    sample_type: wgpu::TextureSampleType,
    sampler_type: wgpu::SamplerBindingType,
}

impl AssetView for GpuTexture {
    type Source = Texture;
}

#[derive(Resource)]
pub(super) struct TextureDevice {
    device: Device,
    queue: Queue,
}

/// Attach the renderer's device to the world's texture preparation system.
/// A headless host may use the same path without constructing a surface.
pub fn install_device(world: &mut World, device: &Device, queue: &Queue) {
    world.insert_resource(TextureDevice {
        device: device.clone(),
        queue: queue.clone(),
    });
}

/// Pending uploads request pixels by full source id, independently of the
/// loader. If the source is retired, the upload can simply be cancelled.
#[derive(Resource, Default)]
pub(super) struct PendingUploads(HashSet<AssetId<Texture>>);

impl PendingUploads {
    pub(super) fn pixel_demand(&self) -> impl Iterator<Item = AssetId<Texture>> + '_ {
        self.0.iter().copied()
    }
}

pub(super) fn prepare_gpu(
    device: Option<Res<TextureDevice>>,
    textures: Res<Assets<Texture>>,
    pixels: Res<AssetViews<TexturePixels>>,
    mut gpu: ResMut<AssetViews<GpuTexture>>,
    mut events: MessageReader<AssetEvent<Texture>>,
    mut uploads: ResMut<PendingUploads>,
) {
    let Some(device) = device else { return };
    let pending = &mut uploads.0;
    if device.is_changed() {
        // A newly attached device cannot use any of the old device's bindings.
        gpu.invalidate_all();
        pending.clear();
        pending.extend(textures.ids());
    }
    for event in events.read() {
        match *event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                pending.insert(id);
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                pending.remove(&id);
            }
            AssetEvent::LoadedWithDependencies { .. } => {}
        }
    }
    let mut wrote = false;
    pending.retain(|&id| {
        let Some(source) = textures.get(id) else {
            return false;
        };
        let revision = textures.revision(id);
        if gpu.revision(id) == revision {
            return false;
        }
        // Pixel preparation services pending ids before this system runs.
        // Neither a missing server handle nor a stale mip chain ends the wait.
        let Some(levels) = pixels.get(id).filter(|_| pixels.revision(id) == revision) else {
            return true;
        };
        let Some(request) = gpu.begin(&textures, id) else {
            return false;
        };
        match GpuTexture::upload(&device.device, &device.queue, source, levels) {
            Ok(candidate) => {
                wrote = true;
                let _ = gpu.publish(&textures, request, candidate);
            }
            Err(error) => log::error!("Texture upload for {id:?} failed: {error}"),
        }
        false
    });
    if wrote {
        // Flush write_texture even when no surface is presented this tick.
        device.queue.submit([]);
    }
}

impl GpuTexture {
    pub fn bind_group(&self) -> &BindGroup {
        &self.bind_group
    }

    pub(crate) fn layout(&self) -> &BindGroupLayout {
        &self.layout
    }

    pub(crate) fn binding(&self) -> TextureBinding {
        self.binding
    }

    pub(crate) fn purple_fallback(device: &Device, queue: &Queue) -> Self {
        let size = Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        };
        let tex = device.create_texture(&TextureDescriptor {
            label: Some("Purple Fallback"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let purple: [u8; 4] = [128, 0, 128, 255];
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &purple,
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            size,
        );
        let view = tex.create_view(&TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("Purple Fallback Sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Nearest,
            min_filter: wgpu::FilterMode::Nearest,
            ..Default::default()
        });
        Self::bind(
            device,
            &view,
            &sampler,
            TextureBinding {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                sampler_type: wgpu::SamplerBindingType::NonFiltering,
            },
        )
    }

    fn upload(
        device: &Device,
        queue: &Queue,
        source: &Texture,
        pixels: &TexturePixels,
    ) -> anyhow::Result<Self> {
        let limit = device.limits().max_texture_dimension_2d;
        anyhow::ensure!(
            source.width <= limit && source.height <= limit,
            "texture dimensions exceed the device limit"
        );
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let candidate = Self::create_texture(device, queue, source, pixels);
        let validation = pollster::block_on(validation.pop());
        let memory = pollster::block_on(memory.pop());
        let internal = pollster::block_on(internal.pop());
        if let Some(error) = validation.or(memory).or(internal) {
            return Err(error.into());
        }
        Ok(candidate)
    }

    fn create_texture(
        device: &Device,
        queue: &Queue,
        texture_asset: &Texture,
        pixels: &TexturePixels,
    ) -> Self {
        let texture_dimension = (texture_asset.width, texture_asset.height);
        let wgpu_fmt: wgpu::TextureFormat = texture_asset.format.into();
        let texture_size = Extent3d {
            width: texture_dimension.0,
            height: texture_dimension.1,
            depth_or_array_layers: 1,
        };
        let tex_desc = TextureDescriptor {
            label: Some("Kairos Texture"),
            size: texture_size,
            mip_level_count: pixels.levels().len() as u32,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu_fmt,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        };
        let gpu_texture = device.create_texture(&tex_desc);

        // Write each mip level.
        for (level, level_data) in pixels.levels().iter().enumerate() {
            let level = level as u32;
            let level_w = (texture_dimension.0 >> level).max(1);
            let level_h = (texture_dimension.1 >> level).max(1);
            let block_bytes = texture_asset.format.block_byte_size();
            let (block_w, block_h) = texture_asset.format.block_dimensions();
            let blocks_per_row = level_w.div_ceil(block_w);
            let blocks_per_column = level_h.div_ceil(block_h);
            let bytes_per_row = block_bytes * blocks_per_row;

            // Get raw bytes from any PixelDatas variant (pure, never panics).
            let raw_bytes = level_data.as_bytes();

            queue.write_texture(
                TexelCopyTextureInfo {
                    texture: &gpu_texture,
                    mip_level: level,
                    origin: Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                raw_bytes,
                TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(blocks_per_column),
                },
                Extent3d {
                    width: level_w,
                    height: level_h,
                    depth_or_array_layers: 1,
                },
            );
        }
        let texture_view = gpu_texture.create_view(&TextureViewDescriptor::default());

        let sampler =
            device.create_sampler(&texture_asset.sampler.to_wgpu_descriptor("Texture Sampler"));
        Self::bind(
            device,
            &texture_view,
            &sampler,
            TextureBinding {
                sample_type: texture_asset.format.into(),
                sampler_type: texture_asset.format.into(),
            },
        )
    }

    fn bind(
        device: &Device,
        texture_view: &wgpu::TextureView,
        sampler: &wgpu::Sampler,
        binding: TextureBinding,
    ) -> Self {
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("Texture Bind Group Layout"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Texture {
                        sample_type: binding.sample_type,
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::FRAGMENT,
                    ty: BindingType::Sampler(binding.sampler_type),
                    count: None,
                },
            ],
        });

        let bind_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("Texture Bind Group"),
            layout: &layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(texture_view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(sampler),
                },
            ],
        });
        Self {
            bind_group,
            layout,
            binding,
        }
    }
}
