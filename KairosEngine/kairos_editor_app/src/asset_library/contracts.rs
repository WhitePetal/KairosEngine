//! The editor's built-in Asset Library type declarations.
//!
//! Registration is explicit: a type becomes library-safe only because its
//! [`AssetTypeContract`] is inserted here. The v1 dependency edges cover the
//! durable `AssetRef`s of the asset documents that exist today:
//!
//! * `material` → its `shader` (hard) and optional `texture`;
//! * `audio` → its `audio_source`.
//!
//! `shader`, `mesh`, `texture`, `audio_source` and `font` have no durable
//! references and declare an empty edge list. All of them still parse the
//! `.meta` settings into their loader's typed value and serialise that action
//! as the EntryDigest definition — the raw RON text never leaves this module.

use kairos_editor_asset_library::{
    AssetTypeContract, AssetTypeRegistry, ContentDigest, ContractError, DependencySpec,
    EntryDigest, FileDigest,
};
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

/// The editor's built-in registry of library-safe asset types.
pub(crate) fn builtin_contracts() -> AssetTypeRegistry {
    let mut registry = AssetTypeRegistry::new();

    registry.register(SimpleContract {
        asset_type: AssetTypeId::new("shader"),
        definition: typed_definition::<ShaderLoader>,
        loader_kind: typed_loader_kind::<ShaderLoader>,
    });
    registry.register(SimpleContract {
        asset_type: AssetTypeId::new("mesh"),
        definition: typed_definition::<MeshLoader>,
        loader_kind: typed_loader_kind::<MeshLoader>,
    });
    registry.register(SimpleContract {
        asset_type: AssetTypeId::new("texture"),
        definition: typed_definition::<TextureAssetLoader>,
        loader_kind: typed_loader_kind::<TextureAssetLoader>,
    });
    registry.register(SimpleContract {
        asset_type: AssetTypeId::new("audio_source"),
        definition: typed_definition::<AudioSourceLoader>,
        loader_kind: typed_loader_kind::<AudioSourceLoader>,
    });
    registry.register(SimpleContract {
        asset_type: AssetTypeId::new("font"),
        definition: typed_definition::<FontLoader>,
        loader_kind: typed_loader_kind::<FontLoader>,
    });
    registry.register(FnContract {
        asset_type: AssetTypeId::new("material"),
        definition: typed_definition::<MaterialLoader>,
        loader_kind: typed_loader_kind::<MaterialLoader>,
        dependencies: material_dependencies,
    });
    registry.register(FnContract {
        asset_type: AssetTypeId::new("audio"),
        definition: typed_definition::<AudioAssetLoader>,
        loader_kind: typed_loader_kind::<AudioAssetLoader>,
        dependencies: audio_dependencies,
    });
    registry
}

/// Compute the same versioned digest for scans, project comparisons and
/// verified library reads. Reuse the file hash already checked by the caller.
pub(crate) fn entry_digest(
    contract: &dyn AssetTypeContract,
    value: &[u8],
    meta: &[u8],
    digest: FileDigest,
) -> Result<EntryDigest, ContractError> {
    let definition = contract.definition(meta)?;
    let content = match contract.semantic_content_digest(value)? {
        Some(semantic) => ContentDigest::Semantic(semantic),
        None => ContentDigest::Bytes(*digest.as_bytes()),
    };
    Ok(EntryDigest::v1(contract.asset_type(), content, &definition))
}

/// Canonical definition bytes of a typed loader/processor action.
///
/// The `.meta` is deserialised into the loader's real settings type first, so
/// comments, whitespace and field order cannot reach the digest and defaults
/// are materialised by serde before the canonical RON serialisation.
fn typed_definition<L: AssetLoader>(meta_bytes: &[u8]) -> Result<Vec<u8>, ContractError> {
    let meta = AssetMeta::<L, ()>::deserialize(meta_bytes).map_err(|error| {
        ContractError::new(format!(
            "cannot parse the `.meta` settings as {}: {error}",
            L::loader_name()
        ))
    })?;
    // The runtime dispatches by the recorded loader name. Deserializing
    // settings alone also accepts Ignore, Process and unrelated loaders.
    if meta.asset.loader_name() != Some(L::loader_name()) {
        return Err(ContractError::new(format!(
            "expected a Load action for {}, found {}",
            L::loader_name(),
            meta.asset.loader_name().unwrap_or("a non-load action"),
        )));
    }
    let action = ron::ser::to_string(&meta.asset)
        .map_err(|error| ContractError::new(format!("cannot serialise the definition: {error}")))?;
    Ok(action.into_bytes())
}

