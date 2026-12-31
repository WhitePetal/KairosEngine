use std::sync::Arc;

use futures_lite::AsyncWriteExt;
use kairos_asset::{
    Asset, AssetLoader, AssetProcessor, AssetWorldExt, LoadContext, Process, ProcessContext,
    ProcessError, Reader, ResidencyPolicy, VisitAssetDependencies, Writer,
};
use kairos_ecs::error::KairosError;
use kairos_ecs::world::World;
use kairos_tasks::ConditionalSendFuture;
use serde::{Deserialize, Serialize};

use crate::consts::TEXTURE_ASSETS_CAPACITY;

pub mod format;
pub mod sampler;

mod gpu;
mod serialize;
mod views;
pub(crate) use gpu::TextureBinding;
pub use gpu::{GpuTexture, install_device};
pub use views::{TextureDataError, TexturePixels};

#[cfg(test)]
mod test;

pub use format::{ColorFormat, PixelDatas, TextureFormat};
use sampler::SamplerConfig;

/// Power-of-two size presets for texture dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::EnumIter)]
pub enum TextureMaxSize {
    Size2 = 2,
    Size4 = 4,
    Size8 = 8,
    Size16 = 16,
    Size32 = 32,
    Size64 = 64,
    Size128 = 128,
    Size256 = 256,
    Size512 = 512,
    Size1024 = 1024,
    Size2048 = 2048,
    Size4096 = 4096,
}

impl TextureMaxSize {
    pub fn as_u32(self) -> u32 {
        self as u32
    }
}

/// Pick the smallest `TextureMaxSize` >= `max(width, height)`.
pub fn find_texture_max_size(width: u32, height: u32) -> TextureMaxSize {
    use strum::IntoEnumIterator;
    let max_side = width.max(height);
    for size in TextureMaxSize::iter() {
        if size.as_u32() >= max_side {
            return size;
        }
    }
    TextureMaxSize::Size4096
}

/// The settings of a texture's processing and loading.
///
/// The same value is both [`TextureProcessor::Settings`] — the per-asset
/// configuration carried in the source `.meta` and editable by the inspector —
/// and [`TextureLoader::Settings`] — the resolved description of the product,
/// written into the processed `.meta`. A zero `width`/`height` means "keep the
/// source image's dimension"; the processor resolves it before writing the
/// product, so the loader always sees concrete dimensions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextureSettings {
    /// Output width in pixels; `0` keeps the source image's width.
    pub width: u32,
    /// Output height in pixels; `0` keeps the source image's height.
    pub height: u32,
    /// GPU texture format the product is encoded in.
    pub format: ColorFormat,
    /// Sampler configuration (filter, wrap, mipmap, etc.).
    pub sampler: SamplerConfig,
    /// Override the default lifetime of decoded pixels on rebuildable sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_residency: Option<ResidencyPolicy>,
}

impl Default for TextureSettings {
    fn default() -> Self {
        Self {
            width: 0,
            height: 0,
            format: ColorFormat::Rgba8Unorm,
            sampler: SamplerConfig::default(),
            pixel_residency: None,
        }
    }
}

/// The logical texture. Dimensions, encoding and the recovery source belong
/// to one revision. A consumer needing a mip chain holds a `Handle<TexturePixels>`.
#[derive(Debug, Clone)]
pub struct Texture {
    settings: TextureSettings,
    source: PixelSource,
}

#[derive(Debug, Clone)]
enum PixelSource {
    // The accepted compressed bytes let us recover exactly this revision even
    // if a subsequent file edit is incomplete or fails to load.
    Png {
        bytes: Arc<[u8]>,
        initial: Option<TexturePixels>,
    },
    // Runtime and headerless baked textures have no smaller recovery input.
    Resident(TexturePixels),
}

impl std::ops::Deref for Texture {
    type Target = TextureSettings;

    fn deref(&self) -> &TextureSettings {
        &self.settings
    }
}

impl Texture {
    /// Build a runtime texture from an already encoded mip chain.
    pub fn from_pixels(
        settings: TextureSettings,
        data: Vec<PixelDatas>,
    ) -> Result<Self, TextureDataError> {
        let pixels = TexturePixels::try_new(&settings, data)?;
        Ok(Self {
            settings,
            source: PixelSource::Resident(pixels),
        })
    }

    /// Build a standalone preview using the same conversion as a loaded PNG.
    pub fn from_image(
        image: image::DynamicImage,
        settings: &TextureSettings,
    ) -> Result<Self, TextureDataError> {
        let (resolved, data) = TextureSettings::convert_image(image, settings)?;
        Self::from_pixels(resolved, data)
    }

    /// Direct access for a standalone texture created with [`Self::from_pixels`].
    /// Loaded PNGs use the world's `AssetViews<TexturePixels>` instead.
    pub fn resident_pixels(&self) -> Option<&TexturePixels> {
        match &self.source {
            PixelSource::Resident(pixels) => Some(pixels),
            PixelSource::Png { .. } => None,
        }
    }
}

