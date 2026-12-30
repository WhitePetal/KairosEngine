//! Import planning and the Library provenance plan.
//!
//! An import is planned from the metadata snapshot before any asset byte is
//! fetched or written. The plan resolves the selected entries' hard dependency
//! closure, adds the optional source-family blocks, maps every file below the
//! chosen project directory, checks the project's GUID and path collisions and
//! records whether the local asset already satisfies an entry.
//!
//! The planner is pure: it receives the project facts collected by the host and
//! never touches the file system. Execution is a host concern. The host writes
//! the editable asset's Library provenance (identity plus the update baseline)
//! into its own `.meta` project record through `kairos_asset`'s optional
//! `ProjectRecord.library` field; nothing in this pure planner reads or writes
//! that file.

mod choices;
mod reimport;
pub use choices::{ImportApproval, ImportChoice, ImportConflict, local_copy_path};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kairos_asset::import::AssetGuid;
use kairos_asset::project::AssetTypeId;
use serde::{Deserialize, Serialize};

use crate::contracts::DependencySpec;
use crate::decisions::{ImportCollision, LocalAssetFacts, classify_import};
use crate::digest::{EntryDigest, FileDigest, SourceFamilyDigest};
use crate::index::EntryMatch;
use crate::index::{IndexState, LibraryEntry, LibraryRevision, LibrarySnapshot, SourceFamily};
use crate::manifest::{LibraryId, LibraryPath};

/// A project-relative directory an import may write into.
///
/// The empty string is the project root. Parsing normalises `\` to `/` and
/// strips surrounding slashes so the dialog can accept the common Windows form
/// without changing the stored portable spelling. `.` and `..`, drive prefixes
/// and hidden or reserved top-level directories are refused.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ImportDestination(String);

impl ImportDestination {
    /// Parses a project-relative destination directory.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.chars().any(|character| character == '\0') {
            return Err(String::from("the destination contains a NUL byte"));
        }
        if text.chars().any(|character| character.is_control()) {
            return Err(String::from(
                "the destination cannot contain control characters or newlines",
            ));
        }
        let normalised = text.replace('\\', "/");
        if normalised.starts_with('/') {
            return Err(String::from(
                "the destination must be relative to the project",
            ));
        }
        if normalised.contains(':') {
            return Err(String::from(
                "the destination must be a project-relative directory, not a drive or URL",
            ));
        }
        let trimmed = normalised.trim_matches('/');
        if trimmed.is_empty() {
            return Ok(Self(String::new()));
        }
        for segment in trimmed.split('/') {
            if segment.is_empty() {
                return Err(String::from(
                    "the destination contains an empty path segment",
                ));
            }
            if segment == "." || segment == ".." {
                return Err(String::from(
                    "the destination cannot contain `.` or `..` segments",
                ));
            }
            if segment.starts_with('.') {
                return Err(String::from(
                    "the destination cannot be inside a hidden directory",
                ));
            }
        }
        let first = trimmed.split('/').next().unwrap_or_default();
        if first.eq_ignore_ascii_case("Library") || first.eq_ignore_ascii_case("target") {
            return Err(String::from(
                "the destination cannot be the protected Library or target directory",
            ));
        }
        // Validate the exact portable path via the same rules the library uses.
        crate::manifest::LibraryPath::parse(trimmed)
            .map_err(|error| format!("invalid import destination: {error}"))?;
        Ok(Self(trimmed.to_owned()))
    }

    /// The normalised project-relative directory text (`""` for the root).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this destination is the project root.
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// Joins a library-relative path below this destination.
    pub fn join(&self, source: &LibraryPath) -> Result<LibraryPath, String> {
        if self.0.is_empty() {
            Ok(source.clone())
        } else {
            LibraryPath::parse(&format!("{}/{}", self.0, source.as_str()))
                .map_err(|error| format!("invalid import target: {error}"))
        }
    }
}

impl fmt::Display for ImportDestination {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.0.is_empty() {
            f.write_str("Project root")
        } else {
            f.write_str(&self.0)
        }
    }
}

/// What the project knows about one existing local asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectAssetFacts {
    /// The local durable identity.
    pub guid: AssetGuid,
    /// The existing local asset's stable type.
    pub asset_type: AssetTypeId,
    /// The existing local asset's project-relative path.
    pub path: LibraryPath,
    /// The local EntryDigest, or `None` when the host could not compute it.
    /// A missing digest blocks a GUID collision instead of guessing.
    pub digest: Option<EntryDigest>,
    /// The Library origin already carried by this asset's own `.meta`, if any.
    pub origin: Option<LibraryOrigin>,
}

/// Facts the host reads from the project before planning an import.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectImportFacts {
    /// Only the local ledgers reached from a re-import's selected family.
    pub source_families: Vec<SourceFamily>,
    /// Exact fingerprints for existing paths eligible for replacement.
    pub local_files: BTreeMap<LibraryPath, FileDigest>,
    /// Existing project assets, keyed by GUID in the planner.
    pub assets: Vec<ProjectAssetFacts>,
    /// Every existing project-relative file and directory that could collide
    /// with a target path (hidden files inside ordinary directories included).
    pub existing_paths: Vec<LibraryPath>,
    /// The subset of `existing_paths` that are files. A file in a planned
    /// target's parent position blocks the directory that import would need.
    pub existing_file_paths: Vec<LibraryPath>,
    /// Whether the target file system compares names case-insensitively.
    pub case_insensitive: bool,
}

/// One asset's Library origin and update baseline, stored in its own `.meta`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LibraryOrigin {
    /// The local project's AssetGuid.
    pub asset: AssetGuid,
    /// The library the asset came from.
    pub library: LibraryId,
    /// The library-side source GUID. Usually equal to `asset`; kept separate so
    /// a future localisation operation can preserve the original lineage.
    pub source: AssetGuid,
    /// The entry digest at the last successful import/update/publish.
    pub base: EntryDigest,
    /// The library revision at the last successful import/update/publish.
    pub revision: LibraryRevision,
    /// The source-family digest when that optional block was imported.
    pub source_base: Option<SourceFamilyDigest>,
}

/// Why an entry entered the closure.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ImportRole {
    /// One of the entries the user selected.
    Requested,
    /// Reached through a hard AssetRef edge.
    Dependency,
    /// Pulled in by an included source-family block.
    SourceFamilyMember,
}

/// Whether the local project already satisfies the entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ImportDisposition {
    /// The file bytes and `.meta` will be copied.
    Copy,
    /// Replace a verified, origin-backed member at its existing project path.
    Reimport,
    /// Take the library value after reserving a separate local copy.
    Replace,
    /// Explicitly attach or switch the origin on an identical local entry.
    SetOrigin,
    /// Same GUID, same type, same digest, no provenance: leave it alone and do
    /// not write provenance implicitly.
    AlreadyPresent,
    /// Already present with provenance to this library: no bytes are copied,
    /// but the asset's `.meta` origin baseline is refreshed.
    AlreadyPresentFromLibrary,
}

impl ImportDisposition {
    pub fn copies_bytes(self) -> bool {
        matches!(self, Self::Copy | Self::Reimport | Self::Replace)
    }
}

/// Explicit authority carried through preview, destination changes and execution.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ImportMode {
    #[default]
    Import,
    Reimport(Box<LibraryOrigin>),
    Resolve(BTreeMap<AssetGuid, ImportApproval>),
}

/// What one copied file is in the plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ImportFileRole {
    /// An entry's asset file.
    Asset,
    /// An entry's `.meta` sidecar.
    Meta,
    /// A source-family source file.
    Source,
    /// A source-family source `.meta` sidecar.
    SourceMeta,
}

/// One entry in the resolved import closure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportEntryPlan {
    /// The entry's durable GUID (unchanged by import).
    pub guid: AssetGuid,
    /// The entry's stable asset type.
    pub asset_type: AssetTypeId,
    /// Path below the library content root.
    pub source_path: LibraryPath,
    /// Target path below the project root.
    pub target_path: LibraryPath,
    /// Versioned content + definition digest recorded as the origin base.
    pub digest: EntryDigest,
    /// Why the entry is in the plan.
    pub role: ImportRole,
    /// Whether its bytes are copied or the local copy is already satisfied.
    pub disposition: ImportDisposition,
    /// The optional source-family digest this entry belongs to.
    pub source_family: Option<SourceFamilyDigest>,
}

/// One file copied into the project by an import.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportFilePlan {
    /// Path below the library content root.
    pub source: LibraryPath,
    /// Project-relative destination path.
    pub target: LibraryPath,
    /// Exact-byte digest verified before writing.
    pub digest: FileDigest,
    /// Whether this is an asset, its `.meta`, or a source-family file.
    pub role: ImportFileRole,
    /// The entry this file belongs to, when it is not a family source block.
    pub entry: Option<AssetGuid>,
    /// The source family this file belongs to, when it is optional block data.
    pub family: Option<SourceFamilyDigest>,
}

