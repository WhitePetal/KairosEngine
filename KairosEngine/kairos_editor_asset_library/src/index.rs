//! The metadata snapshot and the `kairos.library.index` wire format.
//!
//! A [`LibrarySnapshot`] is a version of a library as metadata only: its
//! [`LibraryRevision`], manifest, entries, source families, the file→digest
//! table and diagnostics. It contains **no file bytes**. Search, browsing and
//! plans read this snapshot; content is fetched separately, by path and
//! digest, only for the closure an import needs.
//!
//! [`LibraryIndex`] is the serialised, checked-in form of the snapshot's
//! metadata (the revision itself is derived — a commit id for Git, the content
//! digest for a local directory — and the runtime-only index freshness is not
//! written). It is RON because the dependency edge is a tagged enum and the
//! whole document is derived, never hand-edited.
//!
//! `.meta` records and file bytes remain the authority. A local scan rebuilds
//! the same index from what is actually on disk; if a checked-in index differs
//! from the rebuilt one, the snapshot carries [`DiagnosticKind::IndexStale`]
//! and importability is turned off until it is regenerated.

use std::fmt;
use std::str::FromStr;

use kairos_asset::import::AssetGuid;
use kairos_asset::project::AssetTypeId;
use serde::{Deserialize, Serialize};

use crate::contracts::DependencySpec;
use crate::digest::{EntryDigest, FileDigest, SourceFamilyDigest};
use crate::manifest::{LibraryId, LibraryManifest, LibraryPath};

/// The index layout this build reads and writes.
pub const LIBRARY_INDEX_FORMAT_VERSION: u32 = 1;

/// One file referenced by the snapshot: its path below the content root and
/// the digest of its exact bytes (the unit content fetch verifies).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LibraryFile {
    /// Path below the content root.
    pub path: LibraryPath,
    /// BLAKE3 of the exact file bytes.
    pub digest: FileDigest,
    /// The Tag paths authored in this file's `.meta` sidecar.
    ///
    /// They are a browsing/search index over metadata, not part of the byte
    /// digest or `EntryDigest`: adding a Tag changes the snapshot/index but
    /// never marks an asset's content definition as changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

/// One visible entry of a library snapshot: a file that carries a
/// `project.asset` record.
///
/// Source files are not entries; they belong to a [`SourceFamily`] and may be
/// pulled in as an optional block with one of the entries they produced. An
/// entry whose type has no registered contract, whose definition could not be
/// parsed or whose closure is incomplete stays visible, with
/// `importable == false` and a diagnostic explaining why.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LibraryEntry {
    /// The durable project asset identity — unchanged by import.
    pub guid: AssetGuid,
    /// The stable project asset type.
    pub asset_type: AssetTypeId,
    /// Path below the content root.
    pub path: LibraryPath,
    /// Versioned content + definition digest, absent when the type contract
    /// could not produce a canonical definition (such an entry is not
    /// importable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<EntryDigest>,
    /// Hard dependency edges, straight from the type contract.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<DependencySpec>,
    /// The digest of the optional source-family block this entry belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_family: Option<SourceFamilyDigest>,
    /// Whether this entry can currently be requested for import: its type is
    /// declared library-safe, its closure is complete and every edge and
    /// expected type is valid. The snapshot's own freshness also has to hold.
    pub importable: bool,
}

/// One optional source-family block: a source file, its `ImportRecord` (on its
/// `.meta`) and every asset that record produced.
///
/// The block is atomic when imported. `members` are entry GUIDs; the source
/// file's own path is `source`. The full `ImportRecord` is not duplicated in
/// the index (it lives in the source's `.meta`); [`SourceFamilyDigest`] is its
/// update-comparison summary.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SourceFamily {
    /// Path of the source file below the content root.
    pub source: LibraryPath,
    /// Summary of the source bytes plus the complete `ImportRecord`.
    pub digest: SourceFamilyDigest,
    /// The entries this source produced, as their durable GUIDs.
    pub members: Vec<AssetGuid>,
}

