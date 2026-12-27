//! Source files and the assets they produce.
//!
//! A **source file** is a file an importer reads: a `.glb`, a `.png`, a
//! `.mat`. One source file can produce several **assets** — a `.glb` holds
//! meshes, materials, skeletons and animation clips at once. The asset is the
//! unit that has a semantic [`AssetKind`], its own persistent [`AssetGuid`],
//! its own location and its own editable value.
//!
//! An [`ImportRecord`] is the ledger between the two. It remembers, per source
//! file, which assets it produced, where each one sits inside the source
//! ([`SourceLocator`]) and a [`Fingerprint`] of the content at the last
//! successful sync (the *base*). Comparing that base with today's source and
//! today's asset tells which side changed — see [`classify`].
//!
//! `AssetPath`'s `#label` is deliberately absent here: a label is a load-time
//! address the loader invents for one load, not an asset's identity. Identity
//! lives in [`AssetGuid`]; a source locator is only a hint for matching a
//! reimported source back to the same asset.
//!
//! The module also carries the format-agnostic source import driver: a
//! [`SourceFormat`] reads a source's assets and writes edited values back;
//! [`import_source`] materialises them as their own asset files, [`plan_reimport`]
//! and [`apply_reimport`] reconcile a fresh source with its record and local
//! files, and [`export_source`] writes local edits back. [`LocalAsset`] is the
//! read model for one local asset file and [`LocalAssetIndex`] the rebuilt
//! index of them.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::Path;
use std::str::FromStr;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use kairos_file_family::{FileFamily, FileFamilyRole};

use crate::loader::AssetLoader;
use crate::meta::AssetMetaMinimal;
use crate::processor::Process;
use crate::project::{
    AssetCatalog, AssetTypeId, ProjectAssetType, ProjectRecord, project_record_path,
};
use crate::{AssetAction, AssetMeta, AssetMetaDyn};

/// The persistent identity of an asset, independent of its path or its source.
///
/// [`AssetId`](crate::AssetId) is a runtime slot id (or a UUID for a registered
/// asset); this is the content-level identity an importer writes into an asset
/// record and into the source's glTF `extras` so a reimport can find the same
/// asset again after a rename or reorder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AssetGuid(Uuid);

impl AssetGuid {
    /// Makes a new, random asset identity.
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    /// Wraps an existing UUID (for example one read from a glTF `extras` field).
    pub const fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    /// The wrapped UUID.
    pub const fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl Default for AssetGuid {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for AssetGuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for AssetGuid {
    type Err = uuid::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Uuid::parse_str(s).map(Self)
    }
}

impl From<Uuid> for AssetGuid {
    fn from(uuid: Uuid) -> Self {
        Self(uuid)
    }
}

/// What an asset is, semantically — independent of the file format it came
/// from.
///
/// `FileType` (the editor's suffix-family table) answers how a file is shown
/// and opened. `AssetKind` answers what the content *is*: one `.glb` source
/// file produces a mesh, a skeleton, animation clips and materials, each
/// with its own kind. For a single-output source like `.png` the two tables
/// happen to agree; that is the special case, not the rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    /// A composed asset: a node hierarchy with transforms, referencing the
    /// other assets that make up a scene or prefab.
    Model,
    /// Geometry: vertices and indices.
    Mesh,
    /// A joint hierarchy.
    Skeleton,
    /// One animation clip.
    AnimationClip,
    /// Surface description for rendering.
    Material,
    /// Pixel data.
    Texture,
    /// A light definition.
    Light,
    /// A camera definition.
    Camera,
}

impl AssetKind {
    /// The stable, snake_case name used for persistence and display keys.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::Mesh => "mesh",
            Self::Skeleton => "skeleton",
            Self::AnimationClip => "animation_clip",
            Self::Material => "material",
            Self::Texture => "texture",
            Self::Light => "light",
            Self::Camera => "camera",
        }
    }

    /// The human-readable name for a kind label in a browser.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Model => "Model",
            Self::Mesh => "Mesh",
            Self::Skeleton => "Skeleton",
            Self::AnimationClip => "Animation Clip",
            Self::Material => "Material",
            Self::Texture => "Texture",
            Self::Light => "Light",
            Self::Camera => "Camera",
        }
    }
}

impl fmt::Display for AssetKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AssetKind {
    type Err = UnknownAssetKind;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "model" => Ok(Self::Model),
            "mesh" => Ok(Self::Mesh),
            "skeleton" => Ok(Self::Skeleton),
            "animation_clip" => Ok(Self::AnimationClip),
            "material" => Ok(Self::Material),
            "texture" => Ok(Self::Texture),
            "light" => Ok(Self::Light),
            "camera" => Ok(Self::Camera),
            other => Err(UnknownAssetKind(other.to_owned())),
        }
    }
}

/// An asset kind name that is not known to this build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownAssetKind(pub String);

impl fmt::Display for UnknownAssetKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown asset kind `{}`", self.0)
    }
}

impl std::error::Error for UnknownAssetKind {}

/// A content fingerprint: a fixed-size digest of an asset's semantic value.
///
/// The base in an [`ImportEntry`] is one of these; so are the current source
/// and asset fingerprints [`classify`] compares it with. It is a digest of the
/// *value*, not of the file bytes: a tool resaving the same glTF must not look
/// like an edit. The importer decides how to canonicalise; this type only
/// carries the result.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    /// Hashes a canonical byte representation.
    pub fn new(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    /// Rebuilds a fingerprint from its raw digest.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The raw digest.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

/// A fingerprint string is not 64 hex digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseFingerprintError;

impl fmt::Display for ParseFingerprintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a fingerprint is 64 hexadecimal characters")
    }
}

impl std::error::Error for ParseFingerprintError {}

/// Where an asset sits inside its source file.
///
/// It is an importer-defined address such as `mesh/0` or `animation/run`, and
/// is a *hint* for matching a reimported source back to an existing asset —
/// not an identity. Give it the meaning of "the same slot in the source", not
/// "the same name"; a rename in the source must still match.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SourceLocator(String);

impl SourceLocator {
    /// Makes a source locator from its importer-defined text.
    pub fn new(locator: impl Into<String>) -> Self {
        Self(locator.into())
    }

    /// The locator text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SourceLocator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<&str> for SourceLocator {
    fn from(locator: &str) -> Self {
        Self(locator.to_owned())
    }
}

impl From<String> for SourceLocator {
    fn from(locator: String) -> Self {
        Self(locator)
    }
}

/// One asset a source file produced, as recorded in its [`ImportRecord`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportEntry {
    /// The asset's persistent identity.
    pub guid: AssetGuid,
    /// What the asset is.
    pub kind: AssetKind,
    /// The display name at the last import. Identity never rests on it.
    pub name: String,
    /// Where in the source the asset came from.
    pub locator: SourceLocator,
    /// The fingerprint of the asset's content at the last successful sync.
    pub base: Fingerprint,
    /// The source stopped offering this asset. The asset is kept; only its
    /// link to the source is marked lost (it may come back on a later
    /// reimport, or be captured by a new source).
    #[serde(default)]
    pub source_lost: bool,
}

/// The ledger of what one source file produces.
///
/// The record is per *source file*: its [`source_fingerprint`] is a digest
/// of the source file bytes (a cheap "did anything change?" gate) and its
/// [`entries`] map one produced asset each. The authoritative identity remains
/// the asset-owned [`AssetGuid`] and its own project record; this ledger is the
/// relationship between the two and the base for change classification.
///
/// [`source_fingerprint`]: ImportRecord::source_fingerprint
/// [`entries`]: ImportRecord::entries
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportRecord {
    /// Digest of the source file bytes at the last successful sync.
    pub source_fingerprint: Fingerprint,
    /// The assets last produced from the source.
    pub entries: Vec<ImportEntry>,
}

impl ImportRecord {
    /// An empty record for a source file with this starting fingerprint.
    pub fn new(source_fingerprint: Fingerprint) -> Self {
        Self {
            source_fingerprint,
            entries: Vec::new(),
        }
    }

    /// The entry for an asset identity, if this source produced it.
    pub fn entry(&self, guid: AssetGuid) -> Option<&ImportEntry> {
        self.entries.iter().find(|entry| entry.guid == guid)
    }

