//! Publish planning and execution for Asset Libraries (M4, §7).
//!
//! The planner collects project facts (digests, dependency edges and source
//! families) and delegates closure/path/collision rules to the pure domain
//! planner. Execution refreshes the target library first, recomputes the plan,
//! writes the stripped library copies, regenerates `kairos.library.index`, and
//! only then advances the project `.meta` provenance to the new baseline.
//! Local folders use a rollback journal. Git libraries add one normal commit on
//! the bound branch, push it without force, and keep the new snapshot only
//! after the push succeeded.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use kairos_editor_asset_library::{
    AssetGuid, AssetTypeRegistry, DependencySpec, FileDigest, ImportDestination, ImportFileRole,
    LIBRARY_INDEX_FILE, LIBRARY_INDEX_FORMAT_VERSION, LibraryBinding, LibraryEntry, LibraryFile,
    LibraryIndex, LibraryPath, LibraryRevision, LibrarySnapshot, LibrarySource, PublishAssetFacts,
    PublishDisposition, PublishFamilyFacts, PublishPlan, PublishProjectFacts, SourceFamily,
    SourceFamilyDigest, default_publish_message, plan_publish, snapshot_from_index,
};
use kairos_editor_core::project::RelPath;
use kairos_editor_core::{ImportedAssetLocation, PublishFailure, PublishOutcome};
use kairos_engine::asset::meta::AssetMetaMinimal;
use kairos_engine::asset::project::ProjectRecords;

use super::access;
use super::git::{self, GitCli};
use super::imports;
use super::provenance;
use super::recovery;
use super::scan;
use super::write::{BatchError, WriteBatch, WriteTransaction};

/// Resolves a binding to the branch a publish may write, if this is a Git
/// library. Local folders have no branch and return `Ok(None)`.
pub(crate) fn writable_git_branch(
    binding: &LibraryBinding,
    git: Option<&GitCli>,
) -> Result<Option<String>, String> {
    let LibrarySource::Git { reference, .. } = &binding.source else {
        return Ok(None);
    };
    match access::writable_git_branch(binding, git)? {
        Some(branch) => Ok(Some(branch)),
        None => Err(match reference {
            Some(reference) => format!(
                "this Git Asset Library is pinned to {reference}, which is not a branch; \
                 publishing needs a branch binding"
            ),
            None => String::from("this Git repository did not advertise a writable default branch"),
        }),
    }
}

/// Resolve the selection against paths first. Content IO starts only once the
/// selected GUIDs are known.
pub(crate) fn plan_publish_for_paths(
    root: &Path,
    snapshot: &LibrarySnapshot,
    paths: &[RelPath],
    destination: &ImportDestination,
    contracts: &AssetTypeRegistry,
) -> Result<PublishPlan, String> {
    let catalog = project_catalog(root)?;
    let selection: Vec<_> = catalog
        .assets()
        .filter(|asset| {
            paths.iter().any(|path| {
                let prefix = path.as_str().trim_matches('/');
                prefix.is_empty() || asset.path.starts_with(prefix)
            })
        })
        .map(|asset| asset.guid)
        .collect();
    let inputs = publish_inputs(root, &catalog, &selection, contracts, |path| fs::read(path))?;
    Ok(plan_publish(
        snapshot,
        &selection,
        destination,
        &inputs.facts,
    ))
}

pub(crate) fn plan_publish_for_guids(
    root: &Path,
    snapshot: &LibrarySnapshot,
    selection: &[AssetGuid],
    destination: &ImportDestination,
    contracts: &AssetTypeRegistry,
) -> Result<PublishPlan, String> {
    let inputs = publish_inputs(
        root,
        &project_catalog(root)?,
        selection,
        contracts,
        |path| fs::read(path),
    )?;
    Ok(plan_publish(
        snapshot,
        selection,
        destination,
        &inputs.facts,
    ))
}

fn project_catalog(root: &Path) -> Result<ProjectRecords, String> {
    ProjectRecords::load(root)
        .map_err(|error| format!("cannot read the project asset catalog: {error}"))
}

/// Keep the file fingerprints from the same reads that supplied the plan.
/// The host uses them to guard both staging and advancing project sidecars.
struct PublishInputs {
    facts: PublishProjectFacts,
    digests: BTreeMap<LibraryPath, FileDigest>,
}

fn publish_inputs(
    root: &Path,
    catalog: &ProjectRecords,
    selection: &[AssetGuid],
    contracts: &AssetTypeRegistry,
    mut read_content: impl FnMut(&Path) -> std::io::Result<Vec<u8>>,
) -> Result<PublishInputs, String> {
    let (_, existing_files) = imports::collect_project_paths(root)?;
    let mut records = Vec::new();
    let mut by_member = BTreeMap::<AssetGuid, Vec<usize>>::new();
    // Share the validated ledger scan with identity discovery. Only reread
    // the source sidecars reached from the selected closure for write guards.
    for (relative_meta, record) in catalog.import_records() {
        let meta_path = imports::project_relative_path(root, relative_meta)?;
        let source = meta_path
            .as_str()
            .strip_suffix(".meta")
            .ok_or_else(|| format!("invalid source record {meta_path}"))?;
        let source = LibraryPath::parse(source).map_err(|error| error.to_string())?;
        for entry in &record.entries {
            by_member.entry(entry.guid).or_default().push(records.len());
        }
        records.push((source, record));
    }
    let mut assets = Vec::new();
    let mut families = Vec::new();
    let mut digests = BTreeMap::new();
    let mut pending = selection.to_vec();
    let mut visited = BTreeSet::new();
    let mut expanded = BTreeSet::new();
    // Load just enough facts for the domain planner to decide all closure,
    // collision and role rules, including missing and ambiguous members.
    while let Some(guid) = pending.pop() {
        if !visited.insert(guid) {
            continue;
        }
        let Some(asset) = catalog.get(guid) else {
            continue;
        };
        let path = imports::project_relative_path(root, &asset.path)?;
        if catalog.is_missing(guid) {
            return Err(format!(
                "cannot publish missing project asset {path} ({guid})"
            ));
        }
        let (digest, dependencies) = match contracts.get(&asset.asset_type) {
            None => (None, Vec::new()),
            Some(contract) => {
                let meta_path = path.with_suffix(".meta");
                let value = read_content(&root.join(&asset.path))
                    .map_err(|error| format!("cannot read project asset {path}: {error}"))?;
                let meta = fs::read(root.join(meta_path.as_path()))
                    .map_err(|error| format!("cannot read project record {meta_path}: {error}"))?;
                imports::check_local_record(asset, &meta)?;
                let raw = FileDigest::from_bytes(&value);
                digests.insert(path.clone(), raw);
                digests.insert(meta_path, FileDigest::from_bytes(&meta));
                match contract.dependencies(&value, &meta) {
                    Ok(dependencies) => {
                        let digest =
                            super::contracts::entry_digest(contract.as_ref(), &value, &meta, raw)
                                .ok();
                        for dependency in &dependencies {
                            if let DependencySpec::Asset { guid, .. } = dependency {
                                pending.push(*guid);
                            }
                        }
                        (digest, dependencies)
                    }
                    Err(_) => (None, Vec::new()),
                }
            }
        };
        assets.push(PublishAssetFacts {
            project_origin: asset.library.clone(),
            guid,
            asset_type: asset.asset_type.clone(),
            path,
            digest,
            dependencies,
        });
        for &index in by_member.get(&guid).into_iter().flatten() {
            if !expanded.insert(index) {
                continue;
            }
            let (source, record) = &records[index];
            let meta_path = source.with_suffix(".meta");
            let bytes = fs::read(root.join(meta_path.as_path()))
                .map_err(|error| format!("cannot read {meta_path}: {error}"))?;
            let minimal = AssetMetaMinimal::deserialize(&bytes)
                .map_err(|error| format!("cannot parse {meta_path}: {error}"))?;
            if minimal.project.and_then(|p| p.import_record).as_ref() != Some(*record) {
                return Err(format!(
                    "{meta_path} changed while reading the project catalog"
                ));
            }
            let source_digest = if let Some(digest) = digests.get(source) {
                *digest
            } else {
                let value = read_content(&root.join(source.as_path()))
                    .map_err(|error| format!("cannot read project source {source}: {error}"))?;
                FileDigest::from_bytes(&value)
            };
            digests.insert(source.clone(), source_digest);
            digests.insert(meta_path, FileDigest::from_bytes(&bytes));
            let members: Vec<_> = record
                .entries
                .iter()
                .map(|entry| entry.guid)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            pending.extend(members.iter().copied());
            families.push(PublishFamilyFacts {
                source: source.clone(),
                digest: SourceFamilyDigest::v1(&source_digest, record),
                members,
            });
        }
    }
    Ok(PublishInputs {
        facts: PublishProjectFacts {
            assets,
            families,
            existing_files,
            case_insensitive: cfg!(any(windows, target_os = "macos")),
        },
        digests,
    })
}

