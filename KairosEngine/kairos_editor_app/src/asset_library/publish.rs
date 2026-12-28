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
    AssetGuid, AssetTypeRegistry, DiagnosticKind, FileDigest, ImportDestination, ImportFileRole,
    LIBRARY_INDEX_FILE, LIBRARY_INDEX_FORMAT_VERSION, LibraryBinding, LibraryEntry, LibraryFile,
    LibraryIndex, LibraryPath, LibraryRevision, LibrarySnapshot, LibrarySource, PublishAssetFacts,
    PublishDisposition, PublishFamilyFacts, PublishFilePlan, PublishPlan, PublishProjectFacts,
    SourceFamily, SourceFamilyDigest, default_publish_message, plan_publish, snapshot_from_index,
};
use kairos_editor_core::project::RelPath;
use kairos_editor_core::{ImportedAssetLocation, PublishFailure, PublishOutcome};
use kairos_engine::asset::meta::AssetMetaMinimal;
use kairos_engine::asset::project::{AssetCatalog, LibraryProvenance, project_record_path};

use super::access;
use super::git::{self, GitCli};
use super::imports;
use super::provenance;
use super::scan;
use super::write::WriteTransaction;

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

/// Plans a publish for explicit project paths (a file or a folder's assets).
pub(crate) fn plan_publish_for_paths(
    root: &Path,
    snapshot: &LibrarySnapshot,
    paths: &[RelPath],
    destination: &ImportDestination,
    contracts: &AssetTypeRegistry,
) -> Result<PublishPlan, String> {
    let facts = publish_facts(root, contracts)?;
    let mut selection = Vec::new();
    for path in paths {
        let text = path.as_str().trim_matches('/');
        for asset in &facts.assets {
            let asset_path = asset.path.as_str();
            let is_selected = if text.is_empty() {
                true
            } else {
                asset_path == text
                    || asset_path
                        .strip_prefix(text)
                        .is_some_and(|rest| rest.starts_with('/'))
            };
            if is_selected {
                selection.push(asset.guid);
            }
        }
    }
    selection.sort();
    selection.dedup();
    Ok(plan_publish(snapshot, &selection, destination, &facts))
}

/// Recomputes a publish plan from its exact GUID selection. Used by execution
/// so a confirmed plan is checked against the same selection.
pub(crate) fn plan_publish_for_guids(
    root: &Path,
    snapshot: &LibrarySnapshot,
    selection: &[AssetGuid],
    destination: &ImportDestination,
    contracts: &AssetTypeRegistry,
) -> Result<PublishPlan, String> {
    let facts = publish_facts(root, contracts)?;
    Ok(plan_publish(snapshot, selection, destination, &facts))
}

