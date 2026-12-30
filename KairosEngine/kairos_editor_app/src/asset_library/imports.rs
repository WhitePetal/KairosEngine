//! Import planning and execution for Asset Libraries.
//!
//! Planning reads only metadata and project facts. Execution recomputes the
//! plan first, so a stale dialog can never write against a changed project or
//! `.meta` provenance; it then fetches each closure file at the snapshot
//! revision, verifies the bytes and stages copies and baseline changes together.
//! The shared write batch guards reused assets and refuses new collisions.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use kairos_editor_asset_library::{
    AssetGuid, AssetTypeRegistry, EntryDigest, FileDigest, ImportDestination, ImportDisposition,
    ImportFileRole, ImportMode, ImportPlan, LibraryBinding, LibraryId, LibraryOrigin, LibraryPath,
    LibraryRevision, LibrarySnapshot, ProjectAssetFacts, ProjectImportFacts, SourceFamily,
    SourceFamilyDigest, plan_import, plan_import_with_mode,
};
use kairos_editor_core::{ImportFailure, ImportOutcome, ImportedAssetLocation};
use kairos_engine::asset::project::{
    LibraryProvenance, ProjectAsset, ProjectRecords, project_record_path,
};

use super::access;
use super::git::GitCli;
use super::provenance;

use super::write::{BatchError, WriteBatch};

/// Reads the Library origins stored in project `.meta` records into the rows
/// used by the Project panel to show an imported asset's source and to replace
/// its duplicate Library search hit. A missing or invalid catalog is treated as
/// "nothing known" rather than failing boot or hiding the project's own assets.
pub(crate) fn load_imported_locations(root: &Path) -> Vec<ImportedAssetLocation> {
    let Ok(catalog) = ProjectRecords::load(root) else {
        return Vec::new();
    };
    let mut locations = Vec::new();
    for asset in catalog.assets().filter(|a| !catalog.is_missing(a.guid)) {
        let Some(origin) = asset.library.as_ref() else {
            continue;
        };
        let Ok(path) = project_relative_path(root, &asset.path) else {
            continue;
        };
        locations.extend(imported_location(&path, origin));
    }

    locations.sort_by_key(|location| (location.library, location.entry));
    locations.dedup_by_key(|location| (location.library, location.entry));
    locations
}

/// Use the persisted source GUID for both boot and incremental projections.
pub(crate) fn imported_location(
    path: &LibraryPath,
    origin: &LibraryProvenance,
) -> Option<ImportedAssetLocation> {
    Some(ImportedAssetLocation {
        library: origin.library.parse().ok()?,
        library_name: origin.library_name.clone(),
        entry: origin.entry,
        path: path.as_str().to_owned(),
    })
}

pub(super) fn plan_for_mode(
    root: &Path,
    snapshot: &LibrarySnapshot,
    selection: &[AssetGuid],
    destination: &ImportDestination,
    include_source_families: bool,
    mode: &ImportMode,
    contracts: &AssetTypeRegistry,
) -> Result<ImportPlan, String> {
    Ok(review_import(
        root,
        snapshot,
        selection,
        destination,
        include_source_families,
        mode,
        contracts,
    )?
    .plan)
}

#[cfg(test)]
/// Plans one import from `snapshot` against the project at `root`.
pub(crate) fn plan_import_for_project(
    root: &Path,
    snapshot: &LibrarySnapshot,
    selection: &[AssetGuid],
    destination: &ImportDestination,
    include_source_families: bool,
    contracts: &AssetTypeRegistry,
) -> Result<ImportPlan, String> {
    plan_for_mode(
        root,
        snapshot,
        selection,
        destination,
        include_source_families,
        &ImportMode::Import,
        contracts,
    )
}

#[cfg(test)]
pub(crate) fn plan_reimport_for_project(
    root: &Path,
    snapshot: &LibrarySnapshot,
    origin: &LibraryOrigin,
    destination: &ImportDestination,
    contracts: &AssetTypeRegistry,
) -> Result<ImportPlan, String> {
    plan_for_mode(
        root,
        snapshot,
        &[origin.asset],
        destination,
        true,
        &ImportMode::Reimport(Box::new(origin.clone())),
        contracts,
    )
}

/// Read only the source ledgers reached from the selected family. A ledger
/// identifies a moved source independently of its library-relative spelling.
fn read_reimport_sources(
    root: &Path,
    catalog: &ProjectRecords,
    snapshot: &LibrarySnapshot,
    origin: &LibraryOrigin,
    facts: &mut ProjectImportFacts,
    needed: &mut BTreeSet<AssetGuid>,
) -> Result<BTreeMap<LibraryPath, Vec<u8>>, String> {
    let mut ledgers = BTreeMap::new();
    let mut members = BTreeSet::from([origin.asset]);
    if let Some(digest) = snapshot.entry(origin.asset).and_then(|e| e.source_family)
        && let Some(family) = snapshot.source_families.iter().find(|f| f.digest == digest)
    {
        members.extend(family.members.iter().copied());
    }
    for (relative, record) in catalog.import_records() {
        if !record.entries.iter().any(|e| members.contains(&e.guid)) {
            continue;
        }
        let meta = project_relative_path(root, relative)?;
        let name = meta
            .as_str()
            .strip_suffix(".meta")
            .ok_or_else(|| format!("invalid source ledger {meta}"))?;
        let source = LibraryPath::parse(name).map_err(|e| e.to_string())?;
        let bytes =
            fs::read(root.join(meta.as_path())).map_err(|e| format!("cannot read {meta}: {e}"))?;
        let project = kairos_engine::asset::meta::AssetMetaMinimal::deserialize(&bytes)
            .map_err(|e| format!("cannot read {meta}: {e}"))?
            .project
            .ok_or_else(|| format!("missing source ledger {meta}"))?;
        if project.asset.is_some()
            || project.library.is_some()
            || project.import_record.as_ref() != Some(record)
        {
            return Err(format!("{meta} is not an unambiguous source ledger"));
        }
        let value = fs::read(root.join(source.as_path()))
            .map_err(|e| format!("cannot read {source}: {e}"))?;
        let raw = FileDigest::from_bytes(&value);
        facts.local_files.insert(source.clone(), raw);
        facts
            .local_files
            .insert(meta.clone(), FileDigest::from_bytes(&bytes));
        ledgers.insert(meta, bytes);
        let mut old: Vec<_> = record.entries.iter().map(|e| e.guid).collect();
        old.sort();
        old.dedup();
        needed.extend(old.iter().copied());
        facts.source_families.push(SourceFamily {
            source,
            digest: SourceFamilyDigest::v1(&raw, record),
            members: old,
        });
    }
    Ok(ledgers)
}

