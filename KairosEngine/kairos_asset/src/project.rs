//! The project-asset layer: durable identities, types, references, and the
//! catalog rebuilt from a project's `.meta` records.
//!
//! This layer is deliberately above [`AssetServer`](crate::AssetServer): the
//! server owns loaded values and [`AssetId`](crate::AssetId)s for one run,
//! while a [`ProjectAsset`] is the thing a project refers to across runs,
//! renames, and moves. The two are bridged by a caller that resolves an
//! [`AssetRef`] through an [`AssetCatalog`] and then asks the asset server for
//! the concrete runtime value.
//!
//! The catalog is derived data. Its source of truth is each file's `.meta`
//! sidecar. The `project` field carries an asset's identity and stable type,
//! and — for a source file — its import ledger; the same sidecar's `asset`
//! field carries loader/processor settings. They share a container but not a
//! meaning: identity is durable, while loader settings may change with a
//! runtime representation. A source-only file (for example a composite `.glb`)
//! has no asset identity; neither does a derived product under `Library/`.
//! Files without a project field are not project assets and are never given a
//! guessed identity.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use kairos_editor_paths::{LIBRARY_DIR, TARGET_DIR};

use crate::asset::Asset;
use crate::import::{AssetGuid, ImportRecord};
use crate::meta::AssetMetaMinimal;

/// The suffix of the single metadata sidecar: the file that carries both the
/// project record and its loader/processing action.
pub const PROJECT_RECORD_SUFFIX: &str = ".meta";

/// The current project-record layout version.
pub const PROJECT_RECORD_VERSION: u32 = 1;

/// A stable, persisted identifier for an asset's kind of content.
///
/// This is deliberately not a file extension, an editor file type, or a Rust
/// type name:
///
/// - several file formats can store the same asset type;
/// - a file suffix is display/opening metadata, not identity;
/// - `std::any::type_name` is not a stable on-disk key.
///
/// Asset types register their own string once and keep it stable. The project
/// catalog validates records by this value; runtime loaders remain a separate
/// concern that may produce several representations of one asset.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AssetTypeId(String);

impl AssetTypeId {
    /// Creates a type identifier from its stable name.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The stable name.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AssetTypeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for AssetTypeId {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for AssetTypeId {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

/// A durable reference to a project asset.
///
/// Only the GUID is persisted. The current path is a property of the catalog and
/// never part of a reference: a moved or renamed asset keeps resolving through
/// its GUID, while a missing GUID is an explicit unresolved reference rather
/// than a reason to try another file at the old path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AssetRef(AssetGuid);

impl AssetRef {
    /// Creates a reference to the asset with `guid`.
    pub const fn new(guid: AssetGuid) -> Self {
        Self(guid)
    }

    /// The referenced identity.
    pub const fn guid(self) -> AssetGuid {
        self.0
    }
}

impl From<AssetGuid> for AssetRef {
    fn from(guid: AssetGuid) -> Self {
        Self::new(guid)
    }
}

impl From<AssetRef> for AssetGuid {
    fn from(reference: AssetRef) -> Self {
        reference.0
    }
}

impl fmt::Display for AssetRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for AssetRef {
    type Err = uuid::Error;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse::<AssetGuid>().map(Self)
    }
}

/// Associates a runtime asset type with the project-level content type it is a
/// view of.
///
/// The persisted [`AssetTypeId`] is a stable string; this trait is how a typed
/// load can verify that a durable reference really names the kind the caller is
/// asking for. Several runtime representations (for example an editable
/// material document and a resolved material) may implement this with the same
/// project type: one asset, several views.
///
/// A type that declares a `project_asset` file family gets this impl from
/// `#[file_family(role = project_asset)]` (the family id is the type id unless
/// an explicit `asset_type` overrides it); do not write the literal again by
/// hand. A runtime view that is not itself a file family may still implement
/// the trait directly.
pub trait ProjectAssetType: Asset {
    /// The stable project-asset type this runtime representation belongs to.
    const PROJECT_ASSET_TYPE: &'static str;
}

/// Resolves a durable reference to the file the runtime should load.
///
/// The asset server owns only this seam. The project catalog implements it and
/// keeps path lookup, validation, and any future cooked-location mapping behind
/// the interface.
///
/// The returned path is a **load address, not necessarily an authoring file**.
/// The current resolver returns the canonical `.png`/`.mesh` path for early
/// development; a shipping implementation may return an artifact produced by a
/// cooker (for example a compressed texture keyed by GUID, content fingerprint,
/// settings and platform). Consumers must not inspect the suffix or assume the
/// source format. The artifact is derived data: it has no project record and no
/// identity of its own.
pub trait ProjectAssetResolver: Send + Sync + 'static {
    /// Looks up `reference` and checks it against `asset_type`.
    fn resolve_asset_ref(
        &self,
        reference: AssetRef,
        asset_type: &AssetTypeId,
    ) -> Result<PathBuf, MissingAsset>;
}

