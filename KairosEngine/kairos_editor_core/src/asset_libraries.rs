//! Asset Libraries state slice: which libraries this project is bound to, and
//! the metadata snapshot each binding currently has.
//!
//! This slice is **editor-only**. A binding only says "this project knows this
//! library"; its snapshot is metadata (entries + diagnostics), never file
//! bytes, and never enters the project catalog or the runtime asset sources.
//! An imported asset — once imports exist — is an ordinary project asset.
//!
//! Like the project slice, the reducer owns the protocol: the UI asks for a
//! refresh, the reducer assigns a generation and returns a host [`Effect`], and
//! the app's local-folder service answers with a completion in the same inbox.
//! A completion whose generation is not the current one is discarded whole, so
//! a slow scan can never overwrite a newer snapshot. All file IO stays in
//! `kairos_editor_app::asset_library`.
//!
//! Generation checks only decide which *state answer* wins; they do not make
//! concurrent host work safe. A local library therefore has one in-flight
//! request at a time: while its scan is running, another refresh or file
//! operation is refused before it can spawn a second worker on the same content
//! root and `kairos.library.index`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use kairos_editor_asset_library::{
    AssetGuid, BindingScope, DependencySpec, ImportChoice, ImportDestination, ImportMode,
    ImportPlan, LibraryBinding, LibraryId, LibrarySnapshot, LibrarySource, PublishPlan,
    UpdateChoice, UpdatePlan, UpdateScope, UpdateVerdict,
};

use crate::external_launchers::{
    BrowseTarget, ExternalLaunchersEffect, OpenFileRef, ResolvedTarget,
};
use crate::project::{
    CreateKind, FileName, FileTypeRegistry, Move, MovePlan, MoveRefusal, NodeKind, OpenIntent,
    ProjectTree, RelPath, ScanEntry, TagPath, plan_move,
};
use crate::{EditorState, Effect};

/// Published by accepted library transactions only. The host coalesces
/// changes within a frame and schedules the directory scan once.
#[derive(Debug, Default)]
pub struct ProjectChange {
    pub revision: u64,
    pub focus: Option<RelPath>,
}
impl ProjectChange {
    fn record(&mut self, focus: Option<RelPath>) {
        self.revision = self.revision.wrapping_add(1);
        self.focus = focus;
    }
}

/// The Asset Libraries slice of [`EditorState`](crate::EditorState).
#[derive(Debug, Default)]
pub struct AssetLibrariesState {
    pub project_change: ProjectChange,
    pub initialization: Option<InitializationDialog>,
    /// One state per valid binding, in binding order.
    pub libraries: Vec<LibraryBindingState>,
    /// Git libraries being fetched and validated right now. They are list
    /// placeholders, not bindings: they are not searched, edited or removed
    /// until the host answers with a valid snapshot.
    pub pending_git_adds: Vec<PendingLibraryAdd>,
    /// The most recent branch-list request for the Add Git dialog. The host
    /// answers asynchronously; a response for another URL is ignored.
    pub git_branches: Option<GitBranchProbe>,
    /// Binding-file problems (unreadable files, duplicate ids, parse errors)
    /// shown by the manager; these bindings are not in `libraries`.
    pub problems: Vec<String>,
    /// The most recent host failure that is not attached to one library row
    /// (for example writing a binding file failed).
    pub notice: Option<String>,
    /// Monotonic host generation for scans, removals and branch lookups. A completion carries the generation of the
    /// request it answers; the reducer ignores every other value.
    pub next_generation: u64,
    /// Monotonic token for an Add Git transaction. It pairs the list
    /// placeholder with the host completion that replaces or removes it.
    pub next_add_request: u64,
    /// The open Import to Project dialog, if any. Planning and execution are
    /// host work; the dialog owns the last reviewed plan and the editable
    /// destination draft.
    pub import_dialog: Option<ImportDialog>,
    /// Monotonic token for import plan/execution requests. A late completion
    /// that does not match the dialog's current token is discarded.
    pub next_import_request: u64,
    /// Imported project assets whose own `.meta` records a Library origin. This
    /// maps a library entry identity to the project-relative file the import
    /// wrote, so the Project panel can show the source alongside the asset and
    /// replace its duplicate Library search hit with that one project item.
    pub imported_assets: ImportedAssets,
    /// The open Check for Updates dialog, if any.
    pub update_dialog: Option<UpdateDialog>,
    /// The last check may outlive the dialog, but never the reviewed inputs.
    pub last_update_check: Option<UpdateInspection>,
    /// Monotonic token for update plan/execution requests.
    pub next_update_request: u64,
    /// The open Publish to Asset Library dialog, if any.
    pub publish_dialog: Option<PublishDialog>,
    /// Monotonic token for publish plan/execution requests.
    pub next_publish_request: u64,
    /// Revisions awaiting local provenance writes, restored on project open.
    pub pending_publishes: BTreeMap<LibraryId, String>,
    /// Recovery has no dialog, but owns both the project and a scan generation.
    pub recovering_publish: Option<(LibraryId, u64)>,
    /// Binding removal owns its generation until the host answers.
    pub removing: BTreeMap<LibraryId, u64>,
}

impl AssetLibrariesState {
    /// The row for `library`, if this project has a valid binding for it.
    pub fn library(&self, library: LibraryId) -> Option<&LibraryBindingState> {
        self.libraries
            .iter()
            .find(|state| state.binding.id == library)
    }

    /// The project-relative path of an imported library entry, if this session
    /// or the project `.meta` provenance knows one.
    pub fn imported_path(&self, library: LibraryId, entry: AssetGuid) -> Option<&str> {
        self.imported_assets.path_for(library, entry)
    }

    /// The Library origin of the project file at `path`, if it was imported.
    pub fn provenance_for_path(&self, path: &str) -> Option<&ImportedAssetLocation> {
        self.imported_assets.for_path(path)
    }
}