/// What kind of problem a [`LibraryDiagnostic`] reports.
///
/// Written into the index, so the spelling is stable. A scan is tolerant: one
/// bad record becomes a diagnostic and never aborts the rest of the snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticKind {
    /// A `.meta` could not be deserialised.
    MalformedMeta,
    /// A project record failed its own validation (wrong version, empty).
    InvalidRecord,
    /// A `.meta` names an asset file which is missing.
    MissingAssetFile,
    /// Two or more records claim the same GUID; every copy is invalid.
    DuplicateGuid,
    /// The asset type has no editor-side contract: not library-safe.
    NotLibrarySafe,
    /// The type contract could not read the value or the meta settings.
    ContractError,
    /// A hard dependency GUID is not in this snapshot.
    MissingDependency,
    /// A hard dependency resolved to an entry of the wrong asset type.
    DependencyTypeMismatch,
    /// A dependency kind this reader does not understand (fail closed).
    UnsupportedDependency,
    /// A source family's members disagree, or one source claims them twice.
    SourceFamilyConflict,
    /// The checked-in index differs from the content rebuilt from `.meta`.
    IndexStale,
    /// A checked-in index could not be parsed or is an unsupported version.
    InvalidIndex,
    /// A file could not be read while scanning.
    IoError,
    /// A link was refused because it could leave the content root.
    Symlink,
    /// A file or directory name could not become a portable library path.
    InvalidPath,
}

impl DiagnosticKind {
    /// The stable snake_case spelling written to the index.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MalformedMeta => "malformed_meta",
            Self::InvalidRecord => "invalid_record",
            Self::MissingAssetFile => "missing_asset_file",
            Self::DuplicateGuid => "duplicate_guid",
            Self::NotLibrarySafe => "not_library_safe",
            Self::ContractError => "contract_error",
            Self::MissingDependency => "missing_dependency",
            Self::DependencyTypeMismatch => "dependency_type_mismatch",
            Self::UnsupportedDependency => "unsupported_dependency",
            Self::SourceFamilyConflict => "source_family_conflict",
            Self::IndexStale => "index_stale",
            Self::InvalidIndex => "invalid_index",
            Self::IoError => "io_error",
            Self::Symlink => "symlink",
            Self::InvalidPath => "invalid_path",
        }
    }
}

/// One tolerant-scan finding, associated with the file it is about when there
/// is one. Diagnostics are sorted in a `LibrarySnapshot` so the local revision
/// is stable across runs.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct LibraryDiagnostic {
    /// The content-root-relative file the finding is about; `None` is a
    /// library-level finding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<LibraryPath>,
    /// Stable finding kind.
    pub kind: DiagnosticKind,
    /// Human-readable detail for the manager.
    pub message: String,
}

impl LibraryDiagnostic {
    /// Builds a diagnostic.
    pub fn new(
        path: Option<LibraryPath>,
        kind: DiagnosticKind,
        message: impl Into<String>,
    ) -> Self {
        Self {
            path,
            kind,
            message: message.into(),
        }
    }
}

/// The commit-like, opaque identity of one snapshot revision.
///
/// A Git source uses the resolved commit id; a local directory uses the
/// BLAKE3-derived [`LibraryRevision::local`]. Never written into an `AssetRef`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct LibraryRevision(String);

impl LibraryRevision {
    /// Wraps an opaque revision string (for example a commit id).
    pub fn new(text: impl Into<String>) -> Self {
        Self(text.into())
    }

    /// The revision text.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The first [`SHORT_REVISION_LEN`] characters for list rows.
    pub fn short(&self) -> &str {
        self.0
            .get(..SHORT_REVISION_LEN.min(self.0.len()))
            .unwrap_or(&self.0)
    }

    /// Derives the local-directory revision exactly as §6.1 specifies:
    /// BLAKE3 over the canonical manifest, every file path + its byte digest in
    /// path order, and every diagnostic (invalid files included). It covers
    /// entries through their files and diagnostics; it deliberately is not a
    /// summary of only the *valid* entries, so adding one bad file still
    /// invalidates caches.
    pub fn local(
        manifest: &LibraryManifest,
        files: &[LibraryFile],
        diagnostics: &[LibraryDiagnostic],
    ) -> Self {
        let mut files = files.to_vec();
        files.sort();
        let mut diagnostics = diagnostics.to_vec();
        diagnostics.sort();

        let manifest_bytes = ron::to_string(manifest).expect("a manifest is serializable");
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"kairos.library-revision.v1");
        write_field(&mut hasher, manifest_bytes.as_bytes());
        hasher.update(&(files.len() as u64).to_le_bytes());
        for file in &files {
            write_field(&mut hasher, file.path.as_str().as_bytes());
            hasher.update(file.digest.as_bytes());
        }
        hasher.update(&(diagnostics.len() as u64).to_le_bytes());
        for diagnostic in &diagnostics {
            if let Some(path) = &diagnostic.path {
                hasher.update(&[1]);
                write_field(&mut hasher, path.as_str().as_bytes());
            } else {
                hasher.update(&[0]);
            }
            write_field(&mut hasher, diagnostic.kind.as_str().as_bytes());
            write_field(&mut hasher, diagnostic.message.as_bytes());
        }
        Self(hex(&hasher.finalize().as_bytes()[..]))
    }
}

