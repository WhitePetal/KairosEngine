//! Rebuilding a trusted metadata snapshot from a remote library index.
//!
//! A Git library only fetches `kairos.library.toml` and
//! `kairos.library.index`; its asset bytes stay remote. The index is therefore
//! untrusted input: its `importable` flags are a claim, not proof. This module
//! rechecks the structural invariants the editor relies on (files exist in the
//! file table, contracts are registered, dependency closures resolve, GUIDs
//! and source families are unique) and returns a read-only
//! [`LibrarySnapshot`] with diagnostics for anything that fails.
//!
//! No IO happens here and no asset bytes are needed. The resulting snapshot is
//! the same metadata shape a local scan produces, except its revision comes
//! from the Git commit and its index is always considered the remote source of
//! truth (`IndexState::Fresh`).

use std::collections::{BTreeMap, BTreeSet};

use kairos_asset::import::AssetGuid;

use crate::contracts::{AssetTypeRegistry, DependencySpec};
use crate::digest::SourceFamilyDigest;
use crate::index::{
    DiagnosticKind, IndexState, LIBRARY_INDEX_FORMAT_VERSION, LibraryDiagnostic, LibraryIndex,
    LibraryRevision, LibrarySnapshot,
};
use crate::manifest::{LibraryManifest, LibraryPath};