/// Compact projection for the Inspector. Keep the shared snapshot identity
/// instead of inferring freshness from revision text alone.
#[derive(Debug)]
pub struct UpdateInspection {
    request: u64,
    snapshot: LibrarySnapshot,
    tree_revision: u64,
    origin_revision: u64,
    verdicts: BTreeMap<AssetGuid, UpdateVerdict>,
}

impl AssetLibrariesState {
    pub fn checked_verdict(
        &self,
        tree_revision: u64,
        location: &ImportedAssetLocation,
    ) -> Option<UpdateVerdict> {
        let check = self.last_update_check.as_ref()?;
        let row = self.library(location.library)?;
        let snapshot = row.snapshot.as_ref()?;
        if row.scanning
            || row.error.is_some()
            || check.request != self.next_update_request
            || check.origin_revision != self.imported_assets.revision()
            || tree_revision != check.tree_revision
            || !check.snapshot.shares_data_with(snapshot)
            || self.provenance_for_path(&location.path) != Some(location)
        {
            return None;
        }
        check.verdicts.get(&location.entry).copied()
    }

    /// Git branch names and ambiguous short refs are resolved by the host
    /// during preview. The manager can rule out explicit pins immediately.
    pub fn publish_selection_blocker(&self, library: LibraryId) -> Option<&'static str> {
        if let Some(reason) = self.write_blocker(library) {
            return Some(reason);
        }
        let row = self.library(library)?;
        if self.pending_publishes.contains_key(&library) {
            return Some("Recover the previous publish first.");
        }
        if row.snapshot.as_ref().is_none_or(|s| s.is_stale()) || row.error.is_some() {
            return Some("Refresh or repair this library before publishing.");
        }
        if let LibrarySource::Git {
            reference: Some(reference),
            ..
        } = &row.binding.source
            && (reference.starts_with("refs/tags/")
                || (matches!(reference.len(), 40 | 64)
                    && reference.bytes().all(|b| b.is_ascii_hexdigit())))
        {
            return Some("A tag or commit is read-only. Choose a branch to publish.");
        }
        None
    }
}

/// One imported library entry's current project-relative file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedAssetLocation {
    /// The source library.
    pub library: LibraryId,
    /// The source library's display name (kept on the asset's `.meta`).
    pub library_name: String,
    /// The originating library entry GUID (`LibraryOrigin::source`).
    pub entry: AssetGuid,
    /// Project-relative path with `/` separators.
    pub path: String,
}

/// The identity and path projections change as a unit. Mutate in batches so
/// rendering never copies the origins list to detect a rename or a new import.
#[derive(Debug, Default)]
pub struct ImportedAssets {
    rows: Vec<ImportedAssetLocation>,
    by_path: std::collections::HashMap<String, usize>,
    revision: u64,
}

impl ImportedAssets {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn for_path(&self, path: &str) -> Option<&ImportedAssetLocation> {
        self.rows.get(*self.by_path.get(path)?)
    }

    fn path_for(&self, library: LibraryId, entry: AssetGuid) -> Option<&str> {
        let index = self
            .rows
            .binary_search_by_key(&(library, entry), |row| (row.library, row.entry))
            .ok()?;
        Some(&self.rows[index].path)
    }

    pub(crate) fn edit(&mut self, edit: impl FnOnce(&mut Vec<ImportedAssetLocation>)) {
        edit(&mut self.rows);
        self.rows.sort_by_key(|row| (row.library, row.entry));
        self.rows.dedup_by_key(|row| (row.library, row.entry));
        self.by_path.clear();
        for (index, row) in self.rows.iter().enumerate() {
            self.by_path.entry(row.path.clone()).or_insert(index);
        }
        self.revision += 1;
    }

    pub fn replace(&mut self, rows: Vec<ImportedAssetLocation>) {
        self.edit(|current| *current = rows);
    }

    pub fn push(&mut self, location: ImportedAssetLocation) {
        self.edit(|rows| {
            rows.retain(|old| (old.library, old.entry) != (location.library, location.entry));
            rows.push(location);
        });
    }
}

impl std::ops::Deref for ImportedAssets {
    type Target = [ImportedAssetLocation];
    fn deref(&self) -> &Self::Target {
        &self.rows
    }
}

/// The live state of one bound library.
#[derive(Debug)]
pub struct LibraryBindingState {
    /// The declaration as loaded from a binding file.
    pub binding: LibraryBinding,
    /// Which file the declaration came from (shared or machine-local).
    pub scope: BindingScope,
    /// The last **successful** snapshot (metadata only), if there is one.
    ///
    /// A transient refresh failure keeps this snapshot visible as "not
    /// updated". A manifest that now names another library drops it: an old
    /// snapshot must not stand in for a different library.
    pub snapshot: Option<LibrarySnapshot>,
    /// A scan (or the follow-up scan of a file operation) is in flight.
    ///
    /// While this is set, refresh and edit requests for this library are
    /// refused: the host may be reading the content root or rewriting
    /// `kairos.library.index`, and two workers on the same root would race even
    /// though the reducer would discard the older completion by generation.
    pub scanning: bool,
    /// The latest failure, if any. With a snapshot present this is the "not
    /// updated" reason; without one it is the scan error.
    pub error: Option<String>,
    /// The generation of the latest scan request for this row.
    pub generation: u64,
}

impl LibraryBindingState {
    /// A short label for diagnostics when there is no snapshot yet.
    pub fn display_name(&self) -> String {
        match &self.snapshot {
            Some(snapshot) => snapshot.manifest.name.clone(),
            None => self.binding.id.to_string(),
        }
    }
}

/// One in-flight Add Git Repository transaction shown as a placeholder row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingLibraryAdd {
    /// Token pairing this placeholder with the host's completion.
    pub request: u64,
    /// The repository URL being fetched.
    pub url: String,
    /// The branch, tag or commit selected for the binding.
    pub reference: Option<String>,
}