impl fmt::Display for LibraryRevision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl FromStr for LibraryRevision {
    type Err = std::convert::Infallible;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Ok(Self::new(text))
    }
}

/// How many hex characters a list row shows for a revision.
pub const SHORT_REVISION_LEN: usize = 12;

/// The state of the optional checked-in `kairos.library.index` relative to a
/// local scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexState {
    /// The library has no checked-in index (valid for a local source).
    NotPresent,
    /// The checked-in index matches the rebuilt content.
    Fresh,
    /// The checked-in index differs from the rebuilt content or is unreadable.
    Stale,
}

/// The serialisable index: the snapshot minus the derived revision and the
/// runtime freshness.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryIndex {
    /// Index layout version.
    pub format_version: u32,
    /// The manifest's library identity. A mismatch with the manifest is an
    /// invalid index.
    pub library: LibraryId,
    /// Visible entries, sorted by path.
    pub entries: Vec<LibraryEntry>,
    /// Optional source-family blocks, sorted by source path.
    #[serde(default)]
    pub source_families: Vec<SourceFamily>,
    /// File path → exact byte digest table, sorted by path.
    pub files: Vec<LibraryFile>,
    /// Tolerant-scan diagnostics, sorted.
    #[serde(default)]
    pub diagnostics: Vec<LibraryDiagnostic>,
}

impl LibraryIndex {
    /// Serialises the index as pretty RON with a stable newline.
    pub fn serialize(&self) -> String {
        ron::ser::to_string_pretty(self, ron::ser::PrettyConfig::default().new_line("\n"))
            .expect("a library index is serializable")
    }

    /// Parses a checked-in index, checking its format version and library id.
    pub fn parse(bytes: &[u8], expected_library: LibraryId) -> Result<Self, IndexError> {
        let index: Self =
            ron::de::from_bytes(bytes).map_err(|error| IndexError::Parse(error.to_string()))?;
        if index.format_version != LIBRARY_INDEX_FORMAT_VERSION {
            return Err(IndexError::UnsupportedVersion {
                found: index.format_version,
                expected: LIBRARY_INDEX_FORMAT_VERSION,
            });
        }
        if index.library != expected_library {
            return Err(IndexError::WrongLibrary {
                found: index.library,
                expected: expected_library,
            });
        }
        Ok(index)
    }
}

/// A checked-in index could not be used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IndexError {
    /// RON syntax or schema error.
    #[error("invalid library index: {0}")]
    Parse(String),
    /// The index was written by a different layout version.
    #[error("library index format_version {found} is unsupported (expected {expected})")]
    UnsupportedVersion {
        /// Version found.
        found: u32,
        /// Version this build reads.
        expected: u32,
    },
    /// The index belongs to another library.
    #[error("library index belongs to library {found}, expected {expected}")]
    WrongLibrary {
        /// Library id in the index.
        found: LibraryId,
        /// The manifest's library id.
        expected: LibraryId,
    },
}

/// A metadata-only snapshot of one library revision.
///
/// This is what search/browse/plans read. `index_state == Stale` or any entry
/// with `importable == false` blocks an import plan; an entry's presence never
/// implies its bytes are already local.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotData {
    /// Host-validated absolute local icon path, absent for remote snapshots.
    pub resolved_icon: Option<std::path::PathBuf>,
    /// The manifest that produced this snapshot.
    pub manifest: LibraryManifest,
    /// The snapshot's opaque revision.
    pub revision: LibraryRevision,
    /// Visible entries sorted by path.
    pub entries: Vec<LibraryEntry>,
    /// Optional source-family blocks sorted by source path.
    pub source_families: Vec<SourceFamily>,
    /// Content-root file path → exact byte digest.
    pub files: Vec<LibraryFile>,
    /// Directories below the content root, including empty ones, sorted by
    /// path. Directories are browse-only metadata: they are not part of the
    /// checked-in [`LibraryIndex`] or its revision, because adding an empty
    /// folder does not change any asset or import contract.
    pub directories: Vec<LibraryPath>,
    /// Tolerant-scan diagnostics sorted by path/kind/message.
    pub diagnostics: Vec<LibraryDiagnostic>,
    /// Whether a checked-in index matched this scan.
    pub index_state: IndexState,
}