    /// The entry that last held this source locator, if any.
    pub fn entry_by_locator(&self, locator: &SourceLocator) -> Option<&ImportEntry> {
        self.entries.iter().find(|entry| &entry.locator == locator)
    }

    /// Matches a fresh source inventory against this record.
    ///
    /// A candidate is the same asset when its glTF-`extras` guid names a
    /// recorded entry, or — when the source carries no guid — when its locator
    /// names one. A guid and a locator that point at *different* entries, a
    /// kind that disagrees with the record, an unknown guid sitting on a known
    /// locator and two candidates claiming one entry are all conflicts: this
    /// function never guesses an identity. An entry no candidate claims is
    /// reported as missing (the source stopped offering it); the asset itself
    /// is not deleted by this result.
    pub fn match_candidates(&self, candidates: &[ImportCandidate]) -> MatchReport {
        use std::collections::HashMap;

        let by_guid: HashMap<AssetGuid, usize> = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.guid, index))
            .collect();
        let by_locator: HashMap<&str, usize> = self
            .entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.locator.as_str(), index))
            .collect();

        let mut targets: Vec<Option<usize>> = vec![None; candidates.len()];
        let mut outcomes: Vec<Option<CandidateMatch>> = vec![None; candidates.len()];

        for (index, candidate) in candidates.iter().enumerate() {
            let guid_entry = candidate.guid.and_then(|guid| by_guid.get(&guid).copied());
            let locator_entry = by_locator.get(candidate.locator.as_str()).copied();

            match (guid_entry, locator_entry) {
                (Some(by_guid), Some(by_locator)) if by_guid != by_locator => {
                    outcomes[index] = Some(CandidateMatch::Conflict(MatchConflict {
                        candidate: index,
                        reason: MatchConflictReason::DisagreeingHints {
                            guid: self.entries[by_guid].guid,
                            by_locator: self.entries[by_locator].guid,
                        },
                    }));
                }
                (Some(entry), _) | (None, Some(entry)) => {
                    if candidate.guid.is_some() && guid_entry.is_none() {
                        outcomes[index] = Some(CandidateMatch::Conflict(MatchConflict {
                            candidate: index,
                            reason: MatchConflictReason::UnknownGuidAtKnownLocator {
                                locator: candidate.locator.clone(),
                            },
                        }));
                    } else if self.entries[entry].kind != candidate.kind {
                        outcomes[index] = Some(CandidateMatch::Conflict(MatchConflict {
                            candidate: index,
                            reason: MatchConflictReason::KindChanged {
                                guid: self.entries[entry].guid,
                                recorded: self.entries[entry].kind,
                                source: candidate.kind,
                            },
                        }));
                    } else {
                        targets[index] = Some(entry);
                    }
                }
                (None, None) => {
                    outcomes[index] = Some(CandidateMatch::New);
                }
            }
        }

        // Two candidates claiming one entry is not a match: which of them is
        // "the" asset is exactly the kind of identity question a user must
        // answer, so both become conflicts and the entry stays unclaimed.
        let mut claims: HashMap<usize, Vec<usize>> = HashMap::new();
        for (candidate, target) in targets.iter().enumerate() {
            if let Some(entry) = target {
                claims.entry(*entry).or_default().push(candidate);
            }
        }
        let mut claimed = vec![false; self.entries.len()];
        for (entry, claimants) in claims {
            if claimants.len() == 1 {
                claimed[entry] = true;
            } else {
                for candidate in claimants {
                    outcomes[candidate] = Some(CandidateMatch::Conflict(MatchConflict {
                        candidate,
                        reason: MatchConflictReason::DuplicateClaim {
                            guid: self.entries[entry].guid,
                        },
                    }));
                }
            }
        }

        let matches = candidates
            .iter()
            .zip(outcomes)
            .enumerate()
            .map(|(index, (_, outcome))| match outcome {
                Some(outcome) => outcome,
                None => CandidateMatch::Existing(
                    self.entries[targets[index].expect("a claimed candidate has a target")].guid,
                ),
            })
            .collect();

        MatchReport {
            candidates: matches,
            missing: self
                .entries
                .iter()
                .enumerate()
                .filter(|(index, _)| !claimed[*index])
                .map(|(_, entry)| entry.guid)
                .collect(),
        }
    }
}

/// One asset a source file currently offers — the input to
/// [`ImportRecord::match_candidates`].
///
/// Deliberately shaped like a `gltf_source::GltfEntry` (kind, name, locator and
/// the optional guid read from `extras`) but free of any glTF dependency: the
/// asset core does not know formats.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportCandidate {
    /// What the source says the asset is.
    pub kind: AssetKind,
    /// The source's current display name.
    pub name: String,
    /// The slot the asset occupies in the source.
    pub locator: SourceLocator,
    /// The identity a previous export wrote into the source, if it survived.
    pub guid: Option<AssetGuid>,
}

/// How one candidate of a fresh source inventory relates to the record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CandidateMatch {
    /// The candidate is an asset the record already knows.
    Existing(AssetGuid),
    /// Nothing in the record names it; importing it would create a new asset.
    New,
    /// The source's claims disagree with the record; do not bind it silently.
    Conflict(MatchConflict),
}

/// One candidate whose identity could not be settled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchConflict {
    /// Index into the `candidates` slice passed to
    /// [`ImportRecord::match_candidates`].
    pub candidate: usize,
    /// What the disagreement is, for the dialog that asks the user.
    pub reason: MatchConflictReason,
}

/// Why a candidate could not be matched to a recorded entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MatchConflictReason {
    /// The candidate has the recorded asset's guid but a different kind.
    KindChanged {
        /// The asset identity the candidate claims.
        guid: AssetGuid,
        /// The kind the record has.
        recorded: AssetKind,
        /// The kind the source now says.
        source: AssetKind,
    },
    /// The guid names one entry and the locator names another.
    DisagreeingHints {
        /// The entry the candidate's guid names.
        guid: AssetGuid,
        /// The entry the candidate's locator names.
        by_locator: AssetGuid,
    },
    /// The candidate carries a guid the record has never seen, at a locator the
    /// record has.
    UnknownGuidAtKnownLocator {
        /// The locator that is already recorded.
        locator: SourceLocator,
    },
    /// Two candidates claim the same recorded entry.
    DuplicateClaim {
        /// The entry both candidates claim.
        guid: AssetGuid,
    },
}

/// The result of [`ImportRecord::match_candidates`]: one outcome per candidate
/// (in the same order) plus the recorded entries the source no longer offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MatchReport {
    /// Aligned by index with the candidates passed in.
    pub candidates: Vec<CandidateMatch>,
    /// Recorded entries no candidate claimed. Their assets are kept; only the
    /// link to the source is lost (source-lost), never a deletion.
    pub missing: Vec<AssetGuid>,
}

/// How the source and the asset relate since the last successful sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncState {
    /// Base, source and asset all agree: nothing to do.
    Synced,
    /// Only the source moved: apply the source's change (reimport).
    SourceChanged,
    /// Only the asset moved: write it back to the source (export).
    LocalChanged,
    /// Both sides changed to the same result: update the base.
    Converged,
    /// Both sides changed differently: ask the user rather than pick a winner.
    Conflict,
}

/// Classifies one imported asset by comparing its base with the current source
/// and the current asset.
///
/// The comparison is deliberately a *three-way* one: a fingerprint alone says
/// only "this differs from that", never which side is the edit. With the base
/// remembered in the [`ImportEntry`], exactly one side moved in the common
/// case and can be applied without asking; only both-sides-differently is a
/// [`SyncState::Conflict`].
pub fn classify(base: Fingerprint, source: Fingerprint, local: Fingerprint) -> SyncState {
    if source == base && local == base {
        SyncState::Synced
    } else if source != base && local == base {
        SyncState::SourceChanged
    } else if source == base && local != base {
        SyncState::LocalChanged
    } else if source == local {
        SyncState::Converged
    } else {
        SyncState::Conflict
    }
}

