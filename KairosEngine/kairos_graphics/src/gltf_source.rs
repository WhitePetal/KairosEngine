//! What a glTF source file contains — the entries an importer turns into
//! independent assets.
//!
//! A `.glb` is a *source file*, not a mesh. It can hold meshes, materials,
//! images (textures), skins (skeletons), animation clips, cameras and scenes
//! all at once. This module enumerates those entities: their
//! [`AssetKind`](kairos_asset::import::AssetKind), their source locator and
//! their display name. Turning each into an editable asset file (and
//! deciding its identity) is the importer's job, not this enumeration's.
//!
//! A locator is a stable slot description such as `mesh/0` — an index into the
//! source file's entity array. It is a matching hint, never an identity:
//! the identity travels separately, in the entity's `extras` under
//! [`KAIROS_GUID_EXTRA`] when a previous export wrote it there.

use gltf::json::Extras;
use kairos_asset::import::{AssetGuid, AssetKind, ImportCandidate, SourceLocator};

/// The glTF `extras` key under which an export writes an asset's
/// [`AssetGuid`].
///
/// A glTF document has no stable ids of its own. Keeping the id beside the
/// entity it names lets a reimport find the same asset after a rename or a
/// reorder. The fallback when a tool drops `extras` is the import record's
/// locator and fingerprint — never a name or an array position alone.
pub const KAIROS_GUID_EXTRA: &str = "kairos_asset_guid";

/// One asset entity found inside a glTF source file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GltfEntry {
    /// What the entity is, semantically.
    pub kind: AssetKind,
    /// The display name, read from the source or generated when it has none.
    pub name: String,
    /// `kind/index` inside this source file — a matching hint, not an id.
    pub locator: SourceLocator,
    /// The asset identity a previous export wrote into the entity's `extras`.
    pub guid: Option<AssetGuid>,
}

impl From<GltfEntry> for ImportCandidate {
    fn from(entry: GltfEntry) -> Self {
        Self {
            kind: entry.kind,
            name: entry.name,
            locator: entry.locator,
            guid: entry.guid,
        }
    }
}

/// Enumerates the asset entities a glTF or GLB source file contains.
///
/// This only reads the document's structure: it does not decode vertex data or
/// images, and it attaches no fingerprint. The result order is fixed by kind
/// (meshes, materials, images, skins, animations, cameras, scenes) and then by
/// the entity's index in the document.
pub fn inventory(bytes: &[u8]) -> Result<Vec<GltfEntry>, gltf::Error> {
    let gltf = gltf::Gltf::from_slice(bytes)?;
    Ok(inventory_document(gltf.document.as_json()))
}

/// The document-level half of [`inventory`], for callers that already hold a
/// parsed glTF document.
pub fn inventory_document(root: &gltf::json::Root) -> Vec<GltfEntry> {
    let mut entries = Vec::new();

    collect(
        &mut entries,
        &root.meshes,
        AssetKind::Mesh,
        "mesh",
        |mesh| mesh.name.as_deref(),
        |mesh| &mesh.extras,
    );
    collect(
        &mut entries,
        &root.materials,
        AssetKind::Material,
        "material",
        |material| material.name.as_deref(),
        |material| &material.extras,
    );
    collect(
        &mut entries,
        &root.images,
        AssetKind::Texture,
        "image",
        |image| image.name.as_deref(),
        |image| &image.extras,
    );
    collect(
        &mut entries,
        &root.skins,
        AssetKind::Skeleton,
        "skin",
        |skin| skin.name.as_deref(),
        |skin| &skin.extras,
    );
    collect(
        &mut entries,
        &root.animations,
        AssetKind::AnimationClip,
        "animation",
        |animation| animation.name.as_deref(),
        |animation| &animation.extras,
    );
    collect(
        &mut entries,
        &root.cameras,
        AssetKind::Camera,
        "camera",
        |camera| camera.name.as_deref(),
        |camera| &camera.extras,
    );
    if let Some(lights) = root
        .extensions
        .as_ref()
        .and_then(|extensions| extensions.khr_lights_punctual.as_ref())
    {
        collect(
            &mut entries,
            &lights.lights,
            AssetKind::Light,
            "light",
            |light| light.name.as_deref(),
            |light| &light.extras,
        );
    }
    collect(
        &mut entries,
        &root.scenes,
        AssetKind::Model,
        "scene",
        |scene| scene.name.as_deref(),
        |scene| &scene.extras,
    );

    entries
}

