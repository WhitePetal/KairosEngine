//! Update planning for imported assets (§6.2–§6.3).
//!
//! An update is planned from the current library snapshot and the facts the
//! project catalog knows about each asset whose own `.meta` carries a Library
//! origin. The pure planner compares structure first, then runs the three-way
//! digest state machine; it never copies bytes, never writes `.meta` and never
//! picks a side in a conflict. `Take Library`, `Keep Local` and
//! `Save Local Copy then Take Library` are explicit choices the UI records and
//! the host executor consumes.

use std::collections::{BTreeMap, BTreeSet};

use kairos_asset::import::AssetGuid;
use kairos_asset::project::AssetTypeId;

use crate::contracts::DependencySpec;
use crate::decisions::{UpdateVerdict, classify_update};
use crate::digest::{EntryDigest, FileDigest, SourceFamilyDigest};
use crate::import::{ImportFileRole, LibraryOrigin};
use crate::index::EntryMatch;
use crate::index::{LibraryEntry, LibraryRevision, LibrarySnapshot};
use crate::manifest::{LibraryId, LibraryPath};

/// Exact local bytes reviewed for an update. The EntryDigest deliberately
/// excludes tags, provenance and formatting, which also need write protection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpdateLocalFiles {
    /// Absent when only the sidecar remains.
    pub value: Option<FileDigest>,
    /// The complete project record and loading definition.
    pub meta: FileDigest,
}

/// The project facts the update planner needs for one asset with an origin in
/// the library being checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateAssetFacts {
    /// The project asset's durable GUID (also the library entry's GUID).
    pub guid: AssetGuid,
    /// The project asset's current stable type.
    pub asset_type: AssetTypeId,
    /// The project-relative path where the asset currently lives.
    pub path: LibraryPath,
    /// Exact project file digests, when the sidecar was available for review.
    pub local_files: Option<UpdateLocalFiles>,
    /// The local EntryDigest, or `None` when the file/type could not be read.
    pub digest: Option<EntryDigest>,
    /// The origin and update baseline stored in the asset's own `.meta`.
    pub origin: LibraryOrigin,
    /// The local hard dependency edges, when the type contract could compute
    /// them. `None` means structure cannot be verified and an in-place update
    /// must not be attempted.
    pub dependencies: Option<Vec<DependencySpec>>,
    /// Whether the `.meta` loader/processor kind differs from the library's
    /// current entry (settings changes are not structural).
    pub loader_changed: bool,
}

/// One file an update would copy from the library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateFilePlan {
    /// Path below the library content root.
    pub source: LibraryPath,
    /// Project-relative path to rewrite (the asset's current local path).
    pub target: LibraryPath,
    /// Exact-byte digest verified before writing.
    pub digest: FileDigest,
    /// Asset value or its `.meta` sidecar.
    pub role: ImportFileRole,
    /// The entry this file belongs to.
    pub entry: AssetGuid,
}

/// One origin-backed project asset's update state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateEntryPlan {
    /// The durable identity shared by the project asset and the library entry.
    pub guid: AssetGuid,
    /// The current project type.
    pub asset_type: AssetTypeId,
    /// The asset's current project-relative path.
    pub path: LibraryPath,
    /// The current library entry path, when the library still offers the GUID.
    pub library_path: Option<LibraryPath>,
    /// Every conflicting library path when the GUID is ambiguous.
    pub conflicting_paths: Vec<LibraryPath>,
    /// Exact project file digests, when the sidecar was available for review.
    pub local_files: Option<UpdateLocalFiles>,
    /// The local EntryDigest, when it could be computed.
    pub local: Option<EntryDigest>,
    /// The library's current EntryDigest, when it is usable.
    pub current: Option<EntryDigest>,
    /// The baseline stored in the project `.meta`.
    pub base: EntryDigest,
    /// The baseline revision stored in the project `.meta`.
    pub revision: LibraryRevision,
    /// The origin carried by the project `.meta`.
    pub origin: LibraryOrigin,
    /// The three-way classification.
    pub verdict: UpdateVerdict,
    /// Whether a structural fact (type, dependency edges, imported source
    /// family) changed and therefore blocks an in-place update.
    pub structure_changed: bool,
    /// Whether the library entry can currently be copied (importable and has
    /// both its asset and `.meta` files in the snapshot).
    pub library_entry_usable: bool,
    /// Files the host would copy when this entry takes the library version.
    pub files: Vec<UpdateFilePlan>,
}

