//! Asset metadata: the single `.meta` sidecar for a file.
//!
//! One sidecar carries both layers, each under its own field:
//!
//! - `project`: durable project facts — asset identity (GUID and stable asset
//!   type), the source import ledger, and the project schema version. See
//!   [`crate::project`].
//! - `asset`: the [`AssetAction`] that says which loader or processor handles
//!   the file and with what settings.
//!
//! Every asset file may have a sidecar beside it — `foo` → `foo.meta`, see
//! [`get_meta_path`](crate::io::get_meta_path) — carrying an
//! [`AssetMeta`]. The sidecar records an [`AssetAction`]:
//!
//! - `Load { loader, settings }`: the named loader reads the file.
//! - `Process { processor, settings }`: a processor transforms it first.
//! - `Ignore`: the asset is skipped.
//!
//! The loader is named by its fully-qualified `std::any::type_name`, because
//! kairos dropped the `TypePath` bound from `Asset` (see
//! [`AssetLoader::loader_name`]).
//!
//! Sidecars are **RON**: [`AssetAction`] is a tagged enum, which RON expresses
//! natively where TOML would need a workaround (ADR 0002). The per-asset-type
//! TOML wrappers of the legacy stack are retired in favour of this one format.
//!
//! `Load` and `Ignore` drive the load pipeline; `Process` is resolved by the
//! processor through the [`Process`] trait family (the processor body itself is
//! a later slice). The project layer reads the `project` field without knowing
//! the loader's settings type, and the loader reads the `asset` field; neither
//! has to own the other's facts.

use core::any::Any;
use std::sync::Arc;

use futures_lite::AsyncReadExt;
use kairos_collections::FixedHashSet as HashSet;
use kairos_tasks::ConditionalSendFuture;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::asset::{Asset, VisitAssetDependencies};
use crate::id::UntypedAssetId;
use crate::io::{AssetReaderError, Reader, Writer};
use crate::loader::{AssetLoader, LoadContext};
use crate::path::AssetPath;
use crate::processor::{Process, ProcessContext, ProcessError};
use crate::project::ProjectRecord;

/// The `.meta` sidecar file family.
///
/// It is a family with a declaration but no asset value: a sidecar is owned by
/// the file beside it, so the editor hides it and moves it with its owner
/// ([`kairos_file_family::FileFamilyRole::Companion`]).
pub struct MetaSidecar;

#[kairos_file_family::file_family(
    id = "companion",
    extensions = ["meta"],
    search_aliases = [],
    icon = "",
    thumbnail = false,
    delete_confirm = true,
    open = system_default,
    create = &[],
    role = companion
)]
impl kairos_file_family::FileFamily for MetaSidecar {}

/// The version of the `.meta` format. Bump it on any breaking change to the
/// sidecar layout or its hashing.
pub const META_FORMAT_VERSION: &str = "1.0";

/// A mutation applied to a loaded [`AssetMetaDyn`], used to override a
/// loader's settings without rewriting the sidecar.
pub type MetaTransform = Box<dyn Fn(&mut dyn AssetMetaDyn) + Send + Sync>;

/// A content hash, as recorded by the (deferred) asset processor.
pub type AssetHash = [u8; 32];

/// Hashes an asset's bytes folded with its `.meta` bytes.
///
/// This is the [`ProcessedInfo::hash`] the processor records: a change to either
/// the asset bytes or the sidecar produces a different hash, which is what lets
/// the processor skip an unchanged asset.
///
/// Changing the hashing logic here is a **breaking change** that requires a
/// [`META_FORMAT_VERSION`] bump.
#[allow(dead_code)] // consumed by the AssetProcessor (S5)
pub(crate) async fn get_asset_hash(
    meta_bytes: &[u8],
    asset_reader: &mut impl Reader,
) -> Result<AssetHash, AssetReaderError> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(meta_bytes);
    let mut buffer = [0; blake3::CHUNK_LEN];
    loop {
        let bytes_read = asset_reader.read(&mut buffer).await?;
        hasher.update(&buffer[..bytes_read]);
        if bytes_read == 0 {
            // EOF: the asset bytes are fully consumed.
            break;
        }
    }
    Ok(*hasher.finalize().as_bytes())
}

