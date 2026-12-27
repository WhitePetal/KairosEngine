//! Update planning and execution for local Asset Libraries (M4, §6).
//!
//! Planning maps every project asset whose `.meta` origin names the library to
//! its library entry and runs the pure three-way planner. Execution rescans the
//! library first (so a changed source is never overwritten from an old plan),
//! applies the explicit conflict choices, copies library content to the asset's
//! current project path, advances `.meta` baselines, and keeps every write in a
//! rollback journal.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use kairos_editor_asset_library::{
    AssetGuid, AssetTypeRegistry, EntryDigest, FileDigest, LibraryBinding, LibraryOrigin,
    LibraryPath, LibrarySnapshot, LibrarySource, UpdateAction, UpdateAssetFacts, UpdateChoice,
    UpdatePlan, advanced_origin, plan_update,
};
use kairos_editor_core::{UpdateFailure, UpdateOutcome};
use kairos_engine::asset::project::{
    AssetCatalog, LibraryProvenance as ProjectLibraryProvenance, project_record_path,
};

use super::imports;
use super::provenance;
use super::scan;
use super::write::WriteTransaction;

/// Builds the update plan for every project asset whose `.meta` names the
/// snapshot's library.
pub(crate) fn plan_update_for_project(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    contracts: &AssetTypeRegistry,
) -> Result<UpdatePlan, String> {
    let catalog = AssetCatalog::load(root)
        .map_err(|error| format!("cannot read the project asset catalog: {error}"))?;
    let content_root = match &binding.source {
        LibrarySource::Local { path } => {
            let library_root = if path.is_absolute() {
                path.clone()
            } else {
                root.join(path)
            };
            Some(library_root.join(snapshot.manifest.content_root.as_path()))
        }
        LibrarySource::Git { .. } => None,
    };
    let mut facts = Vec::new();
    for asset in catalog.assets() {
        let Some(origin) = imports::library_origin(asset) else {
            continue;
        };
        if origin.library != snapshot.manifest.id {
            continue;
        }
        let path = imports::project_relative_path(root, &asset.path)?;
        let asset_path = root.join(&asset.path);
        let (digest, dependencies, loader_changed) = if !asset_path.is_file() {
            (None, None, false)
        } else if contracts.get(&asset.asset_type).is_none() {
            (None, None, false)
        } else {
            let digest = imports::local_entry_digest(root, asset, contracts)?;
            let meta_path = project_record_path(&asset_path);
            let value = fs::read(&asset_path).map_err(|error| {
                format!(
                    "cannot read project asset {}: {error}",
                    asset_path.display()
                )
            })?;
            let meta = fs::read(&meta_path).map_err(|error| {
                format!(
                    "cannot read project record {}: {error}",
                    meta_path.display()
                )
            })?;
            let contract = contracts
                .get(&asset.asset_type)
                .expect("the contract was checked above");
            let dependencies = contract.dependencies(&value, &meta).ok();
            let loader_changed = match (
                content_root.as_ref(),
                snapshot.entry(asset.guid),
                contract.loader_kind(&meta),
            ) {
                (Some(content_root), Some(entry), Ok(local_kind))
                    if entry.asset_type == asset.asset_type =>
                {
                    let library_meta = content_root.join(entry.path.with_suffix(".meta").as_path());
                    match fs::read(&library_meta)
                        .ok()
                        .and_then(|bytes| contract.loader_kind(&bytes).ok())
                    {
                        Some(library_kind) => local_kind != library_kind,
                        None => true,
                    }
                }
                _ => false,
            };
            (Some(digest), dependencies, loader_changed)
        };
        facts.push(UpdateAssetFacts {
            guid: asset.guid,
            asset_type: asset.asset_type.clone(),
            path,
            digest,
            origin,
            dependencies,
            loader_changed,
        });
    }
    Ok(plan_update(snapshot, &facts))
}

