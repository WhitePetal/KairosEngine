//! Publish planning (§7): copy a project asset closure back into a library.
//!
//! The planner is pure. It receives the project facts the host collected from
//! the catalog and type contracts, resolves the same hard dependency closure as
//! an import, includes source-family blocks as atomic units, maps project paths
//! into the target library and classifies each GUID against the target
//! snapshot. It never writes files or the library index; the host executes a
//! confirmed plan, strips project provenance from the library copy and writes
//! the regenerated index.

use std::collections::{BTreeMap, BTreeSet};

use kairos_asset::import::AssetGuid;
use kairos_asset::project::{AssetTypeId, LibraryProvenance};

use crate::contracts::DependencySpec;
use crate::digest::{EntryDigest, SourceFamilyDigest};
use crate::import::{ImportDestination, ImportFileRole, ImportRole};
use crate::index::EntryMatch;
use crate::index::{LibraryRevision, LibrarySnapshot};
use crate::manifest::{LibraryId, LibraryPath};

/// One project asset fact the publish planner needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishAssetFacts {
    /// The durable project identity.
    pub guid: AssetGuid,
    /// The stable project asset type.
    pub asset_type: AssetTypeId,
    /// Project-relative path of the asset file.
    pub path: LibraryPath,
    /// Exact origin in the project sidecar, including its previous baseline.
    pub project_origin: Option<LibraryProvenance>,
    /// The EntryDigest, or `None` when the type has no library contract.
    pub digest: Option<EntryDigest>,
    /// Hard dependency edges computed from the parsed project value and `.meta`.
    pub dependencies: Vec<DependencySpec>,
}

/// One source-family block found in the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishFamilyFacts {
    /// Project-relative source file path.
    pub source: LibraryPath,
    /// Digest over the source bytes and its complete `ImportRecord`.
    pub digest: SourceFamilyDigest,
    /// GUIDs of the assets this source produced.
    pub members: Vec<AssetGuid>,
}

/// Facts read from the project before planning a publish.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublishProjectFacts {
    /// Every project asset, keyed by GUID in the planner.
    pub assets: Vec<PublishAssetFacts>,
    /// Source-family blocks present in the project.
    pub families: Vec<PublishFamilyFacts>,
    /// Every existing project-relative file, used to verify selected assets and
    /// source-family sidecars exist before they are copied.
    pub existing_files: Vec<LibraryPath>,
    /// Whether the target library file system is case-insensitive.
    pub case_insensitive: bool,
}

/// What publishing does for one asset GUID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishDisposition {
    /// The library has no such GUID; the asset is added at its mapped path.
    New,
    /// The library has the GUID but a different digest/source family; the asset
    /// is written at the path it already owns in the library.
    Update {
        /// Existing library-relative path (below the content root).
        existing: LibraryPath,
    },
    /// The library already holds the same content/definition; nothing is
    /// written and the library's existing path is kept.
    Unchanged {
        /// Existing library-relative path.
        existing: LibraryPath,
    },
}

/// Project-side effect reviewed alongside each library write. Switching
/// libraries requires a separate explicit operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishOrigin {
    /// Preserve the current sidecar byte-for-byte, even when publishing content.
    Preserve(Option<LibraryProvenance>),
    /// Begin tracking a newly published project asset.
    Attach,
    /// Advance an existing relationship with the target library.
    Advance(LibraryProvenance),
}

impl PublishOrigin {
    fn for_asset(
        asset: &PublishAssetFacts,
        target: LibraryId,
        disposition: &PublishDisposition,
    ) -> Self {
        if matches!(disposition, PublishDisposition::Unchanged { .. }) {
            return Self::Preserve(asset.project_origin.clone());
        }
        match &asset.project_origin {
            None => Self::Attach,
            Some(origin)
                if origin.entry == asset.guid
                    && origin.library.parse::<LibraryId>().ok() == Some(target) =>
            {
                Self::Advance(origin.clone())
            }
            Some(origin) => Self::Preserve(Some(origin.clone())),
        }
    }

    /// Expected sidecar origin before publishing. A difference requires review.
    pub fn previous(&self) -> Option<&LibraryProvenance> {
        match self {
            Self::Attach => None,
            Self::Advance(origin) => Some(origin),
            Self::Preserve(origin) => origin.as_ref(),
        }
    }

    /// Whether the project sidecar participates in the write transaction.
    pub fn writes_project(&self) -> bool {
        !matches!(self, Self::Preserve(_))
    }
}

/// One asset in the publish plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishEntryPlan {
    /// Durable identity.
    pub guid: AssetGuid,
    /// Stable type.
    pub asset_type: AssetTypeId,
    /// Project-relative path of the source asset file.
    pub project_path: LibraryPath,
    /// Library-relative target path below the content root. For `Update` and
    /// `Unchanged` this is the library's existing path, never the project's
    /// current file name.
    pub target_path: LibraryPath,
    /// The EntryDigest being published.
    pub digest: EntryDigest,
    /// Why the entry is in the plan.
    pub role: ImportRole,
    /// How this publish affects the project update relationship.
    pub origin: PublishOrigin,
    /// New / Update / Unchanged.
    pub disposition: PublishDisposition,
    /// The source-family digest included with this entry, when one exists.
    pub source_family: Option<SourceFamilyDigest>,
}