/// The state of the Add Git dialog's asynchronous branch lookup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitBranchProbe {
    /// A retry has a fresh token even if the URL is unchanged.
    pub request: u64,
    /// The repository URL the branches belong to.
    pub url: String,
    /// Whether the host is still running `git ls-remote`.
    pub loading: bool,
    /// Branch names returned by the remote, sorted with the default first.
    pub branches: Vec<String>,
    /// The remote default branch, when the host reported it.
    pub default_branch: Option<String>,
    /// Why listing branches failed, if it did.
    pub error: Option<String>,
}

/// A request can only complete in its current phase. The ready state
/// retains the preview identity for UI selection and expansion state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogPhase {
    Ready(u64),
    Planning(u64),
    ChoosingDestination(u64),
    /// Import only: replan the picked destination before automatic execution.
    PlanningDestination(u64),
    Executing(u64),
}

impl DialogPhase {
    pub fn request(self) -> u64 {
        match self {
            Self::Ready(id)
            | Self::Planning(id)
            | Self::ChoosingDestination(id)
            | Self::PlanningDestination(id)
            | Self::Executing(id) => id,
        }
    }

    pub fn busy(self) -> bool {
        !matches!(self, Self::Ready(_))
    }
    pub fn planning(self) -> bool {
        matches!(self, Self::Planning(_) | Self::PlanningDestination(_))
    }
    pub fn executing(self) -> bool {
        matches!(self, Self::Executing(_))
    }
    pub fn choosing_destination(self) -> bool {
        matches!(self, Self::ChoosingDestination(_))
    }
    pub fn can_cancel(self) -> bool {
        !self.executing() && !self.choosing_destination()
    }

    /// Consume one plan response. Duplicate or late responses leave the
    /// current phase untouched, including during execution of the same plan.
    fn finish_preview(&mut self, request: u64) -> bool {
        if !self.planning() || self.request() != request {
            return false;
        }
        *self = Self::Ready(request);
        true
    }

    fn finish_execution(&mut self, request: u64) -> bool {
        if *self != Self::Executing(request) {
            return false;
        }
        *self = Self::Ready(request);
        true
    }
}

/// One open Import to Project dialog.
#[derive(Debug)]
pub struct ImportDialog {
    /// Re-import keeps its original authorization across replans.
    pub mode: ImportMode,
    /// The current operation and its host request token.
    pub phase: DialogPhase,
    /// The library whose snapshot is being imported from.
    pub library: LibraryId,
    /// The selected library entry GUIDs.
    pub guids: Vec<AssetGuid>,
    /// The project-relative destination the current plan was built for. The
    /// first plan uses the matched project directory when one exists; later
    /// plans use the folder chosen by the directory picker.
    pub destination: String,
    /// Whether optional source-family blocks are included.
    pub include_source_families: bool,
    /// The last successfully read plan.
    pub plan: Option<ImportPlan>,
    /// Files fetched/staged for the in-flight import.
    pub progress_done: usize,
    /// Total files expected for the in-flight import.
    pub progress_total: usize,
    /// Inline validation / host error shown in the dialog.
    pub error: Option<String>,
}

/// What a successful import did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportOutcome {
    /// The source library.
    pub library: LibraryId,
    /// The source library display name.
    pub library_name: String,
    /// The snapshot revision that was imported.
    pub revision: String,
    /// The destination directory.
    pub destination: String,
    /// Assets for which bytes were copied.
    pub copied_entries: usize,
    /// Files copied into the project.
    pub copied_files: usize,
    /// Entries that were already satisfied locally.
    pub already_present: usize,
    /// The library-entry → project-path rows written by this import.
    pub locations: Vec<ImportedAssetLocation>,
}

/// Why import execution did not complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportFailure {
    /// The project files, catalog or `.meta` provenance changed after the plan was
    /// reviewed. The dialog shows the freshly recomputed plan for confirmation.
    PlanChanged(Box<ImportPlan>),
    /// The host could not fetch, verify, stage or write the import.
    Failed(String),
}

/// One open Check for Updates dialog.
#[derive(Debug)]
pub struct UpdateDialog {
    pub scope: UpdateScope,
    /// The current operation and its host request token.
    pub phase: DialogPhase,
    /// The library whose imported project assets are being checked.
    pub library: LibraryId,
    /// The last successfully read update plan.
    pub plan: Option<UpdatePlan>,
    /// Explicit choices for conflict entries and vanished library entries.
    pub choices: BTreeMap<AssetGuid, UpdateChoice>,
    /// Inline validation / host error shown in the dialog.
    pub error: Option<String>,
}

impl UpdateDialog {
    /// A choice authorizes the reviewed row only. Preserve it across a
    /// refresh of unrelated rows, never across changes to either version.
    fn replace_plan(&mut self, plan: UpdatePlan) {
        if self.choices.is_empty() {
            self.plan = Some(plan);
            return;
        }
        let reviewed: BTreeMap<_, _> = self
            .plan
            .iter()
            .flat_map(|previous| &previous.entries)
            .filter(|entry| self.choices.contains_key(&entry.guid))
            .map(|entry| (entry.guid, entry))
            .collect();
        self.choices = plan
            .entries
            .iter()
            .filter(|entry| reviewed.get(&entry.guid) == Some(entry))
            .filter_map(|entry| {
                self.choices
                    .get(&entry.guid)
                    .map(|choice| (entry.guid, *choice))
            })
            .collect();
        self.plan = Some(plan);
    }
}

/// One open Publish to Asset Library dialog.
#[derive(Debug)]
pub struct PublishDialog {
    /// The current operation and its host request token.
    pub phase: DialogPhase,
    /// Project-relative paths selected in the Project panel (files or folders).
    pub paths: Vec<RelPath>,
    /// The chosen target library (local folder or writable Git branch).
    pub library: Option<LibraryId>,
    /// Target directory below the library content root.
    pub destination: String,
    /// The last successfully read publish plan.
    pub plan: Option<PublishPlan>,
    /// Optional Git commit message. Empty means the host generates one from
    /// the reviewed plan. Local folders ignore it.
    pub commit_message: String,
    /// Inline validation / host error shown in the dialog.
    pub error: Option<String>,
}