fn collect<T>(
    out: &mut Vec<GltfEntry>,
    items: &[T],
    kind: AssetKind,
    segment: &str,
    name: impl Fn(&T) -> Option<&str>,
    extras: impl Fn(&T) -> &Extras,
) {
    for (index, item) in items.iter().enumerate() {
        out.push(GltfEntry {
            kind,
            name: name(item)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{} {index}", kind.label())),
            locator: SourceLocator::new(format!("{segment}/{index}")),
            guid: guid_from_extras(extras(item)),
        });
    }
}

fn guid_from_extras(extras: &Extras) -> Option<AssetGuid> {
    let raw = extras.as_ref()?;
    let value: serde_json::Value = serde_json::from_str(raw.get()).ok()?;
    value.get(KAIROS_GUID_EXTRA)?.as_str()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(name: &str) -> Vec<u8> {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../res/models")
            .join(name);
        std::fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    #[test]
    fn the_committed_glbs_each_hold_a_mesh_and_its_scene_model() {
        for name in ["Ball.glb", "Plane.glb", "Suzanne.glb", "Cube.glb"] {
            let entries =
                inventory(&sample(name)).unwrap_or_else(|error| panic!("{name}: {error}"));

            assert_eq!(
                entries
                    .iter()
                    .map(|entry| (entry.kind, entry.locator.as_str()))
                    .collect::<Vec<_>>(),
                [(AssetKind::Mesh, "mesh/0"), (AssetKind::Model, "scene/0"),],
                "{name}"
            );
            assert!(entries.iter().all(|entry| !entry.name.is_empty()));
            assert!(entries.iter().all(|entry| entry.guid.is_none()));
        }
    }

    #[test]
    fn every_entity_array_gets_its_own_kind_and_locator() {
        let gltf = gltf::Gltf::from_slice(&sample("Ball.glb")).unwrap();
        let mut root = gltf.document.as_json().clone();

        root.materials.push(Default::default());
        root.materials[0].name = Some("Paint".to_owned());
        root.materials[0].extras = Some(
            serde_json::value::RawValue::from_string(
                r#"{"kairos_asset_guid":"00000000-0000-4000-8000-000000000001"}"#.to_owned(),
            )
            .unwrap(),
        );

        let entries = inventory_document(&root);
        let material = entries
            .iter()
            .find(|entry| entry.kind == AssetKind::Material)
            .unwrap();
        assert_eq!(material.name, "Paint");
        assert_eq!(material.locator.as_str(), "material/0");
        assert_eq!(
            material.guid,
            Some(
                "00000000-0000-4000-8000-000000000001"
                    .parse::<AssetGuid>()
                    .unwrap()
            )
        );

        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.locator.as_str())
                .collect::<Vec<_>>(),
            ["mesh/0", "material/0", "scene/0"]
        );
    }

    #[test]
    fn an_unnamed_entity_gets_a_kind_indexed_fallback_name() {
        let gltf = gltf::Gltf::from_slice(&sample("Ball.glb")).unwrap();
        let mut root = gltf.document.as_json().clone();
        root.meshes[0].name = None;
        root.materials.push(Default::default());
        let entries = inventory_document(&root);
        assert_eq!(entries[0].name, "Mesh 0");
        assert_eq!(entries[1].name, "Material 0");
    }

    #[test]
    fn a_khr_lights_punctual_light_is_inventoried_too() {
        let document = br#"{"asset":{"version":"2.0"},"extensionsUsed":["KHR_lights_punctual"],"extensions":{"KHR_lights_punctual":{"lights":[{"name":"Sun","type":"directional"}]}}}"#;
        let entries = inventory(document).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, AssetKind::Light);
        assert_eq!(entries[0].locator.as_str(), "light/0");
        assert_eq!(entries[0].name, "Sun");
    }

    #[test]
    fn invalid_bytes_are_an_error_not_an_empty_inventory() {
        assert!(inventory(b"not a glTF document").is_err());
    }
}