fn publish_facts(
    root: &Path,
    contracts: &AssetTypeRegistry,
) -> Result<PublishProjectFacts, String> {
    let catalog = AssetCatalog::load(root)
        .map_err(|error| format!("cannot read the project asset catalog: {error}"))?;
    let (_, existing_files) = imports::collect_project_paths(root)?;
    let existing_file_set: BTreeSet<&str> =
        existing_files.iter().map(LibraryPath::as_str).collect();

    let mut assets = Vec::new();
    for asset in catalog.assets() {
        let path = imports::project_relative_path(root, &asset.path)?;
        let (digest, dependencies) = match contracts.get(&asset.asset_type) {
            None => (None, Vec::new()),
            Some(contract) => {
                let asset_path = root.join(&asset.path);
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
                match contract.dependencies(&value, &meta) {
                    Ok(dependencies) => {
                        let digest = imports::local_entry_digest(root, asset, contracts).ok();
                        (digest, dependencies)
                    }
                    Err(_) => (None, Vec::new()),
                }
            }
        };
        assets.push(PublishAssetFacts {
            guid: asset.guid,
            asset_type: asset.asset_type.clone(),
            path,
            digest,
            dependencies,
        });
    }

    let mut families = Vec::new();
    for meta_path in &existing_files {
        let Some(text) = meta_path.as_str().strip_suffix(".meta") else {
            continue;
        };
        let meta_abs = root.join(meta_path.as_path());
        let Ok(meta_bytes) = fs::read(&meta_abs) else {
            continue;
        };
        let Ok(minimal) = AssetMetaMinimal::deserialize(&meta_bytes) else {
            continue;
        };
        let Some(import_record) = minimal.project.and_then(|project| project.import_record) else {
            continue;
        };
        if !existing_file_set.contains(text) {
            continue;
        }
        let Ok(source_path) = LibraryPath::parse(text) else {
            continue;
        };
        let Ok(source_bytes) = fs::read(root.join(source_path.as_path())) else {
            continue;
        };
        let source_digest = FileDigest::from_bytes(&source_bytes);
        let mut members: Vec<AssetGuid> = import_record
            .entries
            .iter()
            .map(|entry| entry.guid)
            .collect();
        members.sort();
        members.dedup();
        families.push(PublishFamilyFacts {
            source: source_path,
            digest: SourceFamilyDigest::v1(&source_digest, &import_record),
            members,
        });
    }

    Ok(PublishProjectFacts {
        assets,
        families,
        existing_files,
        case_insensitive: cfg!(any(windows, target_os = "macos")),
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
        LibrarySource::Git { .. } => {
            execute_publish_git(root, binding, snapshot, confirmed, contracts, message, git)
        }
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
) -> Result<(LibrarySnapshot, PublishPlan), PublishFailure> {
    if binding.id != snapshot.manifest.id || confirmed.library != snapshot.manifest.id {
        return Err(PublishFailure::Failed(format!(
            "the publish plan belongs to library {}, not the binding's {}",
            confirmed.library, binding.id
        )));
    }
    let fresh = access::snapshot(root, binding, contracts, git).map_err(PublishFailure::Failed)?;
    let current = plan_publish_for_guids(
        root,
        &fresh,
        &confirmed.selection,
        &confirmed.destination,
        contracts,
    )
    .map_err(PublishFailure::Failed)?;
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
    Ok((fresh, current))
}

/// Reads the project files a plan will publish, stripping project provenance
/// from every `.meta` copy. The library copy is never a project copy.
fn read_publish_files(
    root: &Path,
    current: &PublishPlan,
) -> Result<Vec<(PublishFilePlan, Vec<u8>)>, String> {
    let mut files = Vec::with_capacity(current.files.len());
    for file in &current.files {
        let source = root.join(file.project_path.as_path());
        let mut bytes = fs::read(&source)
            .map_err(|error| format!("cannot read project file {}: {error}", source.display()))?;
        if matches!(file.role, ImportFileRole::Meta | ImportFileRole::SourceMeta) {
            bytes = provenance::without_library_provenance(&bytes)
                .map_err(|error| format!("{}: {error}", file.project_path))?;
        }
        files.push((file.clone(), bytes));
    }
    Ok(files)
}

enum ProjectCheckError {
    Changed(String),
    Failed(String),
}

/// Checks that the project still contains exactly the planned assets at their
/// planned paths with their planned digests.
fn verify_project_unchanged(
    root: &Path,
    plan: &PublishPlan,
    contracts: &AssetTypeRegistry,
) -> Result<(), ProjectCheckError> {
    let catalog = AssetCatalog::load(root).map_err(|error| {
        ProjectCheckError::Failed(format!("cannot read the project asset catalog: {error}"))
    })?;
    for entry in &plan.entries {
        let Some(asset) = catalog.get(entry.guid) else {
            return Err(ProjectCheckError::Changed(format!(
                "project asset {} disappeared during publish",
                entry.guid
            )));
        };
        let path =
            imports::project_relative_path(root, &asset.path).map_err(ProjectCheckError::Failed)?;
        if path != entry.project_path {
            return Err(ProjectCheckError::Changed(format!(
                "project asset {} moved during publish; nothing was advanced",
                entry.guid
            )));
        }
        let digest = imports::local_entry_digest(root, asset, contracts)
            .map_err(ProjectCheckError::Failed)?;
        if digest != entry.digest {
            return Err(ProjectCheckError::Changed(format!(
                "project asset {} changed during publish; nothing was published",
                entry.guid
            )));
        }
    }
    Ok(())
}

/// Advances every published project asset's `.meta` provenance to the new
/// snapshot revision. The caller owns the rollback journal for local targets.
fn advance_project_provenance(
    transaction: &mut WriteTransaction,
    root: &Path,
    plan: &PublishPlan,
    published: &LibrarySnapshot,
) -> Result<(), String> {
    for entry in &plan.entries {
        let meta_path = root.join(entry.project_path.with_suffix(".meta").as_path());
        let bytes = fs::read(&meta_path)
            .map_err(|error| format!("cannot read {}: {error}", meta_path.display()))?;
        let library_provenance = LibraryProvenance {
            library: published.manifest.id.to_string(),
            library_name: published.manifest.name.clone(),
            entry: entry.guid,
            base: entry.digest.to_string(),
            revision: published.revision.as_str().to_owned(),
            source_base: entry.source_family.map(|digest| digest.to_string()),
        };
        let updated = provenance::with_library_provenance(&bytes, &library_provenance)
            .map_err(|error| format!("{}: {error}", entry.project_path))?;
        transaction.replace_existing(&meta_path, &updated)?;
    }
    Ok(())
}

fn publish_outcome(root: &Path, plan: &PublishPlan, published: LibrarySnapshot) -> PublishOutcome {
    let locations: Vec<ImportedAssetLocation> = imports::load_imported_locations(root)
        .into_iter()
        .filter(|location| location.library == published.manifest.id)
        .collect();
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
        project_changed: true,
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
    let (fresh, current) =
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
    let files = read_publish_files(root, &current).map_err(PublishFailure::Failed)?;

    let mut transaction = WriteTransaction::new();
    let mut project_changed_during_publish = false;
    let result = (|| -> Result<LibrarySnapshot, String> {
        for (file, bytes) in &files {
            let target = canonical_content.join(file.target.as_path());
            transaction.write_or_replace(&canonical_content, &target, bytes)?;
        }

        let mut indexed =
            scan::scan_local_library(root, &canonical_library, Some(binding.id), contracts)?;
        indexed.diagnostics.retain(|diagnostic| {
            !matches!(
                diagnostic.kind,
                DiagnosticKind::IndexStale | DiagnosticKind::InvalidIndex
            )
        });
        indexed.index_state = kairos_editor_asset_library::IndexState::Fresh;
        let index_path = canonical_library.join(LIBRARY_INDEX_FILE);
        transaction.write_or_replace(
            &canonical_library,
            &index_path,
            indexed.to_index().serialize().as_bytes(),
        )?;
        let released =
            scan::scan_local_library(root, &canonical_library, Some(binding.id), contracts)?;
        if released.index_state != kairos_editor_asset_library::IndexState::Fresh {
            return Err(String::from(
                "the library index written by publish did not validate as fresh",
            ));
        }

        // The assets in the project must still be the ones the plan published.
        // Verify before advancing any baseline; otherwise roll everything back.
        match verify_project_unchanged(root, &current, contracts) {
            Ok(()) => {}
            Err(ProjectCheckError::Changed(message)) => {
                project_changed_during_publish = true;
                return Err(message);
            }
            Err(ProjectCheckError::Failed(message)) => return Err(message),
        }
        advance_project_provenance(&mut transaction, root, &current, &released)?;
        Ok(released)
    })();

    let released = match result {
        Ok(released) => released,
        Err(message) => {
            let rollback = transaction.rollback();
            if let Err(rollback) = rollback {
                return Err(PublishFailure::Failed(format!(
                    "{message}; rollback also failed: {rollback}"
                )));
            }
            if project_changed_during_publish {
                // A project change during publish is a plan change, not a
                // generic failure: give the dialog the fresh plan to review.
                if let Ok(plan) = plan_publish_for_guids(
                    root,
                    &fresh,
                    &confirmed.selection,
                    &confirmed.destination,
                    contracts,
                ) {
                    return Err(PublishFailure::PlanChanged {
                        plan: Box::new(plan),
                        snapshot: Box::new(fresh),
                    });
                }
            }
            return Err(PublishFailure::Failed(message));
        }
    };

    Ok(publish_outcome(root, &current, released))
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
    snapshot_from_index(
        base.manifest.clone(),
        LibraryRevision::new("pending-publish"),
        index.clone(),
        contracts,
    )?;
    Ok(index)
}

fn execute_publish_git(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &PublishPlan,
    contracts: &AssetTypeRegistry,
    message: &str,
    git: Option<&GitCli>,
) -> Result<PublishOutcome, PublishFailure> {
    let Some(git) = git else {
        return Err(PublishFailure::Failed(String::from(
            "Git was not found; install Git, add it to PATH, or set KAIROS_GIT to the git executable",
        )));
    };
    let branch = writable_git_branch(binding, Some(git))
        .map_err(PublishFailure::Failed)?
        .ok_or_else(|| {
            PublishFailure::Failed(String::from(
                "publishing to a Git Asset Library requires a branch binding",
            ))
        })?;
    let (fresh, current) =
        verified_publish_plan(root, binding, snapshot, confirmed, contracts, Some(git))?;
    let files = read_publish_files(root, &current).map_err(PublishFailure::Failed)?;
    match verify_project_unchanged(root, &current, contracts) {
        Ok(()) => {}
        Err(ProjectCheckError::Changed(_)) => {
            let plan = plan_publish_for_guids(
                root,
                &fresh,
                &confirmed.selection,
                &confirmed.destination,
                contracts,
            )
            .map_err(PublishFailure::Failed)?;
            return Err(PublishFailure::PlanChanged {
                plan: Box::new(plan),
                snapshot: Box::new(fresh),
            });
        }
        Err(ProjectCheckError::Failed(message)) => return Err(PublishFailure::Failed(message)),
    }
    let facts = publish_facts(root, contracts).map_err(PublishFailure::Failed)?;
    let written: BTreeMap<LibraryPath, Vec<u8>> = files
        .iter()
        .map(|(file, bytes)| (file.target.clone(), bytes.clone()))
        .collect();
    let index = build_git_publish_index(&fresh, &current, &facts, &written, contracts)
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

    git::push_publish_commit(root, binding.id, &branch, &commit, git).map_err(|error| {
        PublishFailure::Failed(format!("the library commit was not published: {error}"))
    })?;
    if let Err(error) = git::save_cached_snapshot(&git::cache_dir(root, binding.id), &released) {
        kairos_log::warn!(
            target: "kairos_editor",
            "asset libraries: cannot cache the published Git snapshot: {error}"
        );
    }
    let mut transaction = WriteTransaction::new();
    if let Err(error) = advance_project_provenance(&mut transaction, root, &current, &released) {
        let rollback = transaction.rollback();
        let suffix = match rollback {
            Ok(()) => String::new(),
            Err(rollback) => format!("; rollback also failed: {rollback}"),
        };
        return Err(PublishFailure::Failed(format!(
            "the library commit {commit} was pushed, but updating project .meta records failed: \
             {error}{suffix}"
        )));
    }
    Ok(publish_outcome(root, &current, released))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_library::contracts::builtin_contracts;
    use crate::asset_library::imports::tests::Fixture;
    use kairos_editor_asset_library::{
        LIBRARY_INDEX_FILE, LIBRARY_MANIFEST_FILE, LibraryId, PublishDisposition,
    };
    use kairos_engine::asset::project::AssetCatalog;
    use std::path::PathBuf;
    use std::process::Command;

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