impl ProjectAssetResolver for AssetCatalog {
    fn resolve_asset_ref(
        &self,
        reference: AssetRef,
        asset_type: &AssetTypeId,
    ) -> Result<PathBuf, MissingAsset> {
        self.resolve_as(reference, asset_type)
            .map(|asset| asset.path.clone())
    }
}

/// The durable identity of a project asset: what it is, independently of the
/// file that currently holds its value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetIdentity {
    /// The persistent identity referenced by other project files.
    pub guid: AssetGuid,
    /// The stable content type, not a suffix or loader name.
    pub asset_type: AssetTypeId,
}

/// The project-level record carried in a file's `.meta` sidecar.
///
/// Asset identity and source import state are separate facts even though one
/// file can have both: a PNG is an asset and its own source, while a `.glb` is
/// only a source and a `Library/` product is only a build output. Keeping this
/// record out of [`AssetMeta`](crate::meta::AssetMeta) matters because one file
/// can have several runtime representations and therefore no single loader
/// action can be its identity.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectRecord {
    /// Version of this record layout.
    pub format_version: u32,
    /// Present when the file itself is a project asset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset: Option<AssetIdentity>,
    /// Present when the file was a source for one or more assets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_record: Option<ImportRecord>,
    /// Present when the file was imported from an editor Asset Library.
    ///
    /// The origin is part of the file's own project record, so it travels
    /// with a moved or copied asset and does not depend on an editor-side
    /// ledger. It is never part of the asset's value or loader definition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<LibraryProvenance>,
}

impl ProjectRecord {
    /// A record for a file that is an asset.
    pub fn for_asset(guid: AssetGuid, asset_type: AssetTypeId) -> Self {
        Self {
            format_version: PROJECT_RECORD_VERSION,
            asset: Some(AssetIdentity { guid, asset_type }),
            import_record: None,
            library: None,
        }
    }

    /// A record for a file that is only a source.
    pub fn for_source(import_record: ImportRecord) -> Self {
        Self {
            format_version: PROJECT_RECORD_VERSION,
            asset: None,
            import_record: Some(import_record),
            library: None,
        }
    }

    /// Adds the source-side import ledger to this record.
    pub fn with_import_record(mut self, import_record: ImportRecord) -> Self {
        self.import_record = Some(import_record);
        self
    }

    /// Records the Asset Library this file was imported from.
    pub fn with_library(mut self, library: LibraryProvenance) -> Self {
        self.library = Some(library);
        self
    }

    /// Deserializes a project record from its RON bytes.
    pub fn deserialize(bytes: &[u8]) -> Result<Self, ProjectRecordError> {
        let record: Self = ron::de::from_bytes(bytes)
            .map_err(|error| ProjectRecordError::Parse(error.to_string()))?;
        record.validate()?;
        Ok(record)
    }

    /// Checks the record's own invariants without reading any other file.
    pub fn validate(&self) -> Result<(), ProjectRecordError> {
        if self.format_version != PROJECT_RECORD_VERSION {
            return Err(ProjectRecordError::UnsupportedVersion {
                found: self.format_version,
                expected: PROJECT_RECORD_VERSION,
            });
        }
        if self.asset.is_none() && self.import_record.is_none() {
            return Err(ProjectRecordError::Empty);
        }
        Ok(())
    }

    /// Serializes this record as pretty RON with a stable newline.
    pub fn serialize(&self) -> Vec<u8> {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default().new_line("\n"))
            .expect("a project record is serializable")
            .into_bytes()
    }
}

/// Identity of the editor Asset Library entry an imported file came from.
///
/// The editor-side library crates own the full library format; this is the
/// small, stable provenance surface the project record persists. The library
/// identifier is kept as text so the runtime asset crate does not depend on
/// the editor's Asset Library domain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryProvenance {
    /// The source library's stable identifier.
    pub library: String,
    /// The source library's display name when the file was imported.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub library_name: String,
    /// The source entry GUID inside the library.
    pub entry: AssetGuid,
    /// The versioned `EntryDigest` text at the last successful sync.
    pub base: String,
    /// The library revision at the last successful sync.
    pub revision: String,
    /// The optional source-family digest text at the last successful sync.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_base: Option<String>,
}