/// Applies the reviewed update plan. `choices` holds only explicit conflict /
/// missing-entry choices; automatic fast-forward and converged entries are
/// derived from the plan itself.
pub(crate) fn execute_update(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &UpdatePlan,
    choices: &BTreeMap<AssetGuid, UpdateChoice>,
    contracts: &AssetTypeRegistry,
) -> Result<UpdateOutcome, UpdateFailure> {
    if binding.id != snapshot.manifest.id || confirmed.library != snapshot.manifest.id {
        return Err(UpdateFailure::Failed(format!(
            "the update plan belongs to library {}, not the binding's {}",
            confirmed.library, binding.id
        )));
    }
    let LibrarySource::Local { path: library_path } = &binding.source else {
        return Err(UpdateFailure::Failed(String::from(
            "Update is only available for local Asset Libraries in M4; Git libraries stay read-only",
        )));
    };
    let library_root = if library_path.is_absolute() {
        library_path.clone()
    } else {
        root.join(library_path)
    };
    let fresh = scan::scan_local_library(root, &library_root, Some(binding.id), contracts)
        .map_err(UpdateFailure::Failed)?;
    let current =
        plan_update_for_project(root, binding, &fresh, contracts).map_err(UpdateFailure::Failed)?;
    if fresh.revision != confirmed.revision || &current != confirmed {
        return Err(UpdateFailure::PlanChanged {
            plan: Box::new(current),
            snapshot: Box::new(fresh),
        });
    }
    if !current.can_apply(choices) {
        return Err(UpdateFailure::Failed(String::from(
            "the update plan has blockers or nothing selected to apply",
        )));
    }
    let content_root = library_root.join(fresh.manifest.content_root.as_path());
    let canonical_content = fs::canonicalize(&content_root).map_err(|error| {
        UpdateFailure::Failed(format!(
            "cannot resolve library content root {}: {error}",
            content_root.display()
        ))
    })?;

    let mut transaction = WriteTransaction::new();
    let mut taken = 0usize;
    let mut advanced = 0usize;
    let mut cleared = 0usize;
    let mut saved_copies = Vec::new();
    let mut reserved_paths: BTreeSet<String> = BTreeSet::new();

    let result = (|| -> Result<(), String> {
        for (entry, action) in current.applied_entries(choices) {
            match action {
                UpdateAction::CopyLibrary | UpdateAction::SaveLocalCopyThenCopyLibrary => {
                    let library_asset_path = entry.library_path.clone().ok_or_else(|| {
                        format!(
                            "{} is marked for a library copy but has no library path",
                            entry.guid
                        )
                    })?;
                    let library_meta_path = library_asset_path.with_suffix(".meta");
                    let asset_bytes = read_verified_library_file(
                        &canonical_content,
                        &library_asset_path,
                        &fresh,
                    )?;
                    let library_meta_bytes =
                        read_verified_library_file(&canonical_content, &library_meta_path, &fresh)?;
                    let current_digest = entry.current.ok_or_else(|| {
                        format!("{} has no current library digest to record", entry.guid)
                    })?;
                    let provenance = updated_provenance(&entry.origin, &fresh, current_digest);
                    let meta_with_origin =
                        provenance::with_library_provenance(&library_meta_bytes, &provenance)
                            .map_err(|error| format!("{library_meta_path}: {error}"))?;

                    let project_asset = root.join(entry.path.as_path());
                    let project_meta = root.join(entry.path.with_suffix(".meta").as_path());
                    if action == UpdateAction::SaveLocalCopyThenCopyLibrary {
                        let original_asset = fs::read(&project_asset).map_err(|error| {
                            format!("cannot read {}: {error}", project_asset.display())
                        })?;
                        let original_meta = fs::read(&project_meta).map_err(|error| {
                            format!("cannot read {}: {error}", project_meta.display())
                        })?;
                        let copy_path = choose_copy_path(root, &entry.path, &mut reserved_paths)?;
                        let new_guid = AssetGuid::new();
                        let copy_meta =
                            provenance::local_copy_with_new_guid(&original_meta, new_guid)
                                .map_err(|error| format!("{}: {error}", entry.path))?;
                        let copy_asset_abs = root.join(copy_path.as_path());
                        let copy_meta_abs = root.join(copy_path.with_suffix(".meta").as_path());
                        transaction.write_new(root, &copy_asset_abs, &original_asset)?;
                        transaction.write_new(root, &copy_meta_abs, &copy_meta)?;
                        saved_copies.push(copy_path.as_str().to_owned());
                    }
                    transaction.write_or_replace(root, &project_asset, &asset_bytes)?;
                    transaction.write_or_replace(root, &project_meta, &meta_with_origin)?;
                    taken += 1;
                }
                UpdateAction::AdvanceBase => {
                    let current_digest = entry.current.ok_or_else(|| {
                        format!("{} has no current library digest to record", entry.guid)
                    })?;
                    let provenance = updated_provenance(&entry.origin, &fresh, current_digest);
                    let project_meta = root.join(entry.path.with_suffix(".meta").as_path());
                    let bytes = fs::read(&project_meta).map_err(|error| {
                        format!("cannot read {}: {error}", project_meta.display())
                    })?;
                    let updated = provenance::with_library_provenance(&bytes, &provenance)
                        .map_err(|error| format!("{}: {error}", entry.path))?;
                    transaction.replace_existing(&project_meta, &updated)?;
                    advanced += 1;
                }
                UpdateAction::ClearOrigin => {
                    let project_meta = root.join(entry.path.with_suffix(".meta").as_path());
                    let bytes = fs::read(&project_meta).map_err(|error| {
                        format!("cannot read {}: {error}", project_meta.display())
                    })?;
                    let updated = provenance::without_library_provenance(&bytes)
                        .map_err(|error| format!("{}: {error}", entry.path))?;
                    transaction.replace_existing(&project_meta, &updated)?;
                    cleared += 1;
                }
            }
        }
        Ok(())
    })();

    if let Err(message) = result {
        return Err(UpdateFailure::Failed(match transaction.rollback() {
            Ok(()) => message,
            Err(rollback) => format!("{message}; rollback also failed: {rollback}"),
        }));
    }

    let locations = imports::load_imported_locations(root)
        .into_iter()
        .filter(|location| location.library == fresh.manifest.id)
        .collect();
    Ok(UpdateOutcome {
        library: fresh.manifest.id,
        library_name: fresh.manifest.name.clone(),
        revision: fresh.revision.as_str().to_owned(),
        taken,
        advanced,
        saved_copies,
        cleared_origins: cleared,
        locations,
        project_changed: true,
    })
}

