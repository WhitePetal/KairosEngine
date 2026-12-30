//! Cross-library search over bound Asset Library snapshots.

// Link the crates whose file-family declarations the builtin view collects.
use kairos_engine as _;

use kairos_asset::import::AssetGuid;
use kairos_asset::project::AssetTypeId;
use kairos_editor_asset_library::{
    BindingScope, FileDigest, IndexState, LibraryBinding, LibraryEntry, LibraryFile, LibraryId,
    LibraryManifest, LibraryPath, LibraryRevision, LibrarySnapshot,
};
use kairos_editor_core::asset_libraries::{AssetLibrariesState, LibraryBindingState};
use kairos_editor_core::project::{FileTypeRegistry, LibrarySearchIndex, SearchQuery};

fn entry(path: &str, asset_type: &str) -> LibraryEntry {
    LibraryEntry {
        guid: AssetGuid::new(),
        asset_type: AssetTypeId::new(asset_type),
        path: LibraryPath::parse(path).unwrap(),
        digest: None,
        dependencies: Vec::new(),
        source_family: None,
        importable: true,
    }
}

fn snapshot(
    id: LibraryId,
    name: &str,
    entries: Vec<LibraryEntry>,
    tags: &[(&str, &[&str])],
) -> LibrarySnapshot {
    let files = entries
        .iter()
        .map(|entry| LibraryFile {
            path: entry.path.clone(),
            digest: FileDigest::from_digest([1; 32]),
            tags: tags
                .iter()
                .find(|(path, _)| *path == entry.path.as_str())
                .map(|(_, tags)| tags.iter().map(|tag| (*tag).to_owned()).collect())
                .unwrap_or_default(),
        })
        .collect();
    LibrarySnapshot::new(kairos_editor_asset_library::SnapshotData {
        resolved_icon: None,
        manifest: LibraryManifest {
            format_version: 1,
            id,
            name: name.to_owned(),
            icon: None,
            description: None,
            content_root: LibraryPath::parse("res").unwrap(),
            authors: Vec::new(),
            license: None,
        },
        revision: LibraryRevision::new(format!("rev-{name}")),
        entries,
        source_families: Vec::new(),
        files,
        directories: Vec::new(),
        diagnostics: Vec::new(),
        index_state: IndexState::NotPresent,
    })
}

fn row(snapshot: LibrarySnapshot) -> LibraryBindingState {
    let id = snapshot.manifest.id;
    LibraryBindingState {
        binding: LibraryBinding::local(id, "D:/libraries/test"),
        scope: BindingScope::Local,
        snapshot: Some(snapshot),
        scanning: false,
        error: None,
        generation: 1,
    }
}

fn fixture() -> AssetLibrariesState {
    let harbor = LibraryId::new();
    let garden = LibraryId::new();
    let harbor_entries = vec![
        entry("materials/brick.mat", "material"),
        entry("textures/brick.png", "texture"),
        entry("custom/palette.bin", "material"),
    ];
    let garden_entries = vec![
        entry("materials/brick_red.mat", "material"),
        entry("models/stone.mesh", "mesh"),
        entry("audio/wind.audio", "audio_source"),
    ];
    AssetLibrariesState {
        libraries: vec![
            row(snapshot(
                harbor,
                "Harbor Kit",
                harbor_entries,
                &[("materials/brick.mat", &["CombatSystem/Buffer"])],
            )),
            row(snapshot(
                garden,
                "Garden",
                garden_entries,
                &[("materials/brick_red.mat", &["Gameplay"])],
            )),
        ],
        ..Default::default()
    }
}

fn hit_paths(state: &AssetLibrariesState, query: &str) -> Vec<(String, String)> {
    let index = LibrarySearchIndex::from_state(state);
    let types = FileTypeRegistry::builtin();
    index
        .hits(&types, &SearchQuery::parse(query))
        .into_iter()
        .map(|hit| {
            (
                hit.library_name().to_owned(),
                hit.entry().path.as_str().to_owned(),
            )
        })
        .collect()
}

fn owned(items: &[(&str, &str)]) -> Vec<(String, String)> {
    items
        .iter()
        .map(|(library, path)| ((*library).to_owned(), (*path).to_owned()))
        .collect()
}