/// The path of the project record belonging to `asset_path`.
pub fn project_record_path(asset_path: impl AsRef<Path>) -> PathBuf {
    let mut path = asset_path.as_ref().as_os_str().to_os_string();
    path.push(PROJECT_RECORD_SUFFIX);
    PathBuf::from(path)
}

/// A project record could not be parsed or is not valid on its own.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ProjectRecordError {
    /// The record bytes are not valid RON for this layout.
    #[error("invalid project record: {0}")]
    Parse(String),
    /// The record is from an unsupported future/older layout.
    #[error("project record version {found} is unsupported (expected {expected})")]
    UnsupportedVersion {
        /// The version in the record.
        found: u32,
        /// The only version this build knows how to read.
        expected: u32,
    },
    /// The record records neither an asset nor a source relationship.
    #[error("project record has neither an asset identity nor an import record")]
    Empty,
}

/// One project asset discovered from its own `.meta` record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectAsset {
    /// The asset's durable identity.
    pub guid: AssetGuid,
    /// The asset's stable content type.
    pub asset_type: AssetTypeId,
    /// The asset file's path, relative to the project root.
    pub path: PathBuf,
    /// The Asset Library entry this asset was imported from, if any.
    pub library: Option<LibraryProvenance>,
}

/// Every project asset currently recorded in a project.
///
/// The catalog is a cache rebuilt by scanning project records; it never writes
/// identity data of its own. `Library/` is a derived-output root and is not
/// scanned: a product there is not a project asset even when an old processing
/// pipeline left a loader `.meta` beside it.
#[derive(Clone, Debug, Default)]
pub struct AssetCatalog {
    by_guid: BTreeMap<AssetGuid, ProjectAsset>,
    by_path: BTreeMap<PathBuf, AssetGuid>,
}

/// Validated sidecar identities for editor tools that can repair missing files.
/// An absent value still reserves its GUID. Only an [`AssetCatalog`] can
/// resolve runtime references.
#[derive(Debug)]
pub struct ProjectRecords {
    catalog: AssetCatalog,
    missing: BTreeSet<AssetGuid>,
    import_records: Vec<(PathBuf, ImportRecord)>,
}