/// Validates a remote index and rebuilds the metadata-only snapshot it
/// describes.
///
/// The returned snapshot is usable for browsing and search. An entry is
/// importable only if the index itself claimed it importable **and** every
/// locally checkable invariant holds; a false claim is never promoted to true.
/// Diagnostics from the index are preserved and supplemented by this check.
pub fn snapshot_from_index(
    manifest: LibraryManifest,
    revision: LibraryRevision,
    index: LibraryIndex,
    contracts: &AssetTypeRegistry,
) -> Result<LibrarySnapshot, String> {
    if index.format_version != LIBRARY_INDEX_FORMAT_VERSION {
        return Err(format!(
            "library index format_version {} is unsupported (expected {})",
            index.format_version, LIBRARY_INDEX_FORMAT_VERSION
        ));
    }
    if index.library != manifest.id {
        return Err(format!(
            "library index belongs to library {}, expected {}",
            index.library, manifest.id
        ));
    }
    if revision.as_str().trim().is_empty() {
        return Err(String::from("library revision cannot be empty"));
    }

    let LibraryIndex {
        format_version: _,
        library: _,
        mut entries,
        mut source_families,
        mut files,
        mut diagnostics,
    } = index;

    files.sort_by(|left, right| left.path.cmp(&right.path));
    if let Some(pair) = files.windows(2).find(|pair| pair[0].path == pair[1].path) {
        return Err(format!(
            "library index lists file {} more than once",
            pair[0].path
        ));
    }

    entries.sort_by(|left, right| left.path.cmp(&right.path));
    if let Some(pair) = entries.windows(2).find(|pair| pair[0].path == pair[1].path) {
        return Err(format!(
            "library index lists entry path {} more than once",
            pair[0].path
        ));
    }

    source_families.sort_by(|left, right| left.source.cmp(&right.source));

    let file_paths: BTreeSet<LibraryPath> = files.iter().map(|file| file.path.clone()).collect();
    let mut by_guid: BTreeMap<AssetGuid, Vec<usize>> = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        by_guid.entry(entry.guid).or_default().push(index);
    }
    let claimed_families: Vec<Option<SourceFamilyDigest>> =
        entries.iter().map(|entry| entry.source_family).collect();
    let mut directly_importable = vec![false; entries.len()];

    // The index's `importable` boolean is only a claim. A true value survives
    // only when the digest, type contract and both files (asset + `.meta`) are
    // all present in the fetched metadata.
    for (index, entry) in entries.iter().enumerate() {
        let mut importable = entry.importable;
        if !contracts.contains(&entry.asset_type) {
            diagnostics.push(LibraryDiagnostic::new(
                Some(entry.path.clone()),
                DiagnosticKind::NotLibrarySafe,
                format!(
                    "{}: asset type {} has no editor-side contract; not library-safe",
                    entry.path, entry.asset_type
                ),
            ));
            importable = false;
        }
        if entry.digest.is_none() {
            diagnostics.push(LibraryDiagnostic::new(
                Some(entry.path.clone()),
                DiagnosticKind::ContractError,
                format!(
                    "{}: the index has no EntryDigest for this entry",
                    entry.path
                ),
            ));
            importable = false;
        }
        if !file_paths.contains(&entry.path) {
            diagnostics.push(LibraryDiagnostic::new(
                Some(entry.path.clone()),
                DiagnosticKind::MissingAssetFile,
                format!(
                    "{}: the entry's file is not listed in the index file table",
                    entry.path
                ),
            ));
            importable = false;
        }
        let meta_path = entry.path.with_suffix(".meta");
        if !file_paths.contains(&meta_path) {
            diagnostics.push(LibraryDiagnostic::new(
                Some(entry.path.clone()),
                DiagnosticKind::MissingAssetFile,
                format!(
                    "{}: the entry's `.meta` sidecar {} is not listed in the index file table",
                    entry.path, meta_path
                ),
            ));
            importable = false;
        }
        directly_importable[index] = importable;
    }

    // Duplicate GUIDs invalidate every copy, never just the second one.
    for (guid, indices) in &by_guid {
        if indices.len() < 2 {
            continue;
        }
        let paths = indices
            .iter()
            .map(|index| entries[*index].path.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        diagnostics.push(LibraryDiagnostic::new(
            Some(entries[indices[0]].path.clone()),
            DiagnosticKind::DuplicateGuid,
            format!(
                "GUID {guid} is claimed by {} entries ({paths}); all of them are invalid",
                indices.len()
            ),
        ));
        for index in indices {
            directly_importable[*index] = false;
        }
    }

    // Validate source families and recompute which entries belong to one.
    // An invalid family does not own any member; a member owned by more than
    // one valid family is blocked instead of picking a winner.
    let mut valid_families: Vec<(usize, Vec<usize>)> = Vec::new();
    for (family_index, family) in source_families.iter().enumerate() {
        let mut valid = true;
        let meta_path = family.source.with_suffix(".meta");
        if !file_paths.contains(&family.source) {
            diagnostics.push(LibraryDiagnostic::new(
                Some(family.source.clone()),
                DiagnosticKind::MissingAssetFile,
                format!(
                    "{}: source family file is not listed in the index file table",
                    family.source
                ),
            ));
            valid = false;
        }
        if !file_paths.contains(&meta_path) {
            diagnostics.push(LibraryDiagnostic::new(
                Some(family.source.clone()),
                DiagnosticKind::MissingAssetFile,
                format!(
                    "{}: source family `.meta` sidecar {} is not listed in the index file table",
                    family.source, meta_path
                ),
            ));
            valid = false;
        }

        let mut seen_members = BTreeSet::new();
        let mut member_indices = Vec::with_capacity(family.members.len());
        for guid in &family.members {
            if !seen_members.insert(*guid) {
                diagnostics.push(LibraryDiagnostic::new(
                    Some(family.source.clone()),
                    DiagnosticKind::SourceFamilyConflict,
                    format!(
                        "{}: source family lists member {guid} more than once",
                        family.source
                    ),
                ));
                valid = false;
                continue;
            }
            match by_guid.get(guid).map(Vec::as_slice) {
                Some([entry_index]) => member_indices.push(*entry_index),
                Some(_) => {
                    diagnostics.push(LibraryDiagnostic::new(
                        Some(family.source.clone()),
                        DiagnosticKind::SourceFamilyConflict,
                        format!(
                            "{}: source family member {guid} is ambiguous",
                            family.source
                        ),
                    ));
                    valid = false;
                }
                None => {
                    diagnostics.push(LibraryDiagnostic::new(
                        Some(family.source.clone()),
                        DiagnosticKind::SourceFamilyConflict,
                        format!(
                            "{}: source family member {guid} is not an entry in this index",
                            family.source
                        ),
                    ));
                    valid = false;
                }
            }
        }
        if valid {
            valid_families.push((family_index, member_indices));
        }
    }

    let mut family_claims: Vec<Vec<usize>> = vec![Vec::new(); entries.len()];
    for (family_index, members) in &valid_families {
        for member in members {
            family_claims[*member].push(*family_index);
        }
    }

    for (entry_index, families) in family_claims.iter().enumerate() {
        if families.len() < 2 {
            continue;
        }
        let sources = families
            .iter()
            .map(|family_index| source_families[*family_index].source.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        diagnostics.push(LibraryDiagnostic::new(
            Some(entries[entry_index].path.clone()),
            DiagnosticKind::SourceFamilyConflict,
            format!(
                "{}: GUID {} is claimed by more than one source family ({sources})",
                entries[entry_index].path, entries[entry_index].guid
            ),
        ));
        directly_importable[entry_index] = false;
    }

    for (entry_index, entry) in entries.iter_mut().enumerate() {
        let assigned = if family_claims[entry_index].len() == 1 {
            let family_index = family_claims[entry_index][0];
            entry.source_family = Some(source_families[family_index].digest);
            Some(source_families[family_index].digest)
        } else {
            entry.source_family = None;
            None
        };
        if let Some(claimed) = claimed_families[entry_index] {
            match assigned {
                Some(actual) if actual == claimed => {}
                Some(actual) => {
                    diagnostics.push(LibraryDiagnostic::new(
                        Some(entry.path.clone()),
                        DiagnosticKind::SourceFamilyConflict,
                        format!(
                            "{}: entry claims source family {claimed}, but the valid family has {actual}",
                            entry.path
                        ),
                    ));
                    directly_importable[entry_index] = false;
                }
                None => {
                    diagnostics.push(LibraryDiagnostic::new(
                        Some(entry.path.clone()),
                        DiagnosticKind::SourceFamilyConflict,
                        format!(
                            "{}: entry claims source family {claimed}, but no valid source family owns it",
                            entry.path
                        ),
                    ));
                    directly_importable[entry_index] = false;
                }
            }
        }
    }

    // Recheck every declared dependency directly. Unknown kinds fail closed;
    // missing targets and type mismatches block the depending entry.
    for (entry_index, entry) in entries.iter().enumerate() {
        for dependency in &entry.dependencies {
            match dependency {
                DependencySpec::Unsupported => {
                    diagnostics.push(LibraryDiagnostic::new(
                        Some(entry.path.clone()),
                        DiagnosticKind::UnsupportedDependency,
                        format!(
                            "{}: an unknown dependency kind cannot be checked; refusing to \
                             treat it as no dependency",
                            entry.path
                        ),
                    ));
                    directly_importable[entry_index] = false;
                }
                DependencySpec::Asset {
                    guid,
                    expected_type,
                } => match by_guid.get(guid).map(Vec::as_slice) {
                    None => {
                        diagnostics.push(LibraryDiagnostic::new(
                            Some(entry.path.clone()),
                            DiagnosticKind::MissingDependency,
                            format!("{}: missing dependency {guid}", entry.path),
                        ));
                        directly_importable[entry_index] = false;
                    }
                    Some([target_index]) => {
                        let target = &entries[*target_index];
                        if &target.asset_type != expected_type {
                            diagnostics.push(LibraryDiagnostic::new(
                                Some(entry.path.clone()),
                                DiagnosticKind::DependencyTypeMismatch,
                                format!(
                                    "{}: dependency {guid} is {}, expected {expected_type}",
                                    entry.path, target.asset_type
                                ),
                            ));
                            directly_importable[entry_index] = false;
                        }
                    }
                    Some(_) => {
                        // The duplicate-GUID diagnostic already names every copy.
                        directly_importable[entry_index] = false;
                    }
                },
            }
        }
    }

    // A valid direct entry still has to reach only valid entries through its
    // dependency closure. Cycles are fine because `seen` bounds the walk.
    for start in 0..entries.len() {
        let mut importable = directly_importable[start];
        if importable {
            let mut seen = BTreeSet::new();
            let mut stack = vec![start];
            while let Some(current) = stack.pop() {
                if !seen.insert(current) {
                    continue;
                }
                if !directly_importable[current] {
                    importable = false;
                    break;
                }
                for dependency in &entries[current].dependencies {
                    let DependencySpec::Asset { guid, .. } = dependency else {
                        importable = false;
                        break;
                    };
                    match by_guid.get(guid).map(Vec::as_slice) {
                        Some([target]) => stack.push(*target),
                        _ => {
                            importable = false;
                            break;
                        }
                    }
                }
                if !importable {
                    break;
                }
            }
        }
        entries[start].importable = importable;
    }

    entries.sort_by(|left, right| left.path.cmp(&right.path));
    diagnostics.sort();
    diagnostics.dedup();

    let mut directories = BTreeSet::new();
    for file in &files {
        let segments = file.path.as_str().split('/').collect::<Vec<_>>();
        for end in 1..segments.len() {
            if let Ok(directory) = LibraryPath::parse(&segments[..end].join("/")) {
                directories.insert(directory);
            }
        }
    }

    Ok(LibrarySnapshot::new(crate::index::SnapshotData {
        resolved_icon: None,
        manifest,
        revision,
        entries,
        source_families,
        files,
        directories: directories.into_iter().collect(),
        diagnostics,
        index_state: IndexState::Fresh,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{AssetTypeContract, ContractError};
    use crate::digest::{ContentDigest, EntryDigest, FileDigest, SourceFamilyDigest};
    use crate::index::{LibraryEntry, LibraryFile, SourceFamily};
    use kairos_asset::import::{Fingerprint, ImportRecord};
    use kairos_asset::project::AssetTypeId;
    use uuid::Uuid;

    struct FakeContract {
        asset_type: AssetTypeId,
    }

    impl FakeContract {
        fn new(asset_type: &str) -> Self {
            Self {
                asset_type: AssetTypeId::new(asset_type),
            }
        }
    }

    impl AssetTypeContract for FakeContract {
        fn asset_type(&self) -> &AssetTypeId {
            &self.asset_type
        }

        fn definition(&self, _meta_bytes: &[u8]) -> Result<Vec<u8>, ContractError> {
            Ok(Vec::new())
        }

        fn dependencies(
            &self,
            _value_bytes: &[u8],
            _meta_bytes: &[u8],
        ) -> Result<Vec<DependencySpec>, ContractError> {
            Ok(Vec::new())
        }
    }

    fn manifest() -> LibraryManifest {
        LibraryManifest::parse(
            r#"
format_version = 1
id = "7f4e0a4e-0e23-4a8e-9d6d-3a6c1f5b8c21"
name = "Remote Kit"
content_root = "assets"
"#,
        )
        .unwrap()
    }

    fn registry() -> AssetTypeRegistry {
        let mut registry = AssetTypeRegistry::new();
        for asset_type in ["material", "texture", "shader", "mesh"] {
            registry.register(FakeContract::new(asset_type));
        }
        registry
    }

    fn guid(n: u128) -> AssetGuid {
        AssetGuid::from_uuid(Uuid::from_u128(n))
    }

    fn file(path: &str, byte: u8) -> LibraryFile {
        LibraryFile {
            path: LibraryPath::parse(path).unwrap(),
            digest: FileDigest::from_digest([byte; 32]),
            tags: Vec::new(),
        }
    }

    fn digest(asset_type: &str, byte: u8) -> EntryDigest {
        EntryDigest::v1(
            &AssetTypeId::new(asset_type),
            ContentDigest::Bytes([byte; 32]),
            b"definition",
        )
    }

    fn entry(n: u128, asset_type: &str, path: &str, importable: bool) -> LibraryEntry {
        LibraryEntry {
            guid: guid(n),
            asset_type: AssetTypeId::new(asset_type),
            path: LibraryPath::parse(path).unwrap(),
            digest: Some(digest(asset_type, n as u8)),
            dependencies: Vec::new(),
            source_family: None,
            importable,
        }
    }

    fn dependency(n: u128, expected_type: &str) -> DependencySpec {
        DependencySpec::Asset {
            guid: guid(n),
            expected_type: AssetTypeId::new(expected_type),
        }
    }

    fn file_for_asset(path: &str, byte: u8) -> Vec<LibraryFile> {
        vec![
            file(path, byte),
            file(&format!("{path}.meta"), byte.wrapping_add(1)),
        ]
    }

    fn index(
        entries: Vec<LibraryEntry>,
        source_families: Vec<SourceFamily>,
        files: Vec<LibraryFile>,
    ) -> LibraryIndex {
        LibraryIndex {
            format_version: LIBRARY_INDEX_FORMAT_VERSION,
            library: manifest().id,
            entries,
            source_families,
            files,
            diagnostics: Vec::new(),
        }
    }

    fn valid_index() -> LibraryIndex {
        let mut material = entry(1, "material", "materials/brick.mat", true);
        material.dependencies = vec![dependency(2, "texture")];
        index(
            vec![material, entry(2, "texture", "textures/brick.png", true)],
            Vec::new(),
            [
                file_for_asset("materials/brick.mat", 1),
                file_for_asset("textures/brick.png", 2),
            ]
            .concat(),
        )
    }

    fn snapshot(index: LibraryIndex) -> Result<LibrarySnapshot, String> {
        snapshot_from_index(
            manifest(),
            LibraryRevision::new("0123456789abcdef0123456789abcdef01234567"),
            index,
            &registry(),
        )
    }

    fn family_digest(byte: u8) -> SourceFamilyDigest {
        let source_digest = FileDigest::from_digest([byte; 32]);
        SourceFamilyDigest::v1(
            &source_digest,
            &ImportRecord::new(Fingerprint::new(b"source")),
        )
    }

    #[test]
    fn a_valid_index_produces_a_fresh_zero_diagnostic_snapshot() {
        let result = snapshot(valid_index()).expect("valid remote index");
        assert_eq!(result.index_state, IndexState::Fresh);
        assert_eq!(result.revision.as_str().len(), 40);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        assert_eq!(result.entries.len(), 2);
        assert!(result.entries.iter().all(|entry| entry.importable));
        assert_eq!(result.importable_count(), 2);
        assert_eq!(
            result
                .directories
                .iter()
                .map(LibraryPath::as_str)
                .collect::<Vec<_>>(),
            vec!["materials", "textures"]
        );
        assert_eq!(
            result
                .files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>(),
            vec![
                "materials/brick.mat",
                "materials/brick.mat.meta",
                "textures/brick.png",
                "textures/brick.png.meta",
            ],
            "files are sorted by path"
        );
    }

    #[test]
    fn a_forged_importable_flag_cannot_promote_an_unregistered_type() {
        let mut remote = valid_index();
        remote
            .entries
            .push(entry(3, "prefab", "prefabs/unknown.prefab", true));
        remote
            .files
            .extend(file_for_asset("prefabs/unknown.prefab", 3));

        let result = snapshot(remote).unwrap();
        let unknown = result.entry(guid(3)).unwrap();
        assert!(!unknown.importable);
        assert!(
            result.diagnostics.iter().any(|diagnostic| {
                diagnostic.kind == DiagnosticKind::NotLibrarySafe
                    && diagnostic.path.as_ref().map(LibraryPath::as_str)
                        == Some("prefabs/unknown.prefab")
            }),
            "{:?}",
            result.diagnostics
        );
        assert!(result.entry(guid(1)).unwrap().importable);
        assert!(result.entry(guid(2)).unwrap().importable);
    }

    #[test]
    fn a_forged_importable_entry_without_a_digest_is_blocked_and_diagnosed() {
        let mut remote = valid_index();
        let mut forged = entry(3, "texture", "textures/missing-digest.png", true);
        forged.digest = None;
        remote.entries.push(forged);
        remote
            .files
            .extend(file_for_asset("textures/missing-digest.png", 3));

        let result = snapshot(remote).unwrap();
        assert!(!result.entry(guid(3)).unwrap().importable);
        assert!(result.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == DiagnosticKind::ContractError
                && diagnostic.path.as_ref().map(LibraryPath::as_str)
                    == Some("textures/missing-digest.png")
        }));
    }

    #[test]
    fn an_index_that_claims_false_is_not_promoted_to_true() {
        let mut remote = valid_index();
        remote.entries[0].importable = false;
        remote.entries[1].dependencies = vec![dependency(1, "material")];
        let result = snapshot(remote).unwrap();
        assert!(!result.entry(guid(1)).unwrap().importable);
        assert!(
            !result.entry(guid(2)).unwrap().importable,
            "an entry depending on a claimed-false entry is blocked too"
        );
    }

    #[test]
    fn missing_dependencies_wrong_types_and_unknown_kinds_block_and_diagnose() {
        for (dependency, expected_kind) in [
            (dependency(99, "texture"), DiagnosticKind::MissingDependency),
            (
                dependency(2, "shader"),
                DiagnosticKind::DependencyTypeMismatch,
            ),
            (
                DependencySpec::Unsupported,
                DiagnosticKind::UnsupportedDependency,
            ),
        ] {
            let mut remote = valid_index();
            remote.entries[0].dependencies = vec![dependency];
            let result = snapshot(remote).unwrap();
            assert!(!result.entry(guid(1)).unwrap().importable);
            assert!(
                result
                    .diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.kind == expected_kind),
                "expected {expected_kind:?}, got {:?}",
                result.diagnostics
            );
        }
    }

    #[test]
    fn a_broken_transitive_dependency_blocks_every_entry_that_reaches_it() {
        let mut remote = valid_index();
        let mut shader = entry(3, "shader", "shaders/brick.wgsl", true);
        shader.dependencies = vec![dependency(404, "texture")];
        let mut material = entry(4, "material", "materials/planks.mat", true);
        material.dependencies = vec![dependency(3, "shader")];
        remote.entries.extend([shader, material]);
        remote.files.extend(file_for_asset("shaders/brick.wgsl", 3));
        remote
            .files
            .extend(file_for_asset("materials/planks.mat", 4));

        let result = snapshot(remote).unwrap();
        assert!(!result.entry(guid(3)).unwrap().importable);
        assert!(
            !result.entry(guid(4)).unwrap().importable,
            "the material reaches the broken shader, so it cannot import either"
        );
        assert!(result.entry(guid(2)).unwrap().importable);
    }

    #[test]
    fn dependency_cycles_terminate_and_keep_valid_entries_importable() {
        let mut first = entry(1, "material", "materials/a.mat", true);
        first.dependencies = vec![dependency(2, "texture")];
        let mut second = entry(2, "texture", "textures/a.png", true);
        second.dependencies = vec![dependency(1, "material")];
        let remote = index(
            vec![first, second],
            Vec::new(),
            [
                file_for_asset("materials/a.mat", 1),
                file_for_asset("textures/a.png", 2),
            ]
            .concat(),
        );

        let result = snapshot(remote).unwrap();
        assert!(result.entries.iter().all(|entry| entry.importable));
        assert!(result.diagnostics.is_empty());
    }

    #[test]
    fn duplicate_guids_invalidate_every_copy() {
        let remote = index(
            vec![
                entry(1, "material", "materials/a.mat", true),
                entry(1, "material", "materials/b.mat", true),
            ],
            Vec::new(),
            [
                file_for_asset("materials/a.mat", 1),
                file_for_asset("materials/b.mat", 2),
            ]
            .concat(),
        );
        let result = snapshot(remote).unwrap();
        assert!(result.entries.iter().all(|entry| !entry.importable));
        assert_eq!(
            result
                .diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.kind == DiagnosticKind::DuplicateGuid)
                .count(),
            1
        );
    }

    #[test]
    fn a_missing_file_record_or_meta_sidecar_blocks_the_entry() {
        let mut remote = valid_index();
        remote
            .files
            .retain(|file| file.path.as_str() != "materials/brick.mat.meta");
        let result = snapshot(remote).unwrap();
        assert!(!result.entry(guid(1)).unwrap().importable);
        assert!(result.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == DiagnosticKind::MissingAssetFile
                && diagnostic.path.as_ref().map(LibraryPath::as_str) == Some("materials/brick.mat")
        }));
        assert!(result.entry(guid(2)).unwrap().importable);

        let mut remote = valid_index();
        remote
            .files
            .retain(|file| file.path.as_str() != "textures/brick.png");
        let result = snapshot(remote).unwrap();
        assert!(!result.entry(guid(2)).unwrap().importable);
    }

    #[test]
    fn valid_source_family_is_recomputed_onto_its_member() {
        let digest = family_digest(9);
        let remote = index(
            vec![entry(1, "mesh", "models/crate.mesh", true)],
            vec![SourceFamily {
                source: LibraryPath::parse("models/crate.glb").unwrap(),
                digest,
                members: vec![guid(1)],
            }],
            [
                file_for_asset("models/crate.mesh", 1),
                file_for_asset("models/crate.glb", 2),
            ]
            .concat(),
        );

        let result = snapshot(remote).unwrap();
        assert!(result.entry(guid(1)).unwrap().importable);
        assert_eq!(result.entry(guid(1)).unwrap().source_family, Some(digest));
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
    }

    #[test]
    fn two_source_families_claiming_one_member_conflict_and_block_it() {
        let remote = index(
            vec![entry(1, "mesh", "models/crate.mesh", true)],
            vec![
                SourceFamily {
                    source: LibraryPath::parse("models/crate.glb").unwrap(),
                    digest: family_digest(8),
                    members: vec![guid(1)],
                },
                SourceFamily {
                    source: LibraryPath::parse("models/other.glb").unwrap(),
                    digest: family_digest(9),
                    members: vec![guid(1)],
                },
            ],
            [
                file_for_asset("models/crate.mesh", 1),
                file_for_asset("models/crate.glb", 2),
                file_for_asset("models/other.glb", 3),
            ]
            .concat(),
        );

        let result = snapshot(remote).unwrap();
        let member = result.entry(guid(1)).unwrap();
        assert!(!member.importable);
        assert_eq!(member.source_family, None);
        assert!(result.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == DiagnosticKind::SourceFamilyConflict
                && diagnostic.message.contains("more than one source family")
        }));
    }

    #[test]
    fn a_family_member_that_is_missing_or_an_invalid_claim_blocks_the_entry() {
        let mut remote = valid_index();
        remote.entries[0].source_family = Some(family_digest(3));
        let result = snapshot(remote).unwrap();
        assert!(!result.entry(guid(1)).unwrap().importable);
        assert_eq!(result.entry(guid(1)).unwrap().source_family, None);
        assert!(result.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == DiagnosticKind::SourceFamilyConflict
                && diagnostic.message.contains("no valid source family")
        }));

        let remote = index(
            vec![entry(1, "mesh", "models/crate.mesh", true)],
            vec![SourceFamily {
                source: LibraryPath::parse("models/crate.glb").unwrap(),
                digest: family_digest(9),
                members: vec![guid(404)],
            }],
            [
                file_for_asset("models/crate.mesh", 1),
                file_for_asset("models/crate.glb", 2),
            ]
            .concat(),
        );
        let result = snapshot(remote).unwrap();
        assert!(result.entry(guid(1)).unwrap().importable);
        assert!(result.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == DiagnosticKind::SourceFamilyConflict
                && diagnostic.message.contains("not an entry")
        }));
    }

    #[test]
    fn a_source_family_claim_with_the_wrong_digest_is_rejected() {
        let remote = index(
            vec![{
                let mut member = entry(1, "mesh", "models/crate.mesh", true);
                member.source_family = Some(family_digest(7));
                member
            }],
            vec![SourceFamily {
                source: LibraryPath::parse("models/crate.glb").unwrap(),
                digest: family_digest(9),
                members: vec![guid(1)],
            }],
            [
                file_for_asset("models/crate.mesh", 1),
                file_for_asset("models/crate.glb", 2),
            ]
            .concat(),
        );
        let result = snapshot(remote).unwrap();
        let member = result.entry(guid(1)).unwrap();
        assert!(!member.importable);
        assert_eq!(member.source_family, Some(family_digest(9)));
        assert!(result.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == DiagnosticKind::SourceFamilyConflict
                && diagnostic.message.contains("valid family has")
        }));
    }

    #[test]
    fn duplicate_file_rows_and_duplicate_entry_paths_are_invalid_indexes() {
        let mut remote = valid_index();
        remote.files.push(remote.files[0].clone());
        let error = snapshot(remote).unwrap_err();
        assert!(error.contains("more than once"), "{error}");

        let mut remote = valid_index();
        let mut duplicate = remote.entries[0].clone();
        duplicate.guid = guid(5);
        remote.entries.push(duplicate);
        let error = snapshot(remote).unwrap_err();
        assert!(error.contains("entry path"), "{error}");
        assert!(error.contains("more than once"), "{error}");
    }

    #[test]
    fn wrong_library_version_or_empty_revision_is_rejected() {
        let mut remote = valid_index();
        remote.library = crate::LibraryId::new();
        assert!(snapshot(remote).unwrap_err().contains("belongs to library"));

        let mut remote = valid_index();
        remote.format_version = 99;
        assert!(snapshot(remote).unwrap_err().contains("format_version"));

        let error = snapshot_from_index(
            manifest(),
            LibraryRevision::new("   "),
            valid_index(),
            &registry(),
        )
        .unwrap_err();
        assert!(error.contains("revision"), "{error}");
    }

    #[test]
    fn index_diagnostics_are_preserved_and_output_is_canonical() {
        let mut remote = valid_index();
        remote.entries.reverse();
        remote.files.reverse();
        remote.diagnostics.push(LibraryDiagnostic::new(
            None,
            DiagnosticKind::IoError,
            "preserved from the publisher",
        ));
        let result = snapshot(remote).unwrap();
        assert!(result.diagnostics.iter().any(|diagnostic| {
            diagnostic.kind == DiagnosticKind::IoError
                && diagnostic.message == "preserved from the publisher"
        }));
        assert_eq!(
            result
                .entries
                .iter()
                .map(|entry| entry.path.as_str())
                .collect::<Vec<_>>(),
            vec!["materials/brick.mat", "textures/brick.png"]
        );
        assert_eq!(
            result
                .directories
                .iter()
                .map(LibraryPath::as_str)
                .collect::<Vec<_>>(),
            vec!["materials", "textures"]
        );
    }

    #[test]
    fn directories_include_every_ancestor_and_are_deduplicated() {
        let remote = index(
            vec![
                entry(1, "texture", "a/b/c/one.png", true),
                entry(2, "texture", "a/b/two.png", true),
            ],
            Vec::new(),
            [
                file_for_asset("a/b/c/one.png", 1),
                file_for_asset("a/b/two.png", 2),
            ]
            .concat(),
        );
        let result = snapshot(remote).unwrap();
        assert_eq!(
            result
                .directories
                .iter()
                .map(LibraryPath::as_str)
                .collect::<Vec<_>>(),
            vec!["a", "a/b", "a/b/c"]
        );
    }
}