/// Folds an asset's own hash with the `full_hash` of each process dependency.
///
/// This is the [`ProcessedInfo::full_hash`]: an asset's `full_hash` changes when
/// the asset changes *or* when any dependency it was processed against changes,
/// which is what lets a dependent processor skip work it has already done.
///
/// The dependency hashes are folded in iteration order, so the caller must
/// supply a deterministic order (for example, sorted by path) for the result to
/// be stable across runs.
///
/// Changing the folding logic here is a **breaking change** that requires a
/// [`META_FORMAT_VERSION`] bump.
#[allow(dead_code)] // consumed by the AssetProcessor (S5)
pub(crate) fn get_full_asset_hash(
    asset_hash: AssetHash,
    dependency_hashes: impl Iterator<Item = AssetHash>,
) -> AssetHash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&asset_hash);
    for hash in dependency_hashes {
        hasher.update(&hash);
    }
    *hasher.finalize().as_bytes()
}

/// Marker for the settings types a loader, processor, or saver accepts.
///
/// Any `Send + Sync + 'static` type is settings, so implementors write nothing.
/// The trait exists to name that bound and to allow downcasting through
/// [`dyn Settings`](Settings#impl-dyn-Settings).
pub trait Settings: Any + Send + Sync {}
impl<T: Any + Send + Sync> Settings for T {}

impl dyn Settings {
    /// Whether this settings value is of type `S`.
    pub fn is<S: Settings>(&self) -> bool {
        (self as &dyn Any).is::<S>()
    }

    /// Downcasts this settings value to `S`, if it is one.
    pub fn downcast_ref<S: Settings>(&self) -> Option<&S> {
        (self as &dyn Any).downcast_ref::<S>()
    }

    /// Downcasts this settings value to `S` mutably, if it is one.
    pub fn downcast_mut<S: Settings>(&mut self) -> Option<&mut S> {
        (self as &mut dyn Any).downcast_mut::<S>()
    }
}

/// How the asset system should handle one asset file.
///
/// The generic parameters are the loader's and processor's settings types; both
/// are `()` when that action is unused. [`AssetMeta`] projects them off its own
/// `L: AssetLoader` / `P: Process` parameters, as bevy does.
#[derive(Serialize, Deserialize)]
pub enum AssetAction<LoaderSettings, ProcessSettings> {
    /// Load the asset with the named loader and these settings.
    Load {
        /// The loader's [`AssetLoader::loader_name`].
        loader: String,
        /// Settings handed to the loader.
        settings: LoaderSettings,
    },
    /// Process the asset with the named processor and these settings.
    Process {
        /// The processor's name.
        processor: String,
        /// Settings handed to the processor.
        settings: ProcessSettings,
    },
    /// Do not load the asset.
    Ignore,
}

impl<LoaderSettings, ProcessSettings> AssetAction<LoaderSettings, ProcessSettings> {
    /// The loader's name, for [`AssetAction::Load`].
    pub fn loader_name(&self) -> Option<&str> {
        match self {
            AssetAction::Load { loader, .. } => Some(loader),
            _ => None,
        }
    }

    /// The processor's name, for [`AssetAction::Process`].
    pub fn processor_name(&self) -> Option<&str> {
        match self {
            AssetAction::Process { processor, .. } => Some(processor),
            _ => None,
        }
    }

    /// Whether this action is [`AssetAction::Ignore`].
    pub fn is_ignore(&self) -> bool {
        matches!(self, AssetAction::Ignore)
    }
}

