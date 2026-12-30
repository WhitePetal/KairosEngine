//! The remote commit cannot be rolled back with the project write batch.
//! Keep a small receipt outside the disposable Git cache until every reviewed
//! origin is installed. Recovery never creates a commit or pushes anything.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use kairos_editor_asset_library::{
    AssetTypeRegistry, FileDigest, LibraryBinding, LibraryId, LibrarySnapshot, PublishEntryPlan,
    PublishPlan,
};
use kairos_editor_core::ImportedAssetLocation;
use kairos_engine::asset::project::{LibraryProvenance, ProjectRecords, project_record_path};
use serde::{Deserialize, Serialize};

use super::{access, git::GitCli, imports, provenance, write::WriteBatch};

#[derive(Serialize, Deserialize)]
struct Change {
    asset_type: String,
    previous: Option<LibraryProvenance>,
    published: LibraryProvenance,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Receipt {
    library: LibraryId,
    revision: String,
    base_revision: String,
    confirmed: bool,
    changes: Vec<Change>,
}

pub(super) fn published_origin(
    entry: &PublishEntryPlan,
    snapshot: &LibrarySnapshot,
) -> LibraryProvenance {
    LibraryProvenance {
        library: snapshot.manifest.id.to_string(),
        library_name: snapshot.manifest.name.clone(),
        entry: entry.guid,
        base: entry.digest.to_string(),
        revision: snapshot.revision.as_str().to_owned(),
        source_base: entry.source_family.map(|digest| digest.to_string()),
    }
}

fn path(root: &Path, library: LibraryId) -> PathBuf {
    root.join("Library/asset_libraries/publish")
        .join(format!("{library}.ron"))
}

/// Serialize the push and the receipt lifecycle across editor instances.
/// A process exit releases this lock without removing the receipt.
pub(super) fn lock(root: &Path, library: LibraryId) -> Result<super::ProjectFileLock, String> {
    let file = path(root, library).with_extension("lock");
    fs::create_dir_all(file.parent().unwrap()).map_err(|e| e.to_string())?;
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&file)
        .map_err(|e| format!("cannot open {}: {e}", file.display()))?;
    lock.try_lock()
        .map_err(|e| format!("another publish or recovery may be running for {library}: {e}"))?;
    Ok(super::ProjectFileLock(lock))
}

fn read(root: &Path, library: LibraryId) -> Result<Option<Receipt>, String> {
    let file = path(root, library);
    let bytes = match fs::read(&file) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("cannot read {}: {error}", file.display())),
    };
    let receipt: Receipt =
        ron::de::from_bytes(&bytes).map_err(|e| format!("invalid {}: {e}", file.display()))?;
    let mut guids = BTreeSet::new();
    if receipt.library != library
        || receipt.revision.is_empty()
        || receipt.changes.iter().any(|change| {
            let origin = &change.published;
            !guids.insert(origin.entry)
                || origin
                    .base
                    .parse::<kairos_editor_asset_library::EntryDigest>()
                    .is_err()
                || origin.source_base.as_ref().is_some_and(|base| {
                    base.parse::<kairos_editor_asset_library::SourceFamilyDigest>()
                        .is_err()
                })
                || change.previous.as_ref().is_some_and(|previous| {
                    previous.entry != origin.entry
                        || previous.library.parse::<LibraryId>().ok() != Some(library)
                })
                || origin.library != library.to_string()
                || change.published.revision != receipt.revision
        })
    {
        return Err(format!("inconsistent publish receipt {}", file.display()));
    }
    Ok(Some(receipt))
}

pub(super) fn pending(root: &Path, library: LibraryId) -> Result<Option<String>, String> {
    Ok(read(root, library)?.map(|r| r.revision))
}

impl Receipt {
    pub(super) fn prepare(
        root: &Path,
        plan: &PublishPlan,
        snapshot: &LibrarySnapshot,
    ) -> Result<Self, String> {
        let receipt = Self {
            library: snapshot.manifest.id,
            revision: snapshot.revision.as_str().to_owned(),
            base_revision: plan.revision.as_str().to_owned(),
            confirmed: false,
            changes: plan
                .entries
                .iter()
                .filter(|e| e.origin.writes_project())
                .map(|e| Change {
                    asset_type: e.asset_type.as_str().to_owned(),
                    previous: e.origin.previous().cloned(),
                    published: published_origin(e, snapshot),
                })
                .collect(),
        };
        receipt.save(root, None)?;
        Ok(receipt)
    }