fn read_verified_library_file(
    content_root: &Path,
    path: &LibraryPath,
    snapshot: &LibrarySnapshot,
) -> Result<Vec<u8>, String> {
    let file = snapshot
        .file(path)
        .ok_or_else(|| format!("{path} is missing from the library snapshot file table"))?;
    let bytes = fs::read(content_root.join(path.as_path()))
        .map_err(|error| format!("cannot read library file {path}: {error}"))?;
    let actual = FileDigest::from_bytes(&bytes);
    if actual != file.digest {
        return Err(format!(
            "library content for {path} does not match the snapshot digest: expected {}, got {actual}",
            file.digest
        ));
    }
    Ok(bytes)
}

fn updated_provenance(
    origin: &LibraryOrigin,
    snapshot: &LibrarySnapshot,
    current: EntryDigest,
) -> ProjectLibraryProvenance {
    let advanced = advanced_origin(origin, current, snapshot.revision.clone());
    ProjectLibraryProvenance {
        library: snapshot.manifest.id.to_string(),
        library_name: snapshot.manifest.name.clone(),
        entry: advanced.source,
        base: advanced.base.to_string(),
        revision: snapshot.revision.as_str().to_owned(),
        source_base: advanced.source_base.map(|digest| digest.to_string()),
    }
}