/// The live snapshot is shared by the manager, search hits and worker jobs.
/// An edit forks shared data and invalidates derived lookups. Neither the
/// lookup tables nor local icon resolution are part of the wire index.
#[derive(Clone, Debug)]
pub struct LibrarySnapshot(std::sync::Arc<SnapshotStorage>);

#[derive(Debug)]
struct SnapshotStorage {
    data: SnapshotData,
    lookup: std::sync::OnceLock<SnapshotLookup>,
}

impl Clone for SnapshotStorage {
    fn clone(&self) -> Self {
        Self {
            data: self.data.clone(),
            lookup: Default::default(),
        }
    }
}

#[derive(Debug)]
struct SnapshotLookup {
    entries: std::collections::HashMap<AssetGuid, usize>,
    duplicates: std::collections::HashMap<AssetGuid, Vec<LibraryPath>>,
    /// Keep paths owned by the snapshot. The sorted permutation supports
    /// unsorted input without allocating another copy of every path.
    files: Vec<usize>,
    entry_paths: Vec<usize>,
    importable: usize,
    /// Lowercase only the tags that have visible entries. Built once on
    /// the producer thread and shared across queries and panels.
    tags_lower: Vec<Box<[String]>>,
}

impl SnapshotLookup {
    fn build(data: &SnapshotData) -> Self {
        let mut entries = std::collections::HashMap::with_capacity(data.entries.len());
        let mut duplicates = std::collections::HashMap::new();
        for (index, entry) in data.entries.iter().enumerate() {
            if let Some(previous) = entries.insert(entry.guid, index) {
                duplicates
                    .entry(entry.guid)
                    .or_insert_with(|| vec![data.entries[previous].path.clone()])
                    .push(entry.path.clone());
            }
        }
        let mut files: Vec<usize> = (0..data.files.len()).collect();
        files.sort_by(|&a, &b| data.files[a].path.cmp(&data.files[b].path));
        let mut entry_paths: Vec<_> = (0..data.entries.len()).collect();
        entry_paths.sort_by(|&a, &b| data.entries[a].path.cmp(&data.entries[b].path));
        let mut tags_lower = vec![Box::<[String]>::default(); data.entries.len()];
        let mut file_index = 0;
        for &position in &entry_paths {
            let path = &data.entries[position].path;
            while file_index < files.len() && &data.files[files[file_index]].path < path {
                file_index += 1;
            }
            if let Some(&index) = files.get(file_index)
                && &data.files[index].path == path
            {
                tags_lower[position] = data.files[index]
                    .tags
                    .iter()
                    .map(|tag| tag.to_lowercase())
                    .collect();
            }
        }
        Self {
            entries,
            duplicates,
            files,
            entry_paths,
            tags_lower,
            importable: data.entries.iter().filter(|entry| entry.importable).count(),
        }
    }
}

pub(crate) enum EntryMatch<'a> {
    Missing,
    Unique(&'a LibraryEntry),
    Ambiguous(&'a [LibraryPath]),
}

impl PartialEq for LibrarySnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.shares_data_with(other) || self.0.data == other.0.data
    }
}

impl Eq for LibrarySnapshot {}

impl std::ops::Deref for LibrarySnapshot {
    type Target = SnapshotData;

    fn deref(&self) -> &Self::Target {
        &self.0.data
    }
}

impl std::ops::DerefMut for LibrarySnapshot {
    fn deref_mut(&mut self) -> &mut Self::Target {
        let storage = std::sync::Arc::make_mut(&mut self.0);
        storage.lookup.take();
        &mut storage.data
    }
}

impl LibrarySnapshot {
    /// Build the lookup tables on the producer's thread before publishing.
    pub fn new(data: SnapshotData) -> Self {
        let lookup = SnapshotLookup::build(&data).into();
        Self(std::sync::Arc::new(SnapshotStorage { data, lookup }))
    }