impl UpdateEntryPlan {
    /// Unusable or ambiguous library entries cannot authorize replacement.
    pub fn can_reimport(&self) -> bool {
        self.verdict == UpdateVerdict::NeedsReimport
            && self.library_entry_usable
            && self.local.is_some()
            && self.current.is_some()
            && self.origin.asset == self.guid
            && self.origin.source == self.guid
    }

    /// Whether this entry requires an explicit conflict choice before it can
    /// be applied.
    pub fn needs_choice(&self) -> bool {
        matches!(self.verdict, UpdateVerdict::Conflict)
    }

    /// Restoration is opt-in. An unreadable value or unknown contract does
    /// not prove absence, even when its digest is unavailable.
    pub fn can_restore(&self) -> bool {
        self.verdict == UpdateVerdict::LocalMissing
            && self.local_files.is_some_and(|files| files.value.is_none())
            && self.local.is_none()
            && self.origin.source == self.guid
            && self.origin.asset == self.guid
            && self.library_entry_usable
            && self
                .current
                .is_some_and(|current| current.version() == self.base.version())
            && !self.structure_changed
    }

    /// Explicit choices only apply to the row for which they were offered.
    pub fn accepts_choice(&self, choice: &UpdateChoice) -> bool {
        matches!(
            self.verdict,
            UpdateVerdict::Conflict | UpdateVerdict::LibraryMissing | UpdateVerdict::LocalMissing
        ) && self.action(Some(choice)).is_some()
    }

    /// The action the host would apply for this entry given the user's choice.
    pub fn action(&self, choice: Option<&UpdateChoice>) -> Option<UpdateAction> {
        match self.verdict {
            UpdateVerdict::FastForward => Some(UpdateAction::CopyLibrary),
            UpdateVerdict::Converged => Some(UpdateAction::AdvanceBase),
            UpdateVerdict::Conflict => match choice {
                Some(UpdateChoice::TakeLibrary) => Some(UpdateAction::CopyLibrary),
                Some(UpdateChoice::KeepLocal) => Some(UpdateAction::AdvanceBase),
                Some(UpdateChoice::SaveLocalCopy) => {
                    Some(UpdateAction::SaveLocalCopyThenCopyLibrary)
                }
                _ => None,
            },
            UpdateVerdict::LocalMissing
                if choice == Some(&UpdateChoice::RestoreMissing) && self.can_restore() =>
            {
                Some(UpdateAction::CopyLibrary)
            }
            UpdateVerdict::LibraryMissing => match choice {
                Some(UpdateChoice::ClearOrigin) => Some(UpdateAction::ClearOrigin),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether the plan has work for this entry with the user's choice.
    pub fn has_work(&self, choice: Option<&UpdateChoice>) -> bool {
        self.action(choice).is_some()
    }
}

/// What an explicit user choice asks the update executor to do for a conflict
/// or a vanished library entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum UpdateChoice {
    /// Replace the local asset (and `.meta` definition) with the library
    /// version, keeping the current project path.
    TakeLibrary,
    /// Keep the local bytes but advance the origin base to the library's
    /// current digest so the same library version is not offered again.
    KeepLocal,
    /// First save the local modification as a new-GUID local copy without
    /// provenance, then replace the original GUID with the library version.
    SaveLocalCopy,
    /// Drop the provenance from a project asset whose library no longer offers
    /// its GUID (the file itself stays).
    ClearOrigin,
    /// Recreate the absent value at its recorded path without overwriting.
    RestoreMissing,
}

/// The concrete action the host applies for one entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateAction {
    /// Copy the library asset value and `.meta` (with refreshed provenance) to
    /// the asset's current project path.
    CopyLibrary,
    /// Keep the local bytes and advance the `.meta` baseline to the library's
    /// current digest/revision.
    AdvanceBase,
    /// Copy the local asset to a new-GUID local copy with provenance removed,
    /// then take the library version for the original GUID.
    SaveLocalCopyThenCopyLibrary,
    /// Remove the Library provenance while keeping the project file.
    ClearOrigin,
}

/// A blocker that prevents applying any part of the update plan.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UpdateBlocker {
    /// A single-entry request must never fall back to the full library.
    MissingOrigin(AssetGuid),
    /// The snapshot's checked-in index is stale; refresh or repair it first.
    StaleSnapshot,
    /// A required asset or `.meta` file is missing from the snapshot file table.
    MissingLibraryFile {
        /// Missing library-relative path.
        path: LibraryPath,
        /// The entry that needs it.
        entry: AssetGuid,
    },
}

