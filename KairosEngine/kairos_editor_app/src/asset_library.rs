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
pub(crate) mod provenance;
pub(crate) mod publish;
pub(crate) mod scan;
pub(crate) mod service;
pub(crate) mod update;
pub(crate) mod write;

pub(crate) use service::AssetLibrariesService;