fn choose_copy_path(
    root: &Path,
    path: &LibraryPath,
    reserved: &mut BTreeSet<String>,
) -> Result<LibraryPath, String> {
    let text = path.as_str();
    let (directory, name) = match text.rsplit_once('/') {
        Some((directory, name)) => (Some(directory), name),
        None => (None, text),
    };
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, Some(extension)),
        _ => (name, None),
    };
    for counter in 0usize..10_000 {
        let suffix = if counter == 0 {
            String::from(" (Local Copy)")
        } else {
            format!(" (Local Copy {})", counter + 1)
        };
        let file_name = match extension {
            Some(extension) => format!("{stem}{suffix}.{extension}"),
            None => format!("{stem}{suffix}"),
        };
        let candidate = match directory {
            Some(directory) => format!("{directory}/{file_name}"),
            None => file_name,
        };
        let candidate = LibraryPath::parse(&candidate)
            .map_err(|error| format!("invalid local copy path: {error}"))?;
        let key = candidate.as_str().to_lowercase();
        if reserved.contains(&key) {
            continue;
        }
        let asset = root.join(candidate.as_path());
        let meta = root.join(candidate.with_suffix(".meta").as_path());
        if fs::symlink_metadata(&asset).is_ok() || fs::symlink_metadata(&meta).is_ok() {
            continue;
        }
        reserved.insert(key);
        reserved.insert(candidate.with_suffix(".meta").as_str().to_lowercase());
        return Ok(candidate);
    }
    Err(format!(
        "cannot find a free file name for a local copy of {path}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_library::contracts::builtin_contracts;
    use crate::asset_library::imports::tests::Fixture;
    use kairos_editor_asset_library::{
        ImportDestination, ImportDisposition, LIBRARY_INDEX_FILE, UpdateVerdict,
    };
    use kairos_engine::asset::project::AssetCatalog;
    use std::path::PathBuf;

    fn imported_fixture() -> (Fixture, AssetTypeRegistry) {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let plan = imports::plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(
            plan.entries
                .iter()
                .all(|entry| entry.disposition == ImportDisposition::Copy)
        );
        imports::execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
        )
        .unwrap();
        (fixture, contracts)
    }

    fn rescan_library(fixture: &Fixture, contracts: &AssetTypeRegistry) -> LibrarySnapshot {
        let mut snapshot = scan::scan_local_library(
            &fixture.project,
            &fixture.library,
            Some(fixture.snapshot.manifest.id),
            contracts,
        )
        .unwrap();
        snapshot.index_state = kairos_editor_asset_library::IndexState::Fresh;
        snapshot.diagnostics.retain(|diagnostic| {
            !matches!(
                diagnostic.kind,
                kairos_editor_asset_library::DiagnosticKind::IndexStale
                    | kairos_editor_asset_library::DiagnosticKind::InvalidIndex
            )
        });
        fs::write(
            fixture.library.join(LIBRARY_INDEX_FILE),
            snapshot.to_index().serialize(),
        )
        .unwrap();
        scan::scan_local_library(
            &fixture.project,
            &fixture.library,
            Some(fixture.snapshot.manifest.id),
            contracts,
        )
        .unwrap()
    }

    fn library_material(fixture: &Fixture) -> PathBuf {
        fixture.library.join("content/materials/brick.mat")
    }

    fn project_material(fixture: &Fixture) -> PathBuf {
        fixture.project.join("res/env/materials/brick.mat")
    }

    fn change_material(path: &Path, marker: &str) {
        let original = fs::read_to_string(path).unwrap();
        // Material content has no semantic digest, so a TOML comment changes
        // the exact-bytes EntryDigest while keeping the same dependency edges
        // and render state.
        fs::write(path, format!("{original}\n# {marker}\n")).unwrap();
    }

    #[test]
    fn a_fast_forward_update_rewrites_the_project_file_and_advances_the_base() {
        let (fixture, contracts) = imported_fixture();
        change_material(&library_material(&fixture), "library");
        let snapshot = rescan_library(&fixture, &contracts);
        let plan =
            plan_update_for_project(&fixture.project, &fixture.binding(), &snapshot, &contracts)
                .unwrap();
        let entry = plan
            .entries
            .iter()
            .find(|entry| entry.guid == fixture.material_guid)
            .unwrap();
        assert_eq!(entry.verdict, UpdateVerdict::FastForward);
        assert_eq!(entry.files.len(), 2);
        assert!(plan.can_apply(&BTreeMap::new()));

        let outcome = execute_update(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &plan,
            &BTreeMap::new(),
            &contracts,
        )
        .unwrap();
        assert_eq!(outcome.taken, 1);
        assert!(
            fs::read_to_string(project_material(&fixture))
                .unwrap()
                .contains("# library")
        );
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        let provenance = catalog
            .get(fixture.material_guid)
            .unwrap()
            .library
            .as_ref()
            .unwrap();
        assert_eq!(provenance.base, entry.current.unwrap().to_string());
        assert_eq!(provenance.revision, snapshot.revision.as_str());
        assert_eq!(provenance.library, snapshot.manifest.id.to_string());
    }

    #[test]
    fn a_conflict_keep_local_advances_the_base_without_touching_local_bytes() {
        let (fixture, contracts) = imported_fixture();
        change_material(&library_material(&fixture), "library");
        change_material(&project_material(&fixture), "project");
        let local_before = fs::read(project_material(&fixture)).unwrap();
        let snapshot = rescan_library(&fixture, &contracts);
        let plan =
            plan_update_for_project(&fixture.project, &fixture.binding(), &snapshot, &contracts)
                .unwrap();
        let entry = plan
            .entries
            .iter()
            .find(|entry| entry.guid == fixture.material_guid)
            .unwrap();
        assert_eq!(entry.verdict, UpdateVerdict::Conflict);
        assert!(!plan.can_apply(&BTreeMap::new()));
        let mut choices = BTreeMap::new();
        choices.insert(fixture.material_guid, UpdateChoice::KeepLocal);
        let outcome = execute_update(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &plan,
            &choices,
            &contracts,
        )
        .unwrap();
        assert_eq!(outcome.advanced, 1);
        assert_eq!(fs::read(project_material(&fixture)).unwrap(), local_before);
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        let provenance = catalog
            .get(fixture.material_guid)
            .unwrap()
            .library
            .as_ref()
            .unwrap();
        assert_eq!(provenance.base, entry.current.unwrap().to_string());
    }

    #[test]
    fn a_conflict_save_local_copy_creates_a_new_guid_without_provenance_and_takes_library() {
        let (fixture, contracts) = imported_fixture();
        change_material(&library_material(&fixture), "library");
        change_material(&project_material(&fixture), "project");
        let local_bytes = fs::read(project_material(&fixture)).unwrap();
        let snapshot = rescan_library(&fixture, &contracts);
        let plan =
            plan_update_for_project(&fixture.project, &fixture.binding(), &snapshot, &contracts)
                .unwrap();
        let mut choices = BTreeMap::new();
        choices.insert(fixture.material_guid, UpdateChoice::SaveLocalCopy);
        let outcome = execute_update(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &plan,
            &choices,
            &contracts,
        )
        .unwrap();
        assert_eq!(outcome.taken, 1);
        assert_eq!(outcome.saved_copies.len(), 1);
        let copy_path = &outcome.saved_copies[0];
        assert_ne!(copy_path, "res/env/materials/brick.mat");
        assert_eq!(
            fs::read(fixture.project.join(copy_path)).unwrap(),
            local_bytes
        );
        assert!(
            fs::read_to_string(project_material(&fixture))
                .unwrap()
                .contains("# library")
        );
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        let copy = catalog
            .assets()
            .find(|asset| asset.path == std::path::PathBuf::from(copy_path))
            .expect("the local copy is a project asset");
        assert_ne!(copy.guid, fixture.material_guid);
        assert!(
            copy.library.is_none(),
            "the local copy carries no Library origin"
        );
        let original = catalog.get(fixture.material_guid).unwrap();
        assert!(original.library.is_some());
    }

    #[test]
    fn a_vanished_library_entry_can_clear_its_origin_while_keeping_the_local_file() {
        let (fixture, contracts) = imported_fixture();
        fs::remove_file(library_material(&fixture)).unwrap();
        fs::remove_file(fixture.library.join("content/materials/brick.mat.meta")).unwrap();
        let snapshot = rescan_library(&fixture, &contracts);
        let plan =
            plan_update_for_project(&fixture.project, &fixture.binding(), &snapshot, &contracts)
                .unwrap();
        let entry = plan
            .entries
            .iter()
            .find(|entry| entry.guid == fixture.material_guid)
            .unwrap();
        assert_eq!(entry.verdict, UpdateVerdict::LibraryMissing);
        let mut choices = BTreeMap::new();
        choices.insert(fixture.material_guid, UpdateChoice::ClearOrigin);
        let outcome = execute_update(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &plan,
            &choices,
            &contracts,
        )
        .unwrap();
        assert_eq!(outcome.cleared_origins, 1);
        assert!(project_material(&fixture).is_file());
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        assert!(
            catalog
                .get(fixture.material_guid)
                .unwrap()
                .library
                .is_none()
        );
    }

    #[test]
    fn a_changed_project_after_review_returns_a_fresh_plan_and_writes_nothing() {
        let (fixture, contracts) = imported_fixture();
        change_material(&library_material(&fixture), "library");
        let snapshot = rescan_library(&fixture, &contracts);
        let plan =
            plan_update_for_project(&fixture.project, &fixture.binding(), &snapshot, &contracts)
                .unwrap();
        change_material(&project_material(&fixture), "project");
        let error = execute_update(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &plan,
            &BTreeMap::new(),
            &contracts,
        )
        .unwrap_err();
        let UpdateFailure::PlanChanged { plan, .. } = error else {
            panic!("a changed project must require a fresh review: {error:?}");
        };
        let entry = plan
            .entries
            .iter()
            .find(|entry| entry.guid == fixture.material_guid)
            .unwrap();
        assert_eq!(entry.verdict, UpdateVerdict::Conflict);
        assert!(
            fs::read_to_string(project_material(&fixture))
                .unwrap()
                .contains("# project")
        );
    }

    #[test]
    fn a_changed_loader_kind_is_needs_reimport_and_never_applied_in_place() {
        let (fixture, contracts) = imported_fixture();
        let meta_path = fixture.library.join("content/materials/brick.mat.meta");
        let text = fs::read_to_string(&meta_path).unwrap();
        let changed = text.replace("MaterialLoader", "MaterialLoaderV2");
        assert_ne!(text, changed);
        fs::write(&meta_path, changed).unwrap();
        let snapshot = rescan_library(&fixture, &contracts);
        let plan =
            plan_update_for_project(&fixture.project, &fixture.binding(), &snapshot, &contracts)
                .unwrap();
        let entry = plan
            .entries
            .iter()
            .find(|entry| entry.guid == fixture.material_guid)
            .unwrap();
        assert_eq!(entry.verdict, UpdateVerdict::NeedsReimport);
        assert!(entry.structure_changed);
        assert!(entry.files.is_empty());
        assert!(!plan.can_apply(&BTreeMap::new()));
    }
}
