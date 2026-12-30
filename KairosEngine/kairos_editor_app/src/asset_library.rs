//! Asset Libraries host side: everything that touches the file system.
//!
//! The domain (types, digests, collision matrix) lives in
//! `kairos_editor_asset_library`; the state slice lives in
//! `kairos_editor_core::asset_libraries`. This module is the seam between
//! them: binding-file reads/writes, the tolerant local-folder scan, the
//! editor-side type contracts, and the background service that answers the
//! reducer's effects.
//!
//! Local folders are scanned from the working tree. Git repositories are read
//! through a blobless cache repository: refresh fetches only the manifest and
//! index, and content blobs are fetched on demand and digest-verified.

pub(crate) mod access;
pub(crate) mod bindings;
pub(crate) mod contracts;
pub(crate) mod git;
pub(crate) mod imports;
mod initialize;
pub(crate) mod provenance;
pub(crate) mod publish;
pub(crate) mod recovery;
pub(crate) mod scan;
pub(crate) mod service;
pub(crate) mod update;
pub(crate) mod write;

pub(crate) use service::AssetLibrariesService;

/// End the critical section on every return path. On Unix a descriptor
/// temporarily inherited by a concurrently spawned process can keep the lock
/// alive past the owner's close. Unlock before dropping the original handle.
struct ProjectFileLock(std::fs::File);

impl Drop for ProjectFileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}
