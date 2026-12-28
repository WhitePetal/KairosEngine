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
    AssetTypeRegistry, FileDigest, LibraryBinding, LibraryPath, LibrarySnapshot, LibrarySource,
};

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
    Ok(bytes)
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