#[kairos_file_family::file_family(
    id = "texture",
    extensions = ["png"],
    search_aliases = [],
    icon = "texture.png",
    thumbnail = true,
    delete_confirm = true,
    open = sniffed(ImageEditor, system_default),
    create = &[],
    role = project_asset
)]
impl Asset for Texture {}
impl VisitAssetDependencies for Texture {}

/// Loads the **processed** [`Texture`] produced by [`TextureProcessor`].
///
/// This is the processor's [`OutputLoader`](Process::OutputLoader): the product
/// is the concatenated mip chain, and the dimensions, format, and sampler live
/// in the settings carried by the product's `.meta`; the loader needs no
/// descriptor file and no companion.
#[derive(Debug)]
pub struct TextureLoader;

impl AssetLoader for TextureLoader {
    type Asset = Texture;
    type Settings = TextureSettings;
    type Error = KairosError;

    fn load(
        &self,
        reader: &mut dyn Reader,
        settings: &TextureSettings,
        _load_context: &mut LoadContext,
    ) -> impl ConditionalSendFuture<Output = Result<Texture, KairosError>> {
        async move {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;

            let lod_max_clamp = settings
                .sampler
                .mipmap
                .as_ref()
                .map(|mipmap| mipmap.lod_max_clamp)
                .unwrap_or(0.0);
            let data = TextureSettings::deserialize_pixel_datas(
                &bytes,
                settings.width,
                settings.height,
                lod_max_clamp,
                settings.format,
            )?;

            Ok(Texture::from_pixels(settings.clone(), data)?)
        }
    }

    fn extensions(&self) -> &[&str] {
        &["texture_bin"]
    }
}

/// Loads the canonical texture asset directly from its source image.
///
/// The settings in the `.meta` sidecar are the same [`TextureSettings`] the
/// inspector edits: decode, resize and mip generation happen here, producing
/// the runtime [`Texture`] view. Nothing is written beside the source and no
/// second asset identity is created; the old offline processor and its
/// `Library/` product remain a lower-level path for hosts that explicitly bake.
#[derive(Debug)]
pub struct TextureAssetLoader;

impl AssetLoader for TextureAssetLoader {
    type Asset = Texture;
    type Settings = TextureSettings;
    type Error = KairosError;

    fn load(
        &self,
        reader: &mut dyn Reader,
        settings: &TextureSettings,
        _load_context: &mut LoadContext,
    ) -> impl ConditionalSendFuture<Output = Result<Texture, KairosError>> {
        async move {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            let (resolved, pixels) = TextureSettings::decode_pixels(&bytes, settings)
                .map_err(|error| KairosError::error(error.to_string()))?;
            Ok(Texture {
                settings: resolved,
                source: PixelSource::Png {
                    bytes: bytes.into(),
                    initial: Some(pixels),
                },
            })
        }
    }

    fn extensions(&self) -> &[&str] {
        &["png"]
    }
}

/// Turns a source image into the processed [`Texture`] product.
///
/// The low-level [`Process`] shell around the retained conversion algorithm
/// ([`TextureSettings::convert_source`]): decode, resize, mip, encode. It reads
/// the source bytes through the [`ProcessContext`] and writes only the encoded
/// mip chain, returning the resolved settings the product `.meta` records.
pub struct TextureProcessor;

impl Process for TextureProcessor {
    type Settings = TextureSettings;
    type OutputLoader = TextureLoader;

    fn process(
        &self,
        context: &mut ProcessContext,
        settings: &Self::Settings,
        writer: &mut Writer,
    ) -> impl ConditionalSendFuture<Output = Result<TextureSettings, ProcessError>> {
        async move {
            let mut bytes = Vec::new();
            context
                .asset_reader()
                .read_to_end(&mut bytes)
                .await
                .map_err(|error| ProcessError::AssetReaderError {
                    path: context.path().clone(),
                    err: error.into(),
                })?;

            let (resolved, pixels) = TextureSettings::decode_pixels(&bytes, settings)
                .map_err(|error| ProcessError::AssetTransformError(error.into()))?;

            let encoded = TextureSettings::serialize_pixel_datas(pixels.levels());
            writer
                .write_all(&encoded)
                .await
                .map_err(|error| ProcessError::AssetWriterError {
                    path: context.path().clone(),
                    err: error.into(),
                })?;

            Ok(resolved)
        }
    }
}

/// Registers the [`Texture`] asset and its [`TextureLoader`] with the core.
///
/// Must run after [`kairos_asset::install`], which creates the
/// `AssetServer` and the `AssetStages` this reads.
pub fn install(world: &mut World) {
    world.init_asset_with_capacity::<Texture>(TEXTURE_ASSETS_CAPACITY);
    views::install(world);
    world.register_asset_loader(TextureLoader);
    world.register_asset_loader(TextureAssetLoader);
}

/// Registers [`TextureProcessor`] with the processor and makes it the default
/// for `.png` sources.
///
/// Called by the graphics install when the host runs in layout ②; a host with no
/// processor has nothing to register against.
pub fn install_processor(processor: &AssetProcessor) {
    processor.register_processor(TextureProcessor);
    processor.set_default_processor::<TextureProcessor>("png");
}