struct ImportReview {
    ledgers: BTreeMap<LibraryPath, Vec<u8>>,
    plan: ImportPlan,
    reused: BTreeMap<AssetGuid, LocalEntry>,
}

struct LocalEntry {
    path: PathBuf,
    digest: EntryDigest,
    value_digest: FileDigest,
    meta: Vec<u8>,
}

fn review_import(
    root: &Path,
    snapshot: &LibrarySnapshot,
    selection: &[AssetGuid],
    destination: &ImportDestination,
    include_source_families: bool,
    mode: &ImportMode,
    contracts: &AssetTypeRegistry,
) -> Result<ImportReview, String> {
    let catalog = ProjectRecords::load(root)
        .map_err(|error| format!("cannot read the project asset catalog: {error}"))?;
    // The domain owns family expansion and hard dependency traversal. Resolve
    // those against an empty destination before reading any local asset bytes.
    let closure = plan_import(
        snapshot,
        selection,
        destination,
        include_source_families,
        &ProjectImportFacts::default(),
    );
    let mut needed: BTreeSet<_> = closure.entries.iter().map(|entry| entry.guid).collect();
    let mut facts = ProjectImportFacts::default();
    let ledgers = match mode {
        ImportMode::Import | ImportMode::Resolve(_) => BTreeMap::new(),
        ImportMode::Reimport(origin) => {
            read_reimport_sources(root, &catalog, snapshot, origin, &mut facts, &mut needed)?
        }
    };
    let mut reused = BTreeMap::new();
    let mut assets = Vec::new();
    for asset in catalog.assets() {
        let path = project_relative_path(root, &asset.path)?;
        let digest = if needed.contains(&asset.guid) && !catalog.is_missing(asset.guid) {
            let local = read_local_entry(root, asset, contracts)?;
            let digest = local.digest;
            if asset.library.is_some()
                && library_origin(asset).is_none_or(|o| o.source != asset.guid)
            {
                return Err(format!(
                    "{} has an invalid library origin. Repair it before importing",
                    path
                ));
            }
            if !matches!(mode, ImportMode::Import) {
                facts.local_files.insert(path.clone(), local.value_digest);
                facts.local_files.insert(
                    path.with_suffix(".meta"),
                    FileDigest::from_bytes(&local.meta),
                );
            }
            reused.insert(asset.guid, local);
            Some(digest)
        } else {
            None
        };
        assets.push(ProjectAssetFacts {
            guid: asset.guid,
            asset_type: asset.asset_type.clone(),
            path,
            digest,
            origin: library_origin(asset),
        });
    }
    (facts.existing_paths, facts.existing_file_paths) = collect_project_paths(root)?;
    facts.case_insensitive = cfg!(any(windows, target_os = "macos"));
    facts.assets = assets;
    let plan = plan_import_with_mode(
        snapshot,
        selection,
        destination,
        include_source_families,
        &facts,
        mode,
    );
    Ok(ImportReview {
        plan,
        reused,
        ledgers,
    })
}

/// Converts the provenance stored in an asset's `.meta` into the plan's origin
/// value. Missing or malformed provenance is treated as "no origin" rather than
/// silently attaching a Library to the asset.
pub(crate) fn library_origin(asset: &ProjectAsset) -> Option<LibraryOrigin> {
    let provenance = asset.library.as_ref()?;
    let library = provenance.library.parse::<LibraryId>().ok()?;
    let base = provenance.base.parse::<EntryDigest>().ok()?;
    if provenance.revision.is_empty() {
        return None;
    }
    let source_base = match provenance.source_base.as_deref() {
        Some(text) => Some(text.parse::<SourceFamilyDigest>().ok()?),
        None => None,
    };
    Some(LibraryOrigin {
        asset: asset.guid,
        library,
        source: provenance.entry,
        base,
        revision: LibraryRevision::new(provenance.revision.clone()),
        source_base,
    })
}

pub(crate) fn library_provenance(plan: &ImportPlan, origin: &LibraryOrigin) -> LibraryProvenance {
    LibraryProvenance {
        library: origin.library.to_string(),
        library_name: plan.library_name.clone(),
        entry: origin.source,
        base: origin.base.to_string(),
        revision: origin.revision.as_str().to_owned(),
        source_base: origin.source_base.map(|digest| digest.to_string()),
    }
}