#[test]
fn library_search_matches_the_project_grammar_in_binding_order() {
    let state = fixture();
    assert_eq!(
        hit_paths(&state, "brick"),
        owned(&[
            ("Harbor Kit", "materials/brick.mat"),
            ("Harbor Kit", "textures/brick.png"),
            ("Garden", "materials/brick_red.mat"),
        ]),
        "bare terms match names, binding order wins, and entries keep snapshot order"
    );
    assert_eq!(
        hit_paths(&state, "materials/brick"),
        owned(&[
            ("Harbor Kit", "materials/brick.mat"),
            ("Garden", "materials/brick_red.mat"),
        ]),
        "a slash makes the bare term a relative-path substring"
    );
    assert_eq!(
        hit_paths(&state, "p:textures"),
        owned(&[("Harbor Kit", "textures/brick.png")]),
        "p: reads the directory only"
    );
    assert!(
        hit_paths(&state, "p:brick").is_empty(),
        "p: never matches the entry's own name"
    );
    assert_eq!(
        hit_paths(&state, "t:material"),
        owned(&[
            ("Harbor Kit", "materials/brick.mat"),
            ("Harbor Kit", "custom/palette.bin"),
            ("Garden", "materials/brick_red.mat"),
        ]),
        "t:material accepts the family id and the durable AssetTypeId"
    );
    assert_eq!(
        hit_paths(&state, "t:mat"),
        owned(&[
            ("Harbor Kit", "materials/brick.mat"),
            ("Garden", "materials/brick_red.mat"),
        ]),
        "t:mat is the extension and does not match an unrelated .bin file"
    );
    assert_eq!(
        hit_paths(&state, "t:mesh"),
        owned(&[("Garden", "models/stone.mesh")])
    );
    assert!(
        hit_paths(&state, "t:folder").is_empty(),
        "Library results are entries, not folders"
    );
    assert_eq!(
        hit_paths(&state, "tag:CombatSystem"),
        owned(&[("Harbor Kit", "materials/brick.mat")]),
        "tag: reads the entry's snapshot Tags"
    );
    assert_eq!(
        hit_paths(&state, "buffer"),
        owned(&[("Harbor Kit", "materials/brick.mat")]),
        "a bare term also matches Tag paths"
    );
    assert_eq!(
        hit_paths(&state, "brick -t:texture"),
        owned(&[
            ("Harbor Kit", "materials/brick.mat"),
            ("Garden", "materials/brick_red.mat"),
        ]),
        "exclusions apply to every field"
    );
    assert!(
        hit_paths(&state, "t:").is_empty(),
        "an empty effective query never dumps every Library entry"
    );
    assert!(hit_paths(&state, "no-such-entry").is_empty());
}

#[test]
fn library_search_reports_unavailable_libraries_without_inventing_empty_hits() {
    let scanning = LibraryId::new();
    let broken = LibraryId::new();
    let state = AssetLibrariesState {
        libraries: vec![
            LibraryBindingState {
                binding: LibraryBinding::local(scanning, "D:/libraries/scanning"),
                scope: BindingScope::Local,
                snapshot: None,
                scanning: true,
                error: None,
                generation: 3,
            },
            LibraryBindingState {
                binding: LibraryBinding::local(broken, "D:/libraries/broken"),
                scope: BindingScope::Local,
                snapshot: None,
                scanning: false,
                error: Some(String::from("permission denied")),
                generation: 4,
            },
        ],
        ..Default::default()
    };
    let index = LibrarySearchIndex::from_state(&state);
    assert_eq!(index.bound_libraries(), 2);
    assert!(
        index
            .hits(&FileTypeRegistry::builtin(), &SearchQuery::parse("brick"))
            .is_empty()
    );
    assert_eq!(index.issues().len(), 2);
    assert!(index.issues()[0].message.contains("scanning"));
    assert!(index.issues()[1].message.contains("permission denied"));
    assert_eq!(index.issues()[0].library, scanning);
    assert_eq!(index.issues()[1].library, broken);
}

#[test]
fn library_search_reuses_snapshots_across_offline_status_and_invalidates_on_replacement() {
    let mut state = fixture();
    let mut index = LibrarySearchIndex::from_state(&state);
    let types = FileTypeRegistry::builtin();
    let query = SearchQuery::parse("brick");
    let old = index.hits(&types, &query);
    assert_eq!(old.len(), 3);
    state.libraries[0].scanning = true;
    assert!(!index.synchronize(&state));
    assert!(index.issues()[0].message.contains("refreshing"));
    state.libraries[0].scanning = false;
    state.libraries[0].error = Some("offline".into());
    assert!(!index.synchronize(&state));
    assert!(index.issues()[0].message.contains("offline"));
    assert!(index.issues()[0].using_cached_snapshot);
    assert_eq!(index.hits(&types, &query), old);
    state.libraries[0].error = None;
    assert!(!index.synchronize(&state));
    assert!(index.issues().is_empty());
    state.libraries[0]
        .snapshot
        .as_mut()
        .unwrap()
        .entries
        .clear();
    assert!(index.synchronize(&state));
    assert_eq!(index.hits(&types, &query).len(), 1);
    assert_eq!(old[0].entry().path.as_str(), "materials/brick.mat");
}