fn typed_loader_kind<L: AssetLoader>(meta_bytes: &[u8]) -> Result<Option<String>, ContractError> {
    let meta = AssetMeta::<L, ()>::deserialize(meta_bytes).map_err(|error| {
        ContractError::new(format!(
            "cannot parse the `.meta` settings as {}: {error}",
            L::loader_name()
        ))
    })?;
    Ok(meta.asset.loader_name().map(str::to_owned))
}

fn type_id<T: ProjectAssetType>() -> AssetTypeId {
    AssetTypeId::new(T::PROJECT_ASSET_TYPE)
}

fn asset_edge(reference: AssetRef, expected_type: AssetTypeId) -> DependencySpec {
    DependencySpec::Asset {
        guid: reference.guid(),
        expected_type,
    }
}

fn toml_value<T: serde::de::DeserializeOwned>(
    value_bytes: &[u8],
    asset_type: &str,
) -> Result<T, ContractError> {
    let text = std::str::from_utf8(value_bytes)
        .map_err(|error| ContractError::new(format!("{asset_type} value is not UTF-8: {error}")))?;
    toml::from_str(text).map_err(|error| {
        ContractError::new(format!("cannot parse the {asset_type} value: {error}"))
    })
}

fn material_dependencies(
    value_bytes: &[u8],
    _meta_bytes: &[u8],
) -> Result<Vec<DependencySpec>, ContractError> {
    let material: SerializedMaterial = toml_value(value_bytes, "material")?;
    let mut dependencies = vec![asset_edge(material.shader, type_id::<ShaderAsset>())];
    if let Some(texture) = material.texture {
        dependencies.push(asset_edge(texture, AssetTypeId::new("texture")));
    }
    Ok(dependencies)
}

fn audio_dependencies(
    value_bytes: &[u8],
    _meta_bytes: &[u8],
) -> Result<Vec<DependencySpec>, ContractError> {
    let audio: SerializedAudioAsset = toml_value(value_bytes, "audio")?;
    Ok(vec![asset_edge(audio.source, type_id::<AudioSource>())])
}

struct SimpleContract {
    asset_type: AssetTypeId,
    definition: fn(&[u8]) -> Result<Vec<u8>, ContractError>,
    loader_kind: fn(&[u8]) -> Result<Option<String>, ContractError>,
}

impl AssetTypeContract for SimpleContract {
    fn asset_type(&self) -> &AssetTypeId {
        &self.asset_type
    }

    fn definition(&self, meta_bytes: &[u8]) -> Result<Vec<u8>, ContractError> {
        (self.definition)(meta_bytes)
    }

    fn loader_kind(&self, meta_bytes: &[u8]) -> Result<Option<String>, ContractError> {
        (self.loader_kind)(meta_bytes)
    }

    fn needs_dependency_value(&self) -> bool {
        false
    }

    fn dependencies(
        &self,
        _value_bytes: &[u8],
        _meta_bytes: &[u8],
    ) -> Result<Vec<DependencySpec>, ContractError> {
        Ok(Vec::new())
    }
}

struct FnContract {
    asset_type: AssetTypeId,
    definition: fn(&[u8]) -> Result<Vec<u8>, ContractError>,
    loader_kind: fn(&[u8]) -> Result<Option<String>, ContractError>,
    dependencies: fn(&[u8], &[u8]) -> Result<Vec<DependencySpec>, ContractError>,
}

impl AssetTypeContract for FnContract {
    fn asset_type(&self) -> &AssetTypeId {
        &self.asset_type
    }

    fn definition(&self, meta_bytes: &[u8]) -> Result<Vec<u8>, ContractError> {
        (self.definition)(meta_bytes)
    }

    fn loader_kind(&self, meta_bytes: &[u8]) -> Result<Option<String>, ContractError> {
        (self.loader_kind)(meta_bytes)
    }

    fn dependencies(
        &self,
        value_bytes: &[u8],
        meta_bytes: &[u8],
    ) -> Result<Vec<DependencySpec>, ContractError> {
        (self.dependencies)(value_bytes, meta_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_cover_the_current_project_asset_types() {
        let registry = builtin_contracts();
        for name in [
            "material",
            "texture",
            "shader",
            "mesh",
            "audio",
            "audio_source",
            "font",
        ] {
            assert!(registry.contains(&AssetTypeId::new(name)), "{name}");
        }
        assert!(!registry.contains(&AssetTypeId::new("unknown")));
    }

    #[test]
    fn material_definition_ignores_whitespace_and_field_order() {
        let registry = builtin_contracts();
        let contract = registry
            .get(&AssetTypeId::new("material"))
            .expect("material contract");
        let a = r#"(
    asset: Load(loader: "kairos_graphics::material::MaterialLoader", settings: ()),
    meta_format_version: "1.0",
    project: None,
)"#;
        // Same data, comments/whitespace and field order changed.
        let b = r#"// a comment
(
  project: None,
  meta_format_version: "1.0",
  asset: Load(settings: (), loader: "kairos_graphics::material::MaterialLoader"),
)"#;
        assert_eq!(
            contract.definition(a.as_bytes()).unwrap(),
            contract.definition(b.as_bytes()).unwrap()
        );
    }

    #[test]
    fn material_dependencies_name_both_durable_references() {
        let registry = builtin_contracts();
        let contract = registry.get(&AssetTypeId::new("material")).unwrap();
        let value = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../res/materials/demo_wall_green.mat"),
        )
        .expect("sample material");
        let dependencies = contract.dependencies(&value, b"").unwrap();
        assert_eq!(dependencies.len(), 2);
        assert!(matches!(
            &dependencies[0],
            DependencySpec::Asset { expected_type, .. } if expected_type.as_str() == "shader"
        ));
        assert!(matches!(
            &dependencies[1],
            DependencySpec::Asset { expected_type, .. } if expected_type.as_str() == "texture"
        ));
    }

