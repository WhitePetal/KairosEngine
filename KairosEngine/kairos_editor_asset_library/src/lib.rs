//! Asset Libraries: the editor-only domain.
//!
//! An **Asset Library** is an external directory (or a Git snapshot of one)
//! with a `kairos.library.toml` manifest. It is a read-only source for
//! discovery, search and import — never a runtime asset source. This crate
//! holds the pure vocabulary of that domain, its versioned digests and the
//! deterministic rules that later plans are built from:
//!
//! * [`manifest`] — the library identity (`LibraryId`), the manifest and the
//!   content-root path rules;
//! * [`digest`] — the frozen EntryDigest v1 and SourceFamilyDigest inputs;
//! * [`index`] — the metadata snapshot/index, its diagnostics and the
//!   `kairos.library.index` RON format;
//! * [`contracts`] — the editor-side per-`AssetTypeId` dependency contract and
//!   its registry (unknown dependency kinds fail closed);
//! * [`decisions`] — the pure import-collision matrix and the three-way
//!   update state machine.
//!
//! Everything here is data and pure computation: no file system, no threads,
//! no egui. Reading and writing live in `kairos_editor_app::asset_library`;
//! `kairos_asset` supplies the durable project record that carries the
//! imported asset's Library provenance in its own `.meta`.

#![forbid(unsafe_code)]

pub mod binding;
pub mod contracts;
pub mod decisions;
pub mod digest;
pub mod import;
pub mod index;
pub mod manifest;
pub mod publish;
pub mod remote;
pub mod update;

pub use binding::{
    BINDINGS_VERSION, BindingConflict, BindingScope, BindingsError, BindingsFile,
    LOCAL_BINDINGS_FILE, LibraryBinding, LibrarySource, MergedBindings, SHARED_BINDINGS_FILE,
    merge_bindings, validate_git_reference, validate_git_url,
};
pub use contracts::{AssetTypeContract, AssetTypeRegistry, ContractError, DependencySpec};
pub use decisions::{
    ImportCollision, LocalAssetFacts, UpdateVerdict, classify_import, classify_update,
};
pub use digest::{ContentDigest, DigestParseError, EntryDigest, FileDigest, SourceFamilyDigest};
pub use import::{
    ImportBlocker, ImportChoice, ImportConflict, ImportDestination, ImportDisposition,
    ImportEntryPlan, ImportFilePlan, ImportFileRole, ImportMode, ImportPlan, ImportRole,
    LibraryOrigin, ProjectAssetFacts, ProjectImportFacts, plan_import, plan_import_with_mode,
    plan_reimport,
};
pub use index::{
    DiagnosticKind, IndexError, IndexState, LIBRARY_INDEX_FORMAT_VERSION, LibraryDiagnostic,
    LibraryEntry, LibraryFile, LibraryIndex, LibraryRevision, LibrarySnapshot, SnapshotData,
    SourceFamily,
};
/// The durable project-asset identity shared by snapshots and plans.
pub use kairos_asset::import::AssetGuid;
pub use manifest::{
    LIBRARY_INDEX_FILE, LIBRARY_MANIFEST_FILE, LIBRARY_MANIFEST_VERSION, LibraryId,
    LibraryManifest, ManifestError,
};
pub use manifest::{LibraryPath, LibraryPathError};
pub use publish::{
    PublishAssetFacts, PublishBlocker, PublishDisposition, PublishEntryPlan, PublishFamilyFacts,
    PublishFilePlan, PublishOrigin, PublishPlan, PublishProjectFacts, default_publish_message,
    plan_publish,
};
pub use remote::snapshot_from_index;
pub use update::{
    UpdateAction, UpdateAssetFacts, UpdateBlocker, UpdateChoice, UpdateEntryPlan, UpdateFilePlan,
    UpdateLocalFiles, UpdatePlan, UpdateScope, UpdateWorkSummary, advanced_origin,
    plan_scoped_update, plan_update,
};
