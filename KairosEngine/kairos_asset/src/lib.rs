//! The asset core.
//!
//! This crate is a Rust port of `bevy_asset` 0.19.1: the whole asset system —
//! identity, storage, io, loading, registration, and scheduling — lives here,
//! and the engine reaches it through `crate::asset` (a re-export of this crate).
//! See ADR 0005 for the porting strategy and the deviations from the blueprint.
//!
//! The layers are:
//!
//! - Identity and handles: [`AssetIndex`] — a generational slot id, plus
//!   [`AssetIndexAllocator`] to hand them out and recycle them;
//!   [`AssetId`]/[`UntypedAssetId`] — a typed (and type-erased) asset identity;
//!   [`Handle`]/[`UntypedHandle`] — reference-counted borrows backed by
//!   [`StrongHandle`]. Handles are **not** [`Copy`](core::marker::Copy): the
//!   `Arc` inside a strong handle is the reference count, and the last clone to
//!   drop sends a `DropEvent`. [`Asset`]/[`VisitAssetDependencies`] are the
//!   trait bound and dependency visitor every asset participates in.
//! - Storage and events: [`Assets<A>`] — the per-type asset store, with
//!   stores, with [`AssetMut`] for tracked mutation; [`AssetEvent<A>`] — the five-variant
//!   event face (a `Message`); [`AssetChanged`]/[`AsAssetId`] — a filter-only
//!   query that reacts to an asset changing behind a handle-holding component.
//! - Runtime representations: [`AssetView`] associates each handle with a
//!   logical source. [`AssetViews`] holds independent publications indexed by
//!   the source id. [`AssetVersion`] pins one immutable revision for a frame.
//! - Io, paths, and meta: [`AssetPath`]/[`AssetSourceId`] address an asset as
//!   `source://path#label`; [`io::AssetReader`] and [`io::AssetSource`] read its
//!   bytes; [`meta::AssetMeta`] is the RON `.meta` sidecar that names the
//!   loader and its settings. The file source reads the working directory and
//!   the `embedded` source reads bytes baked into the binary through an
//!   in-memory [`io::memory::Dir`], populated by the
//!   [`embedded_asset!`](crate::embedded_asset) macro.
//! - Hot reload: with the `file_watcher` feature (on by default) each watching
//!   [`AssetSource`](io::AssetSource) carries a [`FileWatcher`](io::file::FileWatcher);
//!   [`handle_internal_asset_events`] drains the [`AssetSourceEvent`]s it emits and
//!   turns a source change into a reload (and, for folders, a fresh walk). With
//!   the `embedded_watcher` feature the `embedded` source instead carries an
//!   `EmbeddedWatcher`, which rereads edited source files over the compiled-in
//!   bytes.
//! - Loading: [`AssetLoader`] turns bytes into an asset; [`LoadContext`]
//!   declares dependencies and collects labeled sub-assets, and
//!   [`LoadContext::finish`] folds them into a [`LoadedAsset`]/
//!   [`ErasedLoadedAsset`]. [`AssetServer`] registers loaders and asset types,
//!   tracks each asset's [`LoadState`], and runs loads as tasks on the
//!   `IoTaskPool`; [`handle_internal_asset_events`] inserts the finished values
//!   into their stores. Untyped loads go through [`LoadedUntypedAsset`], and
//!   recursive folder loads through [`LoadedFolder`].
//! - Registration and scheduling: [`install`] records the caller's tracking,
//!   event, and startup stage labels in [`AssetStages`] and builds the
//!   [`AssetServer`] from the [`AssetOptions`] it is given;
//!   [`AssetWorldExt::init_asset`] then
//!   registers a type's store, its `Messages`, and its per-type driver systems,
//!   mounted under the [`AssetTrackingSystems`]/[`AssetEventSystems`] sets.
//!   Callers that hold only a `World` reach the same server and store through
//!   [`DirectAssetAccessExt`].
//!
//! The load state of an asset is queried through the server's accessors, and
//! [`AssetServer::wait_for_asset`] (and its untyped/id variants) suspends until
//! an asset and its dependency tree settle.
//! The processor trait family — [`Process`], [`ProcessContext`],
//! [`LoadTransformAndSave`], [`AssetSaver`], and the rest — lives in
//! `processor`, on top of the hashing,
//! [`ProcessedInfo`](meta::ProcessedInfo) recording, and the in-memory
//! dependency graph that this crate also carries; [`AssetProcessor`] is the
//! background body that drives them. Layout ② wires the app's [`AssetServer`]
//! to it through the gated processed reader, so a load waits for the
//! processor's output instead of reading a half-written file; its write-ahead
//! log ([`ProcessorTransactionLog`] / [`FileTransactionLogFactory`]) makes those
//! writes transactional and recoverable across restarts. This crate does not
//! import `tokio` (ADR 0001).