/// What a successful update did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateOutcome {
    /// The library that was checked.
    pub library: LibraryId,
    /// The library display name at execution time.
    pub library_name: String,
    /// The snapshot revision the update was applied against.
    pub revision: String,
    /// Entries whose project file/definition was replaced from the library.
    pub taken: usize,
    /// Entries whose local bytes stayed and whose `.meta` base advanced.
    pub advanced: usize,
    /// Project paths of local copies saved before taking the library version.
    pub saved_copies: Vec<String>,
    /// Entries whose Library provenance was cleared.
    pub cleared_origins: usize,
    /// The current imported-asset cache rows for this library.
    pub locations: Vec<ImportedAssetLocation>,
    /// Whether project files or `.meta` records changed and need a rescan.
    pub project_changed: bool,
}

/// Why an update did not complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateFailure {
    /// The project or library changed after the plan was reviewed. The dialog
    /// shows the fresh plan (and installs the fresh snapshot).
    PlanChanged {
        /// The freshly computed plan.
        plan: Box<UpdatePlan>,
        /// The fresh library snapshot the plan was built from.
        snapshot: Box<LibrarySnapshot>,
    },
    /// The host could not copy, rewrite or roll back an update.
    Failed(String),
}

/// What a successful publish did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishOutcome {
    /// The target library.
    pub library: LibraryId,
    /// The target library display name.
    pub library_name: String,
    /// The new library revision.
    pub revision: String,
    /// New entries added to the library.
    pub added: usize,
    /// Existing entries updated in the library.
    pub updated: usize,
    /// Entries already identical in the library.
    pub unchanged: usize,
    /// Files written into the library.
    pub files_written: usize,
    /// The freshly scanned snapshot with a regenerated index.
    pub snapshot: Box<LibrarySnapshot>,
    /// Current origins in the reviewed closure, including preserved foreign origins.
    pub locations: Vec<ImportedAssetLocation>,
    /// Whether project `.meta` records changed and need a rescan.
    pub project_changed: bool,
}

/// Why a publish did not complete.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishFailure {
    /// The connection failed and Git could not verify the branch tip.
    /// Keep the old snapshot until the remote confirms this commit.
    Unconfirmed {
        library: LibraryId,
        revision: String,
        message: String,
    },
    /// The Git commit is already public. Only local reconciliation may be retried.
    Pushed {
        snapshot: Box<LibrarySnapshot>,
        message: String,
    },
    /// The project or target library changed after the plan was reviewed.
    PlanChanged {
        /// The freshly computed plan.
        plan: Box<PublishPlan>,
        /// The fresh library snapshot the plan was checked against.
        snapshot: Box<LibrarySnapshot>,
    },
    /// The host could not write, index or roll back the publish.
    Failed(String),
}

/// Why a refresh did not produce a new snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryScanFailure {
    /// The manifest no longer names the bound `LibraryId` (or the scanned
    /// snapshot names another library). The previous snapshot is dropped: it
    /// may not continue to pose as this binding's current library.
    IdentityMismatch(String),
    /// The source could not be read right now (missing directory, permissions,
    /// malformed manifest, a temporary error). The last successful snapshot is
    /// kept and shown as "not updated".
    Unavailable(String),
    /// The source could not be reached, but the host still has the last
    /// successful snapshot on disk (for example a Git library while offline).
    /// The manager shows that snapshot as "not updated" instead of an empty
    /// row; `message` is the reason the refresh failed.
    UnavailableWithSnapshot {
        message: String,
        snapshot: Box<LibrarySnapshot>,
    },
}

/// One file operation in a local library's content root.
///
/// Paths are relative to `manifest.content_root`, exactly like the paths in a
/// [`LibrarySnapshot`]. The UI hands over validated names ([`FileName`]); the
/// reducer still refuses paths that are not in the current snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryFileOperation {
    /// Create one entry below `parent` (the content root when empty).
    Create {
        parent: RelPath,
        name: FileName,
        kind: CreateKind,
    },
    /// Rename one entry in place, keeping its parent and its sidecars.
    Rename { path: RelPath, name: FileName },
    /// Move entries and their sidecars to the OS recycle bin.
    Delete { paths: Vec<RelPath> },
    /// Move entries below one directory, keeping their names and sidecars.
    ///
    /// The [`Move`] is the normalized plan produced by `plan_move` over the
    /// current snapshot tree; it is the only constructor, so the host receives
    /// a validated move rather than a raw path pair.
    Move(Move),
    /// Add one Tag to, or remove it from, every named file's `.meta`.
    SetTag {
        paths: Vec<RelPath>,
        tag: TagPath,
        attach: bool,
    },
}