/// Recomputes the reviewed plan and, if it still matches, executes it.
#[cfg(test)]
pub(crate) fn execute_import(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &ImportPlan,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<ImportOutcome, ImportFailure> {
    execute_import_reporting(
        root,
        binding,
        snapshot,
        confirmed,
        contracts,
        git,
        &mut |_, _| {},
    )
}

/// Executes an import while reporting fetched/staged file counts for the UI
/// progress bar. The callback runs on the import worker thread.
pub(crate) fn execute_import_reporting(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &ImportPlan,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<ImportOutcome, ImportFailure> {
    let review = review_import(
        root,
        snapshot,
        &confirmed.selection,
        &confirmed.destination,
        confirmed.include_source_families,
        &confirmed.mode,
        contracts,
    )
    .map_err(ImportFailure::Failed)?;
    let current = &review.plan;
    if current != confirmed {
        return Err(ImportFailure::PlanChanged(Box::new(review.plan)));
    }
    if !current.can_import() {
        return Err(ImportFailure::Failed(String::from(
            "the import plan has blockers or nothing to do",
        )));
    }
    if binding.id != snapshot.manifest.id || confirmed.library != snapshot.manifest.id {
        return Err(ImportFailure::Failed(format!(
            "the import plan belongs to library {}, not the binding's {}",
            confirmed.library, binding.id
        )));
    }

    let mut batch = WriteBatch::new(root).map_err(ImportFailure::Failed)?;
    stage_existing(root, &mut batch, current, &review.reused).map_err(ImportFailure::Failed)?;
    stage_files(
        root, &mut batch, binding, snapshot, &review, contracts, git, progress,
    )
    .map_err(ImportFailure::Failed)?;

    let replan = || {
        review_import(
            root,
            snapshot,
            &current.selection,
            &current.destination,
            current.include_source_families,
            &current.mode,
            contracts,
        )
        .map(|review| review.plan)
        .map_err(ImportFailure::Failed)
    };
    if !matches!(current.mode, ImportMode::Import) {
        // A second ledger could claim the same members during a remote read.
        let fresh = replan()?;
        if &fresh != current {
            return Err(ImportFailure::PlanChanged(Box::new(fresh)));
        }
    } else {
        // A GUID could have appeared at a different path during the downloads.
        // A path-only create-new guard cannot detect that kind of collision.
        let catalog = ProjectRecords::load(root).map_err(|error| {
            ImportFailure::Failed(format!("cannot recheck the project catalog: {error}"))
        })?;
        let added = current.entries.iter().any(|entry| {
            entry.disposition == ImportDisposition::Copy && catalog.get(entry.guid).is_some()
        });
        if added {
            return Err(ImportFailure::PlanChanged(Box::new(replan()?)));
        }
    }
    match batch.commit() {
        Ok(()) => {}
        Err(BatchError::Changed(_)) => return Err(ImportFailure::PlanChanged(Box::new(replan()?))),
        Err(BatchError::Failed(message)) => return Err(ImportFailure::Failed(message)),
    }
    Ok(ImportOutcome {
        library: current.library,
        library_name: current.library_name.clone(),
        revision: current.revision.as_str().to_owned(),
        destination: current.destination.as_str().to_owned(),
        copied_entries: current.copy_entry_count(),
        copied_files: current.files.len(),
        already_present: current.already_present_count(),
        locations: current
            .entries
            .iter()
            .filter(|entry| {
                entry.disposition.copies_bytes()
                    || entry.disposition == ImportDisposition::SetOrigin
            })
            .map(|entry| ImportedAssetLocation {
                library: current.library,
                library_name: current.library_name.clone(),
                entry: entry.guid,
                path: entry.target_path.as_str().to_owned(),
            })
            .collect(),
    })
}

pub(super) fn check_local_record(asset: &ProjectAsset, meta_bytes: &[u8]) -> Result<(), String> {
    let meta_path = project_record_path(&asset.path);
    let record = kairos_engine::asset::meta::AssetMetaMinimal::deserialize(meta_bytes)
        .map_err(|error| format!("{}: {error}", meta_path.display()))?
        .project
        .ok_or_else(|| format!("{}: missing project record", meta_path.display()))?;
    if record.library != asset.library
        || !record
            .asset
            .is_some_and(|id| id.guid == asset.guid && id.asset_type == asset.asset_type)
    {
        return Err(format!(
            "{} changed while reading the project catalog",
            meta_path.display()
        ));
    }
    Ok(())
}

fn read_local_entry(
    root: &Path,
    asset: &ProjectAsset,
    contracts: &AssetTypeRegistry,
) -> Result<LocalEntry, String> {
    let contract = contracts.get(&asset.asset_type).ok_or_else(|| {
        format!(
            "existing project asset {} has type {}, which has no Library contract; \
             import cannot compare it safely",
            asset.path.display(),
            asset.asset_type
        )
    })?;
    let asset_path = root.join(&asset.path);
    let meta_path = project_record_path(&asset_path);
    let value_bytes = fs::read(&asset_path).map_err(|error| {
        format!(
            "cannot read existing project asset {}: {error}",
            asset_path.display()
        )
    })?;
    let meta_bytes = fs::read(&meta_path).map_err(|error| {
        format!(
            "cannot read existing project record {}: {error}",
            meta_path.display()
        )
    })?;
    check_local_record(asset, &meta_bytes)?;
    let value_digest = FileDigest::from_bytes(&value_bytes);
    let digest =
        super::contracts::entry_digest(contract.as_ref(), &value_bytes, &meta_bytes, value_digest)
            .map_err(|error| format!("{}: {error}", meta_path.display()))?;
    Ok(LocalEntry {
        path: asset_path,
        digest,
        value_digest,
        meta: meta_bytes,
    })
}

pub(crate) fn project_relative_path(root: &Path, path: &Path) -> Result<LibraryPath, String> {
    let relative = if path.is_absolute() {
        path.strip_prefix(root).map_err(|_| {
            format!(
                "project asset path {} is outside the project root {}",
                path.display(),
                root.display()
            )
        })?
    } else {
        path
    };
    let mut text = String::new();
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return Err(format!(
                "project asset path {} is not a simple relative path",
                relative.display()
            ));
        };
        let segment = segment.to_str().ok_or_else(|| {
            format!(
                "project asset path {} is not valid UTF-8",
                relative.display()
            )
        })?;
        if !text.is_empty() {
            text.push('/');
        }
        text.push_str(segment);
    }
    LibraryPath::parse(&text).map_err(|error| format!("{}: {error}", relative.display()))
}

pub(crate) fn collect_project_paths(
    root: &Path,
) -> Result<(Vec<LibraryPath>, Vec<LibraryPath>), String> {
    let mut paths = Vec::new();
    let mut files = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative_dir) = pending.pop() {
        let directory = root.join(&relative_dir);
        let entries = fs::read_dir(&directory)
            .map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
        for entry in entries {
            let entry =
                entry.map_err(|error| format!("cannot read {}: {error}", directory.display()))?;
            let name = entry.file_name();
            let relative = relative_dir.join(&name);
            let is_top = relative.components().count() == 1;
            if is_top && (name == "Library" || name == "target" || name == ".git") {
                continue;
            }
            let path = project_relative_path(root, &relative)?;
            paths.push(path.clone());
            let file_type = entry
                .file_type()
                .map_err(|error| format!("cannot inspect {}: {error}", entry.path().display()))?;
            if file_type.is_dir() {
                pending.push(relative);
            } else {
                files.push(path);
            }
        }
    }
    paths.sort();
    files.sort();
    Ok((paths, files))
}

/// Baseline-only updates and reused dependencies must be guarded even
/// though they do not contribute to the library download count.
fn stage_existing(
    root: &Path,
    batch: &mut WriteBatch<'_>,
    plan: &ImportPlan,
    reused: &BTreeMap<AssetGuid, LocalEntry>,
) -> Result<(), String> {
    for entry in &plan.entries {
        if let Some(copy_path) = plan.local_copies.get(&entry.guid) {
            let local = reused
                .get(&entry.guid)
                .ok_or_else(|| format!("missing local copy source {}", entry.guid))?;
            let bytes =
                fs::read(&local.path).map_err(|e| format!("{}: {e}", local.path.display()))?;
            if FileDigest::from_bytes(&bytes) != local.value_digest {
                return Err(format!("{} changed before backup", local.path.display()));
            }
            let meta = provenance::local_copy_with_new_guid(&local.meta, AssetGuid::new())?;
            let copy = root.join(copy_path.as_path());
            batch.stage(project_record_path(&copy), None, &meta)?;
            batch.stage(copy, None, &bytes)?;
        }
        if entry.disposition.copies_bytes() {
            continue;
        }
        let local = reused
            .get(&entry.guid)
            .ok_or_else(|| format!("{} disappeared from the project", entry.guid))?;
        let path = project_record_path(&local.path);
        let expected = FileDigest::from_bytes(&local.meta);
        batch.watch(local.path.clone(), local.value_digest);
        if matches!(
            entry.disposition,
            ImportDisposition::AlreadyPresentFromLibrary | ImportDisposition::SetOrigin
        ) {
            let origin = plan
                .origins
                .iter()
                .find(|origin| origin.asset == entry.guid)
                .ok_or_else(|| format!("{} has no reviewed origin", entry.guid))?;
            let next = library_provenance(plan, origin);
            let record = kairos_engine::asset::meta::AssetMetaMinimal::deserialize(&local.meta)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            if record.project.and_then(|record| record.library).as_ref() != Some(&next) {
                let updated = provenance::with_library_provenance(&local.meta, &next)?;
                batch.stage(path, Some(expected), &updated)?;
                continue;
            }
        }
        batch.watch(path, expected);
    }
    Ok(())
}

