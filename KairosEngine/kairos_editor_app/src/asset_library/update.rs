//! Update planning and execution for Asset Libraries (M4, §6).
//!
//! Planning maps every project asset whose `.meta` origin names the library to
//! its library entry and runs the pure three-way planner. Execution rescans the
//! library first (a local rescan, or a fresh Git fetch at the bound reference),
//! applies the explicit conflict choices, reads library content from the local
//! folder or from the pinned Git commit, copies it to the asset's current
//! project path, advances `.meta` baselines, and keeps every project write in a
//! rollback journal.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use kairos_editor_asset_library::{
    AssetGuid, AssetTypeRegistry, DependencySpec, EntryDigest, FileDigest, LibraryBinding,
    LibraryOrigin, LibraryPath, LibrarySnapshot, LibrarySource, UpdateAction, UpdateAssetFacts,
    UpdateChoice, UpdateLocalFiles, UpdatePlan, UpdateScope, advanced_origin, plan_scoped_update,
};
use kairos_editor_core::{UpdateFailure, UpdateOutcome};
use kairos_engine::asset::project::{
    LibraryProvenance as ProjectLibraryProvenance, ProjectRecords, project_record_path,
};

use super::access;
use super::git::GitCli;
use super::imports;
use super::provenance;
use super::write::{BatchError, WriteBatch};

/// With no local value to parse, every hard edge of the replacement must
/// already resolve to a present project asset of the expected type.
fn dependencies_available(records: &ProjectRecords, dependencies: &[DependencySpec]) -> bool {
    dependencies.iter().all(|dep| match dep {
        DependencySpec::Asset {
            guid,
            expected_type,
        } => {
            !records.is_missing(*guid)
                && records
                    .get(*guid)
                    .is_some_and(|a| &a.asset_type == expected_type)
        }
        DependencySpec::Unsupported => false,
    })
}