mod asset;
mod asset_changed;
mod assets;
mod direct_access;
mod event;
mod folder;
mod handle;
mod id;
pub mod import;
mod index;
mod install;
pub mod io;
mod loader;
mod loader_builders;
pub mod meta;
mod path;
mod processor;
pub mod project;
mod server;
mod view;

pub use asset::{Asset, VisitAssetDependencies};
pub use asset_changed::{AsAssetId, AssetChanged};
pub use assets::{AssetMut, Assets, AssetsMutIterator, InvalidGenerationError, LoadedUntypedAsset};
pub use direct_access::DirectAssetAccessExt;
pub use event::{AssetEvent, AssetLoadFailedEvent, UntypedAssetLoadFailedEvent};
pub use folder::LoadedFolder;
pub use handle::{
    ArcMutexValue, AssetHandleProvider, Handle, HandleTemplate, StrongHandle,
    UntypedAssetConversionError, UntypedHandle, asset_value,
};
pub use id::{AssetId, UntypedAssetId, UntypedAssetIdConversionError};
pub use index::{AssetIndex, AssetIndexAllocator};
pub use install::{
    AssetEventSystems, AssetMode, AssetOptions, AssetStages, AssetTrackingSystems, AssetWorldExt,
    install,
};
pub use io::{
    AssetReader, AssetReaderError, AssetSourceEvent, AssetSourceId, AssetWatcher, AssetWriter,
    AssetWriterError, ErasedAssetReader, ErasedAssetWriter, Reader, UnapprovedPathMode, VecReader,
    Writer, get_meta_path,
};
pub use loader::{
    AssetContainer, AssetLoader, ErasedAssetLoader, ErasedLoadedAsset, LoadContext,
    LoadDirectError, LoadedAsset, ReadAssetBytesError,
};
pub use loader_builders::NestedLoadBuilder;
pub use meta::{
    AssetAction, AssetActionMinimal, AssetHash, AssetMeta, AssetMetaCheck, AssetMetaDyn,
    AssetMetaMinimal, DeserializeMetaError, META_FORMAT_VERSION, MetaTransform, Settings,
    loader_settings_meta_transform, meta_transform_settings,
};
pub use path::{AssetPath, ParseAssetPathError};
pub use server::{
    AddAsyncError, AssetLoadError, AssetLoaderError, AssetServer, AssetServerMode,
    DependencyLoadState, LoadBuilder, LoadState, MissingAssetLoaderForExtensionError,
    MissingAssetLoaderForTypeIdError, MissingAssetLoaderForTypeNameError, PathRebaseError,
    RecursiveDependencyLoadState, WaitForAssetError, WriteDefaultMetaError,
    handle_internal_asset_events,
};
// Re-exported so the [`uuid_handle!`](crate::uuid_handle) macro can resolve
// `$crate::uuid::uuid!` from a downstream crate.
pub use processor::{
    AssetProcessor, AssetProcessorData, AssetSaver, AssetTransformer, ErasedAssetSaver,
    ErasedProcessor, FileTransactionLogFactory, GetProcessorError, IdentityAssetTransformer,
    InitializeError, LoadTransformAndSave, LoadTransformAndSaveSettings, LogEntry, LogEntryError,
    MetaTypePathKind, Process, ProcessContext, ProcessError, ProcessResult, ProcessorState,
    ProcessorTransactionLog, ProcessorTransactionLogFactory, Processors, ReadLogError, SavedAsset,
    SetTransactionLogFactoryError, TransformedAsset, ValidateLogError,
};
pub use uuid;
pub use view::{
    AssetRevision, AssetVersion, AssetView, AssetViews, ResidencyPolicy, StaleView, ViewRequest,
};

/// The asset prelude: the types most code needs in scope.
///
/// This is the `kairos_asset` counterpart of `bevy_asset::prelude`. There is no
/// `AssetApp` or `AssetPlugin` here — registration hangs off [`AssetWorldExt`]
/// and [`install`] instead (ADR 0003).
pub mod prelude {
    pub use crate::asset_changed::AssetChanged;

    pub use crate::{
        Asset, AssetEvent, AssetId, AssetMode, AssetServer, AssetView, AssetViews, AssetWorldExt,
        Assets, DirectAssetAccessExt, Handle, ResidencyPolicy, UntypedHandle, asset_value,
    };
}

#[cfg(test)]
mod tests;