/// The full contents of a `.meta` sidecar.
///
/// `L` is the [`AssetLoader`] the sidecar may name and `P` the [`Process`]
/// processor; either may be `()` when that action is unused, which is what
/// `AssetMeta<(), ()>` is for. The settings each action carries come from
/// `L::Settings` / `P::Settings`.
///
/// Serialize it with [`AssetMetaDyn::serialize`] and parse it with
/// [`AssetMeta::deserialize`]. When only the loader or processor name is needed
/// (before its settings type is known), parse
/// [`AssetMetaMinimal`] instead.
#[derive(Serialize, Deserialize)]
pub struct AssetMeta<L: AssetLoader, P: Process> {
    /// The version of the meta format, for migration checks.
    pub meta_format_version: String,
    /// Written by the asset processor after it processes the asset. It should
    /// not appear in hand-authored sidecars.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processed_info: Option<ProcessedInfo>,
    /// Durable project-level facts for the file this sidecar belongs to.
    ///
    /// This is optional because loader-only metadata can exist outside a
    /// project (for example a build cache product). Project assets and sources
    /// always carry this record; it is where their GUID, stable type and import
    /// ledger live. The loader/processing action stays in [`asset`](Self::asset).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectRecord>,
    /// User-authored file tags as full `/`-separated paths.
    ///
    /// Tags are file metadata, not asset identity or loader settings: they sit
    /// beside `project` so a file without an asset record (a source file, a
    /// script, ...) can still carry them. They do not participate in library
    /// `EntryDigest` definitions. Empty keeps older sidecars byte-compatible.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// How this asset should be handled.
    pub asset: AssetAction<L::Settings, P::Settings>,
}

impl<L: AssetLoader, P: Process> AssetMeta<L, P> {
    /// Creates a meta at the current [`META_FORMAT_VERSION`] with no processed
    /// info.
    pub fn new(asset: AssetAction<L::Settings, P::Settings>) -> Self {
        Self {
            meta_format_version: META_FORMAT_VERSION.to_string(),
            processed_info: None,
            project: None,
            tags: Vec::new(),
            asset,
        }
    }

    /// Attaches the file's project-level record to this sidecar.
    pub fn with_project_record(mut self, project: ProjectRecord) -> Self {
        self.project = Some(project);
        self
    }

    /// Attaches this file's tags to the sidecar.
    pub fn with_tags(mut self, tags: Vec<String>) -> Self {
        self.tags = tags;
        self
    }

    /// Deserializes a sidecar from its RON bytes.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, DeserializeMetaError> {
        Ok(ron::de::from_bytes(bytes)?)
    }
}

/// A type-erased [`AssetMeta`], for handling sidecars before the loader and
/// processor types are known.
///
/// `AssetMetaDyn` is also a [`Any`], so a caller can recover the concrete
/// [`AssetMeta`] when it needs the typed settings.
pub trait AssetMetaDyn: Any + Send + Sync {
    /// The loader settings, for an [`AssetAction::Load`].
    fn loader_settings(&self) -> Option<&dyn Settings>;
    /// The loader settings mutably, for an [`AssetAction::Load`].
    fn loader_settings_mut(&mut self) -> Option<&mut dyn Settings>;
    /// The processor settings, for an [`AssetAction::Process`].
    fn process_settings(&self) -> Option<&dyn Settings>;
    /// Serializes this meta as pretty RON.
    fn serialize(&self) -> Vec<u8>;
    /// The processed info, if this meta was written by the processor.
    fn processed_info(&self) -> &Option<ProcessedInfo>;
    /// The processed info mutably.
    fn processed_info_mut(&mut self) -> &mut Option<ProcessedInfo>;
}

impl<L: AssetLoader, P: Process> AssetMetaDyn for AssetMeta<L, P> {
    fn loader_settings(&self) -> Option<&dyn Settings> {
        match &self.asset {
            AssetAction::Load { settings, .. } => Some(settings),
            _ => None,
        }
    }

    fn loader_settings_mut(&mut self) -> Option<&mut dyn Settings> {
        match &mut self.asset {
            AssetAction::Load { settings, .. } => Some(settings),
            _ => None,
        }
    }

    fn process_settings(&self) -> Option<&dyn Settings> {
        match &self.asset {
            AssetAction::Process { settings, .. } => Some(settings),
            _ => None,
        }
    }