impl UpdateBlocker {
    /// One readable line for the update dialog.
    pub fn message(&self) -> String {
        match self {
            Self::MissingOrigin(guid) => {
                format!("The project no longer has a matching library origin for {guid}.")
            }
            Self::StaleSnapshot => String::from(
                "the library index is stale; refresh or repair it before checking for updates",
            ),
            Self::MissingLibraryFile { path, entry } => {
                format!("{path} is missing from the library snapshot (needed by {entry})")
            }
        }
    }
}

/// A single asset check always includes siblings from its imported source
/// ledger. The current library may already have split or regrouped the family.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdateScope {
    #[default]
    Library,
    Asset(AssetGuid),
}

impl UpdateScope {
    /// Shared by the host before content reads and the pure planner.
    pub fn includes(self, origin: &LibraryOrigin, selected: Option<&LibraryOrigin>) -> bool {
        match self {
            Self::Library => true,
            Self::Asset(guid) => selected.is_some_and(|target| {
                target.asset == guid
                    && target.library == origin.library
                    && (origin.asset == guid
                        || (target.source_base.is_some()
                            && origin.source_base == target.source_base))
            }),
        }
    }
}

/// The pure update plan shown by the update dialog and consumed by the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdatePlan {
    /// Must be preserved during refresh, confirm and concurrent-edit recovery.
    pub scope: UpdateScope,
    /// The library being checked.
    pub library: LibraryId,
    /// The library's display name at planning time.
    pub library_name: String,
    /// The snapshot revision the plan was built from.
    pub revision: LibraryRevision,
    /// One row for every origin in the reviewed scope.
    pub entries: Vec<UpdateEntryPlan>,
    /// Blockers that prevent applying any part of the plan.
    pub blockers: Vec<UpdateBlocker>,
}

impl UpdatePlan {
    /// Whether there is anything to apply with the current choices.
    pub fn has_work(&self, choices: &BTreeMap<AssetGuid, UpdateChoice>) -> bool {
        self.applied_entries(choices).next().is_some()
    }

    /// Whether the user may confirm the plan.
    pub fn can_apply(&self, choices: &BTreeMap<AssetGuid, UpdateChoice>) -> bool {
        self.blockers.is_empty() && self.has_work(choices)
    }

    /// Families whose members cannot be committed together yet. Group by
    /// the imported baseline, even when the library's current family changed.
    pub fn deferred_families(
        &self,
        choices: &BTreeMap<AssetGuid, UpdateChoice>,
    ) -> BTreeSet<SourceFamilyDigest> {
        self.entries
            .iter()
            .filter_map(|entry| {
                let family = entry.origin.source_base?;
                let ready = match entry.verdict {
                    UpdateVerdict::UpToDate | UpdateVerdict::LocalOnly => true,
                    _ => entry.has_work(choices.get(&entry.guid)),
                };
                (!ready).then_some(family)
            })
            .collect()
    }

    /// The entries that will be changed with the current choices.
    pub fn applied_entries(
        &self,
        choices: &BTreeMap<AssetGuid, UpdateChoice>,
    ) -> impl Iterator<Item = (&UpdateEntryPlan, UpdateAction)> {
        let deferred = self.deferred_families(choices);
        self.entries.iter().filter_map(move |entry| {
            if entry
                .origin
                .source_base
                .is_some_and(|family| deferred.contains(&family))
            {
                return None;
            }
            entry
                .action(choices.get(&entry.guid))
                .map(|action| (entry, action))
        })
    }

    /// Counts of what confirming would do, by action.
    pub fn work_summary(&self, choices: &BTreeMap<AssetGuid, UpdateChoice>) -> UpdateWorkSummary {
        let mut summary = UpdateWorkSummary::default();
        for (_, action) in self.applied_entries(choices) {
            match action {
                UpdateAction::CopyLibrary => summary.take_library += 1,
                UpdateAction::AdvanceBase => summary.advance_base += 1,
                UpdateAction::SaveLocalCopyThenCopyLibrary => {
                    summary.save_copy += 1;
                    summary.take_library += 1;
                }
                UpdateAction::ClearOrigin => summary.clear_origin += 1,
            }
        }
        summary
    }
}

/// Counts shown on the update dialog's apply button.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UpdateWorkSummary {
    /// Entries whose asset file/definition will be replaced from the library.
    pub take_library: usize,
    /// Entries whose local bytes stay but whose `.meta` base is advanced.
    pub advance_base: usize,
    /// Entries that first save a local copy.
    pub save_copy: usize,
    /// Origins that will be cleared because the library no longer offers them.
    pub clear_origin: usize,
}

impl UpdateWorkSummary {
    /// Total number of entries touched.
    pub fn total(&self) -> usize {
        self.take_library + self.advance_base + self.clear_origin
    }

    /// Whether there is no work.
    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }
}

