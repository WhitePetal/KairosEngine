use std::fs;
use std::sync::Arc;

use crate::asset::Asset;
use crate::import::{AssetGuid, AssetKind, Fingerprint, ImportEntry, ImportRecord, SourceLocator};
use crate::meta::{AssetAction, AssetMeta, AssetMetaDyn};
use crate::project::{
    AssetCatalog, AssetRef, AssetTypeId, CatalogError, LibraryProvenance, ProjectAssetType,
    ProjectRecord, ProjectRecords, ResolveAssetRefError, project_record_path,
};
use crate::server::AssetServer;
use crate::{UntypedAssetId, VisitAssetDependencies};

fn write_asset_record(root: &std::path::Path, path: &str, guid: AssetGuid, asset_type: &str) {
    let asset_path = root.join(path);
    fs::create_dir_all(asset_path.parent().unwrap()).unwrap();
    fs::write(&asset_path, b"value").unwrap();

    let meta = AssetMeta::<(), ()>::new(AssetAction::Ignore)
        .with_project_record(ProjectRecord::for_asset(guid, AssetTypeId::new(asset_type)));
    fs::write(
        project_record_path(&asset_path),
        AssetMetaDyn::serialize(&meta),
    )
    .unwrap();
}

fn write_plain_meta(root: &std::path::Path, path: &str) {
    let asset_path = root.join(path);
    fs::create_dir_all(asset_path.parent().unwrap()).unwrap();
    fs::write(&asset_path, b"value").unwrap();
    fs::write(
        crate::io::get_meta_path(&asset_path),
        AssetMetaDyn::serialize(&AssetMeta::<(), ()>::new(AssetAction::Ignore)),
    )
    .unwrap();
}

#[test]
fn a_catalog_is_rebuilt_from_asset_records_only() {
    let project = tempfile::tempdir().unwrap();
    let guid = AssetGuid::new();
    write_asset_record(project.path(), "res/textures/albedo.png", guid, "texture");
    write_plain_meta(project.path(), "res/models/scene.glb");
    write_asset_record(
        project.path(),
        ".tmp-scratch/hidden.png",
        AssetGuid::new(),
        "texture",
    );
    write_asset_record(
        project.path(),
        "Library/imported_assets/Default/res/textures/albedo.png",
        AssetGuid::new(),
        "texture",
    );

    let catalog = AssetCatalog::load(project.path()).unwrap();
    assert_eq!(catalog.len(), 1);
    let asset = catalog.get(guid).unwrap();
    assert_eq!(asset.path, std::path::Path::new("res/textures/albedo.png"));
    assert_eq!(asset.asset_type.as_str(), "texture");
    assert_eq!(catalog.resolve(AssetRef::new(guid)).unwrap(), asset);
}

#[test]
fn a_duplicate_guid_fails_instead_of_choosing_a_file() {
    let project = tempfile::tempdir().unwrap();
    let guid = AssetGuid::new();
    write_asset_record(project.path(), "a.png", guid, "texture");
    write_asset_record(project.path(), "b.png", guid, "texture");

    let error = AssetCatalog::load(project.path()).unwrap_err();
    assert!(error.0.iter().any(|issue| matches!(
        issue,
        CatalogError::DuplicateGuid { guid: duplicate, .. } if *duplicate == guid
    )));
}

#[test]
fn an_identity_without_a_type_is_invalid() {
    let project = tempfile::tempdir().unwrap();
    write_asset_record(project.path(), "a.png", AssetGuid::new(), "");

    let error = AssetCatalog::load(project.path()).unwrap_err();
    assert!(error.0.iter().any(|issue| matches!(
        issue,
        CatalogError::EmptyAssetType { path } if path == std::path::Path::new("a.png.meta")
    )));
}

#[test]
fn a_record_with_neither_asset_nor_source_role_is_invalid() {
    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join("a.png"), b"value").unwrap();
    fs::write(
        project.path().join("a.png.meta"),
        AssetMetaDyn::serialize(
            &AssetMeta::<(), ()>::new(AssetAction::Ignore).with_project_record(ProjectRecord {
                format_version: 1,
                asset: None,
                import_record: None,
                library: None,
            }),
        ),
    )
    .unwrap();

    let error = AssetCatalog::load(project.path()).unwrap_err();
    assert!(
        error
            .0
            .iter()
            .any(|issue| matches!(issue, CatalogError::InvalidRecord { .. }))
    );
}