    fn serialize(&self) -> Vec<u8> {
        ron::ser::to_string_pretty(
            self,
            // Hard-code \n so the output is stable across platforms.
            ron::ser::PrettyConfig::default().new_line("\n"),
        )
        .expect("AssetMeta is serializable")
        .into_bytes()
    }

    fn processed_info(&self) -> &Option<ProcessedInfo> {
        &self.processed_info
    }

    fn processed_info_mut(&mut self) -> &mut Option<ProcessedInfo> {
        &mut self.processed_info
    }
}

/// A leaner [`AssetMeta`] that can be parsed before the loader's settings type
/// is known.
#[derive(Serialize, Deserialize)]
pub struct AssetMetaMinimal {
    /// The project-level record, when this file has one.
    ///
    /// Readable without knowing the loader's settings type, which is what lets
    /// one scan build the project catalog from the same `.meta` files the
    /// asset server reads.
    #[serde(default)]
    pub project: Option<ProjectRecord>,
    /// The file's Tag paths. It is readable even when there is no project
    /// record, which is what lets arbitrary files participate in tag search.
    #[serde(default)]
    pub tags: Vec<String>,
    /// How the asset should be handled, without settings.
    ///
    /// `None` denotes a metadata-only sidecar (for example a `.rs` file the
    /// editor tagged): its presence must not turn the asset into an ignored
    /// asset. The asset server then follows the same path as for a file with
    /// no sidecar at all.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_direct_asset_action",
        serialize_with = "serialize_direct_asset_action"
    )]
    pub asset: Option<AssetActionMinimal>,
}

fn deserialize_direct_asset_action<'de, D>(
    deserializer: D,
) -> Result<Option<AssetActionMinimal>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    AssetActionMinimal::deserialize(deserializer).map(Some)
}

fn serialize_direct_asset_action<S>(
    value: &Option<AssetActionMinimal>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match value {
        Some(action) => action.serialize(serializer),
        None => serializer.serialize_none(),
    }
}

impl AssetMetaMinimal {
    /// Deserializes a minimal sidecar from its RON bytes.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, DeserializeMetaError> {
        ron::de::from_bytes(bytes)
            .map_err(|error| DeserializeMetaError::DeserializeMinimal(Arc::new(error)))
    }
}

/// A settings-less [`AssetAction`], for discovering which loader or processor
/// handles an asset.
#[derive(Serialize, Deserialize)]
pub enum AssetActionMinimal {
    /// The asset is loaded by the named loader.
    Load {
        /// The loader's [`AssetLoader::loader_name`].
        loader: String,
    },
    /// The asset is processed by the named processor.
    Process {
        /// The processor's name.
        processor: String,
    },
    /// The asset is ignored.
    Ignore,
}

/// Information written by the asset processor about a processed asset.
#[derive(Serialize, Deserialize, Default, Debug, Clone)]
pub struct ProcessedInfo {
    /// Hash of the asset bytes and the asset's `.meta`.
    pub hash: AssetHash,
    /// Hash of the asset bytes, the `.meta`, and the `full_hash` of every
    /// process dependency.
    pub full_hash: AssetHash,
    /// The process dependencies used to produce this asset.
    pub process_dependencies: Vec<ProcessDependencyInfo>,
}

/// One dependency used to process an asset.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ProcessDependencyInfo {
    /// The dependency's `full_hash`.
    pub full_hash: AssetHash,
    /// The dependency's path.
    pub path: AssetPath<'static>,
}

/// A leaner [`ProcessedInfo`] that can be read on its own.
#[derive(Serialize, Deserialize)]
pub struct ProcessedInfoMinimal {
    /// The processed info, if present.
    pub processed_info: Option<ProcessedInfo>,
}

impl ProcessedInfoMinimal {
    /// Deserializes a lean processed-info sidecar from its RON bytes.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, DeserializeMetaError> {
        ron::de::from_bytes(bytes)
            .map_err(|error| DeserializeMetaError::DeserializeMinimal(Arc::new(error)))
    }
}

