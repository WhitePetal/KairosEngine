//! One access interface for an Asset Library's snapshot and content.
//!
//! Local folders and Git bindings differ in where bytes live, but update and
//! publish must see the same snapshot, the same verified file reads and the
//! same "can this target be written" answer. This module is that shared seam:
//! local paths are resolved against the project, Git paths are pinned to the
//! snapshot revision and read through the blobless cache.

use std::fs;
use std::path::Path;

use kairos_editor_asset_library::{
    AssetGuid, AssetTypeRegistry, FileDigest, LibraryBinding, LibraryPath, LibrarySnapshot,
    LibrarySource, SourceFamilyDigest,
};

use kairos_engine::asset::meta::AssetMetaMinimal;
use kairos_engine::asset::project::ProjectRecord;

use super::git::{self, GitCli};
use super::scan;

/// Re-reads a binding and returns a fresh verified metadata snapshot.
pub(crate) fn snapshot(
    root: &Path,
    binding: &LibraryBinding,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<LibrarySnapshot, String> {
    match &binding.source {
        LibrarySource::Local { path } => {
            let library_root = local_library_root(root, path);
            let manifest = scan::read_manifest(&library_root)?;
            if manifest.id != binding.id {
                return Err(format!(
                    "library id mismatch: the binding expects {}, but the manifest names {}",
                    binding.id, manifest.id
                ));
            }
            scan::scan_local_library(root, &library_root, Some(binding.id), contracts)
        }
        LibrarySource::Git { url, reference } => {
            let git = git.ok_or_else(|| {
                String::from(
                    "Git was not found; install Git, add it to PATH, or set KAIROS_GIT to the git \
                     executable",
                )
            })?;
            let cache = git::cache_dir(root, binding.id);
            git::fetch_snapshot_at(
                &cache,
                Some(binding.id),
                url,
                reference.as_deref(),
                contracts,
                git,
            )
            .map_err(|error| error.message().to_owned())
        }
    }
}

/// Reads one library file and checks its exact-byte digest against the
/// snapshot. Local content comes from the folder; Git content is fetched at
/// the snapshot's pinned commit and cached by digest.
pub(crate) fn read_file(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    path: &LibraryPath,
    git: Option<&GitCli>,
) -> Result<Vec<u8>, String> {
    read_verified_file(root, binding, snapshot, path, git).map(|(bytes, _)| bytes)
}

fn read_verified_file(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    path: &LibraryPath,
    git: Option<&GitCli>,
) -> Result<(Vec<u8>, FileDigest), String> {
    let file = snapshot
        .file(path)
        .ok_or_else(|| format!("{path} is missing from the library snapshot file table"))?;
    let bytes = match &binding.source {
        LibrarySource::Local { path: library_path } => {
            let content_root = local_library_root(root, library_path)
                .join(snapshot.manifest.content_root.as_path());
            fs::read(content_root.join(path.as_path()))
                .map_err(|error| format!("cannot read library file {path}: {error}"))?
        }
        LibrarySource::Git { .. } => {
            let git = git.ok_or_else(|| {
                String::from(
                    "Git was not found; install Git, add it to PATH, or set KAIROS_GIT to the git \
                     executable",
                )
            })?;
            git::fetch_file(
                root,
                binding.id,
                &snapshot.revision,
                &snapshot.manifest.content_root,
                file,
                git,
            )?
        }
    };
    let actual = FileDigest::from_bytes(&bytes);
    if actual != file.digest {
        return Err(format!(
            "library content for {path} does not match the snapshot digest: expected {}, got {actual}",
            file.digest
        ));
    }
    Ok((bytes, actual))
}

/// Fetch an asset and its sidecar from the same revision. Exact file digests
/// do not prove that the index describes the identity stored in the sidecar.
pub(crate) fn read_entry(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    guid: AssetGuid,
    contracts: &AssetTypeRegistry,
    git: Option<&GitCli>,
) -> Result<(Vec<u8>, Vec<u8>), String> {
    let entry = snapshot
        .entry(guid)
        .ok_or_else(|| format!("missing or ambiguous library entry {guid}"))?;
    let path = &entry.path;
    let meta_path = path.with_suffix(".meta");
    let meta = read_file(root, binding, snapshot, &meta_path, git)?;
    let record = project_record(&meta_path, &meta)?;
    let identity = record
        .asset
        .ok_or_else(|| format!("{meta_path}: missing asset identity"))?;
    if identity.guid != guid || identity.asset_type != entry.asset_type {
        return Err(format!(
            "{meta_path}: identity mismatch with library index, expected {guid} ({}), got {} ({})",
            entry.asset_type, identity.guid, identity.asset_type
        ));
    }
    let (value, digest) = read_verified_file(root, binding, snapshot, path, git)?;
    let contract = contracts
        .get(&entry.asset_type)
        .ok_or_else(|| format!("{path}: no contract for {}", entry.asset_type))?;
    let actual_digest = super::contracts::entry_digest(contract.as_ref(), &value, &meta, digest)
        .map_err(|error| format!("{path}: {error}"))?;
    if entry.digest != Some(actual_digest) {
        return Err(format!(
            "{path}: EntryDigest disagrees with the library index"
        ));
    }
    let mut actual = contract
        .dependencies(&value, &meta)
        .map_err(|error| format!("{path}: {error}"))?;
    let mut expected = entry.dependencies.clone();
    actual.sort();
    expected.sort();
    if actual != expected {
        return Err(format!(
            "{path}: dependencies disagree with the library index"
        ));
    }
    Ok((value, meta))
}

fn project_record(path: &LibraryPath, bytes: &[u8]) -> Result<ProjectRecord, String> {
    let record = AssetMetaMinimal::deserialize(bytes)
        .map_err(|error| format!("{path}: {error}"))?
        .project
        .ok_or_else(|| format!("{path}: missing project record"))?;
    record
        .validate()
        .map_err(|error| format!("{path}: {error}"))?;
    Ok(record)
}

/// The source bytes are verified separately by read_file. Check the ledger
/// against that exact hash and the members the user actually reviewed.
pub(crate) fn verify_source_meta(
    snapshot: &LibrarySnapshot,
    path: &LibraryPath,
    bytes: &[u8],
    expected: SourceFamilyDigest,
) -> Result<(), String> {
    let family = snapshot
        .source_families
        .iter()
        .find(|family| family.digest == expected && family.source.with_suffix(".meta") == *path)
        .ok_or_else(|| format!("{path}: missing source family in library index"))?;
    let source = snapshot
        .file(&family.source)
        .ok_or_else(|| format!("{path}: missing source family file"))?;
    let record = project_record(path, bytes)?;
    if record.asset.is_some() {
        return Err(format!(
            "{path}: source family would install an extra asset identity"
        ));
    }
    let ledger = record
        .import_record
        .ok_or_else(|| format!("{path}: missing source family import record"))?;
    let mut members = Vec::with_capacity(ledger.entries.len());
    for member in &ledger.entries {
        if !snapshot.entry(member.guid).is_some_and(|entry| {
            entry.asset_type.as_str() == member.kind.as_str()
                && entry.source_family == Some(expected)
        }) {
            return Err(format!(
                "{path}: source family member {} has a conflicting identity or type",
                member.guid
            ));
        }
        members.push(member.guid);
    }
    members.sort();
    let mut indexed = family.members.clone();
    indexed.sort();
    if members != indexed || SourceFamilyDigest::v1(&source.digest, &ledger) != expected {
        return Err(format!(
            "{path}: source family disagrees with the library index"
        ));
    }
    Ok(())
}

/// Reads a library file only when its bytes are already local and verified.
///
/// Update planning tries this first for the loader-kind comparison. A local
/// folder can always be read; a Git blob is used when an import/update already
/// cached it, and the caller may fall back to fetching just the entry's
/// `.meta` blob when only that comparison needs it.
pub(crate) fn cached_file(
    root: &Path,
    binding: &LibraryBinding,
    snapshot: &LibrarySnapshot,
    path: &LibraryPath,
) -> Option<Vec<u8>> {
    let file = snapshot.file(path)?;
    let bytes = match &binding.source {
        LibrarySource::Local { path: library_path } => {
            let content_root = local_library_root(root, library_path)
                .join(snapshot.manifest.content_root.as_path());
            fs::read(content_root.join(path.as_path())).ok()?
        }
        LibrarySource::Git { .. } => git::load_cached_blob(root, file)?,
    };
    (FileDigest::from_bytes(&bytes) == file.digest).then_some(bytes)
}

/// Resolves the branch a Git binding may publish to.
///
/// `Ok(Some(branch))` means the binding names a branch (or the remote default
/// branch) and the editor may create a commit on it. `Ok(None)` means the
/// binding is pinned to a tag or commit and is read-only for publishing.
pub(crate) fn writable_git_branch(
    binding: &LibraryBinding,
    git: Option<&GitCli>,
) -> Result<Option<String>, String> {
    let LibrarySource::Git { url, reference } = &binding.source else {
        return Err(String::from("this Asset Library is not a Git library"));
    };
    let git = git.ok_or_else(|| {
        String::from(
            "Git was not found; install Git, add it to PATH, or set KAIROS_GIT to the git executable",
        )
    })?;
    git::writable_branch(git, url, reference.as_deref())
}

/// Absolute root of a local library's binding.
pub(crate) fn local_library_root(root: &Path, path: &Path) -> std::path::PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    }
}