/// One file copied from the project into the library by a publish.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishFilePlan {
    /// Project-relative source file.
    pub project_path: LibraryPath,
    /// Library-relative target below the content root.
    pub target: LibraryPath,
    /// Asset, sidecar, or source-family file.
    pub role: ImportFileRole,
    /// The entry this file belongs to (asset/meta only).
    pub entry: Option<AssetGuid>,
    /// The source family this file belongs to (source files only).
    pub family: Option<SourceFamilyDigest>,
}

/// Why a publish plan cannot execute.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PublishBlocker {
    /// No project assets were selected.
    EmptySelection,
    /// A selected path resolved to no project asset.
    UnknownAsset {
        /// The GUID named by the caller.
        guid: AssetGuid,
    },
    /// Two project assets claim one GUID.
    DuplicateProjectAsset {
        /// The duplicated GUID.
        guid: AssetGuid,
    },
    /// The library snapshot's checked-in index is stale.
    StaleSnapshot,
    /// A selected/closure asset has no EntryDigest (its type is not
    /// library-safe or its files could not be read).
    MissingDigest {
        /// Asset GUID.
        guid: AssetGuid,
        /// Project-relative path.
        path: LibraryPath,
    },
    /// A hard dependency GUID is not in the project catalog.
    MissingDependency {
        /// Referencing asset.
        from: AssetGuid,
        /// Missing dependency.
        dependency: AssetGuid,
    },
    /// A hard dependency resolves to the wrong type.
    DependencyTypeMismatch {
        /// Referencing asset.
        from: AssetGuid,
        /// Dependency asset.
        dependency: AssetGuid,
        /// Expected type.
        expected: AssetTypeId,
        /// Actual project type.
        actual: AssetTypeId,
    },
    /// A dependency kind this editor cannot verify.
    UnsupportedDependency {
        /// Referencing asset.
        from: AssetGuid,
    },
    /// A source family is claimed by more than one source record.
    AmbiguousSourceFamily {
        /// Ambiguous member.
        guid: AssetGuid,
    },
    /// A source family names a member that is not in the project catalog.
    MissingSourceFamilyMember {
        /// Project-relative source file.
        source: LibraryPath,
        /// Missing member.
        member: AssetGuid,
    },
    /// A project file needed by the plan is missing.
    MissingProjectFile {
        /// Missing project-relative path.
        path: LibraryPath,
        /// What needs it.
        needed_by: String,
    },
    /// The library snapshot lists one GUID more than once.
    DuplicateLibraryEntry {
        /// Duplicated GUID.
        guid: AssetGuid,
    },
    /// The library already has the GUID with another AssetTypeId.
    TypeConflict {
        /// Asset GUID.
        guid: AssetGuid,
        /// Existing library path.
        library_path: LibraryPath,
        /// Project type.
        local_type: AssetTypeId,
        /// Library type.
        library_type: AssetTypeId,
    },
    /// A mapped target path is not a portable library-relative path.
    InvalidTargetPath {
        /// Why mapping failed.
        message: String,
    },
    /// Two planned files map to one target.
    DuplicateTargetPath {
        /// Target path.
        path: LibraryPath,
    },
    /// A target path is already occupied by a different file/entry.
    TargetPathConflict {
        /// Target path.
        path: LibraryPath,
        /// Existing library entry GUID, when one owns the path.
        existing_guid: Option<AssetGuid>,
    },
}

impl PublishBlocker {
    /// One readable line for the publish dialog.
    pub fn message(&self) -> String {
        match self {
            Self::EmptySelection => String::from("select at least one project asset to publish"),
            Self::UnknownAsset { guid } => {
                format!("the selected project asset {guid} was not found")
            }
            Self::DuplicateProjectAsset { guid } => {
                format!("the project catalog lists GUID {guid} more than once")
            }
            Self::StaleSnapshot => String::from(
                "the target library index is stale; refresh or repair it before publishing",
            ),
            Self::MissingDigest { guid, path } => {
                format!("{path} ({guid}) has no publishable EntryDigest")
            }
            Self::MissingDependency { from, dependency } => {
                format!("{from} depends on {dependency}, which is not in the project catalog")
            }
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
            Self::AmbiguousSourceFamily { guid } => {
                format!("{guid} is claimed by more than one source-family block")
            }
            Self::MissingSourceFamilyMember { source, member } => {
                format!("source family {source} names {member}, which is not in the project")
            }
            Self::MissingProjectFile { path, needed_by } => {
                format!("{path} is missing from the project (needed by {needed_by})")
            }
            Self::DuplicateLibraryEntry { guid } => {
                format!("the target library lists GUID {guid} more than once")
            }
            Self::TypeConflict {
                guid,
                library_path,
                local_type,
                library_type,
            } => format!(
                "{guid} is {local_type} in the project but {library_type} at {library_path} in the library"
            ),
            Self::InvalidTargetPath { message } => message.clone(),
            Self::DuplicateTargetPath { path } => {
                format!("more than one published file maps to {path}")
            }
            Self::TargetPathConflict {
                path,
                existing_guid,
            } => match existing_guid {
                Some(guid) => format!("{path} is already occupied by library entry {guid}"),
                None => format!("{path} is already occupied in the target library"),
            },
        }
    }
}