/// Why an import plan cannot be executed.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ImportBlocker {
    ResolutionConflict {
        guid: AssetGuid,
        reason: String,
    },
    /// The confirmed origin, member identities or local bytes no longer agree.
    ReimportConflict {
        guid: AssetGuid,
        reason: String,
    },
    /// The selection did not name any entry.
    EmptySelection,
    /// No entry in the snapshot has this GUID.
    UnknownEntry {
        guid: AssetGuid,
    },
    /// More than one snapshot entry claims this GUID.
    DuplicateEntry {
        guid: AssetGuid,
    },
    /// The snapshot's checked-in index is stale; its entries are not trustworthy.
    StaleSnapshot,
    /// The entry itself is marked not importable (bad `.meta`, unsafe type...).
    NotImportable {
        guid: AssetGuid,
        path: LibraryPath,
        reason: String,
    },
    /// A dependency target is not in this snapshot.
    MissingDependency {
        from: AssetGuid,
        dependency: AssetGuid,
    },
    /// A dependency target is not importable.
    DependencyNotImportable {
        from: AssetGuid,
        dependency: AssetGuid,
        reason: String,
    },
    /// A dependency resolved to the wrong asset type.
    DependencyTypeMismatch {
        from: AssetGuid,
        dependency: AssetGuid,
        expected: AssetTypeId,
        actual: AssetTypeId,
    },
    /// An unknown dependency kind cannot be checked and must fail closed.
    UnsupportedDependency {
        from: AssetGuid,
    },
    /// The entry has no EntryDigest, so no base can be recorded.
    MissingDigest {
        guid: AssetGuid,
        path: LibraryPath,
    },
    /// The snapshot file table does not contain a required file.
    MissingLibraryFile {
        path: LibraryPath,
        needed_by: String,
    },
    /// A source family names a member that is not in this snapshot.
    MissingSourceFamilyMember {
        source: LibraryPath,
        member: AssetGuid,
    },
    /// A source family's source or `.meta` file is not in the snapshot.
    MissingSourceFamilyFile {
        source: LibraryPath,
        path: LibraryPath,
    },
    /// An existing local asset with this GUID cannot be classified because its
    /// digest could not be computed.
    LocalDigestUnavailable {
        guid: AssetGuid,
        path: LibraryPath,
        reason: String,
    },
    /// The GUID exists locally with a different type: identity conflict.
    TypeConflict {
        guid: AssetGuid,
        local_path: LibraryPath,
        local_type: AssetTypeId,
        incoming_type: AssetTypeId,
    },
    /// Same GUID, different digest, already from this library: this needs the
    /// explicit Update / Re-import path instead of a plain Import.
    NeedsUpdateOrReimport {
        guid: AssetGuid,
        path: LibraryPath,
    },
    /// Same GUID, different digest, no usable base: replacing needs an explicit
    /// confirmation / backup path not offered by plain Import.
    ReplaceNeedsConfirmation {
        guid: AssetGuid,
        path: LibraryPath,
    },
    /// Same GUID, same digest, but provenance names another library.
    OtherLibraryOrigin {
        guid: AssetGuid,
        path: LibraryPath,
        origin: LibraryId,
    },
    /// The destination or one mapped target path is not a portable relative path.
    InvalidTargetPath {
        message: String,
    },
    /// Two mapped files collide with each other or an existing project path.
    TargetPathConflict {
        path: LibraryPath,
        existing_guid: Option<AssetGuid>,
    },
    /// Two planned files map to the same target.
    DuplicateTargetPath {
        path: LibraryPath,
    },
}

impl ImportBlocker {
    /// Whether the blocker comes from the chosen project destination rather
    /// than from the library closure itself. A user may pick another destination
    /// to resolve these, so the pre-import asset list still allows Import.
    pub fn is_destination_dependent(&self) -> bool {
        matches!(
            self,
            Self::InvalidTargetPath { .. }
                | Self::TargetPathConflict { .. }
                | Self::DuplicateTargetPath { .. }
        )
    }

    /// One readable line for the import dialog.
    pub fn message(&self) -> String {
        match self {
            Self::ResolutionConflict { guid, reason } => format!("Cannot resolve {guid}. {reason}"),
            Self::ReimportConflict { guid, reason } => format!("Cannot re-import {guid}. {reason}"),
            Self::EmptySelection => String::from("select at least one library entry to import"),
            Self::UnknownEntry { guid } => {
                format!("the selected entry {guid} is not in the library snapshot")
            }
            Self::DuplicateEntry { guid } => {
                format!("the library snapshot lists GUID {guid} more than once")
            }
            Self::StaleSnapshot => {
                String::from("the library index is stale; repair or refresh it before importing")
            }
            Self::NotImportable { guid, path, reason } => {
                format!("{path} ({guid}) cannot be imported: {reason}")
            }
            Self::MissingDependency { from, dependency } => {
                format!("{from} depends on {dependency}, which is not in this library snapshot")
            }
            Self::DependencyNotImportable {
                from,
                dependency,
                reason,
            } => format!("{from} depends on {dependency}, which cannot be imported: {reason}"),
            Self::DependencyTypeMismatch {
                from,
                dependency,
                expected,
                actual,
            } => format!(
                "{from} expects dependency {dependency} to be {expected}, but it is {actual}"
            ),
            Self::UnsupportedDependency { from } => {
                format!("{from} declares a dependency kind this editor cannot verify")
            }
            Self::MissingDigest { guid, path } => {
                format!("{path} ({guid}) has no EntryDigest in the snapshot")
            }
            Self::MissingLibraryFile { path, needed_by } => {
                format!("{path} is missing from the library snapshot (needed by {needed_by})")
            }
            Self::MissingSourceFamilyMember { source, member } => {
                format!(
                    "source family {source} names member {member}, which is not in the snapshot"
                )
            }
            Self::MissingSourceFamilyFile { source, path } => {
                format!("source family {source} is missing its file {path}")
            }
            Self::LocalDigestUnavailable { guid, path, reason } => {
                format!("cannot compare existing local asset {path} ({guid}): {reason}")
            }
            Self::TypeConflict {
                guid,
                local_path,
                local_type,
                incoming_type,
            } => format!(
                "GUID {guid} is already {local_type} at {local_path}, but this library entry is {incoming_type}"
            ),
            Self::NeedsUpdateOrReimport { guid, path } => format!(
                "GUID {guid} ({path}) is already imported from this library at another version; use Check for Updates or Re-import"
            ),
            Self::ReplaceNeedsConfirmation { guid, path } => format!(
                "GUID {guid} ({path}) exists locally with different content and no matching base; replacing it needs an explicit confirmation"
            ),
            Self::OtherLibraryOrigin { guid, path, origin } => format!(
                "GUID {guid} ({path}) already came from another library ({origin}); import will not silently re-attach it"
            ),
            Self::InvalidTargetPath { message } => message.clone(),
            Self::TargetPathConflict {
                path,
                existing_guid,
            } => match existing_guid {
                Some(guid) => format!("target path {path} already belongs to asset {guid}"),
                None => format!("target path {path} already exists in the project"),
            },
            Self::DuplicateTargetPath { path } => {
                format!("more than one imported file maps to {path}")
            }
        }
    }
}

/// The pure import plan the dialog shows and the host executes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportPlan {
    pub mode: ImportMode,
    pub conflicts: BTreeMap<AssetGuid, ImportConflict>,
    pub local_copies: BTreeMap<AssetGuid, LibraryPath>,
    /// Exact preconditions for in-place writes. Every other target must be new.
    pub overwrites: BTreeMap<LibraryPath, FileDigest>,
    /// The source library identity.
    pub library: LibraryId,
    /// The source library display name at planning time.
    pub library_name: String,
    /// The exact snapshot revision the plan was built from.
    pub revision: LibraryRevision,
    /// The requested entry GUIDs in request order, de-duplicated.
    pub selection: Vec<AssetGuid>,
    /// The project-relative directory for new arrivals.
    pub destination: ImportDestination,
    /// Whether optional source-family blocks were included.
    pub include_source_families: bool,
    /// Entries in the resolved closure (selected, dependencies, family members).
    pub entries: Vec<ImportEntryPlan>,
    /// Files to copy, sorted by target path.
    pub files: Vec<ImportFilePlan>,
    /// Library origins to write into `.meta` records after all files succeed.
    pub origins: Vec<LibraryOrigin>,
    /// Whether writing `origins` changes existing `.meta` provenance.
    pub provenance_changed: bool,
    /// Everything that blocks execution.
    pub blockers: Vec<ImportBlocker>,
}

impl ImportPlan {
    /// Whether execution must be refused.
    pub fn is_blocked(&self) -> bool {
        !self.blockers.is_empty()
    }

    /// Blockers that come from the library closure and cannot be fixed by
    /// choosing another project destination.
    pub fn closure_blockers(&self) -> impl Iterator<Item = &ImportBlocker> {
        self.blockers
            .iter()
            .filter(|blocker| !blocker.is_destination_dependent())
    }

