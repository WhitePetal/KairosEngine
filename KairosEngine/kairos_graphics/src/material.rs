use std::path::Path;

use kairos_asset::project::AssetRef;
use kairos_asset::{
    Asset, AssetLoader, AssetWorldExt, Handle, LoadContext, Reader, UntypedAssetId,
    VisitAssetDependencies,
};
use kairos_ecs::error::KairosError;
use kairos_ecs::world::World;
use kairos_tasks::ConditionalSendFuture;
use serde::{Deserialize, Serialize};

use crate::{
    consts::MATERIAL_ASSETS_CAPACITY, render_state::RenderState, shader::ShaderAsset,
    texture::Texture,
};

#[cfg(test)]
mod test;

/// The editable, serialized form of a `.mat` asset file: durable references to
/// its shader and optional texture, plus its render state.
///
/// Its dependencies are durable references, not filesystem paths. The runtime
/// [`Material`] is a resolved view of this file and owns handles for the
/// same referenced assets; it is never a second project asset.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerializedMaterial {
    /// The Shader asset this material uses.
    pub shader: AssetRef,
    /// The optional default Texture asset for this material.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<AssetRef>,
    /// Fixed-function render state.
    pub render_state: RenderState,
}

impl SerializedMaterial {
    /// Reads the serialized material from its `.mat` TOML file.
    pub fn load_from_file(path: &Path) -> Result<Self, KairosError> {
        let bytes = std::fs::read(path)?;
        Ok(toml::from_slice(&bytes)?)
    }

    /// Writes this serialized material back to its `.mat` TOML file.
    pub fn save_to_file(&self, path: &Path) -> Result<(), KairosError> {
        std::fs::write(path, toml::to_string(self)?)?;
        Ok(())
    }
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

#[kairos_file_family::file_family(
    id = "material",
    extensions = ["mat"],
    search_aliases = [],
    icon = "material.png",
    thumbnail = false,
    delete_confirm = true,
    open = system_default,
    create = &[],
    role = project_asset,
    asset_type = "material"
)]
impl Asset for Material {}
impl VisitAssetDependencies for Material {
    fn visit_dependencies(&self, visit: &mut impl FnMut(UntypedAssetId)) {
        self.shader.visit_dependencies(visit);
        self.texture.visit_dependencies(visit);
    }
}

/// Loads a `.mat` asset file and resolves its durable references into handles,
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
            let serialized_material: SerializedMaterial = toml::from_slice(&bytes)?;

            let shader = load_context
                .try_load_ref::<ShaderAsset>(serialized_material.shader)
                .map_err(|error| KairosError::error(error.to_string()))?;
            let texture = serialized_material
                .texture
                .map(|reference| {
                    load_context
                        .try_load_ref::<Texture>(reference)
                        .map_err(|error| KairosError::error(error.to_string()))
                })
                .transpose()?;

            Ok(Material {
                shader: Some(shader),
                render_state: serialized_material.render_state,
                texture,
            })
        }
    }

    fn extensions(&self) -> &[&str] {
        &["mat"]
    }
}

/// Registers the [`Material`] asset and its [`MaterialLoader`] with the core.
///
/// Must run after [`kairos_asset::install`], which creates the
/// `AssetServer` and the `AssetStages` this reads.
pub fn install(world: &mut World) {
    world.init_asset_with_capacity::<Material>(MATERIAL_ASSETS_CAPACITY);
    world.register_asset_loader(MaterialLoader);
}
