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

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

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
            digest[index] = u8::from_str_radix(pair, 16).map_err(|_| ParseFingerprintError)?;
        }
        Ok(Self(digest))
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

#[cfg(test)]
mod tests {
    use super::*;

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