/// Intents produced by the Asset Libraries manager and by its host work.
#[derive(Clone, Debug, PartialEq)]
pub enum AssetLibrariesAction {
    Initialize(InitializeAction),
    /// Pending receipts found on disk when opening the project.
    PendingPublishesLoaded {
        revisions: BTreeMap<LibraryId, String>,
    },
    /// Resume local origin writes without republishing.
    RecoverPublishRequested {
        library: LibraryId,
    },
    /// The existing scan generation owns this library until recovery finishes.
    PublishRecoveryCompleted {
        library: LibraryId,
        generation: u64,
        result: Result<Vec<ImportedAssetLocation>, String>,
    },
    /// Both binding files were read by the host at boot.
    Loaded {
        bindings: Vec<(BindingScope, LibraryBinding)>,
        problems: Vec<String>,
    },
    /// The user asked to add a local folder; the host shows the native picker.
    AddLocalFolderRequested,
    /// The host picked, validated, scanned and saved a new local binding.
    AddLocalCompleted {
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    },
    /// The user asked to add a Git repository; the host fetches its manifest
    /// and index, checks the identity and writes a project-shared binding.
    AddGitRepositoryRequested {
        url: String,
        reference: Option<String>,
    },
    /// The host fetched, validated and saved a new Git binding.
    AddGitCompleted {
        request: u64,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    },
    /// A Git add failed. Removing the matching placeholder and reporting the
    /// reason happen together so the list never keeps a stuck pending row.
    AddGitFailed {
        request: u64,
        message: String,
    },
    /// The Add Git dialog asked the host for the remote's branches.
    ListGitBranchesRequested {
        url: String,
    },
    /// The host listed the remote's branches for an Add Git dialog.
    GitBranchesLoaded {
        request: u64,
        url: String,
        branches: Vec<String>,
        default_branch: Option<String>,
    },
    /// The host could not list branches for a repository URL.
    GitBranchesFailed {
        request: u64,
        url: String,
        message: String,
    },
    /// The user asked to create a new local library. The host picks a parent
    /// folder, creates a new folder named after the library (manifest, index,
    /// `res` and `scripts`) there, then binds it.
    CreateLocalLibraryRequested {
        name: String,
    },
    /// The host created and bound a new local library.
    CreateLocalLibraryCompleted {
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    },
    /// A host operation outside a single row failed (binding-file write, ...).
    Failed {
        message: String,
    },
    /// The user asked to rescan one library from its source. Refused with a
    /// notice while that library's previous scan/file operation is in flight.
    RefreshRequested {
        library: LibraryId,
    },
    /// The user asked to rebuild a local library's stale checked-in
    /// `kairos.library.index` from its current `.meta` records and files.
    /// Refused with a notice while that library has a host request in flight.
    RepairIndexRequested {
        library: LibraryId,
    },
    /// A scan answered its request.
    Scanned {
        library: LibraryId,
        generation: u64,
        result: Result<LibrarySnapshot, LibraryScanFailure>,
    },
    /// The user asked to remove one binding. Refused with a notice while that
    /// library is scanning, so its worker cannot outlive the binding and race
    /// a later re-add.
    RemoveRequested {
        library: LibraryId,
    },
    /// The host finished trying to remove the declaration from its binding file.
    RemovalCompleted {
        library: LibraryId,
        generation: u64,
        result: Result<(), String>,
    },
    /// The user asked to create an entry in the library's content root. Refused
    /// with a notice while the library is scanning.
    CreateEntryRequested {
        library: LibraryId,
        parent: RelPath,
        name: FileName,
        kind: CreateKind,
    },
    /// The user asked to rename an entry in the library's content root. Refused
    /// with a notice while the library is scanning.
    RenameEntryRequested {
        library: LibraryId,
        path: RelPath,
        name: FileName,
    },
    /// The user asked to trash entries in the library's content root. Refused
    /// with a notice while the library is scanning.
    DeleteEntriesRequested {
        library: LibraryId,
        paths: Vec<RelPath>,
    },
    /// Add or remove one Tag on files in this local Library. It changes the
    /// shared Library source through the same scanning/index gate as the other
    /// browser edits, so other projects see it after a Refresh.
    SetTagRequested {
        library: LibraryId,
        paths: Vec<RelPath>,
        tag: TagPath,
        attach: bool,
    },
    /// The user asked to open one real library file with its effective
    /// launcher. The browser never touches the OS; the reducer resolves the
    /// file family and answers with host work or a pending chooser question.
    OpenRequested {
        library: LibraryId,
        path: RelPath,
    },
    /// Open one library file with a chosen target, this time only.
    OpenWithRequested {
        library: LibraryId,
        path: RelPath,
        target: ResolvedTarget,
    },
    /// The native picker behind `Open With -> Choose program…` for a library
    /// file.
    OpenWithBrowseRequested {
        library: LibraryId,
        path: RelPath,
    },
    /// Show one library file in the OS file manager.
    RevealRequested {
        library: LibraryId,
        path: RelPath,
    },
    /// The user dropped entries onto a folder in this local library.
    MoveEntriesRequested {
        library: LibraryId,
        paths: Vec<RelPath>,
        target: RelPath,
    },
    /// The user dragged entries out of the editor window: hand them to the OS
    /// so another application can accept the drop.
    DragOutRequested {
        library: LibraryId,
        paths: Vec<RelPath>,
        preview_icon: Option<PathBuf>,
    },
    /// A file operation failed before a fresh snapshot could be installed.
    FileOperationFailed {
        library: LibraryId,
        generation: u64,
        message: String,
    },
    /// The user asked to import one or more library entries into the project.
    /// The destination is project-relative (`""` is the project root).
    ImportDialogRequested {
        library: LibraryId,
        guids: Vec<AssetGuid>,
        destination: String,
    },
    /// Review a structural change from a current update row.
    ReimportRequested {
        entry: AssetGuid,
    },
    /// Change the destination for new files without authorizing an import.
    ImportFolderRequested,
    /// Review one explicit collision choice before confirming any writes.
    ImportChoiceRequested {
        entry: AssetGuid,
        choice: Option<ImportChoice>,
    },
    /// Rebuild the preview for a new asset selection or source-family choice.
    ImportReplanRequested {
        guids: Vec<AssetGuid>,
        include_source_families: bool,
    },
    /// Close the import dialog (refused while execution is in flight).
    ImportCancelRequested,
    /// Confirming the reviewed plan asks the host to execute it.
    ImportConfirmRequested,
    /// The native destination picker answered for `request`; `None` means it
    /// was cancelled and the preview stays open unchanged.
    ImportDestinationChosen {
        request: u64,
        result: Result<Option<String>, String>,
    },
    /// The host read the project catalog `.meta` records and reports the currently
    /// locatable imported assets.
    ImportLocationsLoaded {
        imports: Vec<ImportedAssetLocation>,
    },
    /// The host answered a plan request.
    ImportPlanLoaded {
        request: u64,
        result: Result<ImportPlan, String>,
    },
    /// The host fetched/staged another file for an in-flight import.
    ImportProgress {
        request: u64,
        completed: usize,
        total: usize,
    },
    /// The host finished an import execution.
    ImportCompleted {
        request: u64,
        result: Result<ImportOutcome, ImportFailure>,
    },
    /// The user asked to check one library for updates to its imported assets.
    CheckForUpdatesRequested {
        library: LibraryId,
    },
    CheckAssetUpdatesRequested {
        library: LibraryId,
        entry: AssetGuid,
    },
    /// The host built the three-way update plan.
    UpdatePlanLoaded {
        request: u64,
        result: Result<UpdatePlan, String>,
    },
    /// The user chose how to resolve one conflict entry (or cleared the
    /// choice with `None`).
    UpdateChoiceChanged {
        entry: AssetGuid,
        choice: Option<UpdateChoice>,
    },
    /// Apply the reviewed update plan with the current choices.
    UpdateApplyRequested,
    /// Close the update dialog (refused while execution is in flight).
    UpdateCancelRequested,
    /// The host finished applying an update.
    UpdateCompleted {
        request: u64,
        result: Result<UpdateOutcome, UpdateFailure>,
    },
    /// The user asked to publish project assets from the Project panel.
    PublishDialogRequested {
        paths: Vec<RelPath>,
    },
    /// Use the manager's selected library and the current project selection.
    PublishSelectionRequested {
        library: LibraryId,
    },
    /// The chosen target library changed.
    PublishTargetChanged {
        library: LibraryId,
    },
    /// The target folder draft changed (the plan must be reviewed again).
    PublishDestinationChanged {
        destination: String,
    },
    /// The Git commit message draft changed.
    PublishMessageChanged {
        message: String,
    },
    /// Rebuild the publish preview for the current library/destination.
    PublishPreviewRequested,
    /// Confirm the reviewed publish plan and execute it.
    PublishConfirmRequested,
    /// Close the publish dialog (refused while execution is in flight).
    PublishCancelRequested,
    /// The host answered a publish plan request.
    PublishPlanLoaded {
        request: u64,
        result: Result<PublishPlan, String>,
    },
    /// The host finished publishing.
    PublishCompleted {
        request: u64,
        result: Result<PublishOutcome, PublishFailure>,
    },
}