    #[test]
    fn definition_changes_when_loader_settings_change() {
        // Texture settings are real typed settings: changing one changes the
        // normalized definition (and therefore the EntryDigest).
        let registry = builtin_contracts();
        let contract = registry.get(&AssetTypeId::new("texture")).unwrap();
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../res/textures/kairos_texture.png.meta");
        let meta = std::fs::read_to_string(path).unwrap();
        let changed = meta.replace("width: 2048", "width: 1024");
        assert_ne!(
            contract.definition(meta.as_bytes()).unwrap(),
            contract.definition(changed.as_bytes()).unwrap()
        );
    }
}

#[cfg(test)]
mod texture_baseline {
    use super::*;
    use kairos_engine::asset::meta::AssetAction;
    use kairos_engine::graphics::texture::TextureSettings;

    const SIDE: &[u8] = include_bytes!("../../../res/textures/demo_floor.png.meta");

    #[test]
    fn legacy_texture_definition_digest_and_product() {
        let registry = builtin_contracts();
        let contract = registry.get(&AssetTypeId::new("texture")).unwrap();
        let source = include_bytes!("../../../res/textures/demo_floor.png");
        let definition = contract.definition(SIDE).unwrap();
        let digest = entry_digest(
            contract.as_ref(),
            source,
            SIDE,
            FileDigest::from_bytes(source),
        )
        .unwrap();
        let meta = AssetMeta::<TextureAssetLoader, ()>::deserialize(SIDE).unwrap();
        let AssetAction::Load { settings, .. } = meta.asset else {
            panic!()
        };
        let (resolved, chain) = TextureSettings::convert_source(source, &settings).unwrap();
        let product = TextureSettings::serialize_pixel_datas(&chain);
        assert_eq!(
            (resolved.width, resolved.height, chain.len(), product.len()),
            (1024, 1024, 11, 5592404)
        );
        let restored =
            TextureSettings::deserialize_pixel_datas(&product, 1024, 1024, 10., settings.format)
                .unwrap();
        assert_eq!(TextureSettings::serialize_pixel_datas(&restored), product);
        assert_eq!(definition, br#"Load(loader:"kairos_graphics::texture::TextureAssetLoader",settings:(width:1024,height:1024,format:Rgba8Unorm,sampler:(filter_mode:Linear,address_mode_u:Repeat,address_mode_v:Repeat,address_mode_w:Repeat,mipmap:Some((filter:Linear,anisotropy_clamp:4,lod_min_clamp:0.0,lod_max_clamp:10.0)),compare:None,border_color:None)))"#);
        assert_eq!(
            digest.to_string(),
            "kairos.entry-digest.v1:cd6949a459a21f2e4b063c633542bb540d8ffc87acc55f738e1e211717f0e4df"
        );
        assert_eq!(
            blake3::hash(&product).to_hex().as_str(),
            "41d064a2d2bae24b6464e6352b2d68e5da9b063bcc548bbe913fa9c79bc60167"
        );
    }

    #[test]
    fn legacy_one_zero_axis_and_high_precision_gradient() {
        use image::{ImageBuffer, ImageFormat, Luma};
        let gradient = ImageBuffer::from_fn(37, 13, |x, y| Luma([((x + 37 * y) * 127) as u16]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        gradient.write_to(&mut bytes, ImageFormat::Png).unwrap();
        let mut settings = TextureSettings::default();
        settings.height = 9;
        let (resolved, chain) =
            TextureSettings::convert_source(bytes.get_ref(), &settings).unwrap();
        assert_eq!((resolved.width, resolved.height), (37, 9));
        assert_eq!(chain[0].byte_len(), 37 * 9 * 4);
        let registry = builtin_contracts();
        let contract = registry.get(&AssetTypeId::new("texture")).unwrap();
        assert!(contract.definition(b"(asset:Load(settings:(").is_err());
    }
}