    /// Blockers caused by the current destination path mapping.
    pub fn destination_blockers(&self) -> impl Iterator<Item = &ImportBlocker> {
        self.blockers
            .iter()
            .filter(|blocker| blocker.is_destination_dependent())
    }

    /// Whether the closure itself cannot be imported regardless of destination.
    pub fn closure_is_blocked(&self) -> bool {
        self.closure_blockers().next().is_some()
    }

    /// Number of entries that will have bytes copied.
    pub fn copy_entry_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.disposition.copies_bytes())
            .count()
    }

    /// Number of entries already satisfied locally.
    pub fn already_present_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| !entry.disposition.copies_bytes())
            .count()
    }

    /// Whether confirming the plan has anything to do (copy a file or advance
    /// the `.meta` provenance baseline).
    pub fn has_work(&self) -> bool {
        !self.files.is_empty() || self.provenance_changed
    }

    /// Whether the dialog may enable its Import button.
    pub fn can_import(&self) -> bool {
        !self.is_blocked() && self.has_work()
    }

    /// Whether the dialog may ask the user to choose a destination. Destination
    /// conflicts are allowed here because another folder can resolve them.
    pub fn can_choose_destination(&self) -> bool {
        !self.closure_is_blocked() && self.has_work()
    }
}

/// Rebuild the selected, origin-backed family and its hard dependencies.
/// Existing members stay at their project paths. Only new files use the destination.
pub fn plan_reimport(
    snapshot: &LibrarySnapshot,
    origin: &LibraryOrigin,
    destination: &ImportDestination,
    facts: &ProjectImportFacts,
) -> ImportPlan {
    plan(
        snapshot,
        &[origin.asset],
        destination,
        true,
        facts,
        ImportMode::Reimport(Box::new(origin.clone())),
    )
}

/// Resolves one import from a metadata snapshot and current project facts.
///
/// The returned plan is deterministic for the same inputs. It never fetches
/// content, never writes the project and never calls an asset loader.
pub fn plan_import(
    snapshot: &LibrarySnapshot,
    selection: &[AssetGuid],
    destination: &ImportDestination,
    include_source_families: bool,
    facts: &ProjectImportFacts,
) -> ImportPlan {
    plan(
        snapshot,
        selection,
        destination,
        include_source_families,
        facts,
        ImportMode::Import,
    )
}

fn protect_pair(
    path: &LibraryPath,
    facts: &ProjectImportFacts,
    overwrites: &mut BTreeMap<LibraryPath, FileDigest>,
) -> Result<(), String> {
    for target in [path.clone(), path.with_suffix(".meta")] {
        let digest = facts
            .local_files
            .get(&target)
            .ok_or_else(|| format!("missing reviewed bytes for {target}"))?;
        if overwrites.insert(target.clone(), *digest).is_some() {
            return Err(format!("multiple entries would replace {target}"));
        }
    }
    Ok(())
}

/// Rebuild the entire preview with explicit, fact-bound decisions.
pub fn plan_import_with_mode(
    snapshot: &LibrarySnapshot,
    selection: &[AssetGuid],
    destination: &ImportDestination,
    include_source_families: bool,
    facts: &ProjectImportFacts,
    mode: &ImportMode,
) -> ImportPlan {
    match mode {
        ImportMode::Reimport(origin) => plan_reimport(snapshot, origin, destination, facts),
        _ => plan(
            snapshot,
            selection,
            destination,
            include_source_families,
            facts,
            mode.clone(),
        ),
    }
}