/// Host work for the Asset Libraries slice.
#[derive(Clone, Debug, PartialEq)]
pub enum AssetLibrariesEffect {
    Initialize(InitializeEffect),
    /// Resume only the local phase of a Git publish.
    RecoverPublish {
        root: PathBuf,
        binding: LibraryBinding,
        revision: String,
        generation: u64,
    },
    /// Open the native folder picker; on selection the host validates and scans
    /// the library before it writes a binding. Cancelling produces no action.
    ChooseLocalFolder {
        root: PathBuf,
    },
    /// List the remote branches advertised by a repository URL. This is the
    /// second step of the Add Git dialog: URL first, then pick a branch.
    FetchGitBranches {
        request: u64,
        url: String,
    },
    /// Fetch a Git repository's manifest and index without cloning its content,
    /// then write a project-shared binding. The initial fetch uses a staging
    /// cache so a failed or duplicate add leaves existing caches untouched.
    /// `request` pairs the work with the list placeholder.
    AddGitRepository {
        request: u64,
        root: PathBuf,
        url: String,
        reference: Option<String>,
    },
    /// Open the native folder picker for the new library's parent. After a
    /// folder is chosen, the host creates `<parent>/<name>/` and binds it.
    CreateLocalLibrary {
        root: PathBuf,
        name: String,
    },
    /// Scan one local binding's source for `generation`.
    Scan {
        root: PathBuf,
        binding: LibraryBinding,
        generation: u64,
    },
    /// Rebuild a local binding's checked-in index from its current content and
    /// answer with a fresh scan. The caller has already marked the row as
    /// scanning, so this effect owns the index until its completion arrives.
    RepairIndex {
        root: PathBuf,
        binding: LibraryBinding,
        generation: u64,
    },
    /// Remove the declaration for `library` from its binding file.
    RemoveBinding {
        generation: u64,
        root: PathBuf,
        library: LibraryId,
        scope: BindingScope,
    },
    /// Apply one file operation under the local library's content root, then
    /// rescan and rewrite its checked-in index. A successful completion is a
    /// [`AssetLibrariesAction::Scanned`] with the same generation; a failure
    /// before that is [`AssetLibrariesAction::FileOperationFailed`].
    ApplyFileOperation {
        root: PathBuf,
        binding: LibraryBinding,
        generation: u64,
        content_root: kairos_editor_asset_library::LibraryPath,
        operation: LibraryFileOperation,
        /// The file-type table's sidecar extensions ("meta").
        companions: Vec<&'static str>,
    },
    /// Open one real file under the library's content root with a resolved
    /// target. The reducer already decided document vs import and whether the
    /// file exists in the current snapshot.
    Open {
        content_root: PathBuf,
        path: RelPath,
        target: ResolvedTarget,
        intent: OpenIntent,
    },
    /// Show one real library entry in the OS file manager.
    Reveal {
        content_root: PathBuf,
        path: RelPath,
    },
    /// Start a native OS drag session with real files under `content_root`.
    DragOut {
        content_root: PathBuf,
        paths: Vec<RelPath>,
        preview_icon: Option<PathBuf>,
    },
    /// Read project facts and compute a pure import plan from the snapshot.
    PlanImport {
        mode: ImportMode,
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        guids: Vec<AssetGuid>,
        destination: ImportDestination,
        include_source_families: bool,
    },
    /// Recompute the plan, fetch content, verify digests and stage/commit the
    /// import. The completion is [`AssetLibrariesAction::ImportCompleted`].
    ExecuteImport {
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        plan: ImportPlan,
    },
    /// Open the native folder picker for an import destination. The completion
    /// is [`AssetLibrariesAction::ImportDestinationChosen`].
    ChooseImportDestination {
        request: u64,
        root: PathBuf,
        default_directory: String,
    },
    /// Read project facts and compute the pure update plan from the snapshot.
    PlanUpdate {
        scope: UpdateScope,
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
    },
    /// Recompute the update plan, verify it matches, then apply the explicit
    /// choices and advance `.meta` baselines.
    ExecuteUpdate {
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        plan: UpdatePlan,
        choices: Vec<(AssetGuid, UpdateChoice)>,
    },
    /// Read project facts and compute the pure publish plan.
    PlanPublish {
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        paths: Vec<RelPath>,
        destination: ImportDestination,
    },
    /// Recompute the publish plan, verify it matches, write the library copy,
    /// regenerate its index and advance the project provenance.
    ExecutePublish {
        request: u64,
        root: PathBuf,
        binding: LibraryBinding,
        snapshot: LibrarySnapshot,
        plan: PublishPlan,
        message: String,
    },
}