/// Whether, and for which paths, an asset's `.meta` sidecar is consulted.
///
/// Defaults to [`Always`](AssetMetaCheck::Always): read the sidecar when one
/// exists and fall back to the loader's default meta when it does not.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum AssetMetaCheck {
    /// Always look for a sidecar.
    #[default]
    Always,
    /// Only look for a sidecar at the listed paths.
    Paths(HashSet<AssetPath<'static>>),
    /// Never look for a sidecar; always use the loader's default meta.
    Never,
}

/// An error from parsing a `.meta` sidecar.
///
/// The RON errors are wrapped in an [`Arc`] so this error can be cloned (and so
/// [`AssetLoadError`](crate::AssetLoadError) can be, matching `bevy_asset`).
#[derive(Error, Debug, Clone)]
#[non_exhaustive]
pub enum DeserializeMetaError {
    /// The typed meta could not be deserialized.
    #[error("Failed to deserialize asset meta: {0:?}")]
    DeserializeSettings(Arc<ron::error::SpannedError>),
    /// The minimal meta could not be deserialized.
    #[error("Failed to deserialize minimal asset meta: {0:?}")]
    DeserializeMinimal(Arc<ron::error::SpannedError>),
}

impl From<ron::error::SpannedError> for DeserializeMetaError {
    fn from(error: ron::error::SpannedError) -> Self {
        Self::DeserializeSettings(Arc::new(error))
    }
}

/// Applies `settings` to the loader settings inside `meta`, if their types
/// match.
///
/// A type mismatch is a configuration error — the [`MetaTransform`] was aimed
/// at a different loader — so it is silently skipped rather than panicking.
pub fn meta_transform_settings<S: Settings>(
    meta: &mut dyn AssetMetaDyn,
    settings: &(impl Fn(&mut S) + Send + Sync + 'static),
) {
    if let Some(loader_settings) = meta.loader_settings_mut()
        && let Some(loader_settings) = loader_settings.downcast_mut::<S>()
    {
        settings(loader_settings);
    }
}

/// Builds a [`MetaTransform`] that applies `settings` to a loader's settings.
pub fn loader_settings_meta_transform<S: Settings>(
    settings: impl Fn(&mut S) + Send + Sync + 'static,
) -> MetaTransform {
    Box::new(move |meta| meta_transform_settings(meta, &settings))
}

// The unit type is the "no loader" / "no processor" placeholder the meta format
// needs, so `AssetMeta<(), ()>` and its one-sided forms are expressible. The
// impls should never be called: bevy does the same. Its `FileFamily` impl is
// the `internal` (empty) declaration in `kairos_file_family`: the orphan rule
// puts that impl in the trait's crate because both the trait and `()` are
// foreign here.

impl Asset for () {}

impl VisitAssetDependencies for () {
    fn visit_dependencies(&self, _visit: &mut impl FnMut(UntypedAssetId)) {
        unreachable!("the unit asset has no dependencies")
    }
}

/// The `()` loader should never be called. This implementation exists to make the
/// meta format nicer to work with.
impl AssetLoader for () {
    type Asset = ();
    type Settings = ();
    type Error = std::io::Error;

    fn load(
        &self,
        _reader: &mut dyn Reader,
        _settings: &Self::Settings,
        _load_context: &mut LoadContext,
    ) -> impl ConditionalSendFuture<Output = Result<Self::Asset, Self::Error>> {
        async { unreachable!("the unit loader has no formats") }
    }

    fn extensions(&self) -> &[&str] {
        unreachable!("the unit loader has no formats")
    }
}

/// The `()` processor should never be called. This implementation exists to make
/// the meta format nicer to work with.
impl Process for () {
    type Settings = ();
    type OutputLoader = ();

    fn process(
        &self,
        _context: &mut ProcessContext,
        _settings: &Self::Settings,
        _writer: &mut Writer,
    ) -> impl ConditionalSendFuture<Output = Result<(), ProcessError>> {
        async { unreachable!("the unit processor has no action") }
    }
}