fn plan(
    snapshot: &LibrarySnapshot,
    selection: &[AssetGuid],
    destination: &ImportDestination,
    include_source_families: bool,
    facts: &ProjectImportFacts,
    mode: ImportMode,
) -> ImportPlan {
    let selection = dedup_preserve(selection);
    let mut plan = ImportPlan {
        mode,
        conflicts: BTreeMap::new(),
        local_copies: BTreeMap::new(),
        overwrites: BTreeMap::new(),
        library: snapshot.manifest.id,
        library_name: snapshot.manifest.name.clone(),
        revision: snapshot.revision.clone(),
        selection: selection.clone(),
        destination: destination.clone(),
        include_source_families,
        entries: Vec::new(),
        files: Vec::new(),
        origins: Vec::new(),
        provenance_changed: false,
        blockers: Vec::new(),
    };
    if selection.is_empty() {
        plan.blockers.push(ImportBlocker::EmptySelection);
        return finish_plan(plan);
    }
    if snapshot.index_state == IndexState::Stale {
        plan.blockers.push(ImportBlocker::StaleSnapshot);
        return finish_plan(plan);
    }

    let mut local_by_guid: BTreeMap<AssetGuid, &ProjectAssetFacts> = BTreeMap::new();
    for asset in &facts.assets {
        local_by_guid.entry(asset.guid).or_insert(asset);
    }
    let existing_by_key = path_index(&facts.existing_paths, facts.case_insensitive);
    let existing_files_by_key = path_index(&facts.existing_file_paths, facts.case_insensitive);
    let existing_guid_by_key = facts
        .assets
        .iter()
        .filter_map(|asset| {
            path_key(&asset.path, facts.case_insensitive)
                .ok()
                .map(|key| (key, asset.guid))
        })
        .collect::<BTreeMap<_, _>>();

    // Resolve the hard closure and the optional source-family expansion. A GUID
    // is traversed once; the strongest role it entered with is retained.
    let mut included: BTreeMap<AssetGuid, ImportRole> = BTreeMap::new();
    let mut queue = std::collections::VecDeque::new();
    for guid in &selection {
        queue.push_back((*guid, ImportRole::Requested));
    }
    let mut traversed = BTreeSet::new();
    let mut expanded_families: BTreeMap<SourceFamilyDigest, &SourceFamily> = BTreeMap::new();
    let mut family_members: BTreeMap<AssetGuid, SourceFamilyDigest> = BTreeMap::new();
    while let Some((guid, role)) = queue.pop_front() {
        included
            .entry(guid)
            .and_modify(|existing| {
                if role_priority(role) > role_priority(*existing) {
                    *existing = role;
                }
            })
            .or_insert(role);
        if !traversed.insert(guid) {
            continue;
        }
        let entry = match snapshot.lookup_entry(guid) {
            EntryMatch::Missing => {
                plan.blockers.push(ImportBlocker::UnknownEntry { guid });
                continue;
            }
            EntryMatch::Unique(entry) => entry,
            EntryMatch::Ambiguous(_) => {
                plan.blockers.push(ImportBlocker::DuplicateEntry { guid });
                continue;
            }
        };
        if !snapshot.entry_is_importable(entry) {
            plan.blockers.push(ImportBlocker::NotImportable {
                guid,
                path: entry.path.clone(),
                reason: not_importable_reason(snapshot, entry),
            });
            continue;
        }
        if entry.digest.is_none() {
            plan.blockers.push(ImportBlocker::MissingDigest {
                guid,
                path: entry.path.clone(),
            });
        }
        for dependency in &entry.dependencies {
            match dependency {
                DependencySpec::Unsupported => {
                    plan.blockers
                        .push(ImportBlocker::UnsupportedDependency { from: guid });
                }
                DependencySpec::Asset {
                    guid: dependency_guid,
                    expected_type,
                } => {
                    let target = match snapshot.lookup_entry(*dependency_guid) {
                        EntryMatch::Missing => {
                            plan.blockers.push(ImportBlocker::MissingDependency {
                                from: guid,
                                dependency: *dependency_guid,
                            });
                            continue;
                        }
                        EntryMatch::Unique(entry) => entry,
                        EntryMatch::Ambiguous(_) => {
                            plan.blockers.push(ImportBlocker::DuplicateEntry {
                                guid: *dependency_guid,
                            });
                            continue;
                        }
                    };
                    if &target.asset_type != expected_type {
                        plan.blockers.push(ImportBlocker::DependencyTypeMismatch {
                            from: guid,
                            dependency: *dependency_guid,
                            expected: expected_type.clone(),
                            actual: target.asset_type.clone(),
                        });
                        continue;
                    }
                    if !snapshot.entry_is_importable(target) {
                        plan.blockers.push(ImportBlocker::DependencyNotImportable {
                            from: guid,
                            dependency: *dependency_guid,
                            reason: not_importable_reason(snapshot, target),
                        });
                        continue;
                    }
                    queue.push_back((*dependency_guid, ImportRole::Dependency));
                }
            }
        }
        if include_source_families && let Some(family_digest) = entry.source_family {
            if let Some(family) = snapshot
                .source_families
                .iter()
                .find(|family| family.digest == family_digest)
            {
                if !expanded_families.contains_key(&family.digest) {
                    expanded_families.insert(family.digest, family);
                    for member in &family.members {
                        family_members.insert(*member, family.digest);
                        queue.push_back((*member, ImportRole::SourceFamilyMember));
                    }
                }
            } else {
                plan.blockers
                    .push(ImportBlocker::MissingSourceFamilyMember {
                        source: entry.path.clone(),
                        member: guid,
                    });
            }
        }
    }
    let replacements = reimport::review(snapshot, facts, &local_by_guid, &mut plan);
    // Classify every included entry against the local project.
    let mut entries = Vec::new();
    for (guid, role) in &included {
        let Some(entry) = snapshot.entry(*guid) else {
            continue;
        };
        let Some(digest) = entry.digest else {
            continue;
        };
        let mut target_path = match local_by_guid
            .get(guid)
            .filter(|_| matches!(plan.mode, ImportMode::Reimport(_)))
        {
            Some(local) => local.path.clone(),
            None => match destination.join(&entry.path) {
                Ok(path) => path,
                Err(message) => {
                    plan.blockers
                        .push(ImportBlocker::InvalidTargetPath { message });
                    continue;
                }
            },
        };
        let mut disposition = ImportDisposition::Copy;
        if let Some(local) = local_by_guid.get(guid) {
            let collision = match local.digest {
                Some(local_digest) => classify_import(
                    Some(&LocalAssetFacts {
                        asset_type: local.asset_type.clone(),
                        digest: local_digest,
                        origin: local.origin.as_ref().map(|origin| origin.library),
                    }),
                    snapshot.manifest.id,
                    &entry.asset_type,
                    &digest,
                ),
                None => {
                    plan.blockers.push(ImportBlocker::LocalDigestUnavailable {
                        guid: *guid,
                        path: local.path.clone(),
                        reason: String::from(
                            "the local asset type has no usable contract or its files could not be read",
                        ),
                    });
                    continue;
                }
            };
            if let Some(resolution) = plan.resolve_collision(local, collision, digest, facts) {
                disposition = resolution;
                target_path = local.path.clone();
            } else {
                match collision {
                    ImportCollision::AlreadySatisfiedFromLibrary
                    | ImportCollision::UpdateOrReimport
                        if replacements.entries.contains(guid) =>
                    {
                        disposition = ImportDisposition::Reimport
                    }
                    ImportCollision::New => {}
                    ImportCollision::AlreadySatisfied => {
                        disposition = ImportDisposition::AlreadyPresent;
                    }
                    ImportCollision::AlreadySatisfiedFromLibrary => {
                        disposition = ImportDisposition::AlreadyPresentFromLibrary;
                    }
                    ImportCollision::TypeConflict => {
                        plan.blockers.push(ImportBlocker::TypeConflict {
                            guid: *guid,
                            local_path: local.path.clone(),
                            local_type: local.asset_type.clone(),
                            incoming_type: entry.asset_type.clone(),
                        });
                    }
                    ImportCollision::UpdateOrReimport => {
                        plan.blockers.push(ImportBlocker::NeedsUpdateOrReimport {
                            guid: *guid,
                            path: entry.path.clone(),
                        });
                    }
                    ImportCollision::ReplaceNeedsConfirmation => {
                        plan.blockers.push(ImportBlocker::ReplaceNeedsConfirmation {
                            guid: *guid,
                            path: entry.path.clone(),
                        });
                    }
                    ImportCollision::SameDigestOtherLibrary => {
                        let origin = local
                            .origin
                            .as_ref()
                            .map(|origin| origin.library)
                            .unwrap_or(snapshot.manifest.id);
                        plan.blockers.push(ImportBlocker::OtherLibraryOrigin {
                            guid: *guid,
                            path: entry.path.clone(),
                            origin,
                        });
                    }
                }
            }
        }
        entries.push(ImportEntryPlan {
            guid: *guid,
            asset_type: entry.asset_type.clone(),
            source_path: entry.path.clone(),
            target_path,
            digest,
            role: *role,
            disposition,
            source_family: entry.source_family,
        });
    }
    entries.sort_by(|left, right| {
        left.source_path
            .cmp(&right.source_path)
            .then_with(|| left.guid.cmp(&right.guid))
    });

    // Source-family source files are copied only when at least one member of
    // that family is actually being copied. A second import of an already
    // satisfied entry does not rewrite or require the source block.
    let mut families_to_copy: BTreeSet<SourceFamilyDigest> = BTreeSet::new();
    for entry in &entries {
        if include_source_families
            && entry.disposition.copies_bytes()
            && let Some(digest) = entry.source_family
        {
            families_to_copy.insert(digest);
        }
    }
    resolve_renamed_entries(
        &mut entries,
        &families_to_copy,
        snapshot,
        destination,
        facts,
    );

    let mut files = Vec::new();
    for entry in &entries {
        if !entry.disposition.copies_bytes() {
            continue;
        }
        add_entry_files(
            &mut files,
            &mut plan.blockers,
            snapshot,
            &entry.target_path,
            entry.guid,
            &entry.source_path,
        );
    }
    for family_digest in &families_to_copy {
        let Some(family) = snapshot
            .source_families
            .iter()
            .find(|family| family.digest == *family_digest)
        else {
            continue;
        };
        let source_meta = family.source.with_suffix(".meta");
        for (path, role) in [
            (family.source.clone(), ImportFileRole::Source),
            (source_meta, ImportFileRole::SourceMeta),
        ] {
            let Some(file) = snapshot.file(&path) else {
                plan.blockers.push(ImportBlocker::MissingSourceFamilyFile {
                    source: family.source.clone(),
                    path,
                });
                continue;
            };
            let target = match &replacements.source {
                Some((digest, source)) if digest == family_digest => {
                    Ok(if role == ImportFileRole::Source {
                        source.clone()
                    } else {
                        source.with_suffix(".meta")
                    })
                }
                _ => destination.join(&path),
            };
            match target {
                Ok(target) => match validate_target_path(&target) {
                    Ok(()) => files.push(ImportFilePlan {
                        source: path,
                        target,
                        digest: file.digest,
                        role,
                        entry: None,
                        family: Some(*family_digest),
                    }),
                    Err(message) => plan
                        .blockers
                        .push(ImportBlocker::InvalidTargetPath { message }),
                },
                Err(message) => plan
                    .blockers
                    .push(ImportBlocker::InvalidTargetPath { message }),
            }
        }
    }
    files.sort_by(|left, right| {
        left.target
            .cmp(&right.target)
            .then_with(|| left.source.cmp(&right.source))
    });

    // Target-path collisions: an existing file/directory, or two planned files
    // mapping to one path under the target file system's case rule.
    let mut planned_targets: BTreeMap<String, LibraryPath> = BTreeMap::new();
    for file in &files {
        let key = match path_key(&file.target, facts.case_insensitive) {
            Ok(key) => key,
            Err(message) => {
                plan.blockers
                    .push(ImportBlocker::InvalidTargetPath { message });
                continue;
            }
        };
        if let Some(previous) = planned_targets.insert(key.clone(), file.target.clone()) {
            plan.blockers.push(ImportBlocker::DuplicateTargetPath {
                path: if facts.case_insensitive {
                    file.target.clone()
                } else {
                    previous
                },
            });
            continue;
        }
        if existing_by_key.contains_key(&key) && !plan.overwrites.contains_key(&file.target) {
            plan.blockers.push(ImportBlocker::TargetPathConflict {
                path: file.target.clone(),
                existing_guid: existing_guid_by_key.get(&key).copied(),
            });
            continue;
        }
        let segments: Vec<&str> = file.target.as_str().split('/').collect();
        for depth in 1..segments.len() {
            let prefix = segments[..depth].join("/");
            if let Ok(prefix_path) = LibraryPath::parse(&prefix)
                && let Ok(prefix_key) = path_key(&prefix_path, facts.case_insensitive)
                && existing_files_by_key.contains_key(&prefix_key)
            {
                plan.blockers.push(ImportBlocker::TargetPathConflict {
                    path: prefix_path,
                    existing_guid: existing_guid_by_key.get(&prefix_key).copied(),
                });
                break;
            }
        }
    }

    // `.meta` provenance: New copies and same-library satisfied entries advance
    // their origin baseline. A no-origin already-satisfied entry never gets one
    // implicitly.
    let mut origins = Vec::new();
    for entry in &entries {
        if entry.disposition == ImportDisposition::AlreadyPresent {
            continue;
        }
        let existing = local_by_guid
            .get(&entry.guid)
            .and_then(|local| local.origin.as_ref());
        let same_library = existing.is_some_and(|origin| origin.library == snapshot.manifest.id);
        let source_base = if entry.source_family.is_some_and(|digest| {
            families_to_copy.contains(&digest)
                && included
                    .get(&entry.guid)
                    .is_some_and(|_| entry.disposition.copies_bytes())
        }) {
            entry.source_family
        } else if entry.disposition == ImportDisposition::Reimport {
            None
        } else if same_library {
            existing.and_then(|origin| origin.source_base)
        } else {
            None
        };
        origins.push(LibraryOrigin {
            asset: entry.guid,
            library: snapshot.manifest.id,
            source: existing
                .filter(|origin| origin.library == snapshot.manifest.id)
                .map(|origin| origin.source)
                .unwrap_or(entry.guid),
            base: entry.digest,
            revision: snapshot.revision.clone(),
            source_base,
        });
    }
    origins.sort_by_key(|origin| origin.asset);
    plan.provenance_changed = origins.iter().any(|origin| {
        local_by_guid
            .get(&origin.asset)
            .and_then(|local| local.origin.as_ref())
            .is_none_or(|existing| existing != origin)
    });
    plan.entries = entries;
    plan.files = files;
    plan.check_choices(facts);
    plan.origins = origins;
    finish_plan(plan)
}