mod bindings;
mod browser;
mod import;
mod initialize;
pub use initialize::{
    InitializationDialog, InitializationPlan, InitializeAction, InitializeEffect,
};
mod publish;
mod update;

pub(crate) use browser::{local_content_root, snapshot_has_entry, snapshot_has_file};
pub use import::default_import_destination;

impl AssetLibrariesState {
    // All four workflows write the same project files and provenance, even
    // when the two source libraries have different IDs. Derive ownership
    // from the running operation so a failure or cancellation cannot leak it.
    fn project_writer(&self) -> Option<LibraryId> {
        self.recovering_publish
            .map(|(library, _)| library)
            .or_else(|| {
                self.import_dialog
                    .as_ref()
                    .filter(|d| d.phase.executing())
                    .map(|d| d.library)
            })
            .or_else(|| {
                self.update_dialog
                    .as_ref()
                    .filter(|d| d.phase.executing())
                    .map(|d| d.library)
            })
            .or_else(|| {
                self.publish_dialog
                    .as_ref()
                    .filter(|d| d.phase.executing())
                    .and_then(|d| d.library)
            })
    }

    fn busy(&self, row: &LibraryBindingState) -> bool {
        row.scanning
            || self.removing.contains_key(&row.binding.id)
            || self.project_writer() == Some(row.binding.id)
    }

    fn write_blocker(&self, library: LibraryId) -> Option<&'static str> {
        if self.project_writer().is_some() {
            Some(
                "Another Asset Library operation is writing this project. Wait for it to finish and try again.",
            )
        } else if self.library(library).is_none_or(|row| self.busy(row)) {
            Some("The Asset Library is unavailable or busy. Check the binding and try again.")
        } else {
            None
        }
    }

    fn finish_scan(
        &mut self,
        library: LibraryId,
        generation: u64,
    ) -> Option<&mut LibraryBindingState> {
        if self.recovering_publish == Some((library, generation)) {
            return None;
        }
        let row = self.libraries.iter_mut().find(|row| {
            row.binding.id == library && row.scanning && row.generation == generation
        })?;
        row.scanning = false;
        Some(row)
    }
}