impl ProjectRecords {
    /// Checks identities, types and import ledgers, including orphaned records.
    pub fn load(root: &Path) -> Result<Self, CatalogErrors> {
        let mut errors = Vec::new();
        let metas = match project_meta_files(root) {
            Ok(metas) => metas,
            Err(error) => {
                return Err(CatalogErrors(vec![CatalogError::Io {
                    path: root.to_path_buf(),
                    message: error.to_string(),
                }]));
            }
        };

        let mut catalog = AssetCatalog::default();
        let mut missing = BTreeSet::new();
        let mut import_records = Vec::new();
        for relative_meta in metas {
            let full_meta = root.join(&relative_meta);
            let bytes = match fs::read(&full_meta) {
                Ok(bytes) => bytes,
                Err(error) => {
                    errors.push(CatalogError::Io {
                        path: relative_meta.clone(),
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            let record = match AssetMetaMinimal::deserialize(&bytes) {
                Ok(meta) => meta.project,
                Err(error) => {
                    errors.push(CatalogError::InvalidRecord {
                        path: relative_meta,
                        message: error.to_string(),
                    });
                    continue;
                }
            };
            let Some(record) = record else {
                // Loader-only metadata outside the canonical project set is
                // not an asset record.
                continue;
            };
            if let Err(error) = record.validate() {
                errors.push(CatalogError::InvalidRecord {
                    path: relative_meta,
                    message: error.to_string(),
                });
                continue;
            }
            if let Some(import_record) = record.import_record.clone() {
                import_records.push((relative_meta.clone(), import_record));
            }
            let Some(identity) = record.asset else {
                // Source-only records and old product records are not assets.
                continue;
            };
            if identity.asset_type.as_str().is_empty() {
                errors.push(CatalogError::EmptyAssetType {
                    path: relative_meta,
                });
                continue;
            };
            let guid = identity.guid;
            let asset_type = identity.asset_type;
            let Some(relative_asset) = relative_meta
                .to_str()
                .and_then(|path| path.strip_suffix(PROJECT_RECORD_SUFFIX))
                .map(PathBuf::from)
            else {
                errors.push(CatalogError::InvalidRecordPath {
                    path: relative_meta,
                });
                continue;
            };

            match fs::metadata(root.join(&relative_asset)) {
                Ok(metadata) if metadata.is_file() => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    missing.insert(guid);
                }
                result => {
                    errors.push(CatalogError::Io {
                        path: relative_asset,
                        message: result
                            .err()
                            .map_or_else(|| "expected an asset file".into(), |e| e.to_string()),
                    });
                    continue;
                }
            }

            if let Some(first) = catalog.by_guid.get(&guid) {
                errors.push(CatalogError::DuplicateGuid {
                    guid,
                    first: first.path.clone(),
                    second: relative_asset,
                });
                continue;
            }

            let asset = ProjectAsset {
                guid,
                asset_type,
                path: relative_asset,
                library: record.library,
            };
            catalog.by_path.insert(asset.path.clone(), guid);
            catalog.by_guid.insert(guid, asset);
        }

        for (record_path, import_record) in &import_records {
            let Some(source_path) = record_path
                .to_str()
                .and_then(|path| path.strip_suffix(PROJECT_RECORD_SUFFIX))
                .map(PathBuf::from)
            else {
                continue;
            };
            for entry in &import_record.entries {
                let Some(asset) = catalog.by_guid.get(&entry.guid) else {
                    continue;
                };
                if asset.asset_type.as_str() != entry.kind.as_str() {
                    errors.push(CatalogError::ImportTypeMismatch {
                        source_path: source_path.clone(),
                        guid: entry.guid,
                        import_type: AssetTypeId::new(entry.kind.as_str()),
                        asset_type: asset.asset_type.clone(),
                    });
                }
            }
        }

        if errors.is_empty() {
            Ok(Self {
                catalog,
                missing,
                import_records,
            })
        } else {
            Err(CatalogErrors(errors))
        }
    }

    /// Includes records whose asset value needs repair.
    pub fn assets(&self) -> impl Iterator<Item = &ProjectAsset> {
        self.catalog.assets()
    }

    pub fn get(&self, guid: AssetGuid) -> Option<&ProjectAsset> {
        self.catalog.get(guid)
    }

    /// True only for a known identity with an absent value.
    pub fn is_missing(&self, guid: AssetGuid) -> bool {
        self.missing.contains(&guid)
    }

    /// Source sidecar paths relative to the project root, and their ledgers.
    pub fn import_records(&self) -> impl Iterator<Item = (&Path, &ImportRecord)> {
        self.import_records
            .iter()
            .map(|(path, record)| (path.as_path(), record))
    }
}

impl AssetCatalog {
    /// Rebuilds the catalog from every `.meta` record under `root`.
    ///
    /// Fails if any record is internally inconsistent or if two records claim
    /// one GUID. There is no "first one wins": an ambiguous GUID cannot safely
    /// serve as a reference target.
    pub fn load(root: &Path) -> Result<Self, CatalogErrors> {
        let records = ProjectRecords::load(root)?;
        if !records.missing.is_empty() {
            return Err(CatalogErrors(
                records
                    .assets()
                    .filter(|asset| records.is_missing(asset.guid))
                    .map(|asset| CatalogError::MissingAssetFile {
                        path: asset.path.clone(),
                        guid: asset.guid,
                    })
                    .collect(),
            ));
        }
        Ok(records.catalog)
    }

    /// The project asset with this identity, if any.
    pub fn get(&self, guid: AssetGuid) -> Option<&ProjectAsset> {
        self.by_guid.get(&guid)
    }

    /// Resolves a durable reference to its current project asset.
    pub fn resolve(&self, reference: AssetRef) -> Result<&ProjectAsset, MissingAsset> {
        self.get(reference.guid()).ok_or(MissingAsset {
            reference,
            asset_type: None,
        })
    }

    /// Resolves a durable reference and verifies that it names the expected
    /// kind of content.
    pub fn resolve_as(
        &self,
        reference: AssetRef,
        asset_type: &AssetTypeId,
    ) -> Result<&ProjectAsset, MissingAsset> {
        let asset = self.resolve(reference)?;
        if &asset.asset_type == asset_type {
            Ok(asset)
        } else {
            Err(MissingAsset {
                reference,
                asset_type: Some(asset_type.clone()),
            })
        }
    }

    /// The project asset currently stored at this project-relative path.
    pub fn get_by_path(&self, path: impl AsRef<Path>) -> Option<&ProjectAsset> {
        self.by_path
            .get(path.as_ref())
            .and_then(|guid| self.by_guid.get(guid))
    }

    /// All project assets, ordered by GUID.
    pub fn assets(&self) -> impl Iterator<Item = &ProjectAsset> {
        self.by_guid.values()
    }

    /// Whether no project assets are recorded.
    pub fn is_empty(&self) -> bool {
        self.by_guid.is_empty()
    }

    /// The number of project assets.
    pub fn len(&self) -> usize {
        self.by_guid.len()
    }
}

/// A reference could not be resolved in the current project catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingAsset {
    /// The unresolved reference.
    pub reference: AssetRef,
    /// The expected type, when the caller asked for a typed resolution.
    pub asset_type: Option<AssetTypeId>,
}

impl fmt::Display for MissingAsset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.asset_type {
            Some(asset_type) => write!(
                f,
                "asset {} is missing or is not a {asset_type}",
                self.reference.guid()
            ),
            None => write!(f, "asset {} is missing", self.reference.guid()),
        }
    }
}