#[test]
fn a_library_origin_is_part_of_the_asset_record_and_survives_a_catalog_scan() {
    let project = tempfile::tempdir().unwrap();
    let guid = AssetGuid::new();
    let source = AssetGuid::new();
    let asset_path = project.path().join("res/materials/brick.mat");
    fs::create_dir_all(asset_path.parent().unwrap()).unwrap();
    fs::write(&asset_path, b"value").unwrap();
    let record = ProjectRecord::for_asset(guid, AssetTypeId::new("material")).with_library(
        LibraryProvenance {
            library: String::from("927a771d-16a1-4d7b-a1e7-6094bfe0bf04"),
            library_name: String::from("Harbor Kit"),
            entry: source,
            base: String::from("kairos.entry-digest.v1:0123456789abcdef"),
            revision: String::from("rev-1"),
            source_base: None,
        },
    );
    let meta = AssetMeta::<(), ()>::new(AssetAction::Ignore).with_project_record(record);
    fs::write(
        project_record_path(&asset_path),
        AssetMetaDyn::serialize(&meta),
    )
    .unwrap();

    let catalog = AssetCatalog::load(project.path()).unwrap();
    let asset = catalog.get(guid).unwrap();
    let library = asset.library.as_ref().expect("the origin is catalogued");
    assert_eq!(library.library, "927a771d-16a1-4d7b-a1e7-6094bfe0bf04");
    assert_eq!(library.library_name, "Harbor Kit");
    assert_eq!(library.entry, source);
    assert_eq!(library.base, "kairos.entry-digest.v1:0123456789abcdef");
    assert_eq!(library.revision, "rev-1");

    // A record written before the field existed stays valid and simply has no
    // library origin.
    fs::write(project.path().join("res/old.png"), b"value").unwrap();
    fs::write(
        project.path().join("res/old.png.meta"),
        "(meta_format_version: \"1.0\", project: Some((format_version: 1, asset: Some((guid: \"00000000-0000-0000-0000-000000000002\", asset_type: \"texture\")))), asset: Ignore,)",
    )
    .unwrap();
    let catalog = AssetCatalog::load(project.path()).unwrap();
    assert!(
        catalog
            .get("00000000-0000-0000-0000-000000000002".parse().unwrap())
            .unwrap()
            .library
            .is_none()
    );
}

#[test]
fn repair_records_keep_missing_identities_and_still_reject_duplicates() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let guid = AssetGuid::new();
    write_asset_record(root, "a.png", guid, "texture");
    fs::remove_file(root.join("a.png")).unwrap();
    let records = ProjectRecords::load(root).unwrap();
    assert!(records.is_missing(guid));
    assert_eq!(
        records.get(guid).unwrap().path,
        std::path::Path::new("a.png")
    );
    assert!(!records.is_missing(AssetGuid::new()));
    write_asset_record(root, "b.png", guid, "texture");
    let errors = ProjectRecords::load(root).unwrap_err();
    assert!(matches!(
        errors.0.as_slice(),
        [CatalogError::DuplicateGuid { .. }]
    ));
}

#[test]
fn an_identity_without_its_asset_file_is_invalid() {
    let project = tempfile::tempdir().unwrap();
    let guid = AssetGuid::new();
    write_asset_record(project.path(), "a.png", guid, "texture");
    fs::remove_file(project.path().join("a.png")).unwrap();

    let error = AssetCatalog::load(project.path()).unwrap_err();
    assert!(error.0.iter().any(|issue| matches!(
        issue,
        CatalogError::MissingAssetFile { guid: missing, .. } if *missing == guid
    )));
}

#[test]
fn a_typed_resolution_rejects_the_wrong_asset_type() {
    let project = tempfile::tempdir().unwrap();
    let guid = AssetGuid::new();
    write_asset_record(project.path(), "a.png", guid, "texture");
    let catalog = AssetCatalog::load(project.path()).unwrap();

    assert!(
        catalog
            .resolve_as(AssetRef::new(guid), &AssetTypeId::new("texture"))
            .is_ok()
    );
    let error = catalog
        .resolve_as(AssetRef::new(guid), &AssetTypeId::new("material"))
        .unwrap_err();
    assert_eq!(error.asset_type, Some("material".into()));
}