/// One source format's adapter into the project-asset import model.
///
/// The import ledger and its comparison rules are format-agnostic. A format
/// only knows how to read its own source bytes into [`SourceAsset`]s and how
/// to write edited values back into a copy of the source. Its files are declared
/// once as the type's `Source` file family.
pub trait SourceFormat: FileFamily {
    /// The canonical authoring value this format extracts.
    ///
    /// There is no engine-wide value union here: every source format keeps its
    /// own typed value, so two formats' representations cannot silently mix.
    type Value: Clone + PartialEq + Serialize + DeserializeOwned + 'static;

    /// The processor a legacy `Process` action in this format's source `.meta`
    /// names. Formats without one use `()`.
    type Processor: Process;

    /// The source-file extensions this format owns, without the leading dot.
    ///
    /// This reuses the extensions declared by the type's `Source` file family;
    /// an implementor only needs to override it if it wants something else.
    fn extensions(&self) -> &'static [&'static str] {
        Self::FAMILIES
            .iter()
            .find(|family| family.role == FileFamilyRole::Source)
            .map_or(&[], |family| family.extensions)
    }

    /// Reads the whole source, yielding every asset this build can materialize.
    ///
    /// Each result pairs the source's identity hints (kind, current name,
    /// locator, optional guid) with the value extracted for it. Kinds this
    /// format does not materialize are omitted.
    fn read(&self, bytes: &[u8]) -> Result<Vec<SourceAsset<Self::Value>>, String>;

    /// Writes edited values back into a copy of the source and returns the new
    /// source bytes.
    fn export(&self, bytes: &[u8], edits: &[SourceEdit<Self::Value>]) -> Result<Vec<u8>, String>;

    /// The materialized kinds this format can produce.
    fn kind_specs(&self) -> Vec<AssetKindSpec>;

    /// The materialization facts for one kind, if this format produces it.
    fn kind_spec(&self, kind: AssetKind) -> Option<AssetKindSpec> {
        self.kind_specs().into_iter().find(|spec| spec.kind == kind)
    }

    /// The kind of a value this format produced.
    fn value_kind(&self, value: &Self::Value) -> AssetKind;

    /// The semantic content fingerprint of one asset: its display name plus
    /// the canonical form of its value.
    fn fingerprint(&self, name: &str, value: &Self::Value) -> Fingerprint;
}

/// One asset a source currently offers: the identity hints the source carries
/// and the value extracted for it.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceAsset<V> {
    /// The source's candidate record: kind, current display name, source
    /// locator and the optional guid hint.
    pub candidate: ImportCandidate,
    /// The extracted canonical value.
    pub value: V,
}

/// One local value to write back into its source.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceEdit<V> {
    /// The durable identity of the asset the edit belongs to.
    pub guid: AssetGuid,
    /// The display name to write with the value.
    pub name: String,
    /// Where the asset lives inside the source.
    pub locator: SourceLocator,
    /// The edited value.
    pub value: V,
}

/// The runtime view of a materialized project-asset kind: what the import
/// driver needs to name its file, write its `.meta`, and find its loader.
///
/// Build it from a [`MaterialisedAsset`] implementation with
/// [`AssetKindSpec::of`], so every field comes from the type that owns the
/// asset; do not fill them with ad-hoc literals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetKindSpec {
    /// The semantic kind this spec describes.
    pub kind: AssetKind,
    /// The extension of its standalone asset file, without the leading dot.
    pub extension: &'static str,
    /// The stable project-asset type (`ProjectAssetType::PROJECT_ASSET_TYPE`).
    pub project_type: &'static str,
    /// The loader name recorded in the `.meta` `Load` action.
    pub loader_name: &'static str,
}

impl AssetKindSpec {
    /// The spec of a runtime asset type's materialized kind.
    pub fn of<A: MaterialisedAsset>() -> Self {
        Self {
            kind: A::KIND,
            extension: A::EXTENSION,
            project_type: <A as ProjectAssetType>::PROJECT_ASSET_TYPE,
            loader_name: <A::Loader as AssetLoader>::loader_name(),
        }
    }
}

/// A runtime asset type the import workflow can materialize from a source.
///
/// It ties the compile-time facts together: the semantic kind, its asset file
/// extension, its canonical authoring value, and the loader that reads that
/// value back. `ProjectAssetType` supplies the stable project-type name.
pub trait MaterialisedAsset: ProjectAssetType {
    /// The semantic kind of this asset.
    const KIND: AssetKind;
    /// The extension of its standalone asset file, without the leading dot.
    const EXTENSION: &'static str;
    /// The canonical authoring value stored in that file.
    type Value: Clone + PartialEq + Serialize + DeserializeOwned + 'static;
    /// The loader that reads that value back into `Self`.
    type Loader: AssetLoader<Settings = (), Asset = Self>;
}

/// One local asset file read through its project record.
///
/// This is the import driver's read model, not the runtime [`Asset`](crate::Asset)
/// trait and not the on-disk format: the value lives in the asset file, the guid
/// in its `.meta`, and the path is where that file is now.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalAsset<V> {
    /// The asset's persistent identity, read from its project record.
    pub guid: AssetGuid,
    /// Project-relative path of the asset file.
    pub path: String,
    /// What the asset is, semantically.
    pub kind: AssetKind,
    /// The value read from the asset file.
    pub value: V,
}

impl<V> LocalAsset<V> {
    /// What the asset is, semantically.
    #[allow(dead_code)]
    pub fn kind(&self) -> AssetKind {
        self.kind
    }
}

/// Every asset file the format can read, rebuilt from the project records.
///
/// The index is rebuilt from the filesystem on every load. It is a cache, not a
/// source of truth — the project records inside the `.meta` files are.
#[derive(Clone, Debug, Default)]
pub struct LocalAssetIndex<V> {
    assets: Vec<LocalAsset<V>>,
}

impl<V> LocalAssetIndex<V> {
    /// Rebuilds the index from project asset records whose type belongs to
    /// `format`'s materialized kinds.
    ///
    /// The shared [`AssetCatalog`] performs the identity/type checks before this
    /// index reads the values. Duplicate guids and records whose asset file
    /// vanished are therefore errors, not a choice of the first file in scan
    /// order.
    pub fn load<F>(format: &F, root: &Path) -> Result<Self, String>
    where
        F: SourceFormat<Value = V>,
    {
        let catalog = AssetCatalog::load(root).map_err(|error| error.to_string())?;
        let specs = format.kind_specs();
        let mut assets = Vec::new();
        for project_asset in catalog.assets() {
            let Some(spec) = specs
                .iter()
                .find(|spec| spec.project_type == project_asset.asset_type.as_str())
            else {
                continue;
            };
            let path = project_asset
                .path
                .to_str()
                .ok_or_else(|| format!("{}: non-UTF-8 asset path", project_asset.path.display()))?;
            assets.push(read_asset(format, root, path, *spec)?);
        }
        assets.sort_by(|left, right| left.path.cmp(&right.path));
        Ok(Self { assets })
    }

    /// Every asset, in the scan's path order.
    #[allow(dead_code)]
    pub fn assets(&self) -> &[LocalAsset<V>] {
        &self.assets
    }

    /// The asset with this identity, wherever its file currently is.
    pub fn get(&self, guid: AssetGuid) -> Option<&LocalAsset<V>> {
        self.assets.iter().find(|asset| asset.guid == guid)
    }
}

/// The result of a first import: the asset files just written and the record
/// that links them to their source.
#[derive(Clone, Debug, PartialEq)]
pub struct ImportedSource<V> {
    /// The assets this import created.
    pub assets: Vec<LocalAsset<V>>,
    /// The import record now in the source's `.meta` project record.
    pub record: ImportRecord,
}