impl std::error::Error for MissingAsset {}

/// A durable reference could not be turned into a load path.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ResolveAssetRefError {
    /// No project catalog/resolver has been installed on the asset server.
    #[error(
        "the asset server has no project asset resolver; install one before loading an asset reference"
    )]
    NoResolver,
    /// The resolver could not find a matching project asset.
    #[error("{0}")]
    Missing(#[from] MissingAsset),
}

/// One reason the project catalog could not be built.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum CatalogError {
    /// A filesystem operation failed while scanning.
    #[error("failed to read {path}: {message}")]
    Io {
        /// The project-relative path involved.
        path: PathBuf,
        /// The underlying error text.
        message: String,
    },
    /// A project record could not be parsed.
    #[error("{path} is not a valid project record: {message}")]
    InvalidRecord {
        /// The project-relative sidecar path.
        path: PathBuf,
        /// The parser error.
        message: String,
    },
    /// An asset identity names an empty type string.
    #[error("{path} identifies an asset with an empty type")]
    EmptyAssetType {
        /// The project-relative sidecar path.
        path: PathBuf,
    },
    /// A project record path does not end in the record suffix.
    #[error("{path} is not a project record path")]
    InvalidRecordPath {
        /// The project-relative sidecar path.
        path: PathBuf,
    },
    /// The asset file named by a record no longer exists.
    #[error("asset {guid} is recorded at {path}, but that file is missing")]
    MissingAssetFile {
        /// The project-relative asset path.
        path: PathBuf,
        /// The identity in the orphaned record.
        guid: AssetGuid,
    },
    /// Two asset records claim the same identity.
    #[error("asset guid {guid} is claimed by both {first} and {second}")]
    DuplicateGuid {
        /// The duplicated identity.
        guid: AssetGuid,
        /// The record already admitted to the catalog.
        first: PathBuf,
        /// The record that collided with it.
        second: PathBuf,
    },
    /// A source's import ledger and the asset record disagree about the
    /// asset's type.
    #[error(
        "{source_path} imports {guid} as {import_type}, but its asset record says {asset_type}"
    )]
    ImportTypeMismatch {
        /// The source project-relative path.
        source_path: PathBuf,
        /// The asset identity claimed by the import entry.
        guid: AssetGuid,
        /// The type recorded by the source's import ledger.
        import_type: AssetTypeId,
        /// The type recorded by the asset's own project record.
        asset_type: AssetTypeId,
    },
}

/// All problems found while building a project catalog.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogErrors(pub Vec<CatalogError>);

impl fmt::Display for CatalogErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, error) in self.0.iter().enumerate() {
            if index > 0 {
                f.write_str("\n")?;
            }
            write!(f, "{error}")?;
        }
        Ok(())
    }
}

impl std::error::Error for CatalogErrors {}

/// Walks `root` for `.meta` files, excluding the derived-output root.
///
/// Directory traversal stays here instead of depending on the editor's
/// `.kairosignore` policy: the catalog is also needed by a runtime host that
/// does not link the editor. The editor may pre-filter its own file list later;
/// the invariant this function protects is only that derived products never
/// become project assets.
fn project_meta_files(root: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut pending = vec![PathBuf::new()];

    while let Some(relative_dir) = pending.pop() {
        let directory = root.join(&relative_dir);
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            let name = entry.file_name();
            let relative = relative_dir.join(&name);

            if file_type.is_dir() {
                let is_top_level_library =
                    relative.components().count() == 1 && name == LIBRARY_DIR;
                let is_hidden = name.to_string_lossy().starts_with('.');
                if is_top_level_library || name == TARGET_DIR || is_hidden {
                    continue;
                }
                pending.push(relative);
            } else if file_type.is_file()
                && relative
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(PROJECT_RECORD_SUFFIX))
            {
                files.push(relative);
            }
        }
    }

    files.sort();
    Ok(files)
}