/// Plans an update for every origin-backed project asset that names the
/// snapshot's library.
///
/// The returned plan is deterministic for the same inputs: entries are sorted
/// by local path and GUID, and file paths follow the library's current entry
/// while targets keep the asset's current project path.
pub fn plan_update(snapshot: &LibrarySnapshot, assets: &[UpdateAssetFacts]) -> UpdatePlan {
    plan_scoped_update(snapshot, assets, UpdateScope::Library)
}

/// Restrict the plan itself, including blockers, to the requested scope.
pub fn plan_scoped_update(
    snapshot: &LibrarySnapshot,
    assets: &[UpdateAssetFacts],
    scope: UpdateScope,
) -> UpdatePlan {
    let mut plan = UpdatePlan {
        scope,
        library: snapshot.manifest.id,
        library_name: snapshot.manifest.name.clone(),
        revision: snapshot.revision.clone(),
        entries: Vec::new(),
        blockers: Vec::new(),
    };
    if snapshot.index_state == crate::index::IndexState::Stale {
        plan.blockers.push(UpdateBlocker::StaleSnapshot);
        return plan;
    }

    let selected = match scope {
        UpdateScope::Library => None,
        UpdateScope::Asset(guid) => {
            let Some(asset) = assets.iter().find(|a| {
                a.guid == guid && a.origin.asset == guid && a.origin.library == plan.library
            }) else {
                plan.blockers.push(UpdateBlocker::MissingOrigin(guid));
                return plan;
            };
            Some(&asset.origin)
        }
    };
    let mut facts: Vec<&UpdateAssetFacts> = assets
        .iter()
        .filter(|asset| {
            asset.origin.library == snapshot.manifest.id && scope.includes(&asset.origin, selected)
        })
        .collect();
    facts.sort_by(|left, right| {
        left.path
            .cmp(&right.path)
            .then_with(|| left.guid.cmp(&right.guid))
    });

    // Missing local rows (e.g. a deleted member and its sidecar) must
    // not make a partial family appear complete.
    let tracked: BTreeMap<_, _> = facts
        .iter()
        .filter_map(|asset| asset.origin.source_base.map(|base| (asset.guid, base)))
        .collect();
    let incomplete: BTreeSet<_> = snapshot
        .source_families
        .iter()
        .filter(|family| {
            family
                .members
                .iter()
                .any(|guid| tracked.get(guid) != Some(&family.digest))
        })
        .map(|family| family.digest)
        .collect();
    for asset in facts {
        let (entry, conflicting_paths) = match snapshot.lookup_entry(asset.guid) {
            EntryMatch::Unique(entry) => (Some(entry), Vec::new()),
            EntryMatch::Missing => (None, Vec::new()),
            EntryMatch::Ambiguous(paths) => (None, paths.to_vec()),
        };
        let current = entry.and_then(|entry| entry.digest);
        let usable = entry
            .is_some_and(|entry| snapshot.entry_is_importable(entry) && entry.digest.is_some());
        let mut structure_changed = entry.is_none();
        if let Some(entry) = entry {
            structure_changed = structure_changed
                || entry.asset_type != asset.asset_type
                || asset.loader_changed
                || path_extension(&entry.path) != path_extension(&asset.path)
                || !same_dependencies(asset.dependencies.as_deref(), &entry.dependencies)
                || source_family_changed(asset, entry)
                || asset
                    .origin
                    .source_base
                    .is_some_and(|family| incomplete.contains(&family));
        }
        let verdict = if !conflicting_paths.is_empty() {
            UpdateVerdict::LibraryAmbiguous
        } else if entry.is_some() && !usable {
            // The library still has the GUID, but its entry cannot be copied
            // (bad `.meta`, missing dependency, unsupported type...). It is not
            // "library missing"; an explicit re-import has to resolve it.
            UpdateVerdict::NeedsReimport
        } else {
            classify_update(
                &asset.origin.base,
                asset.digest.as_ref(),
                current.as_ref(),
                structure_changed,
            )
        };
        let mut row = UpdateEntryPlan {
            guid: asset.guid,
            asset_type: asset.asset_type.clone(),
            path: asset.path.clone(),
            library_path: entry.map(|entry| entry.path.clone()),
            conflicting_paths,
            local_files: asset.local_files,
            local: asset.digest,
            current,
            base: asset.origin.base,
            revision: asset.origin.revision.clone(),
            origin: asset.origin.clone(),
            verdict,
            structure_changed,
            library_entry_usable: usable,
            files: Vec::new(),
        };
        if usable
            && (row.can_restore()
                || matches!(
                    verdict,
                    UpdateVerdict::FastForward | UpdateVerdict::Conflict
                ))
            && let Some(entry) = entry
        {
            let meta_source = entry.path.with_suffix(".meta");
            match snapshot.file(&entry.path) {
                Some(file) => row.files.push(UpdateFilePlan {
                    source: entry.path.clone(),
                    target: asset.path.clone(),
                    digest: file.digest,
                    role: ImportFileRole::Asset,
                    entry: asset.guid,
                }),
                None => plan.blockers.push(UpdateBlocker::MissingLibraryFile {
                    path: entry.path.clone(),
                    entry: asset.guid,
                }),
            }
            match snapshot.file(&meta_source) {
                Some(file) => row.files.push(UpdateFilePlan {
                    source: meta_source,
                    target: asset.path.with_suffix(".meta"),
                    digest: file.digest,
                    role: ImportFileRole::Meta,
                    entry: asset.guid,
                }),
                None => plan.blockers.push(UpdateBlocker::MissingLibraryFile {
                    path: meta_source,
                    entry: asset.guid,
                }),
            }
        }
        plan.entries.push(row);
    }
    plan.blockers.sort();
    plan.blockers.dedup();
    plan
}