fn finish_plan(mut plan: ImportPlan) -> ImportPlan {
    plan.blockers.sort();
    plan.blockers.dedup();
    plan
}

fn dedup_preserve(guids: &[AssetGuid]) -> Vec<AssetGuid> {
    let mut seen = BTreeSet::new();
    guids
        .iter()
        .copied()
        .filter(|guid| seen.insert(*guid))
        .collect()
}

fn role_priority(role: ImportRole) -> u8 {
    match role {
        ImportRole::Requested => 3,
        ImportRole::Dependency => 2,
        ImportRole::SourceFamilyMember => 1,
    }
}

fn not_importable_reason(snapshot: &LibrarySnapshot, entry: &LibraryEntry) -> String {
    snapshot
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.path.as_ref() == Some(&entry.path))
        .map(|diagnostic| diagnostic.message.clone())
        .unwrap_or_else(|| {
            format!(
                "the snapshot marks this {} entry not importable",
                entry.asset_type
            )
        })
}

fn add_entry_files(
    files: &mut Vec<ImportFilePlan>,
    blockers: &mut Vec<ImportBlocker>,
    snapshot: &LibrarySnapshot,
    target_path: &LibraryPath,
    guid: AssetGuid,
    source_path: &LibraryPath,
) {
    for (source, target, role) in [
        (
            source_path.clone(),
            target_path.clone(),
            ImportFileRole::Asset,
        ),
        (
            source_path.with_suffix(".meta"),
            target_path.with_suffix(".meta"),
            ImportFileRole::Meta,
        ),
    ] {
        let Some(file) = snapshot.file(&source) else {
            blockers.push(ImportBlocker::MissingLibraryFile {
                path: source,
                needed_by: guid.to_string(),
            });
            continue;
        };
        match validate_target_path(&target) {
            Ok(()) => files.push(ImportFilePlan {
                source,
                target,
                digest: file.digest,
                role,
                entry: Some(guid),
                family: None,
            }),
            Err(message) => blockers.push(ImportBlocker::InvalidTargetPath { message }),
        }
    }
}

/// Renames only the colliding imported asset files (and their `.meta`
/// companions) within their existing destination directory. The library and
/// the source paths are untouched.
fn resolve_renamed_entries(
    entries: &mut [ImportEntryPlan],
    families_to_copy: &BTreeSet<SourceFamilyDigest>,
    snapshot: &LibrarySnapshot,
    destination: &ImportDestination,
    facts: &ProjectImportFacts,
) {
    let mut occupied: BTreeSet<String> = facts
        .existing_paths
        .iter()
        .filter_map(|path| path_key(path, facts.case_insensitive).ok())
        .collect();
    for family in snapshot
        .source_families
        .iter()
        .filter(|family| families_to_copy.contains(&family.digest))
    {
        for path in [family.source.clone(), family.source.with_suffix(".meta")] {
            if let Ok(target) = destination.join(&path)
                && let Ok(key) = path_key(&target, facts.case_insensitive)
            {
                occupied.insert(key);
            }
        }
    }

    for entry in entries.iter_mut() {
        if entry.disposition != ImportDisposition::Copy {
            continue;
        }
        let asset_key = path_key(&entry.target_path, facts.case_insensitive);
        let meta_key = path_key(
            &entry.target_path.with_suffix(".meta"),
            facts.case_insensitive,
        );
        if let (Ok(asset_key), Ok(meta_key)) = (&asset_key, &meta_key)
            && !occupied.contains(asset_key)
            && !occupied.contains(meta_key)
        {
            occupied.insert(asset_key.clone());
            occupied.insert(meta_key.clone());
            continue;
        }

        let source_name = entry
            .source_path
            .as_str()
            .rsplit('/')
            .next()
            .unwrap_or(entry.source_path.as_str());
        let parent = entry
            .target_path
            .as_str()
            .rsplit_once('/')
            .map(|(parent, _)| parent);
        for suffix in 1..=10_000 {
            let candidate = renamed_file_name(source_name, suffix);
            let target = match parent {
                Some(parent) => format!("{parent}/{candidate}"),
                None => candidate,
            };
            let Ok(target) = LibraryPath::parse(&target) else {
                continue;
            };
            let Ok(asset_key) = path_key(&target, facts.case_insensitive) else {
                continue;
            };
            let metas = target.with_suffix(".meta");
            let Ok(meta_key) = path_key(&metas, facts.case_insensitive) else {
                continue;
            };
            if occupied.contains(&asset_key) || occupied.contains(&meta_key) {
                continue;
            }
            entry.target_path = target;
            occupied.insert(asset_key);
            occupied.insert(meta_key);
            break;
        }
    }
}

fn renamed_file_name(source_name: &str, suffix: u32) -> String {
    match source_name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() && !extension.is_empty() => {
            format!("{stem} {suffix}.{extension}")
        }
        _ => format!("{source_name} {suffix}"),
    }
}

fn validate_target_path(target: &LibraryPath) -> Result<(), String> {
    let segments: Vec<&str> = target.as_str().split('/').collect();
    let Some((file_name, parents)) = segments.split_last() else {
        return Err(String::from("an import target path is empty"));
    };
    if file_name.is_empty() {
        return Err(String::from("an import target path ends with `/`"));
    }
    for segment in parents {
        if segment.starts_with('.') {
            return Err(format!(
                "import target {target} is inside hidden directory `{segment}`"
            ));
        }
    }
    if let Some(first) = segments.first()
        && (first.eq_ignore_ascii_case("Library") || first.eq_ignore_ascii_case("target"))
    {
        return Err(format!(
            "import target {target} is inside the protected Library or target directory"
        ));
    }
    Ok(())
}

fn path_key(path: &LibraryPath, case_insensitive: bool) -> Result<String, String> {
    if path
        .as_str()
        .chars()
        .any(|character| character.is_control())
    {
        return Err(String::from("a target path contains a control character"));
    }
    Ok(if case_insensitive {
        path.as_str().to_lowercase()
    } else {
        path.as_str().to_owned()
    })
}