/// Applies one Asset Libraries action to the state tree and returns host work.
pub(crate) fn reduce(state: &mut EditorState, action: AssetLibrariesAction) -> Vec<Effect> {
    use AssetLibrariesAction as A;
    let libraries = &mut state.asset_libraries;
    let root = &state.project.root;
    let file_types = state.project.file_types;
    match action {
        A::Loaded { bindings, problems } => {
            return bindings::load(libraries, root.clone(), bindings, problems);
        }
        A::Initialize(action) => return initialize::reduce(libraries, root, action),
        A::AddLocalFolderRequested => {
            libraries.notice = None;
            return vec![Effect::AssetLibraries(
                AssetLibrariesEffect::ChooseLocalFolder { root: root.clone() },
            )];
        }
        A::AddLocalCompleted { binding, snapshot } => {
            bindings::add_local_completed(libraries, binding, snapshot)
        }
        A::AddGitRepositoryRequested { url, reference } => {
            return bindings::add_git_repository(libraries, root.clone(), url, reference);
        }
        A::AddGitCompleted {
            request,
            binding,
            snapshot,
        } => bindings::add_git_completed(libraries, request, binding, snapshot),
        A::AddGitFailed { request, message } => {
            bindings::add_git_failed(libraries, request, message)
        }
        A::ListGitBranchesRequested { url } => return bindings::list_branches(libraries, url),
        A::GitBranchesLoaded {
            request,
            url,
            branches,
            default_branch,
        } => bindings::git_branches_loaded(libraries, request, url, branches, default_branch),
        A::GitBranchesFailed {
            request,
            url,
            message,
        } => bindings::git_branches_failed(libraries, request, url, message),
        A::CreateLocalLibraryRequested { name } => {
            libraries.notice = None;
            return vec![Effect::AssetLibraries(
                AssetLibrariesEffect::CreateLocalLibrary {
                    root: root.clone(),
                    name,
                },
            )];
        }
        A::CreateLocalLibraryCompleted { binding, snapshot } => {
            bindings::create_local_library_completed(libraries, binding, snapshot)
        }
        A::Failed { message } => {
            libraries.notice = Some(message);
        }
        A::PendingPublishesLoaded { revisions } => {
            libraries.pending_publishes = revisions;
        }
        A::RecoverPublishRequested { library } => {
            return publish::recover(libraries, root.clone(), library);
        }
        A::PublishRecoveryCompleted {
            library,
            generation,
            result,
        } => publish::recovery_completed(libraries, library, generation, result),
        A::RefreshRequested { library } => {
            return bindings::refresh(libraries, root.clone(), library);
        }
        A::RepairIndexRequested { library } => {
            return bindings::repair_index(libraries, root.clone(), library);
        }
        A::Scanned {
            library,
            generation,
            result,
        } => bindings::scanned(libraries, library, generation, result),
        A::RemoveRequested { library } => {
            return bindings::remove(libraries, root.clone(), library);
        }
        A::RemovalCompleted {
            library,
            generation,
            result,
        } => bindings::removal_completed(libraries, library, generation, result),
        A::CreateEntryRequested {
            library,
            parent,
            name,
            kind,
        } => {
            return browser::request_file_operation(
                libraries,
                root.clone(),
                file_types,
                library,
                LibraryFileOperation::Create { parent, name, kind },
            );
        }
        A::RenameEntryRequested {
            library,
            path,
            name,
        } => {
            return browser::request_file_operation(
                libraries,
                root.clone(),
                file_types,
                library,
                LibraryFileOperation::Rename { path, name },
            );
        }
        A::DeleteEntriesRequested { library, paths } => {
            return browser::request_file_operation(
                libraries,
                root.clone(),
                file_types,
                library,
                LibraryFileOperation::Delete { paths },
            );
        }
        A::SetTagRequested {
            library,
            paths,
            tag,
            attach,
        } => {
            return browser::request_file_operation(
                libraries,
                root.clone(),
                file_types,
                library,
                LibraryFileOperation::SetTag { paths, tag, attach },
            );
        }
        A::OpenRequested { library, path } => {
            return crate::reduce::open_file_request(
                state,
                OpenFileRef::Library { library, path },
                None,
            );
        }
        A::OpenWithRequested {
            library,
            path,
            target,
        } => {
            return crate::reduce::open_file_request(
                state,
                OpenFileRef::Library { library, path },
                Some(target),
            );
        }
        A::OpenWithBrowseRequested { library, path } => {
            if snapshot_has_file(state, library, &path) {
                return vec![Effect::ExternalLaunchers(ExternalLaunchersEffect::Browse {
                    target: BrowseTarget::OpenWith(OpenFileRef::Library { library, path }),
                })];
            }
            return Vec::new();
        }
        A::RevealRequested { library, path } => {
            let mut effects = Vec::new();
            if snapshot_has_entry(state, library, &path)
                && let Some(content_root) = local_content_root(state, library)
            {
                effects.push(Effect::AssetLibraries(AssetLibrariesEffect::Reveal {
                    content_root,
                    path,
                }));
            }
            return effects;
        }
        A::MoveEntriesRequested {
            library,
            paths,
            target,
        } => {
            return browser::move_entries_requested(
                libraries,
                root.clone(),
                file_types,
                library,
                paths,
                target,
            );
        }
        A::DragOutRequested {
            library,
            paths,
            preview_icon,
        } => {
            let mut effects = Vec::new();
            let paths: Vec<RelPath> = paths
                .into_iter()
                .filter(|path| snapshot_has_entry(state, library, path))
                .collect();
            if !paths.is_empty()
                && let Some(content_root) = local_content_root(state, library)
            {
                effects.push(Effect::AssetLibraries(AssetLibrariesEffect::DragOut {
                    content_root,
                    paths,
                    preview_icon,
                }));
            }
            return effects;
        }
        A::FileOperationFailed {
            library,
            generation,
            message,
        } => browser::file_operation_failed(libraries, library, generation, message),
        A::ImportDialogRequested {
            library,
            guids,
            destination,
        } => {
            return import::open(
                libraries,
                root.clone(),
                library,
                guids,
                destination,
                ImportMode::Import,
            );
        }
        A::ReimportRequested { entry } => return import::reimport(libraries, root.clone(), entry),
        A::ImportChoiceRequested { entry, choice } => {
            return import::choose(libraries, root.clone(), entry, choice);
        }
        A::ImportFolderRequested => {
            return import::choose_destination(libraries, root.clone(), true);
        }
        A::ImportReplanRequested {
            guids,
            include_source_families,
        } => {
            return import::replan(
                libraries,
                root.clone(),
                guids,
                include_source_families,
                ImportMode::Import,
            );
        }
        A::ImportCancelRequested => import::cancel(libraries),
        A::ImportConfirmRequested => return import::confirm(libraries, root.clone()),
        A::ImportDestinationChosen { request, result } => {
            return import::destination_chosen(libraries, root.clone(), request, result);
        }
        A::ImportPlanLoaded { request, result } => {
            return import::plan_loaded(libraries, root.clone(), request, result);
        }
        A::ImportProgress {
            request,
            completed,
            total,
        } => import::progress(libraries, request, completed, total),
        A::ImportCompleted { request, result } => {
            return import::completed(libraries, root.clone(), request, result);
        }
        A::CheckForUpdatesRequested { library } => {
            return update::check(
                libraries,
                root.clone(),
                library,
                UpdateScope::Library,
                state.project.tree.revision(),
            );
        }
        A::CheckAssetUpdatesRequested { library, entry } => {
            if libraries.imported_path(library, entry).is_none() {
                libraries.notice =
                    Some("The selected asset no longer has that library origin.".into());
                return Vec::new();
            }
            return update::check(
                libraries,
                root.clone(),
                library,
                UpdateScope::Asset(entry),
                state.project.tree.revision(),
            );
        }
        A::UpdatePlanLoaded { request, result } => update::plan_loaded(libraries, request, result),
        A::UpdateChoiceChanged { entry, choice } => {
            update::choice_changed(libraries, entry, choice)
        }
        A::UpdateApplyRequested => return update::apply(libraries, root.clone()),
        A::UpdateCancelRequested => update::cancel(libraries),
        A::UpdateCompleted { request, result } => update::completed(libraries, request, result),
        A::PublishDialogRequested { paths } => {
            return publish::open(libraries, root.clone(), paths, None);
        }
        A::PublishSelectionRequested { library } => {
            let paths = state
                .project
                .view
                .selection
                .iter()
                .filter(|p| !p.is_root())
                .cloned()
                .collect();
            return publish::open(libraries, root.clone(), paths, Some(library));
        }
        A::PublishTargetChanged { library } => {
            return publish::target_changed(libraries, root.clone(), library);
        }
        A::PublishDestinationChanged { destination } => {
            publish::destination_changed(libraries, destination)
        }
        A::PublishMessageChanged { message } => publish::message_changed(libraries, message),
        A::PublishPreviewRequested => return publish::preview(libraries, root.clone()),
        A::PublishPlanLoaded { request, result } => {
            publish::plan_loaded(libraries, request, result)
        }
        A::PublishConfirmRequested => return publish::confirm(libraries, root.clone()),
        A::PublishCancelRequested => publish::cancel(libraries),
        A::PublishCompleted { request, result } => publish::completed(libraries, request, result),
        A::ImportLocationsLoaded { imports } => {
            libraries.imported_assets.replace(imports);
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests;