/// Executes a reviewed publish plan against its bound target library.
pub(crate) fn execute_publish(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &PublishPlan,
    contracts: &AssetTypeRegistry,
    message: &str,
    git: Option<&GitCli>,
) -> Result<PublishOutcome, PublishFailure> {
    match &binding.source {
        LibrarySource::Local { .. } => {
            execute_publish_local(root, binding, snapshot, confirmed, contracts, git)
        }
        LibrarySource::Git { .. } => execute_publish_git(
            root,
            binding,
            snapshot,
            confirmed,
            contracts,
            message,
            git,
            git::push_publish_commit,
        ),
    }
}

/// Re-reads the target library, recomputes the pure plan and refuses to
/// execute a plan whose library revision or project selection changed.
fn verified_publish_plan(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &PublishPlan,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<(LibrarySnapshot, PublishPlan, PublishInputs), PublishFailure> {
    if binding.id != snapshot.manifest.id || confirmed.library != snapshot.manifest.id {
        return Err(PublishFailure::Failed(format!(
            "the publish plan belongs to library {}, not the binding's {}",
            confirmed.library, binding.id
        )));
    }
    let fresh = access::snapshot(root, binding, contracts, git).map_err(PublishFailure::Failed)?;
    let catalog = project_catalog(root).map_err(PublishFailure::Failed)?;
    let inputs = publish_inputs(root, &catalog, &confirmed.selection, contracts, |path| {
        fs::read(path)
    })
    .map_err(PublishFailure::Failed)?;
    let current = plan_publish(
        &fresh,
        &confirmed.selection,
        &confirmed.destination,
        &inputs.facts,
    );
    if fresh.revision != confirmed.revision || &current != confirmed {
        return Err(PublishFailure::PlanChanged {
            plan: Box::new(current),
            snapshot: Box::new(fresh),
        });
    }
    if !current.can_publish() {
        return Err(PublishFailure::Failed(String::from(
            "the publish plan has blockers or nothing to publish",
        )));
    }
    Ok((fresh, current, inputs))
}

/// Read exactly the project bytes used to compute the entry and source-family
/// facts. Strip provenance only after comparing the original project sidecar.
fn read_publish_files(
    root: &Path,
    current: &PublishPlan,
    inputs: &PublishInputs,
) -> Result<BTreeMap<LibraryPath, Vec<u8>>, BatchError> {
    let mut files = BTreeMap::new();
    for file in &current.files {
        let source = root.join(file.project_path.as_path());
        let mut bytes = fs::read(&source)
            .map_err(|error| format!("cannot read project file {}: {error}", source.display()))?;
        if inputs.digests.get(&file.project_path) != Some(&FileDigest::from_bytes(&bytes)) {
            return Err(BatchError::Changed(source));
        }
        if matches!(file.role, ImportFileRole::Meta | ImportFileRole::SourceMeta) {
            bytes = provenance::without_library_provenance(&bytes)
                .map_err(|error| format!("{}: {error}", file.project_path))?;
        }
        files.insert(file.target.clone(), bytes);
    }
    Ok(files)
}

/// Guard every input, including values whose relationship stays with another
/// library. Only the reviewed origins participate in project writes.
fn stage_project_provenance<'a>(
    root: &'a Path,
    plan: &PublishPlan,
    published: &LibrarySnapshot,
    inputs: &PublishInputs,
) -> Result<WriteBatch<'a>, BatchError> {
    let mut batch = WriteBatch::new(root)?;
    let mut staged = BTreeSet::new();
    for entry in &plan.entries {
        if !entry.origin.writes_project() {
            continue;
        }
        let path = entry.project_path.with_suffix(".meta");
        let meta_path = root.join(path.as_path());
        let bytes = fs::read(&meta_path)
            .map_err(|error| format!("cannot read {}: {error}", meta_path.display()))?;
        let expected = FileDigest::from_bytes(&bytes);
        if inputs.digests.get(&path) != Some(&expected) {
            return Err(BatchError::Changed(meta_path));
        }
        let library_provenance = recovery::published_origin(entry, published);
        let updated = provenance::with_library_provenance(&bytes, &library_provenance)
            .map_err(|error| format!("{}: {error}", entry.project_path))?;
        batch.stage(meta_path, Some(expected), &updated)?;
        staged.insert(path);
    }
    for (path, digest) in &inputs.digests {
        if !staged.contains(path) {
            batch.watch(root.join(path.as_path()), *digest);
        }
    }
    Ok(batch)
}

fn publish_error(
    error: BatchError,
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    plan: &PublishPlan,
    contracts: &AssetTypeRegistry,
) -> PublishFailure {
    if let BatchError::Failed(message) = error {
        return PublishFailure::Failed(message);
    }
    // A local target may have moved too. The transaction has already rolled
    // back our own writes, so the new preview reflects the surviving files.
    let fresh = match binding.source {
        LibrarySource::Local { .. } => match access::snapshot(root, binding, contracts, None) {
            Ok(snapshot) => snapshot,
            Err(message) => return PublishFailure::Failed(format!("{error}: {message}")),
        },
        LibrarySource::Git { .. } => snapshot.clone(),
    };
    match plan_publish_for_guids(root, &fresh, &plan.selection, &plan.destination, contracts) {
        Ok(plan) => PublishFailure::PlanChanged {
            plan: Box::new(plan),
            snapshot: Box::new(fresh),
        },
        Err(message) => PublishFailure::Failed(format!("{error}: {message}")),
    }
}

fn publish_outcome(plan: &PublishPlan, published: LibrarySnapshot) -> PublishOutcome {
    let mut locations = Vec::new();
    let mut project_changed = false;
    for entry in &plan.entries {
        if entry.origin.writes_project() {
            project_changed = true;
            locations.push(ImportedAssetLocation {
                library: published.manifest.id,
                library_name: published.manifest.name.clone(),
                entry: entry.guid,
                path: entry.project_path.as_str().to_owned(),
            });
        } else if let Some(origin) = entry.origin.previous() {
            locations.extend(crate::asset_database::imported_location(
                entry.project_path.as_str(),
                origin,
            ));
        }
    }
    locations.sort_by_key(|location| (location.library, location.entry));
    PublishOutcome {
        library: published.manifest.id,
        library_name: published.manifest.name.clone(),
        revision: published.revision.as_str().to_owned(),
        added: plan.new_count(),
        updated: plan.update_count(),
        unchanged: plan.unchanged_count(),
        files_written: plan.files.len(),
        snapshot: Box::new(published),
        locations,
        project_changed,
    }
}