#[test]
fn a_reference_round_trips_as_a_bare_guid() {
    let guid = AssetGuid::new();
    let reference = AssetRef::new(guid);
    let text = ron::to_string(&reference).unwrap();
    assert_eq!(text, ron::to_string(&guid).unwrap());
    assert_eq!(ron::from_str::<AssetRef>(&text).unwrap(), reference);
}

struct TextureView;

#[kairos_file_family::file_family(internal)]
impl Asset for TextureView {}
impl VisitAssetDependencies for TextureView {
    fn visit_dependencies(&self, _visit: &mut impl FnMut(UntypedAssetId)) {}
}
impl ProjectAssetType for TextureView {
    const PROJECT_ASSET_TYPE: &'static str = "texture";
}

#[test]
fn the_asset_server_resolves_a_typed_reference_from_the_catalog() {
    let project = tempfile::tempdir().unwrap();
    let guid = AssetGuid::new();
    write_asset_record(project.path(), "res/a.png", guid, "texture");
    let catalog = Arc::new(AssetCatalog::load(project.path()).unwrap());
    let server = AssetServer::new();
    server
        .write_infos()
        .register_handle_provider::<TextureView>();
    server.set_project_asset_resolver(catalog);

    let path = server
        .resolve_asset_ref(AssetRef::new(guid), &AssetTypeId::new("texture"))
        .unwrap();
    assert_eq!(path.path(), std::path::Path::new("res/a.png"));
    assert!(
        server
            .try_load_ref::<TextureView>(AssetRef::new(guid))
            .is_ok()
    );
    assert!(matches!(
        server
            .resolve_asset_ref(AssetRef::new(guid), &AssetTypeId::new("material"))
            .unwrap_err(),
        ResolveAssetRefError::Missing(_)
    ));

    let without_resolver = AssetServer::new();
    assert_eq!(
        without_resolver
            .resolve_asset_ref(AssetRef::new(guid), &AssetTypeId::new("texture"))
            .unwrap_err(),
        ResolveAssetRefError::NoResolver
    );
}

#[test]
fn a_reference_follows_a_moved_asset_without_changing_its_guid() {
    let project = tempfile::tempdir().unwrap();
    let guid = AssetGuid::new();
    write_asset_record(project.path(), "res/a.png", guid, "texture");
    let reference = AssetRef::new(guid);
    assert_eq!(
        AssetCatalog::load(project.path())
            .unwrap()
            .resolve(reference)
            .unwrap()
            .path,
        std::path::PathBuf::from("res/a.png")
    );

    fs::rename(
        project.path().join("res/a.png"),
        project.path().join("res/moved.png"),
    )
    .unwrap();
    fs::rename(
        project.path().join("res/a.png.meta"),
        project.path().join("res/moved.png.meta"),
    )
    .unwrap();

    let moved = AssetCatalog::load(project.path()).unwrap();
    assert_eq!(moved.resolve(reference).unwrap().guid, guid);
    assert_eq!(
        moved.resolve(reference).unwrap().path,
        std::path::PathBuf::from("res/moved.png")
    );
}

#[test]
fn source_and_asset_records_must_agree_on_type() {
    let project = tempfile::tempdir().unwrap();
    let guid = AssetGuid::new();
    write_asset_record(project.path(), "res/a.png", guid, "texture");
    let source = project.path().join("res/source.glb");
    fs::write(&source, b"source").unwrap();
    let import_record = ImportRecord {
        source_fingerprint: Fingerprint::new(b"source"),
        entries: vec![ImportEntry {
            guid,
            kind: AssetKind::Mesh,
            name: "A".to_owned(),
            locator: SourceLocator::from("mesh/0"),
            base: Fingerprint::new(b"value"),
            source_lost: false,
        }],
    };
    let meta = AssetMeta::<(), ()>::new(AssetAction::Ignore)
        .with_project_record(ProjectRecord::for_source(import_record));
    fs::write(project_record_path(&source), AssetMetaDyn::serialize(&meta)).unwrap();

    let error = AssetCatalog::load(project.path()).unwrap_err();
    assert!(error.0.iter().any(|issue| matches!(
        issue,
        CatalogError::ImportTypeMismatch {
            guid: claimed,
            import_type,
            asset_type,
            ..
        } if *claimed == guid
            && import_type.as_str() == "mesh"
            && asset_type.as_str() == "texture"
    )));
}