/// Builds the update plan for every project asset whose `.meta` names the
/// snapshot's library.
#[cfg(test)]
fn plan_update_for_project(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<UpdatePlan, String> {
    plan_for_scope(
        root,
        binding,
        snapshot,
        UpdateScope::Library,
        contracts,
        git,
    )
}

pub(crate) fn plan_for_scope(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    scope: UpdateScope,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<UpdatePlan, String> {
    let catalog = ProjectRecords::load(root)
        .map_err(|error| format!("cannot read the project asset catalog: {error}"))?;
    let selected = match scope {
        UpdateScope::Library => None,
        UpdateScope::Asset(guid) => catalog.get(guid).and_then(imports::library_origin),
    };
    let mut facts = Vec::new();
    for asset in catalog.assets() {
        let Some(origin) = imports::library_origin(asset) else {
            continue;
        };
        if origin.library != snapshot.manifest.id || !scope.includes(&origin, selected.as_ref()) {
            continue;
        }
        let path = imports::project_relative_path(root, &asset.path)?;
        let asset_path = root.join(&asset.path);
        let missing = catalog.is_missing(asset.guid);
        let mut local_files = None;
        let (digest, dependencies, loader_changed) = if let Some(contract) =
            contracts.get(&asset.asset_type)
        {
            let meta_path = project_record_path(&asset_path);
            let meta = fs::read(&meta_path).map_err(|error| {
                format!(
                    "cannot read project record {}: {error}",
                    meta_path.display()
                )
            })?;
            imports::check_local_record(asset, &meta)?;
            let (digest, dependencies, value_digest) = if missing {
                let dependencies = snapshot
                    .entry(asset.guid)
                    .filter(|entry| dependencies_available(&catalog, &entry.dependencies))
                    .map(|entry| entry.dependencies.clone());
                (None, dependencies, None)
            } else {
                let value = fs::read(&asset_path).map_err(|error| {
                    format!(
                        "cannot read project asset {}: {error}",
                        asset_path.display()
                    )
                })?;
                let raw = FileDigest::from_bytes(&value);
                let digest = super::contracts::entry_digest(contract.as_ref(), &value, &meta, raw)
                    .map_err(|error| format!("{}: {error}", meta_path.display()))?;
                (
                    Some(digest),
                    contract.dependencies(&value, &meta).ok(),
                    Some(raw),
                )
            };
            local_files = Some(UpdateLocalFiles {
                value: value_digest,
                meta: FileDigest::from_bytes(&meta),
            });
            let loader_changed = match (snapshot.entry(asset.guid), contract.loader_kind(&meta)) {
                (Some(entry), Ok(local_kind)) if entry.asset_type == asset.asset_type => {
                    let library_meta_path = entry.path.with_suffix(".meta");
                    let library_meta = access::cached_file(
                        root,
                        binding,
                        snapshot,
                        &library_meta_path,
                    )
                    .or_else(|| {
                        matches!(binding.source, LibrarySource::Git { .. })
                            .then(|| {
                                access::read_file(root, binding, snapshot, &library_meta_path, git)
                                    .ok()
                            })
                            .flatten()
                    });
                    match library_meta {
                        Some(library_meta) => match contract.loader_kind(&library_meta) {
                            Ok(library_kind) => local_kind != library_kind,
                            Err(_) => true,
                        },
                        None => missing || matches!(binding.source, LibrarySource::Local { .. }),
                    }
                }
                _ => missing,
            };
            (
                digest,
                dependencies,
                loader_changed || (missing && contract.definition(&meta).is_err()),
            )
        } else {
            (None, None, false)
        };
        facts.push(UpdateAssetFacts {
            local_files,
            guid: asset.guid,
            asset_type: asset.asset_type.clone(),
            path,
            digest,
            origin,
            dependencies,
            loader_changed,
        });
    }
    Ok(plan_scoped_update(snapshot, &facts, scope))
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
    git: Option<&GitCli>,
) -> Result<UpdateOutcome, UpdateFailure> {
    execute_update_with_reader(
        root,
        binding,
        snapshot,
        confirmed,
        choices,
        contracts,
        git,
        |fresh, guid| access::read_entry(root, binding, fresh, guid, contracts, git),
    )
}

fn execute_update_with_reader(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &UpdatePlan,
    choices: &BTreeMap<AssetGuid, UpdateChoice>,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
    mut read: impl FnMut(&LibrarySnapshot, AssetGuid) -> Result<(Vec<u8>, Vec<u8>), String>,
) -> Result<UpdateOutcome, UpdateFailure> {
    if binding.id != snapshot.manifest.id || confirmed.library != snapshot.manifest.id {
        return Err(UpdateFailure::Failed(format!(
            "the update plan belongs to library {}, not the binding's {}",
            confirmed.library, binding.id
        )));
    }
    let fresh = access::snapshot(root, binding, contracts, git).map_err(UpdateFailure::Failed)?;
    let current = plan_for_scope(root, binding, &fresh, confirmed.scope, contracts, git)
        .map_err(UpdateFailure::Failed)?;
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
    let mut batch = WriteBatch::new(root).map_err(UpdateFailure::Failed)?;
    let mut saved_copies = Vec::new();
    let mut reserved_paths = BTreeSet::new();
    let work = current.work_summary(choices);
    let result = (|| -> Result<(), BatchError> {
        let mut families = BTreeSet::new();
        let mut changing = BTreeSet::new();
        for (entry, action) in current.applied_entries(choices) {
            changing.insert(entry.guid);
            families.extend(entry.origin.source_base);
            let expected = entry
                .local_files
                .ok_or_else(|| format!("{} has no reviewed file digests", entry.path))?;
            let project_asset = root.join(entry.path.as_path());
            let project_meta = project_record_path(&project_asset);
            let original_meta = fs::read(&project_meta)
                .map_err(|error| format!("cannot read {}: {error}", project_meta.display()))?;
            if FileDigest::from_bytes(&original_meta) != expected.meta {
                return Err(BatchError::Changed(project_meta));
            }
            let origin = || {
                entry
                    .current
                    .map(|digest| updated_provenance(&entry.origin, &fresh, digest))
                    .ok_or_else(|| {
                        format!("{} has no current library digest to record", entry.guid)
                    })
            };
            let updated = match action {
                UpdateAction::CopyLibrary | UpdateAction::SaveLocalCopyThenCopyLibrary => {
                    let (asset_bytes, library_meta) = read(&fresh, entry.guid)?;
                    if action == UpdateAction::SaveLocalCopyThenCopyLibrary {
                        let original = fs::read(&project_asset).map_err(|error| {
                            format!("cannot read {}: {error}", project_asset.display())
                        })?;
                        if Some(FileDigest::from_bytes(&original)) != expected.value {
                            return Err(BatchError::Changed(project_asset));
                        }
                        let copy_path = choose_copy_path(root, &entry.path, &mut reserved_paths)?;
                        let copy_meta =
                            provenance::local_copy_with_new_guid(&original_meta, AssetGuid::new())
                                .map_err(|error| format!("{}: {error}", entry.path))?;
                        let copy = root.join(copy_path.as_path());
                        batch.stage(project_record_path(&copy), None, &copy_meta)?;
                        batch.stage(copy, None, &original)?;
                        saved_copies.push(copy_path.as_str().to_owned());
                    }
                    batch.stage(project_asset, expected.value, &asset_bytes)?;
                    provenance::take_library_definition(&original_meta, &library_meta, &origin()?)
                }
                UpdateAction::AdvanceBase | UpdateAction::ClearOrigin => {
                    if let Some(digest) = expected.value {
                        batch.watch(project_asset, digest);
                    }
                    if action == UpdateAction::AdvanceBase {
                        // Keep Local and Converged acknowledge this exact
                        // revision even though they leave local bytes intact.
                        read(&fresh, entry.guid)?;
                        provenance::with_library_provenance(&original_meta, &origin()?)
                    } else {
                        provenance::without_library_provenance(&original_meta)
                    }
                }
            }
            .map_err(|error| format!("{}: {error}", entry.path))?;
            batch.stage(project_meta, Some(expected.meta), &updated)?;
        }
        // A sibling reviewed as up to date can change while another member downloads.
        for entry in &current.entries {
            if !changing.contains(&entry.guid)
                && entry
                    .origin
                    .source_base
                    .is_some_and(|family| families.contains(&family))
                && let Some(expected) = entry.local_files
            {
                let path = root.join(entry.path.as_path());
                batch.watch(project_record_path(&path), expected.meta);
                if let Some(digest) = expected.value {
                    batch.watch(path, digest);
                }
            }
        }
        // A dependency can disappear or a duplicate GUID can be claimed
        // while fetching the replacement. The batch guards the value and
        // sidecar themselves, including the no-clobber check at installation.
        if choices.values().any(|c| *c == UpdateChoice::RestoreMissing) {
            let records = ProjectRecords::load(root).map_err(|error| error.to_string())?;
            for (entry, _) in current.applied_entries(choices) {
                if choices.get(&entry.guid) == Some(&UpdateChoice::RestoreMissing)
                    && (!records.is_missing(entry.guid)
                        || !fresh
                            .entry(entry.guid)
                            .is_some_and(|e| dependencies_available(&records, &e.dependencies)))
                {
                    return Err(BatchError::Changed(root.join(entry.path.as_path())));
                }
            }
        }
        batch.commit()
    })();
    match result {
        Ok(()) => {}
        Err(BatchError::Failed(message)) => return Err(UpdateFailure::Failed(message)),
        Err(BatchError::Changed(path)) => {
            let plan = plan_for_scope(root, binding, &fresh, confirmed.scope, contracts, git)
                .map_err(|error| {
                    UpdateFailure::Failed(format!(
                        "{} changed during update: {error}",
                        path.display()
                    ))
                })?;
            return Err(UpdateFailure::PlanChanged {
                plan: Box::new(plan),
                snapshot: Box::new(fresh),
            });
        }
    }

    let locations = imports::load_imported_locations(root)
        .into_iter()
        .filter(|location| location.library == fresh.manifest.id)
        .collect();
    Ok(UpdateOutcome {
        library: fresh.manifest.id,
        library_name: fresh.manifest.name.clone(),
        revision: fresh.revision.as_str().to_owned(),
        taken: work.take_library,
        advanced: work.advance_base,
        saved_copies,
        cleared_origins: work.clear_origin,
        locations,
        project_changed: true,
    })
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
    let candidate = kairos_editor_asset_library::import::local_copy_path(path, |p| {
        reserved.contains(&p.as_str().to_lowercase())
            || fs::symlink_metadata(root.join(p.as_path())).is_ok()
    })?;
    for target in [&candidate, &candidate.with_suffix(".meta")] {
        reserved.insert(target.as_str().to_lowercase());
    }
    Ok(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_library::contracts::builtin_contracts;
    use crate::asset_library::imports::tests::Fixture;
    use crate::asset_library::scan;
    use kairos_editor_asset_library::{
        ImportDestination, ImportDisposition, LIBRARY_INDEX_FILE, UpdateVerdict,
    };
    use kairos_engine::asset::project::AssetCatalog;
    use std::path::PathBuf;
    use std::process::Command;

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
        let snapshot = scan::scan_local_library(
            &fixture.project,
            &fixture.library,
            Some(fixture.snapshot.manifest.id),
            contracts,
        )
        .unwrap();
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
    fn restore_recreates_the_renamed_asset_and_preserves_tags_and_identity() {
        use kairos_engine::asset::meta::AssetMetaMinimal;
        let (f, contracts) = imported_fixture();
        let root = &f.project;
        let old = project_material(&f);
        let renamed = old.with_file_name("renamed.mat");
        let sidecar = project_record_path(&renamed);
        let text = fs::read_to_string(project_record_path(&old)).unwrap();
        fs::write(
            &sidecar,
            text.replacen(
                "meta_format_version:",
                "tags: [\"local\"], meta_format_version:",
                1,
            ),
        )
        .unwrap();
        fs::remove_file(project_record_path(&old)).unwrap();
        fs::remove_file(&old).unwrap();
        change_material(&library_material(&f), "new library version");
        let snapshot = rescan_library(&f, &contracts);
        let binding = f.binding();
        let plan = plan_update_for_project(root, &binding, &snapshot, &contracts, None).unwrap();
        assert!(!plan.can_apply(&BTreeMap::new()));
        let choices = BTreeMap::from([(f.material_guid, UpdateChoice::RestoreMissing)]);
        let outcome =
            execute_update(root, &binding, &snapshot, &plan, &choices, &contracts, None).unwrap();
        assert_eq!(outcome.taken, 1);
        assert_eq!(outcome.locations.len(), 3);
        assert!(!old.exists());
        assert_eq!(
            fs::read(&renamed).unwrap(),
            fs::read(library_material(&f)).unwrap()
        );
        let catalog = AssetCatalog::load(root).unwrap();
        let asset = catalog.get(f.material_guid).unwrap();
        assert_eq!(root.join(&asset.path), renamed);
        assert_eq!(
            asset.library.as_ref().unwrap().revision,
            snapshot.revision.as_str()
        );
        assert_eq!(
            AssetMetaMinimal::deserialize(&fs::read(sidecar).unwrap())
                .unwrap()
                .tags,
            ["local"]
        );
        let after = plan_update_for_project(root, &binding, &snapshot, &contracts, None).unwrap();
        assert!(
            after
                .entries
                .iter()
                .all(|e| e.verdict == UpdateVerdict::UpToDate)
        );
    }

    #[test]
    fn restore_rechecks_dependencies_and_never_overwrites_a_reappearing_value() {
        for reappears in [true, false] {
            let (f, contracts) = imported_fixture();
            let root = &f.project;
            let local = project_material(&f);
            let sidecar = project_record_path(&local);
            let original = fs::read(&sidecar).unwrap();
            fs::remove_file(&local).unwrap();
            let snapshot = rescan_library(&f, &contracts);
            let binding = f.binding();
            let plan =
                plan_update_for_project(root, &binding, &snapshot, &contracts, None).unwrap();
            let choices = BTreeMap::from([(f.material_guid, UpdateChoice::RestoreMissing)]);
            let result = execute_update_with_reader(
                root,
                &binding,
                &snapshot,
                &plan,
                &choices,
                &contracts,
                None,
                |fresh, guid| {
                    if reappears {
                        fs::copy(library_material(&f), &local).unwrap();
                        change_material(&local, "external save");
                    } else {
                        fs::remove_file(root.join("res/env/shaders/light.wgsl")).unwrap();
                    }
                    access::read_entry(root, &binding, fresh, guid, &contracts, None)
                },
            );
            let Err(UpdateFailure::PlanChanged { plan, .. }) = result else {
                panic!("expected review after concurrent change: {result:?}")
            };
            assert!(!plan.can_apply(&choices));
            assert_eq!(fs::read(&sidecar).unwrap(), original);
            if reappears {
                assert!(
                    fs::read_to_string(&local)
                        .unwrap()
                        .contains("external save")
                );
            } else {
                assert!(!local.exists());
                assert!(
                    plan.entries
                        .iter()
                        .find(|e| e.guid == f.shader_guid)
                        .unwrap()
                        .can_restore()
                );
            }
        }
    }

    #[test]
    fn publish_reads_only_missing_values_reached_from_the_selection() {
        let (f, contracts) = imported_fixture();
        fs::remove_file(project_material(&f)).unwrap();
        let destination = ImportDestination::parse("res/more").unwrap();
        let plan = |guid| {
            crate::asset_library::publish::plan_publish_for_guids(
                &f.project,
                &f.snapshot,
                &[guid],
                &destination,
                &contracts,
            )
        };
        assert!(plan(f.shader_guid).is_ok());
        assert!(
            plan(f.material_guid)
                .unwrap_err()
                .contains("missing project asset res/env/materials/brick.mat")
        );
    }

    #[test]
    fn missing_local_file_does_not_block_an_independent_update_or_import() {
        let (f, contracts) = imported_fixture();
        let root = &f.project;
        let missing = project_material(&f);
        let sidecar = project_record_path(&missing);
        let original = fs::read(&sidecar).unwrap();
        fs::remove_file(&missing).unwrap();
        assert!(AssetCatalog::load(root).is_err());
        let library_shader = f.library.join("content/shaders/light.wgsl");
        fs::write(&library_shader, b"// library update").unwrap();
        let snapshot = rescan_library(&f, &contracts);
        let binding = f.binding();
        let plan = plan_update_for_project(root, &binding, &snapshot, &contracts, None).unwrap();
        let row = plan
            .entries
            .iter()
            .find(|e| e.guid == f.material_guid)
            .unwrap();
        assert_eq!(row.verdict, UpdateVerdict::LocalMissing);
        assert_eq!(row.files.len(), 2);
        assert_eq!(plan.work_summary(&BTreeMap::new()).take_library, 1);
        let outcome = execute_update(
            root,
            &binding,
            &snapshot,
            &plan,
            &BTreeMap::new(),
            &contracts,
            None,
        )
        .unwrap();
        assert_eq!(outcome.taken, 1);
        assert!(!missing.exists());
        assert_eq!(fs::read(&sidecar).unwrap(), original);
        assert_eq!(
            fs::read(root.join("res/env/shaders/light.wgsl")).unwrap(),
            b"// library update"
        );
        assert_eq!(
            outcome.locations.len(),
            2,
            "missing assets must not hide their library search result"
        );
        let destination = ImportDestination::parse("res/more").unwrap();
        let same_guid = imports::plan_import_for_project(
            root,
            &snapshot,
            &[f.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(
            same_guid.is_blocked(),
            "the orphan sidecar still owns its identity"
        );
        let independent = imports::plan_import_for_project(
            root,
            &snapshot,
            &[f.shader_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(!independent.is_blocked());
    }

    #[test]
    fn update_does_not_overwrite_a_save_while_waiting_for_library_content() {
        let (fixture, contracts) = imported_fixture();
        let root = &fixture.project;
        let binding = fixture.binding();
        let project = project_material(&fixture);
        change_material(&library_material(&fixture), "library");
        let snapshot = rescan_library(&fixture, &contracts);
        let plan = plan_update_for_project(root, &binding, &snapshot, &contracts, None).unwrap();
        let initial_meta = fs::read(project_record_path(&project)).unwrap();
        let result = execute_update_with_reader(
            root,
            &binding,
            &snapshot,
            &plan,
            &BTreeMap::new(),
            &contracts,
            None,
            |fresh, guid| {
                change_material(&project, "external save");
                access::read_entry(root, &binding, fresh, guid, &contracts, None)
            },
        );
        assert!(
            fs::read_to_string(&project)
                .unwrap()
                .contains("external save"),
            "local save was overwritten"
        );
        assert_eq!(
            fs::read(project_record_path(&project)).unwrap(),
            initial_meta
        );
        assert!(matches!(result, Err(UpdateFailure::PlanChanged { .. })));
    }

    #[test]
    fn metadata_only_save_during_a_later_download_leaves_the_whole_batch_uninstalled() {
        let (fixture, contracts) = imported_fixture();
        let root = &fixture.project;
        let binding = fixture.binding();
        let project = project_material(&fixture);
        let original = fs::read(&project).unwrap();
        let meta = project_record_path(&project);
        let edited = fs::read_to_string(&meta).unwrap().replacen(
            "meta_format_version:",
            "tags: [\"local edit\"], meta_format_version:",
            1,
        );
        change_material(&library_material(&fixture), "library");
        let shader = fixture.library.join("content/shaders/light.wgsl");
        fs::write(
            &shader,
            format!(
                "{}\n// library change",
                fs::read_to_string(&shader).unwrap()
            ),
        )
        .unwrap();
        let local_shader = root.join("res/env/shaders/light.wgsl");
        let original_shader = fs::read(&local_shader).unwrap();
        let snapshot = rescan_library(&fixture, &contracts);
        let plan = plan_update_for_project(root, &binding, &snapshot, &contracts, None).unwrap();
        let mut reads = 0;
        let result = execute_update_with_reader(
            root,
            &binding,
            &snapshot,
            &plan,
            &BTreeMap::new(),
            &contracts,
            None,
            |fresh, guid| {
                reads += 1;
                if reads == 2 {
                    assert_eq!(fs::read(&project).unwrap(), original);
                    fs::write(&meta, &edited).unwrap();
                }
                access::read_entry(root, &binding, fresh, guid, &contracts, None)
            },
        );
        assert_eq!(reads, 2);
        let Err(UpdateFailure::PlanChanged {
            plan: refreshed, ..
        }) = result
        else {
            panic!("expected the edited sidecar to require review: {result:?}");
        };
        assert_ne!(plan, *refreshed);
        assert_eq!(fs::read_to_string(&meta).unwrap(), edited);
        assert_eq!(fs::read(&project).unwrap(), original);
        assert_eq!(fs::read(&local_shader).unwrap(), original_shader);
        assert_eq!(
            fs::read_dir(root.join("Library/asset_libraries/staging"))
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn single_asset_retry_after_a_concurrent_edit_never_expands_to_the_whole_library() {
        let (f, contracts) = imported_fixture();
        let root = &f.project;
        let binding = f.binding();
        let scope = UpdateScope::Asset(f.material_guid);
        change_material(&library_material(&f), "library");
        let snapshot = rescan_library(&f, &contracts);
        let plan = plan_for_scope(root, &binding, &snapshot, scope, &contracts, None).unwrap();
        let project = project_material(&f);
        let result = execute_update_with_reader(
            root,
            &binding,
            &snapshot,
            &plan,
            &BTreeMap::new(),
            &contracts,
            None,
            |fresh, guid| {
                change_material(&project, "external edit");
                access::read_entry(root, &binding, fresh, guid, &contracts, None)
            },
        );
        let Err(UpdateFailure::PlanChanged { plan, .. }) = result else {
            panic!("{result:?}")
        };
        assert_eq!(plan.scope, scope);
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.entries[0].verdict, UpdateVerdict::Conflict);
        assert!(
            fs::read_to_string(&project)
                .unwrap()
                .contains("external edit")
        );
        let meta = project_record_path(&project);
        fs::write(
            &meta,
            provenance::without_library_provenance(&fs::read(&meta).unwrap()).unwrap(),
        )
        .unwrap();
        let after = plan_for_scope(root, &binding, &snapshot, scope, &contracts, None).unwrap();
        assert!(after.entries.is_empty() && !after.blockers.is_empty());
    }

    #[test]
    fn checking_one_material_does_not_update_an_independent_shader() {
        let (f, contracts) = imported_fixture();
        change_material(&library_material(&f), "material changed");
        fs::write(f.library.join("content/shaders/light.wgsl"), "// unrelated").unwrap();
        let shader = f.project.join("res/env/shaders/light.wgsl");
        let before = fs::read(&shader).unwrap();
        let meta = fs::read(project_record_path(&shader)).unwrap();
        let snapshot = rescan_library(&f, &contracts);
        let all =
            plan_update_for_project(&f.project, &f.binding(), &snapshot, &contracts, None).unwrap();
        assert_eq!(all.work_summary(&BTreeMap::new()).take_library, 2);
        let plan = plan_for_scope(
            &f.project,
            &f.binding(),
            &snapshot,
            UpdateScope::Asset(f.material_guid),
            &contracts,
            None,
        )
        .unwrap();
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.entries[0].guid, f.material_guid);
        let outcome = execute_update(
            &f.project,
            &f.binding(),
            &snapshot,
            &plan,
            &BTreeMap::new(),
            &contracts,
            None,
        )
        .unwrap();
        assert_eq!(outcome.taken, 1);
        assert_eq!(outcome.locations.len(), 3);
        assert_eq!(
            fs::read(project_material(&f)).unwrap(),
            fs::read(library_material(&f)).unwrap()
        );
        assert_eq!(fs::read(&shader).unwrap(), before);
        assert_eq!(fs::read(project_record_path(shader)).unwrap(), meta);
    }

    #[test]
    fn a_fast_forward_update_rewrites_the_project_file_and_advances_the_base() {
        let (fixture, contracts) = imported_fixture();
        change_material(&library_material(&fixture), "library");
        let snapshot = rescan_library(&fixture, &contracts);
        let plan = plan_update_for_project(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &contracts,
            None,
        )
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
            None,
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
    fn taking_library_content_preserves_project_tags_including_local_removals() {
        use kairos_engine::asset::meta::AssetMetaMinimal;
        for (tags, choice) in [
            (vec!["Project/Keep"], None),
            (vec![], Some(UpdateChoice::TakeLibrary)),
            (vec!["Project/Edited"], Some(UpdateChoice::SaveLocalCopy)),
        ] {
            let (fixture, contracts) = imported_fixture();
            let local = project_material(&fixture);
            let library = library_material(&fixture);
            let tag = |path: &Path, tags: &[&str]| {
                let meta = project_record_path(path);
                let text = fs::read_to_string(&meta).unwrap();
                fs::write(
                    meta,
                    text.replacen(
                        "meta_format_version:",
                        &format!("tags: {tags:?}, meta_format_version:"),
                        1,
                    ),
                )
                .unwrap();
            };
            tag(&local, &tags);
            tag(&library, &["Library/Other"]);
            change_material(&library, "library");
            let mut choices = BTreeMap::new();
            if let Some(choice) = choice {
                change_material(&local, "local");
                choices.insert(fixture.material_guid, choice);
            }
            let snapshot = rescan_library(&fixture, &contracts);
            let plan = plan_update_for_project(
                &fixture.project,
                &fixture.binding(),
                &snapshot,
                &contracts,
                None,
            )
            .unwrap();
            let outcome = execute_update(
                &fixture.project,
                &fixture.binding(),
                &snapshot,
                &plan,
                &choices,
                &contracts,
                None,
            )
            .unwrap();
            assert_eq!(outcome.taken, 1);
            assert_eq!(fs::read(&local).unwrap(), fs::read(&library).unwrap());
            let meta = fs::read(project_record_path(&local)).unwrap();
            assert_eq!(AssetMetaMinimal::deserialize(&meta).unwrap().tags, tags);
            for copy in outcome.saved_copies {
                let meta = fs::read(project_record_path(fixture.project.join(copy))).unwrap();
                assert_eq!(AssetMetaMinimal::deserialize(&meta).unwrap().tags, tags);
            }
        }
    }

    #[test]
    fn a_conflict_keep_local_advances_the_base_without_touching_local_bytes() {
        let (fixture, contracts) = imported_fixture();
        change_material(&library_material(&fixture), "library");
        change_material(&project_material(&fixture), "project");
        let local_before = fs::read(project_material(&fixture)).unwrap();
        let snapshot = rescan_library(&fixture, &contracts);
        let plan = plan_update_for_project(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &contracts,
            None,
        )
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
            None,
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
        let plan = plan_update_for_project(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &contracts,
            None,
        )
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
            None,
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
        let plan = plan_update_for_project(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &contracts,
            None,
        )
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
            None,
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
        let plan = plan_update_for_project(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &contracts,
            None,
        )
        .unwrap();
        change_material(&project_material(&fixture), "project");
        let error = execute_update(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &plan,
            &BTreeMap::new(),
            &contracts,
            None,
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
        let plan = plan_update_for_project(
            &fixture.project,
            &fixture.binding(),
            &snapshot,
            &contracts,
            None,
        )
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

    fn git_ok(git: &crate::asset_library::git::GitCli, cwd: &Path, args: &[&str]) -> String {
        let output = Command::new(git.program())
            .current_dir(cwd)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("run Git for an update fixture");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn git_dir_ok(git: &crate::asset_library::git::GitCli, repo: &Path, args: &[&str]) -> String {
        let output = Command::new(git.program())
            .arg("--git-dir")
            .arg(repo)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("run Git for an update fixture");
        assert!(
            output.status.success(),
            "git --git-dir {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn copy_directory(from: &Path, to: &Path) {
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_directory(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    struct GitUpdateFixture {
        _temp: tempfile::TempDir,
        remote: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    }

    fn git_update_fixture(
        fixture: &Fixture,
        contracts: &AssetTypeRegistry,
        git: &crate::asset_library::git::GitCli,
    ) -> GitUpdateFixture {
        git_update_fixture_with(fixture, contracts, git, |_, _| {})
    }

    fn git_update_fixture_with(
        fixture: &Fixture,
        contracts: &AssetTypeRegistry,
        git: &GitCli,
        edit: impl FnOnce(&Path, &mut kairos_editor_asset_library::LibraryIndex),
    ) -> GitUpdateFixture {
        let temp = tempfile::tempdir().unwrap();
        let seed = temp.path().join("seed");
        copy_directory(&fixture.library, &seed);
        change_material(
            &seed.join("content/materials/brick.mat"),
            "library from git",
        );
        let snapshot = scan::scan_local_library(
            &fixture.project,
            &seed,
            Some(fixture.snapshot.manifest.id),
            contracts,
        )
        .unwrap();
        fs::write(
            seed.join(LIBRARY_INDEX_FILE),
            snapshot.to_index().serialize(),
        )
        .unwrap();
        let checked = scan::scan_local_library(
            &fixture.project,
            &seed,
            Some(fixture.snapshot.manifest.id),
            contracts,
        )
        .unwrap();
        assert!(!checked.is_stale(), "{:?}", checked.diagnostics);
        let mut index = checked.to_index();
        edit(&seed, &mut index);
        fs::write(seed.join(LIBRARY_INDEX_FILE), index.serialize()).unwrap();
        git_ok(git, &seed, &["init", "-q", "-b", "main"]);
        git_ok(git, &seed, &["config", "user.name", "Kairos Test"]);
        git_ok(
            git,
            &seed,
            &["config", "user.email", "kairos@example.invalid"],
        );
        git_ok(git, &seed, &["add", "-A"]);
        git_ok(git, &seed, &["commit", "-q", "-m", "library update"]);
        let remote = temp.path().join("remote.git");
        git_ok(
            git,
            temp.path(),
            &[
                "clone",
                "--bare",
                "-q",
                seed.to_str().unwrap(),
                remote.to_str().unwrap(),
            ],
        );
        git_dir_ok(git, &remote, &["config", "uploadpack.allowFilter", "true"]);
        git_dir_ok(
            git,
            &remote,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        );
        let binding = LibraryBinding::git(
            fixture.snapshot.manifest.id,
            remote.to_string_lossy().into_owned(),
            Some("main".into()),
        )
        .unwrap();
        let snapshot = access::snapshot(&fixture.project, &binding, contracts, Some(git)).unwrap();
        GitUpdateFixture {
            _temp: temp,
            remote,
            binding,
            snapshot,
        }
    }

    #[test]
    fn a_git_library_update_reads_the_pinned_commit_and_advances_the_origin() {
        let Some(git) = crate::asset_library::git::GitCli::discover().ok() else {
            return;
        };
        let (fixture, contracts) = imported_fixture();
        let git_fixture = git_update_fixture(&fixture, &contracts, &git);
        let plan = plan_update_for_project(
            &fixture.project,
            &git_fixture.binding,
            &git_fixture.snapshot,
            &contracts,
            Some(&git),
        )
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
            &git_fixture.binding,
            &git_fixture.snapshot,
            &plan,
            &BTreeMap::new(),
            &contracts,
            Some(&git),
        )
        .unwrap();
        assert_eq!(outcome.taken, 1);
        assert!(
            fs::read_to_string(project_material(&fixture))
                .unwrap()
                .contains("# library from git")
        );
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        let provenance = catalog
            .get(fixture.material_guid)
            .unwrap()
            .library
            .as_ref()
            .unwrap();
        assert_eq!(provenance.base, entry.current.unwrap().to_string());
        assert_eq!(provenance.revision, git_fixture.snapshot.revision.as_str());
        assert_eq!(provenance.library, git_fixture.binding.id.to_string());
        assert_eq!(
            git_dir_ok(&git, &git_fixture.remote, &["rev-parse", "refs/heads/main"]),
            git_fixture.snapshot.revision.as_str(),
            "update reads the pinned commit and never writes the library"
        );
    }

    #[test]
    fn git_update_rejects_wrong_identity_even_when_the_file_table_matches() {
        let Ok(git) = GitCli::discover() else { return };
        let (fixture, contracts) = imported_fixture();
        let local = project_material(&fixture);
        let meta = project_record_path(&local);
        let before = (fs::read(&local).unwrap(), fs::read(&meta).unwrap());
        let remote = git_update_fixture_with(&fixture, &contracts, &git, |seed, index| {
            let path = "materials/brick.mat.meta";
            let file = seed.join("content").join(path);
            let changed = fs::read_to_string(&file).unwrap().replace(
                &fixture.material_guid.to_string(),
                &AssetGuid::new().to_string(),
            );
            fs::write(file, &changed).unwrap();
            index
                .files
                .iter_mut()
                .find(|f| f.path.as_str() == path)
                .unwrap()
                .digest = kairos_editor_asset_library::FileDigest::from_bytes(changed.as_bytes());
        });
        let plan = plan_update_for_project(
            &fixture.project,
            &remote.binding,
            &remote.snapshot,
            &contracts,
            Some(&git),
        )
        .unwrap();
        let result = execute_update(
            &fixture.project,
            &remote.binding,
            &remote.snapshot,
            &plan,
            &BTreeMap::new(),
            &contracts,
            Some(&git),
        );
        assert!(
            matches!(&result, Err(UpdateFailure::Failed(message)) if message.contains("identity")),
            "{result:?}"
        );
        assert_eq!(
            before,
            (fs::read(&local).unwrap(), fs::read(&meta).unwrap())
        );

        // Keeping a local edit still advances the recorded base. An invalid
        // remote identity must not be acknowledged by a metadata-only update.
        change_material(&local, "local");
        let before = (fs::read(&local).unwrap(), fs::read(&meta).unwrap());
        let plan = plan_update_for_project(
            &fixture.project,
            &remote.binding,
            &remote.snapshot,
            &contracts,
            Some(&git),
        )
        .unwrap();
        let choices = BTreeMap::from([(fixture.material_guid, UpdateChoice::KeepLocal)]);
        assert_eq!(plan.work_summary(&choices).advance_base, 1);
        let result = execute_update(
            &fixture.project,
            &remote.binding,
            &remote.snapshot,
            &plan,
            &choices,
            &contracts,
            Some(&git),
        );
        assert!(
            matches!(&result, Err(UpdateFailure::Failed(message)) if message.contains("identity")),
            "{result:?}"
        );
        assert_eq!(before, (fs::read(local).unwrap(), fs::read(meta).unwrap()));
    }

    #[test]
    fn git_import_rejects_unreported_material_dependencies_before_install() {
        let Ok(git) = GitCli::discover() else { return };
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let remote = git_update_fixture_with(&fixture, &contracts, &git, |_, index| {
            index
                .entries
                .iter_mut()
                .find(|e| e.guid == fixture.material_guid)
                .unwrap()
                .dependencies
                .clear();
        });
        let plan = imports::plan_import_for_project(
            &fixture.project,
            &remote.snapshot,
            &[fixture.material_guid],
            &ImportDestination::parse("res/env").unwrap(),
            false,
            &contracts,
        )
        .unwrap();
        assert_eq!(plan.entries.len(), 1);
        let result = imports::execute_import(
            &fixture.project,
            &remote.binding,
            &remote.snapshot,
            &plan,
            &contracts,
            Some(&git),
        );
        assert!(
            matches!(&result, Err(kairos_editor_core::ImportFailure::Failed(message))
            if message.contains("dependencies")),
            "{result:?}"
        );
        assert!(!fixture.project.join("res/env").exists());
    }
    fn add_shader_dependency(fixture: &Fixture) -> AssetGuid {
        let next = AssetGuid::new();
        let material = library_material(fixture);
        let text = fs::read_to_string(&material).unwrap();
        fs::write(
            &material,
            text.replace(&fixture.shader_guid.to_string(), &next.to_string()),
        )
        .unwrap();
        let path = fixture.library.join("content/shaders/new.wgsl");
        fs::write(&path, "// new shader").unwrap();
        fs::write(
            project_record_path(&path),
            imports::tests::meta(next, "shader", "kairos_graphics::shader::ShaderLoader"),
        )
        .unwrap();
        next
    }

    fn review_reimport(
        root: &Path,
        binding: &LibraryBinding,
        snapshot: &LibrarySnapshot,
        contracts: &AssetTypeRegistry,
        git: Option<&GitCli>,
        guid: AssetGuid,
    ) -> kairos_editor_asset_library::ImportPlan {
        let update = plan_update_for_project(root, binding, snapshot, contracts, git).unwrap();
        let row = update.entries.iter().find(|e| e.guid == guid).unwrap();
        assert!(row.can_reimport(), "{row:?}");
        let plan = imports::plan_reimport_for_project(
            root,
            snapshot,
            &row.origin,
            &ImportDestination::parse("res/additions").unwrap(),
            contracts,
        )
        .unwrap();
        assert!(plan.can_import(), "{:?}", plan.blockers);
        plan
    }

    #[test]
    fn reimport_moves_no_existing_files_and_keeps_project_tags_and_old_dependencies() {
        use kairos_engine::asset::meta::AssetMetaMinimal;
        let (fixture, contracts) = imported_fixture();
        let root = &fixture.project;
        let old = project_material(&fixture);
        let moved = root.join("res/renamed.mat");
        fs::rename(&old, &moved).unwrap();
        let sidecar = project_record_path(&moved);
        fs::rename(project_record_path(&old), &sidecar).unwrap();
        let meta = fs::read_to_string(&sidecar).unwrap();
        fs::write(
            &sidecar,
            meta.replacen(
                "meta_format_version:",
                "tags: [\"Keep\"], meta_format_version:",
                1,
            ),
        )
        .unwrap();
        let shader = add_shader_dependency(&fixture);
        let snapshot = rescan_library(&fixture, &contracts);
        let binding = fixture.binding();
        let plan = review_reimport(
            root,
            &binding,
            &snapshot,
            &contracts,
            None,
            fixture.material_guid,
        );
        assert_eq!(plan.overwrites.len(), 2);
        assert_eq!(plan.files.len(), 4);
        let result =
            imports::execute_import(root, &binding, &snapshot, &plan, &contracts, None).unwrap();
        assert_eq!(result.copied_entries, 2);
        assert!(
            result
                .locations
                .iter()
                .any(|r| r.entry == fixture.material_guid && r.path == "res/renamed.mat")
        );
        assert!(!old.exists());
        assert!(root.join("res/env/shaders/light.wgsl").is_file());
        assert!(root.join("res/additions/shaders/new.wgsl").is_file());
        assert!(
            fs::read_to_string(moved)
                .unwrap()
                .contains(&shader.to_string())
        );
        assert_eq!(
            AssetMetaMinimal::deserialize(&fs::read(sidecar).unwrap())
                .unwrap()
                .tags,
            ["Keep"]
        );
        let after = plan_update_for_project(root, &binding, &snapshot, &contracts, None).unwrap();
        assert!(
            after
                .entries
                .iter()
                .all(|row| row.verdict == UpdateVerdict::UpToDate),
            "{after:?}"
        );
    }

    #[test]
    fn reimport_respects_edits_after_preview_and_during_the_last_fetch() {
        use kairos_editor_core::ImportFailure;
        for concurrent in [false, true] {
            let (fixture, contracts) = imported_fixture();
            let root = &fixture.project;
            add_shader_dependency(&fixture);
            let snapshot = rescan_library(&fixture, &contracts);
            let binding = fixture.binding();
            let plan = review_reimport(
                root,
                &binding,
                &snapshot,
                &contracts,
                None,
                fixture.material_guid,
            );
            let path = project_material(&fixture);
            let meta = project_record_path(&path);
            let previous = fs::read(&meta).unwrap();
            if !concurrent {
                change_material(&path, "save");
            }
            let result = imports::execute_import_reporting(
                root,
                &binding,
                &snapshot,
                &plan,
                &contracts,
                None,
                &mut |done, total| {
                    if concurrent && done == total {
                        change_material(&path, "save");
                    }
                },
            );
            assert!(
                matches!(result,Err(ImportFailure::PlanChanged(ref next)) if next.is_blocked()),
                "{result:?}"
            );
            assert!(fs::read_to_string(path).unwrap().contains("# save"));
            assert_eq!(previous, fs::read(meta).unwrap());
            assert!(!root.join("res/additions").exists());
        }
    }

    #[test]
    fn reimport_from_a_git_revision_checks_the_new_closure_and_updates_the_base() {
        let Ok(git) = GitCli::discover() else {
            return;
        };
        let (fixture, contracts) = imported_fixture();
        let shader = add_shader_dependency(&fixture);
        let remote = git_update_fixture(&fixture, &contracts, &git);
        let root = &fixture.project;
        let plan = review_reimport(
            root,
            &remote.binding,
            &remote.snapshot,
            &contracts,
            Some(&git),
            fixture.material_guid,
        );
        imports::execute_import(
            root,
            &remote.binding,
            &remote.snapshot,
            &plan,
            &contracts,
            Some(&git),
        )
        .unwrap();
        assert!(
            fs::read_to_string(project_material(&fixture))
                .unwrap()
                .contains(&shader.to_string())
        );
        let after = plan_update_for_project(
            root,
            &remote.binding,
            &remote.snapshot,
            &contracts,
            Some(&git),
        )
        .unwrap();
        for guid in [fixture.material_guid, shader] {
            let row = after.entries.iter().find(|e| e.guid == guid).unwrap();
            assert_eq!(row.verdict, UpdateVerdict::UpToDate);
            assert_eq!(row.origin.revision, remote.snapshot.revision);
        }
    }

    #[test]
    fn reimport_a_growing_source_family_installs_the_ledger_and_members_together() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let library = temp.path().join("library");
        fs::create_dir_all(root.join("res")).unwrap();
        let sample =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../asset-libraries/harbor-kit");
        copy_directory(&sample, &library);
        let contracts = builtin_contracts();
        let snapshot = scan::scan_local_library(&root, &library, None, &contracts).unwrap();
        let binding = LibraryBinding::local(snapshot.manifest.id, &library);
        let guid = snapshot.entry_by_path("models/crate.mesh").unwrap().guid;
        let plan = imports::plan_import_for_project(
            &root,
            &snapshot,
            &[guid],
            &ImportDestination::parse("res").unwrap(),
            true,
            &contracts,
        )
        .unwrap();
        imports::execute_import(&root, &binding, &snapshot, &plan, &contracts, None).unwrap();
        let models = library.join("res/models");
        let second = AssetGuid::new();
        fs::copy(models.join("crate.mesh"), models.join("added.mesh")).unwrap();
        let mesh_meta = fs::read_to_string(models.join("crate.mesh.meta")).unwrap();
        fs::write(
            models.join("added.mesh.meta"),
            mesh_meta.replace(&guid.to_string(), &second.to_string()),
        )
        .unwrap();
        let source_meta = models.join("crate.glb.meta");
        let text = fs::read_to_string(&source_meta).unwrap();
        let start = text.find("entries: [").unwrap() + "entries: [".len();
        let end = start + text[start..].find(']').unwrap();
        let added = text[start..end]
            .replace(&guid.to_string(), &second.to_string())
            .replace("mesh/0", "mesh/1");
        fs::write(
            source_meta,
            format!("{}{}{}", &text[..end], added, &text[end..]),
        )
        .unwrap();
        let scanned = scan::scan_local_library(&root, &library, None, &contracts).unwrap();
        fs::write(
            library.join(LIBRARY_INDEX_FILE),
            scanned.to_index().serialize(),
        )
        .unwrap();
        let fresh = scan::scan_local_library(&root, &library, None, &contracts).unwrap();
        let plan = review_reimport(&root, &binding, &fresh, &contracts, None, guid);
        assert_eq!(plan.overwrites.len(), 4);
        let project_source = root.join("res/models/crate.glb");
        let old = fs::read(&project_source).unwrap();
        let before = fs::read(project_record_path(&project_source)).unwrap();
        fs::write(&project_source, b"edited locally").unwrap();
        let rejected = imports::execute_import(&root, &binding, &fresh, &plan, &contracts, None);
        assert!(
            matches!(rejected, Err(kairos_editor_core::ImportFailure::PlanChanged(ref next)) if next.is_blocked()),
            "{rejected:?}"
        );
        assert_eq!(
            before,
            fs::read(project_record_path(&project_source)).unwrap()
        );
        assert!(!root.join("res/additions").exists());
        fs::write(&project_source, old).unwrap();
        imports::execute_import(&root, &binding, &fresh, &plan, &contracts, None).unwrap();
        assert!(root.join("res/additions/models/added.mesh").is_file());
        assert!(
            fs::read_to_string(project_record_path(&project_source))
                .unwrap()
                .contains(&second.to_string())
        );
        let after = plan_update_for_project(&root, &binding, &fresh, &contracts, None).unwrap();
        for member in [guid, second] {
            let row = after.entries.iter().find(|e| e.guid == member).unwrap();
            assert_eq!(row.verdict, UpdateVerdict::UpToDate);
            assert_eq!(
                row.origin.source_base,
                fresh.entry(guid).unwrap().source_family
            );
        }
    }
}