fn read_project_record(root: &Path, asset: &str) -> Result<Option<ProjectRecord>, String> {
    let path = root.join(project_record_path(asset));
    match fs::read(&path) {
        Ok(bytes) => AssetMetaMinimal::deserialize(&bytes)
            .map(|meta| meta.project)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn default_source_meta<F: SourceFormat>() -> AssetMeta<(), F::Processor> {
    // A source file is not an asset. New imports do not opt into the retired
    // path-based processor pipeline; old files that still carry Process remain
    // readable through the typed compatibility action.
    AssetMeta::new(AssetAction::Ignore)
}

fn read_source_meta<F: SourceFormat>(
    root: &Path,
    source: &str,
) -> Result<AssetMeta<(), F::Processor>, String> {
    let path = root.join(project_record_path(source));
    match fs::read(&path) {
        Ok(bytes) => AssetMeta::<(), F::Processor>::deserialize(&bytes)
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(default_source_meta::<F>())
        }
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn write_source_meta<F: SourceFormat>(
    root: &Path,
    source: &str,
    meta: &AssetMeta<(), F::Processor>,
) -> Result<(), String> {
    write_atomic(
        &root.join(project_record_path(source)),
        &AssetMetaDyn::serialize(meta),
    )
}

/// The source's import record, or `None` before its first successful import.
pub fn read_import_record(root: &Path, source: &str) -> Result<Option<ImportRecord>, String> {
    Ok(read_project_record(root, source)?.and_then(|record| record.import_record))
}

fn save_import_record<F: SourceFormat>(
    root: &Path,
    source: &str,
    record: &ImportRecord,
) -> Result<(), String> {
    let mut meta = read_source_meta::<F>(root, source)?;
    let mut project_record;
    if let Some(existing) = meta.project.take() {
        project_record = existing;
    } else {
        project_record = ProjectRecord::for_source(record.clone());
    }
    project_record.import_record = Some(record.clone());
    meta.project = Some(project_record);
    write_source_meta::<F>(root, source, &meta)
}

/// Reads the value of one asset file and the identity from its project record.
fn read_asset<F: SourceFormat>(
    format: &F,
    root: &Path,
    relative: &str,
    spec: AssetKindSpec,
) -> Result<LocalAsset<F::Value>, String> {
    let path = root.join(relative);
    let record = read_project_record(root, relative)?
        .ok_or_else(|| format!("{}: the asset has no project record", path.display()))?;
    let identity = record.asset.ok_or_else(|| {
        format!(
            "{}: the project record has no asset identity",
            path.display()
        )
    })?;
    if identity.asset_type.as_str() != spec.project_type {
        return Err(format!(
            "{}: expected asset type `{}`, found `{}`",
            path.display(),
            spec.project_type,
            identity.asset_type
        ));
    }
    let guid = identity.guid;
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let value: F::Value =
        ron::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    let actual = format.value_kind(&value);
    if actual != spec.kind {
        return Err(format!(
            "{}: asset value is {:?}, expected {:?}",
            path.display(),
            actual,
            spec.kind
        ));
    }
    Ok(LocalAsset {
        guid,
        path: relative.to_owned(),
        kind: spec.kind,
        value,
    })
}

/// Writes one asset file and its project record.
fn write_asset_file<F: SourceFormat>(
    format: &F,
    root: &Path,
    relative: &str,
    guid: AssetGuid,
    kind: AssetKind,
    value: &F::Value,
) -> Result<(), String> {
    let spec = format
        .kind_spec(kind)
        .ok_or_else(|| format!("asset kind {kind:?} is not materialized by this format"))?;
    let path = root.join(relative);
    let text = ron::ser::to_string_pretty(value, ron::ser::PrettyConfig::default())
        .map_err(|error| error.to_string())?;
    write_atomic(&path, text.as_bytes())?;

    let mut meta = AssetMeta::<(), ()>::new(AssetAction::Load {
        loader: spec.loader_name.to_owned(),
        settings: (),
    });
    let mut record = ProjectRecord::for_asset(guid, AssetTypeId::new(spec.project_type));
    // Re-materialising an imported asset from its source must not erase the
    // Library origin carried by its existing project record.
    record.library = read_project_record(root, relative)
        .ok()
        .flatten()
        .and_then(|existing| existing.library);
    meta.project = Some(record);
    write_atomic(
        &root.join(project_record_path(relative)),
        &AssetMetaDyn::serialize(&meta),
    )
}

/// Rewrites only the value of an existing asset file; its record and loader
/// metadata stay put.
pub fn write_asset_value<V: serde::Serialize>(
    root: &Path,
    relative: &str,
    value: &V,
) -> Result<(), String> {
    let text = ron::ser::to_string_pretty(value, ron::ser::PrettyConfig::default())
        .map_err(|error| error.to_string())?;
    write_atomic(&root.join(relative), text.as_bytes())
}

/// Copies one asset value and its metadata while assigning a fresh GUID.
///
/// This is the primitive a future "Duplicate asset" action should call.
/// Copying the two files by hand would carry the same GUID and make the
/// catalog reject the project; a copy has its own identity. Loader settings
/// remain untouched, the source import ledger is never copied (a copy is not
/// another output of the old source), and references in other files still
/// point at the original asset.
#[allow(dead_code)] // the primitive lands before the project-panel Duplicate command
pub fn duplicate_asset_file(
    root: &Path,
    source: &str,
    destination: &str,
) -> Result<AssetGuid, String> {
    if source == destination {
        return Err("cannot duplicate an asset onto itself".to_owned());
    }

    let source_path = root.join(source);
    if !source_path.is_file() {
        return Err(format!("{}: asset file not found", source_path.display()));
    }
    let destination_path = root.join(destination);
    let destination_meta = root.join(project_record_path(destination));
    if destination_path.exists() || destination_meta.exists() {
        return Err(format!(
            "{}: the copy target already exists",
            destination_path.display()
        ));
    }

    let source_meta_path = root.join(project_record_path(source));
    let bytes = fs::read(&source_meta_path)
        .map_err(|error| format!("{}: {error}", source_meta_path.display()))?;
    let minimal = AssetMetaMinimal::deserialize(&bytes)
        .map_err(|error| format!("{}: {error}", source_meta_path.display()))?;
    let project = minimal
        .project
        .ok_or_else(|| format!("{}: no project record", source_meta_path.display()))?;
    let identity = project
        .asset
        .as_ref()
        .ok_or_else(|| format!("{}: source file is not an asset", source_path.display()))?;
    if project.import_record.is_some() {
        return Err(format!(
            "{}: a source ledger cannot be copied with an asset",
            source_meta_path.display()
        ));
    }

    let catalog = AssetCatalog::load(root).map_err(|error| error.to_string())?;
    let mut new_guid = AssetGuid::new();
    while catalog.get(new_guid).is_some() {
        new_guid = AssetGuid::new();
    }

    let text = std::str::from_utf8(&bytes)
        .map_err(|error| format!("{}: {error}", source_meta_path.display()))?;
    let old_guid = identity.guid;
    let needle = format!("guid: \"{old_guid}\"");
    if text.matches(&needle).count() != 1 {
        return Err(format!(
            "{}: expected exactly one asset guid field to rewrite",
            source_meta_path.display()
        ));
    }
    let updated = text.replacen(&needle, &format!("guid: \"{new_guid}\""), 1);
    let reparsed = AssetMetaMinimal::deserialize(updated.as_bytes())
        .map_err(|error| format!("{}: {error}", source_meta_path.display()))?;
    let new_identity = reparsed
        .project
        .and_then(|record| record.asset)
        .ok_or_else(|| "the copied metadata lost its asset identity".to_owned())?;
    if new_identity.guid != new_guid || new_identity.asset_type != identity.asset_type {
        return Err(format!(
            "{}: could not rewrite the asset identity",
            source_meta_path.display()
        ));
    }

    fs::copy(&source_path, &destination_path)
        .map_err(|error| format!("{}: {error}", destination_path.display()))?;
    if let Err(error) = write_atomic(&destination_meta, updated.as_bytes()) {
        let _ = fs::remove_file(&destination_path);
        return Err(error);
    }

    Ok(new_guid)
}

/// Makes a source-side entity name safe to use as one file name.
fn safe_file_part(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_control()
            || matches!(
                character,
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
            )
        {
            cleaned.push('_');
        } else {
            cleaned.push(character);
        }
    }
    let trimmed = cleaned.trim().trim_end_matches('.').trim();
    if trimmed.is_empty() {
        "Asset".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// A fresh path next to the source for a newly materialised asset.
///
/// The name is `source-stem.asset-name.<kind>` (for example
/// `Ball.Sphere.<extension>`), with a numeric suffix if that path already exists.
fn new_asset_path(root: &Path, source: &str, name: &str, extension: &str) -> String {
    let source_path = Path::new(source);
    let directory = source_path
        .parent()
        .map(|parent| parent.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let stem = source_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "Asset".to_owned());
    let base = format!("{stem}.{}", safe_file_part(name));
    let mut suffix = 0u32;
    loop {
        let file = if suffix == 0 {
            format!("{base}.{extension}")
        } else {
            format!("{base}.{suffix}.{extension}")
        };
        let relative = if directory.is_empty() && !source.starts_with('/') {
            file
        } else if directory == "." {
            file
        } else {
            format!("{directory}/{file}")
        };
        let absolute = root.join(&relative);
        if !absolute.exists() && !root.join(project_record_path(&relative)).exists() {
            return relative;
        }
        suffix += 1;
    }
}

/// First-imports a source's materializable assets as real asset files.
///
/// Each asset the format offers becomes its own asset file plus a `.meta`
/// carrying its identity. The source's `.meta` receives the [`ImportRecord`]
/// that references those guids.
pub fn import_source<F: SourceFormat>(
    format: &F,
    root: &Path,
    source: &str,
    bytes: &[u8],
) -> Result<ImportedSource<F::Value>, String> {
    if read_import_record(root, source)?.is_some() {
        return Err(format!(
            "`{source}` already has an import record; use reimport instead"
        ));
    }

    let extracted = format.read(bytes)?;
    if extracted.is_empty() {
        return Err(format!("`{source}` produces no assets"));
    }

    let mut assets = Vec::with_capacity(extracted.len());
    let mut entries = Vec::with_capacity(extracted.len());
    for asset in extracted {
        let SourceAsset { candidate, value } = asset;
        let kind = candidate.kind;
        let guid = candidate.guid.unwrap_or_else(AssetGuid::new);
        let spec = format
            .kind_spec(kind)
            .ok_or_else(|| format!("asset kind {kind:?} is not materialized by this format"))?;
        let path = new_asset_path(root, source, &candidate.name, spec.extension);
        write_asset_file(format, root, &path, guid, kind, &value)?;
        let base = format.fingerprint(&candidate.name, &value);
        entries.push(ImportEntry {
            guid,
            kind,
            name: candidate.name,
            locator: candidate.locator,
            base,
            source_lost: false,
        });
        assets.push(LocalAsset {
            guid,
            path,
            kind,
            value,
        });
    }

    let record = ImportRecord {
        source_fingerprint: Fingerprint::new(bytes),
        entries,
    };
    save_import_record::<F>(root, source, &record)?;

    Ok(ImportedSource { assets, record })
}

/// One planned reimport: what today's source, the asset and the base say about
/// one imported asset.
#[derive(Clone, Debug, PartialEq)]
pub struct ReimportItem {
    /// The existing asset identity, when there is one. A `New` candidate only
    /// has whatever guid hint the source carried.
    pub guid: Option<AssetGuid>,
    /// The asset's semantic kind.
    pub kind: AssetKind,
    /// The current source-side (or, for `Missing`, recorded) display name.
    pub name: String,
    /// The source slot the item occupies (or used to occupy).
    pub locator: SourceLocator,
    /// What the comparison decided.
    pub disposition: ReimportDisposition,
}

/// The outcome of comparing one asset's base, its current source value and its
/// local asset file.
#[derive(Clone, Debug, PartialEq)]
pub enum ReimportDisposition {
    /// Source, local and base all agree.
    Unchanged,
    /// Only the source changed: re-reading the source can update this asset.
    SourceChanged,
    /// Only the local asset changed: reimport must leave it alone (it needs an
    /// export).
    LocalChanged,
    /// Both sides reached the same value; only the base needs rebasing.
    Converged,
    /// Both sides changed differently: show the three values and ask the user.
    Conflict {
        /// Fingerprint at the last successful sync.
        base: Fingerprint,
        /// The value the source now offers.
        source: Fingerprint,
        /// The current local asset's value.
        local: Fingerprint,
    },
    /// The source offers an asset with no recorded identity: a new asset.
    New,
    /// A recorded asset the source no longer offers: keep the asset, mark the
    /// source link lost.
    Missing,
    /// The source's identity claims disagree with the record — never guess.
    IdentityConflict(MatchConflictReason),
    /// The record names an asset whose asset file is gone.
    LocalMissing,
}

/// A reimport plan: a pure comparison of a fresh source file against its
/// import record and the current asset files. It mutates nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct ReimportPlan {
    /// Project-relative source path.
    pub source: String,
    /// Fingerprint of the source bytes the plan was computed from.
    pub source_fingerprint: Fingerprint,
    /// Whether the source bytes differ from the record's last synced source.
    pub source_changed: bool,
    /// One item per candidate the source offers plus one per missing record
    /// entry, in source order then missing order.
    pub items: Vec<ReimportItem>,
}

impl ReimportPlan {
    /// Whether any item needs the user before anything may be applied.
    pub fn has_blocking_issues(&self) -> bool {
        self.items.iter().any(|item| {
            matches!(
                item.disposition,
                ReimportDisposition::Conflict { .. }
                    | ReimportDisposition::IdentityConflict(_)
                    | ReimportDisposition::LocalMissing
            )
        })
    }
}

/// Compares a fresh source file with its import record and the local asset
/// files (looked up by guid in `assets`).
pub fn plan_reimport<F: SourceFormat>(
    format: &F,
    assets: &LocalAssetIndex<F::Value>,
    record: &ImportRecord,
    source: &str,
    bytes: &[u8],
) -> Result<ReimportPlan, String> {
    let extracted = format.read(bytes)?;
    let candidates: Vec<ImportCandidate> = extracted
        .iter()
        .map(|asset| asset.candidate.clone())
        .collect();
    let source_fingerprints: Vec<Fingerprint> = extracted
        .iter()
        .map(|asset| format.fingerprint(&asset.candidate.name, &asset.value))
        .collect();

    let matched = record.match_candidates(&candidates);
    let mut items = Vec::with_capacity(matched.candidates.len() + matched.missing.len());

    for (index, outcome) in matched.candidates.iter().enumerate() {
        let candidate = &candidates[index];
        let source_fingerprint = source_fingerprints[index];
        let mut item = ReimportItem {
            guid: None,
            kind: candidate.kind,
            name: candidate.name.clone(),
            locator: candidate.locator.clone(),
            disposition: ReimportDisposition::New,
        };
        match outcome {
            CandidateMatch::Existing(guid) => {
                item.guid = Some(*guid);
                let entry = record
                    .entry(*guid)
                    .expect("a matched candidate always has a record entry");
                let local = assets
                    .get(*guid)
                    .map(|asset| format.fingerprint(&entry.name, &asset.value));
                item.disposition = match local {
                    None => ReimportDisposition::LocalMissing,
                    Some(local) => match classify(entry.base, source_fingerprint, local) {
                        SyncState::Synced => ReimportDisposition::Unchanged,
                        SyncState::SourceChanged => ReimportDisposition::SourceChanged,
                        SyncState::LocalChanged => ReimportDisposition::LocalChanged,
                        SyncState::Converged => ReimportDisposition::Converged,
                        SyncState::Conflict => ReimportDisposition::Conflict {
                            base: entry.base,
                            source: source_fingerprint,
                            local,
                        },
                    },
                };
            }
            CandidateMatch::New => {
                item.guid = candidate.guid;
            }
            CandidateMatch::Conflict(reason) => {
                item.disposition = ReimportDisposition::IdentityConflict(reason.reason.clone());
            }
        }
        items.push(item);
    }

    for guid in &matched.missing {
        let entry = record
            .entry(*guid)
            .expect("a missing guid always has a record entry");
        items.push(ReimportItem {
            guid: Some(*guid),
            kind: entry.kind,
            name: entry.name.clone(),
            locator: entry.locator.clone(),
            disposition: ReimportDisposition::Missing,
        });
    }

    Ok(ReimportPlan {
        source: source.to_owned(),
        source_fingerprint: Fingerprint::new(bytes),
        source_changed: Fingerprint::new(bytes) != record.source_fingerprint,
        items,
    })
}

/// What a clean reimport applied.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReimportApplied {
    /// Assets whose value was taken from the source and whose base moved to
    /// the new value.
    pub updated: Vec<AssetGuid>,
    /// Assets created for source entries that were new.
    pub added: Vec<AssetGuid>,
    /// Assets the source no longer offers; kept, marked source-lost.
    pub missing: Vec<AssetGuid>,
    /// Assets whose local file changed only; left alone for export.
    pub local_changed: Vec<AssetGuid>,
    /// Assets that already agreed with the source.
    pub unchanged: usize,
}

/// Applies a reimport when the plan has no blocking issue.
pub fn apply_reimport<F: SourceFormat>(
    format: &F,
    root: &Path,
    assets: &LocalAssetIndex<F::Value>,
    source: &str,
    bytes: &[u8],
) -> Result<ReimportApplied, String> {
    let record = read_import_record(root, source)?
        .ok_or_else(|| format!("`{source}` has no import record"))?;
    let plan = plan_reimport(format, assets, &record, source, bytes)?;
    if plan.has_blocking_issues() {
        return Err(format!(
            "`{source}` needs a decision before reimport can apply"
        ));
    }

    let extracted = format.read(bytes)?;
    let by_locator: HashMap<String, &SourceAsset<F::Value>> = extracted
        .iter()
        .map(|asset| (asset.candidate.locator.as_str().to_owned(), asset))
        .collect();

    let mut record = record;
    let old_record = record.clone();
    let mut applied = ReimportApplied::default();
    let mut staged_updates: Vec<(String, F::Value)> = Vec::new();
    let mut staged_files: Vec<(String, AssetGuid, AssetKind, F::Value)> = Vec::new();
    let mut rollback_values: Vec<(String, F::Value)> = Vec::new();
    let mut created_paths: Vec<String> = Vec::new();

    for item in &plan.items {
        if item.disposition == ReimportDisposition::New {
            let asset = by_locator.get(item.locator.as_str()).ok_or_else(|| {
                format!(
                    "`{source}` planned a new asset at `{}` that extraction did not find",
                    item.locator
                )
            })?;
            let new_guid = item.guid.unwrap_or_else(AssetGuid::new);
            if record.entry(new_guid).is_some() || assets.get(new_guid).is_some() {
                return Err(format!("asset guid {new_guid} is already in use"));
            }
            let kind = asset.candidate.kind;
            let spec = format
                .kind_spec(kind)
                .ok_or_else(|| format!("asset kind {kind:?} is not materialized by this format"))?;
            let path = new_asset_path(root, source, &asset.candidate.name, spec.extension);
            record.entries.push(ImportEntry {
                guid: new_guid,
                kind,
                name: asset.candidate.name.clone(),
                locator: item.locator.clone(),
                base: format.fingerprint(&asset.candidate.name, &asset.value),
                source_lost: false,
            });
            created_paths.push(path.clone());
            staged_files.push((path, new_guid, kind, asset.value.clone()));
            applied.added.push(new_guid);
            continue;
        }
        let Some(guid) = item.guid else {
            continue;
        };

        match &item.disposition {
            ReimportDisposition::Unchanged => {
                applied.unchanged += 1;
                if let Some(entry) = record.entries.iter_mut().find(|entry| entry.guid == guid) {
                    entry.source_lost = false;
                }
            }
            ReimportDisposition::LocalChanged => {
                applied.local_changed.push(guid);
            }
            ReimportDisposition::SourceChanged | ReimportDisposition::Converged => {
                let asset = by_locator.get(item.locator.as_str()).ok_or_else(|| {
                    format!(
                        "`{source}` planned a changed asset at `{}` that extraction did not find",
                        item.locator
                    )
                })?;
                let local = assets
                    .get(guid)
                    .ok_or_else(|| format!("asset {guid} has no asset file"))?;
                rollback_values.push((local.path.clone(), local.value.clone()));
                staged_updates.push((local.path.clone(), asset.value.clone()));

                if let Some(entry) = record.entries.iter_mut().find(|entry| entry.guid == guid) {
                    entry.name = asset.candidate.name.clone();
                    entry.base = format.fingerprint(&asset.candidate.name, &asset.value);
                    entry.source_lost = false;
                }
                applied.updated.push(guid);
            }
            ReimportDisposition::Missing => {
                if let Some(entry) = record.entries.iter_mut().find(|entry| entry.guid == guid) {
                    entry.source_lost = true;
                }
                applied.missing.push(guid);
            }
            ReimportDisposition::New
            | ReimportDisposition::Conflict { .. }
            | ReimportDisposition::IdentityConflict(_)
            | ReimportDisposition::LocalMissing => {
                unreachable!("a blocking disposition was rejected above")
            }
        }
    }

    record.source_fingerprint = plan.source_fingerprint;

    let commit = (|| -> Result<(), String> {
        for (path, value) in &staged_updates {
            write_asset_value(root, path, value)?;
        }
        for (path, guid, kind, value) in &staged_files {
            write_asset_file(format, root, path, *guid, *kind, value)?;
        }
        save_import_record::<F>(root, source, &record)
    })();
    if let Err(error) = commit {
        for (path, value) in &rollback_values {
            let _ = write_asset_value(root, path, value);
        }
        for path in &created_paths {
            let abs = root.join(path);
            let _ = fs::remove_file(&abs);
            let _ = fs::remove_file(root.join(project_record_path(path)));
        }
        let _ = save_import_record::<F>(root, source, &old_record);
        return Err(error);
    }

    Ok(applied)
}

/// The user's answer to a content conflict: take the source's value, or keep
/// the local value (which leaves a local-only change for export).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictDecision {
    /// Adopt the source's value and move the base to it.
    UseSource,
    /// Keep the local value. Move the base to the source value, so the next
    /// plan sees a `LocalChanged` item that an export can push.
    KeepLocal,
}

/// Resolves one `Conflict` item in a reimport plan according to the user's
/// decision.
pub fn resolve_conflict<F: SourceFormat>(
    format: &F,
    root: &Path,
    assets: &LocalAssetIndex<F::Value>,
    source: &str,
    bytes: &[u8],
    guid: AssetGuid,
    decision: ConflictDecision,
) -> Result<(), String> {
    let mut record = read_import_record(root, source)?
        .ok_or_else(|| format!("`{source}` has no import record"))?;
    let plan = plan_reimport(format, assets, &record, source, bytes)?;
    let item = plan
        .items
        .iter()
        .find(|item| item.guid == Some(guid))
        .ok_or_else(|| format!("`{source}` has no plan item for asset {guid}"))?;
    if !matches!(item.disposition, ReimportDisposition::Conflict { .. }) {
        return Err(format!(
            "asset {guid} is not a content conflict (it is {:?})",
            item.disposition
        ));
    }

    let extracted = format.read(bytes)?;
    let asset = extracted
        .iter()
        .find(|asset| asset.candidate.locator == item.locator)
        .ok_or_else(|| format!("source no longer has the value at `{}`", item.locator))?;
    let entry = record
        .entries
        .iter_mut()
        .find(|entry| entry.guid == guid)
        .ok_or_else(|| format!("`{source}` has no record entry for asset {guid}"))?;

    match decision {
        ConflictDecision::UseSource => {
            let local = assets
                .get(guid)
                .ok_or_else(|| format!("asset {guid} has no asset file"))?;
            write_asset_value(root, &local.path, &asset.value)?;
            entry.name = asset.candidate.name.clone();
            entry.base = format.fingerprint(&asset.candidate.name, &asset.value);
            entry.source_lost = false;
        }
        ConflictDecision::KeepLocal => {
            entry.base = format.fingerprint(&asset.candidate.name, &asset.value);
        }
    }
    record.source_fingerprint = plan.source_fingerprint;
    save_import_record::<F>(root, source, &record)?;
    Ok(())
}

/// The result of a successful export: the new source bytes and the assets whose
/// base moved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportedSource {
    /// The rewritten source bytes.
    pub bytes: Vec<u8>,
    /// The assets that were written back.
    pub exported: Vec<AssetGuid>,
}

