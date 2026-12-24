//! The glTF implementation of the source-format import seam.
//!
//! [`GltfFormat`] turns a `.glb`'s bytes into [`SourceAsset`]s and writes
//! edited mesh values back into a copy of the source. The ledger, matching
//! and reimport planning around it are format-agnostic and live elsewhere.
//!
//! Only Mesh is materialized in this cut: `gltf_source::inventory` also knows
//! the other glTF entity kinds, but the engine has no project asset type for
//! them yet, so they are omitted from [`SourceFormat::read`].

use kairos_asset::import::{
    AssetKind, AssetKindSpec, Fingerprint, ImportCandidate, MaterialisedAsset, SourceAsset,
    SourceEdit, SourceFormat, SourceLocator,
};

use crate::gltf_extract::{
    GltfAssetValue, MeshEdit, MeshValue, asset_fingerprint, export_meshes, extract_meshes,
};
use crate::gltf_source;
use crate::mesh::{MESH_EXTENSION, Mesh, MeshLoader, MeshProcessor};

/// The glTF source-format adapter: owns the `.glb` source file family.
///
/// A `.glb` is a source file, not a mesh; its family has no project asset type
/// of its own (the canonical `.mesh` family is [`Mesh`]'s `mesh_asset`).
#[derive(Clone, Copy, Debug, Default)]
pub struct GltfFormat;

#[kairos_file_family::file_family(
    id = "model",
    extensions = ["glb"],
    search_aliases = ["mesh"],
    icon = "model.png",
    thumbnail = false,
    delete_confirm = true,
    open = sniffed(ArtEditor, ask),
    create = &[],
    role = source
)]
impl kairos_file_family::FileFamily for GltfFormat {}

impl MaterialisedAsset for Mesh {
    const KIND: AssetKind = AssetKind::Mesh;
    const EXTENSION: &'static str = MESH_EXTENSION;
    type Value = MeshValue;
    type Loader = MeshLoader;
}

impl SourceFormat for GltfFormat {
    type Value = GltfAssetValue;
    type Processor = MeshProcessor;

    fn read(&self, bytes: &[u8]) -> Result<Vec<SourceAsset<Self::Value>>, String> {
        let inventory = gltf_source::inventory(bytes).map_err(|error| error.to_string())?;
        let extracted = extract_meshes(bytes).map_err(|error| error.to_string())?;
        let mut assets = Vec::with_capacity(extracted.len());
        for mesh in extracted {
            let locator = SourceLocator::new(format!("mesh/{}", mesh.mesh));
            let guid = inventory
                .iter()
                .find(|entry| entry.kind == AssetKind::Mesh && entry.locator == locator)
                .and_then(|entry| entry.guid);
            assets.push(SourceAsset {
                candidate: ImportCandidate {
                    kind: AssetKind::Mesh,
                    name: mesh.name,
                    locator,
                    guid,
                },
                value: GltfAssetValue::Mesh(mesh.value),
            });
        }
        Ok(assets)
    }

    fn export(&self, bytes: &[u8], edits: &[SourceEdit<Self::Value>]) -> Result<Vec<u8>, String> {
        let mut mesh_edits = Vec::with_capacity(edits.len());
        for edit in edits {
            let mesh = edit
                .locator
                .as_str()
                .strip_prefix("mesh/")
                .and_then(|index| index.parse::<usize>().ok())
                .ok_or_else(|| format!("`{}` is not a mesh locator", edit.locator))?;
            let GltfAssetValue::Mesh(value) = &edit.value else {
                return Err(format!(
                    "export of a non-mesh asset is not implemented (asset {})",
                    edit.guid
                ));
            };
            mesh_edits.push(MeshEdit {
                mesh,
                name: edit.name.as_str(),
                value,
                guid: Some(edit.guid),
            });
        }
        export_meshes(bytes, &mesh_edits).map_err(|error| error.to_string())
    }

    fn kind_specs(&self) -> Vec<AssetKindSpec> {
        vec![AssetKindSpec::of::<Mesh>()]
    }

    fn value_kind(&self, value: &Self::Value) -> AssetKind {
        value.kind()
    }

    fn fingerprint(&self, name: &str, value: &Self::Value) -> Fingerprint {
        asset_fingerprint(name, value)
    }
}
