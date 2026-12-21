use std::path::PathBuf;

use kairos_asset::project::{AssetRef, ProjectAssetType};
use kairos_asset::{
    Asset, AssetLoader, AssetWorldExt, Handle, LoadContext, Reader, UntypedAssetId,
    VisitAssetDependencies,
};
use kairos_ecs::error::KairosError;
use kairos_ecs::world::World;
use kairos_tasks::ConditionalSendFuture;
use serde::{Deserialize, Serialize};

use crate::{
    consts::{MATERIAL_ASSETS_CAPACITY, SERIALIZED_MATERIAL_ASSETS_CAPACITY},
    render_state::RenderState,
    shader::ShaderAsset,
    texture::Texture,
};

#[cfg(test)]
mod test;

mod serialize;

/// The canonical, persisted Material asset document.
///
/// Its dependencies are durable references, not filesystem paths. The runtime
/// [`Material`] is a resolved view of this document and owns handles for the
/// same referenced assets; it is never a second project asset.
///
/// [`SerializedMaterial`] remains the legacy path-based inspector document.
/// New files use this type; the old editor can be retired without changing the
/// identity model.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MaterialAsset {
    /// The Shader asset this material uses.
    pub shader: AssetRef,
    /// The optional default Texture asset for this material.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<AssetRef>,
    /// Fixed-function render state.
    pub render_state: RenderState,
}

/// The legacy path-based form of a `.mat` file: the shader and texture it names
/// by path, plus the fixed-function render state.
///
/// New/current material files use [`MaterialAsset`] (durable asset references).
/// This type remains only for the legacy path-based editor and its loader;
/// keeping it compiling does not make it a current asset format. It is not the
/// material's identity, and no project record is derived from it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerializedMaterial {
    pub source_path: PathBuf,
    pub shader_path: PathBuf,
    pub render_state: RenderState,
    pub texture_path: Option<PathBuf>,
}

/// The resolved runtime material the render pipeline draws with: the shader and
/// texture handles are strong handles into the asset stores, so
/// a live [`Material`] keeps its dependencies loaded.
#[derive(Debug, Clone)]
pub struct Material {
    pub shader: Option<Handle<ShaderAsset>>,
    pub render_state: RenderState,
    pub texture: Option<Handle<Texture>>,
}

impl Default for Material {
    fn default() -> Self {
        Self {
            shader: None,
            render_state: RenderState::default(),
            texture: None,
        }
    }
}

impl Asset for Material {}
impl ProjectAssetType for Material {
    const PROJECT_ASSET_TYPE: &'static str = "material";
}
impl VisitAssetDependencies for Material {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        self.shader.visit_dependencies(visit);
        self.texture.visit_dependencies(visit);
    }
}

/// Loads a `.mat` document and resolves its durable references into handles,
/// declaring both as dependencies through [`LoadContext::try_load_ref`].
#[derive(Debug)]
pub struct MaterialLoader;

impl AssetLoader for MaterialLoader {
    type Asset = Material;
    type Settings = ();
    type Error = KairosError;

    fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        load_context: &mut LoadContext,
    ) -> impl ConditionalSendFuture<Output = Result<Material, KairosError>> {
        async move {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            let document: MaterialAsset = toml::from_slice(&bytes)?;

            let shader = load_context
                .try_load_ref::<ShaderAsset>(document.shader)
                .map_err(|error| KairosError::error(error.to_string()))?;
            let texture = document
                .texture
                .map(|reference| {
                    load_context
                        .try_load_ref::<Texture>(reference)
                        .map_err(|error| KairosError::error(error.to_string()))
                })
                .transpose()?;

            Ok(Material {
                shader: Some(shader),
                render_state: document.render_state,
                texture,
            })
        }
    }

    fn extensions(&self) -> &[&str] {
        &["mat"]
    }
}

impl Asset for SerializedMaterial {}
impl ProjectAssetType for SerializedMaterial {
    const PROJECT_ASSET_TYPE: &'static str = "material";
}
impl VisitAssetDependencies for SerializedMaterial {}

/// Legacy loader for the old path-based [`SerializedMaterial`] document,
/// without resolving the shader or texture.
///
/// Current `.mat` files use [`MaterialAsset`] and [`MaterialLoader`]. This
/// loader stays only so the old editor keeps compiling until it is retired.
#[derive(Debug)]
pub struct SerializedMaterialLoader;

impl AssetLoader for SerializedMaterialLoader {
    type Asset = SerializedMaterial;
    type Settings = ();
    type Error = KairosError;

    fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        load_context: &mut LoadContext,
    ) -> impl ConditionalSendFuture<Output = Result<SerializedMaterial, KairosError>> {
        async move {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            let mut serialized: SerializedMaterial = toml::from_slice(&bytes)?;
            // The `.mat` file is the source of truth for this field, but a file
            // need not carry it; fall back to the path the asset server knows.
            if serialized.source_path.as_os_str().is_empty() {
                serialized.source_path = load_context.path().path().to_path_buf();
            }
            Ok(serialized)
        }
    }

    /// This loader is resolved by asset type, never by extension: the `.mat`
    /// extension is claimed by [`MaterialLoader`], and both are always loaded
    /// with an explicit asset type.
    fn extensions(&self) -> &[&str] {
        &[]
    }
}

/// Registers the [`Material`] and [`SerializedMaterial`] assets and their
/// loaders with the core.
///
/// Must run after [`kairos_asset::install`], which creates the
/// `AssetServer` and the `AssetStages` this reads.
pub fn install(world: &mut World) {
    world.init_asset_with_capacity::<Material>(MATERIAL_ASSETS_CAPACITY);
    world.init_asset_with_capacity::<SerializedMaterial>(SERIALIZED_MATERIAL_ASSETS_CAPACITY);
    world.register_asset_loader(MaterialLoader);
    world.register_asset_loader(SerializedMaterialLoader);
}