fn same_dependencies(local: Option<&[DependencySpec]>, library: &[DependencySpec]) -> bool {
    let Some(local) = local else {
        return false;
    };
    let mut local = local.to_vec();
    let mut library = library.to_vec();
    local.sort();
    library.sort();
    local == library
}

fn source_family_changed(asset: &UpdateAssetFacts, entry: &LibraryEntry) -> bool {
    // Only an imported source-family block is tracked by `.meta`. A library
    // entry that carries a source family the project never imported remains a
    // plain content update; it does not silently start importing that block.
    match asset.origin.source_base {
        Some(base) => entry.source_family != Some(base),
        None => false,
    }
}

/// The file suffix of a portable path, ASCII case-insensitive. A changed file
/// kind (for example `.mat` to `.material`) is structural even though the
/// library may have kept the same AssetTypeId.
fn path_extension(path: &LibraryPath) -> String {
    let name = path.as_str().rsplit('/').next().unwrap_or(path.as_str());
    name.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

/// Builds a `LibraryOrigin` with a new library baseline while preserving the
/// asset/source identity and optional source-family baseline.
pub fn advanced_origin(
    origin: &LibraryOrigin,
    base: EntryDigest,
    revision: LibraryRevision,
) -> LibraryOrigin {
    LibraryOrigin {
        base,
        revision,
        ..origin.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest::{ContentDigest, SourceFamilyDigest};
    use crate::index::{IndexState, LibraryEntry, LibraryFile, LibraryRevision, LibrarySnapshot};
    use crate::manifest::{LibraryId, LibraryManifest};

    fn digest(seed: u8) -> EntryDigest {
        EntryDigest::v1(
            &AssetTypeId::new("material"),
            ContentDigest::Bytes([seed; 32]),
            b"definition",
        )
    }

    fn entry(guid: AssetGuid, path: &str, digest: Option<EntryDigest>) -> LibraryEntry {
        LibraryEntry {
            guid,
            asset_type: AssetTypeId::new("material"),
            path: LibraryPath::parse(path).unwrap(),
            digest,
            dependencies: Vec::new(),
            source_family: None,
            importable: digest.is_some(),
        }
    }

    fn snapshot(library: LibraryId, entries: Vec<LibraryEntry>) -> LibrarySnapshot {
        let manifest = LibraryManifest {
            format_version: 1,
            id: library,
            name: String::from("Harbor Kit"),
            icon: None,
            description: None,
            content_root: LibraryPath::parse("res").unwrap(),
            authors: Vec::new(),
            license: None,
        };
        let files = entries
            .iter()
            .flat_map(|entry| {
                [
                    LibraryFile {
                        path: entry.path.clone(),
                        digest: crate::digest::FileDigest::from_digest([1; 32]),
                        tags: Vec::new(),
                    },
                    LibraryFile {
                        path: entry.path.with_suffix(".meta"),
                        digest: crate::digest::FileDigest::from_digest([2; 32]),
                        tags: Vec::new(),
                    },
                ]
            })
            .collect();
        LibrarySnapshot::new(crate::index::SnapshotData {
            resolved_icon: None,
            manifest,
            revision: LibraryRevision::new("rev-2"),
            entries,
            source_families: Vec::new(),
            files,
            directories: Vec::new(),
            diagnostics: Vec::new(),
            index_state: IndexState::Fresh,
        })
    }

    fn facts(guid: AssetGuid, library: LibraryId, base: EntryDigest) -> UpdateAssetFacts {
        UpdateAssetFacts {
            local_files: None,
            guid,
            asset_type: AssetTypeId::new("material"),
            path: LibraryPath::parse("res/env/materials/brick.mat").unwrap(),
            digest: Some(base),
            origin: LibraryOrigin {
                asset: guid,
                library,
                source: guid,
                base,
                revision: LibraryRevision::new("rev-1"),
                source_base: None,
            },
            dependencies: Some(Vec::new()),
            loader_changed: false,
        }
    }

    #[test]
    fn only_a_verified_absent_value_is_restorable_and_only_by_explicit_choice() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let snapshot = snapshot(library, vec![entry(guid, "brick.mat", Some(digest(2)))]);
        let mut asset = facts(guid, library, digest(1));
        asset.digest = None;
        let choices = BTreeMap::from([(guid, UpdateChoice::RestoreMissing)]);
        let plan = |asset: &UpdateAssetFacts| plan_update(&snapshot, std::slice::from_ref(asset));
        assert!(!plan(&asset).can_apply(&choices));
        asset.local_files = Some(UpdateLocalFiles {
            value: None,
            meta: FileDigest::from_bytes(b"meta"),
        });
        let ready = plan(&asset);
        assert!(!ready.can_apply(&BTreeMap::new()));
        assert!(!ready.can_apply(&BTreeMap::from([(guid, UpdateChoice::TakeLibrary)])));
        assert!(ready.can_apply(&choices));
        assert_eq!(ready.entries[0].files.len(), 2);
        asset.loader_changed = true;
        assert!(!plan(&asset).can_apply(&choices));
        asset.loader_changed = false;
        asset.origin.source = AssetGuid::new();
        assert!(!plan(&asset).can_apply(&choices));
        asset.origin.source = guid;
        asset.dependencies = None;
        assert!(!plan(&asset).can_apply(&choices));
    }

    #[test]
    fn fast_forward_keeps_the_project_path_and_plans_asset_plus_meta() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let base = digest(1);
        let snapshot = snapshot(
            library,
            vec![entry(guid, "materials/brick.mat", Some(digest(2)))],
        );
        let plan = plan_update(&snapshot, &[facts(guid, library, base)]);
        assert!(plan.blockers.is_empty());
        let entry = &plan.entries[0];
        assert_eq!(entry.verdict, UpdateVerdict::FastForward);
        assert_eq!(entry.files.len(), 2);
        assert!(
            entry
                .files
                .iter()
                .all(|file| file.target.as_str().starts_with("res/env/materials/"))
        );
        assert_eq!(entry.action(None), Some(UpdateAction::CopyLibrary));
        assert!(plan.can_apply(&BTreeMap::new()));
    }

    #[test]
    fn a_conflict_requires_a_choice_and_each_choice_maps_to_one_action() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let base = digest(1);
        let snapshot = snapshot(
            library,
            vec![entry(guid, "materials/brick.mat", Some(digest(2)))],
        );
        let mut facts = facts(guid, library, base);
        facts.digest = Some(digest(3));
        let plan = plan_update(&snapshot, &[facts]);
        let entry = &plan.entries[0];
        assert_eq!(entry.verdict, UpdateVerdict::Conflict);
        assert!(!plan.can_apply(&BTreeMap::new()));
        let choices = |choice| {
            let mut map = BTreeMap::new();
            map.insert(guid, choice);
            map
        };
        assert!(plan.can_apply(&choices(UpdateChoice::TakeLibrary)));
        assert_eq!(
            entry.action(Some(&UpdateChoice::TakeLibrary)),
            Some(UpdateAction::CopyLibrary)
        );
        assert_eq!(
            entry.action(Some(&UpdateChoice::KeepLocal)),
            Some(UpdateAction::AdvanceBase)
        );
        assert_eq!(
            entry.action(Some(&UpdateChoice::SaveLocalCopy)),
            Some(UpdateAction::SaveLocalCopyThenCopyLibrary)
        );
        let summary = plan.work_summary(&choices(UpdateChoice::SaveLocalCopy));
        assert_eq!(summary.take_library, 1);
        assert_eq!(summary.save_copy, 1);
    }

    #[test]
    fn converged_advances_the_base_without_copying_library_bytes() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let base = digest(1);
        let snapshot = snapshot(
            library,
            vec![entry(guid, "materials/brick.mat", Some(digest(2)))],
        );
        let mut facts = facts(guid, library, base);
        facts.digest = Some(digest(2));
        let plan = plan_update(&snapshot, &[facts]);
        let entry = &plan.entries[0];
        assert_eq!(entry.verdict, UpdateVerdict::Converged);
        assert!(entry.files.is_empty());
        assert_eq!(entry.action(None), Some(UpdateAction::AdvanceBase));
        assert!(plan.can_apply(&BTreeMap::new()));
    }

    #[test]
    fn structure_changes_are_reimport_not_an_in_place_content_update() {
        use crate::contracts::DependencySpec;

        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let base = digest(1);
        let mut library_entry = entry(guid, "materials/brick.mat", Some(digest(2)));
        library_entry.dependencies = vec![DependencySpec::Asset {
            guid: AssetGuid::new(),
            expected_type: AssetTypeId::new("shader"),
        }];
        let snapshot = snapshot(library, vec![library_entry]);
        let plan = plan_update(&snapshot, &[facts(guid, library, base)]);
        assert_eq!(plan.entries[0].verdict, UpdateVerdict::NeedsReimport);
        assert!(plan.entries[0].structure_changed);
        assert!(plan.entries[0].files.is_empty());
        assert!(!plan.can_apply(&BTreeMap::new()));
    }

    #[test]
    fn a_changed_loader_kind_or_file_kind_is_structural() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let base = digest(1);
        let library_snapshot = snapshot(
            library,
            vec![entry(guid, "materials/brick.material", Some(digest(2)))],
        );
        let mut facts = facts(guid, library, base);
        facts.path = LibraryPath::parse("res/env/materials/brick.mat").unwrap();
        let plan = plan_update(&library_snapshot, &[facts.clone()]);
        assert_eq!(plan.entries[0].verdict, UpdateVerdict::NeedsReimport);
        assert!(plan.entries[0].structure_changed);

        let snapshot = snapshot(
            library,
            vec![entry(guid, "materials/brick.mat", Some(digest(2)))],
        );
        facts.loader_changed = true;
        let plan = plan_update(&snapshot, &[facts]);
        assert_eq!(plan.entries[0].verdict, UpdateVerdict::NeedsReimport);
        assert!(plan.entries[0].structure_changed);
    }

    #[test]
    fn an_imported_source_family_that_changed_needs_reimport_but_an_unimported_one_does_not_block()
    {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let base = digest(1);
        let mut library_entry = entry(guid, "materials/brick.mat", Some(digest(2)));
        library_entry.source_family = Some(SourceFamilyDigest::v1(
            &crate::digest::FileDigest::from_digest([9; 32]),
            &kairos_asset::import::ImportRecord::new(
                kairos_asset::import::Fingerprint::from_bytes([4; 32]),
            ),
        ));
        let snapshot = snapshot(library, vec![library_entry]);
        // No source_base in `.meta`: the optional block was never imported.
        let plan = plan_update(&snapshot, &[facts(guid, library, base)]);
        assert_eq!(plan.entries[0].verdict, UpdateVerdict::FastForward);

        let mut imported = facts(guid, library, base);
        imported.origin.source_base = Some(SourceFamilyDigest::v1(
            &crate::digest::FileDigest::from_digest([8; 32]),
            &kairos_asset::import::ImportRecord::new(
                kairos_asset::import::Fingerprint::from_bytes([4; 32]),
            ),
        ));
        let plan = plan_update(&snapshot, &[imported]);
        assert_eq!(plan.entries[0].verdict, UpdateVerdict::NeedsReimport);
    }

    #[test]
    fn source_group_waits_for_all_choices_without_blocking_independent_assets() {
        let library = LibraryId::new();
        let a = AssetGuid::new();
        let b = AssetGuid::new();
        let unrelated = AssetGuid::new();
        let family = SourceFamilyDigest::v1(
            &FileDigest::from_digest([9; 32]),
            &kairos_asset::import::ImportRecord::new(
                kairos_asset::import::Fingerprint::from_bytes([4; 32]),
            ),
        );
        let mut snapshot = snapshot(
            library,
            vec![
                entry(a, "a.mat", Some(digest(2))),
                entry(b, "b.mat", Some(digest(2))),
                entry(unrelated, "other.mat", Some(digest(2))),
            ],
        );
        snapshot.source_families.push(crate::SourceFamily {
            source: LibraryPath::parse("model.glb").unwrap(),
            digest: family,
            members: vec![a, b],
        });
        for e in &mut snapshot.entries[..2] {
            e.source_family = Some(family);
        }
        let mut first = facts(a, library, digest(1));
        first.origin.source_base = Some(family);
        let mut second = facts(b, library, digest(1));
        second.path = LibraryPath::parse("res/b.mat").unwrap();
        second.origin.source_base = Some(family);
        second.digest = Some(digest(3));
        let mut other = facts(unrelated, library, digest(1));
        other.path = LibraryPath::parse("res/other.mat").unwrap();
        let mut rows = vec![first, second];
        let plan = plan_update(&snapshot, &rows);
        let mut choices = BTreeMap::new();
        assert!(!plan.can_apply(&choices));
        assert!(plan.work_summary(&choices).is_empty());
        rows.push(other);
        let scope = UpdateScope::Asset(a);
        let single = plan_scoped_update(&snapshot, &rows, scope);
        assert_eq!(single.entries.len(), 2);
        assert!(!single.can_apply(&choices));
        assert_eq!(
            single
                .work_summary(&BTreeMap::from([(b, UpdateChoice::KeepLocal)]))
                .total(),
            2
        );
        let missing = plan_scoped_update(&snapshot, &rows[1..], scope);
        assert_eq!(missing.blockers, vec![UpdateBlocker::MissingOrigin(a)]);
        assert!(missing.entries.is_empty());
        let independent = plan_scoped_update(&snapshot, &rows, UpdateScope::Asset(unrelated));
        assert_eq!(independent.entries.len(), 1);
        assert_eq!(independent.entries[0].guid, unrelated);
        let plan = plan_update(&snapshot, &rows);
        assert!(plan.can_apply(&choices));
        assert_eq!(
            plan.applied_entries(&choices)
                .map(|(entry, _)| entry.guid)
                .collect::<Vec<_>>(),
            vec![unrelated]
        );
        choices.insert(b, UpdateChoice::KeepLocal);
        let summary = plan.work_summary(&choices);
        assert_eq!((summary.take_library, summary.advance_base), (2, 1));

        // Structural or missing members cannot be resolved by a stale choice.
        rows[1].loader_changed = true;
        let plan = plan_update(&snapshot, &rows);
        assert_eq!(plan.work_summary(&choices).total(), 1);
        let incomplete = plan_update(&snapshot, &rows[..1]);
        assert!(!incomplete.can_apply(&choices));
    }

    #[test]
    fn duplicate_guid_never_offers_to_clear_a_live_origin() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let snapshot = snapshot(
            library,
            vec![
                entry(guid, "a.mat", Some(digest(1))),
                entry(guid, "b.mat", Some(digest(2))),
            ],
        );
        let plan = plan_update(&snapshot, &[facts(guid, library, digest(1))]);
        let choices = BTreeMap::from([(guid, UpdateChoice::ClearOrigin)]);
        assert_eq!(plan.entries[0].verdict, UpdateVerdict::LibraryAmbiguous);
        assert_eq!(
            plan.entries[0]
                .conflicting_paths
                .iter()
                .map(LibraryPath::as_str)
                .collect::<Vec<_>>(),
            ["a.mat", "b.mat"]
        );
        assert!(!plan.can_apply(&choices));
        assert!(plan.applied_entries(&choices).next().is_none());
    }

    #[test]
    fn a_vanished_library_entry_keeps_the_local_file_and_offers_clear_origin() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let base = digest(1);
        let snapshot = snapshot(library, Vec::new());
        let plan = plan_update(&snapshot, &[facts(guid, library, base)]);
        let entry = &plan.entries[0];
        assert_eq!(entry.verdict, UpdateVerdict::LibraryMissing);
        assert_eq!(entry.action(None), None);
        assert_eq!(
            entry.action(Some(&UpdateChoice::ClearOrigin)),
            Some(UpdateAction::ClearOrigin)
        );
        let mut choices = BTreeMap::new();
        choices.insert(guid, UpdateChoice::ClearOrigin);
        assert!(plan.can_apply(&choices));
    }

    #[test]
    fn a_stale_snapshot_blocks_every_update() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let base = digest(1);
        let mut snapshot = snapshot(
            library,
            vec![entry(guid, "materials/brick.mat", Some(digest(2)))],
        );
        snapshot.index_state = IndexState::Stale;
        let plan = plan_update(&snapshot, &[facts(guid, library, base)]);
        assert_eq!(plan.blockers, vec![UpdateBlocker::StaleSnapshot]);
        assert!(!plan.can_apply(&BTreeMap::new()));
    }

    #[test]
    fn assets_from_another_library_are_ignored() {
        let library = LibraryId::new();
        let other = LibraryId::new();
        let guid = AssetGuid::new();
        let snapshot = snapshot(
            library,
            vec![entry(guid, "materials/brick.mat", Some(digest(2)))],
        );
        let plan = plan_update(&snapshot, &[facts(guid, other, digest(1))]);
        assert!(plan.entries.is_empty());
    }
}
