//! Asset Libraries host side: everything that touches the file system.
//!
//! The domain (types, digests, collision matrix) lives in
//! `kairos_editor_asset_library`; the state slice lives in
//! `kairos_editor_core::asset_libraries`. This module is the seam between
//! them: binding-file reads/writes, the tolerant local-folder scan, the
//! editor-side type contracts, and the background service that answers the
//! reducer's effects.
//!
//! M1 supports **local folders only**. Git sources are already representable
//! in the binding format but stay failed/untouched until M5.

pub(crate) mod bindings;
pub(crate) mod contracts;
pub(crate) mod scan;
pub(crate) mod service;

pub(crate) use service::AssetLibrariesService;