fn execute_publish_local(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &PublishPlan,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<PublishOutcome, PublishFailure> {
    let (fresh, current, inputs) =
        verified_publish_plan(root, binding, snapshot, confirmed, contracts, git)?;
    let LibrarySource::Local { path: library_path } = &binding.source else {
        unreachable!("execute_publish_local is only called for local bindings");
    };
    let library_root = access::local_library_root(root, library_path);
    let canonical_library = fs::canonicalize(&library_root).map_err(|error| {
        PublishFailure::Failed(format!(
            "cannot resolve library root {}: {error}",
            library_root.display()
        ))
    })?;
    let content_root = canonical_library.join(fresh.manifest.content_root.as_path());
    let canonical_content = fs::canonicalize(&content_root).map_err(|error| {
        PublishFailure::Failed(format!(
            "cannot resolve library content root {}: {error}",
            content_root.display()
        ))
    })?;
    let released = WriteTransaction::run(|journal| {
        let index_path = canonical_library.join(LIBRARY_INDEX_FILE);
        let expected_index = match fs::read(&index_path) {
            Ok(bytes)
                if LibraryIndex::parse(&bytes, binding.id).ok().as_ref()
                    == Some(&fresh.to_index()) =>
            {
                Some(FileDigest::from_bytes(&bytes))
            }
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && fresh.index_state == kairos_editor_asset_library::IndexState::NotPresent =>
            {
                None
            }
            _ => return Err(BatchError::Changed(index_path)),
        };
        let files = read_publish_files(root, &current, &inputs)?;
        let mut content = WriteBatch::library(&canonical_library);
        for (path, bytes) in files {
            let expected = fresh.file(&path).map(|file| file.digest);
            content.stage(canonical_content.join(path.as_path()), expected, &bytes)?;
        }
        content.install(journal)?;
        let indexed =
            scan::scan_local_library(root, &canonical_library, Some(binding.id), contracts)?;
        let mut index = WriteBatch::library(&canonical_library);
        index.stage(
            index_path,
            expected_index,
            indexed.to_index().serialize().as_bytes(),
        )?;
        index.install(journal)?;
        let released =
            scan::scan_local_library(root, &canonical_library, Some(binding.id), contracts)?;
        if released.index_state != kairos_editor_asset_library::IndexState::Fresh {
            return Err(BatchError::Failed(
                "the library index written by publish did not validate as fresh".into(),
            ));
        }
        for entry in &current.entries {
            if released.entry(entry.guid).is_none_or(|actual| {
                actual.digest != Some(entry.digest)
                    || actual.asset_type != entry.asset_type
                    || actual.path != entry.target_path
            }) {
                return Err(BatchError::Changed(
                    canonical_content.join(entry.target_path.as_path()),
                ));
            }
        }
        stage_project_provenance(root, &current, &released, &inputs)?.install(journal)?;
        Ok(released)
    })
    .map_err(|error| publish_error(error, root, binding, &fresh, &current, contracts))?;
    Ok(publish_outcome(&current, released))
}

/// Rebuilds the Git library's checked-in index from the base index plus the
/// exact files this publish writes. Untouched entries and file records stay
/// authoritative; changed entries get their new dependency edges, source
/// family claims, file digests and Tags. The result is validated with the same
/// `snapshot_from_index` a refresh uses before any commit is created.
fn build_git_publish_index(
    base: &LibrarySnapshot,
    plan: &PublishPlan,
    facts: &PublishProjectFacts,
    written: &BTreeMap<LibraryPath, Vec<u8>>,
    contracts: &AssetTypeRegistry,
) -> Result<LibraryIndex, String> {
    let mut files: BTreeMap<LibraryPath, LibraryFile> = base
        .files
        .iter()
        .cloned()
        .map(|file| (file.path.clone(), file))
        .collect();
    for (path, bytes) in written {
        let tags = if path.as_str().ends_with(".meta") {
            Vec::new()
        } else {
            files
                .get(path)
                .map(|file| file.tags.clone())
                .unwrap_or_default()
        };
        files.insert(
            path.clone(),
            LibraryFile {
                path: path.clone(),
                digest: FileDigest::from_bytes(bytes),
                tags,
            },
        );
    }
    let mut tags_by_asset = BTreeMap::new();
    for (path, bytes) in written {
        let Some(asset_text) = path.as_str().strip_suffix(".meta") else {
            continue;
        };
        let Ok(asset_path) = LibraryPath::parse(asset_text) else {
            continue;
        };
        if !files.contains_key(&asset_path) {
            continue;
        }
        let Ok(minimal) = AssetMetaMinimal::deserialize(bytes) else {
            continue;
        };
        tags_by_asset.insert(asset_path, scan::normalized_meta_tags(&minimal.tags));
    }
    for (asset_path, tags) in tags_by_asset {
        if let Some(file) = files.get_mut(&asset_path) {
            file.tags = tags;
        }
    }

    let mut entries = base.entries.clone();
    for entry in &plan.entries {
        if matches!(entry.disposition, PublishDisposition::Unchanged { .. }) {
            // A renamed source-family block keeps its member entries. Their
            // digest is unchanged, but the claimed family digest must follow
            // the newly written family or validation would report a conflict.
            if let Some(claimed) = entry.source_family
                && let Some(existing) = entries
                    .iter_mut()
                    .find(|existing| existing.guid == entry.guid)
            {
                existing.source_family = Some(claimed);
            }
            continue;
        }
        let asset_fact = facts
            .assets
            .iter()
            .find(|asset| asset.guid == entry.guid)
            .ok_or_else(|| format!("project asset {} is missing from publish facts", entry.guid))?;
        let existing = base.entry(entry.guid);
        let source_family = entry
            .source_family
            .or_else(|| existing.and_then(|existing| existing.source_family));
        entries.retain(|existing| existing.guid != entry.guid);
        entries.push(LibraryEntry {
            guid: entry.guid,
            asset_type: entry.asset_type.clone(),
            path: entry.target_path.clone(),
            digest: Some(entry.digest),
            dependencies: asset_fact.dependencies.clone(),
            source_family,
            importable: true,
        });
    }

    let mut families = base.source_families.clone();
    for fact in &facts.families {
        if !plan
            .entries
            .iter()
            .any(|entry| entry.source_family == Some(fact.digest))
        {
            continue;
        }
        if families.iter().any(|family| family.digest == fact.digest) {
            continue;
        }
        let mut members = fact.members.clone();
        members.sort();
        members.dedup();
        let target_source = plan
            .files
            .iter()
            .find(|file| file.family == Some(fact.digest) && file.role == ImportFileRole::Source)
            .map(|file| file.target.clone());
        if let Some(existing) = families.iter_mut().find(|family| {
            let mut existing_members = family.members.clone();
            existing_members.sort();
            existing_members.dedup();
            existing_members == members
        }) {
            if let Some(source) = target_source {
                existing.source = source;
            }
            existing.digest = fact.digest;
            existing.members = members;
        } else {
            let source = target_source.ok_or_else(|| {
                format!(
                    "published source family {} has no source file in the plan",
                    fact.source
                )
            })?;
            families.push(SourceFamily {
                source,
                digest: fact.digest,
                members,
            });
        }
    }

    let changed_paths: BTreeSet<LibraryPath> = plan
        .files
        .iter()
        .map(|file| file.target.clone())
        .chain(
            plan.entries
                .iter()
                .filter(|entry| !matches!(entry.disposition, PublishDisposition::Unchanged { .. }))
                .map(|entry| entry.target_path.clone()),
        )
        .collect();
    let diagnostics = base
        .diagnostics
        .iter()
        .filter(|diagnostic| {
            diagnostic
                .path
                .as_ref()
                .is_none_or(|path| !changed_paths.contains(path))
        })
        .cloned()
        .collect();
    let index = LibraryIndex {
        format_version: LIBRARY_INDEX_FORMAT_VERSION,
        library: base.manifest.id,
        entries,
        source_families: families,
        files: files.into_values().collect(),
        diagnostics,
    };
    // Validate before creating a commit: a malformed rebuilt index must never
    // become reachable as a publish candidate.
    let validated = snapshot_from_index(
        base.manifest.clone(),
        LibraryRevision::new("pending-publish"),
        index,
        contracts,
    )?;
    // Persist the same canonical order used by the local scanner.
    Ok(validated.to_index())
}

#[allow(clippy::too_many_arguments)]
fn execute_publish_git(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &PublishPlan,
    contracts: &AssetTypeRegistry,
    message: &str,
    git: Option<&GitCli>,
    push: impl FnOnce(
        &Path,
        kairos_editor_asset_library::LibraryId,
        &str,
        &str,
        &GitCli,
    ) -> Result<(), String>,
) -> Result<PublishOutcome, PublishFailure> {
    let Some(git) = git else {
        return Err(PublishFailure::Failed(String::from(
            "Git was not found; install Git, add it to PATH, or set KAIROS_GIT to the git executable",
        )));
    };
    let _guard = recovery::lock(root, binding.id).map_err(PublishFailure::Failed)?;
    if let Some(revision) = recovery::pending(root, binding.id).map_err(PublishFailure::Failed)? {
        return Err(PublishFailure::Failed(format!(
            "Use Recover Origins for {revision} before publishing again."
        )));
    }
    let branch = writable_git_branch(binding, Some(git))
        .map_err(PublishFailure::Failed)?
        .ok_or_else(|| {
            PublishFailure::Failed(String::from(
                "publishing to a Git Asset Library requires a branch binding",
            ))
        })?;
    let (fresh, current, inputs) =
        verified_publish_plan(root, binding, snapshot, confirmed, contracts, Some(git))?;
    let changed = |error| publish_error(error, root, binding, &fresh, &current, contracts);
    let written = read_publish_files(root, &current, &inputs).map_err(changed)?;
    let index = build_git_publish_index(&fresh, &current, &inputs.facts, &written, contracts)
        .map_err(PublishFailure::Failed)?;
    let commit_files: Vec<(LibraryPath, Vec<u8>)> = written.into_iter().collect();
    let commit_message = if message.trim().is_empty() {
        default_publish_message(&current)
    } else {
        message.trim().to_owned()
    };
    let commit = git::create_publish_commit(
        root,
        binding.id,
        fresh.revision.as_str(),
        &fresh.manifest.content_root,
        &commit_files,
        index.serialize().as_bytes(),
        &commit_message,
        git,
    )
    .map_err(PublishFailure::Failed)?;
    let released = snapshot_from_index(
        fresh.manifest.clone(),
        LibraryRevision::new(commit.clone()),
        index,
        contracts,
    )
    .map_err(PublishFailure::Failed)?;

    // Prepare all local changes before the irreversible remote operation.
    let project = stage_project_provenance(root, &current, &released, &inputs).map_err(changed)?;
    project.check().map_err(changed)?;
    let mut receipt =
        recovery::Receipt::prepare(root, &current, &released).map_err(PublishFailure::Failed)?;
    if let Err(error) = push(root, binding.id, &branch, &commit, git) {
        let unconfirmed = |message| PublishFailure::Unconfirmed {
            library: binding.id,
            revision: commit.clone(),
            message,
        };
        match git::published_tip(root, binding.id, &branch, git) {
            Some(tip) if tip == commit => {} // The server accepted it despite the lost reply.
            Some(_) => {
                receipt.clear(root).map_err(unconfirmed)?;
                return Err(PublishFailure::Failed(format!(
                    "the library commit was not published: {error}"
                )));
            }
            None => return Err(unconfirmed(error)),
        }
    }
    let confirmed = receipt.confirm(root);
    if let Err(error) = git::save_cached_snapshot(&git::cache_dir(root, binding.id), &released) {
        kairos_log::warn!(
            target: "kairos_editor",
            "asset libraries: cannot cache the published Git snapshot: {error}"
        );
    }
    let local = confirmed
        .and_then(|_| project.commit().map_err(|error| error.to_string()))
        .and_then(|_| receipt.clear(root));
    if let Err(message) = local {
        return Err(PublishFailure::Pushed {
            snapshot: Box::new(released),
            message,
        });
    }
    Ok(publish_outcome(&current, released))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_library::contracts::builtin_contracts;
    use crate::asset_library::imports::tests::Fixture;
    use kairos_editor_asset_library::{
        LIBRARY_INDEX_FILE, LIBRARY_MANIFEST_FILE, LibraryId, PublishDisposition,
    };
    use kairos_engine::asset::project::{AssetCatalog, project_record_path};
    use std::path::PathBuf;
    use std::process::Command;

    mod round_trip;

    struct PublishFixture {
        fixture: Fixture,
        target: PathBuf,
        target_id: LibraryId,
        snapshot: LibrarySnapshot,
        contracts: AssetTypeRegistry,
    }

    fn publish_fixture() -> PublishFixture {
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        for relative in [
            "materials/brick.mat",
            "materials/brick.mat.meta",
            "shaders/light.wgsl",
            "shaders/light.wgsl.meta",
            "textures/brick.png",
            "textures/brick.png.meta",
        ] {
            let source = fixture.library.join("content").join(relative);
            let target = fixture.project.join("res/env").join(relative);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(&source, &target).unwrap();
        }

        let target = fixture._temp.path().join("publish-target");
        fs::create_dir_all(target.join("res")).unwrap();
        let target_id = LibraryId::new();
        fs::write(
            target.join(LIBRARY_MANIFEST_FILE),
            format!(
                "format_version = 1\nid = \"{target_id}\"\nname = \"Publish Target\"\ncontent_root = \"res\"\n"
            ),
        )
        .unwrap();
        let snapshot =
            scan::scan_local_library(&fixture.project, &target, Some(target_id), &contracts)
                .unwrap();
        PublishFixture {
            fixture,
            target,
            target_id,
            snapshot,
            contracts,
        }
    }

    impl PublishFixture {
        fn binding(&self) -> LibraryBinding {
            LibraryBinding::local(self.target_id, &self.target)
        }
    }

    #[test]
    fn publishing_new_assets_writes_closure_files_without_provenance_and_regenerates_the_index() {
        let fixture = publish_fixture();
        let plan = plan_publish_for_paths(
            &fixture.fixture.project,
            &fixture.snapshot,
            &[RelPath::parse("res/env/materials/brick.mat").unwrap()],
            &ImportDestination::parse("").unwrap(),
            &fixture.contracts,
        )
        .unwrap();
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        assert_eq!(plan.entries.len(), 3);
        assert_eq!(plan.files.len(), 6);
        assert_eq!(plan.new_count(), 3);
        let material = plan
            .entries
            .iter()
            .find(|entry| entry.project_path.as_str() == "res/env/materials/brick.mat")
            .unwrap();
        assert_eq!(material.target_path.as_str(), "materials/brick.mat");

        let outcome = execute_publish(
            &fixture.fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &fixture.contracts,
            "",
            None,
        )
        .unwrap();
        assert_eq!(outcome.added, 3);
        assert_eq!(outcome.files_written, 6);
        assert_eq!(outcome.locations.len(), 3);
        assert_eq!(
            outcome.snapshot.index_state,
            kairos_editor_asset_library::IndexState::Fresh
        );
        for relative in [
            "materials/brick.mat",
            "materials/brick.mat.meta",
            "shaders/light.wgsl",
            "shaders/light.wgsl.meta",
            "textures/brick.png",
            "textures/brick.png.meta",
        ] {
            assert!(
                fixture.target.join("res").join(relative).is_file(),
                "published {relative}"
            );
        }
        let library_material_meta =
            fs::read_to_string(fixture.target.join("res/materials/brick.mat.meta")).unwrap();
        assert!(
            !library_material_meta.contains("library:"),
            "published library .meta must not carry project provenance: {library_material_meta}"
        );
        let project_material_meta = fs::read_to_string(
            fixture
                .fixture
                .project
                .join("res/env/materials/brick.mat.meta"),
        )
        .unwrap();
        assert!(project_material_meta.contains("library: Some(("));
        let catalog = AssetCatalog::load(&fixture.fixture.project).unwrap();
        let provenance = catalog
            .get(fixture.fixture.material_guid)
            .unwrap()
            .library
            .as_ref()
            .unwrap();
        assert_eq!(provenance.library, fixture.target_id.to_string());
        assert_eq!(provenance.library_name, "Publish Target");
        assert_eq!(provenance.base, material.digest.to_string());
        assert_eq!(provenance.revision, outcome.snapshot.revision.as_str());
        assert!(fixture.target.join(LIBRARY_INDEX_FILE).is_file());
        let rescanned = scan::scan_local_library(
            &fixture.fixture.project,
            &fixture.target,
            Some(fixture.target_id),
            &fixture.contracts,
        )
        .unwrap();
        assert!(!rescanned.is_stale(), "{:?}", rescanned.diagnostics);
    }

    fn publish_material(f: &PublishFixture, snapshot: &LibrarySnapshot) -> PublishPlan {
        plan_publish_for_guids(
            &f.fixture.project,
            snapshot,
            &[f.fixture.material_guid],
            &ImportDestination::parse("").unwrap(),
            &f.contracts,
        )
        .unwrap()
    }

    fn first_publish(f: &PublishFixture) -> PublishOutcome {
        let plan = publish_material(f, &f.snapshot);
        execute_publish(
            &f.fixture.project,
            &f.binding(),
            &f.snapshot,
            &plan,
            &f.contracts,
            "",
            None,
        )
        .unwrap()
    }

    #[test]
    fn publishing_preserves_foreign_origins_and_leaves_unchanged_unowned_dependencies_alone() {
        let f = publish_fixture();
        let root = &f.fixture.project;
        let texture = root.join("res/env/textures/brick.png.meta");
        let unowned = fs::read(&texture).unwrap();
        let first = first_publish(&f);
        fs::write(&texture, &unowned).unwrap();
        let shader = root.join("res/env/shaders/light.wgsl.meta");
        let foreign = fs::read_to_string(&shader)
            .unwrap()
            .replace(
                &f.target_id.to_string(),
                &f.fixture.snapshot.manifest.id.to_string(),
            )
            .replace("Publish Target", "Other library");
        fs::write(&shader, &foreign).unwrap();
        change_project_material(&f.fixture);
        let plan = publish_material(&f, &first.snapshot);
        assert_eq!(plan.unchanged_count(), 2);
        let outcome = execute_publish(
            root,
            &f.binding(),
            &first.snapshot,
            &plan,
            &f.contracts,
            "",
            None,
        )
        .unwrap();
        assert_eq!(fs::read_to_string(&shader).unwrap(), foreign);
        assert_eq!(fs::read(&texture).unwrap(), unowned);
        assert_eq!(outcome.locations, imports::load_imported_locations(root));
        assert_eq!(outcome.locations.len(), 2);
        // Even an explicit content update to another library is not a request to switch origin.
        let shader_value = root.join("res/env/shaders/light.wgsl");
        let value = fs::read_to_string(&shader_value).unwrap();
        fs::write(&shader_value, format!("{value}\n// changed")).unwrap();
        let plan = plan_publish_for_guids(
            root,
            &outcome.snapshot,
            &[f.fixture.shader_guid],
            &ImportDestination::parse("").unwrap(),
            &f.contracts,
        )
        .unwrap();
        let updated = execute_publish(
            root,
            &f.binding(),
            &outcome.snapshot,
            &plan,
            &f.contracts,
            "",
            None,
        )
        .unwrap();
        assert!(!updated.project_changed);
        assert_eq!(fs::read_to_string(&shader).unwrap(), foreign);
    }

    #[test]
    fn preserved_source_entry_matches_the_sidecar_even_when_project_identity_differs() {
        let f = publish_fixture();
        let root = &f.fixture.project;
        let first = first_publish(&f);
        let shader = root.join("res/env/shaders/light.wgsl.meta");
        let bytes = fs::read(&shader).unwrap();
        let mut origin = AssetMetaMinimal::deserialize(&bytes)
            .unwrap()
            .project
            .unwrap()
            .library
            .unwrap();
        origin.entry = AssetGuid::new();
        fs::write(
            &shader,
            provenance::with_library_provenance(&bytes, &origin).unwrap(),
        )
        .unwrap();
        change_project_material(&f.fixture);
        let plan = publish_material(&f, &first.snapshot);
        let outcome = execute_publish(
            root,
            &f.binding(),
            &first.snapshot,
            &plan,
            &f.contracts,
            "",
            None,
        )
        .unwrap();
        assert_eq!(outcome.locations, imports::load_imported_locations(root));
    }

    #[test]
    fn changing_only_the_project_origin_invalidates_publish_review() {
        let f = publish_fixture();
        let root = &f.fixture.project;
        let first = first_publish(&f);
        change_project_material(&f.fixture);
        let plan = publish_material(&f, &first.snapshot);
        let shader = root.join("res/env/shaders/light.wgsl.meta");
        let bytes = provenance::without_library_provenance(&fs::read(&shader).unwrap()).unwrap();
        fs::write(&shader, &bytes).unwrap();
        let result = execute_publish(
            root,
            &f.binding(),
            &first.snapshot,
            &plan,
            &f.contracts,
            "",
            None,
        );
        assert!(matches!(result, Err(PublishFailure::PlanChanged { .. })));
        assert_eq!(fs::read(&shader).unwrap(), bytes);
    }

    #[test]
    fn git_index_after_updating_an_early_path_is_fresh_on_local_rescan() {
        let f = publish_fixture();
        let root = &f.fixture.project;
        let first = first_publish(&f);
        change_project_material(&f.fixture);
        let plan = publish_material(&f, &first.snapshot);
        let inputs = publish_inputs(
            root,
            &project_catalog(root).unwrap(),
            &plan.selection,
            &f.contracts,
            |path| fs::read(path),
        )
        .unwrap();
        let files = read_publish_files(root, &plan, &inputs).unwrap();
        let index =
            build_git_publish_index(&first.snapshot, &plan, &inputs.facts, &files, &f.contracts)
                .unwrap();
        for (path, bytes) in files {
            fs::write(f.target.join("res").join(path.as_path()), bytes).unwrap();
        }
        fs::write(f.target.join(LIBRARY_INDEX_FILE), index.serialize()).unwrap();
        let local =
            scan::scan_local_library(root, &f.target, Some(f.target_id), &f.contracts).unwrap();
        assert_eq!(
            local.index_state,
            kairos_editor_asset_library::IndexState::Fresh
        );
    }

    #[test]
    fn publishing_one_shader_skips_unrelated_project_content() {
        let f = publish_fixture();
        let project = &f.fixture.project;
        let template = fs::read_to_string(project.join("res/env/shaders/light.wgsl.meta")).unwrap();
        for n in 0..64 {
            let file = project.join(format!("unrelated-{n}.wgsl"));
            fs::write(&file, [b' '; 65536]).unwrap();
            fs::write(
                project_record_path(file),
                template.replace(
                    &f.fixture.shader_guid.to_string(),
                    &AssetGuid::new().to_string(),
                ),
            )
            .unwrap();
        }
        let mut reads = Vec::new();
        let catalog = project_catalog(project).unwrap();
        let facts = publish_inputs(
            project,
            &catalog,
            &[f.fixture.shader_guid],
            &f.contracts,
            |path| {
                let bytes = fs::read(path)?;
                reads.push((path.to_path_buf(), bytes.len()));
                Ok(bytes)
            },
        )
        .unwrap()
        .facts;
        assert_eq!(catalog.assets().count(), 67);
        assert_eq!(
            reads,
            vec![(
                project.join("res/env/shaders/light.wgsl"),
                b"// light".len()
            )]
        );
        assert_eq!(facts.assets.len(), 1);
        assert_eq!(facts.assets[0].guid, f.fixture.shader_guid);
    }

    #[test]
    fn publishing_one_material_reads_each_value_in_its_closure_once() {
        let f = publish_fixture();
        let root = &f.fixture.project;
        let extra = std::env::var("KAIROS_PUBLISH_BENCH_ASSETS")
            .ok()
            .and_then(|n| n.parse::<usize>().ok())
            .unwrap_or(32);
        let shader = root.join("res/env/shaders/light.wgsl");
        let template = fs::read_to_string(project_record_path(&shader)).unwrap();
        let old = f.fixture.shader_guid.to_string();
        for n in 0..extra {
            let path = root.join(format!("res/other-{n}.wgsl"));
            fs::write(&path, [b' '; 4096]).unwrap();
            fs::write(
                project_record_path(&path),
                template.replace(&old, &AssetGuid::new().to_string()),
            )
            .unwrap();
        }
        let expected = BTreeSet::from([
            root.join("res/env/materials/brick.mat"),
            root.join("res/env/textures/brick.png"),
            shader,
        ]);
        let selection = [f.fixture.material_guid];
        let destination = ImportDestination::parse("").unwrap();
        let mut paths = BTreeSet::new();
        let mut bytes = 0;
        let start = std::time::Instant::now();
        let catalog = project_catalog(root).unwrap();
        let scan = start.elapsed();
        let inputs = publish_inputs(root, &catalog, &selection, &f.contracts, |path| {
            assert!(
                paths.insert(path.to_path_buf()),
                "read twice: {}",
                path.display()
            );
            let value = fs::read(path)?;
            bytes += value.len();
            Ok(value)
        })
        .unwrap();
        let plan = plan_publish(&f.snapshot, &selection, &destination, &inputs.facts);
        let elapsed = start.elapsed();
        assert_eq!(catalog.assets().count(), extra + 3);
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        assert_eq!(plan.entries.len(), 3);
        assert_eq!(paths, expected);
        eprintln!(
            "publish assets={} values={} bytes={bytes} catalog={scan:?} total={elapsed:?}",
            extra + 3,
            paths.len()
        );
    }

    #[test]
    fn local_publish_rolls_back_content_index_and_prior_sidecars_after_a_late_failure() {
        let f = publish_fixture();
        let root = &f.fixture.project;
        let first = first_publish(&f);
        let original_index = fs::read(f.target.join(LIBRARY_INDEX_FILE)).unwrap();
        let material = f.target.join("res/materials/brick.mat");
        let shader = f.target.join("res/shaders/light.wgsl");
        let original_material = fs::read(&material).unwrap();
        let original_shader = fs::read(&shader).unwrap();
        let project_material = change_project_material(&f.fixture);
        let project_shader = root.join("res/env/shaders/light.wgsl");
        fs::write(&project_shader, b"// changed again").unwrap();
        let material_meta = project_record_path(&project_material);
        let shader_meta = project_record_path(&project_shader);
        let before = fs::read(&material_meta).unwrap();
        let permissions = fs::metadata(&shader_meta).unwrap().permissions();
        let mut locked = permissions.clone();
        locked.set_readonly(true);
        fs::set_permissions(&shader_meta, locked).unwrap();
        let plan = publish_material(&f, &first.snapshot);
        assert_eq!(plan.update_count(), 2);
        let result = execute_publish(
            root,
            &f.binding(),
            &first.snapshot,
            &plan,
            &f.contracts,
            "",
            None,
        );
        fs::set_permissions(&shader_meta, permissions).unwrap();
        assert!(
            matches!(&result, Err(PublishFailure::Failed(message)) if message.contains("read-only")),
            "{result:?}"
        );
        assert_eq!(fs::read(&material_meta).unwrap(), before);
        assert_eq!(fs::read(&material).unwrap(), original_material);
        assert_eq!(fs::read(&shader).unwrap(), original_shader);
        assert_eq!(
            fs::read(f.target.join(LIBRARY_INDEX_FILE)).unwrap(),
            original_index
        );
        let restored =
            scan::scan_local_library(root, &f.target, Some(f.target_id), &f.contracts).unwrap();
        assert_eq!(restored.revision, first.snapshot.revision);
    }

    #[test]
    fn project_sidecar_changed_after_staging_is_preserved() {
        let f = publish_fixture();
        let root = &f.fixture.project;
        let plan = publish_material(&f, &f.snapshot);
        let inputs = publish_inputs(
            root,
            &project_catalog(root).unwrap(),
            &plan.selection,
            &f.contracts,
            |path| fs::read(path),
        )
        .unwrap();
        let batch = stage_project_provenance(root, &plan, &f.snapshot, &inputs).unwrap();
        let meta = root.join("res/env/materials/brick.mat.meta");
        let edited = format!("{}\n// local edit", fs::read_to_string(&meta).unwrap());
        fs::write(&meta, &edited).unwrap();
        assert!(matches!(batch.commit(), Err(BatchError::Changed(path)) if path == meta));
        assert_eq!(fs::read_to_string(meta).unwrap(), edited);
        assert!(imports::load_imported_locations(root).is_empty());
    }

    #[test]
    fn publishing_ignores_non_project_metadata_in_hidden_build_directories() {
        let f = publish_fixture();
        for directory in [".cache", "res/target"] {
            let path = f.fixture.project.join(directory);
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join("intermediate.meta"), b"unrelated build tool data").unwrap();
        }
        assert!(publish_material(&f, &f.snapshot).can_publish());
    }

    #[test]
    fn read_only_sidecar_is_detected_by_the_pre_push_check() {
        let f = publish_fixture();
        let root = &f.fixture.project;
        let plan = publish_material(&f, &f.snapshot);
        let inputs = publish_inputs(
            root,
            &project_catalog(root).unwrap(),
            &plan.selection,
            &f.contracts,
            |path| fs::read(path),
        )
        .unwrap();
        let batch = stage_project_provenance(root, &plan, &f.snapshot, &inputs).unwrap();
        let meta = root.join("res/env/materials/brick.mat.meta");
        let original = fs::metadata(&meta).unwrap().permissions();
        let mut locked = original.clone();
        locked.set_readonly(true);
        fs::set_permissions(&meta, locked).unwrap();
        let result = batch.check();
        fs::set_permissions(&meta, original).unwrap();
        assert!(
            matches!(result, Err(BatchError::Failed(message)) if message.contains("read-only"))
        );
    }

    #[test]
    fn publishing_a_changed_asset_updates_its_existing_library_path_and_base() {
        let fixture = publish_fixture();
        let plan = plan_publish_for_paths(
            &fixture.fixture.project,
            &fixture.snapshot,
            &[RelPath::parse("res/env/materials/brick.mat").unwrap()],
            &ImportDestination::parse("").unwrap(),
            &fixture.contracts,
        )
        .unwrap();
        let first = execute_publish(
            &fixture.fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &fixture.contracts,
            "",
            None,
        )
        .unwrap();
        let first_revision = first.snapshot.revision.clone();

        // Rename the project asset and change its content: the library keeps
        // the existing entry path and updates the GUID in place.
        let project_material = fixture.fixture.project.join("res/env/materials/brick.mat");
        let renamed = fixture
            .fixture
            .project
            .join("res/env/materials/renamed.mat");
        fs::rename(&project_material, &renamed).unwrap();
        fs::rename(
            fixture
                .fixture
                .project
                .join("res/env/materials/brick.mat.meta"),
            fixture
                .fixture
                .project
                .join("res/env/materials/renamed.mat.meta"),
        )
        .unwrap();
        let text = fs::read_to_string(&renamed).unwrap();
        fs::write(&renamed, format!("{text}\n# changed in project\n")).unwrap();

        let plan = plan_publish_for_paths(
            &fixture.fixture.project,
            &first.snapshot,
            &[RelPath::parse("res/env/materials/renamed.mat").unwrap()],
            &ImportDestination::parse("elsewhere").unwrap(),
            &fixture.contracts,
        )
        .unwrap();
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        let material = plan
            .entries
            .iter()
            .find(|entry| entry.project_path.as_str() == "res/env/materials/renamed.mat")
            .unwrap();
        assert!(matches!(
            material.disposition,
            PublishDisposition::Update { .. }
        ));
        assert_eq!(material.target_path.as_str(), "materials/brick.mat");
        assert_eq!(plan.update_count(), 1);
        let outcome = execute_publish(
            &fixture.fixture.project,
            &fixture.binding(),
            &first.snapshot,
            &plan,
            &fixture.contracts,
            "",
            None,
        )
        .unwrap();
        assert_eq!(outcome.updated, 1);
        assert_eq!(outcome.added, 0);
        assert_ne!(outcome.snapshot.revision, first_revision);
        assert!(
            fs::read_to_string(fixture.target.join("res/materials/brick.mat"))
                .unwrap()
                .contains("# changed in project")
        );
        assert!(!fixture.target.join("res/elsewhere").exists());
        let catalog = AssetCatalog::load(&fixture.fixture.project).unwrap();
        let provenance = catalog
            .get(fixture.fixture.material_guid)
            .unwrap()
            .library
            .as_ref()
            .unwrap();
        assert_eq!(provenance.base, material.digest.to_string());
        assert_eq!(provenance.revision, outcome.snapshot.revision.as_str());
        let rescanned = scan::scan_local_library(
            &fixture.fixture.project,
            &fixture.target,
            Some(fixture.target_id),
            &fixture.contracts,
        )
        .unwrap();
        assert!(!rescanned.is_stale(), "{:?}", rescanned.diagnostics);
    }

    #[test]
    fn a_changed_project_after_review_returns_a_fresh_plan_and_rolls_back_library_writes() {
        let fixture = publish_fixture();
        let plan = plan_publish_for_paths(
            &fixture.fixture.project,
            &fixture.snapshot,
            &[RelPath::parse("res/env/materials/brick.mat").unwrap()],
            &ImportDestination::parse("").unwrap(),
            &fixture.contracts,
        )
        .unwrap();
        let project_material = fixture.fixture.project.join("res/env/materials/brick.mat");
        let original_target = fixture.target.join("res/materials/brick.mat");
        fs::write(&project_material, {
            let mut text = fs::read_to_string(&project_material).unwrap();
            text.push_str("\n# changed after preview\n");
            text
        })
        .unwrap();
        let error = execute_publish(
            &fixture.fixture.project,
            &fixture.binding(),
            &fixture.snapshot,
            &plan,
            &fixture.contracts,
            "",
            None,
        )
        .unwrap_err();
        let PublishFailure::PlanChanged { plan, .. } = error else {
            panic!("a changed project must require a fresh review: {error:?}");
        };
        assert_eq!(plan.files.len(), 6);
        assert!(
            !original_target.exists(),
            "failed publish rolled back its library files"
        );
        assert!(!fixture.target.join("res/shaders/light.wgsl").exists());
        assert!(!fixture.target.join(LIBRARY_INDEX_FILE).exists());
    }

    fn git_ok(git: &GitCli, cwd: &Path, args: &[&str]) -> String {
        let output = Command::new(git.program())
            .current_dir(cwd)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("run Git for a publish fixture");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn git_dir_ok(git: &GitCli, repo: &Path, args: &[&str]) -> String {
        let output = Command::new(git.program())
            .arg("--git-dir")
            .arg(repo)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("run Git for a publish fixture");
        assert!(
            output.status.success(),
            "git --git-dir {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    fn git_show(git: &GitCli, repo: &Path, spec: &str) -> Vec<u8> {
        let output = Command::new(git.program())
            .arg("--git-dir")
            .arg(repo)
            .args(["show", spec])
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("run Git for a publish fixture");
        assert!(
            output.status.success(),
            "git show {spec} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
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

    struct GitPublishFixture {
        _temp: tempfile::TempDir,
        remote: PathBuf,
        url: String,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    }

    fn git_publish_fixture(
        fixture: &Fixture,
        contracts: &AssetTypeRegistry,
        git: &GitCli,
    ) -> GitPublishFixture {
        for relative in [
            "materials/brick.mat",
            "materials/brick.mat.meta",
            "shaders/light.wgsl",
            "shaders/light.wgsl.meta",
            "textures/brick.png",
            "textures/brick.png.meta",
        ] {
            let source = fixture.library.join("content").join(relative);
            let target = fixture.project.join("res/env").join(relative);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(&source, &target).unwrap();
        }
        git_library(fixture, contracts, git)
    }

    fn git_library(
        fixture: &Fixture,
        contracts: &AssetTypeRegistry,
        git: &GitCli,
    ) -> GitPublishFixture {
        let temp = tempfile::tempdir().unwrap();
        let seed = temp.path().join("seed");
        copy_directory(&fixture.library, &seed);
        git_ok(git, &seed, &["init", "-q", "-b", "main"]);
        git_ok(git, &seed, &["config", "user.name", "Kairos Test"]);
        git_ok(
            git,
            &seed,
            &["config", "user.email", "kairos@example.invalid"],
        );
        git_ok(git, &seed, &["add", "-A"]);
        git_ok(git, &seed, &["commit", "-q", "-m", "initial library"]);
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
        let url = remote.to_string_lossy().into_owned();
        let binding = LibraryBinding::git(
            fixture.snapshot.manifest.id,
            url.clone(),
            Some("main".into()),
        )
        .unwrap();
        let snapshot = access::snapshot(&fixture.project, &binding, contracts, Some(git)).unwrap();
        GitPublishFixture {
            _temp: temp,
            remote,
            url,
            binding,
            snapshot,
        }
    }

    fn change_project_material(fixture: &Fixture) -> PathBuf {
        let path = fixture.project.join("res/env/materials/brick.mat");
        let original = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("{original}\n# changed in project\n")).unwrap();
        path
    }

    #[test]
    fn an_unacknowledged_push_must_be_verified_before_advancing_any_baseline() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        for sent in [false, true] {
            let fixture = Fixture::new();
            let root = &fixture.project;
            let contracts = builtin_contracts();
            let target = git_publish_fixture(&fixture, &contracts, &git);
            let binding = &target.binding;
            let local = change_project_material(&fixture);
            let meta = project_record_path(&local);
            let original = fs::read(&meta).unwrap();
            let plan = plan_publish_for_paths(
                root,
                &target.snapshot,
                &[RelPath::parse("res/env/materials/brick.mat").unwrap()],
                &ImportDestination::parse("").unwrap(),
                &contracts,
            )
            .unwrap();
            let offline = target.remote.with_extension("offline");
            let result = execute_publish_git(
                root,
                binding,
                &target.snapshot,
                &plan,
                &contracts,
                "interrupted",
                Some(&git),
                |root, library, branch, commit, git| {
                    if sent {
                        git::push_publish_commit(root, library, branch, commit, git)?;
                    }
                    fs::rename(&target.remote, &offline).unwrap();
                    Err("lost connection".into())
                },
            );
            let Err(PublishFailure::Unconfirmed { revision, .. }) = result else {
                panic!("expected an unknown outcome: {result:?}")
            };
            assert!(recovery::recover(root, binding, &revision, &contracts, None).is_err());
            assert_eq!(fs::read(&meta).unwrap(), original);
            assert_eq!(
                recovery::pending(root, binding.id).unwrap().as_ref(),
                Some(&revision)
            );
            fs::rename(offline, &target.remote).unwrap();
            recovery::recover(root, binding, &revision, &contracts, Some(&git)).unwrap();
            assert_eq!(recovery::pending(root, binding.id).unwrap(), None);
            let head = git_dir_ok(&git, &target.remote, &["rev-parse", "refs/heads/main"]);
            if sent {
                assert_eq!(head, revision);
                let catalog = AssetCatalog::load(root).unwrap();
                assert_eq!(
                    catalog
                        .get(fixture.material_guid)
                        .unwrap()
                        .library
                        .as_ref()
                        .unwrap()
                        .revision,
                    revision
                );
            } else {
                assert_eq!(head, target.snapshot.revision.as_str());
                assert_eq!(fs::read(&meta).unwrap(), original);
            }
        }
    }

    #[test]
    fn a_pushed_commit_recovers_after_restart_without_republishing_or_losing_edits() {
        use crate::asset_library::{AssetLibrariesService, bindings};
        use kairos_editor_core::{Action, AssetLibrariesAction};
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let fixture = Fixture::new();
        let root = &fixture.project;
        let contracts = builtin_contracts();
        let target = git_publish_fixture(&fixture, &contracts, &git);
        let binding = &target.binding;
        bindings::add_shared_binding(root, binding.clone()).unwrap();
        let local = change_project_material(&fixture);
        let meta = project_record_path(&local);
        let plan = plan_publish_for_paths(
            root,
            &target.snapshot,
            &[RelPath::parse("res/env/materials/brick.mat").unwrap()],
            &ImportDestination::parse("").unwrap(),
            &contracts,
        )
        .unwrap();
        let result = execute_publish_git(
            root,
            binding,
            &target.snapshot,
            &plan,
            &contracts,
            "publish once",
            Some(&git),
            |root, library, branch, commit, git| {
                git::push_publish_commit(root, library, branch, commit, git)?;
                let text = fs::read_to_string(&meta).unwrap();
                fs::write(
                    &meta,
                    text.replacen(
                        "meta_format_version:",
                        "tags: [\"local edit\"], meta_format_version:",
                        1,
                    ),
                )
                .unwrap();
                // Git reports a broken connection, but ls-remote proves the pushed tip.
                Err("lost push reply".into())
            },
        );
        let Err(PublishFailure::Pushed { snapshot, .. }) = result else {
            panic!("expected remote success: {result:?}")
        };
        let head = || git_dir_ok(&git, &target.remote, &["rev-parse", "refs/heads/main"]);
        let revision = head();
        assert_eq!(snapshot.revision.as_str(), revision);
        assert_ne!(revision, target.snapshot.revision.as_str());
        assert_eq!(
            recovery::pending(root, binding.id).unwrap().as_deref(),
            Some(revision.as_str())
        );
        let second = execute_publish(
            root,
            binding,
            &target.snapshot,
            &plan,
            &contracts,
            "do not push",
            Some(&git),
        );
        assert!(
            matches!(second, Err(PublishFailure::Failed(ref reason)) if reason.contains("Recover Origins"))
        );
        // No Git cache and no Git executable are needed for a confirmed push.
        fs::remove_dir_all(git::cache_dir(root, binding.id)).unwrap();
        let (_, actions) = AssetLibrariesService::boot(root.clone());
        assert!(actions.iter().any(|action| matches!(action,
            Action::AssetLibraries(AssetLibrariesAction::PendingPublishesLoaded { revisions })
                if revisions.get(&binding.id) == Some(&revision))));
        let recover = |rev: &str| recovery::recover(root, binding, rev, &contracts, None);
        assert!(recover("other-revision").is_err());
        let edited = fs::read(&meta).unwrap();
        let mut other = recovery::published_origin(
            plan.entries
                .iter()
                .find(|e| e.guid == fixture.material_guid)
                .unwrap(),
            &snapshot,
        );
        other.library = kairos_editor_asset_library::LibraryId::new().to_string();
        let foreign = provenance::with_library_provenance(&edited, &other).unwrap();
        fs::write(&meta, &foreign).unwrap();
        assert!(recover(&revision).unwrap_err().contains("different origin"));
        assert_eq!(fs::read(&meta).unwrap(), foreign);
        fs::write(&meta, edited).unwrap();
        let renamed = local.with_file_name("renamed.mat");
        fs::rename(&local, &renamed).unwrap();
        fs::rename(&meta, project_record_path(&renamed)).unwrap();
        let value = format!(
            "{}\n# saved after push\n",
            fs::read_to_string(&renamed).unwrap()
        );
        fs::write(&renamed, &value).unwrap();
        let receipt = root
            .join("Library/asset_libraries/publish")
            .join(format!("{}.ron", binding.id));
        let pending = fs::read(&receipt).unwrap();
        let locations = recover(&revision).unwrap();
        assert!(
            locations
                .iter()
                .any(|loc| loc.entry == fixture.material_guid && loc.path.ends_with("renamed.mat"))
        );
        let installed = fs::read(project_record_path(&renamed)).unwrap();
        assert_eq!(
            AssetMetaMinimal::deserialize(&installed).unwrap().tags,
            ["local edit"]
        );
        let catalog = AssetCatalog::load(root).unwrap();
        let origin = catalog
            .get(fixture.material_guid)
            .unwrap()
            .library
            .as_ref()
            .unwrap();
        assert_eq!(origin.revision, revision);
        assert_eq!(origin.library, binding.id.to_string());
        assert_eq!(fs::read_to_string(&renamed).unwrap(), value);
        // Simulate an exit between sidecar installation and receipt cleanup.
        fs::write(&receipt, pending).unwrap();
        assert_eq!(recover(&revision).unwrap(), locations);
        assert_eq!(fs::read(project_record_path(&renamed)).unwrap(), installed);
        assert_eq!(recovery::pending(root, binding.id).unwrap(), None);
        assert_eq!(head(), revision);
        assert_eq!(
            git_dir_ok(&git, &target.remote, &["rev-list", "--count", "main"]),
            "2"
        );
    }

    #[test]
    fn publishing_a_changed_asset_commits_and_pushes_to_the_bound_git_branch() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let git_fixture = git_publish_fixture(&fixture, &contracts, &git);
        change_project_material(&fixture);
        let project_meta = fixture.project.join("res/env/materials/brick.mat.meta");
        let meta = fs::read_to_string(&project_meta).unwrap();
        let closing = meta.rfind(')').unwrap();
        fs::write(
            &project_meta,
            format!(
                "{}    tags: [\"Sample/Published\"],\n{}",
                &meta[..closing],
                &meta[closing..]
            ),
        )
        .unwrap();
        let plan = plan_publish_for_paths(
            &fixture.project,
            &git_fixture.snapshot,
            &[RelPath::parse("res/env/materials/brick.mat").unwrap()],
            &ImportDestination::parse("").unwrap(),
            &contracts,
        )
        .unwrap();
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        let material = plan
            .entries
            .iter()
            .find(|entry| entry.guid == fixture.material_guid)
            .unwrap();
        assert!(matches!(
            material.disposition,
            PublishDisposition::Update { .. }
        ));
        assert_eq!(plan.update_count(), 1);

        let outcome = execute_publish(
            &fixture.project,
            &git_fixture.binding,
            &git_fixture.snapshot,
            &plan,
            &contracts,
            "Publish changed material",
            Some(&git),
        )
        .unwrap();
        assert_eq!(outcome.updated, 1);
        assert_eq!(outcome.revision, outcome.snapshot.revision.as_str());
        assert_eq!(
            git_dir_ok(&git, &git_fixture.remote, &["rev-parse", "refs/heads/main"]),
            outcome.revision
        );
        assert_eq!(
            git_dir_ok(
                &git,
                &git_fixture.remote,
                &["log", "-1", "--format=%s", "refs/heads/main"]
            ),
            "Publish changed material"
        );
        assert_eq!(
            git_dir_ok(
                &git,
                &git_fixture.remote,
                &["rev-list", "--parents", "-n", "1", &outcome.revision]
            )
            .split_whitespace()
            .nth(1),
            Some(git_fixture.snapshot.revision.as_str()),
            "the publish is one normal commit on top of the reviewed revision"
        );
        assert!(
            String::from_utf8_lossy(&git_show(
                &git,
                &git_fixture.remote,
                "refs/heads/main:content/materials/brick.mat"
            ))
            .contains("# changed in project")
        );
        let remote_meta = git_show(
            &git,
            &git_fixture.remote,
            "refs/heads/main:content/materials/brick.mat.meta",
        );
        assert!(
            !String::from_utf8_lossy(&remote_meta).contains("library:"),
            "published library .meta files carry no project provenance"
        );

        let other_cache = git_fixture._temp.path().join("other-cache");
        let fetched = git::fetch_snapshot_at(
            &other_cache,
            Some(git_fixture.binding.id),
            &git_fixture.url,
            Some("main"),
            &contracts,
            &git,
        )
        .unwrap();
        assert_eq!(fetched.revision.as_str(), outcome.revision);
        let entry = fetched.entry(fixture.material_guid).unwrap();
        assert_eq!(entry.path.as_str(), "materials/brick.mat");
        assert_eq!(entry.digest, Some(material.digest));
        assert_eq!(
            fetched
                .file(&LibraryPath::parse("materials/brick.mat").unwrap())
                .unwrap()
                .tags,
            vec!["Sample/Published"],
            "published .meta Tags are indexed on the asset file"
        );
        assert!(fetched.diagnostics.is_empty(), "{:?}", fetched.diagnostics);

        let catalog = AssetCatalog::load(&fixture.project).unwrap();
        let provenance = catalog
            .get(fixture.material_guid)
            .unwrap()
            .library
            .as_ref()
            .unwrap();
        assert_eq!(provenance.base, material.digest.to_string());
        assert_eq!(provenance.revision, outcome.revision);
        assert_eq!(provenance.library, git_fixture.binding.id.to_string());
    }

    #[test]
    fn publishing_a_new_asset_to_git_adds_it_to_the_remote_index() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let git_fixture = git_publish_fixture(&fixture, &contracts, &git);
        let meta_path = fixture.project.join("res/env/materials/brick.mat.meta");
        let meta = fs::read_to_string(&meta_path).unwrap();
        let new_guid = AssetGuid::new();
        fs::write(
            &meta_path,
            meta.replace(&fixture.material_guid.to_string(), &new_guid.to_string()),
        )
        .unwrap();
        let plan = plan_publish_for_paths(
            &fixture.project,
            &git_fixture.snapshot,
            &[RelPath::parse("res/env/materials/brick.mat").unwrap()],
            &ImportDestination::parse("incoming").unwrap(),
            &contracts,
        )
        .unwrap();
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        assert_eq!(plan.new_count(), 1);
        assert_eq!(plan.files.len(), 2);

        let outcome = execute_publish(
            &fixture.project,
            &git_fixture.binding,
            &git_fixture.snapshot,
            &plan,
            &contracts,
            "Publish new asset",
            Some(&git),
        )
        .unwrap();
        assert_eq!(outcome.added, 1);
        assert_eq!(
            git_dir_ok(
                &git,
                &git_fixture.remote,
                &["log", "-1", "--format=%s", "refs/heads/main"]
            ),
            "Publish new asset"
        );
        let other_cache = git_fixture._temp.path().join("other-cache");
        let fetched = git::fetch_snapshot_at(
            &other_cache,
            Some(git_fixture.binding.id),
            &git_fixture.url,
            Some("main"),
            &contracts,
            &git,
        )
        .unwrap();
        let added = fetched.entry(new_guid).unwrap();
        assert_eq!(added.path.as_str(), "incoming/materials/brick.mat");
        assert!(added.importable, "{:?}", fetched.diagnostics);
        assert_eq!(added.dependencies.len(), 2);
        assert!(fetched.entry(fixture.material_guid).is_some());
    }

    #[test]
    fn a_tag_or_commit_pinned_git_binding_is_read_only_for_publish() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let git_fixture = git_publish_fixture(&fixture, &contracts, &git);
        git_dir_ok(&git, &git_fixture.remote, &["tag", "v1", "refs/heads/main"]);
        let pinned = LibraryBinding::git(
            fixture.snapshot.manifest.id,
            git_fixture.url.clone(),
            Some("v1".into()),
        )
        .unwrap();
        let error = writable_git_branch(&pinned, Some(&git)).unwrap_err();
        assert!(
            error.contains("pinned to v1") && error.contains("not a branch"),
            "{error}"
        );
        assert_eq!(
            writable_git_branch(&git_fixture.binding, Some(&git)).unwrap(),
            Some(String::from("main"))
        );
    }

    #[test]
    fn pushing_a_publish_commit_is_never_forced_over_a_moved_branch() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let fixture = Fixture::new();
        let contracts = builtin_contracts();
        let git_fixture = git_publish_fixture(&fixture, &contracts, &git);
        let base = git_fixture.snapshot.revision.as_str().to_owned();
        let commit = git::create_publish_commit(
            &fixture.project,
            git_fixture.binding.id,
            &base,
            &git_fixture.snapshot.manifest.content_root,
            &[(
                LibraryPath::parse("materials/pending.mat").unwrap(),
                b"pending".to_vec(),
            )],
            b"index",
            "pending publish",
            &git,
        )
        .unwrap();
        let concurrent = git_fixture._temp.path().join("concurrent");
        git_ok(
            &git,
            git_fixture._temp.path(),
            &[
                "clone",
                "-q",
                git_fixture.url.as_str(),
                concurrent.to_str().unwrap(),
            ],
        );
        git_ok(&git, &concurrent, &["config", "user.name", "Other Writer"]);
        git_ok(
            &git,
            &concurrent,
            &["config", "user.email", "other@example.invalid"],
        );
        fs::write(concurrent.join("concurrent.txt"), "other writer").unwrap();
        git_ok(&git, &concurrent, &["add", "-A"]);
        git_ok(&git, &concurrent, &["commit", "-q", "-m", "concurrent"]);
        git_ok(&git, &concurrent, &["push", "-q", "origin", "main"]);
        let moved = git_dir_ok(&git, &git_fixture.remote, &["rev-parse", "refs/heads/main"]);
        assert_ne!(moved, base);
        let error = git::push_publish_commit(
            &fixture.project,
            git_fixture.binding.id,
            "main",
            &commit,
            &git,
        )
        .unwrap_err();
        assert!(error.contains("push"), "{error}");
        assert_eq!(
            git_dir_ok(&git, &git_fixture.remote, &["rev-parse", "refs/heads/main"]),
            moved,
            "a rejected publish leaves the remote branch untouched"
        );
    }

    #[test]
    fn publishing_a_source_family_to_git_adds_the_source_and_its_family_digest() {
        let Some(git) = GitCli::discover().ok() else {
            return;
        };
        let sample =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../asset-libraries/harbor-kit");
        assert!(
            sample.join(LIBRARY_MANIFEST_FILE).is_file(),
            "the checked-in Harbor Kit sample is required"
        );
        let contracts = builtin_contracts();
        let temp = tempfile::tempdir().unwrap();
        let library = temp.path().join("library");
        copy_directory(&sample, &library);
        let id = scan::read_manifest(&library).unwrap().id;
        let project = temp.path().join("project");
        fs::create_dir_all(project.join("res/env/models")).unwrap();
        for relative in [
            "crate.mesh",
            "crate.mesh.meta",
            "crate.glb",
            "crate.glb.meta",
        ] {
            fs::copy(
                sample.join("res/models").join(relative),
                project.join("res/env/models").join(relative),
            )
            .unwrap();
        }
        let old_guid = "605878fd-689f-4cc4-9752-1bed7a762793";
        let new_guid = AssetGuid::new();
        for relative in ["crate.mesh.meta", "crate.glb.meta"] {
            let path = project.join("res/env/models").join(relative);
            let text = fs::read_to_string(&path).unwrap();
            fs::write(&path, text.replace(old_guid, &new_guid.to_string())).unwrap();
        }
        git_ok(&git, &library, &["init", "-q", "-b", "main"]);
        git_ok(&git, &library, &["config", "user.name", "Kairos Test"]);
        git_ok(
            &git,
            &library,
            &["config", "user.email", "kairos@example.invalid"],
        );
        git_ok(&git, &library, &["add", "-A"]);
        git_ok(&git, &library, &["commit", "-q", "-m", "initial"]);
        let remote = temp.path().join("remote.git");
        git_ok(
            &git,
            temp.path(),
            &[
                "clone",
                "--bare",
                "-q",
                library.to_str().unwrap(),
                remote.to_str().unwrap(),
            ],
        );
        git_dir_ok(&git, &remote, &["config", "uploadpack.allowFilter", "true"]);
        git_dir_ok(
            &git,
            &remote,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        );
        let url = remote.to_string_lossy().into_owned();
        let binding = LibraryBinding::git(id, url.clone(), Some("main".into())).unwrap();
        let snapshot = access::snapshot(&project, &binding, &contracts, Some(&git)).unwrap();
        assert_eq!(snapshot.source_families.len(), 1);
        let plan = plan_publish_for_paths(
            &project,
            &snapshot,
            &[RelPath::parse("res/env/models/crate.mesh").unwrap()],
            &ImportDestination::parse("incoming").unwrap(),
            &contracts,
        )
        .unwrap();
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        let entry = plan
            .entries
            .iter()
            .find(|entry| entry.guid == new_guid)
            .unwrap();
        assert!(matches!(entry.disposition, PublishDisposition::New));
        let family_digest = entry.source_family.expect("the source family is included");
        assert_eq!(plan.new_count(), 1);
        assert_eq!(plan.files.len(), 4);

        let outcome = execute_publish(
            &project,
            &binding,
            &snapshot,
            &plan,
            &contracts,
            "Publish source family",
            Some(&git),
        )
        .unwrap();
        assert_eq!(outcome.added, 1);
        let fetched = git::fetch_snapshot_at(
            &temp.path().join("other-cache"),
            Some(id),
            &url,
            Some("main"),
            &contracts,
            &git,
        )
        .unwrap();
        let added = fetched.entry(new_guid).unwrap();
        assert_eq!(added.path.as_str(), "incoming/crate.mesh");
        assert!(added.importable, "{:?}", fetched.diagnostics);
        assert_eq!(added.source_family, Some(family_digest));
        let family = fetched
            .source_families
            .iter()
            .find(|family| family.members.contains(&new_guid))
            .unwrap();
        assert_eq!(family.source.as_str(), "incoming/crate.glb");
        assert_eq!(family.digest, family_digest);
        assert_eq!(
            fetched.source_families.len(),
            2,
            "the original source family remains alongside the new one"
        );
        assert!(fetched.diagnostics.is_empty(), "{:?}", fetched.diagnostics);
    }
}