/// The pure publish plan the dialog shows and the host executes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishPlan {
    /// Target library.
    pub library: LibraryId,
    /// Target library display name at planning time.
    pub library_name: String,
    /// Exact target snapshot revision the plan was checked against.
    pub revision: LibraryRevision,
    /// Target directory below the library content root.
    pub destination: ImportDestination,
    /// Requested project asset GUIDs, de-duplicated, in request order.
    pub selection: Vec<AssetGuid>,
    /// Common project directory stripped before appending to `destination`.
    pub source_base: String,
    /// Entries in the resolved closure (selected, dependencies, family members).
    pub entries: Vec<PublishEntryPlan>,
    /// Files to copy, sorted by target path.
    pub files: Vec<PublishFilePlan>,
    /// Everything that blocks the publish.
    pub blockers: Vec<PublishBlocker>,
}

impl PublishPlan {
    /// Whether there is anything to write.
    pub fn has_work(&self) -> bool {
        !self.files.is_empty()
            || self
                .entries
                .iter()
                .any(|entry| !matches!(entry.disposition, PublishDisposition::Unchanged { .. }))
    }

    /// Whether execution may proceed.
    pub fn can_publish(&self) -> bool {
        self.blockers.is_empty() && self.has_work()
    }

    /// Number of entries that will be added.
    pub fn new_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| matches!(entry.disposition, PublishDisposition::New))
            .count()
    }

    /// Number of entries whose existing library entry will be updated.
    pub fn update_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| matches!(entry.disposition, PublishDisposition::Update { .. }))
            .count()
    }

    /// Number of entries already identical in the target library.
    pub fn unchanged_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| matches!(entry.disposition, PublishDisposition::Unchanged { .. }))
            .count()
    }
}

/// The default commit/message text for a reviewed publish plan.
///
/// Local directories ignore it; Git publishes use it as the commit subject
/// unless the user supplied their own message.
pub fn default_publish_message(plan: &PublishPlan) -> String {
    format!(
        "Publish to {}: {} added, {} updated",
        plan.library_name,
        plan.new_count(),
        plan.update_count()
    )
}