    fn save(&self, root: &Path, expected: Option<FileDigest>) -> Result<(), String> {
        let mut batch = WriteBatch::new(root)?;
        let text = ron::ser::to_string(self).map_err(|e| e.to_string())?;
        batch.stage(path(root, self.library), expected, text.as_bytes())?;
        batch.commit().map_err(|e| e.to_string())
    }

    pub(super) fn confirm(&mut self, root: &Path) -> Result<(), String> {
        let previous = ron::ser::to_string(self).map_err(|e| e.to_string())?;
        self.confirmed = true;
        self.save(root, Some(FileDigest::from_bytes(previous.as_bytes())))
    }

    pub(super) fn clear(self, root: &Path) -> Result<(), String> {
        let file = path(root, self.library);
        fs::remove_file(&file).map_err(|e| format!("cannot remove {}: {e}", file.display()))
    }
}

/// The expected revision comes from the reviewed UI row, not a mutable cache.
/// Existing local values, paths and tags are preserved. A changed origin
/// requires resolution by the user and leaves the whole batch untouched.
pub(super) fn recover(
    root: &Path,
    binding: &LibraryBinding,
    revision: &str,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<Vec<ImportedAssetLocation>, String> {
    let _guard = lock(root, binding.id)?;
    let Some(mut receipt) = read(root, binding.id)? else {
        return Ok(imports::load_imported_locations(root));
    };
    if receipt.revision != revision {
        return Err(format!(
            "pending publish changed to {}, reopen the project",
            receipt.revision
        ));
    }
    if !receipt.confirmed {
        // A crash between the push and the confirmation write leaves no
        // local proof. Only the actual bound revision can confirm it.
        let fresh = access::snapshot(root, binding, contracts, git)?;
        if fresh.revision.as_str() == receipt.base_revision {
            // The branch is still at the reviewed parent. The interrupted
            // attempt did not advance it, so no local baseline may advance.
            receipt.clear(root)?;
            return Ok(imports::load_imported_locations(root));
        }
        if fresh.revision.as_str() != revision {
            return Err(format!(
                "cannot confirm that {revision} was pushed, the bound revision is {}",
                fresh.revision.as_str()
            ));
        }
        for change in &receipt.changes {
            let origin = &change.published;
            if !fresh.entry(origin.entry).is_some_and(|entry| {
                entry.asset_type.as_str() == change.asset_type
                    && entry.digest.is_some_and(|d| d.to_string() == origin.base)
                    && entry.source_family.map(|d| d.to_string()) == origin.source_base
            }) {
                return Err(format!(
                    "published revision does not match the recorded baseline for {}",
                    origin.entry
                ));
            }
        }
        receipt.confirm(root)?;
    }
    let records = ProjectRecords::load(root).map_err(|e| e.to_string())?;
    let mut batch = WriteBatch::new(root)?;
    for change in &receipt.changes {
        let guid = change.published.entry;
        let asset = records
            .get(guid)
            .filter(|asset| {
                asset.asset_type.as_str() == change.asset_type && !records.is_missing(guid)
            })
            .ok_or_else(|| format!("cannot recover missing or changed project asset {guid}"))?;
        let meta = project_record_path(root.join(&asset.path));
        let bytes = fs::read(&meta).map_err(|e| format!("cannot read {}: {e}", meta.display()))?;
        imports::check_local_record(asset, &bytes)?;
        let digest = FileDigest::from_bytes(&bytes);
        if asset.library.as_ref() == Some(&change.published) {
            batch.watch(meta, digest);
            continue;
        }
        if asset.library != change.previous {
            return Err(format!(
                "{} has a different origin, restore the reviewed origin before retrying",
                asset.path.display()
            ));
        }
        let updated = provenance::with_library_provenance(&bytes, &change.published)?;
        batch.stage(meta, Some(digest), &updated)?;
    }
    batch.commit().map_err(|e| e.to_string())?;
    receipt.clear(root)?;
    Ok(imports::load_imported_locations(root))
}

#[cfg(all(test, unix))]
#[test]
fn a_duplicate_handle_does_not_delay_the_next_recovery() {
    let root = tempfile::tempdir().unwrap();
    let library = LibraryId::new();
    let guard = lock(root.path(), library).unwrap();
    let inherited = guard.0.try_clone().unwrap();
    assert!(lock(root.path(), library).is_err());
    drop(guard);
    let next = lock(root.path(), library).unwrap();
    drop(inherited);
    assert!(lock(root.path(), library).is_err());
    drop(next);
    assert!(lock(root.path(), library).is_ok());
}