    /// Identity comparison for view caches, including scans that have the
    /// same revision but different diagnostics or index freshness.
    pub fn shares_data_with(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.0, &other.0)
    }

    fn lookup(&self) -> &SnapshotLookup {
        self.0.lookup.get_or_init(|| SnapshotLookup::build(self))
    }

    /// The library identity (always the manifest's).
    pub fn library_id(&self) -> LibraryId {
        self.manifest.id
    }

    /// Whether a checked-in index is missing/stale. A stale index blocks
    /// imports without hiding the snapshot from browsing.
    pub fn is_stale(&self) -> bool {
        self.index_state == IndexState::Stale
    }

    /// Whether `entry` may be requested for import from this snapshot. This is
    /// the effective answer: the entry must be importable and the index must
    /// not be stale.
    pub fn entry_is_importable(&self, entry: &LibraryEntry) -> bool {
        self.index_state != IndexState::Stale && entry.importable
    }

    /// How many entries the snapshot can import right now.
    pub fn importable_count(&self) -> usize {
        if self.index_state == IndexState::Stale {
            0
        } else {
            self.lookup().importable
        }
    }

    /// The one entry with `guid`, if exactly one exists.
    ///
    /// A duplicated GUID makes every copy invalid (see `DuplicateGuid`), so
    /// this returns `None` rather than picking "the first one".
    pub fn entry(&self, guid: AssetGuid) -> Option<&LibraryEntry> {
        match self.lookup_entry(guid) {
            EntryMatch::Unique(entry) => Some(entry),
            _ => None,
        }
    }

    pub(crate) fn lookup_entry(&self, guid: AssetGuid) -> EntryMatch<'_> {
        let index = self.lookup();
        if let Some(paths) = index.duplicates.get(&guid) {
            EntryMatch::Ambiguous(paths)
        } else if let Some(position) = index.entries.get(&guid) {
            EntryMatch::Unique(&self.entries[*position])
        } else {
            EntryMatch::Missing
        }
    }

    /// Resolve a browser path only when it denotes one entry.
    pub fn entry_by_path(&self, path: &str) -> Option<&LibraryEntry> {
        let positions = &self.lookup().entry_paths;
        let i = positions.partition_point(|&index| self.entries[index].path.as_str() < path);
        let entry = &self.entries[*positions.get(i)?];
        if entry.path.as_str() != path
            || positions
                .get(i + 1)
                .is_some_and(|&next| self.entries[next].path == entry.path)
        {
            return None;
        }
        Some(entry)
    }

    /// Search terms are normalized by the query parser. The position is in
    /// snapshot entry order, independent of the file table's order.
    pub fn entry_tag_contains(&self, position: usize, needle: &str) -> bool {
        self.lookup()
            .tags_lower
            .get(position)
            .is_some_and(|tags| tags.iter().any(|tag| tag.contains(needle)))
    }

    /// The file record for a content-root-relative path.
    pub fn file(&self, path: &LibraryPath) -> Option<&LibraryFile> {
        let files = &self.lookup().files;
        let position = files.partition_point(|&index| self.files[index].path < *path);
        let file = &self.files[*files.get(position)?];
        (&file.path == path).then_some(file)
    }

    /// Rebuild the content index. Diagnostics about the previous index are
    /// scan results only. Persisting them would make every rescan stale.
    pub fn to_index(&self) -> LibraryIndex {
        LibraryIndex {
            format_version: LIBRARY_INDEX_FORMAT_VERSION,
            library: self.manifest.id,
            entries: self.entries.clone(),
            source_families: self.source_families.clone(),
            files: self.files.clone(),
            diagnostics: self
                .diagnostics
                .iter()
                .filter(|d| {
                    !matches!(
                        d.kind,
                        DiagnosticKind::IndexStale | DiagnosticKind::InvalidIndex
                    )
                })
                .cloned()
                .collect(),
        }
    }
}