/// Resolves one publish from a target snapshot and current project facts.
///
/// The returned plan is deterministic for the same inputs. It never writes the
/// project, the library or the index.
pub fn plan_publish(
    snapshot: &LibrarySnapshot,
    selection: &[AssetGuid],
    destination: &ImportDestination,
    facts: &PublishProjectFacts,
) -> PublishPlan {
    let selection = dedup_preserve(selection);
    let mut plan = PublishPlan {
        library: snapshot.manifest.id,
        library_name: snapshot.manifest.name.clone(),
        revision: snapshot.revision.clone(),
        destination: destination.clone(),
        selection: selection.clone(),
        source_base: String::new(),
        entries: Vec::new(),
        files: Vec::new(),
        blockers: Vec::new(),
    };
    if selection.is_empty() {
        plan.blockers.push(PublishBlocker::EmptySelection);
        return finish(plan);
    }
    if snapshot.index_state == crate::index::IndexState::Stale {
        plan.blockers.push(PublishBlocker::StaleSnapshot);
        return finish(plan);
    }

    let mut assets_by_guid: BTreeMap<AssetGuid, &PublishAssetFacts> = BTreeMap::new();
    for asset in &facts.assets {
        if assets_by_guid.insert(asset.guid, asset).is_some() {
            plan.blockers
                .push(PublishBlocker::DuplicateProjectAsset { guid: asset.guid });
        }
    }
    let existing_files: BTreeSet<String> = facts
        .existing_files
        .iter()
        .map(|path| path_key(path, facts.case_insensitive))
        .collect();

    let mut members_of: BTreeMap<AssetGuid, Vec<usize>> = BTreeMap::new();
    for (index, family) in facts.families.iter().enumerate() {
        for member in &family.members {
            members_of.entry(*member).or_default().push(index);
        }
    }

    // Resolve the same hard closure as an import, selecting optional source
    // family blocks atomically: once a member is in the closure its whole family
    // joins.
    let mut included: BTreeMap<AssetGuid, ImportRole> = BTreeMap::new();
    let mut queue = std::collections::VecDeque::new();
    for guid in &selection {
        if !assets_by_guid.contains_key(guid) {
            plan.blockers
                .push(PublishBlocker::UnknownAsset { guid: *guid });
            continue;
        }
        queue.push_back((*guid, ImportRole::Requested));
    }
    let mut traversed = BTreeSet::new();
    let mut expanded_families: BTreeMap<usize, &PublishFamilyFacts> = BTreeMap::new();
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
        let Some(asset) = assets_by_guid.get(&guid) else {
            continue;
        };
        if asset.digest.is_none() {
            plan.blockers.push(PublishBlocker::MissingDigest {
                guid,
                path: asset.path.clone(),
            });
        }
        for dependency in &asset.dependencies {
            match dependency {
                DependencySpec::Unsupported => {
                    plan.blockers
                        .push(PublishBlocker::UnsupportedDependency { from: guid });
                }
                DependencySpec::Asset {
                    guid: dependency_guid,
                    expected_type,
                } => {
                    let Some(target) = assets_by_guid.get(dependency_guid) else {
                        plan.blockers.push(PublishBlocker::MissingDependency {
                            from: guid,
                            dependency: *dependency_guid,
                        });
                        continue;
                    };
                    if &target.asset_type != expected_type {
                        plan.blockers.push(PublishBlocker::DependencyTypeMismatch {
                            from: guid,
                            dependency: *dependency_guid,
                            expected: expected_type.clone(),
                            actual: target.asset_type.clone(),
                        });
                        continue;
                    }
                    queue.push_back((*dependency_guid, ImportRole::Dependency));
                }
            }
        }
        match members_of.get(&guid).map(Vec::as_slice) {
            Some([family_index]) => {
                let family = &facts.families[*family_index];
                if !expanded_families.contains_key(family_index) {
                    expanded_families.insert(*family_index, family);
                    for member in &family.members {
                        if !assets_by_guid.contains_key(member) {
                            plan.blockers
                                .push(PublishBlocker::MissingSourceFamilyMember {
                                    source: family.source.clone(),
                                    member: *member,
                                });
                        } else {
                            queue.push_back((*member, ImportRole::SourceFamilyMember));
                        }
                    }
                }
            }
            Some(_) => {
                plan.blockers
                    .push(PublishBlocker::AmbiguousSourceFamily { guid });
            }
            None => {}
        }
    }
    // Verify source-family files exist before mapping them.
    for family in expanded_families.values() {
        for needed in [family.source.clone(), family.source.with_suffix(".meta")] {
            if !existing_files.contains(&path_key(&needed, facts.case_insensitive)) {
                plan.blockers.push(PublishBlocker::MissingProjectFile {
                    path: needed,
                    needed_by: family.source.to_string(),
                });
            }
        }
    }

    // The common project directory of all closure asset values and family
    // sources is stripped before `destination` is appended.
    let mut base_paths: Vec<LibraryPath> = included
        .keys()
        .filter_map(|guid| assets_by_guid.get(guid).map(|asset| asset.path.clone()))
        .collect();
    base_paths.extend(
        expanded_families
            .values()
            .map(|family| family.source.clone()),
    );
    plan.source_base = common_base(&base_paths);

    // Build entries against the target snapshot.
    let mut entries = Vec::new();
    let mut allowed_overwrite: BTreeSet<String> = BTreeSet::new();
    for (guid, role) in &included {
        let Some(asset) = assets_by_guid.get(guid) else {
            continue;
        };
        let Some(digest) = asset.digest else {
            continue;
        };
        let local_family = match members_of.get(guid).map(Vec::as_slice) {
            Some([family_index]) if expanded_families.contains_key(family_index) => {
                Some(facts.families[*family_index].digest)
            }
            _ => None,
        };
        let (target_path, disposition) = match snapshot.lookup_entry(*guid) {
            EntryMatch::Missing => {
                let target = match map_target(destination, &plan.source_base, &asset.path) {
                    Ok(target) => target,
                    Err(message) => {
                        plan.blockers
                            .push(PublishBlocker::InvalidTargetPath { message });
                        continue;
                    }
                };
                (target, PublishDisposition::New)
            }
            EntryMatch::Unique(entry) => {
                if entry.asset_type != asset.asset_type {
                    plan.blockers.push(PublishBlocker::TypeConflict {
                        guid: *guid,
                        library_path: entry.path.clone(),
                        local_type: asset.asset_type.clone(),
                        library_type: entry.asset_type.clone(),
                    });
                    (
                        entry.path.clone(),
                        PublishDisposition::Unchanged {
                            existing: entry.path.clone(),
                        },
                    )
                } else {
                    let same_digest = entry.digest == Some(digest);
                    let family_unchanged = match local_family {
                        Some(_) => entry.source_family == local_family,
                        None => true,
                    };
                    if same_digest && family_unchanged {
                        (
                            entry.path.clone(),
                            PublishDisposition::Unchanged {
                                existing: entry.path.clone(),
                            },
                        )
                    } else {
                        allowed_overwrite.insert(path_key(&entry.path, facts.case_insensitive));
                        allowed_overwrite.insert(path_key(
                            &entry.path.with_suffix(".meta"),
                            facts.case_insensitive,
                        ));
                        (
                            entry.path.clone(),
                            PublishDisposition::Update {
                                existing: entry.path.clone(),
                            },
                        )
                    }
                }
            }
            EntryMatch::Ambiguous(_) => {
                plan.blockers
                    .push(PublishBlocker::DuplicateLibraryEntry { guid: *guid });
                continue;
            }
        };
        if !matches!(disposition, PublishDisposition::Unchanged { .. }) {
            for needed in [asset.path.clone(), asset.path.with_suffix(".meta")] {
                if !existing_files.contains(&path_key(&needed, facts.case_insensitive)) {
                    plan.blockers.push(PublishBlocker::MissingProjectFile {
                        path: needed,
                        needed_by: guid.to_string(),
                    });
                }
            }
        }
        entries.push(PublishEntryPlan {
            guid: *guid,
            asset_type: asset.asset_type.clone(),
            project_path: asset.path.clone(),
            target_path,
            digest,
            role: *role,
            origin: PublishOrigin::for_asset(asset, snapshot.manifest.id, &disposition),
            disposition,
            source_family: local_family,
        });
    }
    entries.sort_by(|left, right| {
        left.project_path
            .cmp(&right.project_path)
            .then_with(|| left.guid.cmp(&right.guid))
    });

    // Files for new/updated entries.
    let mut files: Vec<PublishFilePlan> = Vec::new();
    for entry in &entries {
        if matches!(entry.disposition, PublishDisposition::Unchanged { .. }) {
            continue;
        }
        if assets_by_guid.get(&entry.guid).is_some_and(|asset| {
            existing_files.contains(&path_key(&asset.path, facts.case_insensitive))
                && existing_files.contains(&path_key(
                    &asset.path.with_suffix(".meta"),
                    facts.case_insensitive,
                ))
        }) {
            files.push(PublishFilePlan {
                project_path: entry.project_path.clone(),
                target: entry.target_path.clone(),
                role: ImportFileRole::Asset,
                entry: Some(entry.guid),
                family: None,
            });
            files.push(PublishFilePlan {
                project_path: entry.project_path.with_suffix(".meta"),
                target: entry.target_path.with_suffix(".meta"),
                role: ImportFileRole::Meta,
                entry: Some(entry.guid),
                family: None,
            });
        }
    }

    // Source-family files: copy a block when the target does not already hold
    // exactly this digest. If the library has the same member set under another
    // source path, keep the library's existing path.
    for family in expanded_families.values() {
        if snapshot
            .source_families
            .iter()
            .any(|existing| existing.digest == family.digest)
        {
            continue;
        }
        let members: BTreeSet<AssetGuid> = family.members.iter().copied().collect();
        let existing_family = snapshot
            .source_families
            .iter()
            .find(|existing| existing.members.iter().copied().collect::<BTreeSet<_>>() == members);
        let target_source = match existing_family {
            Some(existing) => {
                allowed_overwrite.insert(path_key(&existing.source, facts.case_insensitive));
                allowed_overwrite.insert(path_key(
                    &existing.source.with_suffix(".meta"),
                    facts.case_insensitive,
                ));
                existing.source.clone()
            }
            None => match map_target(destination, &plan.source_base, &family.source) {
                Ok(target) => target,
                Err(message) => {
                    plan.blockers
                        .push(PublishBlocker::InvalidTargetPath { message });
                    continue;
                }
            },
        };
        let source_meta = family.source.with_suffix(".meta");
        let project_files_ok = existing_files
            .contains(&path_key(&family.source, facts.case_insensitive))
            && existing_files.contains(&path_key(&source_meta, facts.case_insensitive));
        if !project_files_ok {
            continue;
        }
        files.push(PublishFilePlan {
            project_path: family.source.clone(),
            target: target_source.clone(),
            role: ImportFileRole::Source,
            entry: None,
            family: Some(family.digest),
        });
        files.push(PublishFilePlan {
            project_path: source_meta,
            target: target_source.with_suffix(".meta"),
            role: ImportFileRole::SourceMeta,
            entry: None,
            family: Some(family.digest),
        });
    }

    // De-duplicate planned targets. A file that is both an asset value and its
    // own source-family source is the same project file at the same target and
    // is copied once.
    files.sort_by(|left, right| {
        left.target
            .cmp(&right.target)
            .then_with(|| file_role_priority(left.role).cmp(&file_role_priority(right.role)))
            .then_with(|| left.project_path.cmp(&right.project_path))
    });
    let mut planned: BTreeMap<String, PublishFilePlan> = BTreeMap::new();
    for file in files {
        let key = path_key(&file.target, facts.case_insensitive);
        if let Some(previous) = planned.get(&key) {
            if previous.project_path != file.project_path {
                plan.blockers.push(PublishBlocker::DuplicateTargetPath {
                    path: file.target.clone(),
                });
            }
            continue;
        }
        planned.insert(key, file);
    }
    let files: Vec<PublishFilePlan> = planned.into_values().collect();

    // Collision checks against the target snapshot and between planned files.
    let mut existing_files_by_key: BTreeMap<String, Option<AssetGuid>> = BTreeMap::new();
    for file in &snapshot.files {
        existing_files_by_key.insert(path_key(&file.path, facts.case_insensitive), None);
    }
    for entry in &snapshot.entries {
        existing_files_by_key.insert(
            path_key(&entry.path, facts.case_insensitive),
            Some(entry.guid),
        );
    }
    let existing_dirs: BTreeSet<String> = snapshot
        .directories
        .iter()
        .map(|dir| path_key(dir, facts.case_insensitive))
        .collect();
    let planned_keys: BTreeSet<String> = files
        .iter()
        .map(|file| path_key(&file.target, facts.case_insensitive))
        .collect();
    for file in &files {
        let key = path_key(&file.target, facts.case_insensitive);
        if planned_keys.iter().any(|other| {
            other != &key
                && other
                    .strip_prefix(&key)
                    .is_some_and(|rest| rest.starts_with('/'))
        }) {
            plan.blockers.push(PublishBlocker::TargetPathConflict {
                path: file.target.clone(),
                existing_guid: None,
            });
        }
        if existing_dirs.contains(&key) {
            plan.blockers.push(PublishBlocker::TargetPathConflict {
                path: file.target.clone(),
                existing_guid: None,
            });
        }
        if let Some(existing_guid) = existing_files_by_key.get(&key)
            && !allowed_overwrite.contains(&key)
        {
            plan.blockers.push(PublishBlocker::TargetPathConflict {
                path: file.target.clone(),
                existing_guid: *existing_guid,
            });
        }
        let segments: Vec<&str> = file.target.as_str().split('/').collect();
        for depth in 1..segments.len() {
            let prefix = segments[..depth].join("/");
            if let Ok(prefix_path) = LibraryPath::parse(&prefix) {
                let prefix_key = path_key(&prefix_path, facts.case_insensitive);
                if existing_files_by_key.contains_key(&prefix_key)
                    && !existing_dirs.contains(&prefix_key)
                    && !planned_keys.contains(&prefix_key)
                {
                    let existing_guid = existing_files_by_key.get(&prefix_key).copied().flatten();
                    plan.blockers.push(PublishBlocker::TargetPathConflict {
                        path: prefix_path,
                        existing_guid,
                    });
                    break;
                }
                if planned_keys.contains(&prefix_key) {
                    plan.blockers.push(PublishBlocker::TargetPathConflict {
                        path: prefix_path,
                        existing_guid: None,
                    });
                    break;
                }
            }
        }
    }

    plan.entries = entries;
    plan.files = files;
    finish(plan)
}