fn path_index(paths: &[LibraryPath], case_insensitive: bool) -> BTreeMap<String, LibraryPath> {
    paths
        .iter()
        .filter_map(|path| {
            path_key(path, case_insensitive)
                .ok()
                .map(|key| (key, path.clone()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::AssetTypeRegistry;
    use crate::index::{
        DiagnosticKind, LIBRARY_INDEX_FORMAT_VERSION, LibraryDiagnostic, LibraryFile, LibraryIndex,
    };
    use crate::manifest::LibraryManifest;
    use crate::remote::snapshot_from_index;

    fn path(text: &str) -> LibraryPath {
        LibraryPath::parse(text).unwrap()
    }

    fn guid(seed: u128) -> AssetGuid {
        AssetGuid::from_uuid(uuid::Uuid::from_u128(seed))
    }

    fn digest(seed: u8) -> EntryDigest {
        EntryDigest::v1(
            &AssetTypeId::new("material"),
            crate::digest::ContentDigest::Bytes([seed; 32]),
            b"definition",
        )
    }

    fn file(path_text: &str, seed: u8) -> LibraryFile {
        LibraryFile {
            path: path(path_text),
            digest: FileDigest::from_digest([seed; 32]),
            tags: Vec::new(),
        }
    }

    fn entry(
        guid_value: AssetGuid,
        asset_type: &str,
        path_text: &str,
        digest_seed: Option<u8>,
        dependencies: Vec<DependencySpec>,
        family: Option<SourceFamilyDigest>,
    ) -> LibraryEntry {
        LibraryEntry {
            guid: guid_value,
            asset_type: AssetTypeId::new(asset_type),
            path: path(path_text),
            digest: digest_seed.map(digest),
            dependencies,
            source_family: family,
            importable: true,
        }
    }

    fn snapshot(entries: Vec<LibraryEntry>, files: Vec<LibraryFile>) -> LibrarySnapshot {
        let id = LibraryId::new();
        let manifest = LibraryManifest::parse(&format!(
            "format_version = 1\nid = \"{id}\"\nname = \"Harbor Kit\"\ncontent_root = \"assets\"\n"
        ))
        .unwrap();
        let index = LibraryIndex {
            format_version: LIBRARY_INDEX_FORMAT_VERSION,
            library: id,
            entries,
            source_families: Vec::new(),
            files,
            diagnostics: Vec::new(),
        };
        let mut registry = AssetTypeRegistry::new();
        registry.register(TestContract {
            asset_type: AssetTypeId::new("material"),
        });
        registry.register(TestContract {
            asset_type: AssetTypeId::new("shader"),
        });
        registry.register(TestContract {
            asset_type: AssetTypeId::new("texture"),
        });
        let mut snapshot =
            snapshot_from_index(manifest, LibraryRevision::new("rev-1"), index, &registry).unwrap();
        snapshot.index_state = IndexState::Fresh;
        snapshot
    }

    struct TestContract {
        asset_type: AssetTypeId,
    }

    impl crate::contracts::AssetTypeContract for TestContract {
        fn asset_type(&self) -> &AssetTypeId {
            &self.asset_type
        }
        fn definition(
            &self,
            _meta_bytes: &[u8],
        ) -> Result<Vec<u8>, crate::contracts::ContractError> {
            Ok(b"definition".to_vec())
        }
        fn dependencies(
            &self,
            _value_bytes: &[u8],
            _meta_bytes: &[u8],
        ) -> Result<Vec<DependencySpec>, crate::contracts::ContractError> {
            Ok(Vec::new())
        }
    }

    fn material_fixture() -> (LibrarySnapshot, AssetGuid, AssetGuid, AssetGuid) {
        let material = guid(1);
        let shader = guid(2);
        let texture = guid(3);
        let entries = vec![
            entry(
                material,
                "material",
                "materials/brick.mat",
                Some(1),
                vec![
                    DependencySpec::Asset {
                        guid: shader,
                        expected_type: AssetTypeId::new("shader"),
                    },
                    DependencySpec::Asset {
                        guid: texture,
                        expected_type: AssetTypeId::new("texture"),
                    },
                ],
                None,
            ),
            entry(
                shader,
                "shader",
                "shaders/light.wgsl",
                Some(2),
                vec![],
                None,
            ),
            entry(
                texture,
                "texture",
                "textures/brick.png",
                Some(3),
                vec![],
                None,
            ),
        ];
        let files = vec![
            file("materials/brick.mat", 1),
            file("materials/brick.mat.meta", 11),
            file("shaders/light.wgsl", 2),
            file("shaders/light.wgsl.meta", 22),
            file("textures/brick.png", 3),
            file("textures/brick.png.meta", 33),
        ];
        (snapshot(entries, files), material, shader, texture)
    }

    #[test]
    fn plan_pulls_hard_dependency_closure_and_keeps_directory_structure() {
        let (snapshot, material, shader, texture) = material_fixture();
        let destination = ImportDestination::parse("res/env").unwrap();
        let plan = plan_import(
            &snapshot,
            &[material],
            &destination,
            true,
            &ProjectImportFacts::default(),
        );
        assert!(!plan.is_blocked(), "{:?}", plan.blockers);
        assert_eq!(plan.entries.len(), 3);
        assert_eq!(plan.files.len(), 6);
        for guid_value in [material, shader, texture] {
            assert!(plan.entries.iter().any(|entry| entry.guid == guid_value));
        }
        assert_eq!(plan.copy_entry_count(), 3);
        assert!(
            plan.files
                .iter()
                .all(|file| file.target.as_str().starts_with("res/env/")),
            "{:?}",
            plan.files
        );
        assert_eq!(
            plan.origins.len(),
            3,
            "every newly imported entry records its own base"
        );
        assert!(plan.origins.iter().all(|origin| origin.base == digest(1)
            || origin.base == digest(2)
            || origin.base == digest(3)));
        assert!(plan.can_import());
    }

    #[test]
    fn reimport_keeps_moved_paths_and_only_maps_new_dependencies_to_the_destination() {
        let (snapshot, material, shader, _) = material_fixture();
        let origin = LibraryOrigin {
            asset: material,
            library: snapshot.manifest.id,
            source: material,
            base: digest(9),
            revision: LibraryRevision::new("old"),
            source_base: None,
        };
        let mut facts = ProjectImportFacts::default();
        let moved = path("res/moved/brick.mat");
        facts.assets.push(ProjectAssetFacts {
            guid: material,
            asset_type: AssetTypeId::new("material"),
            path: moved.clone(),
            digest: Some(origin.base),
            origin: Some(origin.clone()),
        });
        facts.existing_paths = vec![moved.clone(), moved.with_suffix(".meta")];
        for target in &facts.existing_paths {
            facts
                .local_files
                .insert(target.clone(), FileDigest::from_bytes(b"old"));
        }
        let dest = ImportDestination::parse("res/new").unwrap();
        let review = |facts: &ProjectImportFacts| plan_reimport(&snapshot, &origin, &dest, facts);
        let plan = review(&facts);
        assert!(plan.can_import(), "{:?}", plan.blockers);
        assert_eq!(
            plan.entries
                .iter()
                .find(|e| e.guid == material)
                .unwrap()
                .target_path,
            moved
        );
        assert_eq!(
            plan.entries
                .iter()
                .find(|e| e.guid == shader)
                .unwrap()
                .target_path,
            path("res/new/shaders/light.wgsl")
        );
        assert_eq!(plan.files.len(), 6);
        assert!(
            plan.files
                .iter()
                .any(|f| f.target == moved.with_suffix(".meta"))
        );
        assert!(!plan_import(&snapshot, &[material], &dest, true, &facts).can_import());

        facts.assets[0].digest = Some(digest(8));
        assert!(review(&facts).is_blocked(), "unsaved local choice");
        facts.assets[0].digest = Some(origin.base);
        facts.assets[0].origin.as_mut().unwrap().revision = LibraryRevision::new("other");
        assert!(review(&facts).is_blocked(), "stale authorization");
        facts.assets[0].origin = None;
        assert!(review(&facts).is_blocked(), "missing base");
        facts.assets.clear();
        assert!(review(&facts).is_blocked(), "missing primary");
    }

    fn family_fixture() -> (LibrarySnapshot, AssetGuid, AssetGuid, SourceFamilyDigest) {
        let material = guid(10);
        let derived = guid(11);
        let family_digest = SourceFamilyDigest::v1(
            &FileDigest::from_digest([4; 32]),
            &kairos_asset::import::ImportRecord {
                source_fingerprint: kairos_asset::import::Fingerprint::from_bytes([5; 32]),
                entries: Vec::new(),
            },
        );
        let mut snapshot = snapshot(
            vec![
                entry(
                    material,
                    "material",
                    "materials/a.mat",
                    Some(1),
                    vec![],
                    Some(family_digest),
                ),
                entry(
                    derived,
                    "material",
                    "materials/b.mat",
                    Some(2),
                    vec![],
                    Some(family_digest),
                ),
            ],
            vec![
                file("materials/a.mat", 1),
                file("materials/a.mat.meta", 11),
                file("materials/b.mat", 2),
                file("materials/b.mat.meta", 22),
                file("sources/pack.fbx", 4),
                file("sources/pack.fbx.meta", 44),
            ],
        );
        snapshot.source_families = vec![SourceFamily {
            source: path("sources/pack.fbx"),
            digest: family_digest,
            members: vec![material, derived],
        }];
        for entry in &mut snapshot.entries {
            entry.importable = true;
            entry.source_family = Some(family_digest);
        }
        snapshot.diagnostics.clear();
        (snapshot, material, derived, family_digest)
    }

    #[test]
    fn reimport_updates_the_moved_family_source_and_blocks_conflicts() {
        let (snapshot, primary, added, new_digest) = family_fixture();
        let old_digest = format!("kairos.source-family-digest.v1:{}", "33".repeat(32))
            .parse()
            .unwrap();
        let origin = LibraryOrigin {
            asset: primary,
            source: primary,
            library: snapshot.manifest.id,
            base: digest(1),
            revision: LibraryRevision::new("old"),
            source_base: Some(old_digest),
        };
        let mut facts = ProjectImportFacts::default();
        facts.assets.push(ProjectAssetFacts {
            guid: primary,
            asset_type: AssetTypeId::new("material"),
            path: path("res/edited/a.mat"),
            digest: Some(origin.base),
            origin: Some(origin.clone()),
        });
        facts.source_families.push(SourceFamily {
            source: path("res/src/moved.fbx"),
            digest: old_digest,
            members: vec![primary],
        });
        for target in ["res/edited/a.mat", "res/src/moved.fbx"] {
            for file in [path(target), path(target).with_suffix(".meta")] {
                facts.existing_paths.push(file.clone());
                facts
                    .local_files
                    .insert(file, FileDigest::from_bytes(b"old"));
            }
        }
        let review = |facts: &ProjectImportFacts| {
            plan_reimport(
                &snapshot,
                &origin,
                &ImportDestination::parse("res/new").unwrap(),
                facts,
            )
        };
        let plan = review(&facts);
        assert!(plan.can_import(), "{:?}", plan.blockers);
        assert_eq!(plan.overwrites.len(), 4);
        assert!(
            plan.files
                .iter()
                .any(|f| f.target == path("res/src/moved.fbx") && f.role == ImportFileRole::Source)
        );
        assert!(
            plan.files
                .iter()
                .any(|f| f.entry == Some(added) && f.target == path("res/new/materials/b.mat"))
        );
        assert!(
            plan.origins
                .iter()
                .all(|o| o.source_base == Some(new_digest))
        );
        facts.source_families[0].digest = new_digest;
        assert!(review(&facts).is_blocked());
        facts.source_families[0].digest = old_digest;
        facts.assets.push(ProjectAssetFacts {
            guid: added,
            asset_type: AssetTypeId::new("material"),
            path: path("res/existing.mat"),
            digest: Some(digest(2)),
            origin: None,
        });
        assert!(
            review(&facts).is_blocked(),
            "cannot adopt an unrelated family member"
        );
    }

    #[test]
    fn source_family_is_an_atomic_optional_block() {
        let (snapshot, material, derived, family_digest) = family_fixture();
        let destination = ImportDestination::parse("res").unwrap();

        let with_source = plan_import(
            &snapshot,
            &[material],
            &destination,
            true,
            &ProjectImportFacts::default(),
        );
        assert!(!with_source.is_blocked(), "{:?}", with_source.blockers);
        assert_eq!(with_source.entries.len(), 2);
        assert!(
            with_source
                .entries
                .iter()
                .any(|entry| { entry.guid == material && entry.role == ImportRole::Requested })
        );
        assert!(with_source.entries.iter().any(|entry| {
            entry.guid == derived && entry.role == ImportRole::SourceFamilyMember
        }));
        assert_eq!(with_source.files.len(), 6);
        assert!(with_source.files.iter().any(|file| {
            file.role == ImportFileRole::Source && file.source.as_str() == "sources/pack.fbx"
        }));
        assert!(
            with_source
                .origins
                .iter()
                .all(|origin| origin.source_base == Some(family_digest))
        );

        let without_source = plan_import(
            &snapshot,
            &[material],
            &destination,
            false,
            &ProjectImportFacts::default(),
        );
        assert_eq!(without_source.entries.len(), 1);
        assert_eq!(without_source.files.len(), 2);
        assert!(
            without_source.entries[0].source_family.is_some(),
            "the entry still knows which family it belongs to"
        );
        assert!(
            without_source
                .origins
                .iter()
                .all(|origin| origin.source_base.is_none())
        );
    }

    #[test]
    fn destination_rejects_escape_hidden_and_protected_roots() {
        assert_eq!(
            ImportDestination::parse("res\\env/").unwrap().as_str(),
            "res/env"
        );
        assert!(ImportDestination::parse("").unwrap().is_root());
        for bad in [
            "../outside",
            "/absolute",
            "C:/drive",
            "Library",
            "Library/asset_libraries",
            "target",
            ".hidden",
            "res/.hidden/sub",
            "res//env",
            "res/../env",
        ] {
            assert!(
                ImportDestination::parse(bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
    }

    #[test]
    fn import_choices_require_matching_facts_and_replacement_reserves_a_copy() {
        let (snapshot, _, guid, _) = material_fixture();
        let dest = ImportDestination::parse("res/new").unwrap();
        let here = path("res/edited.wgsl");
        let mut facts = ProjectImportFacts::default();
        facts.assets.push(ProjectAssetFacts {
            guid,
            asset_type: AssetTypeId::new("shader"),
            path: here.clone(),
            digest: Some(digest(2)),
            origin: None,
        });
        for target in [here.clone(), here.with_suffix(".meta")] {
            facts.existing_paths.push(target.clone());
            facts
                .local_files
                .insert(target, FileDigest::from_bytes(b"reviewed"));
        }
        let review =
            |facts: &ProjectImportFacts, mode| plan(&snapshot, &[guid], &dest, true, facts, mode);
        let initial = review(&facts, ImportMode::Import);
        assert!(!initial.can_import());
        assert!(initial.choose(guid, Some(ImportChoice::Replace)).is_none());
        let attach = initial.choose(guid, Some(ImportChoice::Attach)).unwrap();
        let attached = review(&facts, attach.clone());
        assert!(attached.can_import() && attached.files.is_empty());
        assert_eq!(attached.origins[0].library, snapshot.manifest.id);
        let mut other = attached.origins[0].clone();
        other.library = LibraryId::new();
        facts.assets[0].origin = Some(other);
        assert!(!review(&facts, attach).can_import());
        let cross = review(&facts, ImportMode::Import);
        assert!(cross.is_blocked());
        let keep = review(
            &facts,
            cross.choose(guid, Some(ImportChoice::Keep)).unwrap(),
        );
        assert!(!keep.is_blocked() && keep.origins.is_empty() && keep.files.is_empty());
        let switch = cross.choose(guid, Some(ImportChoice::Switch)).unwrap();
        let switched = review(&facts, switch.clone());
        assert!(switched.can_import() && switched.files.is_empty());
        facts.assets[0].digest = Some(digest(9));
        assert!(!review(&facts, switch).can_import());
        facts
            .existing_paths
            .push(path("res/edited (Local Copy).wgsl.meta"));
        let replace = review(&facts, ImportMode::Import)
            .choose(guid, Some(ImportChoice::Replace))
            .unwrap();
        let replaced = review(&facts, replace.clone());
        assert!(replaced.can_import(), "{:?}", replaced.blockers);
        assert_eq!(replaced.entries[0].target_path, here);
        assert_eq!(replaced.overwrites, facts.local_files);
        assert_eq!(
            replaced.local_copies[&guid],
            path("res/edited (Local Copy 2).wgsl")
        );
        facts.assets[0].origin = None;
        assert!(!review(&facts, replace).can_import());
        facts.assets[0].asset_type = AssetTypeId::new("material");
        assert!(
            review(&facts, ImportMode::Import)
                .choose(guid, Some(ImportChoice::Replace))
                .is_none()
        );
    }

    #[test]
    fn existing_same_guid_same_digest_is_not_copied_or_attached_implicitly() {
        let (snapshot, material, _, _) = material_fixture();
        let mut facts = ProjectImportFacts::default();
        facts.assets.push(ProjectAssetFacts {
            guid: material,
            asset_type: AssetTypeId::new("material"),
            path: path("res/old.mat"),
            digest: Some(digest(1)),
            origin: None,
        });
        facts.existing_paths = vec![
            path("res/old.mat"),
            path("res/old.mat.meta"),
            path("shaders/light.wgsl"),
            path("shaders/light.wgsl.meta"),
            path("textures/brick.png"),
            path("textures/brick.png.meta"),
        ];
        let plan = plan_import(
            &snapshot,
            &[material],
            &ImportDestination::parse("").unwrap(),
            true,
            &facts,
        );
        let entry = plan
            .entries
            .iter()
            .find(|entry| entry.guid == material)
            .unwrap();
        assert_eq!(entry.disposition, ImportDisposition::AlreadyPresent);
        assert!(
            plan.origins.iter().all(|origin| origin.asset != material),
            "an untouched local asset without provenance must not be attached silently"
        );
        assert!(
            plan.files.iter().all(|file| file.entry != Some(material)),
            "nothing for the already-present entry is copied"
        );
    }

    #[test]
    fn same_guid_different_digest_without_a_base_blocks_instead_of_updating() {
        let (snapshot, material, _, _) = material_fixture();
        let mut facts = ProjectImportFacts::default();
        facts.assets.push(ProjectAssetFacts {
            guid: material,
            asset_type: AssetTypeId::new("material"),
            path: path("res/old.mat"),
            digest: Some(digest(9)),
            origin: None,
        });
        let plan = plan_import(
            &snapshot,
            &[material],
            &ImportDestination::parse("res").unwrap(),
            true,
            &facts,
        );
        assert!(plan.is_blocked());
        assert!(plan.blockers.iter().any(|blocker| matches!(
            blocker,
            ImportBlocker::ReplaceNeedsConfirmation { guid, .. } if *guid == material
        )));
        assert!(!plan.can_import());
    }

    #[test]
    fn same_guid_different_digest_with_this_origin_is_update_not_plain_import() {
        let (snapshot, material, _, _) = material_fixture();
        let mut facts = ProjectImportFacts::default();
        facts.assets.push(ProjectAssetFacts {
            guid: material,
            asset_type: AssetTypeId::new("material"),
            path: path("res/old.mat"),
            digest: Some(digest(9)),
            origin: Some(LibraryOrigin {
                asset: material,
                library: snapshot.manifest.id,
                source: material,
                base: digest(1),
                revision: LibraryRevision::new("rev-old"),
                source_base: None,
            }),
        });
        let plan = plan_import(
            &snapshot,
            &[material],
            &ImportDestination::parse("res").unwrap(),
            true,
            &facts,
        );
        assert!(plan.blockers.iter().any(|blocker| matches!(
            blocker,
            ImportBlocker::NeedsUpdateOrReimport { guid, .. } if *guid == material
        )));
    }

    #[test]
    fn colliding_target_paths_are_auto_renamed_with_unity_style_numbers() {
        let (snapshot, material, _, _) = material_fixture();
        let mut facts = ProjectImportFacts::default();
        facts
            .existing_paths
            .push(path("res/env/materials/brick.mat"));
        facts
            .existing_paths
            .push(path("res/env/materials/brick 1.mat"));
        let plan = plan_import(
            &snapshot,
            &[material],
            &ImportDestination::parse("res/env").unwrap(),
            false,
            &facts,
        );
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        let material_entry = plan
            .entries
            .iter()
            .find(|entry| entry.guid == material)
            .unwrap();
        assert_eq!(
            material_entry.target_path.as_str(),
            "res/env/materials/brick 2.mat"
        );
        assert!(
            plan.files.iter().any(|file| {
                file.role == ImportFileRole::Meta
                    && file.target.as_str() == "res/env/materials/brick 2.mat.meta"
            }),
            "the .meta companion follows the renamed asset: {:?}",
            plan.files
        );
        let asset_file = plan
            .files
            .iter()
            .find(|file| file.source.as_str() == "materials/brick.mat")
            .unwrap();
        assert_eq!(asset_file.target.as_str(), "res/env/materials/brick 2.mat");
        assert!(plan.can_import());
    }

    #[test]
    fn rename_cannot_resolve_a_guid_or_provenance_conflict() {
        let (snapshot, material, _, _) = material_fixture();
        let mut facts = ProjectImportFacts::default();
        facts.assets.push(ProjectAssetFacts {
            guid: material,
            asset_type: AssetTypeId::new("material"),
            path: path("res/old.mat"),
            digest: Some(digest(1)),
            origin: Some(LibraryOrigin {
                asset: material,
                library: LibraryId::new(),
                source: material,
                base: digest(1),
                revision: LibraryRevision::new("rev-old"),
                source_base: None,
            }),
        });
        let plan = plan_import(
            &snapshot,
            &[material],
            &ImportDestination::parse("res").unwrap(),
            false,
            &facts,
        );
        assert!(plan.blockers.iter().any(|blocker| matches!(
            blocker,
            ImportBlocker::OtherLibraryOrigin { guid, .. } if *guid == material
        )));
        assert_eq!(
            plan.entries[0].target_path.as_str(),
            "res/materials/brick.mat",
            "a GUID/provenance conflict never renames the incoming file"
        );
    }

    #[test]
    fn a_file_where_a_target_parent_directory_is_needed_blocks() {
        let (snapshot, material, _, _) = material_fixture();
        let mut facts = ProjectImportFacts::default();
        let parent = path("res/env/materials");
        facts.existing_paths.push(parent.clone());
        facts.existing_file_paths.push(parent.clone());
        let plan = plan_import(
            &snapshot,
            &[material],
            &ImportDestination::parse("res/env").unwrap(),
            false,
            &facts,
        );
        assert!(plan.blockers.iter().any(|blocker| matches!(
            blocker,
            ImportBlocker::TargetPathConflict { path, .. } if path == &parent
        )));
    }

    #[test]
    fn case_insensitive_targets_reject_only_when_the_host_is_case_insensitive() {
        let (snapshot, material, _, _) = material_fixture();
        let mut facts = ProjectImportFacts::default();
        facts
            .existing_paths
            .push(path("res/env/Materials/Brick.mat"));
        facts.case_insensitive = true;
        let plan = plan_import(
            &snapshot,
            &[material],
            &ImportDestination::parse("res/env").unwrap(),
            false,
            &facts,
        );
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        assert_eq!(
            plan.entries
                .iter()
                .find(|entry| entry.guid == material)
                .unwrap()
                .target_path
                .as_str(),
            "res/env/materials/brick 1.mat"
        );
        facts.case_insensitive = false;
        let plan = plan_import(
            &snapshot,
            &[material],
            &ImportDestination::parse("res/env").unwrap(),
            false,
            &facts,
        );
        assert!(
            !plan
                .blockers
                .iter()
                .any(|blocker| matches!(blocker, ImportBlocker::TargetPathConflict { .. })),
            "a case-sensitive target file system keeps both paths"
        );
    }

    #[test]
    fn already_present_from_this_library_refreshes_its_meta_provenance() {
        let (snapshot, material, shader, texture) = material_fixture();
        let mut facts = ProjectImportFacts::default();
        for (guid_value, asset_type, path_text, seed) in [
            (material, "material", "res/mat.mat", 1u8),
            (shader, "shader", "res/light.wgsl", 2),
            (texture, "texture", "res/brick.png", 3),
        ] {
            facts.assets.push(ProjectAssetFacts {
                guid: guid_value,
                asset_type: AssetTypeId::new(asset_type),
                path: path(path_text),
                digest: Some(digest(seed)),
                origin: Some(LibraryOrigin {
                    asset: guid_value,
                    library: snapshot.manifest.id,
                    source: guid_value,
                    base: digest(seed),
                    revision: LibraryRevision::new("rev-old"),
                    source_base: None,
                }),
            });
        }
        let plan = plan_import(
            &snapshot,
            &[material],
            &ImportDestination::parse("res").unwrap(),
            true,
            &facts,
        );
        assert!(!plan.is_blocked(), "{:?}", plan.blockers);
        assert!(plan.files.is_empty());
        assert!(
            plan.entries
                .iter()
                .all(|entry| { entry.disposition == ImportDisposition::AlreadyPresentFromLibrary })
        );
        assert_eq!(plan.origins.len(), 3);
        assert!(plan.provenance_changed);
        assert!(
            plan.origins
                .iter()
                .all(|origin| origin.revision.as_str() == "rev-1")
        );
    }

    #[test]
    fn a_stale_snapshot_and_empty_selection_are_blocked() {
        let (mut snapshot, material, _, _) = material_fixture();
        let destination = ImportDestination::parse("res").unwrap();
        let empty = plan_import(
            &snapshot,
            &[],
            &destination,
            true,
            &ProjectImportFacts::default(),
        );
        assert!(empty.blockers.contains(&ImportBlocker::EmptySelection));
        snapshot.index_state = IndexState::Stale;
        let stale = plan_import(
            &snapshot,
            &[material],
            &destination,
            true,
            &ProjectImportFacts::default(),
        );
        assert!(stale.blockers.contains(&ImportBlocker::StaleSnapshot));
        assert!(!stale.can_import());
    }

    #[test]
    fn missing_dependency_and_wrong_type_block_the_closure() {
        let material = guid(1);
        let missing = guid(2);
        let wrong = guid(3);
        let mut snapshot = snapshot(
            vec![
                entry(
                    material,
                    "material",
                    "materials/brick.mat",
                    Some(1),
                    vec![
                        DependencySpec::Asset {
                            guid: missing,
                            expected_type: AssetTypeId::new("shader"),
                        },
                        DependencySpec::Asset {
                            guid: wrong,
                            expected_type: AssetTypeId::new("texture"),
                        },
                    ],
                    None,
                ),
                entry(wrong, "shader", "shaders/light.wgsl", Some(2), vec![], None),
            ],
            vec![
                file("materials/brick.mat", 1),
                file("materials/brick.mat.meta", 11),
                file("shaders/light.wgsl", 2),
                file("shaders/light.wgsl.meta", 22),
            ],
        );
        snapshot.entries[0].importable = true;
        snapshot.diagnostics.clear();
        let plan = plan_import(
            &snapshot,
            &[material],
            &ImportDestination::parse("res").unwrap(),
            true,
            &ProjectImportFacts::default(),
        );
        assert!(plan.blockers.iter().any(|blocker| matches!(
            blocker,
            ImportBlocker::MissingDependency { dependency, .. } if *dependency == missing
        )));
        assert!(plan.blockers.iter().any(|blocker| matches!(
            blocker,
            ImportBlocker::DependencyTypeMismatch { dependency, .. } if *dependency == wrong
        )));
    }

    #[test]
    fn not_importable_entry_reports_its_snapshot_reason() {
        let mut snapshot = snapshot(
            vec![entry(
                guid(1),
                "material",
                "materials/brick.mat",
                Some(1),
                vec![],
                None,
            )],
            vec![
                file("materials/brick.mat", 1),
                file("materials/brick.mat.meta", 11),
            ],
        );
        snapshot.entries[0].importable = false;
        snapshot.diagnostics.push(LibraryDiagnostic::new(
            Some(path("materials/brick.mat")),
            DiagnosticKind::ContractError,
            "the material could not be parsed",
        ));
        let plan = plan_import(
            &snapshot,
            &[guid(1)],
            &ImportDestination::parse("res").unwrap(),
            true,
            &ProjectImportFacts::default(),
        );
        assert!(plan.blockers.iter().any(|blocker| matches!(
            blocker,
            ImportBlocker::NotImportable { reason, .. }
                if reason == "the material could not be parsed"
        )));
    }
}
