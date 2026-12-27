//! Publish planning and execution for local Asset Libraries (M4, §7).
//!
//! The planner collects project facts (digests, dependency edges and source
//! families) and delegates closure/path/collision rules to the pure domain
//! planner. Execution rescans the target library first, recomputes the plan,
//! stages every byte into a rollback journal, writes the stripped library
//! copies, regenerates `kairos.library.index` from what was actually written,
//! and only then advances the project `.meta` provenance to the new baseline.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use kairos_editor_asset_library::{
    AssetGuid, AssetTypeRegistry, FileDigest, ImportDestination, ImportFileRole, LibraryBinding,
    LibraryPath, LibrarySnapshot, LibrarySource, PublishAssetFacts, PublishFamilyFacts,
    PublishPlan, PublishProjectFacts, SourceFamilyDigest, plan_publish,
};
use kairos_editor_core::project::RelPath;
use kairos_editor_core::{ImportedAssetLocation, PublishFailure, PublishOutcome};
use kairos_engine::asset::meta::AssetMetaMinimal;
use kairos_engine::asset::project::{AssetCatalog, LibraryProvenance, project_record_path};

use super::imports;
use super::provenance;
use super::scan;
use super::write::WriteTransaction;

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

/// Executes a reviewed publish plan against its local library.
pub(crate) fn execute_publish(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    confirmed: &PublishPlan,
    contracts: &AssetTypeRegistry,
) -> Result<PublishOutcome, PublishFailure> {
    if binding.id != snapshot.manifest.id || confirmed.library != snapshot.manifest.id {
        return Err(PublishFailure::Failed(format!(
            "the publish plan belongs to library {}, not the binding's {}",
            confirmed.library, binding.id
        )));
    }
    let LibrarySource::Local { path: library_path } = &binding.source else {
        return Err(PublishFailure::Failed(String::from(
            "Publishing is only available for local Asset Libraries in M4; Git publishing is a later milestone",
        )));
    };
    let library_root = if library_path.is_absolute() {
        library_path.clone()
    } else {
        root.join(library_path)
    };
    let fresh = scan::scan_local_library(root, &library_root, Some(binding.id), contracts)
        .map_err(PublishFailure::Failed)?;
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

    let mut transaction = WriteTransaction::new();
    let mut project_changed_during_publish = false;
    let result = (|| -> Result<LibrarySnapshot, String> {
        for file in &current.files {
            let source = root.join(file.project_path.as_path());
            let mut bytes = fs::read(&source).map_err(|error| {
                format!("cannot read project file {}: {error}", source.display())
            })?;
            if matches!(file.role, ImportFileRole::Meta | ImportFileRole::SourceMeta) {
                bytes = provenance::without_library_provenance(&bytes)
                    .map_err(|error| format!("{}: {error}", file.project_path))?;
            }
            let target = canonical_content.join(file.target.as_path());
            transaction.write_or_replace(&canonical_content, &target, &bytes)?;
        }

        let mut indexed =
            scan::scan_local_library(root, &canonical_library, Some(binding.id), contracts)?;
        indexed.diagnostics.retain(|diagnostic| {
            !matches!(
                diagnostic.kind,
                kairos_editor_asset_library::DiagnosticKind::IndexStale
                    | kairos_editor_asset_library::DiagnosticKind::InvalidIndex
            )
        });
        indexed.index_state = kairos_editor_asset_library::IndexState::Fresh;
        let index_path = canonical_library.join(kairos_editor_asset_library::LIBRARY_INDEX_FILE);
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
        let catalog = AssetCatalog::load(root)
            .map_err(|error| format!("cannot read the project asset catalog: {error}"))?;
        for entry in &current.entries {
            let path = imports::project_relative_path(
                root,
                catalog
                    .get(entry.guid)
                    .ok_or_else(|| {
                        format!("project asset {} disappeared during publish", entry.guid)
                    })?
                    .path
                    .as_path(),
            )?;
            if path != entry.project_path {
                project_changed_during_publish = true;
                return Err(format!(
                    "project asset {} moved during publish; nothing was advanced",
                    entry.guid
                ));
            }
            let asset = catalog.get(entry.guid).ok_or_else(|| {
                format!("project asset {} disappeared during publish", entry.guid)
            })?;
            let digest = imports::local_entry_digest(root, asset, contracts)?;
            if digest != entry.digest {
                project_changed_during_publish = true;
                return Err(format!(
                    "project asset {} changed during publish; nothing was published",
                    entry.guid
                ));
            }
        }

        for entry in &current.entries {
            let meta_path = root.join(entry.project_path.with_suffix(".meta").as_path());
            let bytes = fs::read(&meta_path)
                .map_err(|error| format!("cannot read {}: {error}", meta_path.display()))?;
            let library_provenance = LibraryProvenance {
                library: released.manifest.id.to_string(),
                library_name: released.manifest.name.clone(),
                entry: entry.guid,
                base: entry.digest.to_string(),
                revision: released.revision.as_str().to_owned(),
                source_base: entry.source_family.map(|digest| digest.to_string()),
            };
            let updated = provenance::with_library_provenance(&bytes, &library_provenance)
                .map_err(|error| format!("{}: {error}", entry.project_path))?;
            transaction.replace_existing(&meta_path, &updated)?;
        }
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

    let locations: Vec<ImportedAssetLocation> = imports::load_imported_locations(root)
        .into_iter()
        .filter(|location| location.library == released.manifest.id)
        .collect();
    Ok(PublishOutcome {
        library: released.manifest.id,
        library_name: released.manifest.name.clone(),
        revision: released.revision.as_str().to_owned(),
        added: current.new_count(),
        updated: current.update_count(),
        unchanged: current.unchanged_count(),
        files_written: current.files.len(),
        snapshot: Box::new(released),
        locations,
        project_changed: true,
    })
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
}