fn write_field(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::LibraryManifest;

    fn manifest() -> LibraryManifest {
        LibraryManifest::parse(
            r#"
format_version = 1
id = "7f4e0a4e-0e23-4a8e-9d6d-3a6c1f5b8c21"
name = "Harbor Kit"
content_root = "assets"
"#,
        )
        .unwrap()
    }

    fn file(path: &str, byte: u8) -> LibraryFile {
        LibraryFile {
            path: LibraryPath::parse(path).unwrap(),
            digest: FileDigest::from_digest([byte; 32]),
            tags: Vec::new(),
        }
    }

    #[test]
    fn local_revision_changes_with_a_bad_file_diagnostic_and_is_order_independent() {
        let manifest = manifest();
        let files = vec![file("b.txt", 2), file("a.txt", 1)];
        let diagnostics = vec![LibraryDiagnostic::new(
            Some(LibraryPath::parse("bad.meta").unwrap()),
            DiagnosticKind::MalformedMeta,
            "bad ron",
        )];
        let one = LibraryRevision::local(&manifest, &files, &diagnostics);
        let mut reversed = files.clone();
        reversed.reverse();
        assert_eq!(
            one,
            LibraryRevision::local(&manifest, &reversed, &diagnostics)
        );
        assert_ne!(
            one,
            LibraryRevision::local(&manifest, &files, &[]),
            "diagnostics participate: adding one bad file invalidates caches"
        );
        assert_ne!(
            one,
            LibraryRevision::local(&manifest, &files[..1], &diagnostics)
        );
        assert!(!one.as_str().is_empty());
    }

    #[test]
    fn index_round_trips_through_ron_and_checks_version_and_library() {
        let manifest = manifest();
        let index = LibraryIndex {
            format_version: LIBRARY_INDEX_FORMAT_VERSION,
            library: manifest.id,
            entries: vec![],
            source_families: vec![],
            files: vec![file("a.txt", 1)],
            diagnostics: vec![],
        };
        let text = index.serialize();
        let parsed = LibraryIndex::parse(text.as_bytes(), manifest.id).unwrap();
        assert_eq!(parsed, index);

        let wrong = LibraryIndex::parse(text.as_bytes(), LibraryId::new());
        assert!(matches!(wrong, Err(IndexError::WrongLibrary { .. })));
        let mut newer = index.clone();
        newer.format_version = 99;
        let text = newer.serialize();
        assert!(matches!(
            LibraryIndex::parse(text.as_bytes(), manifest.id),
            Err(IndexError::UnsupportedVersion { found: 99, .. })
        ));
    }

    #[test]
    fn shared_snapshots_isolate_edits_and_index_ambiguous_guids_and_unsorted_files() {
        let guid = AssetGuid::new();
        let mut snapshot = LibrarySnapshot::new(SnapshotData {
            manifest: manifest(),
            resolved_icon: None,
            revision: LibraryRevision::new("rev"),
            entries: vec![LibraryEntry {
                guid,
                asset_type: AssetTypeId::new("material"),
                path: LibraryPath::parse("a.mat").unwrap(),
                digest: None,
                dependencies: vec![],
                source_family: None,
                importable: true,
            }],
            source_families: vec![],
            files: vec![file("z", 9), file("a", 1)],
            directories: vec![],
            diagnostics: vec![],
            index_state: IndexState::Fresh,
        });
        let worker = snapshot.clone();
        assert!(snapshot.shares_data_with(&worker));
        let second = worker.entry(guid).unwrap().clone();
        snapshot.entries.push(second);
        assert!(!snapshot.shares_data_with(&worker));
        assert!(snapshot.entry(guid).is_none());
        assert!(snapshot.entry_by_path("a.mat").is_none());
        assert_eq!(worker.entry_by_path("a.mat").unwrap().guid, guid);
        assert_eq!(worker.importable_count(), 1);
        snapshot.entries[0].importable = false;
        snapshot.entries[1].importable = false;
        assert_eq!(snapshot.importable_count(), 0);
        assert!(worker.entry(guid).is_some());
        snapshot.entries.pop();
        assert!(snapshot.entry(guid).is_some());
        let a = LibraryPath::parse("a").unwrap();
        assert_eq!(worker.file(&a), Some(&file("a", 1)));
        snapshot.files.pop();
        assert_eq!(snapshot.file(&a), None);
        assert_eq!(worker.file(&a), Some(&file("a", 1)));
    }

    #[test]
    fn stale_index_blocks_importability_without_hiding_entries() {
        let manifest = manifest();
        let entry = LibraryEntry {
            guid: AssetGuid::from_uuid(uuid::Uuid::from_u128(1)),
            asset_type: AssetTypeId::new("material"),
            path: LibraryPath::parse("materials/a.mat").unwrap(),
            digest: None,
            dependencies: vec![],
            source_family: None,
            importable: true,
        };
        let snapshot = LibrarySnapshot::new(crate::index::SnapshotData {
            resolved_icon: None,
            manifest,
            revision: LibraryRevision::new("rev"),
            entries: vec![entry],
            source_families: vec![],
            files: vec![],
            directories: vec![],
            diagnostics: vec![],
            index_state: IndexState::Stale,
        });
        assert_eq!(snapshot.importable_count(), 0);
        assert!(!snapshot.entry_is_importable(&snapshot.entries[0]));
        assert!(snapshot.entry(snapshot.entries[0].guid).is_some());
    }
}