fn finish(mut plan: PublishPlan) -> PublishPlan {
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

fn path_key(path: &LibraryPath, case_insensitive: bool) -> String {
    if case_insensitive {
        path.as_str().to_lowercase()
    } else {
        path.as_str().to_owned()
    }
}

fn role_priority(role: ImportRole) -> u8 {
    match role {
        ImportRole::Requested => 3,
        ImportRole::Dependency => 2,
        ImportRole::SourceFamilyMember => 1,
    }
}

fn file_role_priority(role: ImportFileRole) -> u8 {
    match role {
        ImportFileRole::Asset => 4,
        ImportFileRole::Meta => 3,
        ImportFileRole::Source => 2,
        ImportFileRole::SourceMeta => 1,
    }
}

fn map_target(
    destination: &ImportDestination,
    source_base: &str,
    path: &LibraryPath,
) -> Result<LibraryPath, String> {
    let relative = if source_base.is_empty() {
        path.as_str()
    } else {
        let prefix = format!("{source_base}/");
        path.as_str()
            .strip_prefix(&prefix)
            .ok_or_else(|| format!("{path} is not below the publish source base {source_base}"))?
    };
    let relative =
        LibraryPath::parse(relative).map_err(|error| format!("invalid publish path: {error}"))?;
    destination.join(&relative)
}

fn common_base(paths: &[LibraryPath]) -> String {
    let mut common: Option<Vec<&str>> = None;
    for path in paths {
        let mut segments: Vec<&str> = path.as_str().split('/').collect();
        segments.pop();
        common = Some(match common {
            None => segments,
            Some(current) => current
                .into_iter()
                .zip(segments)
                .take_while(|(left, right)| left == right)
                .map(|(left, _)| left)
                .collect(),
        });
    }
    common.unwrap_or_default().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::digest::{ContentDigest, FileDigest};
    use crate::index::{IndexState, LibraryEntry, LibraryFile, LibraryRevision, LibrarySnapshot};
    use crate::manifest::LibraryManifest;

    fn digest(seed: u8) -> EntryDigest {
        EntryDigest::v1(
            &AssetTypeId::new("material"),
            ContentDigest::Bytes([seed; 32]),
            b"definition",
        )
    }

    fn manifest(library: LibraryId) -> LibraryManifest {
        LibraryManifest {
            format_version: 1,
            id: library,
            name: String::from("Harbor Kit"),
            icon: None,
            description: None,
            content_root: LibraryPath::parse("res").unwrap(),
            authors: Vec::new(),
            license: None,
        }
    }

    fn snapshot(library: LibraryId, entries: Vec<LibraryEntry>) -> LibrarySnapshot {
        let files = entries
            .iter()
            .flat_map(|entry| {
                [
                    LibraryFile {
                        path: entry.path.clone(),
                        digest: FileDigest::from_digest([1; 32]),
                        tags: Vec::new(),
                    },
                    LibraryFile {
                        path: entry.path.with_suffix(".meta"),
                        digest: FileDigest::from_digest([2; 32]),
                        tags: Vec::new(),
                    },
                ]
            })
            .collect();
        LibrarySnapshot::new(crate::index::SnapshotData {
            resolved_icon: None,
            manifest: manifest(library),
            revision: LibraryRevision::new("rev-1"),
            entries,
            source_families: Vec::new(),
            files,
            directories: Vec::new(),
            diagnostics: Vec::new(),
            index_state: IndexState::Fresh,
        })
    }

    fn asset(guid: AssetGuid, path: &str, digest: Option<EntryDigest>) -> PublishAssetFacts {
        PublishAssetFacts {
            project_origin: None,
            guid,
            asset_type: AssetTypeId::new("material"),
            path: LibraryPath::parse(path).unwrap(),
            digest,
            dependencies: Vec::new(),
        }
    }

    fn facts(assets: Vec<PublishAssetFacts>) -> PublishProjectFacts {
        let mut existing_files = Vec::new();
        for asset in &assets {
            existing_files.push(asset.path.clone());
            existing_files.push(asset.path.with_suffix(".meta"));
        }
        PublishProjectFacts {
            assets,
            families: Vec::new(),
            existing_files,
            case_insensitive: false,
        }
    }

    fn entry(guid: AssetGuid, path: &str, digest: EntryDigest) -> LibraryEntry {
        LibraryEntry {
            guid,
            asset_type: AssetTypeId::new("material"),
            path: LibraryPath::parse(path).unwrap(),
            digest: Some(digest),
            dependencies: Vec::new(),
            source_family: None,
            importable: true,
        }
    }

    #[test]
    fn a_new_asset_is_mapped_below_the_common_base_and_destination() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let project = asset(guid, "res/env/materials/brick.mat", Some(digest(1)));
        let plan = plan_publish(
            &snapshot(library, Vec::new()),
            &[guid],
            &ImportDestination::parse("env").unwrap(),
            &facts(vec![project]),
        );
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        assert_eq!(plan.source_base, "res/env/materials");
        let entry = &plan.entries[0];
        assert_eq!(entry.disposition, PublishDisposition::New);
        assert_eq!(entry.target_path.as_str(), "env/brick.mat");
        assert_eq!(plan.files.len(), 2);
        assert!(plan.files.iter().any(|file| {
            file.role == ImportFileRole::Asset
                && file.target.as_str() == "env/brick.mat"
                && file.project_path.as_str() == "res/env/materials/brick.mat"
        }));
        assert!(plan.files.iter().any(|file| {
            file.role == ImportFileRole::Meta && file.target.as_str() == "env/brick.mat.meta"
        }));
    }

    #[test]
    fn hard_dependencies_are_published_together_and_share_the_path_mapping() {
        let library = LibraryId::new();
        let material = AssetGuid::new();
        let shader = AssetGuid::new();
        let mut material_fact = asset(material, "res/materials/brick.mat", Some(digest(1)));
        material_fact.dependencies = vec![DependencySpec::Asset {
            guid: shader,
            expected_type: AssetTypeId::new("material"),
        }];
        let shader_fact = asset(shader, "res/shaders/brick.mat", Some(digest(2)));
        let plan = plan_publish(
            &snapshot(library, Vec::new()),
            &[material],
            &ImportDestination::parse("").unwrap(),
            &facts(vec![material_fact, shader_fact]),
        );
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        assert_eq!(plan.source_base, "res");
        assert_eq!(plan.new_count(), 2);
        let targets: Vec<&str> = plan
            .entries
            .iter()
            .map(|entry| entry.target_path.as_str())
            .collect();
        assert_eq!(targets, vec!["materials/brick.mat", "shaders/brick.mat"]);
        assert!(
            plan.entries
                .iter()
                .any(|entry| entry.guid == shader && entry.role == ImportRole::Dependency)
        );
    }

    #[test]
    fn an_existing_guid_updates_at_its_library_path_not_the_local_name() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let library_entry = entry(guid, "materials/library-name.mat", digest(1));
        let project = asset(guid, "res/env/materials/local-name.mat", Some(digest(2)));
        let plan = plan_publish(
            &snapshot(library, vec![library_entry]),
            &[guid],
            &ImportDestination::parse("new-folder").unwrap(),
            &facts(vec![project]),
        );
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        let entry = &plan.entries[0];
        assert!(matches!(
            entry.disposition,
            PublishDisposition::Update { .. }
        ));
        assert_eq!(entry.target_path.as_str(), "materials/library-name.mat");
        assert!(
            plan.files
                .iter()
                .any(|file| file.target.as_str() == "materials/library-name.mat")
        );
        assert_eq!(plan.update_count(), 1);
    }

    #[test]
    fn the_same_digest_is_a_no_op_and_keeps_the_library_path() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let library_entry = entry(guid, "materials/brick.mat", digest(1));
        let project = asset(
            guid,
            "res/env/materials/renamed-locally.mat",
            Some(digest(1)),
        );
        let plan = plan_publish(
            &snapshot(library, vec![library_entry]),
            &[guid],
            &ImportDestination::parse("").unwrap(),
            &facts(vec![project]),
        );
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        assert!(matches!(
            plan.entries[0].disposition,
            PublishDisposition::Unchanged { .. }
        ));
        assert!(plan.files.is_empty());
        assert!(!plan.can_publish());
        assert_eq!(plan.unchanged_count(), 1);
    }

    #[test]
    fn a_different_type_and_an_occupied_target_path_block_publish() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let mut existing = entry(guid, "materials/brick.mat", digest(1));
        existing.asset_type = AssetTypeId::new("texture");
        let plan = plan_publish(
            &snapshot(library, vec![existing]),
            &[guid],
            &ImportDestination::parse("").unwrap(),
            &facts(vec![asset(
                guid,
                "res/materials/brick.mat",
                Some(digest(2)),
            )]),
        );
        assert!(
            plan.blockers
                .iter()
                .any(|blocker| matches!(blocker, PublishBlocker::TypeConflict { .. }))
        );

        let occupied = AssetGuid::new();
        let other = AssetGuid::new();
        let plan = plan_publish(
            &snapshot(
                library,
                vec![entry(occupied, "materials/brick.mat", digest(1))],
            ),
            &[other],
            &ImportDestination::parse("materials").unwrap(),
            &facts(vec![asset(
                other,
                "res/materials/brick.mat",
                Some(digest(2)),
            )]),
        );
        assert!(
            plan.blockers
                .iter()
                .any(|blocker| matches!(blocker, PublishBlocker::TargetPathConflict { .. })),
            "{:?}",
            plan.blockers
        );
        assert!(!plan.can_publish());
    }

    #[test]
    fn a_missing_dependency_and_unsafe_type_block_the_whole_publish() {
        let library = LibraryId::new();
        let material = AssetGuid::new();
        let mut material_fact = asset(material, "res/materials/brick.mat", Some(digest(1)));
        material_fact.dependencies = vec![DependencySpec::Asset {
            guid: AssetGuid::new(),
            expected_type: AssetTypeId::new("shader"),
        }];
        let plan = plan_publish(
            &snapshot(library, Vec::new()),
            &[material],
            &ImportDestination::parse("").unwrap(),
            &facts(vec![material_fact]),
        );
        assert!(
            plan.blockers
                .iter()
                .any(|blocker| matches!(blocker, PublishBlocker::MissingDependency { .. }))
        );

        let unsafe_guid = AssetGuid::new();
        let plan = plan_publish(
            &snapshot(library, Vec::new()),
            &[unsafe_guid],
            &ImportDestination::parse("").unwrap(),
            &facts(vec![asset(unsafe_guid, "res/x.mat", None)]),
        );
        assert!(
            plan.blockers
                .iter()
                .any(|blocker| matches!(blocker, PublishBlocker::MissingDigest { .. }))
        );
    }

    #[test]
    fn a_source_family_is_published_as_one_block_with_its_source_and_meta() {
        let library = LibraryId::new();
        let material = AssetGuid::new();
        let mut project_facts = facts(vec![asset(
            material,
            "res/materials/brick.mat",
            Some(digest(1)),
        )]);
        let source = LibraryPath::parse("res/src/brick.glb").unwrap();
        project_facts.existing_files.push(source.clone());
        project_facts
            .existing_files
            .push(source.with_suffix(".meta"));
        let family_digest = SourceFamilyDigest::v1(
            &FileDigest::from_digest([7; 32]),
            &kairos_asset::import::ImportRecord::new(
                kairos_asset::import::Fingerprint::from_bytes([5; 32]),
            ),
        );
        project_facts.families.push(PublishFamilyFacts {
            source: source.clone(),
            digest: family_digest,
            members: vec![material],
        });
        let plan = plan_publish(
            &snapshot(library, Vec::new()),
            &[material],
            &ImportDestination::parse("").unwrap(),
            &project_facts,
        );
        assert!(plan.blockers.is_empty(), "{:?}", plan.blockers);
        assert!(
            plan.files
                .iter()
                .any(|file| file.role == ImportFileRole::Source
                    && file.target.as_str() == "src/brick.glb")
        );
        assert!(
            plan.files
                .iter()
                .any(|file| file.role == ImportFileRole::SourceMeta
                    && file.target.as_str() == "src/brick.glb.meta")
        );
        assert_eq!(plan.entries[0].source_family, Some(family_digest));
    }

    #[test]
    fn a_stale_target_snapshot_blocks_publish() {
        let library = LibraryId::new();
        let guid = AssetGuid::new();
        let mut snapshot = snapshot(library, Vec::new());
        snapshot.index_state = IndexState::Stale;
        let plan = plan_publish(
            &snapshot,
            &[guid],
            &ImportDestination::parse("").unwrap(),
            &facts(vec![asset(guid, "res/a.mat", Some(digest(1)))]),
        );
        assert_eq!(plan.blockers, vec![PublishBlocker::StaleSnapshot]);
    }
}