/// Exports local-only changes of a source back into the source file.
pub fn export_source<F: SourceFormat>(
    format: &F,
    root: &Path,
    assets: &LocalAssetIndex<F::Value>,
    source: &str,
    bytes: &[u8],
) -> Result<ExportedSource, String> {
    let mut record = read_import_record(root, source)?
        .ok_or_else(|| format!("`{source}` has no import record"))?;
    let plan = plan_reimport(format, assets, &record, source, bytes)?;
    if plan.has_blocking_issues() {
        return Err(format!(
            "`{source}` needs a decision before export can apply"
        ));
    }

    let mut pending: Vec<(AssetGuid, SourceLocator, &LocalAsset<F::Value>)> = Vec::new();
    for item in &plan.items {
        match item.disposition {
            ReimportDisposition::Unchanged => {}
            ReimportDisposition::LocalChanged => {
                let guid = item
                    .guid
                    .ok_or_else(|| format!("`{source}` has a local change without a guid"))?;
                let local = assets
                    .get(guid)
                    .ok_or_else(|| format!("asset {guid} has no asset file"))?;
                pending.push((guid, item.locator.clone(), local));
            }
            _ => {
                return Err(format!(
                    "`{source}` has an unresolved source-side change before export"
                ));
            }
        }
    }

    if pending.is_empty() {
        return Ok(ExportedSource {
            bytes: bytes.to_vec(),
            exported: Vec::new(),
        });
    }

    let mut edits = Vec::with_capacity(pending.len());
    for (guid, locator, asset) in &pending {
        let name = record
            .entry(*guid)
            .map(|entry| entry.name.clone())
            .unwrap_or_default();
        edits.push(SourceEdit {
            guid: *guid,
            name,
            locator: locator.clone(),
            value: asset.value.clone(),
        });
    }
    let new_bytes = format.export(bytes, &edits)?;

    for (guid, _, asset) in &pending {
        if let Some(entry) = record.entries.iter_mut().find(|entry| entry.guid == *guid) {
            let base = format.fingerprint(&entry.name, &asset.value);
            entry.base = base;
            entry.source_lost = false;
        }
    }
    record.source_fingerprint = Fingerprint::new(&new_bytes);
    save_import_record::<F>(root, source, &record)?;

    Ok(ExportedSource {
        bytes: new_bytes,
        exported: pending.into_iter().map(|(guid, _, _)| guid).collect(),
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
    fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("{} has no file name", path.display()))?;
    let temp = path.with_file_name(format!(".{name}.tmp-{}", std::process::id()));
    fs::write(&temp, bytes).map_err(|error| format!("{}: {error}", temp.display()))?;
    fs::rename(&temp, path).map_err(|error| {
        let _ = fs::remove_file(&temp);
        format!("{}: {error}", path.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    impl FromStr for Fingerprint {
        type Err = ParseFingerprintError;

        fn from_str(s: &str) -> Result<Self, Self::Err> {
            let bytes = s.as_bytes();
            if bytes.len() != 64 {
                return Err(ParseFingerprintError);
            }
            let mut digest = [0u8; 32];
            for (index, pair) in bytes.chunks_exact(2).enumerate() {
                let pair = std::str::from_utf8(pair).map_err(|_| ParseFingerprintError)?;
                if !pair.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return Err(ParseFingerprintError);
                }
                digest[index] = u8::from_str_radix(pair, 16).map_err(|_| ParseFingerprintError)?;
            }
            Ok(Self(digest))
        }
    }

    fn fingerprint(seed: &[u8]) -> Fingerprint {
        Fingerprint::new(seed)
    }

    #[test]
    fn guid_is_a_stable_textual_identity() {
        let guid = AssetGuid::new();
        let text = guid.to_string();
        assert_eq!(text.parse::<AssetGuid>().unwrap(), guid);
        assert_eq!(AssetGuid::from_uuid(*guid.as_uuid()), guid);
        assert_ne!(AssetGuid::new(), AssetGuid::new());
    }

    #[test]
    fn asset_kind_round_trips_its_stable_name() {
        for kind in [
            AssetKind::Model,
            AssetKind::Mesh,
            AssetKind::Skeleton,
            AssetKind::AnimationClip,
            AssetKind::Material,
            AssetKind::Texture,
            AssetKind::Light,
            AssetKind::Camera,
        ] {
            assert_eq!(kind.as_str().parse::<AssetKind>().unwrap(), kind);
        }
        assert!("animation_clip".parse::<AssetKind>().is_ok());
        assert_eq!(
            "nope".parse::<AssetKind>(),
            Err(UnknownAssetKind("nope".to_owned()))
        );
    }

    #[test]
    fn fingerprint_is_stable_and_textual() {
        let value = fingerprint(b"hello");
        assert_eq!(value, fingerprint(b"hello"));
        assert_ne!(value, fingerprint(b"world"));
        assert_eq!(value.to_string().parse::<Fingerprint>().unwrap(), value);
        assert!("zz".parse::<Fingerprint>().is_err());
        assert!("00".parse::<Fingerprint>().is_err());
    }

    #[test]
    fn record_round_trips_through_ron() {
        let guid = AssetGuid::new();
        let record = ImportRecord {
            source_fingerprint: fingerprint(b"source"),
            entries: vec![ImportEntry {
                guid,
                kind: AssetKind::Mesh,
                name: "Body".to_owned(),
                locator: SourceLocator::from("mesh/0"),
                base: fingerprint(b"mesh"),
                source_lost: false,
            }],
        };
        let text = ron::to_string(&record).unwrap();
        assert_eq!(ron::from_str::<ImportRecord>(&text).unwrap(), record);
        assert_eq!(record.entry(guid).unwrap().locator.as_str(), "mesh/0");
        assert_eq!(
            record
                .entry_by_locator(&SourceLocator::from("mesh/0"))
                .unwrap()
                .guid,
            guid
        );
        assert!(record.entry(AssetGuid::new()).is_none());
    }

    #[test]
    fn classify_distinguishes_which_side_moved() {
        let base = fingerprint(b"base");
        let source = fingerprint(b"source");
        let local = fingerprint(b"local");

        assert_eq!(classify(base, base, base), SyncState::Synced);
        assert_eq!(classify(base, source, base), SyncState::SourceChanged);
        assert_eq!(classify(base, base, local), SyncState::LocalChanged);
        assert_eq!(classify(base, source, source), SyncState::Converged);
        assert_eq!(classify(base, source, local), SyncState::Conflict);
    }

    #[test]
    fn an_unchanged_source_does_not_create_a_conflict_when_both_match() {
        // A source resave that canonicalises to the same value after a local
        // edit: the source is back at base, the asset is still the edit.
        let base = fingerprint(b"base");
        let local = fingerprint(b"local");
        assert_eq!(classify(base, base, local), SyncState::LocalChanged);
    }

    fn mesh_entry(guid: AssetGuid, locator: &str) -> ImportEntry {
        ImportEntry {
            guid,
            kind: AssetKind::Mesh,
            name: "Body".to_owned(),
            locator: SourceLocator::from(locator),
            base: fingerprint(locator.as_bytes()),
            source_lost: false,
        }
    }

    fn candidate(kind: AssetKind, locator: &str, guid: Option<AssetGuid>) -> ImportCandidate {
        ImportCandidate {
            kind,
            name: "Body".to_owned(),
            locator: SourceLocator::from(locator),
            guid,
        }
    }

    #[test]
    fn a_locator_only_candidate_reuses_the_recorded_asset() {
        let guid = AssetGuid::new();
        let record = ImportRecord {
            source_fingerprint: fingerprint(b"source"),
            entries: vec![mesh_entry(guid, "mesh/0")],
        };
        let report = record.match_candidates(&[candidate(AssetKind::Mesh, "mesh/0", None)]);
        assert_eq!(report.candidates, [CandidateMatch::Existing(guid)]);
        assert!(report.missing.is_empty());
    }

    #[test]
    fn a_guid_keeps_the_match_after_the_locator_moves() {
        let guid = AssetGuid::new();
        let record = ImportRecord {
            source_fingerprint: fingerprint(b"source"),
            entries: vec![mesh_entry(guid, "mesh/0")],
        };
        let report = record.match_candidates(&[candidate(AssetKind::Mesh, "mesh/3", Some(guid))]);
        assert_eq!(report.candidates, [CandidateMatch::Existing(guid)]);
        assert!(report.missing.is_empty());
    }

    #[test]
    fn a_new_candidate_and_a_missing_entry_are_reported_as_such() {
        let gone = AssetGuid::new();
        let record = ImportRecord {
            source_fingerprint: fingerprint(b"source"),
            entries: vec![mesh_entry(gone, "mesh/0")],
        };
        let report = record.match_candidates(&[candidate(AssetKind::Mesh, "mesh/1", None)]);
        assert_eq!(report.candidates, [CandidateMatch::New]);
        assert_eq!(report.missing, [gone]);
    }

    #[test]
    fn a_changed_kind_is_a_conflict_not_a_match() {
        let guid = AssetGuid::new();
        let record = ImportRecord {
            source_fingerprint: fingerprint(b"source"),
            entries: vec![mesh_entry(guid, "mesh/0")],
        };
        let report = record.match_candidates(&[candidate(AssetKind::Material, "mesh/0", None)]);
        assert_eq!(
            report.candidates,
            [CandidateMatch::Conflict(MatchConflict {
                candidate: 0,
                reason: MatchConflictReason::KindChanged {
                    guid,
                    recorded: AssetKind::Mesh,
                    source: AssetKind::Material,
                },
            })]
        );
        assert_eq!(report.missing, [guid]);
    }

    #[test]
    fn a_guid_that_names_a_different_entry_than_the_locator_is_a_conflict() {
        let by_guid = AssetGuid::new();
        let by_locator = AssetGuid::new();
        let record = ImportRecord {
            source_fingerprint: fingerprint(b"source"),
            entries: vec![
                mesh_entry(by_guid, "mesh/0"),
                mesh_entry(by_locator, "mesh/1"),
            ],
        };
        let report =
            record.match_candidates(&[candidate(AssetKind::Mesh, "mesh/1", Some(by_guid))]);
        assert_eq!(
            report.candidates,
            [CandidateMatch::Conflict(MatchConflict {
                candidate: 0,
                reason: MatchConflictReason::DisagreeingHints {
                    guid: by_guid,
                    by_locator,
                },
            })]
        );
        assert_eq!(report.missing, [by_guid, by_locator]);
    }

    #[test]
    fn an_unknown_guid_on_a_known_locator_is_a_conflict() {
        let recorded = AssetGuid::new();
        let unknown = AssetGuid::new();
        let record = ImportRecord {
            source_fingerprint: fingerprint(b"source"),
            entries: vec![mesh_entry(recorded, "mesh/0")],
        };
        let report =
            record.match_candidates(&[candidate(AssetKind::Mesh, "mesh/0", Some(unknown))]);
        assert_eq!(
            report.candidates,
            [CandidateMatch::Conflict(MatchConflict {
                candidate: 0,
                reason: MatchConflictReason::UnknownGuidAtKnownLocator {
                    locator: SourceLocator::from("mesh/0"),
                },
            })]
        );
        assert_eq!(report.missing, [recorded]);
    }

    #[test]
    fn two_candidates_claiming_one_entry_are_both_conflicts() {
        let guid = AssetGuid::new();
        let record = ImportRecord {
            source_fingerprint: fingerprint(b"source"),
            entries: vec![mesh_entry(guid, "mesh/0")],
        };
        let report = record.match_candidates(&[
            candidate(AssetKind::Mesh, "mesh/1", Some(guid)),
            candidate(AssetKind::Mesh, "mesh/0", None),
        ]);
        for index in 0..2 {
            assert_eq!(
                report.candidates[index],
                CandidateMatch::Conflict(MatchConflict {
                    candidate: index,
                    reason: MatchConflictReason::DuplicateClaim { guid },
                })
            );
        }
        assert_eq!(report.missing, [guid]);
    }

    #[test]
    fn an_unknown_guid_without_a_locator_match_is_a_new_asset() {
        let gone = AssetGuid::new();
        let record = ImportRecord {
            source_fingerprint: fingerprint(b"source"),
            entries: vec![mesh_entry(gone, "mesh/0")],
        };
        let report = record.match_candidates(&[candidate(
            AssetKind::Mesh,
            "mesh/9",
            Some(AssetGuid::new()),
        )]);
        assert_eq!(report.candidates, [CandidateMatch::New]);
        assert_eq!(report.missing, [gone]);
    }

    #[test]
    fn an_empty_inventory_reports_every_recorded_asset_missing() {
        let guid = AssetGuid::new();
        let record = ImportRecord {
            source_fingerprint: fingerprint(b"source"),
            entries: vec![mesh_entry(guid, "mesh/0")],
        };
        let report = record.match_candidates(&[]);
        assert!(report.candidates.is_empty());
        assert_eq!(report.missing, [guid]);
    }
}

#[cfg(test)]
mod source_import_tests {
    use super::*;

    /// A source format that shares nothing with glTF: one u32 value per file.
    #[derive(Clone, Copy, Debug)]
    struct FakeFormat;

    const FAKE: FakeFormat = FakeFormat;

    #[kairos_file_family::file_family(
        id = "fake",
        extensions = ["fake"],
        search_aliases = [],
        icon = "",
        thumbnail = false,
        delete_confirm = true,
        open = system_default,
        create = &[],
        role = source
    )]
    impl kairos_file_family::FileFamily for FakeFormat {}

    impl SourceFormat for FakeFormat {
        type Value = u32;
        type Processor = ();

        fn read(&self, bytes: &[u8]) -> Result<Vec<SourceAsset<u32>>, String> {
            let value = std::str::from_utf8(bytes)
                .map_err(|error| error.to_string())?
                .trim()
                .parse::<u32>()
                .map_err(|error| error.to_string())?;
            Ok(vec![SourceAsset {
                candidate: ImportCandidate {
                    kind: AssetKind::Mesh,
                    name: "Fake".to_owned(),
                    locator: SourceLocator::new("fake/0"),
                    guid: None,
                },
                value,
            }])
        }

        fn export(&self, _bytes: &[u8], edits: &[SourceEdit<u32>]) -> Result<Vec<u8>, String> {
            let value = edits.last().map(|edit| edit.value).unwrap_or_default();
            Ok(value.to_string().into_bytes())
        }

        fn kind_specs(&self) -> Vec<AssetKindSpec> {
            vec![AssetKindSpec {
                kind: AssetKind::Mesh,
                extension: "fake",
                project_type: "mesh",
                loader_name: "fake_loader",
            }]
        }

        fn value_kind(&self, _value: &u32) -> AssetKind {
            AssetKind::Mesh
        }

        fn fingerprint(&self, name: &str, value: &u32) -> Fingerprint {
            Fingerprint::new(format!("{name}:{value}").as_bytes())
        }
    }

    #[test]
    fn the_import_driver_runs_without_gltf() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let source = "res/fake.fake";
        let imported = import_source(&FAKE, root, source, b"1").unwrap();
        assert_eq!(imported.assets[0].value, 1);
        let asset_path = imported.assets[0].path.clone();
        let guid = imported.assets[0].guid;

        let index = LocalAssetIndex::load(&FAKE, root).unwrap();
        assert_eq!(index.get(guid).unwrap().value, 1);

        write_asset_value(root, &asset_path, &7u32).unwrap();
        let index = LocalAssetIndex::load(&FAKE, root).unwrap();
        let record = read_import_record(root, source).unwrap().unwrap();
        let conflict = plan_reimport(&FAKE, &index, &record, source, b"2").unwrap();
        assert!(matches!(
            conflict.items[0].disposition,
            ReimportDisposition::Conflict { .. }
        ));

        resolve_conflict(
            &FAKE,
            root,
            &index,
            source,
            b"2",
            guid,
            ConflictDecision::UseSource,
        )
        .unwrap();
        assert_eq!(
            LocalAssetIndex::load(&FAKE, root)
                .unwrap()
                .get(guid)
                .unwrap()
                .value,
            2
        );

        write_asset_value(root, &asset_path, &9u32).unwrap();
        let index = LocalAssetIndex::load(&FAKE, root).unwrap();
        let record = read_import_record(root, source).unwrap().unwrap();
        let plan = plan_reimport(&FAKE, &index, &record, source, b"2").unwrap();
        assert!(matches!(
            plan.items[0].disposition,
            ReimportDisposition::LocalChanged
        ));
        let exported = export_source(&FAKE, root, &index, source, b"2").unwrap();
        assert_eq!(exported.bytes, b"9");
        assert_eq!(exported.exported, vec![guid]);
    }
}
