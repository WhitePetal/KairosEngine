//! Tests for the source import driver with its glTF implementation.
//!
//! The driver is generic; these exercise it end to end against the real glTF
//! implementation. The driver-only fake-format test stays next to the driver
//! in `kairos_asset::import`.

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use kairos_engine::asset::import::*;
    use kairos_engine::asset::meta::AssetMetaMinimal;
    use kairos_engine::asset::project::{AssetCatalog, project_record_path};

    use crate::source_sync::source_records;

    use kairos_engine::graphics::gltf_extract::{GltfAssetValue, extract_meshes};
    use kairos_engine::graphics::gltf_import::GltfFormat;

    const GLTF: GltfFormat = GltfFormat;

    fn sample(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../res/models")
            .join(name);
        fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
    }

    fn root() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    fn import(root: &Path, source: &str, bytes: &[u8]) -> ImportedSource<GltfAssetValue> {
        import_source(&GLTF, root, source, bytes).unwrap()
    }

    fn index(root: &Path) -> LocalAssetIndex<GltfAssetValue> {
        LocalAssetIndex::load(&GLTF, root).unwrap()
    }

    #[test]
    fn checked_in_project_records_build_a_valid_catalog() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("the workspace root is the project root");
        let catalog = AssetCatalog::load(root).unwrap();
        assert!(
            catalog
                .assets()
                .any(|asset| asset.asset_type.as_str() == "texture")
        );
        assert!(
            catalog
                .assets()
                .any(|asset| asset.asset_type.as_str() == "material")
        );
        assert!(
            catalog
                .assets()
                .any(|asset| asset.asset_type.as_str() == "shader")
        );
        assert!(
            catalog
                .assets()
                .any(|asset| asset.asset_type.as_str() == "mesh")
        );
        assert!(
            catalog
                .assets()
                .any(|asset| asset.asset_type.as_str() == "audio")
        );
    }

    #[test]
    fn first_import_writes_one_mesh_file_with_its_meta_and_the_source_record() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);

        assert_eq!(imported.assets.len(), 1);
        assert_eq!(imported.record.entries.len(), 1);
        let asset = &imported.assets[0];
        assert_eq!(asset.kind(), AssetKind::Mesh);
        assert_eq!(asset.path, "res/models/Ball.Sphere.mesh");
        assert!(root.join(&asset.path).is_file());
        assert!(root.join("res/models/Ball.Sphere.mesh.meta").is_file());
        assert!(root.join("res/models/Ball.glb.meta").is_file());

        // The asset file has the value only; identity is in its project record.
        let text = fs::read_to_string(root.join(&asset.path)).unwrap();
        assert!(text.contains("primitives"));
        assert!(!text.contains(&asset.guid.to_string()));

        // The asset record carries the guid; the source record references it.
        let meta = AssetMetaMinimal::deserialize(
            &fs::read(root.join("res/models/Ball.Sphere.mesh.meta")).unwrap(),
        )
        .unwrap();
        assert_eq!(meta.project.unwrap().asset.unwrap().guid, asset.guid);
        let record = read_import_record(root, "res/models/Ball.glb")
            .unwrap()
            .unwrap();
        assert_eq!(record.entries[0].guid, asset.guid);
        assert_eq!(record.entries[0].locator.as_str(), "mesh/0");
        assert_eq!(
            record.entries[0].base,
            GLTF.fingerprint(&record.entries[0].name, &asset.value)
        );

        // No Model entry/file in this cut.
        assert!(
            record
                .entries
                .iter()
                .all(|entry| entry.kind == AssetKind::Mesh)
        );
        assert!(!root.join("res/models/Ball.Scene.model").exists());
    }

    #[test]
    fn duplicating_an_asset_assigns_a_new_guid_and_keeps_loader_settings() {
        let dir = root();
        let root = dir.path();
        let imported = import(root, "res/models/Ball.glb", &sample("Ball.glb"));
        let original = &imported.assets[0];
        let copy_path = "res/models/Ball.Sphere.copy.mesh";

        let copy_guid = duplicate_asset_file(root, &original.path, copy_path).unwrap();
        assert_ne!(copy_guid, original.guid);

        let catalog = AssetCatalog::load(root).unwrap();
        assert_eq!(catalog.len(), 2);
        assert_eq!(catalog.get(copy_guid).unwrap().asset_type.as_str(), "mesh");
        assert_eq!(catalog.get(original.guid).unwrap().path, original.path);

        let copy_meta = AssetMetaMinimal::deserialize(
            &fs::read(root.join(project_record_path(copy_path))).unwrap(),
        )
        .unwrap();
        let copy_identity = copy_meta.project.unwrap().asset.unwrap();
        assert_eq!(copy_identity.guid, copy_guid);
        assert_eq!(copy_identity.asset_type.as_str(), "mesh");
        assert!(
            fs::read_to_string(root.join(project_record_path(copy_path)))
                .unwrap()
                .contains("kairos_graphics::mesh::MeshLoader"),
            "the copy must keep the loader action"
        );

        let record = read_import_record(root, "res/models/Ball.glb")
            .unwrap()
            .unwrap();
        assert_eq!(record.entries.len(), 1);
        assert_eq!(record.entries[0].guid, original.guid);
        assert!(
            duplicate_asset_file(root, "res/models/Ball.glb", "res/models/Ball.copy.glb").is_err(),
            "a source-only file is not an asset and cannot be identity-copied"
        );
    }

    #[test]
    fn the_index_reads_the_value_from_the_asset_file_and_the_guid_from_its_meta() {
        let dir = root();
        let root = dir.path();
        let imported = import(root, "res/models/Ball.glb", &sample("Ball.glb"));

        let index = index(root);
        assert_eq!(index.assets().len(), 1);
        let asset = index.get(imported.assets[0].guid).unwrap();
        assert_eq!(asset.path, imported.assets[0].path);
        assert_eq!(asset.value, imported.assets[0].value);
    }

    #[test]
    fn a_second_first_import_of_the_same_source_is_refused() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        import(root, "res/models/Ball.glb", &bytes);
        assert!(import_source(&GLTF, root, "res/models/Ball.glb", &bytes).is_err());
    }

    #[test]
    fn source_records_are_projected_from_source_sidecars() {
        let dir = root();
        let root = dir.path();
        let imported = import(root, "res/models/Ball.glb", &sample("Ball.glb"));
        let records = source_records(root).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records["res/models/Ball.glb"], imported.record);
    }

    #[test]
    fn an_unchanged_source_plans_the_asset_as_unchanged() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);
        let plan = plan_reimport(
            &GLTF,
            &index(root),
            &imported.record,
            "res/models/Ball.glb",
            &bytes,
        )
        .unwrap();
        assert_eq!(plan.items[0].disposition, ReimportDisposition::Unchanged);
    }

    #[test]
    fn a_local_file_edit_alone_is_local_changed() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);
        let path = &imported.assets[0].path;
        let text = fs::read_to_string(root.join(path)).unwrap();
        let mut value: GltfAssetValue = ron::from_str(&text).unwrap();
        let GltfAssetValue::Mesh(mesh) = &mut value else {
            panic!("mesh")
        };
        mesh.primitives[0].mesh.vertices[0].position[0] += 0.25;
        write_asset_value(root, path, &value).unwrap();

        let plan = plan_reimport(
            &GLTF,
            &index(root),
            &imported.record,
            "res/models/Ball.glb",
            &bytes,
        )
        .unwrap();
        assert_eq!(plan.items[0].disposition, ReimportDisposition::LocalChanged);
    }

    #[test]
    fn a_source_value_edit_alone_is_source_changed_and_apply_rewrites_the_asset() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);
        // Rename the mesh in the source: a source-side name change.
        let changed = rename_mesh(&bytes, "From Source");
        planted_source(root, "res/models/Ball.glb", &changed);

        let plan = plan_reimport(
            &GLTF,
            &index(root),
            &imported.record,
            "res/models/Ball.glb",
            &changed,
        )
        .unwrap();
        assert_eq!(
            plan.items[0].disposition,
            ReimportDisposition::SourceChanged
        );
        let applied =
            apply_reimport(&GLTF, root, &index(root), "res/models/Ball.glb", &changed).unwrap();
        assert_eq!(applied.updated.len(), 1);
        let record = read_import_record(root, "res/models/Ball.glb")
            .unwrap()
            .unwrap();
        assert_eq!(record.entries[0].name, "From Source");
    }

    #[test]
    fn editing_both_sides_differently_is_a_conflict_and_use_source_resolves_it() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);
        let path = &imported.assets[0].path;
        let text = fs::read_to_string(root.join(path)).unwrap();
        let mut value: GltfAssetValue = ron::from_str(&text).unwrap();
        let GltfAssetValue::Mesh(mesh) = &mut value else {
            panic!("mesh")
        };
        mesh.primitives[0].mesh.vertices[0].position[0] += 0.25;
        write_asset_value(root, path, &value).unwrap();

        let changed = rename_mesh(&bytes, "From Source");
        planted_source(root, "res/models/Ball.glb", &changed);
        let plan = plan_reimport(
            &GLTF,
            &index(root),
            &imported.record,
            "res/models/Ball.glb",
            &changed,
        )
        .unwrap();
        assert!(matches!(
            plan.items[0].disposition,
            ReimportDisposition::Conflict { .. }
        ));
        resolve_conflict(
            &GLTF,
            root,
            &index(root),
            "res/models/Ball.glb",
            &changed,
            imported.assets[0].guid,
            ConflictDecision::UseSource,
        )
        .unwrap();
        let after = index(root);
        assert_eq!(
            after.get(imported.assets[0].guid).unwrap().value,
            GltfAssetValue::Mesh(extract_meshes(&changed).unwrap()[0].value.clone()),
        );
    }

    #[test]
    fn export_writes_a_local_mesh_edit_back_into_the_source() {
        let dir = root();
        let root = dir.path();
        let bytes = sample("Ball.glb");
        let imported = import(root, "res/models/Ball.glb", &bytes);
        let path = &imported.assets[0].path;
        let text = fs::read_to_string(root.join(path)).unwrap();
        let mut value: GltfAssetValue = ron::from_str(&text).unwrap();
        let GltfAssetValue::Mesh(mesh) = &mut value else {
            panic!("mesh")
        };
        mesh.primitives[0].mesh.vertices[0].position[0] += 0.25;
        write_asset_value(root, path, &value).unwrap();

        let exported =
            export_source(&GLTF, root, &index(root), "res/models/Ball.glb", &bytes).unwrap();
        assert_eq!(exported.exported, vec![imported.assets[0].guid]);
        assert_ne!(exported.bytes, bytes);
        let after = plan_reimport(
            &GLTF,
            &index(root),
            &read_import_record(root, "res/models/Ball.glb")
                .unwrap()
                .unwrap(),
            "res/models/Ball.glb",
            &exported.bytes,
        )
        .unwrap();
        assert_eq!(after.items[0].disposition, ReimportDisposition::Unchanged);
    }

    /// Rewrite the glTF JSON `meshes[0].name`, keeping the binary chunk.
    fn rename_mesh(bytes: &[u8], name: &str) -> Vec<u8> {
        let json_len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let mut document: serde_json::Value =
            serde_json::from_slice(&bytes[20..20 + json_len]).unwrap();
        let bin_start = 20 + json_len;
        let bin_len =
            u32::from_le_bytes(bytes[bin_start..bin_start + 4].try_into().unwrap()) as usize;
        let bin = &bytes[bin_start + 8..bin_start + 8 + bin_len];
        document["meshes"][0]["name"] = serde_json::Value::from(name);
        let json = serde_json::to_vec(&document).unwrap();
        let padded_json = json.len().div_ceil(4) * 4;
        let padded_bin = bin.len().div_ceil(4) * 4;
        let total = 12 + 8 + padded_json + 8 + padded_bin;
        let mut out = Vec::with_capacity(total);
        out.extend_from_slice(b"glTF");
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(padded_json as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        out.extend_from_slice(&json);
        out.resize(12 + 8 + padded_json, b' ');
        out.extend_from_slice(&(padded_bin as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        out.extend_from_slice(bin);
        out.resize(total, 0);
        out
    }

    fn planted_source(root: &Path, source: &str, bytes: &[u8]) {
        let path = root.join(source);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
}
