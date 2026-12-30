//! Typed metadata and durable edges shared by editor queries and library contracts.
//! Library admission, hashing and publication are decided by the library adapter.
use kairos_editor_core::asset_database::AssetIdentity;
use kairos_engine::asset::project::{AssetRef, AssetTypeId, ProjectAssetType};
use kairos_engine::asset::{AssetLoader, AssetMeta};
use kairos_engine::audio::audio::{
    AudioAssetLoader, AudioSource, AudioSourceLoader, SerializedAudioAsset,
};
use kairos_engine::graphics::material::{MaterialLoader, SerializedMaterial};
use kairos_engine::graphics::mesh::MeshLoader;
use kairos_engine::graphics::shader::{ShaderAsset, ShaderLoader};
use kairos_engine::graphics::texture::TextureAssetLoader;
use kairos_engine::kairos_ui::font::FontLoader;

type Edges = fn(&[u8]) -> Result<Vec<AssetIdentity>, String>;
pub(crate) struct AssetType {
    pub validate: fn(&[u8]) -> Result<(), String>,
    pub definition: fn(&[u8]) -> Result<Vec<u8>, String>,
    pub loader_kind: fn(&[u8]) -> Result<Option<String>, String>,
    pub edges: Option<Edges>,
}
fn typed<L: AssetLoader>(edges: Option<Edges>) -> AssetType {
    AssetType {
        validate: |bytes| validated::<L>(bytes).map(drop),
        definition: typed_definition::<L>,
        loader_kind: typed_loader_kind::<L>,
        edges,
    }
}
pub(crate) fn lookup(name: &str) -> Option<AssetType> {
    Some(match name {
        "shader" => typed::<ShaderLoader>(None),
        "mesh" => typed::<MeshLoader>(None),
        "texture" => typed::<TextureAssetLoader>(None),
        "audio_source" => typed::<AudioSourceLoader>(None),
        "font" => typed::<FontLoader>(None),
        "material" => typed::<MaterialLoader>(Some(material_dependencies)),
        "audio" => typed::<AudioAssetLoader>(Some(audio_dependencies)),
        _ => return None,
    })
}

fn parse_meta<L: AssetLoader>(meta_bytes: &[u8]) -> Result<AssetMeta<L, ()>, String> {
    AssetMeta::<L, ()>::deserialize(meta_bytes).map_err(|error| {
        format!(
            "cannot parse the `.meta` settings as {}: {error}",
            L::loader_name()
        )
    })
}

fn validated<L: AssetLoader>(meta_bytes: &[u8]) -> Result<AssetMeta<L, ()>, String> {
    let meta = parse_meta::<L>(meta_bytes)?;
    // The runtime dispatches by the recorded loader name. Deserializing
    // settings alone also accepts Ignore, Process and unrelated loaders.
    if meta.asset.loader_name() != Some(L::loader_name()) {
        return Err(format!(
            "expected a Load action for {}, found {}",
            L::loader_name(),
            meta.asset.loader_name().unwrap_or("a non-load action"),
        ));
    }
    Ok(meta)
}

fn typed_definition<L: AssetLoader>(meta_bytes: &[u8]) -> Result<Vec<u8>, String> {
    let meta = validated::<L>(meta_bytes)?;
    let action = ron::ser::to_string(&meta.asset)
        .map_err(|error| format!("cannot serialise the definition: {error}"))?;
    Ok(action.into_bytes())
}

fn typed_loader_kind<L: AssetLoader>(meta_bytes: &[u8]) -> Result<Option<String>, String> {
    let meta = parse_meta::<L>(meta_bytes)?;
    Ok(meta.asset.loader_name().map(str::to_owned))
}

fn type_id<T: ProjectAssetType>() -> AssetTypeId {
    AssetTypeId::new(T::PROJECT_ASSET_TYPE)
}

fn asset_edge(reference: AssetRef, expected_type: AssetTypeId) -> AssetIdentity {
    AssetIdentity {
        guid: reference.guid(),
        asset_type: expected_type,
    }
}

fn toml_value<T: serde::de::DeserializeOwned>(
    value_bytes: &[u8],
    asset_type: &str,
) -> Result<T, String> {
    let text = std::str::from_utf8(value_bytes)
        .map_err(|error| format!("{asset_type} value is not UTF-8: {error}"))?;
    toml::from_str(text).map_err(|error| format!("cannot parse the {asset_type} value: {error}"))
}

fn material_dependencies(value_bytes: &[u8]) -> Result<Vec<AssetIdentity>, String> {
    let material: SerializedMaterial = toml_value(value_bytes, "material")?;
    let mut dependencies = vec![asset_edge(material.shader, type_id::<ShaderAsset>())];
    if let Some(texture) = material.texture {
        dependencies.push(asset_edge(texture, AssetTypeId::new("texture")));
    }
    Ok(dependencies)
}

fn audio_dependencies(value_bytes: &[u8]) -> Result<Vec<AssetIdentity>, String> {
    let audio: SerializedAudioAsset = toml_value(value_bytes, "audio")?;
    Ok(vec![asset_edge(audio.source, type_id::<AudioSource>())])
}