fn stage_files(
    root: &Path,
    batch: &mut WriteBatch<'_>,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    review: &ImportReview,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
    progress: &mut dyn FnMut(usize, usize),
) -> Result<(), String> {
    let ImportReview {
        plan,
        reused,
        ledgers,
    } = review;
    let total = plan.files.len();
    let mut completed = 0;
    progress(0, total);
    let mut stage = |target: &LibraryPath, bytes: &[u8]| -> Result<(), String> {
        batch.stage(
            root.join(target.as_path()),
            plan.overwrites.get(target).copied(),
            bytes,
        )?;
        completed += 1;
        progress(completed, total);
        Ok(())
    };

    // File plans are sorted by destination, so companions need not be adjacent.
    // Validate each pair before editing the sidecar or installing any file.
    for entry in &plan.entries {
        if entry.disposition == ImportDisposition::SetOrigin {
            // A matching index digest alone must never grant an update relationship.
            access::read_entry(root, binding, snapshot, entry.guid, contracts, git)?;
            continue;
        }
        if !entry.disposition.copies_bytes() {
            continue;
        }
        let (value, meta) =
            access::read_entry(root, binding, snapshot, entry.guid, contracts, git)?;
        let origin = plan
            .origins
            .iter()
            .find(|origin| origin.asset == entry.guid)
            .ok_or_else(|| format!("{} has no planned origin", entry.target_path))?;
        let next = library_provenance(plan, origin);
        let updated = if matches!(
            entry.disposition,
            ImportDisposition::Reimport | ImportDisposition::Replace
        ) {
            let local = reused
                .get(&entry.guid)
                .ok_or_else(|| format!("missing reviewed member {}", entry.guid))?;
            provenance::take_library_definition(&local.meta, &meta, &next)
        } else {
            provenance::with_library_provenance(&meta, &next)
        }
        .map_err(|error| format!("{}.meta: {error}", entry.source_path))?;
        stage(&entry.target_path, &value)?;
        stage(&entry.target_path.with_suffix(".meta"), &updated)?;
    }
    for file in &plan.files {
        if matches!(
            file.role,
            ImportFileRole::Source | ImportFileRole::SourceMeta
        ) {
            let mut bytes = access::read_file(root, binding, snapshot, &file.source, git)?;
            if file.role == ImportFileRole::SourceMeta {
                let digest = file
                    .family
                    .ok_or_else(|| format!("{}: missing source family", file.source))?;
                access::verify_source_meta(snapshot, &file.source, &bytes, digest)?;
                if plan.overwrites.contains_key(&file.target) {
                    let previous = ledgers
                        .get(&file.target)
                        .ok_or_else(|| format!("missing reviewed ledger {}", file.target))?;
                    bytes = provenance::take_source_ledger(previous, &bytes)?;
                }
            }
            stage(&file.target, &bytes)?;
        }
    }
    if completed != total {
        return Err(format!(
            "staged {completed} files for an import plan with {total} files"
        ));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::asset_library::contracts::builtin_contracts;
    use crate::asset_library::{git, scan};
    use kairos_editor_asset_library::{
        ImportDisposition, ImportFileRole, LIBRARY_INDEX_FILE, LIBRARY_MANIFEST_FILE, LibraryId,
    };
    use kairos_engine::asset::import::AssetGuid;
    use kairos_engine::asset::project::AssetCatalog;

    pub(crate) struct Fixture {
        pub(crate) _temp: tempfile::TempDir,
        pub(crate) project: PathBuf,
        pub(crate) library: PathBuf,
        pub(crate) snapshot: LibrarySnapshot,
        pub(crate) material_guid: AssetGuid,
        pub(crate) shader_guid: AssetGuid,
        pub(crate) texture_guid: AssetGuid,
    }

    pub(crate) fn meta(guid: AssetGuid, ty: &str, loader: &str) -> String {
        format!(
            "(\n    meta_format_version: \"1.0\",\n    project: Some((\n        format_version: 1,\n        asset: Some((\n            guid: \"{guid}\",\n            asset_type: \"{ty}\",\n        )),\n    )),\n    asset: Load(\n        loader: \"{loader}\",\n        settings: (),\n    ),\n)\n"
        )
    }

    impl Fixture {
        pub(crate) fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let project = temp.path().join("project");
            let library = temp.path().join("library");
            fs::create_dir_all(project.join("res")).unwrap();
            fs::create_dir_all(library.join("content/materials")).unwrap();
            fs::create_dir_all(library.join("content/shaders")).unwrap();
            fs::create_dir_all(library.join("content/textures")).unwrap();
            let id = LibraryId::new();
            fs::write(
                library.join(LIBRARY_MANIFEST_FILE),
                format!(
                    "format_version = 1\nid = \"{id}\"\nname = \"Harbor Kit\"\ncontent_root = \"content\"\n"
                ),
            )
            .unwrap();
            let material_guid = AssetGuid::new();
            let shader_guid = AssetGuid::new();
            let texture_guid = AssetGuid::new();
            fs::write(library.join("content/shaders/light.wgsl"), "// light").unwrap();
            fs::write(
                library.join("content/shaders/light.wgsl.meta"),
                meta(
                    shader_guid,
                    "shader",
                    "kairos_graphics::shader::ShaderLoader",
                ),
            )
            .unwrap();
            fs::write(
                library.join("content/textures/brick.png"),
                b"\x89PNG\r\n\x1a\nbrick",
            )
            .unwrap();
            fs::write(
                library.join("content/textures/brick.png.meta"),
                format!(
                    "(\n    meta_format_version: \"1.0\",\n    project: Some((\n        format_version: 1,\n        asset: Some((\n            guid: \"{texture_guid}\",\n            asset_type: \"texture\",\n        )),\n    )),\n    asset: Load(\n        loader: \"kairos_graphics::texture::TextureAssetLoader\",\n        settings: (\n            width: 2,\n            height: 2,\n            format: Rgba8Unorm,\n            sampler: (\n                filter_mode: Linear,\n                address_mode_u: Repeat,\n                address_mode_v: Repeat,\n                address_mode_w: Repeat,\n                mipmap: Some((\n                    filter: Linear,\n                    anisotropy_clamp: 2,\n                    lod_min_clamp: 0.0,\n                    lod_max_clamp: 1.0,\n                )),\n                compare: None,\n                border_color: None,\n            ),\n        ),\n    ),\n)\n"
                ),
            )
            .unwrap();
            fs::write(
                library.join("content/materials/brick.mat"),
                format!(
                    "shader = \"{shader_guid}\"\ntexture = \"{texture_guid}\"\n\n[render_state]\ndepth_test = \"LessEqual\"\ndepth_write = true\ncull_mod = \"Back\"\ntopology = \"TriangleList\"\n"
                ),
            )
            .unwrap();
            fs::write(
                library.join("content/materials/brick.mat.meta"),
                meta(
                    material_guid,
                    "material",
                    "kairos_graphics::material::MaterialLoader",
                ),
            )
            .unwrap();
            let contracts = builtin_contracts();
            let snapshot =
                scan::scan_local_library(&project, &library, Some(id), &contracts).unwrap();
            fs::write(
                library.join(LIBRARY_INDEX_FILE),
                snapshot.to_index().serialize(),
            )
            .unwrap();
            let snapshot =
                scan::scan_local_library(&project, &library, Some(id), &contracts).unwrap();
            assert!(!snapshot.is_stale(), "{:?}", snapshot.diagnostics);
            Self {
                _temp: temp,
                project,
                library,
                snapshot,
                material_guid,
                shader_guid,
                texture_guid,
            }
        }

        pub(crate) fn binding(&self) -> LibraryBinding {
            LibraryBinding::local(self.snapshot.manifest.id, &self.library)
        }
    }

    /// A moved shader with local tags but no provenance.
    fn local_shader(f: &Fixture, bytes: &[u8]) -> std::path::PathBuf {
        let value = f.project.join("res/edit.wgsl");
        fs::write(&value, bytes).unwrap();
        let meta = fs::read_to_string(f.library.join("content/shaders/light.wgsl.meta")).unwrap();
        let tagged = meta.replacen(
            "project: Some",
            r#"tags: ["Project/Local"], project: Some"#,
            1,
        );
        fs::write(project_record_path(&value), tagged).unwrap();
        value
    }

    fn choose_shader(f: &Fixture, choice: kairos_editor_asset_library::ImportChoice) -> ImportPlan {
        let review = |mode| {
            plan_for_mode(
                &f.project,
                &f.snapshot,
                &[f.shader_guid],
                &ImportDestination::parse("res").unwrap(),
                true,
                &mode,
                &builtin_contracts(),
            )
            .unwrap()
        };
        let initial = review(ImportMode::Import);
        assert!(!initial.can_import());
        let plan = review(initial.choose(f.shader_guid, Some(choice)).unwrap());
        assert!(plan.can_import(), "{:?}", plan.blockers);
        plan
    }

    #[test]
    fn attach_and_switch_verify_content_and_only_change_the_reviewed_sidecar() {
        use kairos_editor_asset_library::ImportChoice;
        let f = Fixture::new();
        let shader = local_shader(&f, b"// light");
        let sidecar = project_record_path(&shader);
        let before = fs::read(&sidecar).unwrap();
        let plan = choose_shader(&f, ImportChoice::Attach);
        assert_eq!(before, fs::read(&sidecar).unwrap());
        let run = |plan| {
            execute_import(
                &f.project,
                &f.binding(),
                &f.snapshot,
                plan,
                &builtin_contracts(),
                None,
            )
        };
        let remote = f.library.join("content/shaders/light.wgsl");
        fs::write(&remote, b"// changed after scan").unwrap();
        assert!(run(&plan).is_err());
        assert_eq!(before, fs::read(&sidecar).unwrap());
        fs::write(&remote, b"// light").unwrap();
        let result = run(&plan).unwrap();
        assert_eq!(result.locations[0].path, "res/edit.wgsl");
        assert_eq!(result.copied_files, 0);
        let next = library_provenance(&plan, &plan.origins[0]);
        let other = LibraryProvenance {
            library: LibraryId::new().to_string(),
            ..next.clone()
        };
        let old = provenance::with_library_provenance(&before, &other).unwrap();
        fs::write(&sidecar, &old).unwrap();
        let switch = choose_shader(&f, ImportChoice::Switch);
        assert_eq!(fs::read(&sidecar).unwrap(), old);
        let keep = plan_for_mode(
            &f.project,
            &f.snapshot,
            &[f.material_guid],
            &switch.destination,
            true,
            &switch
                .choose(f.shader_guid, Some(ImportChoice::Keep))
                .unwrap(),
            &builtin_contracts(),
        )
        .unwrap();
        run(&keep).unwrap();
        assert_eq!(fs::read(&sidecar).unwrap(), old);
        let result = run(&switch).unwrap();
        assert_eq!(result.copied_entries, 0);
        assert_eq!(result.locations[0].library, plan.library);
        assert_eq!(fs::read(&shader).unwrap(), b"// light");
        assert_eq!(
            fs::read(&sidecar).unwrap(),
            provenance::with_library_provenance(&before, &next).unwrap()
        );
        assert!(
            fs::read_to_string(sidecar)
                .unwrap()
                .contains("Project/Local")
        );
    }

    #[test]
    fn replace_backs_up_a_new_unattached_guid_before_overwriting_and_preserves_tags() {
        let f = Fixture::new();
        let shader = local_shader(&f, b"// original");
        let plan = choose_shader(&f, kairos_editor_asset_library::ImportChoice::Replace);
        let copy = &plan.local_copies[&f.shader_guid];
        let path = f.project.join(copy.as_path());
        assert!(!path.exists());
        execute_import(
            &f.project,
            &f.binding(),
            &f.snapshot,
            &plan,
            &builtin_contracts(),
            None,
        )
        .unwrap();
        assert_eq!(fs::read(&shader).unwrap(), b"// light");
        assert_eq!(fs::read(&path).unwrap(), b"// original");
        let catalog = AssetCatalog::load(&f.project).unwrap();
        let original = catalog.get(f.shader_guid).unwrap();
        assert_eq!(
            original.library.as_ref().unwrap().library,
            plan.library.to_string()
        );
        let saved = catalog.assets().find(|a| a.path == copy.as_path()).unwrap();
        assert_ne!(saved.guid, f.shader_guid);
        assert!(saved.library.is_none());
        for p in [shader, path] {
            assert!(
                fs::read_to_string(project_record_path(&p))
                    .unwrap()
                    .contains("Project/Local")
            );
        }
    }

    #[test]
    fn replacement_aborts_if_backup_is_taken_or_local_content_changes_during_download() {
        let f = Fixture::new();
        let shader = local_shader(&f, b"// local");
        let sidecar = project_record_path(&shader);
        let before = fs::read(&sidecar).unwrap();
        let plan = choose_shader(&f, kairos_editor_asset_library::ImportChoice::Replace);
        let copy = f.project.join(plan.local_copies[&f.shader_guid].as_path());
        fs::write(&copy, b"other").unwrap();
        assert!(matches!(
            execute_import(
                &f.project,
                &f.binding(),
                &f.snapshot,
                &plan,
                &builtin_contracts(),
                None
            ),
            Err(ImportFailure::PlanChanged(_))
        ));
        assert_eq!(fs::read(&copy).unwrap(), b"other");
        fs::remove_file(&copy).unwrap();
        let result = execute_import_reporting(
            &f.project,
            &f.binding(),
            &f.snapshot,
            &plan,
            &builtin_contracts(),
            None,
            &mut |done, total| {
                if done == total {
                    fs::write(&shader, b"// edited").unwrap()
                }
            },
        );
        assert!(
            matches!(result, Err(ImportFailure::PlanChanged(_))),
            "{result:?}"
        );
        assert!(!copy.exists() && !project_record_path(&copy).exists());
        assert_eq!(fs::read(&shader).unwrap(), b"// edited");
        assert_eq!(fs::read(&sidecar).unwrap(), before);
    }

    #[test]
    fn plan_and_execute_copy_closure_write_meta_provenance_and_survive_library_removal() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let plan = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(!plan.is_blocked(), "{:?}", plan.blockers);
        assert_eq!(plan.entries.len(), 3);
        assert_eq!(plan.files.len(), 6);
        assert!(
            plan.files
                .iter()
                .all(|file| { matches!(file.role, ImportFileRole::Asset | ImportFileRole::Meta) })
        );

        let outcome = execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
        )
        .unwrap();
        assert_eq!(outcome.copied_entries, 3);
        assert_eq!(outcome.copied_files, 6);
        for relative in [
            "res/env/materials/brick.mat",
            "res/env/materials/brick.mat.meta",
            "res/env/shaders/light.wgsl",
            "res/env/shaders/light.wgsl.meta",
            "res/env/textures/brick.png",
            "res/env/textures/brick.png.meta",
        ] {
            assert!(
                fixture.project.join(relative).is_file(),
                "{relative} was copied"
            );
        }
        assert!(
            !fixture.project.join("kairos.library-imports.toml").exists(),
            "import no longer creates an editor-side ledger file"
        );
        let locations = load_imported_locations(&fixture.project);
        assert!(locations.iter().any(|location| {
            location.library == fixture.snapshot.manifest.id
                && location.entry == fixture.material_guid
                && location.path == "res/env/materials/brick.mat"
        }));
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        let material = catalog.get(fixture.material_guid).unwrap();
        let provenance = material
            .library
            .as_ref()
            .expect("the imported asset's own .meta records its Library origin");
        assert_eq!(provenance.library, fixture.snapshot.manifest.id.to_string());
        assert_eq!(provenance.library_name, "Harbor Kit");
        assert_eq!(provenance.entry, fixture.material_guid);
        assert_eq!(
            provenance.base,
            plan.entries
                .iter()
                .find(|entry| entry.guid == fixture.material_guid)
                .unwrap()
                .digest
                .to_string()
        );
        assert_eq!(provenance.revision, fixture.snapshot.revision.as_str());
        assert_eq!(provenance.source_base, None);
        for guid in [
            fixture.material_guid,
            fixture.shader_guid,
            fixture.texture_guid,
        ] {
            let origin = catalog
                .get(guid)
                .and_then(|asset| asset.library.as_ref())
                .unwrap_or_else(|| panic!("{guid} has an origin record in its .meta"));
            assert_eq!(origin.library, fixture.snapshot.manifest.id.to_string());
            assert_eq!(origin.revision, fixture.snapshot.revision.as_str());
            assert_eq!(origin.entry, guid);
        }
        assert!(
            !fixture
                .project
                .join("Library/asset_libraries/staging")
                .exists()
                || {
                    fs::read_dir(fixture.project.join("Library/asset_libraries/staging"))
                        .unwrap()
                        .next()
                        .is_none()
                }
        );

        fs::remove_dir_all(&fixture.library).unwrap();
        assert!(
            fixture
                .project
                .join("res/env/materials/brick.mat")
                .is_file()
        );
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        assert!(catalog.get(fixture.material_guid).is_some());
        assert!(catalog.get(fixture.shader_guid).is_some());
        assert!(catalog.get(fixture.texture_guid).is_some());
    }

    #[test]
    fn import_rejects_incorrect_entry_digest_even_when_all_file_digests_match() {
        let mut fixture = Fixture::new();
        let contracts = builtin_contracts();
        let other = fixture.snapshot.entry(fixture.shader_guid).unwrap().digest;
        fixture
            .snapshot
            .entries
            .iter_mut()
            .find(|e| e.guid == fixture.material_guid)
            .unwrap()
            .digest = other;
        let plan = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &ImportDestination::parse("res/env").unwrap(),
            true,
            &contracts,
        )
        .unwrap();
        let result = execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
        );
        assert!(
            matches!(&result, Err(ImportFailure::Failed(message))
            if message.contains("EntryDigest")),
            "{result:?}"
        );
        assert!(!fixture.project.join("res/env").exists());
    }

    #[test]
    fn source_family_is_verified_before_any_member_is_installed() {
        let project = tempfile::tempdir().unwrap();
        let library = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../asset-libraries/harbor-kit")
            .canonicalize()
            .unwrap();
        let contracts = builtin_contracts();
        let snapshot =
            scan::scan_local_library(project.path(), &library, None, &contracts).unwrap();
        let binding = LibraryBinding::local(snapshot.manifest.id, &library);
        let mesh = snapshot
            .entries
            .iter()
            .find(|e| e.path.as_str() == "models/crate.mesh")
            .unwrap();
        let digest = mesh.source_family.unwrap();
        let mut stale = snapshot.clone();
        let wrong = format!("kairos.source-family-digest.v1:{}", "00".repeat(32))
            .parse()
            .unwrap();
        stale
            .source_families
            .iter_mut()
            .find(|f| f.digest == digest)
            .unwrap()
            .digest = wrong;
        for entry in &mut stale.entries {
            if entry.source_family == Some(digest) {
                entry.source_family = Some(wrong);
            }
        }
        let import = |snapshot: &LibrarySnapshot| {
            let plan = plan_import_for_project(
                project.path(),
                snapshot,
                &[mesh.guid],
                &ImportDestination::parse("res").unwrap(),
                true,
                &contracts,
            )
            .unwrap();
            assert!(plan.can_import(), "{:?}", plan.blockers);
            execute_import(project.path(), &binding, snapshot, &plan, &contracts, None)
        };
        let result = import(&stale);
        assert!(
            matches!(&result, Err(ImportFailure::Failed(message))
            if message.contains("source family")),
            "{result:?}"
        );
        assert!(!project.path().join("res").exists());
        import(&snapshot).unwrap();
        assert!(project.path().join("res/models/crate.glb").is_file());
        assert!(
            AssetCatalog::load(project.path())
                .unwrap()
                .get(mesh.guid)
                .is_some()
        );
    }

    #[test]
    fn execute_import_reports_progress_for_every_staged_file() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let plan = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        let mut steps = Vec::new();
        execute_import_reporting(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
            &mut |completed, total| steps.push((completed, total)),
        )
        .unwrap();
        assert_eq!(steps.first(), Some(&(0, plan.files.len())));
        assert_eq!(steps.last(), Some(&(plan.files.len(), plan.files.len())));
        assert_eq!(
            steps.len(),
            plan.files.len() + 1,
            "one progress report per fetched file plus the initial 0 / N"
        );
    }

    #[test]
    fn a_changed_project_between_preview_and_confirm_returns_a_fresh_plan() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let plan = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();

        fs::create_dir_all(fixture.project.join("res/env/materials")).unwrap();
        fs::write(
            fixture.project.join("res/env/materials/brick.mat"),
            b"someone else's file",
        )
        .unwrap();
        let error = execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
        )
        .unwrap_err();
        let ImportFailure::PlanChanged(fresh) = error else {
            panic!("a changed project must produce a fresh plan");
        };
        assert!(fresh.blockers.is_empty(), "{:?}", fresh.blockers);
        assert_eq!(
            fresh
                .entries
                .iter()
                .find(|entry| entry.guid == fixture.material_guid)
                .unwrap()
                .target_path
                .as_str(),
            "res/env/materials/brick 1.mat",
            "the fresh plan resolves the new path conflict with Unity-style numbering"
        );
        assert_eq!(
            fs::read(fixture.project.join("res/env/materials/brick.mat")).unwrap(),
            b"someone else's file"
        );
        assert!(
            !fixture
                .project
                .join("res/env/materials/brick.mat.meta")
                .exists(),
            "the changed plan never wrote into the conflicting target"
        );
        assert!(
            !fixture
                .project
                .join("res/env/materials/brick 1.mat")
                .exists(),
            "a stale plan never executes the fresh renamed target"
        );
    }

    #[test]
    fn importing_a_closure_preserves_a_concurrent_change_to_a_reused_dependency() {
        let fixture = Fixture::new();
        let root = &fixture.project;
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let preview = |guid| {
            plan_import_for_project(
                root,
                &fixture.snapshot,
                &[guid],
                &destination,
                true,
                &contracts,
            )
            .unwrap()
        };
        let shader = preview(fixture.shader_guid);
        execute_import(
            root,
            &fixture.binding(),
            &fixture.snapshot,
            &shader,
            &contracts,
            None,
        )
        .unwrap();
        let plan = preview(fixture.material_guid);
        let sidecar = root.join("res/env/shaders/light.wgsl.meta");
        let external =
            provenance::without_library_provenance(&fs::read(&sidecar).unwrap()).unwrap();
        let result = execute_import_reporting(
            root,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
            &mut |completed, total| {
                if completed == total {
                    fs::write(&sidecar, &external).unwrap();
                }
            },
        );
        assert_eq!(fs::read(&sidecar).unwrap(), external);
        assert!(
            matches!(result, Err(ImportFailure::PlanChanged(_))),
            "{result:?}"
        );
        assert!(!root.join("res/env/materials/brick.mat").exists());
        assert!(!root.join("res/env/textures/brick.png").exists());
    }

    #[test]
    fn a_guid_added_elsewhere_while_downloading_requires_another_import_review() {
        let fixture = Fixture::new();
        let root = &fixture.project;
        let contracts = builtin_contracts();
        let plan = plan_import_for_project(
            root,
            &fixture.snapshot,
            &[fixture.material_guid],
            &ImportDestination::parse("res/env").unwrap(),
            true,
            &contracts,
        )
        .unwrap();
        let result = execute_import_reporting(
            root,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
            &mut |completed, total| {
                if completed == total {
                    for name in ["light.wgsl", "light.wgsl.meta"] {
                        fs::copy(
                            fixture.library.join("content/shaders").join(name),
                            root.join(name),
                        )
                        .unwrap();
                    }
                }
            },
        );
        assert!(
            matches!(result, Err(ImportFailure::PlanChanged(_))),
            "{result:?}"
        );
        assert!(!root.join("res/env").exists());
        assert!(root.join("light.wgsl").is_file());
    }

    #[test]
    fn importing_one_entry_does_not_digest_an_unrelated_broken_local_definition() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let root = &fixture.project;
        let source = fixture.library.join("content/materials/brick.mat");
        fs::copy(&source, root.join("broken.mat")).unwrap();
        let meta = fs::read_to_string(project_record_path(source))
            .unwrap()
            .replace("kairos_graphics::material::MaterialLoader", "WrongLoader");
        fs::write(root.join("broken.mat.meta"), meta).unwrap();
        let plan = plan_import_for_project(
            root,
            &fixture.snapshot,
            &[fixture.shader_guid],
            &ImportDestination::parse("res/env").unwrap(),
            true,
            &contracts,
        )
        .unwrap();
        assert!(plan.can_import());
        assert_eq!(plan.copy_entry_count(), 1);
    }

    #[test]
    fn a_failed_install_rolls_back_every_installed_file() {
        let fixture = Fixture::new();
        fs::create_dir_all(fixture.project.join("res/env")).unwrap();
        fs::write(fixture.project.join("res/env/textures"), b"not a directory").unwrap();
        let mut batch = WriteBatch::new(&fixture.project).unwrap();
        for target in [
            "res/env/materials/a.mat",
            "res/env/shaders/b.wgsl",
            "res/env/textures/c.png",
        ] {
            batch
                .stage(fixture.project.join(target), None, target.as_bytes())
                .unwrap();
        }
        assert!(matches!(batch.commit(), Err(BatchError::Failed(_))));
        for relative in ["res/env/materials/a.mat", "res/env/shaders/b.wgsl"] {
            assert!(
                !fixture.project.join(relative).exists(),
                "{relative} must be rolled back"
            );
        }
        assert!(fixture.project.join("res/env").is_dir());
        assert!(
            !fixture.project.join("res/env/materials").exists(),
            "directories created by the failed import are removed"
        );
        assert!(!fixture.project.join("res/env/shaders").exists());
    }

    #[test]
    fn reimporting_the_same_plan_is_already_satisfied_and_copies_nothing() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let first = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &first,
            &contracts,
            None,
        )
        .unwrap();
        let second = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(!second.is_blocked(), "{:?}", second.blockers);
        assert!(second.files.is_empty());
        assert!(
            second
                .entries
                .iter()
                .all(|entry| entry.disposition == ImportDisposition::AlreadyPresentFromLibrary)
        );
        assert!(!second.can_import(), "nothing left to copy or advance");
    }

    #[test]
    fn rename_and_import_writes_only_the_renamed_project_copy() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        fs::create_dir_all(fixture.project.join("res/env/materials")).unwrap();
        fs::write(
            fixture.project.join("res/env/materials/brick.mat"),
            b"existing different asset",
        )
        .unwrap();
        let plan = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        let original = fs::read(fixture.project.join("res/env/materials/brick.mat")).unwrap();

        execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &contracts,
            None,
        )
        .unwrap();
        assert_eq!(
            fs::read(fixture.project.join("res/env/materials/brick.mat")).unwrap(),
            original,
            "the conflicting project file is never overwritten"
        );
        assert!(
            fixture
                .project
                .join("res/env/materials/brick 1.mat")
                .is_file()
        );
        assert!(
            fixture
                .project
                .join("res/env/materials/brick 1.mat.meta")
                .is_file()
        );
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        assert_eq!(
            catalog.get(fixture.material_guid).unwrap().path,
            PathBuf::from("res/env/materials/brick 1.mat")
        );
        assert!(
            !fs::read_to_string(fixture.library.join("content/materials/brick.mat.meta"))
                .unwrap()
                .contains("library: Some(("),
            "renaming the imported copy never mutates the Library source"
        );
    }

    #[test]
    fn already_present_same_library_asset_advances_its_meta_baseline_without_copying() {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let destination = ImportDestination::parse("res/env").unwrap();
        let first = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &first,
            &contracts,
            None,
        )
        .unwrap();

        let material_meta = fixture.project.join("res/env/materials/brick.mat.meta");
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        let mut stale = catalog
            .get(fixture.material_guid)
            .unwrap()
            .library
            .clone()
            .unwrap();
        stale.base = first
            .origins
            .iter()
            .find(|origin| origin.asset == fixture.shader_guid)
            .unwrap()
            .base
            .to_string();
        stale.revision = String::from("rev-old");
        let bytes = fs::read(&material_meta).unwrap();
        fs::write(
            &material_meta,
            provenance::with_library_provenance(&bytes, &stale).unwrap(),
        )
        .unwrap();

        let second = plan_import_for_project(
            &fixture.project,
            &fixture.snapshot,
            &[fixture.material_guid],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(second.files.is_empty());
        assert!(second.provenance_changed);
        assert!(second.can_import(), "{:?}", second.blockers);
        let outcome = execute_import(
            &fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &second,
            &contracts,
            None,
        )
        .unwrap();
        assert_eq!(outcome.copied_entries, 0);
        assert_eq!(outcome.copied_files, 0);
        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        let updated = catalog
            .get(fixture.material_guid)
            .unwrap()
            .library
            .as_ref()
            .unwrap();
        assert_eq!(updated.revision, fixture.snapshot.revision.as_str());
        assert_eq!(
            updated.base,
            second
                .origins
                .iter()
                .find(|origin| origin.asset == fixture.material_guid)
                .unwrap()
                .base
                .to_string()
        );
    }

    #[test]
    fn a_git_import_fetches_only_the_closure_at_the_pinned_revision_and_verifies_it() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let project = tempfile::tempdir().unwrap();
        let remote = tempfile::tempdir().unwrap();
        let id = crate::asset_library::service::tests::init_git_mini_library(
            project.path(),
            remote.path(),
            &git,
        );
        let url = remote.path().to_string_lossy().into_owned();
        let contracts = builtin_contracts();
        let cache = git::cache_dir(project.path(), id);
        let snapshot =
            git::fetch_snapshot_at(&cache, Some(id), &url, Some("main"), &contracts, &git).unwrap();
        let material = snapshot
            .entries
            .iter()
            .find(|entry| entry.path.as_str() == "materials/brick.mat")
            .expect("the git library has a material")
            .guid;
        let destination = ImportDestination::parse("res/env").unwrap();
        let plan = plan_import_for_project(
            project.path(),
            &snapshot,
            &[material],
            &destination,
            true,
            &contracts,
        )
        .unwrap();
        assert!(!plan.is_blocked(), "{:?}", plan.blockers);
        assert_eq!(plan.entries.len(), 2);
        assert_eq!(plan.files.len(), 4);

        let binding = LibraryBinding::git(id, &url, Some(String::from("main"))).unwrap();
        let outcome = execute_import(
            project.path(),
            &binding,
            &snapshot,
            &plan,
            &contracts,
            Some(&git),
        )
        .unwrap();
        assert_eq!(outcome.copied_entries, 2);
        assert_eq!(outcome.copied_files, 4);
        for relative in [
            "res/env/materials/brick.mat",
            "res/env/materials/brick.mat.meta",
            "res/env/shaders/light.wgsl",
            "res/env/shaders/light.wgsl.meta",
        ] {
            assert!(project.path().join(relative).is_file(), "{relative}");
        }
        let catalog = AssetCatalog::load(project.path()).unwrap();
        assert_eq!(catalog.len(), 2);
        assert!(catalog.assets().all(|asset| {
            asset
                .library
                .as_ref()
                .is_some_and(|origin| origin.revision == snapshot.revision.as_str())
        }));
    }
}
